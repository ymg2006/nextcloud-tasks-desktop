use super::{
    ACCENT, BACKGROUND, FOREGROUND, MUTED, Prototype, RemoteView, SURFACE, TaskFilter, Todo,
    action_button, palette,
};
use gpui::{Context, div, prelude::*, px, rgb};

pub(super) fn category(todo: &Todo) -> TaskFilter {
    TaskFilter::from_status(todo.status.as_deref().unwrap_or("NEEDS-ACTION"))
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
    pub(super) fn status_for(&self, task: &super::RemoteTask) -> TaskFilter {
        let base = category(&task.todo);
        if base == TaskFilter::Planned {
            self.custom_statuses
                .get(&task.todo.uid)
                .copied()
                .unwrap_or(base)
        } else {
            base
        }
    }

    pub(super) fn indices(&self, filter: TaskFilter) -> &[usize] {
        self.filtered.get(&filter).map_or(&[], Vec::as_slice)
    }

    // Index the effective server snapshot after applying offline drafts.
    pub(super) fn index_filters(&mut self) {
        self.filtered.clear();
        for (index, task) in self.tasks.iter().enumerate() {
            let status = self.status_for(task);
            self.filtered
                .entry(TaskFilter::All)
                .or_default()
                .push(index);
            self.filtered.entry(status).or_default().push(index);
        }
    }
}

pub(super) fn empty_message(filter: TaskFilter) -> &'static str {
    if filter == TaskFilter::All {
        "Add your first task below."
    } else {
        "No tasks with this status. Open a task and choose Status to move it here."
    }
}

impl Prototype {
    pub(super) fn status_name(&self, filter: TaskFilter) -> &str {
        self.statuses
            .iter()
            .find(|s| s.filter == filter)
            .map_or("Unknown status", |s| s.name.as_str())
    }

    pub(super) fn reload_statuses(&mut self) {
        let Some(store) = &self.store else {
            return;
        };
        let result = (|| -> Result<(), tasks_core::Error> {
            self.statuses = store.status_definitions()?;
            for (list, view) in &mut self.remote_views {
                view.custom_statuses = store.custom_statuses(list)?;
                view.index_filters();
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.error = Some(format!("Could not refresh statuses: {e}"));
            return;
        }
        if self.filter != TaskFilter::All && !self.statuses.iter().any(|s| s.filter == self.filter)
        {
            self.filter = TaskFilter::All;
            self.page = 0;
        }
        let selected = self.selected_task.as_ref().map(|t| t.id.clone());
        self.load_page(self.page);
        self.selected_task = self
            .tasks
            .iter()
            .find(|t| Some(&t.id) == selected.as_ref())
            .cloned();
        if let Some(task) = &self.selected_remote
            && self.filter != TaskFilter::All
            && self
                .selected_list
                .as_ref()
                .and_then(|list| self.remote_views.get(list))
                .is_none_or(|v| v.status_for(task) != self.filter)
        {
            self.selected_remote = None;
        }
    }

    pub(super) fn filter_count(&self, view: Option<&RemoteView>, filter: TaskFilter) -> u64 {
        self.local_counts.get(&filter).copied().unwrap_or_default()
            + view.map_or(0, |v| v.indices(filter).len() as u64)
    }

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
    ) -> impl IntoElement + use<> {
        let mut bar = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap_1();
        let tabs = std::iter::once((TaskFilter::All, "All"))
            .chain(self.statuses.iter().map(|s| (s.filter, s.name.as_str())));
        for (filter, label) in tabs {
            let count = self.filter_count(view, filter);
            let active = self.filter == filter;
            let tint = if light { 0xdce9ff } else { 0x263e60 };
            bar = bar.child(
                action_button(format!("task-filter-{filter:?}"))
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
                    .child(label.to_owned())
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
        bar.id("status-filters").max_h(px(120.)).overflow_y_scroll()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_filters_use_status_independently_of_dates() {
        use TaskFilter::*;
        for (fields, expected) in [
            ("STATUS:NEEDS-ACTION", Planned),
            ("DTSTART:20270101T120000Z", Planned),
            ("DUE;VALUE=DATE:20270101", Planned),
            ("DUE;VALUE=DATE:20270101\r\nSTATUS:IN-PROCESS", Doing),
            ("DUE;VALUE=DATE:20270101\r\nSTATUS:COMPLETED", Done),
            ("STATUS:CANCELLED", Cancelled),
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
