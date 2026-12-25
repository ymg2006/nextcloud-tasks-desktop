use gpui::{Context, Div, SharedString, div, prelude::*, rgb};
use tasks_core::Task;

use crate::{Prototype, RemoteView};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Order {
    #[default]
    Relevance,
    Due,
    Priority,
    Alphabetical,
}

#[derive(Default)]
pub(super) struct Sorting {
    order: Order,
    descending: bool,
    open: bool,
}

impl Sorting {
    pub(super) fn controls(&self, light: bool, _cx: &mut Context<Prototype>) -> Div {
        let label = match self.order {
            Order::Relevance => "Relevance",
            Order::Due => "Due date",
            Order::Priority => "Priority",
            Order::Alphabetical => "Alphabetically",
        };
        let mut controls = div().flex().flex_col().gap_1().child(
            div()
                .id("sorting-trigger")
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(if light { rgb(0xd0d7de) } else { rgb(0x454b55) })
                .text_color(if light { rgb(0x24292f) } else { rgb(0xe6edf3) })
                .cursor_pointer()
                .child(format!(
                    "Sort: {label} {}",
                    if self.descending { "↓" } else { "↑" }
                ))
                .on_click(_cx.listener(|this, _, _, cx| {
                    this.sorting.open = !this.sorting.open;
                    cx.notify();
                })),
        );
        if self.open {
            for (order, text) in [
                (Order::Relevance, "Relevance"),
                (Order::Due, "Due date"),
                (Order::Priority, "Priority"),
                (Order::Alphabetical, "Alphabetically"),
            ] {
                controls = controls.child(
                    div()
                        .id(SharedString::from(format!("sort-{text}")))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .child(if order == self.order {
                            format!("• {text}")
                        } else {
                            text.into()
                        })
                        .on_click(_cx.listener(move |this, _, _, cx| {
                            if this.sorting.order == order {
                                this.sorting.descending = !this.sorting.descending;
                            } else {
                                this.sorting.order = order;
                                this.sorting.descending = false;
                            }
                            this.sorting.open = false;
                            cx.notify();
                        })),
                );
            }
        }
        controls
    }

    pub(super) fn local(&self, page: &mut [&Task]) {
        page.sort_by(|a, b| {
            let ordering = match self.order {
                Order::Relevance => a
                    .completed
                    .cmp(&b.completed)
                    .then_with(|| a.due_date.cmp(&b.due_date))
                    .then_with(|| a.priority.cmp(&b.priority))
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
                Order::Due => a
                    .due_date
                    .cmp(&b.due_date)
                    .then_with(|| a.priority.cmp(&b.priority))
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
                Order::Priority => a
                    .priority
                    .cmp(&b.priority)
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
                Order::Alphabetical => a
                    .title
                    .to_lowercase()
                    .cmp(&b.title.to_lowercase())
                    .then_with(|| a.priority.cmp(&b.priority)),
            };
            if self.descending {
                ordering.reverse()
            } else {
                ordering
            }
        });
    }

    pub(super) fn remote(&self, page: &mut [usize], view: &RemoteView) {
        page.sort_by(|&left, &right| {
            let a = &view.tasks[left].todo;
            let b = &view.tasks[right].todo;
            let title_a = a.summary.as_deref().unwrap_or("").to_lowercase();
            let title_b = b.summary.as_deref().unwrap_or("").to_lowercase();
            let priority = |value: &Option<tasks_ical::RawValue>| {
                value
                    .as_ref()
                    .and_then(|v| v.value.parse::<u8>().ok())
                    .unwrap_or(0)
            };
            let ordering = match self.order {
                Order::Relevance => (a.status.as_deref() == Some("COMPLETED"))
                    .cmp(&(b.status.as_deref() == Some("COMPLETED")))
                    .then_with(|| {
                        a.due
                            .as_ref()
                            .map(|d| &d.value)
                            .cmp(&b.due.as_ref().map(|d| &d.value))
                    })
                    .then_with(|| priority(&a.priority).cmp(&priority(&b.priority)))
                    .then_with(|| title_a.cmp(&title_b)),
                Order::Due => a
                    .due
                    .as_ref()
                    .map(|d| &d.value)
                    .cmp(&b.due.as_ref().map(|d| &d.value))
                    .then_with(|| priority(&a.priority).cmp(&priority(&b.priority)))
                    .then_with(|| title_a.cmp(&title_b)),
                Order::Priority => priority(&a.priority)
                    .cmp(&priority(&b.priority))
                    .then_with(|| title_a.cmp(&title_b)),
                Order::Alphabetical => title_a
                    .cmp(&title_b)
                    .then_with(|| priority(&a.priority).cmp(&priority(&b.priority))),
            };
            if self.descending {
                ordering.reverse()
            } else {
                ordering
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(title: &str, due: Option<&str>, priority: u8, completed: bool) -> Task {
        Task {
            workflow_status: if completed {
                tasks_core::TaskFilter::Done
            } else {
                tasks_core::TaskFilter::Planned
            },
            id: title.into(),
            list_id: "list".into(),
            title: title.into(),
            completed,
            priority,
            due_date: due.map(str::to_owned),
            recurrence_rule: None,
            description: String::new(),
            parent_id: None,
            parent_remote_url: None,
            local_reminder_at: None,
        }
    }

    #[test]
    fn relevance_sorts_incomplete_due_priority_then_title() {
        let a = task("Zulu", Some("2026-03-01"), 1, false);
        let b = task("Alpha", Some("2026-03-01"), 1, false);
        let c = task("Soon", Some("2026-02-01"), 9, false);
        let d = task("Done", Some("2026-01-01"), 1, true);
        let mut page = vec![&a, &b, &c, &d];

        Sorting::default().local(&mut page);

        assert_eq!(
            page.iter()
                .map(|task| task.title.as_str())
                .collect::<Vec<_>>(),
            ["Soon", "Alpha", "Zulu", "Done"]
        );
    }

    #[test]
    fn descending_reverses_the_selected_order() {
        let a = task("Alpha", None, 1, false);
        let b = task("Beta", None, 2, false);
        let sorting = Sorting {
            order: Order::Alphabetical,
            descending: true,
            open: false,
        };
        let mut page = vec![&a, &b];

        sorting.local(&mut page);

        assert_eq!(page[0].title, "Beta");
    }
}
