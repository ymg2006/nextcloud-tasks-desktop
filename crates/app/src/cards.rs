use super::*;

pub(super) fn reminder_draft(saved: Option<i64>, planned: Option<&str>) -> String {
    if let Some(time) = saved {
        return format_reminder_time(time).unwrap_or_default();
    }
    planned
        .and_then(|raw| raw.split('T').next())
        .and_then(|day| {
            chrono::NaiveDate::parse_from_str(
                day,
                if day.contains('-') {
                    "%Y-%m-%d"
                } else {
                    "%Y%m%d"
                },
            )
            .ok()
        })
        .filter(|day| *day >= chrono::Local::now().date_naive())
        .map(|day| format!("{day} 09:00"))
        .unwrap_or_default()
}

pub(super) fn device_time(
    store: Option<&Store>,
    list: Option<&str>,
    task: &RemoteTask,
) -> Option<Option<i64>> {
    let (store, list) = (store?, list?);
    match store
        .linked_local_reminder(list, &task.url, &task.todo.uid)
        .ok()?
    {
        Some((_, time)) => Some(time),
        None => store
            .remote_local_reminder(list, &task.url, &task.todo.uid)
            .ok(),
    }
}

struct Card<'a> {
    title: &'a str,
    description: &'a str,
    status: TaskFilter,
    label: &'a str,
    subtask: bool,
    caption: String,
    device: Option<i64>,
    server: Option<i64>,
}

fn metadata(caption: String, percent: u8, tags: &str) -> String {
    let mut parts = vec![];
    if !caption.is_empty() {
        parts.push(caption)
    }
    if (1..100).contains(&percent) {
        parts.push(format!("{percent}%"))
    }
    if !tags.is_empty() {
        parts.push(format!("#{}", tags.replace(", ", "  #")))
    }
    parts.join(" · ")
}
pub(super) fn local(
    task: &Task,
    d: &tasks_core::TaskDetails,
    status: &str,
    label: &str,
    light: bool,
) -> Button {
    let date = if task.due_date.is_some() {
        filters::caption(status, "Due", task.due_date.as_deref())
    } else {
        filters::caption(status, "Starts", d.start_date.as_deref())
    };
    Card {
        title: &task.title,
        description: &task.description,
        status: task.workflow_status,
        label,
        subtask: task.parent_id.is_some() || task.parent_remote_url.is_some(),
        caption: metadata(date, d.percent, &d.tags),
        device: task.local_reminder_at,
        server: None,
    }
    .button(format!("task-{}", task.id), light)
}

pub(super) fn remote(
    task: &RemoteTask,
    status: &str,
    view: &RemoteView,
    app: &Prototype,
    id: String,
    light: bool,
) -> Button {
    let todo = &task.todo;
    let active = !task.unavailable && task.deletion_id.is_none() && todo.recurrence_id.is_none();
    Card {
        title: todo.summary.as_deref().unwrap_or("Untitled task"),
        description: todo.description.as_deref().unwrap_or_default(),
        status: view.status_for(task),
        label: app.status_name(view.status_for(task)),
        subtask: !todo.parent_uids.is_empty(),
        caption: metadata(
            filters::remote_caption(status, todo),
            todo.percent_complete
                .as_ref()
                .and_then(|p| p.value.parse().ok())
                .unwrap_or_default(),
            &todo.categories.join(", "),
        ),
        device: if active {
            device_time(app.store.as_ref(), app.selected_list.as_deref(), task).flatten()
        } else {
            None
        },
        server: if active {
            view.server_times
                .get(&(task.url.clone(), task.etag.clone()))
                .copied()
                .flatten()
        } else {
            None
        },
    }
    .button(id, light)
}

impl Card<'_> {
    fn button(self, id: String, light: bool) -> Button {
        let (ink, paper) = match self.status {
            TaskFilter::Done => (0x146345, 0xd7f4e7),
            TaskFilter::Planned => (0x5840a0, 0xeee7ff),
            TaskFilter::Cancelled => (0x495567, 0xe6eaf0),
            TaskFilter::Custom(_) => (0x895017, 0xffedce),
            _ => (0x15589c, 0xdceeff),
        };
        let muted = rgb(palette(light, MUTED));
        let done = self.status == TaskFilter::Done;
        let mut content = div().flex().flex_col().gap_1().min_w_0().flex_1().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .when(done, |d| d.line_through().text_color(muted))
                        .child(self.title.to_owned()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .rounded_full()
                        .px_2()
                        .py(px(2.))
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .bg(rgb(if light { paper } else { ink }))
                        .text_color(rgb(if light { ink } else { paper }))
                        .max_w(px(165.))
                        .truncate()
                        .child(self.label.to_owned()),
                ),
        );
        if !self.description.trim().is_empty() {
            content = content.child(
                div().truncate().text_sm().text_color(muted).child(
                    self.description
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
            );
        }
        let mut meta = Vec::new();
        if self.subtask {
            meta.push("↳ Subtask".to_owned())
        }
        if !self.caption.is_empty() {
            meta.push(self.caption)
        }
        for (name, stamp) in [("Reminder", self.device), ("Server reminder", self.server)] {
            if let Some(t) = stamp.and_then(|v| chrono::DateTime::from_timestamp(v, 0)) {
                meta.push(format!(
                    "{name} {}",
                    t.with_timezone(&chrono::Local).format("%b %-d, %Y · %H:%M")
                ));
            }
        }
        if !meta.is_empty() {
            content = content.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_3()
                    .text_xs()
                    .text_color(muted)
                    .children(meta.into_iter().map(|line| div().child(line))),
            );
        }
        action_button(id).flex_1().min_w_0().py_2().child(content)
    }
}

impl Prototype {
    fn parent_key(&self) -> Option<String> {
        if let Some(task) = &self.selected_task {
            return task
                .recurrence_rule
                .is_none()
                .then(|| format!("local:{}", task.id));
        }
        self.selected_remote
            .as_ref()
            .filter(|t| {
                !t.unavailable
                    && t.deletion_id.is_none()
                    && t.conflict.is_none()
                    && t.todo.recurrence_id.is_none()
                    && t.todo.recurrence_rule.is_none()
                    && !t.todo.has_recurrence_dates
            })
            .map(|t| format!("remote:{}:{}", t.url, t.todo.uid))
    }
    pub(super) fn prepare_subtask(
        &mut self,
        can_create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.parent_key().filter(|_| can_create) else {
            self.subtask_input = None;
            return;
        };
        if self.subtask_input.as_ref().is_some_and(|(k, _)| k == &key) {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Add a subtask"));
        cx.subscribe_in(
            &input,
            window,
            |this, source, event: &InputEvent, window, cx| {
                if matches!(
                    event,
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false
                    }
                ) && this
                    .subtask_input
                    .as_ref()
                    .is_some_and(|(_, i)| i == source)
                {
                    this.submit_subtask(window, cx);
                }
            },
        )
        .detach();
        self.subtask_input = Some((key, input));
    }
    pub(super) fn submit_subtask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, input)) = self.subtask_input.clone() else {
            return;
        };
        if self.parent_key() != Some(key) {
            return;
        }
        let title = input.read(cx).value().to_string();
        if title.trim().is_empty() {
            self.error = Some("Enter a subtask title.".into())
        } else if self.create_local_subtask(title.trim()) {
            input.update(cx, |state, cx| state.set_value("", window, cx));
            if let Some(list) = self
                .lists
                .iter()
                .find(|list| {
                    Some(list.id.as_str()) == self.selected_list.as_deref() && !list.local_only
                })
                .cloned()
            {
                self.sync_creations(list, cx);
            }
        }
        cx.notify();
    }
}

// Arrange only the visible page so filtering and stored search offsets stay stable.
// The visited set also keeps cyclic or duplicate server links from hiding tasks.
pub(super) fn grouped<T: Copy>(items: &[T], child_of: impl Fn(T, T) -> bool) -> Vec<T> {
    let mut result = Vec::with_capacity(items.len());
    let mut seen = vec![false; items.len()];
    let roots =
        (0..items.len()).filter(|&i| !items.iter().any(|&parent| child_of(items[i], parent)));
    for root in roots.chain(0..items.len()) {
        if seen[root] {
            continue;
        }
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            if seen[i] {
                continue;
            }
            seen[i] = true;
            result.push(items[i]);
            stack.extend(
                (0..items.len())
                    .rev()
                    .filter(|&j| !seen[j] && child_of(items[j], items[i])),
            );
        }
    }
    result
}

#[test]
fn grouping_keeps_orphans_cycles_and_shared_children_once() {
    let order = grouped(&[1, 2, 3, 4, 5, 6, 7], |child, parent| {
        matches!(
            (child, parent),
            (3, 1) | (3, 2) | (4, 3) | (5, 6) | (6, 5) | (7, 8)
        )
    });
    assert_eq!(order, vec![1, 3, 4, 2, 7, 5, 6]);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reminder_suggests_planned_day_without_overwriting_saved_time() {
        assert_eq!(
            reminder_draft(None, Some("20991215T080000Z")),
            "2099-12-15 09:00"
        );
        assert_eq!(reminder_draft(None, Some("2099-12-15")), "2099-12-15 09:00");
        assert_eq!(reminder_draft(None, Some("2000-01-01")), "");
        assert_eq!(
            reminder_draft(Some(1800000000), Some("2099-12-15")),
            format_reminder_time(1800000000).unwrap()
        );
    }
}

pub(super) fn local_state(remote_list: bool, conflict: bool) -> &'static str {
    if conflict {
        "Local · Upload conflict"
    } else if remote_list {
        "Local · Pending upload"
    } else {
        "Local"
    }
}
pub(super) fn cloud_state(
    task: &RemoteTask,
    view: &RemoteView,
    reminder: Option<bool>,
    refreshing: bool,
) -> &'static str {
    if task.deletion_conflict.is_some() {
        "Cloud · Deletion conflict"
    } else if task.deletion_id.is_some() {
        "Cloud · Deletion pending"
    } else if task.conflict.is_some()
        || task.description_conflict.is_some()
        || task.completion_conflict.is_some()
        || task.priority_conflict.is_some()
        || task.due_date_conflict.is_some()
    {
        "Cloud · Edit conflict"
    } else if let Some(draft) = view.properties.get(&task.url) {
        if draft.blocked {
            "Cloud · Edit needs review"
        } else if draft.destination.is_some() {
            "Cloud · Move pending"
        } else {
            "Cloud · Edits pending"
        }
    } else if task.unavailable {
        "Local draft · Cloud task unavailable"
    } else if task.draft_revision.is_some()
        || task.completion_revision.is_some()
        || task.priority_revision.is_some()
        || task.due_date_revision.is_some()
        || task.description_revision.is_some()
    {
        "Cloud · Edits pending"
    } else if reminder == Some(true) {
        "Cloud · Reminder pending"
    } else if reminder.is_none() || refreshing || view.error.is_some() {
        "Cloud · Cached"
    } else {
        "Cloud · Synced"
    }
}
#[test]
fn unsent_tasks_never_report_cloud_sync() {
    assert_eq!(local_state(false, false), "Local");
    assert_eq!(local_state(true, false), "Local · Pending upload");
    assert_eq!(local_state(true, true), "Local · Upload conflict");
}
