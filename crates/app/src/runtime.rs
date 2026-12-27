//! One foreground owner per profile. The optional login service borrows the
//! database only while that owner is absent, including during upload recovery.
use super::*;
use std::{
    fs, io,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const INTERVALS: [u64; 5] = [1, 5, 15, 30, 60];
const SERVICE: &str = "--background-service";
const MULTIPLE: &str = "allow-extra-instances";

#[derive(Default)]
pub(super) struct Preferences {
    multiple: bool,
    pub(super) background: bool,
    minutes: u64,
    pub busy: bool,
    error: Option<String>,
}

pub(super) fn default_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "NextcloudTasksDesktop", "NextcloudTasksDesktop")
        .map(|dirs| dirs.data_local_dir().to_owned())
}

fn registered(dir: &Path) -> io::Result<bool> {
    if Some(dir) == default_dir().as_deref() {
        startup::enabled(true)
    } else {
        dir.join("background-service").try_exists()
    }
}

impl Preferences {
    pub fn load(dir: &Path) -> Self {
        let minutes = fs::read_to_string(dir.join("sync-minutes"))
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .filter(|v| INTERVALS.contains(v))
            .unwrap_or(1);
        let status = registered(dir);
        Self {
            multiple: dir.join(MULTIPLE).is_file(),
            background: matches!(status, Ok(true)),
            minutes,
            error: status
                .err()
                .map(|e| format!("Could not read background settings. {e}")),
            busy: false,
        }
    }
}

fn file(dir: &Path, name: &str) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(name))
}

fn claim(dir: &Path, name: &str) -> io::Result<Option<File>> {
    let lock = file(dir, name)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

fn gate(dir: &Path) -> io::Result<File> {
    let lock = file(dir, "launch.lock")?;
    lock.lock()?;
    Ok(lock)
}

fn signal(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if let Some(pid) = fs::read_to_string(dir.join("ui.pid"))
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
        }
    }
    fs::write(dir.join("activate.request"), [])
}

enum Launch {
    Primary(File),
    Secondary,
    Forwarded,
}

fn launch(dir: &Path) -> io::Result<Launch> {
    fs::create_dir_all(dir)?;
    let guard = gate(dir)?;
    let Some(owner) = claim(dir, "ui.lock")? else {
        if dir.join(MULTIPLE).is_file() {
            return Ok(Launch::Secondary);
        }
        signal(dir)?;
        return Ok(Launch::Forwarded);
    };
    #[cfg(windows)]
    fs::write(dir.join("ui.pid"), std::process::id().to_string())?;
    let service = dir.join("service.lock").is_file() && claim(dir, "service.lock")?.is_none();
    drop(guard);
    if service {
        // The worker observes ui.lock and drops its entity. In-flight jobs
        // keep their own database lease until their transaction finishes.
        let start = Instant::now();
        while claim(dir, "tasks.lock")?.is_none() {
            if start.elapsed() > Duration::from_secs(60) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Background sync is still finishing.",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(Launch::Primary(owner))
}

fn spawn(dir: &Path, service: bool) -> io::Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
    if service {
        cmd.arg(SERVICE);
    }
    if Some(dir) != default_dir().as_deref() {
        cmd.arg("--data-dir").arg(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn register(dir: &Path, on: bool) -> io::Result<()> {
    if Some(dir) == default_dir().as_deref() {
        startup::configure(on, true)?;
    } else {
        set_flag(&dir.join("tasks.sqlite3"), "background-service", on)?;
    }
    if registered(dir)? != on {
        return Err(io::Error::other("The background setting did not change."));
    }
    Ok(())
}

fn configure(dir: &Path, on: bool) -> io::Result<()> {
    register(dir, on)?;
    if on && let Err(e) = ensure_service(dir) {
        register(dir, false)?;
        return Err(e);
    }
    for _ in 0..100 {
        if claim(dir, "service.lock")?.is_none() == on {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if on {
        register(dir, false)?;
    }
    Err(io::Error::other("The background service did not respond."))
}

pub(super) fn ensure_service(dir: &Path) -> io::Result<()> {
    if claim(dir, "service.lock")?.is_some() {
        spawn(dir, true)?;
    }
    Ok(())
}

// A held lock asks the optional worker to exit without changing its login
// registration. A crash automatically releases the request.
pub(super) fn pause_for_update(dir: &Path) -> io::Result<File> {
    let lease = claim(dir, "update.lock")?
        .ok_or_else(|| io::Error::other("Another update is starting."))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while claim(dir, "service.lock")?.is_none() {
        if Instant::now() >= deadline {
            return Err(io::Error::other(
                "Background sync is still finishing. Try again shortly.",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(lease)
}

pub(super) fn run() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let service = args.first().is_some_and(|arg| arg == SERVICE);
    let dir = match &args[usize::from(service)..] {
        [] => default_dir(),
        [flag, path] if flag == "--data-dir" && !path.is_empty() => Some(PathBuf::from(path)),
        _ => {
            eprintln!("Usage: nextcloud-tasks-desktop [--background-service] [--data-dir PATH]");
            std::process::exit(2)
        }
    };
    let Some(dir) = dir else {
        return super::desktop(Prototype::load(None), false);
    };
    if service {
        if registered(&dir).unwrap_or(false)
            && fs::create_dir_all(&dir).is_ok()
            && let Ok(Some(_lease)) = claim(&dir, "service.lock")
        {
            background(dir);
        }
        return;
    }
    let launch = launch(&dir);
    if matches!(launch, Ok(Launch::Forwarded)) {
        return;
    }
    let mut app = Prototype::load(Some(dir.clone()));
    let primary = matches!(&launch, Ok(Launch::Primary(_)));
    if let Err(e) = &launch {
        app.error = Some(format!("Could not coordinate startup. {e}"));
    }
    if primary
        && app.runtime.background
        && let Err(e) = ensure_service(&dir)
    {
        app.runtime.error = Some(format!("Could not start background service. {e}"));
    }
    super::desktop(app, primary);
    if let Ok(Launch::Primary(owner)) = launch {
        drop(owner);
    }
}

fn open_desktop(profile: &Path) -> io::Result<()> {
    let _guard = gate(profile)?;
    if claim(profile, "ui.lock")?.is_some() {
        spawn(profile, false)
    } else {
        signal(profile)
    }
}

fn background(dir: PathBuf) {
    let application = gpui_platform::application();
    #[cfg(target_os = "macos")]
    {
        let profile = dir.clone();
        application.on_reopen(move |_| {
            let _ = open_desktop(&profile);
        });
    }
    application.run(move |cx| {
        cx.set_app_identity("org.nextcloudtasks.desktop", APP_TITLE);
        #[cfg(target_os = "macos")]
        cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
        let session = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<Prototype>>));
        let active = session.clone();
        let profile = dir.clone();
        cx.on_system_notification_response(move |response, cx| {
            if notification_tag(&response.tag).is_none() {
                return;
            }
            if let Some(view) = active.borrow().as_ref()
                && view.update(cx, |state, cx| {
                    state.handle_action(&response.tag, response.action_id.as_deref(), cx)
                })
            {
                return;
            }
            if fs::write(
                profile.join("open-reminder.request"),
                response.tag.as_bytes(),
            )
            .is_ok()
            {
                let _ = open_desktop(&profile);
            }
        });
        cx.spawn(async move |cx| {
            loop {
                if !registered(&dir).unwrap_or(false)
                    || matches!(claim(&dir, "update.lock"), Ok(None))
                {
                    break;
                }
                {
                    let guard = gate(&dir).ok();
                    if guard.is_none() || !matches!(claim(&dir, "ui.lock"), Ok(Some(_))) {
                        // GPUI defers entity destruction until an app update. With
                        // no window there may be no redraw to release the store.
                        if let Some(view) = session.borrow_mut().take() {
                            cx.update(|_| drop(view));
                        }
                    } else if session.borrow().is_none() {
                        let state = Prototype::load(Some(dir.clone()));
                        if state.store.is_some() {
                            *session.borrow_mut() = Some(cx.new(|cx| {
                                state.start_scheduler(cx);
                                state.start_reminder_scheduler(cx);
                                state
                            }));
                        }
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
            }
            session.borrow_mut().take();
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

pub(super) fn watch(view: &Entity<Prototype>, window: gpui::AnyWindowHandle, cx: &mut App) {
    let Some(dir) = view
        .read(cx)
        .database_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_owned)
    else {
        return;
    };
    let weak = view.downgrade();
    cx.spawn(async move |cx| {
        let request = dir.join("activate.request");
        let reminder = dir.join("open-reminder.request");
        loop {
            if (request.exists() && fs::remove_file(&request).is_ok()) || reminder.exists() {
                let tag = fs::read_to_string(&reminder)
                    .ok()
                    .filter(|_| fs::remove_file(&reminder).is_ok());
                if window
                    .update(cx, |_, window, cx| {
                        cx.activate(true);
                        activate_task_window(window);
                        if let Some(tag) = tag
                            && let Some(view) = weak.upgrade()
                        {
                            view.update(cx, |state, cx| {
                                state.open_notification(&tag);
                                cx.notify();
                            });
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
        }
    })
    .detach();
}

impl Prototype {
    pub(super) fn handle_action(
        &mut self,
        tag: &str,
        action: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            Some("complete") => self.complete_notification(tag, cx),
            Some("snooze-5") => self.snooze_notification(tag, 300),
            Some("snooze-15") => self.snooze_notification(tag, 900),
            Some("snooze-30") => self.snooze_notification(tag, 1800),
            Some("snooze-60") => self.snooze_notification(tag, 3600),
            _ => false,
        }
    }

    pub(super) fn start_scheduler(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut cycle = Cycle::default();
            #[cfg(windows)]
            let (health_tx, health_rx) = async_channel::unbounded::<(String, bool)>();
            #[cfg(windows)]
            let mut health_account: Option<String> = None;
            #[cfg(windows)]
            let mut health_pending = false;
            #[cfg(windows)]
            let mut health_checked: Option<Instant> = None;
            loop {
                if this
                    .update(cx, |state, cx| {
                        #[cfg(windows)]
                        if tray::ready() {
                            let account = state.accounts.first().cloned();
                            let id = account.as_ref().map(|account| account.id.clone());
                            if id.is_none() || id != health_account {
                                health_account = id.clone();
                                health_checked = None;
                                tray::connection_status(if id.is_some() {
                                    None
                                } else {
                                    Some(false)
                                });
                            }
                            while let Ok((checked_id, connected)) = health_rx.try_recv() {
                                health_pending = false;
                                if id.as_deref() == Some(checked_id.as_str()) {
                                    tray::connection_status(Some(connected));
                                }
                            }
                            if !health_pending
                                && health_checked
                                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(60))
                                && let Some(account) = account
                            {
                                health_checked = Some(Instant::now());
                                health_pending = true;
                                let sender = health_tx.clone();
                                std::thread::spawn(move || {
                                    let connected = (|| {
                                        let server =
                                            ServerUrl::parse(&account.server_url, false).ok()?;
                                        let password = read_password(&account.id).ok()?;
                                        let client =
                                            CalDav::new(&server, &account.username, password)
                                                .ok()?;
                                        client.discover().ok()?;
                                        Some(())
                                    })()
                                    .is_some();
                                    let _ = sender.send_blocking((account.id, connected));
                                });
                            }
                        }
                        let ready = state.removing_account.is_none()
                            && !state.discovery_in_progress
                            && state.remote_loading.is_empty()
                            && state.sync_loading.is_empty();
                        if cycle.tick(
                            Instant::now(),
                            state.runtime.minutes,
                            state.lists.iter().filter(|l| !l.local_only).count(),
                            ready,
                        ) {
                            state.scheduler_tick(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    fn toggle_service(&mut self, cx: &mut Context<Self>) {
        if self.runtime.busy || self.startup.busy {
            return;
        }
        let Some(dir) = self
            .database_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            return;
        };
        let on = !self.runtime.background;
        self.runtime.busy = true;
        self.runtime.error = None;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let result = configure(&dir, on);
            (registered(&dir), result)
        });
        cx.spawn(async move |this, cx| {
            let (enabled, result) = work.await;
            let _ = this.update(cx, |state, cx| {
                state.runtime.busy = false;
                if let Ok(value) = enabled {
                    state.runtime.background = value;
                }
                state.runtime.error = result
                    .err()
                    .map(|e| format!("Could not change background sync. {e}"));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn runtime_settings(
        &self,
        light: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                setting_switch(
                    "single-instance",
                    "Launch only one instance",
                    !self.runtime.multiple,
                    light,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(path) = &this.database_path {
                        let multiple = !this.runtime.multiple;
                        match set_flag(path, MULTIPLE, multiple) {
                            Ok(()) => {
                                this.runtime.multiple = multiple;
                                this.runtime.error = None;
                            }
                            Err(e) => this.runtime.error = Some(e.to_string()),
                        }
                        cx.notify();
                    }
                })),
            )
            .child(
                setting_switch(
                    "background-service",
                    "Background sync and notifications",
                    self.runtime.background,
                    light,
                )
                .disabled(self.runtime.busy || self.startup.busy)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_service(cx))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child(if self.runtime.busy {
                        "Updating background service…"
                    } else {
                        "Keep syncing and checking reminders after you quit NextTasks."
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child("Sync every")
                    .children(INTERVALS.into_iter().map(|minutes| {
                        let selected = self.runtime.minutes == minutes;
                        action_button(format!("sync-{minutes}"))
                            .selected(selected)
                            .when(selected, |b| b.bg(rgb(0x2357b7)).text_color(rgb(0xffffff)))
                            .child(format!("{minutes} min"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(dir) =
                                    this.database_path.as_deref().and_then(Path::parent)
                                {
                                    match fs::write(dir.join("sync-minutes"), minutes.to_string()) {
                                        Ok(()) => {
                                            this.runtime.minutes = minutes;
                                            this.runtime.error = None;
                                        }
                                        Err(e) => this.runtime.error = Some(e.to_string()),
                                    }
                                    cx.notify();
                                }
                            }))
                    })),
            )
            .when_some(self.runtime.error.clone(), |d, e| {
                d.child(div().text_sm().child(e))
            })
    }
}

#[derive(Default)]
struct Cycle {
    started: Option<Instant>,
    minutes: u64,
    remaining: usize,
}
impl Cycle {
    fn tick(&mut self, now: Instant, minutes: u64, lists: usize, ready: bool) -> bool {
        if self.minutes != minutes {
            self.minutes = minutes;
            self.started = None;
            self.remaining = 0;
        }
        if !ready {
            return false;
        }
        if self.remaining == 0
            && self
                .started
                .is_none_or(|start| now.duration_since(start) >= Duration::from_secs(minutes * 60))
        {
            self.started = Some(now);
            self.remaining = lists.max(1);
        }
        if self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn update_pauses_worker_until_exit_without_changing_preferences() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        register(dir, true).unwrap();
        let service = claim(dir, "service.lock").unwrap().unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !dir.join("update.lock").exists()
                    || claim(dir, "update.lock").unwrap().is_some()
                {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(25));
                }
                drop(service);
            });
            let update = pause_for_update(dir).unwrap();
            worker.join().unwrap();
            assert!(registered(dir).unwrap());
            assert!(claim(dir, "service.lock").unwrap().is_some());
            assert!(claim(dir, "update.lock").unwrap().is_none());
            drop(update);
            assert!(claim(dir, "update.lock").unwrap().is_some());
        });
    }

    #[test]
    fn launch_forwards_only_to_same_profile_and_respects_opt_out() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let dir = a.path();
        let Launch::Primary(owner) = launch(dir).unwrap() else {
            panic!()
        };
        assert!(matches!(launch(dir).unwrap(), Launch::Forwarded));
        assert!(dir.join("activate.request").exists());
        assert!(matches!(launch(b.path()).unwrap(), Launch::Primary(_)));
        fs::remove_file(dir.join("activate.request")).unwrap();
        set_flag(&dir.join("tasks.sqlite3"), MULTIPLE, true).unwrap();
        assert!(matches!(launch(dir).unwrap(), Launch::Secondary));
        assert!(!dir.join("activate.request").exists());
        drop(owner);
        assert!(matches!(launch(dir).unwrap(), Launch::Primary(_)));
    }

    #[test]
    fn service_and_timer_are_opt_in_and_profile_scoped() {
        let profile = tempfile::tempdir().unwrap();
        let dir = profile.path();
        let prefs = Preferences::load(dir);
        assert!(!prefs.background && !prefs.multiple);
        assert_eq!(prefs.minutes, 1);
        assert!(!dir.join("service.lock").exists());
        register(dir, true).unwrap();
        assert!(Preferences::load(dir).background);
        let service = claim(dir, "service.lock").unwrap().unwrap();
        assert!(claim(dir, "service.lock").unwrap().is_none());
        drop(service);
        configure(dir, false).unwrap();
        assert!(!registered(dir).unwrap());
        for (raw, expected) in [("0", 1), ("abc", 1), ("15", 15), ("60", 60)] {
            fs::write(dir.join("sync-minutes"), raw).unwrap();
            assert_eq!(Preferences::load(dir).minutes, expected);
        }
    }

    #[test]
    fn cycle_yields_for_uploads_and_applies_new_interval_live() {
        let t = Instant::now();
        let mut cycle = Cycle::default();
        assert!(cycle.tick(t, 5, 2, true));
        assert!(!cycle.tick(t, 5, 2, false));
        assert!(cycle.tick(t, 5, 2, true));
        assert!(!cycle.tick(t + Duration::from_secs(299), 5, 2, true));
        assert!(cycle.tick(t + Duration::from_secs(300), 5, 2, true));
        assert!(cycle.tick(t + Duration::from_secs(301), 1, 1, true));
        assert!(!cycle.tick(t + Duration::from_secs(360), 1, 1, true));
        assert!(cycle.tick(t + Duration::from_secs(361), 1, 1, true));
    }
}
