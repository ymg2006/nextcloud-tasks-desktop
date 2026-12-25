use super::*;
use tasks_core::TaskDetails;
use tasks_ical::TaskEdit;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Property {
    Start,
    Progress,
    Location,
    Tags,
    Url,
    Status,
    Class,
}
impl Property {
    fn label(self) -> &'static str {
        match self {
            Self::Start => "Start date",
            Self::Progress => "Progress (%)",
            Self::Location => "Location",
            Self::Tags => "Tags",
            Self::Url => "Link",
            Self::Status => "Status",
            Self::Class => "Privacy",
        }
    }
    fn value(self, d: &TaskDetails) -> String {
        match self {
            Self::Start => d.start_date.clone().unwrap_or_default(),
            Self::Progress => d.percent.to_string(),
            Self::Location => d.location.clone(),
            Self::Tags => d.tags.clone(),
            Self::Url => d.url.clone(),
            Self::Status => d.status.clone(),
            Self::Class => d.class.clone(),
        }
    }
    fn edit(self, s: &str) -> Result<TaskEdit, &'static str> {
        let s = s.trim();
        Ok(match self {
            Self::Start => TaskEdit::Start((!s.is_empty()).then(|| s.to_owned())),
            Self::Progress => TaskEdit::Percent(
                s.parse::<u8>()
                    .ok()
                    .filter(|n| *n <= 100)
                    .ok_or("Enter a percentage from 0 to 100.")?,
            ),
            Self::Location => TaskEdit::Location(s.into()),
            Self::Tags => TaskEdit::Categories(
                s.split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect(),
            ),
            Self::Url => {
                if !s.is_empty() && !s.starts_with("https://") && !s.starts_with("http://") {
                    return Err("Use a full HTTP or HTTPS address.");
                }
                TaskEdit::Url(s.into())
            }
            Self::Status => TaskEdit::Status(s.into()),
            Self::Class => TaskEdit::Class(s.into()),
        })
    }
}
#[derive(Default)]
pub(super) struct Editor {
    pub(super) start: Option<Entity<InputState>>,
    text: Option<Entity<InputState>>,
    editing: Option<(Property, Target)>,
    pub(super) expanded: bool,
    saving: bool,
}
impl Editor {
    pub(super) fn init(&mut self, window: &mut Window, cx: &mut App) {
        self.start = Some(cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD")));
        self.text = Some(cx.new(|cx| InputState::new(window, cx)));
    }
    pub(super) fn busy(&self) -> bool {
        self.editing.is_some() || self.saving
    }
    fn input(&self, key: Property) -> Option<Entity<InputState>> {
        if key == Property::Start {
            self.start.clone()
        } else {
            self.text.clone()
        }
    }
}
#[derive(Clone)]
pub(super) enum Target {
    Local(String, TaskDetails),
    Remote(String, String),
}
impl Target {
    pub(super) fn local(store: &Store, task: &Task) -> Option<Self> {
        if task.recurrence_rule.is_some() {
            return None;
        }
        Some(Self::Local(
            task.id.clone(),
            store.task_details(&task.id).ok()?,
        ))
    }
    pub(super) fn remote(task: &RemoteTask) -> Option<Self> {
        (!task.unavailable
            && task.deletion_id.is_none()
            && task.todo.recurrence_rule.is_none()
            && task.todo.recurrence_id.is_none()
            && !task.todo.has_recurrence_dates)
            .then(|| Self::Remote(task.url.clone(), task.etag.clone()))
    }
}
fn local_edit(mut d: TaskDetails, edit: TaskEdit) -> TaskDetails {
    match edit {
        TaskEdit::Start(v) => d.start_date = v,
        TaskEdit::Status(v) => {
            d.percent = match v.as_str() {
                "COMPLETED" => 100,
                "IN-PROCESS" => d.percent.clamp(1, 99),
                _ => 0,
            };
            d.status = v
        }
        TaskEdit::Percent(v) => {
            d.percent = v;
            d.status = match v {
                0 => "NEEDS-ACTION",
                100 => "COMPLETED",
                _ => "IN-PROCESS",
            }
            .into()
        }
        TaskEdit::Location(v) => d.location = v,
        TaskEdit::Categories(v) => d.tags = v.join(", "),
        TaskEdit::Class(v) => d.class = v,
        TaskEdit::Url(v) => d.url = v,
        TaskEdit::Parent(v) => d.parent_id = v,
    }
    d
}
fn from_todo(t: &Todo) -> TaskDetails {
    TaskDetails {
        start_date: t
            .start
            .as_ref()
            .and_then(|v| {
                chrono::NaiveDate::parse_from_str(v.value.split('T').next()?, "%Y%m%d").ok()
            })
            .map(|d| d.to_string()),
        percent: t
            .percent_complete
            .as_ref()
            .and_then(|v| v.value.parse().ok())
            .unwrap_or_default(),
        location: t.location.clone().unwrap_or_default(),
        tags: t.categories.join(", "),
        url: t.url.as_ref().map(|v| v.value.clone()).unwrap_or_default(),
        class: t.class.clone().unwrap_or_default(),
        status: t.status.clone().unwrap_or_else(|| "NEEDS-ACTION".into()),
        parent_id: t.parent_uids.first().cloned(),
    }
}

pub(super) enum Action {
    Edit(TaskEdit),
    Move(TaskList),
}
impl Prototype {
    pub(super) fn properties(&self, light: bool, cx: &mut Context<Self>) -> gpui::Div {
        let mut panel = div().flex().flex_col().flex_shrink_0().gap_1();
        if self.editing_remote
            || self.editing_description
            || self.editing_due
            || self.editing_reminder
        {
            return panel;
        }
        let (target, d) = if let Some(t) = &self.selected_remote {
            let Some(target) = Target::remote(t) else {
                return panel;
            };
            if !self
                .lists
                .iter()
                .any(|l| Some(&l.id) == self.selected_list.as_ref() && l.writable == Some(true))
            {
                return panel;
            }
            (target, from_todo(&t.todo))
        } else if let Some(task) = &self.selected_task
            && let Some(target @ Target::Local(..)) = self
                .store
                .as_ref()
                .and_then(|store| Target::local(store, task))
        {
            let Target::Local(_, ref data) = target else {
                unreachable!()
            };
            (target.clone(), data.clone())
        } else {
            return panel;
        };
        if self.editor.saving {
            return panel.child("Saving changes…");
        }
        if let Some((key, _)) = &self.editor.editing {
            let key = *key;
            let Some(input) = self.editor.input(key) else {
                return panel;
            };
            panel = panel.child(div().text_sm().child(key.label()));
            if key == Property::Tags {
                panel = panel.child(div().text_xs().child("Separate tags with commas"))
            }
            let options: &[(&str, &str)] = match key {
                Property::Status => &[
                    ("Not started", "NEEDS-ACTION"),
                    ("In progress", "IN-PROCESS"),
                    ("Completed", "COMPLETED"),
                    ("Cancelled", "CANCELLED"),
                ],
                Property::Class => &[
                    ("Public", "PUBLIC"),
                    ("Private", "PRIVATE"),
                    ("Confidential", "CONFIDENTIAL"),
                ],
                _ => &[],
            };
            for &(label, value) in options {
                panel = panel.child(
                    page_button(format!("set-{value}"), light, ButtonStyle::Secondary)
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.save_property(value, cx))),
                );
            }
            if options.is_empty() {
                panel = panel.child(text_field(&input, light, cx)).child(
                    page_button("property-save", light, ButtonStyle::Primary)
                        .child("Save")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let value = input.read(cx).value().to_string();
                            this.save_property(&value, cx);
                        })),
                );
            }
            return panel.child(
                page_button("property-cancel", light, ButtonStyle::Secondary)
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.editor.editing = None;
                        this.error = None;
                        cx.notify()
                    })),
            );
        }
        panel = panel.child(
            page_button("properties", light, ButtonStyle::Secondary)
                .child(if self.editor.expanded {
                    "Hide properties"
                } else {
                    "More properties…"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.editor.expanded = !this.editor.expanded;
                    cx.notify()
                })),
        );
        if !self.editor.expanded {
            return panel;
        }
        if matches!(target, Target::Remote(..)) {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(rgb(palette(light, MUTED)))
                    .child("Changes save directly to Nextcloud while online."),
            )
        }
        for key in [
            Property::Start,
            Property::Status,
            Property::Progress,
            Property::Location,
            Property::Tags,
            Property::Url,
            Property::Class,
        ] {
            let target = target.clone();
            let value = key.value(&d);
            let name = key.label();
            let display = match value.as_str() {
                "NEEDS-ACTION" => "Not started",
                "IN-PROCESS" => "In progress",
                "CANCELLED" => "Cancelled",
                "COMPLETED" => "Completed",
                "" => "Add",
                other => other,
            };
            panel = panel.child(
                action_button(format!("edit-{name}"))
                    .text_sm()
                    .gap_2()
                    .child(name)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(rgb(palette(light, ACCENT)))
                            .child(display.to_owned()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.can_change_selection()
                            && let Some(input) = this.editor.input(key)
                        {
                            this.editor.editing = Some((key, target.clone()));
                            input.update(cx, |i, cx| {
                                i.set_value(&value, window, cx);
                                if !matches!(key, Property::Status | Property::Class) {
                                    i.focus(window, cx);
                                }
                            });
                        }
                        cx.notify()
                    })),
            )
        }
        if d.parent_id.is_some() {
            panel = panel.child(
                page_button("remove-parent", light, ButtonStyle::Secondary)
                    .child("Make independent")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_change_selection() {
                            this.apply_action(
                                target.clone(),
                                Action::Edit(TaskEdit::Parent(None)),
                                cx,
                            )
                        }
                        cx.notify()
                    })),
            )
        }
        panel
    }
    fn save_property(&mut self, value: &str, cx: &mut Context<Self>) {
        if let Some((key, target)) = self.editor.editing.clone() {
            match key.edit(value) {
                Ok(edit) => self.apply_action(target, Action::Edit(edit), cx),
                Err(message) => self.error = Some(message.into()),
            }
        }
        cx.notify();
    }
    pub(super) fn apply_action(&mut self, target: Target, action: Action, cx: &mut Context<Self>) {
        if !self.allow_mutation() || self.editor.saving {
            return;
        }
        let Some(list) = self
            .lists
            .iter()
            .find(|l| Some(&l.id) == self.selected_list.as_ref())
            .cloned()
        else {
            return;
        };
        if let Target::Local(id, expected) = target {
            let Action::Edit(edit) = action else {
                self.error = Some("Sync this task before moving it to another list.".into());
                return;
            };
            let next = local_edit(expected.clone(), edit);
            if let Some(store) = &mut self.store {
                match store.set_local_task_details(&id, &expected, &next) {
                    Ok(()) => {
                        self.editor.editing = None;
                        let selection = self.selected_task.as_ref().map(|t| t.id.clone());
                        self.load_page(self.page);
                        self.selected_task = self
                            .tasks
                            .iter()
                            .find(|t| Some(&t.id) == selection.as_ref())
                            .cloned();
                    }
                    Err(e) => self.error = Some(format!("Cannot save changes. {e}")),
                }
            }
            return;
        }
        let Target::Remote(url, etag) = target else {
            return;
        };
        if !self.sync_loading.is_empty() || !self.remote_loading.is_empty() {
            self.error = Some("Wait for synchronization to finish, then save again.".into());
            return;
        }
        let (Some(path), Some(lease)) = (self.database_path.clone(), self.data_lock.clone()) else {
            return;
        };
        let destination = match &action {
            Action::Move(l) => Some(l.clone()),
            _ => None,
        };
        self.editor.saving = true;
        self.error = None;
        self.sync_loading.insert(list.id.clone());
        if let Some(dest) = &destination {
            self.sync_loading.insert(dest.id.clone());
        }
        let source = list.clone();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _lease = lease;
            let result = (|| -> Result<_, String> {
                let mut store = Store::open(path).map_err(|e| e.to_string())?;
                let password = read_password(&source.account_id).map_err(|e| e.to_string())?;
                match action {
                    Action::Edit(edit) => tasks_sync::edit_remote_task(
                        &mut store,
                        tasks_sync::ObservedTask {
                            account_id: &source.account_id,
                            list_id: &source.id,
                            resource_url: &url,
                            expected_etag: &etag,
                        },
                        &edit,
                        false,
                        password,
                    ),
                    Action::Move(dest) => tasks_sync::move_remote_task(
                        &mut store,
                        tasks_sync::ObservedTask {
                            account_id: &source.account_id,
                            list_id: &source.id,
                            resource_url: &url,
                            expected_etag: &etag,
                        },
                        &dest.id,
                        false,
                        password,
                    ),
                }
                .map_err(|e| e.to_string())
            })();
            let _ = tx.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            let result = rx.recv().await.unwrap_or_else(|_| {
                Err("Connection interrupted. Review the task before retrying.".into())
            });
            let _ = this.update(cx, |state, cx| {
                state.editor.saving = false;
                state.sync_loading.remove(&list.id);
                if let Some(dest) = destination {
                    state.sync_loading.remove(&dest.id);
                    state.load_remote(dest, cx)
                }
                use tasks_sync::CreationOutcome::*;
                state.error = match result {
                    Ok(Confirmed) => {
                        state.editor.editing = None;
                        state.selected_remote = None;
                        None
                    }
                    Ok(Conflict) => {
                        state.editor.editing = None;
                        Some(
                            "The server task changed. Reopen it to review the current version."
                                .into(),
                        )
                    }
                    Ok(NeedsReconciliation) => {
                        state.editor.editing = None;
                        Some(
                            "Save outcome unknown. Review the refreshed task before retrying."
                                .into(),
                        )
                    }
                    Ok(Rejected(code)) => {
                        Some(format!("Nextcloud rejected the change (HTTP {code})."))
                    }
                    Err(e) => Some(format!("Could not confirm changes. {e}")),
                };
                state.load_remote(list, cx);
                cx.notify();
            });
        })
        .detach();
    }
}
#[test]
fn progress_updates_status_and_reopens_completed_tasks() {
    let done = local_edit(TaskDetails::default(), TaskEdit::Percent(100));
    assert_eq!(done.status, "COMPLETED");
    let active = local_edit(done, TaskEdit::Percent(32));
    assert_eq!(active.status, "IN-PROCESS");
    assert!(Property::Progress.edit("101").is_err());
}
