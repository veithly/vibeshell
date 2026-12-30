//! Enabling authorizes one exact destination for this run. Changing it always
//! requires a fresh credential and consent; never repopulate a saved key.
use super::{Panels, Section, button, field, group, note, row};
use crate::{
    i18n::{localized, tr},
    panels::Page,
    terminal::{PredictionSession, Preferences},
    theme::Palette,
};
use gpui::{Context, Div, Entity, Window, div, prelude::*, px};
use gpui_base::input::InputState;
use vibeshell_native_core::prediction::{Prediction, Provider};

pub(super) struct Form {
    provider: Provider,
    base: Entity<InputState>,
    model: Entity<InputState>,
    key: Entity<InputState>,
    min: Entity<InputState>,
    delay: Entity<InputState>,
}

impl Form {
    fn new(provider: Provider, w: &mut Window, cx: &mut Context<Panels>) -> Self {
        let (base, model) = provider.defaults();
        Self {
            provider,
            base: field("Base URL", base, false, w, cx),
            model: field("Model", model, false, w, cx),
            key: field("API key", "", true, w, cx),
            min: field("Minimum characters", "2", false, w, cx),
            delay: field("Delay (ms)", "450", false, w, cx),
        }
    }

    fn read(&self, cx: &Context<Panels>) -> Option<Prediction> {
        let min = self.min.read(cx).value().parse().ok()?;
        let delay = self.delay.read(cx).value().parse().ok()?;
        Prediction::new(
            self.provider,
            &self.base.read(cx).value(),
            self.model.read(cx).value().to_string(),
            self.key.read(cx).value().to_string(),
            min,
            delay,
        )
    }
}

impl Panels {
    pub(crate) fn watch_prediction(cx: &mut Context<Self>) {
        cx.observe_global::<crate::terminal::PredictionSession>(|this, cx| {
            this.settings.prediction = None;
            cx.notify();
        })
        .detach();
    }

    fn enable_prediction(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Settings
            || self.settings.section != Section::Prediction
            || !cx.global::<Preferences>().suggestions
            || PredictionSession::active(cx).is_some()
        {
            return;
        }
        let (Some(form), Some(backend)) = (&self.settings.prediction, &self.profile_backend) else {
            return;
        };
        let Some(config) = form.read(cx) else {
            self.settings.error = Some(tr(cx, "Check the URL, model, API key and ranges.").into());
            return;
        };
        self.settings.prediction = None;
        self.settings.error = None;
        cx.set_global(PredictionSession(Some((config.into(), backend.clone()))));
    }

    pub(super) fn prediction_view(
        &mut self,
        w: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = group().gap(px(8.));
        if let Some((active, _)) = PredictionSession::active(cx) {
            return body
                .child(row().child(div().text_color(p.accent).child(tr(cx,"On for all terminals")))
                    .child(button(cx,p,"Disable and forget",|_,_,cx|cx.set_global(PredictionSession::default()))))
                .child(note(p, active.endpoint()))
                .child(note(p,localized!(cx,
                    "{} · At least {} characters · {} ms delay",
                    "{} · 至少 {} 个字符 · 延迟 {} 毫秒",
                    active.model(), active.min_chars(), active.delay().as_millis())))
                .child(note(p,tr(cx,"Review AI suggestions before inserting. Tab or → inserts text; Esc dismisses it.")))
                .child(note(p,tr(cx,"Disable to change providers. Quitting clears the key and all prediction settings.")));
        }
        if !cx.global::<Preferences>().suggestions {
            return body.child(note(
                p,
                localized!(
                    cx,
                    "Turn on Command suggestions below first.",
                    "请先在下方开启命令补全。"
                ),
            ));
        }
        if self.profile_backend.is_none() {
            return body.child(note(p, tr(cx, "Prediction requires a native backend.")));
        }
        let form = self
            .settings
            .prediction
            .get_or_insert_with(|| Form::new(Provider::OpenAi, w, cx));
        let mut providers = row().child(div().flex_1().child(tr(cx, "Provider")));
        for (provider, name) in [(Provider::OpenAi, "OpenAI"), (Provider::Claude, "Claude")] {
            providers = providers.child(
                button(cx, p, name, move |s, w, cx| {
                    if s.settings
                        .prediction
                        .as_ref()
                        .is_some_and(|f| f.provider != provider)
                    {
                        s.settings.prediction = Some(Form::new(provider, w, cx));
                        s.settings.error = None;
                    }
                })
                .when(form.provider == provider, |b| {
                    b.bg(p.accent).text_color(p.on_accent)
                }),
            );
        }
        let line = |label: &'static str, control: &Entity<InputState>, width: f32, hint: &str| {
            row()
                .flex_none()
                .child(div().flex_1().child(tr(cx, label)))
                .when(!hint.is_empty(), |d| d.child(note(p, hint)))
                .child(
                    super::common::editor(control, width, p, cx)
                        .debug_selector(move || format!("prediction-{label}")),
                )
        };
        body=body.child(note(p,tr(cx,"All local and SSH terminals will send recognized command prefixes to this provider. No history, pasted text or argument values. Provider charges may apply.")))
            .child(providers)
            .child(line("API key",&form.key,320.,""))
            .child(line("Base URL",&form.base,320.,""))
            .child(note(p,tr(cx,"Use HTTPS without credentials or query parameters. HTTP requires 127.0.0.1 and no proxy.")))
            .child(line("Model",&form.model,320.,""))
            .child(line("Minimum characters",&form.min,96.,"1–20"))
            .child(line("Delay (ms)",&form.delay,96.,"150–2000"));
        body.child(
            row().justify_end().child(
                button(cx, p, "Allow until quit", |s, _, cx| {
                    s.enable_prediction(cx)
                })
                .bg(p.accent)
                .text_color(p.on_accent),
            ),
        )
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests;
