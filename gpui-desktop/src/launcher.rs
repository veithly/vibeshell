use crate::{
    Dialog, Workspace, button,
    icon::{self, icon},
    panels::Page,
    theme::Palette,
};
use gpui::Focusable;
use gpui::{Context, Div, FontWeight, Role, Stateful, Window, div, prelude::*, px, relative};
use gpui_base::input::Input;
use vibeshell_native_core::Target;

pub(crate) fn tool(label: &'static str, path: &'static str, p: Palette) -> Stateful<Div> {
    div()
        .id(label)
        .debug_selector(move || format!("toolbar-{label}"))
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .flex()
        .size(px(34.))
        .rounded_lg()
        .justify_center()
        .items_center()
        .text_color(p.fg_dark)
        .cursor_pointer()
        .hover(move |s| s.bg(p.bg_hl).text_color(p.fg))
        .child(icon(path, 16., p.fg_dark))
}

impl Workspace {
    pub(crate) fn show_launcher(&mut self, ssh: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() {
            return;
        }
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        self.ssh = ssh;
        self.dialog = Some(Dialog::Launcher);
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.profiles.clear();
        self.notice = None;
        if ssh {
            match self
                .backend
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|b| b.profiles())
            {
                Ok(list) => self.profiles = list,
                Err(error) => self.notice = Some(error),
            }
        }
        self.search.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn launcher(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let mut modes = div()
            .flex_none()
            .flex()
            .items_center()
            .bg(p.bg_dark)
            .rounded_md()
            .p(px(2.));
        for (ssh, label, path) in [
            (false, "Local Shell", icon::SCREEN),
            (true, "SSH", icon::SERVER),
        ] {
            modes = modes.child(
                div()
                    .id(label)
                    .role(Role::Button)
                    .aria_label(label)
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(32.))
                    .px_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(self.ssh == ssh, |d| d.bg(p.bg_hl))
                    .hover(move |d| d.text_color(p.accent))
                    .child(icon(path, 16., p.fg_dark))
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| this.show_launcher(ssh, w, cx))),
            );
        }
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(p.bg_hl)
            .child(modes)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(36.))
                    .px_3()
                    .bg(p.bg_dark)
                    .rounded_md()
                    .border_1()
                    .border_color(p.bg_hl)
                    .child(icon(icon::SEARCH, 16., p.fg_dark))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .line_height(px(20.))
                            .child(Input::new(&self.search)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .rounded_md()
                    .bg(p.bg_dark)
                    .child(
                        tool("List", icon::LIST, p)
                            .when(!self.grid, |d| d.bg(p.bg_hl))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.grid = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        tool("Grid", icon::GRID, p)
                            .when(self.grid, |d| d.bg(p.bg_hl))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.grid = true;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.ssh, |d| {
                d.child(
                    button("Groups", p, false)
                        .debug_selector(|| "launcher-groups".into())
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.panel(Page::Connect, w, cx);
                            this.panels.update(cx, |p, cx| p.open_groups(false, w, cx));
                        })),
                )
                .child(
                    button("+  Add Server", p, true)
                        .on_click(cx.listener(|this, _, w, cx| this.panel(Page::Connect, w, cx))),
                )
            });
        let filter = self.search.read(cx).value().trim().to_lowercase();
        let items = if self.ssh {
            self.profiles
                .iter()
                .map(|profile| {
                    (
                        profile.name.clone(),
                        format!("{}@{}:{}", profile.username, profile.host, profile.port),
                        Target::Saved(profile.id.clone()),
                    )
                })
                .collect()
        } else {
            vec![(
                "Local Shell".to_owned(),
                "Default shell".to_owned(),
                Target::Local,
            )]
        };
        let mut cards = div().flex().flex_wrap().gap(px(12.)).p_5();
        let mut matches = 0;
        for (index, (title, detail, target)) in items.into_iter().enumerate() {
            if !format!("{title} {detail}").to_lowercase().contains(&filter) {
                continue;
            }
            matches += 1;
            let path = if target == Target::Local {
                icon::SCREEN
            } else {
                icon::SERVER
            };
            cards = cards.child(
                div()
                    .id(("profile", index))
                    .relative()
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .flex()
                    .flex_none()
                    .gap_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(p.bg_hl)
                    .p_3()
                    .cursor_pointer()
                    .when(self.grid, |d| d.flex_col().w(px(186.)).h(px(132.)))
                    .when(!self.grid, |d| d.w_full().h(px(54.)).items_center())
                    .hover(move |d| d.bg(p.bg_dark).border_color(p.accent))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .rounded_md()
                            .bg(p.bg_dark)
                            .text_color(p.accent)
                            .child(icon(path, 16., p.accent)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(p.fg_dark)
                            .child(detail),
                    )
                    .when_some(
                        match &target {
                            Target::Saved(id) => Some(id.clone()),
                            Target::Local => None,
                        },
                        |card, id| {
                            card.child(
                                div()
                                    .id(("edit-server", index))
                                    .debug_selector(move || format!("edit-server-{index}"))
                                    .role(Role::Button)
                                    .aria_label(format!("Edit {title}"))
                                    .when(self.grid, |d| d.absolute().right(px(10.)).top(px(12.)))
                                    .when(!self.grid, |d| d.ml_auto())
                                    .rounded_md()
                                    .bg(p.bg_dark)
                                    .text_color(p.fg)
                                    .text_size(px(12.))
                                    .px_2()
                                    .py_1()
                                    .flex_none()
                                    .hover(move |d| d.text_color(p.accent))
                                    .child("Edit")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        let edit = this
                                            .backend
                                            .as_ref()
                                            .map_err(Clone::clone)
                                            .and_then(|backend| backend.edit_profile(&id));
                                        this.panel(Page::Connect, window, cx);
                                        this.panels.update(cx, |panel, cx| {
                                            panel.edit_profile(edit, window, cx)
                                        });
                                    })),
                            )
                        },
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.launch(title.clone(), target.clone(), w, cx)
                    })),
            );
        }
        if matches == 0 {
            cards = cards.child(div().text_color(p.fg_dark).child(if filter.is_empty() {
                "No saved servers. Add a server to start an SSH session."
            } else {
                "No matching sessions."
            }));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .h(px(56.))
                    .px_4()
                    .gap_3()
                    .bg(p.bg_dark)
                    .child(
                        div()
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .bg(p.fg)
                            .text_color(p.bg)
                            .child(icon(icon::ADD, 16., p.bg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child("Open a connection"),
                    )
                    .child(
                        tool("Close", icon::CLOSE, p)
                            .on_click(cx.listener(|this, _, w, cx| this.dismiss(w, cx))),
                    ),
            )
            .child(bar)
            .child(
                div()
                    .id("connections")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .child(cards),
            )
    }

    pub(crate) fn modal(&self, dialog: Dialog, p: Palette, cx: &mut Context<Self>) -> Div {
        let material = crate::material::current(cx);
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(p.bg_dark.opacity(0.36))
            .flex()
            .items_center()
            .justify_center();
        let card = div()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(material.floating(
                p,
                self.page_ids().next().is_some(),
                matches!(dialog, Dialog::AddProfile | Dialog::Settings),
            ))
            .overflow_hidden()
            .border_1()
            .border_color(p.bg_hl)
            .shadow_lg();
        if dialog == Dialog::Drafts {
            return backdrop.child(
                card.w(relative(0.89))
                    .max_w(px(860.))
                    .h(relative(0.78))
                    .child(self.draft_view(p, cx)),
            );
        }
        if dialog == Dialog::Launcher {
            return backdrop.child(
                card.w(relative(0.86))
                    .max_w(px(1024.))
                    .h(relative(0.82))
                    .max_h(px(720.))
                    .child(self.launcher(p, cx)),
            );
        }
        if matches!(dialog, Dialog::AddProfile | Dialog::Settings) {
            return backdrop.child(
                card.w(relative(0.94))
                    .max_w(px(if dialog == Dialog::Settings {
                        896.
                    } else {
                        580.
                    }))
                    .h(relative(0.87))
                    .child(self.panels.clone()),
            );
        }
        let (heading,body,confirm,cancel)=match dialog {
            Dialog::Restore=>{
                let saved=self.restore.as_ref().expect("restore shown only with saved tabs");
                let ssh=saved.tabs.iter().filter(|t|t.profile_id.is_some()).count();
                ("Restore your workspace?",format!("Open {} new local shells and restore unchanged SSH routes ({ssh} saved)? Older or changed routes require review in the SSH launcher. Post-login commands will not run.",saved.tabs.len()-ssh),"Restore","Start empty")
            }
            Dialog::Close(id)=>{
                let title=self.tabs.iter().find(|t|t.id==id).map(|t|t.session.read(cx).title.as_str()).unwrap_or("Terminal");
                ("Close session?",format!("Closing {title} will end its session and may stop running processes."),"Close session","Cancel")
            }
            Dialog::Quit=>("Quit VibeShell?","This will close all active sessions. The layout will be saved, not running processes.".into(),"Quit","Cancel"),
            Dialog::SaveFailed=>("Save failed","Quit using the previously saved layout? Recent layout changes will be lost.".into(),"Quit anyway","Cancel"),
            _=>unreachable!(),
        };
        backdrop.child(
            card.w(px(440.))
                .gap_4()
                .p_5()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(17.))
                        .child(heading),
                )
                .child(div().text_color(p.fg_dark).child(body))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .justify_end()
                        .child(button(cancel, p, false).on_click(cx.listener(
                            move |this, _, window, cx| {
                                if dialog == Dialog::Restore {
                                    this.restore = None;
                                    this.changed(cx);
                                }
                                this.dismiss(window, cx);
                            },
                        )))
                        .child(
                            button(confirm, p, true)
                                .debug_selector(move || format!("dialog-confirm-{confirm}"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.dialog != Some(dialog) {
                                        return;
                                    }
                                    match dialog {
                                        Dialog::Restore => {
                                            if let Err(error) = this.restore_tabs(window, cx) {
                                                this.notice = Some(error);
                                                cx.notify();
                                            }
                                        }
                                        Dialog::Close(id) => {
                                            this.confirm_close(id, window, cx);
                                        }
                                        Dialog::Quit | Dialog::SaveFailed => {
                                            this.confirm_quit(window, cx)
                                        }
                                        _ => {}
                                    }
                                })),
                        ),
                ),
        )
    }
}
