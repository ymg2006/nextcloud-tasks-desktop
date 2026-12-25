use super::*;
use properties::{Action, Target};
#[derive(Clone)]
pub(super) struct Drag {
    source: String,
    identity: String,
    target: Target,
    title: String,
}
impl Render for Drag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .bg(rgb(0x2357b7))
            .text_color(rgb(0xffffff))
            .px_3()
            .py_2()
            .max_w(px(280.))
            .truncate()
            .child(self.title.clone())
    }
}
pub(super) fn card(
    row: gpui::Div,
    source: Option<&String>,
    target: Option<Target>,
    identity: String,
    title: &str,
    cx: &Context<Prototype>,
) -> gpui::Stateful<gpui::Div> {
    let row = row.id(format!("drag-{identity}"));
    let (Some(source), Some(target)) = (source, target) else {
        return row;
    };
    let local = matches!(target, Target::Local(..));
    let payload = Drag {
        source: source.clone(),
        identity: identity.clone(),
        target,
        title: title.into(),
    };
    row.on_drag(payload, |drag, _, _, cx| cx.new(|_| drag.clone()))
        .drag_over::<Drag>(|s, _, _, _| s.border_color(rgb(ACCENT)).bg(rgb(0x314873)))
        .on_drop(cx.listener(move |this, drag: &Drag, _, cx| {
            if drag.identity == identity {
                return;
            }
            if this.can_change_selection() && this.selected_list.as_ref() == Some(&drag.source) {
                if local != matches!(drag.target, Target::Local(..)) {
                    this.error = Some("Sync both tasks before linking them.".into())
                } else {
                    this.apply_action(
                        drag.target.clone(),
                        Action::Edit(tasks_ical::TaskEdit::Parent(Some(identity.clone()))),
                        cx,
                    )
                }
            }
            cx.notify();
        }))
}
impl Prototype {
    pub(super) fn move_to(&mut self, drag: &Drag, dest: &TaskList, cx: &mut Context<Self>) {
        if !self.can_change_selection() || self.selected_list.as_ref() != Some(&drag.source) {
            return;
        }
        let Some(list) = self.lists.iter().find(|l| l.id == drag.source) else {
            return;
        };
        if list.id == dest.id {
            self.apply_action(
                drag.target.clone(),
                Action::Edit(tasks_ical::TaskEdit::Parent(None)),
                cx,
            )
        } else if list.account_id != dest.account_id
            || dest.local_only
            || dest.can_create != Some(true)
        {
            self.error = Some("Choose a writable synced list on the same account.".into());
        } else {
            self.apply_action(drag.target.clone(), Action::Move(dest.clone()), cx)
        }
    }
}
