use super::{ButtonStyle, InputEvent, Prototype, page_button, palette, text_field};
use gpui::{Context, Entity, Window, div, prelude::*, rgb};
use gpui_base::input::InputState;
use tasks_core::TaskFilter;

#[derive(Default)]
pub(super) struct StatusEditor {
    input: Option<Entity<InputState>>,
    editing: Option<TaskFilter>,
    remove_confirmation: Option<TaskFilter>,
    error: Option<String>,
}

impl StatusEditor {
    pub(super) fn init(&mut self, window: &mut Window, cx: &mut Context<Prototype>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Status name"));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(
                event,
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false
                }
            ) {
                Self::save(this, this.status_editor.editing, window, cx);
            }
        })
        .detach();
        self.input = Some(input);
    }

    fn save(
        this: &mut Prototype,
        filter: Option<TaskFilter>,
        window: &mut Window,
        cx: &mut Context<Prototype>,
    ) {
        let Some(input) = this.status_editor.input.clone() else {
            return;
        };
        let name = input.read(cx).value().to_string();
        this.status_editor.error = match this.store.as_mut() {
            Some(store) => match store.save_status(filter, &name) {
                Ok(()) => {
                    input.update(cx, |field, cx| field.set_value("", window, cx));
                    this.status_editor.editing = None;
                    this.status_editor.remove_confirmation = None;
                    this.reload_statuses();
                    None
                }
                Err(error) => Some(error.to_string()),
            },
            None => Some("Local database is unavailable.".into()),
        };
        cx.notify();
    }

    fn move_status(
        this: &mut Prototype,
        filter: TaskFilter,
        up: bool,
        cx: &mut Context<Prototype>,
    ) {
        this.status_editor.error = match this.store.as_mut() {
            Some(store) => match store.move_status(filter, up) {
                Ok(()) => {
                    this.reload_statuses();
                    None
                }
                Err(error) => Some(error.to_string()),
            },
            None => Some("Local database is unavailable.".into()),
        };
        cx.notify();
    }

    fn remove(this: &mut Prototype, filter: TaskFilter, cx: &mut Context<Prototype>) {
        this.status_editor.error = match this.store.as_mut() {
            Some(store) => match store.remove_status(filter) {
                Ok(()) => {
                    this.status_editor.remove_confirmation = None;
                    this.reload_statuses();
                    None
                }
                Err(error) => Some(error.to_string()),
            },
            None => Some("Local database is unavailable.".into()),
        };
        cx.notify();
    }
}

impl Prototype {
    pub(super) fn status_settings(&self, light: bool, cx: &mut Context<Self>) -> gpui::Div {
        let mut panel = div().flex().flex_col().flex_shrink_0().gap_2().p_5()
            .rounded_lg().bg(rgb(palette(light, super::SURFACE)))
            .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child("Task statuses"))
            .child(div().text_sm().text_color(rgb(palette(light, super::MUTED)))
                .child("Each status gets a filter and a count. Names and order stay on this device. Custom statuses appear as not started in Nextcloud."));
        if let Some(error) = &self.status_editor.error {
            panel = panel.child(
                div()
                    .text_sm()
                    .text_color(rgb(if light { 0xb42318 } else { 0xff8f91 }))
                    .child(error.clone()),
            );
        }
        let statuses = self.statuses.clone();
        let len = statuses.len();
        for (index, definition) in statuses.into_iter().enumerate() {
            let filter = definition.filter;
            let editing = self.status_editor.editing == Some(filter);
            let edit_name = definition.name.clone();
            let custom = matches!(filter, TaskFilter::Custom(_));
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(definition.name.clone()));
            if editing {
                if let Some(input) = &self.status_editor.input {
                    row = row.child(text_field(input, light, cx));
                }
                row = row
                    .child(
                        page_button(("status-save", index), light, ButtonStyle::Primary)
                            .child("Save")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                StatusEditor::save(this, Some(filter), window, cx)
                            })),
                    )
                    .child(
                        page_button(("status-cancel", index), light, ButtonStyle::Secondary)
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(input) = &this.status_editor.input {
                                    input.update(cx, |field, cx| field.set_value("", window, cx));
                                }
                                this.status_editor.error = None;
                                this.status_editor.editing = None;
                                cx.notify();
                            })),
                    );
            } else {
                row = row
                    .child(
                        page_button(("status-rename", index), light, ButtonStyle::Secondary)
                            .child("Rename")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.status_editor.error = None;
                                this.status_editor.remove_confirmation = None;
                                this.status_editor.editing = Some(filter);
                                if let Some(input) = &this.status_editor.input {
                                    input.update(cx, |state, cx| {
                                        state.set_value(&edit_name, window, cx);
                                        state.focus(window, cx);
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        page_button(("status-up", index), light, ButtonStyle::Secondary)
                            .child("↑")
                            .disabled(index == 0)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                StatusEditor::move_status(this, filter, true, cx)
                            })),
                    )
                    .child(
                        page_button(("status-down", index), light, ButtonStyle::Secondary)
                            .child("↓")
                            .disabled(index + 1 == len)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                StatusEditor::move_status(this, filter, false, cx)
                            })),
                    );
                if custom {
                    row = row.child(
                        page_button(("status-remove", index), light, ButtonStyle::Danger)
                            .child("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.status_editor.remove_confirmation = Some(filter);
                                cx.notify();
                            })),
                    );
                }
            }
            panel = panel.child(row);
            if self.status_editor.remove_confirmation == Some(filter) {
                panel = panel.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().text_sm().child(format!(
                            "Remove “{}”? Tasks using it will move to “{}”.",
                            definition.name,
                            self.status_name(TaskFilter::Planned)
                        )))
                        .child(
                            page_button(
                                ("status-confirm-remove", index),
                                light,
                                ButtonStyle::Danger,
                            )
                            .child("Remove status")
                            .on_click(cx.listener(
                                move |this, _, _, cx| StatusEditor::remove(this, filter, cx),
                            )),
                        )
                        .child(
                            page_button(
                                ("status-cancel-remove", index),
                                light,
                                ButtonStyle::Secondary,
                            )
                            .child("Keep status")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.status_editor.remove_confirmation = None;
                                cx.notify();
                            })),
                        ),
                );
            }
        }
        if self.status_editor.editing.is_none()
            && let Some(input) = &self.status_editor.input
        {
            panel = panel
                .child(div().mt_2().child(text_field(input, light, cx)))
                .child(
                    page_button("status-add", light, ButtonStyle::Secondary)
                        .child("Add status")
                        .on_click(cx.listener(|this, _, window, cx| {
                            StatusEditor::save(this, None, window, cx)
                        })),
                );
        }
        panel
    }
}
