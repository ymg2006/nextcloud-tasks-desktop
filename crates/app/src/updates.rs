use super::*;
use release_client::Release;
use std::process::Command;

const RELEASES: &str = "https://github.com/ymg2006/nextcloud-tasks-desktop/releases";

#[derive(Default)]
pub(super) struct Updates {
    phase: Phase,
    error: Option<String>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Checking,
    Current,
    Available(Release),
    Downloading,
    Ready(Release, tempfile::TempDir),
    Preparing,
}

fn installer(path: &Path) -> Command {
    #[cfg(windows)]
    {
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut cmd = Command::new(PathBuf::from(system).join("System32").join("msiexec.exe"));
        cmd.arg("/i").arg(path).arg("/norestart");
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "/usr/bin/xdg-open"
        });
        cmd.arg(path);
        cmd
    }
}

impl Prototype {
    pub(super) fn update_settings(&self, light: bool, cx: &mut Context<Self>) -> gpui::Div {
        let (message, label, busy) = match &self.updates.phase {
            Phase::Idle => (
                "Check GitHub Releases for a newer stable version.".into(),
                "Check for updates",
                false,
            ),
            Phase::Checking => ("Checking GitHub Releases…".into(), "Checking…", true),
            Phase::Current => ("You’re up to date.".into(), "Check again", false),
            Phase::Available(release) => (
                format!("Version {} is available.", release.version),
                "Download update",
                false,
            ),
            Phase::Downloading => (
                "Downloading and verifying the installer…".into(),
                "Downloading…",
                true,
            ),
            Phase::Ready(release, _) => (
                format!(
                    "Version {} verified. Save your work before quitting. Reopen NextTasks after installation.",
                    release.version
                ),
                "Quit and install",
                false,
            ),
            Phase::Preparing => ("Preparing the installer…".into(), "Preparing…", true),
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(format!(
                "NextTasks v{} · Installed",
                env!("CARGO_PKG_VERSION")
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child(message),
            );
        if let Some(error) = &self.updates.error {
            panel = panel.child(
                div()
                    .text_sm()
                    .text_color(rgb(if light { 0xa8212b } else { 0xffacb2 }))
                    .child(error.clone()),
            );
        }
        let notes = match &self.updates.phase {
            Phase::Available(r) | Phase::Ready(r, _) => format!("{RELEASES}/tag/v{}", r.version),
            _ => RELEASES.into(),
        };
        panel.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    page_button("update-action", light, ButtonStyle::Primary)
                        .child(label)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.update_action(cx))),
                )
                .child(
                    page_button("release-notes", light, ButtonStyle::Secondary)
                        .child("Release notes")
                        .on_click(move |_, _, cx| cx.open_url(&notes)),
                ),
        )
    }

    fn update_action(&mut self, cx: &mut Context<Self>) {
        self.updates.error = None;
        match &self.updates.phase {
            Phase::Idle | Phase::Current => {
                self.updates.phase = Phase::Checking;
                let check = cx
                    .background_executor()
                    .spawn(async { release_client::check() });
                cx.spawn(async move |this, cx| {
                    let result = check.await;
                    let _ = this.update(cx, |state, cx| {
                        state.updates.phase = match result {
                            Ok(Some(release)) => Phase::Available(release),
                            Ok(None) => Phase::Current,
                            Err(error) => {
                                state.updates.error =
                                    Some(format!("Could not check for updates. {error}"));
                                Phase::Idle
                            }
                        };
                        cx.notify();
                    });
                })
                .detach();
            }
            Phase::Available(release) => {
                let release = release.clone();
                self.updates.phase = Phase::Downloading;
                let download = cx.background_executor().spawn(async move {
                    let result = tempfile::Builder::new()
                        .prefix("nexttasks-update-")
                        .tempdir()
                        .map_err(|e| e.to_string())
                        .and_then(|dir| release.download(dir.path()).map(|_| dir));
                    (release, result)
                });
                cx.spawn(async move |this, cx| {
                    let (release, result) = download.await;
                    let _ = this.update(cx, |state, cx| {
                        state.updates.phase = match result {
                            Ok(dir) => Phase::Ready(release, dir),
                            Err(error) => {
                                state.updates.error = Some(format!("Download failed. {error}"));
                                Phase::Available(release)
                            }
                        };
                        cx.notify();
                    });
                })
                .detach();
            }
            Phase::Ready(..) => self.install_update(cx),
            _ => return,
        }
        cx.notify();
    }

    fn update_blocked(&self) -> bool {
        self.login_in_progress
            || self.discovery_in_progress
            || self.removing_account.is_some()
            || self.startup.busy
            || self.runtime.busy
            || self.reminders_loading
            || !self.remote_loading.is_empty()
            || !self.sync_loading.is_empty()
            || self.sharing.as_ref().is_some_and(|s| s.busy)
            || self.editor.busy()
            || self.editing_remote
            || self.editing_description
            || self.editing_due
            || self.editing_reminder
    }

    fn install_update(&mut self, cx: &mut Context<Self>) {
        const BUSY: &str = "Finish editing or wait for sync to finish, then try again.";
        if self.update_blocked() {
            self.updates.error = Some(BUSY.into());
            return;
        }
        let Phase::Ready(release, dir) =
            std::mem::replace(&mut self.updates.phase, Phase::Preparing)
        else {
            unreachable!()
        };
        let profile = self
            .database_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned);
        let prepare = cx.background_executor().spawn(async move {
            let path = dir.path().join(&release.filename);
            let result = release.verify(&path).and_then(|()| {
                profile
                    .as_deref()
                    .map(runtime::pause_for_update)
                    .transpose()
                    .map_err(|e| e.to_string())
            });
            (release, dir, path, profile, result)
        });
        cx.spawn(async move |this, cx| {
            let (release, dir, path, profile, result) = prepare.await;
            let _ = this.update(cx, |state, cx| {
                match result {
                    Err(error) => {
                        state.updates.error =
                            Some(format!("Could not prepare the update. {error}"));
                        state.updates.phase = Phase::Idle;
                    }
                    Ok(lease) => {
                        let outcome = if state.update_blocked() {
                            Err(BUSY.to_owned())
                        } else {
                            installer(&path)
                                .spawn()
                                .map(|_| ())
                                .map_err(|e| format!("Could not open the installer. {e}"))
                        };
                        if let Err(error) = outcome {
                            drop(lease);
                            state.updates.phase = Phase::Ready(release, dir);
                            state.updates.error = Some(error);
                            if let Some(profile) = profile
                                && runtime::Preferences::load(&profile).background
                                && let Err(e) = runtime::ensure_service(&profile)
                            {
                                state.updates.error = Some(format!(
                                    "Update stopped. Could not restart background sync. {e}"
                                ));
                            }
                        } else {
                            // The OS installer reads the package after this process exits.
                            let _ = dir.keep();
                            cx.quit();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installer_receives_package_as_a_single_argument() {
        let path = Path::new("profile with spaces/a & b.msi");
        let command = installer(path);
        assert!(command.get_args().any(|arg| arg == path));
        #[cfg(windows)]
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["/i", "profile with spaces/a & b.msi", "/norestart"]
        );
    }
}
