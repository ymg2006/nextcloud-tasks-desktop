use super::{
    ACCENT, ButtonStyle, FOREGROUND, MUTED, Prototype, SURFACE, action_button, page_button,
    palette, text_field,
};
use chrono::{Datelike, Days, Local, Months, NaiveDate};
use gpui::{Context, Entity, Window, div, prelude::*, px, rgb};
use gpui_base::input::{InputEvent, InputState};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Due,
    First,
    Start,
    Reminder,
}

pub(super) struct Picker {
    focus: gpui::FocusHandle,
    input: Entity<InputState>,
    field: Field,
    selected: Option<NaiveDate>,
    cursor: NaiveDate,
}

impl Picker {
    pub(super) fn open(
        input: &Entity<InputState>,
        field: Field,
        window: &mut Window,
        cx: &mut Context<Prototype>,
    ) -> Self {
        let value = input.read(cx).value();
        let selected = value
            .split_whitespace()
            .next()
            .and_then(|part| NaiveDate::parse_from_str(part, "%Y-%m-%d").ok())
            .filter(|day| (1..=9999).contains(&day.year()));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            focus,
            input: input.clone(),
            field,
            selected,
            cursor: selected.unwrap_or_else(|| Local::now().date_naive()),
        }
    }
}

fn shifted(date: NaiveDate, key: &str) -> Option<NaiveDate> {
    let next = match key {
        "left" => date.checked_sub_days(Days::new(1)),
        "right" => date.checked_add_days(Days::new(1)),
        "up" => date.checked_sub_days(Days::new(7)),
        "down" => date.checked_add_days(Days::new(7)),
        "pageup" => date.checked_sub_months(Months::new(1)),
        "pagedown" => date.checked_add_months(Months::new(1)),
        "home" => Some(Local::now().date_naive()),
        _ => None,
    }?;
    (1..=9999).contains(&next.year()).then_some(next)
}

fn date_value(field: Field, current: &str, date: NaiveDate) -> String {
    if field != Field::Reminder {
        return date.to_string();
    }
    let value = current.trim();
    let time = value
        .split_once(' ')
        .map(|(_, time)| time.trim())
        .or_else(|| value.contains(':').then_some(value))
        .filter(|s| !s.is_empty())
        .unwrap_or("09:00");
    format!("{date} {time}")
}

pub(super) fn date_field(
    input: &Entity<InputState>,
    light: bool,
    cx: &mut Context<Prototype>,
) -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .child(text_field(input, light, cx))
}

impl Prototype {
    pub(super) fn watch_date_fields(&self, window: &mut Window, cx: &mut Context<Self>) {
        for (field, input) in [
            (Field::Due, &self.due_input),
            (Field::Start, &self.editor.start),
            (Field::First, &self.recurrence_date_input),
            (Field::Reminder, &self.reminder_input),
        ] {
            let Some(input) = input else { continue };
            cx.subscribe_in(
                input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if !matches!(event, InputEvent::Focus) {
                        return;
                    }
                    // Restoring focus after selection or dismissal must allow typing.
                    if this.returning_to_date.take() == Some(field) || this.picker.is_some() {
                        return;
                    }
                    this.picker = Some(Picker::open(input, field, window, cx));
                    cx.notify();
                },
            )
            .detach();
        }
    }

    fn close_picker(
        &mut self,
        choice: Option<Option<NaiveDate>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        self.returning_to_date = Some(picker.field);
        picker.input.update(cx, |input, cx| {
            if let Some(date) = choice {
                let value = date
                    .map(|d| date_value(picker.field, &input.value(), d))
                    .unwrap_or_default();
                input.set_value(value, window, cx);
            }
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn calendar_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let cursor = picker.cursor;
        match key {
            "escape" | "tab" => self.close_picker(None, window, cx),
            "enter" | "space" => self.close_picker(Some(Some(cursor)), window, cx),
            "delete" if picker.field != Field::First => self.close_picker(Some(None), window, cx),
            _ => {
                if let Some(date) = shifted(cursor, key) {
                    picker.cursor = date;
                    cx.notify();
                }
            }
        }
    }
}

pub(super) fn popup(
    picker: &Picker,
    light: bool,
    cx: &Context<Prototype>,
) -> impl IntoElement + use<> {
    let cursor = picker.cursor;
    let today = Local::now().date_naive();
    let first = cursor.with_day(1).unwrap();
    let offset = first.weekday().num_days_from_monday();
    let nav = |key: &'static str, label: &'static str| {
        page_button(key, light, ButtonStyle::Secondary)
            .disabled(shifted(cursor, key).is_none())
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| this.calendar_key(key, window, cx)))
    };
    let mut weekdays = div().flex().justify_between();
    for label in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
        weekdays = weekdays.child(
            div()
                .w(px(40.))
                .text_center()
                .text_xs()
                .text_color(rgb(palette(light, MUTED)))
                .child(label),
        );
    }
    let mut grid = div().flex().flex_col().gap_1();
    for week in 0..6 {
        let mut row = div().flex().justify_between();
        for column in 0..7 {
            let index: u32 = week * 7 + column;
            let day = first.with_day((index + 1).saturating_sub(offset));
            let Some(day) = day else {
                row = row.child(div().w(px(40.)));
                continue;
            };
            row = row.child(
                action_button(("calendar-day", index))
                    .focusable(false)
                    .w(px(40.))
                    .h(px(35.))
                    .px_0()
                    .py_0()
                    .justify_center()
                    .items_center()
                    .text_sm()
                    .when(day == today, |b| {
                        b.text_color(rgb(palette(light, ACCENT)))
                            .font_weight(gpui::FontWeight::BOLD)
                    })
                    .when(Some(day) == picker.selected, |b| {
                        b.bg(rgb(0x2357b7)).text_color(rgb(0xffffff))
                    })
                    .when(day == cursor, |b| {
                        b.border_2().border_color(rgb(palette(light, ACCENT)))
                    })
                    .hover(|b| b.bg(rgb(0x2457ad)).text_color(rgb(0xffffff)))
                    .child(day.day().to_string())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_picker(Some(Some(day)), window, cx)
                    })),
            );
        }
        grid = grid.child(row);
    }
    let quick = |name: &'static str, date: Option<NaiveDate>| {
        page_button(name, light, ButtonStyle::Secondary)
            .px_2()
            .child(name)
            .on_click(
                cx.listener(move |this, _, window, cx| this.close_picker(Some(date), window, cx)),
            )
    };
    let panel = div()
        .id("date-dialog")
        .track_focus(&picker.focus)
        .occlude()
        .max_h_full()
        .overflow_y_scroll()
        .w(px(344.))
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_lg()
        .shadow_lg()
        .bg(rgb(palette(light, SURFACE)))
        .text_color(rgb(palette(light, FOREGROUND)))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette(light, MUTED)))
                        .child(match picker.field {
                            Field::Due => "Due date",
                            Field::Start => "Start date",
                            Field::First => "First occurrence",
                            Field::Reminder => "Reminder date",
                        }),
                )
                .child(
                    action_button("close-calendar")
                        .text_sm()
                        .child("Cancel")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_picker(None, window, cx)),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(nav("pageup", "‹"))
                .child(
                    div()
                        .text_lg()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(cursor.format("%B %Y").to_string()),
                )
                .child(nav("pagedown", "›")),
        )
        .child(weekdays)
        .child(grid)
        .child(
            div()
                .flex()
                .gap_2()
                .child(quick("Today", Some(today)))
                .child(quick("Tomorrow", today.succ_opt()))
                .when(picker.field != Field::First, |d| {
                    d.child(quick("Clear", None))
                }),
        );
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x07101f99))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_picker(None, window, cx)),
                ),
        )
        .child(panel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_and_week_navigation_handles_leap_years_and_boundaries() {
        let jan = NaiveDate::from_ymd_opt(2028, 1, 31).unwrap();
        let leap = shifted(jan, "pagedown").unwrap();
        assert_eq!(leap.to_string(), "2028-02-29");
        assert_eq!(shifted(leap, "down").unwrap().to_string(), "2028-03-07");
        assert_eq!(shifted(jan, "pageup").unwrap().to_string(), "2027-12-31");
        assert!(shifted(NaiveDate::from_ymd_opt(9999, 12, 31).unwrap(), "right").is_none());
    }

    #[test]
    fn picking_a_reminder_date_keeps_the_time_and_offset() {
        let day = NaiveDate::from_ymd_opt(2028, 2, 29).unwrap();
        assert_eq!(
            date_value(Field::Reminder, "2028-02-20 17:30:12 +01:00", day),
            "2028-02-29 17:30:12 +01:00"
        );
        assert_eq!(date_value(Field::Reminder, "", day), "2028-02-29 09:00");
        assert_eq!(date_value(Field::First, "", day), "2028-02-29");
        assert_eq!(date_value(Field::Due, "2027-01-01", day), "2028-02-29");
    }
}
