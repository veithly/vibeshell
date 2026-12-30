use crate::{Theme, theme::palette};
use gpui::{
    Animation, AnimationExt, Context, Div, Render, SharedString, Window, div, prelude::*, px,
    relative,
};
use std::time::{Duration, Instant};
use vibeshell_native_core::Profile;

// Own the scrolling label strip as a separate view: its frames shouldn't
// re-filter all the connections or read terminal state on every tick.
pub(super) struct Marquee {
    names: Vec<SharedString>,
    start: Instant,
    paused: Option<Instant>,
}

impl Marquee {
    pub(super) fn new(profiles: &[Profile], cx: &Context<Self>) -> Self {
        Self {
            names: profiles
                .iter()
                .map(|r| format!("{} / {}", r.name, r.host).into())
                .collect(),
            start: cx.background_executor().now(),
            paused: None,
        }
    }
}

impl Render for Marquee {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(&cx.global::<Theme>().0);
        let now = self
            .paused
            .unwrap_or_else(|| cx.background_executor().now());
        let phase = if cx.reduce_motion() {
            0.
        } else {
            (now - self.start).as_secs_f32() % 28. / 28.
        };
        let track = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(32.))
            .px(px(16.))
            .children(
                self.names
                    .iter()
                    .cycle()
                    .take(self.names.len() * 2)
                    .cloned()
                    .map(|name| div().flex_none().child(name)),
            );
        let strip = div()
            .id("connection-marquee")
            .flex()
            .flex_none()
            .h(px(28.))
            .items_center()
            .overflow_hidden()
            .bg(p.bg_dark.alpha(0.14))
            .border_b_1()
            .border_color(p.fg.alpha(0.13))
            .text_size(px(10.))
            .font_family("Menlo")
            .text_color(p.fg_dark.blend(p.fg.alpha(0.6)))
            .whitespace_nowrap()
            .on_hover(cx.listener(|this, hover, _, cx| {
                let now = cx.background_executor().now();
                if *hover {
                    this.paused = Some(now);
                } else if let Some(start) = this.paused.take() {
                    this.start += now - start;
                }
                cx.notify();
            }))
            .child(
                div().flex().flex_none().child(
                    track
                        .relative()
                        .left(relative(-0.5 * phase))
                        .debug_selector(|| "marquee-track".into()),
                ),
            );
        if self.paused.is_some() || cx.reduce_motion() {
            strip.into_any_element()
        } else {
            strip
                .with_animation(
                    "marquee-tick",
                    Animation::new(Duration::from_secs(28))
                        .repeat()
                        .with_max_fps(30.),
                    |view, _| view,
                )
                .into_any_element()
        }
    }
}

pub(super) fn enter(card: Div, row: usize, generation: usize) -> impl IntoElement {
    let delay = 35 * row.min(12) as u64;
    card.with_animation(
        (gpui::SharedString::from(format!("enter-{generation}")), row),
        Animation::new(Duration::from_millis(480 + delay)),
        move |card, t| {
            let elapsed = (480 + delay) as f32 * t - delay as f32;
            // Approximate the web ease-out without changing the layout footprint.
            let progress = 1. - (1. - (elapsed / 480.).clamp(0., 1.)).powi(5);
            card.opacity(progress).top(px(26. * (1. - progress)))
        },
    )
}
