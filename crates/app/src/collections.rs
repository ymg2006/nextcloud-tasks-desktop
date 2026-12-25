use super::*;
use chrono::NaiveDate;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Collection {
    Important,
    Today,
    Week,
    Current,
    All,
    Closed,
}
impl Collection {
    fn name(self) -> &'static str {
        match self {
            Self::Important => "Important",
            Self::Current => "Current",
            Self::Today => "Today",
            Self::Week => "Next 7 days",
            Self::All => "All open",
            Self::Closed => "Closed tasks",
        }
    }
    pub(super) fn includes(
        self,
        closed: bool,
        priority: u8,
        start: Option<&str>,
        due: Option<&str>,
        today: NaiveDate,
    ) -> bool {
        if closed || self == Self::Closed {
            return closed && self == Self::Closed;
        }
        let day = |s: &str| {
            let v = s.split('T').next()?;
            NaiveDate::parse_from_str(
                v,
                if v.contains('-') {
                    "%Y-%m-%d"
                } else {
                    "%Y%m%d"
                },
            )
            .ok()
        };
        let start = start.and_then(day);
        let due = due.and_then(day);
        match self {
            Self::All => true,
            Self::Closed => false,
            Self::Important => (1..=4).contains(&priority),
            Self::Current => start.is_none_or(|d| d <= today) || due.is_some_and(|d| d <= today),
            Self::Today | Self::Week => [start, due]
                .into_iter()
                .flatten()
                .any(|d| (d - today).num_days() < if self == Self::Today { 1 } else { 7 }),
        }
    }
}

impl Prototype {
    pub(super) fn collection_menu(&self, light: bool, cx: &Context<Self>) -> gpui::Div {
        let mut menu = div().flex().flex_col().flex_shrink_0().gap_1().mt_3();
        for kind in KINDS {
            if self.preferences.hidden & kind.bit() != 0 {
                continue;
            }
            menu = menu.child(
                action_button(format!("smart-{}", kind.name()))
                    .px_3()
                    .text_sm()
                    .when(self.collection == Some(kind), |b| {
                        b.bg(rgb(palette(light, SURFACE)))
                            .text_color(rgb(palette(light, ACCENT)))
                    })
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(kind.name())
                    .when_some(self.badges.total(kind), |button, count| {
                        button.child(badge(count, self.collection == Some(kind), light))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_change_selection() {
                            this.selected_task = None;
                            this.selected_remote = None;
                            this.screen = Screen::Tasks;
                            this.run_search(String::new(), Some(kind), cx)
                        }
                        cx.notify()
                    })),
            );
        }
        menu
    }
    pub(super) fn collection_page(
        &self,
        kind: Collection,
        light: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let hits = self.search_results.as_deref().unwrap_or_default();
        let mut page = div()
            .id("collection")
            .flex_1()
            .min_w_0()
            .p_6()
            .flex()
            .flex_col()
            .gap_2()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(kind.name()),
                    )
                    .child(
                        page_button("refresh-collection", light, ButtonStyle::Secondary)
                            .child("Refresh")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_search(String::new(), Some(kind), cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child(if self.search_loading {
                        "Checking cached lists…".into()
                    } else {
                        format!("{} tasks across cached lists", hits.len())
                    }),
            );
        if let Some(error) = &self.error {
            page = page.child(error.clone())
        }
        for (index, hit) in hits.iter().cloned().enumerate() {
            page = page.child(
                action_button(format!("collection-{index}"))
                    .bg(rgb(palette(light, SURFACE)))
                    .p_3()
                    .child(div().truncate().child(hit.label.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_search_hit(hit.clone());
                        cx.notify();
                    })),
            )
        }
        page
    }
}
#[test]
fn overdue_and_priority_boundaries() {
    use Collection::*;
    let d = NaiveDate::from_ymd_opt(2028, 2, 27).unwrap();
    assert!(Today.includes(false, 0, None, Some("20280226"), d));
    assert!(Week.includes(false, 0, Some("20280304T170000Z"), None, d));
    assert!(!Week.includes(false, 0, None, Some("2028-03-05"), d));
    assert!(Important.includes(false, 4, None, None, d));
    assert!(!Important.includes(false, 5, None, None, d));
    assert!(!Current.includes(false, 0, Some("20280401"), None, d));
    assert!(Closed.includes(true, 0, None, None, d));
}

const KINDS: [Collection; 6] = [
    Collection::Important,
    Collection::Today,
    Collection::Week,
    Collection::Current,
    Collection::All,
    Collection::Closed,
];
impl Collection {
    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(super) struct Preferences {
    hidden: u8,
    pub(super) default_list: String,
}
impl Preferences {
    pub(super) fn load(path: &Path) -> Self {
        let Ok(value) = std::fs::read_to_string(path.with_file_name("task-navigation")) else {
            return Self::default();
        };
        let mut lines = value.lines();
        Self {
            hidden: lines
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or_default(),
            default_list: lines.next().unwrap_or_default().into(),
        }
    }
    fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(
            path.with_file_name("task-navigation"),
            format!("{}\n{}", self.hidden, self.default_list),
        )
    }
}
impl Prototype {
    fn save_navigation(&mut self, preferences: Preferences) {
        let Some(path) = self.database_path.as_deref() else {
            return;
        };
        match preferences.save(path) {
            Ok(()) => {
                self.preferences = preferences;
                self.error = None
            }
            Err(error) => self.error = Some(format!("Cannot save navigation settings. {error}")),
        }
    }
    pub(super) fn navigation_settings(&self, light: bool, cx: &Context<Self>) -> gpui::Div {
        let mut panel = div().flex().flex_col().gap_1().mt_3().child(
            div()
                .text_sm()
                .text_color(rgb(palette(light, MUTED)))
                .child("Show in sidebar"),
        );
        for kind in KINDS {
            panel = panel.child(
                setting_switch(
                    kind.name(),
                    kind.name(),
                    self.preferences.hidden & kind.bit() == 0,
                    light,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut next = this.preferences.clone();
                    next.hidden ^= kind.bit();
                    this.save_navigation(next);
                    cx.notify();
                })),
            )
        }
        if !self.lists.is_empty() {
            panel = panel.child(
                div()
                    .mt_3()
                    .text_sm()
                    .text_color(rgb(palette(light, MUTED)))
                    .child("Open at startup"),
            );
            let current = self
                .lists
                .iter()
                .find(|l| l.id == self.preferences.default_list);
            for (id, name) in std::iter::once((String::new(), "First available list".to_owned()))
                .chain(self.lists.iter().map(|l| {
                    let account = self
                        .accounts
                        .iter()
                        .find(|a| a.id == l.account_id)
                        .map_or("", |a| a.username.as_str());
                    (l.id.clone(), format!("{} · {account}", l.title))
                }))
            {
                let active = current.map_or("", |l| l.id.as_str()) == id;
                panel = panel.child(
                    action_button(format!("startup-{id}"))
                        .text_sm()
                        .child(if active { "●" } else { "○" })
                        .gap_2()
                        .child(name)
                        .when(active, |b| b.text_color(rgb(palette(light, ACCENT))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut next = this.preferences.clone();
                            next.default_list = id.clone();
                            this.save_navigation(next);
                            cx.notify()
                        })),
                )
            }
        }
        panel
    }
}
#[test]
fn navigation_preferences_survive_restart() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("tasks.sqlite3");
    let prefs = Preferences {
        hidden: Collection::Today.bit() | Collection::All.bit(),
        default_list: "work".into(),
    };
    prefs.save(&db).unwrap();
    assert_eq!(Preferences::load(&db), prefs);
}

pub(super) fn badge(count: usize, active: bool, light: bool) -> gpui::Div {
    div()
        .flex_shrink_0()
        .min_w(px(23.))
        .px_1()
        .rounded_full()
        .text_center()
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .bg(rgb(if active {
            palette(light, ACCENT)
        } else if light {
            0xe2e9f4
        } else {
            0x2a3749
        }))
        .text_color(rgb(if active {
            if light { 0xffffff } else { 0x10141b }
        } else {
            palette(light, FOREGROUND)
        }))
        .child(count.to_string())
}

#[derive(Default)]
pub(super) struct Counts {
    totals: [usize; 6],
    lists: HashMap<String, usize>,
}

pub(super) struct Facts<'a> {
    pub closed: bool,
    pub priority: u8,
    pub start: Option<&'a str>,
    pub due: Option<&'a str>,
}

impl<'a> Facts<'a> {
    pub(super) fn remote(task: &'a RemoteTask) -> Option<Self> {
        if task.unavailable || task.deletion_id.is_some() {
            return None;
        }
        let todo = &task.todo;
        Some(Self {
            closed: matches!(todo.status.as_deref(), Some("COMPLETED" | "CANCELLED")),
            priority: todo
                .priority
                .as_ref()
                .and_then(|v| v.value.parse().ok())
                .unwrap_or_default(),
            start: todo.start.as_ref().map(|d| d.value.as_str()),
            due: todo.due.as_ref().map(|d| d.value.as_str()),
        })
    }

    pub(super) fn matches(&self, kind: Collection, day: NaiveDate) -> bool {
        kind.includes(self.closed, self.priority, self.start, self.due, day)
    }
}
impl Counts {
    fn load(store: &Store, day: NaiveDate) -> Result<Self, String> {
        let mut counts = Self::default();
        store
            .visit_local_task_states(|list, closed, priority, start, due| {
                counts.add(
                    list,
                    Facts {
                        closed,
                        priority,
                        start,
                        due,
                    },
                    day,
                )
            })
            .map_err(|e| e.to_string())?;
        for account in store.accounts().map_err(|e| e.to_string())? {
            for list in store
                .lists(&account.id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|l| !l.local_only)
            {
                for task in remote_view(store, &list.id)?.tasks {
                    if let Some(facts) = Facts::remote(&task) {
                        counts.add(&list.id, facts, day)
                    }
                }
            }
        }
        Ok(counts)
    }

    pub(super) fn add(&mut self, list: &str, task: Facts<'_>, day: NaiveDate) {
        for kind in KINDS {
            if task.matches(kind, day) {
                self.totals[kind as usize] += 1;
            }
        }
        if !task.closed {
            if let Some(n) = self.lists.get_mut(list) {
                *n += 1
            } else {
                self.lists.insert(list.into(), 1);
            }
        }
    }
}

type Stamp = ((u64, i64), NaiveDate);
#[derive(Default)]
pub(super) struct Badges {
    stamp: Option<Stamp>,
    counts: Option<Counts>,
    loading: bool,
    retry_after: Option<std::time::Instant>,
}
impl Badges {
    pub(super) fn total(&self, kind: Collection) -> Option<usize> {
        self.counts.as_ref().map(|c| c.totals[kind as usize])
    }
    pub(super) fn list(&self, id: &str) -> Option<usize> {
        self.counts
            .as_ref()
            .map(|c| c.lists.get(id).copied().unwrap_or_default())
    }
}

impl Prototype {
    fn badge_stamp(&self) -> Option<Stamp> {
        Some((
            self.store.as_ref()?.change_stamp().ok()?,
            chrono::Local::now().date_naive(),
        ))
    }

    pub(super) fn refresh_badges(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_hidden || self.badges.loading {
            return;
        }
        if self.lists.is_empty() {
            self.badges = Badges::default();
            return;
        }
        let Some(stamp) = self.badge_stamp() else {
            return;
        };
        if self.badges.stamp == Some(stamp)
            || self
                .badges
                .retry_after
                .is_some_and(|time| time > std::time::Instant::now())
        {
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            return;
        };
        self.badges.loading = true;
        let worker = cx.background_executor().spawn(async move {
            let _lease = lease;
            let store = Store::open(path).ok()?;
            Counts::load(&store, stamp.1).ok()
        });
        cx.spawn(async move |this, cx| {
            let counts = worker.await;
            let _ = this.update(cx, |state, cx| {
                state.badges.loading = false;
                if state.badge_stamp() == Some(stamp) {
                    state.badges.retry_after = counts
                        .is_none()
                        .then(|| std::time::Instant::now() + std::time::Duration::from_secs(5));
                    state.badges.stamp = counts.as_ref().map(|_| stamp);
                    state.badges.counts = counts;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[test]
fn badges_match_collections_across_pages_and_closed_tasks() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alex")
        .unwrap();
    let first = store.create_list(&account, "Work").unwrap();
    let second = store.create_list(&account, "Home").unwrap();
    let stamp = store.change_stamp().unwrap();
    store.create_tasks(&first, &["Task"; 103]).unwrap();
    let done = store.create_task(&first, "Done").unwrap();
    store.set_local_task_completion(&done, false, true).unwrap();
    let planned = store.create_task(&second, "Appointment").unwrap();
    store
        .set_unsent_task_due_date(&planned, None, Some("2026-03-01"))
        .unwrap();
    let cancelled = store.create_task(&second, "Cancelled").unwrap();
    let before = store.task_details(&cancelled).unwrap();
    let mut next = before.clone();
    next.status = "CANCELLED".into();
    store
        .set_local_task_details(&cancelled, &before, &next)
        .unwrap();
    assert_ne!(stamp, store.change_stamp().unwrap());
    let today = chrono::Local::now().date_naive();
    let counts = Counts::load(&store, today).unwrap();
    assert_eq!(counts.lists[&first], 103);
    assert_eq!(counts.lists[&second], 1);
    assert_eq!(counts.totals[Collection::Closed as usize], 2);
    for kind in KINDS {
        assert_eq!(
            counts.totals[kind as usize],
            search_cached_tasks(&store, "", Some(kind)).unwrap().0.len()
        );
    }
}

#[test]
fn badges_include_server_cache_and_new_local_tasks_once() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alex")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/work/", "Work")
        .unwrap();
    let server=tasks_core::RemoteResource{
        url:"https://example.test/work/a.ics".into(),etag:"\"etag\"".into(),
        icalendar:b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:a\r\nSUMMARY:Lunch\r\nPRIORITY:1\r\nDUE;VALUE=DATE:20260101\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, &[server])
        .unwrap();
    store.create_task(&list, "Local").unwrap();
    let counts = Counts::load(&store, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()).unwrap();
    assert_eq!(counts.lists[&list], 2);
    assert_eq!(counts.totals[Collection::Important as usize], 1);
    assert_eq!(counts.totals[Collection::Today as usize], 1);
}
