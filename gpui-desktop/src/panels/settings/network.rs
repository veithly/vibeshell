//! Native route editor. The form never receives a saved proxy password.
use super::{Panels, Section, button, field, group, heading, input, note, row};
use crate::i18n::tr;
use crate::{panels::Page, theme::Palette};
use gpui::{Context, Div, Entity, Window, div, prelude::*, px};
use gpui_base::input::{InputEvent, InputState};
use vibeshell_native_core::network::{ProxyEdit, ProxyMode, ProxySettingsInput};

pub(super) struct Form {
    edit: ProxyEdit,
    mode: ProxyMode,
    url: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    clear: bool,
    saving: bool,
}

impl Panels {
    fn load_network(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Result<Form, String> {
        let backend = self
            .profile_backend
            .as_ref()
            .ok_or("Network settings are unavailable.")?;
        let edit = ProxyEdit::load(backend.database()).map_err(
            |_| "The saved route is invalid. Check the proxy configuration before connecting.",
        )?;
        let view = edit.view();
        let form = Form {
            edit,
            mode: view.mode,
            url: field("Proxy URL", &view.url, false, w, cx),
            username: field("Proxy username", &view.username, false, w, cx),
            password: field("Proxy password", "", true, w, cx),
            clear: false,
            saving: false,
        };
        for input in [&form.url, &form.username, &form.password] {
            cx.subscribe(input, |s, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    s.settings.error = None;
                    s.settings.saved = false;
                    cx.notify();
                }
            })
            .detach();
        }
        Ok(form)
    }

    fn save_network(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Settings || self.settings.section != Section::Network {
            return;
        }
        let (Some(form), Some(backend)) =
            (&mut self.settings.network, self.profile_backend.clone())
        else {
            return;
        };
        if form.saving {
            return;
        }
        let custom = form.mode == ProxyMode::Custom;
        let password = if !custom {
            None
        } else if form.clear {
            Some(String::new())
        } else {
            let value = form.password.read(cx).value().to_string();
            (!value.is_empty()).then_some(value)
        };
        let request = ProxySettingsInput {
            mode: form.mode,
            url: if custom {
                form.url.read(cx).value().to_string()
            } else {
                String::new()
            },
            username: if custom {
                form.username.read(cx).value().to_string()
            } else {
                String::new()
            },
            password,
        };
        self.settings.error = None;
        self.settings.saved = false;
        form.saving = true;
        let owner = form.url.clone();
        let edit = form.edit.clone();
        // Key derivation and SQLite contention must not stall terminal input.
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    edit.apply(backend.database(), request)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = weak.update(cx, |s, cx| {
                let Some(form) = s.settings.network.as_mut().filter(|f| f.url == owner) else {
                    return;
                };
                form.saving = false;
                match result {
                    Ok(()) => {
                        s.settings.network = None;
                        s.settings.saved = true;
                    }
                    Err(error) => s.settings.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn network_view(
        &mut self,
        w: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.settings.network.is_none() {
            match self.load_network(w, cx) {
                Ok(form) => self.settings.network = Some(form),
                Err(error) => {
                    return group()
                        .child(heading(cx, "Outbound proxy"))
                        .child(note(p, error));
                }
            }
        }
        let form = self.settings.network.as_ref().unwrap();
        let mut body = group().child(heading(cx, "Network"));
        if form.saving {
            return body.child(note(p, tr(cx, "Saving the new route…")));
        }
        let mut modes = row();
        for (label, mode) in [
            ("Direct", ProxyMode::Direct),
            ("Environment", ProxyMode::System),
            ("Custom proxy", ProxyMode::Custom),
        ] {
            modes = modes.child(
                button(cx, p, label, move |s, w, cx| {
                    if let Some(f) = &mut s.settings.network {
                        if f.mode != mode {
                            f.password.update(cx, |i, cx| i.set_value("", w, cx));
                            f.clear = false;
                            f.mode = mode;
                        }
                    }
                    s.settings.saved = false;
                    s.settings.error = None;
                })
                .when(form.mode == mode, |d| {
                    d.bg(p.accent).text_color(p.on_accent)
                }),
            );
        }
        body = body.child(modes);
        match form.mode {
            ProxyMode::Direct=>body=body.child(note(p,tr(cx, "Connect without a proxy. Saved proxy details stay on this device."))),
            ProxyMode::System=>body=body.child(note(p,tr(cx, "Use ALL_PROXY, HTTPS_PROXY, HTTP_PROXY and NO_PROXY from the app’s environment. This does not read OS proxy settings."))),
            ProxyMode::Custom=>{
                let line=|label:&'static str,control:&Entity<InputState>|row().child(div().w(px(132.)).child(tr(cx, label))).child(input(control,p,cx));
                body=body.child(note(p,tr(cx, "Use an HTTP, HTTPS, SOCKS4, SOCKS4a, SOCKS5 or SOCKS5h URL. Enter credentials separately.")))
                    .child(line("Proxy URL",&form.url))
                    .child(line("Username",&form.username));
                if !form.clear {body=body.child(line("Password",&form.password));}
                if form.edit.view().has_password {
                    body=body.child(note(p,if form.clear {tr(cx,"Saving will remove the stored password.")} else {tr(cx,"Leave blank to keep the saved password. Changing the URL or username requires a replacement or removal.")}))
                        .child(row().child(button(cx,p,if form.clear {"Keep password"} else {"Remove password"},|s,w,cx| {
                            if let Some(f)=&mut s.settings.network { f.clear=!f.clear;f.password.update(cx,|i,cx|i.set_value("",w,cx)); }
                            s.settings.saved=false;
                            s.settings.error=None;
                        })));
                }
            }
        }
        if form.mode != ProxyMode::Direct {
            body=body.child(note(p,tr(cx, "A failed proxy connection will not fall back to direct access. External tools such as tsh cannot enforce a proxy route.")));
        }
        body.child(
            row()
                .child(
                    button(cx, p, "Save route", |s, _, cx| s.save_network(cx))
                        .bg(p.accent)
                        .text_color(p.on_accent),
                )
                .child(button(cx, p, "Reload route", |s, _, _| {
                    s.settings.network = None;
                    s.settings.saved = false;
                    s.settings.error = None;
                })),
        )
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests {
    use super::*;
    use crate::panels::settings::click_setting as click;
    use crate::{Theme, panels};
    use gpui::{TestAppContext, size};
    use vibeshell_native_core::{Backend, network::ProxySettings};
    #[gpui::test]
    fn desktop_proxy_changes_retain_no_secret_in_fields_and_require_reauth(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(dir.path()).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (panel, cx) = cx.add_window_view(|_, cx| {
            let mut s = Panels::with_settings_backend(Some(&backend), cx);
            s.show(Page::Settings, "paper-white", cx);
            s
        });
        cx.simulate_resize(size(px(960.), px(730.)));
        cx.run_until_parked();
        click(cx, "Network");
        click(cx, "Custom proxy");
        cx.update(|w, cx| {
            panel.update(cx, |s, cx| {
                let f = s.settings.network.as_ref().unwrap();
                for (input, v) in [
                    (&f.url, "socks5h://proxy.invalid:1080"),
                    (&f.username, "tester"),
                    (&f.password, "  synthetic proxy  "),
                ] {
                    input.update(cx, |field, cx| field.set_value(v, w, cx));
                }
            })
        });
        cx.run_until_parked();
        click(cx, "Save route");
        let read = || ProxySettings::load(backend.database()).unwrap().view();
        assert!(read().has_password && read().mode == ProxyMode::Custom);
        cx.update(|w, cx| {
            panel.update(cx, |s, cx| {
                let f = s.settings.network.as_ref().unwrap();
                assert!(f.password.read(cx).value().is_empty());
                f.url.update(cx, |field, cx| {
                    field.set_value("https://other.invalid", w, cx)
                });
            })
        });
        cx.run_until_parked();
        click(cx, "Save route");
        assert_eq!(read().url, "socks5h://proxy.invalid:1080");
        click(cx, "Remove password");
        click(cx, "Save route");
        assert!(!read().has_password && read().url == "https://other.invalid");
        click(cx, "Direct");
        click(cx, "Save route");
        assert_eq!(read().mode, ProxyMode::Direct);
    }
}
