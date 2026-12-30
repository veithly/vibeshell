//! Opt-in import to a new, inactive GPUI profile. Never retarget an open
//! session, preferences file, workspace autosave or running CLI/MCP owner.
use crate::i18n::tr;
use crate::{
    Dialog, Workspace, agent_services::visible, button, terminal::tauri_preferences, theme::Palette,
};
use gpui::{Context, Div, FocusHandle, FontWeight, PathPromptOptions, Window, div, prelude::*, px};
use vibeshell_native_core::profile_import::{BackupOptions, BackupReview, StartupProfile};

fn profile_label(profile: &StartupProfile, cx: &gpui::App) -> String {
    match profile.imported_id() {
        Some(id) => format!("{} · {id}", tr(cx, "Imported profile")),
        None => tr(cx, "Original GPUI profile").into(),
    }
}

#[derive(Default)]
pub(crate) struct Migration {
    generation: u64,
    picking: bool,
    pub(crate) importing: bool,
    review: Option<BackupReview>,
    options: BackupOptions,
    details: bool,
    detail_page: usize,
    profiles: Vec<StartupProfile>,
    created: Option<StartupProfile>,
    error: Option<String>,
    visible: Option<FocusHandle>,
}

impl Migration {
    pub(crate) fn cancel_review(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.picking = false;
        self.review = None;
        self.options = BackupOptions::default();
        self.details = false;
        self.detail_page = 0;
    }
    pub(crate) fn clear(&mut self) {
        self.cancel_review();
        self.created = None;
        self.visible = None;
        self.profiles.clear();
        self.error = None;
    }
}

impl Workspace {
    fn migration_visible(&self, w: &Window) -> bool {
        self.dialog == Some(Dialog::Migration)
            && w.is_visible()
            && self
                .migration
                .visible
                .as_ref()
                .is_some_and(|h| h.is_rendered(w))
    }

    pub(crate) fn show_migration(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() || !matches!(self.dialog, None | Some(Dialog::Launcher)) {
            return;
        }
        self.cancel_gesture(cx);
        self.cancel_remote_checks();
        self.dialog = Some(Dialog::Migration);
        self.notice = None;
        self.migration.clear();
        self.migration.visible = Some(cx.focus_handle());
        self.refresh_startup_profiles();
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn refresh_startup_profiles(&mut self) {
        let result = match &self.backend {
            Ok(backend) => backend.startup_profiles(),
            Err(_) => vibeshell_native_core::Backend::recovery_profiles(),
        };
        match result {
            Ok(profiles) => self.migration.profiles = profiles,
            Err(error) => self.migration.error = Some(error),
        }
    }

    fn choose_backup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.migration_visible(w) || self.migration.importing || self.migration.picking {
            return;
        }
        let Ok(backend) = self.backend.clone() else {
            return;
        };
        self.migration.cancel_review();
        self.migration.created = None;
        self.migration.error = None;
        self.migration.picking = true;
        let generation = self.migration.generation;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a VibeShell backup folder".into()),
        });
        cx.notify();
        cx.spawn_in(w, async move |weak, cx| {
            let choice = picker.await;
            if !matches!(
                weak.update_in(cx, |s, w, _| s.migration.generation == generation
                    && s.migration_visible(w)),
                Ok(true)
            ) {
                return;
            }
            let result = match choice {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    cx.background_spawn(async move { backend.review_backup(&paths[0]).map(Some) })
                        .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("Could not open the folder picker.".into()),
            };
            let _ = weak.update_in(cx, |s, w, cx| {
                if s.migration.generation != generation || !s.migration_visible(w) {
                    return;
                }
                s.migration.picking = false;
                match result {
                    Ok(review) => s.migration.review = review,
                    Err(error) => s.migration.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_backup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.migration_visible(w) || self.migration.importing {
            return;
        }
        let Some(review) = self.migration.review.take() else {
            return;
        };
        let options = self.migration.options;
        self.migration.importing = true;
        self.migration.error = None;
        cx.notify();
        let result =
            cx.background_spawn(async move { review.import(options, tauri_preferences::stage) });
        cx.spawn(async move |weak, cx| {
            let result = result.await;
            let _ = weak.update(cx, |s, cx| {
                s.migration.importing = false;
                s.migration.cancel_review();
                match result {
                    Ok(profile) => {
                        s.migration.created = Some(profile);
                        s.refresh_startup_profiles();
                    }
                    Err(error) => s.migration.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_startup_profile(&mut self, index: usize, w: &Window, cx: &mut Context<Self>) {
        if !self.migration_visible(w)
            || self.migration.importing
            || self.migration.picking
            || self.migration.review.is_some()
        {
            return;
        }
        let Some(profile) = self.migration.profiles.get(index) else {
            return;
        };
        if self.services.running() {
            self.migration.error =
                Some("Stop CLI & MCP access before changing the startup profile.".into());
        } else {
            self.migration.error = match &self.backend {
                Ok(backend) => backend.select_on_restart(profile),
                Err(_) => vibeshell_native_core::Backend::recover_on_restart(profile),
            }
            .err();
            self.refresh_startup_profiles();
        }
        cx.notify();
    }

    pub(crate) fn migration_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let m = &self.migration;
        let row = || div().flex().flex_none().items_center().gap_2();
        let title = |label: &'static str| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child(tr(cx, label))
        };
        let note = |text: String| div().whitespace_normal().text_color(p.fg_dark).child(text);
        let mut panel = div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(14.))
            .when_some(m.visible.as_ref(), |d, h| d.track_focus(h))
            .child(
                row()
                    .px_5()
                    .py_3()
                    .border_b_1()
                    .border_color(p.bg_hl)
                    .child(title("Profiles & migration"))
                    .child(div().flex_1())
                    .when(!m.importing, |d| {
                        d.child(
                            button(cx, "Done", p, false)
                                .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                        )
                    }),
            );
        if let Some(error) = &m.error {
            panel = panel.child(div().px_5().pt_3().text_color(p.red).child(error.clone()));
        }
        let mut body = div().flex().flex_col().gap_3().p_5();
        if let Some(review) = &m.review {
            let n = &review.summary;
            body=body.child(title("Review this backup"))
                .child(note(visible(&review.source().to_string_lossy())))
                .child(crate::i18n::localized!(cx, "{} servers · {} groups · {} of {} saved logins selected · {} trusted host keys","{} 台服务器 · {} 个分组 · 已选凭据 {}/{} · {} 个受信任的主机密钥",n.servers,n.groups,n.included_logins(m.options),n.credentials,n.trust))
                .child(crate::i18n::localized!(cx, "{} databases · {} tunnels · {} snippets · {} installed plugins","{} 个数据库 · {} 条隧道 · {} 个命令片段 · {} 个已安装插件",n.databases,n.tunnels,n.snippets,n.plugins))
                .child(crate::i18n::localized!(cx, "{} commands · {} activity records","{} 条命令 · {} 条活动记录",n.commands,n.activity))
                .when(n.proxy,|d|d.child(tr(cx, "The saved outbound proxy will apply to the new profile.")))
                .when(n.preferences,|d|d.child(tr(cx, "Supported terminal and appearance preferences will carry over.")));
            if n.unlinked > 0 {
                body = body.child(note(crate::i18n::localized!(
                    cx,
                    "{} logins have no matching SSH profile. They will stay in the backup.",
                    "{} 个登录项找不到对应的 SSH 服务器，仅保留在备份中。",
                    n.unlinked
                )));
            }
            let options = m.options;
            for (count, label, active, toggle) in [
                (
                    n.recordings,
                    "Unencrypted recordings",
                    options.logs,
                    (|o: &mut BackupOptions| o.logs = !o.logs) as fn(&mut BackupOptions),
                ),
                (
                    n.key_paths.len(),
                    "Local key paths",
                    options.key_paths,
                    |o| o.key_paths = !o.key_paths,
                ),
                (
                    n.name_only.len(),
                    "Logins matched by name only",
                    options.name_only_logins,
                    |o| o.name_only_logins = !o.name_only_logins,
                ),
                (
                    n.external_plugins.len(),
                    "External plugin permissions",
                    options.external_grants,
                    |o| o.external_grants = !o.external_grants,
                ),
            ] {
                if count == 0 {
                    continue;
                }
                body = body.child(
                    row()
                        .id(label)
                        .child(div().flex_1().child(format!("{} · {count}", tr(cx, label))))
                        .child(note(
                            if active {
                                tr(cx, "Included")
                            } else {
                                tr(cx, "Excluded")
                            }
                            .into(),
                        ))
                        .child(
                            button(cx, if active { "Exclude" } else { "Include" }, p, false)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    toggle(&mut s.migration.options);
                                    cx.notify();
                                })),
                        ),
                );
            }
            if !n.key_paths.is_empty() {
                body=body.child(note(tr(cx, "Path-only logins can read private keys on this computer when connecting. If a login is also matched by name, both options are required.").into()));
            }
            if !n.name_only.is_empty() {
                body=body.child(note(tr(cx, "Check the destination of every name-only login. A saved name may now refer to a different host.").into()));
            }
            if !n.login_commands.is_empty() || !n.forwarding.is_empty() {
                body = body.child(crate::i18n::localized!(
                    cx,
                    "{} hosts have login commands · {} use agent forwarding",
                    "{} 台主机设有登录命令 · {} 台开启了 SSH 代理转发",
                    n.login_commands.len(),
                    n.forwarding.len()
                ));
            }
            if n.servers + n.trust + n.plugins > 0 {
                body = body.child(
                    row().child(
                        button(
                            cx,
                            if m.details {
                                "Hide details"
                            } else {
                                "Review hosts & permissions"
                            },
                            p,
                            false,
                        )
                        .debug_selector(|| "migration-details".into())
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.migration.details = !s.migration.details;
                            cx.notify();
                        })),
                    ),
                );
                if m.details {
                    const PAGE: usize = 20;
                    let entries = [
                        ("Name-only login", &n.name_only),
                        ("Private key", &n.key_paths),
                        ("External grant", &n.external_plugins),
                        ("Login command", &n.login_commands),
                        ("Agent forwarding", &n.forwarding),
                        ("Trusted host", &n.trusted_hosts),
                        ("Server", &n.hosts),
                    ];
                    let total = entries.iter().map(|(_, v)| v.len()).sum::<usize>();
                    let offset = m.detail_page * PAGE;
                    if total > PAGE {
                        body = body.child(
                            row()
                                .child(div().flex_1().child(crate::i18n::localized!(
                                    cx,
                                    "{}–{} of {total}",
                                    "第 {}–{} 条，共 {total} 条",
                                    offset + 1,
                                    (offset + PAGE).min(total)
                                )))
                                .when(offset > 0, |d| {
                                    d.child(
                                        button(cx, "Previous", p, false)
                                            .debug_selector(|| "migration-previous".into())
                                            .on_click(cx.listener(|s, _, _, cx| {
                                                s.migration.detail_page =
                                                    s.migration.detail_page.saturating_sub(1);
                                                cx.notify();
                                            })),
                                    )
                                })
                                .when(offset + PAGE < total, |d| {
                                    d.child(
                                        button(cx, "Next", p, false)
                                            .debug_selector(|| "migration-next".into())
                                            .on_click(cx.listener(move |s, _, _, cx| {
                                                if (s.migration.detail_page + 1) * PAGE < total {
                                                    s.migration.detail_page += 1;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                }),
                        );
                    }
                    let mut rows = div()
                        .id(("migration-page", m.detail_page))
                        .max_h(px(230.))
                        .overflow_y_scroll()
                        .bg(p.bg_dark)
                        .rounded_md()
                        .p_2();
                    for (label, item) in entries
                        .into_iter()
                        .flat_map(|(label, items)| items.iter().map(move |item| (label, item)))
                        .skip(offset)
                        .take(PAGE)
                    {
                        rows = rows.child(div().py_1().whitespace_normal().child(format!(
                            "{} · {}",
                            tr(cx, label),
                            visible(item)
                        )));
                    }
                    if total > 0 {
                        body = body.child(rows);
                    }
                }
            }
            body=body.child(div().mt_2().pt_3().border_t_1().border_color(p.bg_hl).child(tr(cx, "Only import a backup you trust.")))
                .child(note(tr(cx, "The new profile will trust these SSH host keys and keep login commands, agent forwarding and built-in plugin permissions. Credentials will be encrypted under new keys. No connections will open.").into()))
                .child(note(tr(cx, "Pair cloud sync again and reconfigure AI credentials separately. WebView layouts, drafts, custom CSS and automatic approvals are excluded.").into()));
            panel = panel.child(
                div()
                    .id("migration-review")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            );
            return panel.child(
                row()
                    .px_5()
                    .py_3()
                    .border_t_1()
                    .border_color(p.bg_hl)
                    .child(div().flex_1())
                    .child(
                        button(cx, "Cancel", p, false).on_click(cx.listener(|s, _, _, cx| {
                            s.migration.cancel_review();
                            cx.notify();
                        })),
                    )
                    .child(
                        button(cx, "Trust & create profile", p, true)
                            .debug_selector(|| "migration-import".into())
                            .on_click(cx.listener(|s, _, w, cx| s.import_backup(w, cx))),
                    ),
            );
        }
        if m.importing {
            return panel.child(body.child(title("Creating a separate profile…")).child(note(tr(cx, "Keep this window open while VibeShell checks the new database and credentials.").into())));
        }
        if let Some(created) = &m.created {
            body = body.child(div().text_color(p.green).child(crate::i18n::localized!(
                cx,
                "{} is ready.",
                "{} 已就绪。",
                profile_label(created, cx)
            )));
        }
        body = body.child(title("On next launch"));
        if self.backend.is_err() {
            body=body.child(note(tr(cx, "The selected profile could not open. Choose another profile and reopen VibeShell to recover.").into()));
        }
        for (i, profile) in m.profiles.iter().enumerate() {
            let just_created = m
                .created
                .as_ref()
                .is_some_and(|new| new.same_profile(profile));
            body = body.child(
                row()
                    .id(("startup-profile", i))
                    .min_h(px(36.))
                    .child(div().flex_1().child(profile_label(profile, cx)))
                    .when(profile.current, |d| {
                        d.child(div().text_color(p.fg_dark).child(tr(cx, "Open now")))
                    })
                    .when(profile.selected, |d| {
                        d.child(div().text_color(p.green).child(tr(cx, "Selected")))
                    })
                    .when(!profile.selected && !m.picking, |d| {
                        d.child(
                            button(cx, "Use next launch", p, just_created)
                                .debug_selector(|| "migration-select".into())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.select_startup_profile(i, w, cx)
                                })),
                        )
                    }),
            );
        }
        if self.backend.is_err() {
            return panel.child(
                div()
                    .id("recovery-profiles")
                    .overflow_y_scroll()
                    .child(body),
            );
        }
        body=body.child(note(if m.profiles.iter().any(|p|p.selected && !p.current) {tr(cx,"Quit and reopen VibeShell to switch. Your open sessions and files still use the current profile.")} else {tr(cx,"Switch back here at any time. Each profile keeps its own data, credentials and layout.")}.into()))
            .child(title("Import from VibeShell 1.2.5").mt_3())
            .child(note(tr(cx, "Close the Tauri app and its daemon. Choose a private local backup folder with these two subfolders:").into()))
            .child(div().rounded_md().bg(p.bg_dark).p_3().flex().flex_col().gap_2()
                .child(tr(cx, "Desktop/    vibeshell.db and ssh_fingerprints.json, if present"))
                .child(tr(cx, "Project/    ssh_credentials.key and .salt, dbconn.key and .salt"))
                .child(note(tr(cx, "Only include key pairs used by this backup. The recordings folder is optional.").into())))
            .child(row().when(!m.picking,|d|d.child(button(cx, "Choose backup folder…",p,true).debug_selector(||"migration-choose".into()).on_click(cx.listener(|s,_,w,cx|s.choose_backup(w,cx)))))
                .when(m.picking,|d|d.child(tr(cx, "Checking backup…"))));
        panel.child(
            div()
                .id("migration-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests {
    use super::*;
    use crate::{
        Theme, panels,
        terminal::{PreferenceStore, Preferences},
    };
    use gpui::{TestAppContext, VisualTestContext, size};
    use std::fs;
    use vibeshell_native_core::{AddServerSpec, Backend};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn all_migration_review_pages_are_reachable(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let folder = base.join("Backup");
        fs::create_dir_all(folder.join("Project")).unwrap();
        let source = Backend::open_at(&folder.join("Desktop")).unwrap();
        for i in 0..101 {
            source
                .add_profile(AddServerSpec {
                    name: format!("Host {i:03}"),
                    host: "fixture.invalid".into(),
                    port: 22,
                    username: "user".into(),
                    auth_type: "password".into(),
                    ..Default::default()
                })
                .unwrap();
        }
        drop(source);
        let backend = Backend::open_at(&base.join("Native")).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
            cx.set_global(Preferences::default());
        });
        let (workspace, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
        cx.simulate_accessibility_activation();
        cx.simulate_resize(size(px(1100.), px(950.)));
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "desktop-migration");
        click(cx, "migration-choose");
        cx.simulate_path_prompt_response(|_| Some(vec![folder]));
        click(cx, "migration-details");
        for _ in 0..5 {
            click(cx, "migration-next");
        }
        assert!(cx.debug_bounds("migration-next").is_none());
        cx.read_entity(&workspace, |s, _| {
            assert_eq!(s.migration.detail_page, 5);
            assert!(
                s.migration.review.as_ref().unwrap().summary.hosts[100].starts_with("Host 100")
            );
        });
        click(cx, "migration-previous");
        assert!(cx.debug_bounds("migration-next").is_some());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(backend.startup_profiles().unwrap().len(), 1);
    }

    #[gpui::test]
    fn review_and_select_next_profile_never_retarget_the_open_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let home = base.join("Native");
        let folder = base.join("Backup");
        fs::create_dir_all(folder.join("Project")).unwrap();
        let a = Backend::open_at(&folder.join("Desktop")).unwrap();
        a.database()
            .set_setting("app_settings", r#"{"terminal":{"fontSize":18}}"#)
            .unwrap();
        a.add_profile(AddServerSpec {
            name: "Review me".into(),
            host: "fixture.invalid".into(),
            port: 22,
            username: "user".into(),
            auth_type: "password".into(),
            ..Default::default()
        })
        .unwrap();
        drop(a);
        let backend = Backend::open_at(&home).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
            cx.set_global(Preferences::default());
        });
        let (workspace, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
        cx.simulate_accessibility_activation();
        cx.simulate_resize(size(px(1100.), px(800.)));
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "desktop-migration");
        click(cx, "migration-choose");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_keystrokes("escape");
        cx.simulate_path_prompt_response(|_| Some(vec![folder.clone()]));
        cx.run_until_parked();
        cx.read_entity(&workspace, |s, _| {
            assert!(s.dialog.is_none() && s.migration.review.is_none())
        });
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "desktop-migration");
        click(cx, "migration-choose");
        cx.simulate_path_prompt_response(|spec| {
            assert!(spec.directories && !spec.multiple && !spec.files);
            Some(vec![folder])
        });
        cx.run_until_parked();
        cx.read_entity(&workspace, |s, _| {
            assert!(s.migration.review.is_some(), "{:?}", s.migration.error)
        });
        assert_eq!(backend.startup_profiles().unwrap().len(), 1);
        click(cx, "migration-import");
        cx.read_entity(&workspace, |s, _| {
            assert!(s.migration.created.is_some(), "{:?}", s.migration.error)
        });
        assert!(!home.join("active-profile").exists());
        click(cx, "migration-select");
        assert!(!home.join("active-profile").exists());
        let id = fs::read_to_string(home.join("pending-profile")).unwrap();
        let new = home.join("profiles").join(id);
        let profile = Backend::open_at(&new).unwrap();
        assert_eq!(profile.profiles().unwrap()[0].name, "Review me");
        assert_eq!(
            Preferences::load(&PreferenceStore(Ok(new)), None).font_size,
            18.
        );
        assert!(backend.profiles().unwrap().is_empty());
        cx.read_entity(&workspace, |s, _| {
            assert!(s.tabs.is_empty() && !s.services.running())
        });
    }
}
