//! Use the native tab order (including fields and window controls). Only
//! reveal a control on traversal or editing, not on a wheel scroll.
use super::*;
use gpui::{Bounds, Focusable, KeyDownEvent, Pixels, canvas};
use std::{cell::Cell, rc::Rc};

gpui::actions!(settings, [RevealControl]);

impl Panels {
    pub(super) fn traverse_setting(
        &mut self,
        reverse: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_setting_choices(cx);
        if reverse {
            w.focus_prev(cx);
        } else {
            w.focus_next(cx);
        }
        w.dispatch_action(Box::new(RevealControl), cx);
    }

    pub(crate) fn settings_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page != super::super::Page::Settings {
            return false;
        }
        let stroke = &event.keystroke;
        let mut mods = stroke.modifiers;
        let reverse = mods.shift;
        mods.shift = false;
        if stroke.key == "tab" && !mods.modified() {
            self.traverse_setting(reverse, w, cx);
            return true;
        }
        !stroke.modifiers.modified() && self.setting_choice_key(&stroke.key, w, cx)
    }
}

pub(super) trait SettingTarget: InteractiveElement + ParentElement + Sized {
    fn reveal_on_tab(self, cx: &Context<Panels>, p: Palette, focus: Option<FocusHandle>) -> Self {
        self.reveal_in(cx, p, focus, None)
    }

    fn reveal_in(
        self,
        cx: &Context<Panels>,
        p: Palette,
        focus: Option<FocusHandle>,
        inner: Option<gpui::ScrollHandle>,
    ) -> Self {
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let measure = bounds.clone();
        self.child(
            canvas(
                move |b, _, _| measure.set(b),
                move |b, _, w, _| {
                    if focus.as_ref().is_some_and(|f| f.is_focused(w))
                        && w.last_input_was_keyboard()
                    {
                        w.paint_quad(gpui::outline(
                            b.dilate(px(2.)),
                            p.accent,
                            gpui::BorderStyle::Solid,
                        ));
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_action(cx.listener(move |s, _: &RevealControl, w, _| {
            let mut target = bounds.get().dilate(px(16.));
            // For a bounded sublist, reveal the item there first and then
            // reveal its resulting position in the settings viewport.
            for scroll in inner.iter().chain([&s.settings.scroll]) {
                let viewport = scroll.bounds();
                let dy = (viewport.top() - target.top()).max(px(0.))
                    + (viewport.bottom() - target.bottom()).min(px(0.));
                if dy != px(0.) {
                    let mut offset = scroll.offset();
                    let next = (offset.y + dy).clamp(-scroll.max_offset().y, px(0.));
                    target.origin.y += next - offset.y;
                    offset.y = next;
                    scroll.set_offset(offset);
                    w.refresh();
                }
            }
        }))
    }
}

impl SettingTarget for Div {}
impl SettingTarget for Stateful<Div> {}

pub(super) fn field(
    label: &'static str,
    value: &str,
    secret: bool,
    w: &mut Window,
    cx: &mut Context<Panels>,
) -> Entity<InputState> {
    let field = super::super::field(label, value, secret, w, cx);
    reveal_on_edit(&field, w, cx);
    field
}

// IME preedit updates the rope without emitting InputEvent::Change. Observe
// the shared buffer, not key presses (which also miss paste and dictation).
// Ignore layout and cursor blink notifications while the user scrolls.
pub(super) fn reveal_on_edit<M: gpui_base::input::InputModeKind>(
    field: &Entity<gpui_base::input::InputBaseState<M>>,
    w: &mut Window,
    cx: &mut Context<Panels>,
) {
    let mut previous = field.read(cx).text().clone();
    cx.observe_in(field, w, move |s, field, w, cx| {
        let input = field.read(cx);
        if input.text() != &previous {
            previous = input.text().clone();
            if s.page == super::super::Page::Settings && input.focus_handle(cx).is_focused(w) {
                w.dispatch_action(Box::new(RevealControl), cx);
            }
        }
    })
    .detach();
}

pub(super) fn input(field: &Entity<InputState>, p: Palette, cx: &Context<Panels>) -> Div {
    super::super::input(field, p).reveal_on_tab(cx, p, Some(field.focus_handle(cx)))
}

pub(super) fn button(
    cx: &Context<Panels>,
    p: Palette,
    label: &'static str,
    click: impl Fn(&mut Panels, &mut Window, &mut Context<Panels>) + 'static,
) -> Stateful<Div> {
    common::action(cx, label, tr(cx, label), p, click)
        .h(px(30.))
        .px(px(10.))
        .rounded_md()
        .bg(p.bg_dark)
        .text_size(px(13.))
        .text_color(p.fg)
        .child(tr(cx, label))
}
