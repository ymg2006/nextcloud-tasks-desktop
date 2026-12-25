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
            Self::Closed => "Completed",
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
                    .child(kind.name())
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
