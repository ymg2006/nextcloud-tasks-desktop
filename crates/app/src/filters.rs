use super::{
    ACCENT, BACKGROUND, FOREGROUND, MUTED, Prototype, RemoteView, SURFACE, TaskFilter, Todo,
    action_button, palette,
};
use gpui::{Context, div, prelude::*, px, rgb};

const TABS: [(TaskFilter, &str); 4] = [
    (TaskFilter::All, "All"),
    (TaskFilter::Planned, "Planned"),
    (TaskFilter::Doing, "Doing"),
    (TaskFilter::Done, "Done"),
];

pub(super) fn category(todo: &Todo) -> Option<TaskFilter> {
    match todo.status.as_deref() {
        Some("COMPLETED") => Some(TaskFilter::Done),
        Some("CANCELLED") => None,
        Some("IN-PROCESS") => Some(TaskFilter::Doing),
        _ if todo.due.is_some() || todo.start.is_some() => Some(TaskFilter::Planned),
        _ => Some(TaskFilter::Doing),
    }
}

pub(super) fn remote_caption(status: &str, todo: &Todo) -> String {
    if let Some(due) = &todo.due {
        caption(status, "Due", Some(&due.value))
    } else {
        caption(
            status,
            "Starts",
            todo.start.as_ref().map(|date| date.value.as_str()),
        )
    }
}

pub(super) fn caption(status: &str, label: &str, raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return status.to_owned();
    };
    // Display the calendar day as recorded, without converting floating or zoned times.
    let day = raw.split('T').next().unwrap_or(raw);
    let Ok(date) = chrono::NaiveDate::parse_from_str(
        day,
        if day.contains('-') {
            "%Y-%m-%d"
        } else {
            "%Y%m%d"
        },
    ) else {
        return status.to_owned();
    };
    let separator = if status.is_empty() { "" } else { "  ·  " };
    format!(
        "{label} {}{separator}{status}",
        date.format("%a, %b %-d, %Y")
    )
}

impl RemoteView {
    // Build these once after all local drafts have been applied to the server snapshot.
    pub(super) fn index_filters(&mut self) {
        self.filtered = Default::default();
        for (index, task) in self.tasks.iter().enumerate() {
            self.filtered[TaskFilter::All as usize].push(index);
            if let Some(filter) = category(&task.todo) {
                self.filtered[filter as usize].push(index);
            }
        }
    }
}

pub(super) fn empty_message(filter: TaskFilter) -> &'static str {
    match filter {
        TaskFilter::Doing => "No active tasks. Add a task below to get started.",
        TaskFilter::Planned => {
            "To plan a task, set its status to Not started and save a start date or due date."
        }
        TaskFilter::Done => "No completed tasks yet.",
        TaskFilter::All => "Add your first task below.",
    }
}

impl Prototype {
    pub(super) fn change_filter(&mut self, filter: TaskFilter) {
        if self.filter == filter || !self.can_change_selection() {
            return;
        }
        self.filter = filter;
        self.selected_remote = None;
        self.load_page(0);
    }

    pub(super) fn filter_bar(
        &self,
        light: bool,
        view: Option<&RemoteView>,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let mut bar = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap_1();
        for (filter, label) in TABS {
            let slot = filter as usize;
            let count = self.local_counts[slot] + view.map_or(0, |v| v.filtered[slot].len() as u64);
            let active = self.filter == filter;
            let tint = if light { 0xdce9ff } else { 0x263e60 };
            bar = bar.child(
                action_button(("task-filter", slot))
                    .selected(active)
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .h(px(36.))
                    .px_3()
                    .rounded_lg()
                    .text_sm()
                    .text_color(rgb(palette(
                        light,
                        if active { ACCENT } else { FOREGROUND },
                    )))
                    .when(active, |b| {
                        b.bg(rgb(tint)).font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .child(label)
                    .child(
                        div()
                            .rounded_full()
                            .px_1()
                            .min_w(px(20.))
                            .text_center()
                            .text_xs()
                            .bg(rgb(palette(
                                light,
                                if active { SURFACE } else { BACKGROUND },
                            )))
                            .text_color(rgb(palette(light, if active { ACCENT } else { MUTED })))
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_filter(filter);
                        cx.notify();
                    })),
            );
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_filters_use_the_effective_status_and_dates() {
        use TaskFilter::*;
        for (fields, expected) in [
            ("STATUS:NEEDS-ACTION", Some(Doing)),
            ("DTSTART:20270101T120000Z", Some(Planned)),
            ("DUE;VALUE=DATE:20270101", Some(Planned)),
            ("DUE;VALUE=DATE:20270101\r\nSTATUS:IN-PROCESS", Some(Doing)),
            ("DUE;VALUE=DATE:20270101\r\nSTATUS:COMPLETED", Some(Done)),
            ("STATUS:CANCELLED", None),
        ] {
            let body = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:filter\r\n{fields}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
            );
            let task = tasks_ical::parse_resource(body.as_bytes())
                .unwrap()
                .remove(0);
            assert_eq!(category(&task), expected);
        }
        assert_eq!(
            caption("Pending upload", "Due", Some("20270101T120000Z")),
            "Due Fri, Jan 1, 2027  ·  Pending upload"
        );
    }
}
