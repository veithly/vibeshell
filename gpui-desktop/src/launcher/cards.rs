use super::ToolTip;
use crate::{
    Dialog, Palette, Session, Workspace,
    i18n::tr,
    icon::{self, icon},
};
use gpui::{Context, Div, FontWeight, Role, div, prelude::*, px};
use vibeshell_native_core::{Profile, local_shell::ShellInfo};

#[derive(Clone, Copy)]
enum Entry<'a> {
    Shell(&'a ShellInfo),
    Server(&'a Profile),
}

impl Workspace {
    pub(super) fn connection_cards(
        &self,
        width: f32,
        p: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let filter = |value: &str| value.to_lowercase().contains(&query);
        // Keep original indices as well as the frozen profile. Filtering must
        // never turn row 0 into an approval for another saved route.
        let entries: Vec<_> = if self.ssh {
            self.profiles
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    query.is_empty()
                        || filter(&r.name)
                        || filter(&r.host)
                        || filter(&r.username)
                        || if r.teleport {
                            filter("Teleport")
                        } else {
                            filter(&r.port.to_string())
                        }
                        || self.profile_tags.matches(&r.id, &query)
                })
                .map(|(i, r)| (i, Entry::Server(r)))
                .collect()
        } else {
            self.launcher
                .shells
                .iter()
                .enumerate()
                .filter(|(_, s)| query.is_empty() || filter(&format!("{} {}", s.name, s.path)))
                .map(|(i, s)| (i, Entry::Shell(s)))
                .collect()
        };
        let area = div()
            .id("connections")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.launcher.scroll)
            .p(px(20.));
        if entries.is_empty() {
            return area.child(
                div()
                    .debug_selector(|| "launcher-empty".into())
                    .h(px(224.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(16.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(icon(icon::SNIPPETS, 28., p.fg_dark.blend(p.fg.alpha(0.6))))
                    .child(tr(
                        cx,
                        if self.ssh {
                            "No servers yet"
                        } else {
                            "No local shells found"
                        },
                    )),
            );
        }
        let mut cards = if self.grid {
            // repeat(auto-fill, minmax(160px, 1fr)) with a 12 px gap.
            div()
                .grid()
                .grid_cols(((width + 12.) / 172.).floor().max(1.) as u16)
                .gap(px(12.))
        } else {
            div()
                .flex()
                .flex_col()
                .rounded(px(8.))
                .overflow_hidden()
                .border_1()
                .border_color(p.fg.alpha(0.13))
        };
        let len = entries.len();
        for (row, (index, entry)) in entries.into_iter().enumerate() {
            let count = match entry {
                Entry::Server(profile) => self
                    .session_tabs(cx)
                    .filter(|tab| {
                        let s = tab.session.read(cx);
                        !s.ended && s.container.is_none() && s.reviewed_profile() == Some(profile)
                    })
                    .count(),
                Entry::Shell(_) => 0,
            };
            let mut item = div()
                .relative()
                .group("connection")
                .flex()
                .flex_none()
                .min_w_0()
                .overflow_hidden()
                .debug_selector(move || format!("connection-card-{index}"))
                .when(self.grid, |d| {
                    d.flex_col().h(px(132.)).rounded(px(8.)).border_1()
                })
                .when(!self.grid, |d| {
                    let grouped = matches!(entry, Entry::Server(r) if self.profile_tags.group(&r.id).is_some());
                    // A 16.5px detail line: round cumulative row edges, not every row down.
                    let line = if row % 2 == 0 { 73. } else { 72. };
                    let height = line + if grouped { 19. } else { 0. };
                    d.h(px(if row + 1 < len {height + 1.} else {height}))
                })
                .when(!self.grid && row + 1 < len, |d| d.border_b_1())
                .border_color(p.fg.alpha(0.13))
                .hover(move |d| d.bg(p.fg.alpha(0.10)))
                .child(self.connection_button(index, entry, count, p, cx));
            if let Entry::Server(profile) = entry {
                item = item.child(self.server_actions(index, profile, count, p, cx));
                if count > 0 {
                    item = item.child(
                        div()
                            .absolute()
                            .right(px(8.))
                            .bottom(px(8.))
                            .text_size(px(10.))
                            .font_family("Menlo")
                            .text_color(p.green)
                            .child(count.to_string()),
                    );
                }
            }
            cards = cards.child(super::motion::enter(item, row, self.launcher.generation));
        }
        area.child(cards)
    }

    fn connection_button(
        &self,
        index: usize,
        entry: Entry<'_>,
        count: usize,
        p: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let mut mark = div()
            .flex()
            .flex_none()
            .size(px(32.))
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .bg(p.ink().alpha(0.18));
        let mut button = div()
            .id((
                if self.ssh {
                    "ssh-profile"
                } else {
                    "local-shell"
                },
                index,
            ))
            .debug_selector(move || format!("open-profile-{index}"))
            .role(Role::Button)
            .focusable()
            .tab_stop(true)
            .focus_visible(move |d| d.border_1().border_color(p.ink()))
            .flex()
            .flex_1()
            .min_w_0()
            .cursor_pointer()
            .overflow_hidden()
            .when(self.grid, |d| d.flex_col().p(px(12.)))
            .when(!self.grid, |d| d.items_center().gap(px(12.)).p(px(16.)));
        let (name, detail, group, default) = match entry {
            Entry::Shell(shell) => {
                let glyph = match shell.id.as_str() {
                    "pwsh" | "powershell" => "PS",
                    "cmd" => "CMD",
                    _ => "$",
                };
                mark = mark
                    .when(self.grid, |d| d.w_full())
                    .text_size(px(10.))
                    .font_family("Menlo")
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.ink())
                    .child(glyph);
                let chosen = shell.clone();
                button = button.on_click(cx.listener(move |s, _, w, cx| {
                    if s.dialog != Some(Dialog::Launcher) || s.ssh {
                        return;
                    }
                    if s.tabs.len() + s.detached.len() >= 100 {
                        s.notice = Some(
                            tr(
                                cx,
                                "Close a tab before opening another session (100 maximum).",
                            )
                            .into(),
                        );
                        cx.notify();
                        return;
                    }
                    match Session::open_shell(&chosen, &s.backend, w, cx) {
                        Ok(tab) => s.open_tab(tab, w, cx),
                        Err(e) => {
                            s.notice = Some(e);
                            cx.notify();
                        }
                    }
                }));
                (&shell.name, shell.path.clone(), None, shell.is_default)
            }
            Entry::Server(profile) => {
                mark = mark.child(if count > 0 {
                    icon(icon::WIFI, 16., p.green)
                } else {
                    icon(icon::SERVER, 16., p.ink())
                });
                let reviewed = profile.clone();
                button = button.on_click(
                    cx.listener(move |s, _, w, cx| s.select_server(&reviewed, false, w, cx)),
                );
                let detail = if profile.teleport {
                    format!("Teleport · {}@{}", profile.username, profile.host)
                } else {
                    format!("{}@{}:{}", profile.username, profile.host, profile.port)
                };
                (
                    &profile.name,
                    detail,
                    self.profile_tags.group(&profile.id),
                    false,
                )
            }
        };
        let muted = p.fg_dark.blend(p.fg.alpha(0.6));
        let label = || {
            div()
                .min_w_0()
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
        };
        let text = div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_1()
            .gap(px(4.))
            .font_weight(FontWeight::NORMAL)
            .child(
                label()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .child(name.clone()),
            )
            .child(
                label()
                    .font_family("Menlo")
                    .text_size(px(11.))
                    .line_height(px(16.5))
                    .text_color(muted)
                    .child(detail.clone()),
            )
            .when_some(group, |d, g| {
                d.child(
                    label()
                        .text_size(px(10.))
                        .line_height(px(15.))
                        .text_color(muted)
                        .child(g.to_owned()),
                )
            });
        button
            .aria_label(name.clone())
            .aria_description(detail)
            .child(mark)
            .child(text)
            .when(default, |d| {
                d.child(
                    div()
                        .text_size(px(10.))
                        .line_height(px(15.))
                        .text_color(p.ink())
                        .child("Default"),
                )
            })
    }

    fn server_actions(
        &self,
        index: usize,
        r: &Profile,
        count: usize,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let mut actions = div()
            .flex()
            .flex_none()
            .gap(px(2.))
            .items_center()
            .when(self.grid, |d| d.absolute().top(px(8.)).right(px(8.)))
            .when(!self.grid, |d| d.pr(px(8.)));
        for (id, label, path) in [
            ("fresh-server", "Open a new SSH session", icon::ADD),
            ("edit-server", "Edit", icon::PENCIL),
            ("remove-server", "Remove server", icon::TRASH),
        ] {
            if id == "fresh-server" && count == 0 {
                continue;
            }
            let reviewed = r.clone();
            actions = actions.child(
                div()
                    .id((id, index))
                    .occlude()
                    .debug_selector(move || format!("{id}-{index}"))
                    .role(Role::Button)
                    .aria_label(format!("{} · {}", tr(cx, label), r.name))
                    .tooltip(move |_, cx| cx.new(|_| ToolTip(label)).into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus(move |d| d.shadow(super::focus_ring(p, false)))
                    .focus_visible(move |d| d.shadow(super::focus_ring(p, true)))
                    .hover(move |d| {
                        d.bg(if id == "remove-server" {
                            p.red.alpha(0.14)
                        } else {
                            p.fg.alpha(0.1)
                        })
                    })
                    .child(icon(path, 14., p.fg_dark))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        if s.dialog != Some(Dialog::Launcher)
                            || s.launcher.reviewing()
                            || !s.ssh
                            || !s.profiles.contains(&reviewed)
                        {
                            return;
                        }
                        if id == "fresh-server" {
                            s.select_server(&reviewed, true, w, cx);
                            return;
                        }
                        if id == "remove-server" {
                            s.review_server_removal(&reviewed, w, cx);
                        } else {
                            s.edit_server(&reviewed.id, w, cx);
                        }
                    })),
            );
        }
        actions
    }
}
