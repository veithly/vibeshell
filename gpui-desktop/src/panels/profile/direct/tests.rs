use super::*;
use crate::{Dialog, Theme, Workspace, i18n::Language, panels, terminal::Preferences};
use gpui::{TestAppContext, VisualTestContext, size};
use std::fs;
use vibeshell_native_core::Backend;

const SSH: &str = "Host build\n HostName build.invalid\n User qa\n Port 2201\n IdentityFile ./not-selected\n RemoteCommand ignored\n ForwardAgent yes\nHost other\n HostName other.invalid\n User qa\nHost duplicate\n HostName build.invalid\n User qa\n Port 2201\nHost private\n ProxyJump gateway\nHost existing\n HostName new.invalid\n User other\n";
const PUTTY: &str = r#"Windows Registry Editor Version 5.00

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\Lab%20Web]
"HostName"="web.invalid"
"PortNumber"=dword:0000089a
"UserName"="deploy"
"Protocol"="ssh"
"PublicKeyFile"="ignored.ppk"
"RemoteCommand"="ignored"
"AgentFwd"=dword:00000001
"ProxyHost"="proxy"
"ProxyMethod"=dword:00000000

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\Telnet]
"HostName"="legacy.invalid"
"Protocol"="telnet"
"#;
const TABBY: &str = r#"profiles:
  - type: ssh
    name: 研发
    options:
      host: dev.invalid
      port: 2203
      user: dev
      privateKeys: [ignored]
      password: ignored
      scripts: [{command: ignored}]
      agentForward: true
  - type: ssh
    name: 跳板
    options: {host: gate.invalid, user: ops, jumpHost: jump}
"#;

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let hit = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    cx.simulate_click(hit.center(), Default::default());
    cx.run_until_parked();
}

fn pick(cx: &mut VisualTestContext, format: &'static str, path: &std::path::Path) {
    click(cx, format);
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![path.into()])
    });
    cx.run_until_parked();
}

fn init(cx: &mut TestAppContext, lang: Language) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            language: lang,
            ..Default::default()
        });
    });
}

#[gpui::test]
fn import_three_sources_then_search_reopened_profiles(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("dest");
    let backend = Backend::open_at(&data).unwrap();
    let before = backend
        .add_profile(AddServerSpec {
            name: "Existing".into(),
            host: "old.invalid".into(),
            username: "original".into(),
            port: 22,
            auth_type: "password".into(),
            credential: Some(" synthetic old ".into()),
            ..Default::default()
        })
        .unwrap();
    let original = backend.edit_profile(&before.id).unwrap().server;
    init(cx, Language::En);
    {
        let (workspace, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-shift-o");
        cx.run_until_parked();
        for (index, (format, file, text)) in [
            ("OpenSSH", "config", SSH),
            ("PuTTY", "export.reg", PUTTY),
            ("Tabby", "config.yaml", TABBY),
        ]
        .into_iter()
        .enumerate()
        {
            let path = tmp.path().join(file);
            let bytes = if index == 1 {
                std::iter::once(0xfeffu16)
                    .chain(text.encode_utf16())
                    .flat_map(u16::to_le_bytes)
                    .collect()
            } else {
                text.as_bytes().to_vec()
            };
            fs::write(&path, &bytes).unwrap();
            click(cx, "launcher-add-server");
            click(cx, "Import SSH file…");
            pick(cx, format, &path);
            assert!(cx.debug_bounds("Review selection").is_none());
            if index == 0 {
                let panel = cx.read_entity(&workspace, |view, _| view.panels.clone());
                cx.read_entity(&panel, |p, _| {
                    let Some(Stage::Select(s)) = &p.profile.as_ref().unwrap().direct else {
                        panic!()
                    };
                    assert_eq!(
                        s.file.rows().iter().map(|r| r.issue).collect::<Vec<_>>(),
                        [
                            None,
                            None,
                            Some(Issue::Duplicate),
                            Some(Issue::Route),
                            Some(Issue::Duplicate)
                        ]
                    );
                });
                click(cx, "Select all");
                click(cx, "select-ssh-1");
            } else {
                assert!(cx.debug_bounds("select-ssh-1").is_none());
                click(cx, "select-ssh-0");
            }
            click(cx, "Review selection");
            click(cx, "Back to list");
            click(cx, "Review selection");
            assert_eq!(backend.profiles().unwrap().len(), index + 1);
            click(cx, "Import selected");
            click(cx, "Done");
            cx.read_entity(&workspace, |view, _| {
                assert_eq!(view.dialog, Some(Dialog::Launcher));
                assert!(view.tabs.is_empty());
                assert_eq!(view.profiles.len(), index + 2);
            });
            assert!(fs::read(&path).unwrap() == bytes);
        }
        cx.update(|w, _| w.remove_window());
        cx.run_until_parked();
    }
    drop(backend);
    let b = Backend::open_at(&data).unwrap();
    assert!(original == b.edit_profile(&before.id).unwrap().server);
    assert!(
        b.database()
            .credential_get("Existing")
            .unwrap()
            .unwrap()
            .credential
            == " synthetic old "
    );
    assert!(b.trusted_hosts().unwrap().is_empty());
    let (workspace, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(b.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(1024.), px(720.)));
    cx.run_until_parked();
    for (name, host, port, user, tag) in [
        ("build", "build.invalid", 2201, "qa", "import:openssh"),
        ("Lab Web", "web.invalid", 2202, "deploy", "import:putty"),
        ("研发", "dev.invalid", 2203, "dev", "import:tabby"),
    ] {
        let s = b.database().server_get_by_name(name).unwrap().unwrap();
        assert_eq!(
            (s.host.as_str(), s.port, s.username.as_str()),
            (host, port, user)
        );
        assert_eq!(s.tags, [tag]);
        assert!(
            s.credential_id.is_none()
                && s.post_login_command.is_none()
                && !s.agent_forwarding
                && s.jump_host_id.is_none()
                && b.database().credential_get(name).unwrap().is_none()
        );
        for needle in [name, tag] {
            cx.simulate_keystrokes("ctrl-shift-o");
            cx.run_until_parked();
            click(cx, "launcher-search");
            cx.simulate_input(needle);
            cx.run_until_parked();
            let index = cx.read_entity(&workspace, |view, _| {
                assert!(view.tabs.is_empty());
                assert_eq!(view.profiles.len(), 4);
                view.profiles.iter().position(|p| p.id == s.id).unwrap()
            });
            for (i, selector) in [
                "open-profile-0",
                "open-profile-1",
                "open-profile-2",
                "open-profile-3",
            ]
            .iter()
            .enumerate()
            {
                assert_eq!(cx.debug_bounds(selector).is_some(), i == index);
            }
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
    }
}

#[gpui::test]
fn cancel_repick_change_page_and_reject_changed_file(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(&tmp.path().join("dest")).unwrap();
    let path = tmp.path().join("file");
    fs::write(&path, SSH).unwrap();
    init(cx, Language::Zh);
    let (workspace, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-n");
    cx.run_until_parked();
    click(cx, "Import SSH file…");
    click(cx, "OpenSSH");
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    click(cx, "OpenSSH");
    cx.update(|w, cx| {
        workspace.update(cx, |view, cx| {
            view.panel(Page::Settings, w, cx);
            view.panel(Page::Connect, w, cx);
        })
    });
    cx.run_until_parked();
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    cx.run_until_parked();
    assert!(cx.debug_bounds("select-ssh-0").is_none());
    click(cx, "Import SSH file…");
    pick(cx, "OpenSSH", &path);
    click(cx, "select-ssh-0");
    click(cx, "Change file");
    pick(cx, "Tabby", &path);
    assert!(cx.debug_bounds("Review selection").is_none());
    pick(cx, "OpenSSH", &path);
    assert!(cx.debug_bounds("Review selection").is_none());
    click(cx, "select-ssh-0");
    click(cx, "Review selection");
    fs::write(&path, "Host changed\n").unwrap();
    click(cx, "Import selected");
    pick(cx, "OpenSSH", &path);
    click(cx, "Select all");
    click(cx, "Review selection");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("Import selected").is_none());
    assert!(backend.profiles().unwrap().is_empty());
    fs::write(&path, SSH).unwrap();
    click(cx, "Import SSH file…");
    pick(cx, "OpenSSH", &path);
    click(cx, "Select all");
    click(cx, "Clear selection");
    click(cx, "select-ssh-0");
    click(cx, "select-ssh-1");
    click(cx, "Review selection");
    click(cx, "Import selected");
    click(cx, "Done");
    assert_eq!(backend.profiles().unwrap().len(), 2);
    assert!(
        backend
            .database()
            .server_get_by_name("build")
            .unwrap()
            .is_some()
    );
    assert!(
        backend
            .database()
            .server_get_by_name("other")
            .unwrap()
            .is_some()
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES directory"]
fn capture_ssh_import() {
    use crate::visual_tests;
    let out = PathBuf::from(std::env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(fs::read_dir(&out).unwrap().next().is_none());
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config");
    fs::write(&path, SSH).unwrap();
    let b = Backend::open_at(&tmp.path().join("db")).unwrap();
    let mut cx = visual_tests::context();
    for (lang, theme, width, height, locale) in [
        (Language::En, "paper-white", 580, 522, "en"),
        (Language::Zh, "ink-black", 354, 405, "zh"),
    ] {
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language: lang,
                glass_enabled: false,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(width as f32), px(height as f32)), |w, cx| {
                cx.new(|cx| {
                    let mut p = Panels::with_settings_backend(Some(&b), cx);
                    p.show(Page::Connect, theme, cx);
                    let mut form = ProfileForm::new(w, cx);
                    form.direct = Some(Stage::Choose(None));
                    p.profile = Some(form);
                    p
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        visual_tests::capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{locale}-choose"),
            (width, height),
        );
        for (stage, confirm) in [("select", false), ("confirm", true)] {
            let file = FileReview::read(b.database(), &path, Format::OpenSsh).unwrap();
            view.update(&mut cx, |p, _, cx| {
                p.profile.as_mut().unwrap().direct = Some(Stage::Select(Selection {
                    file,
                    selected: [0].into_iter().collect(),
                    confirm,
                }));
                cx.notify();
            })
            .unwrap();
            visual_tests::capture(
                &mut cx,
                view.into(),
                &out,
                &format!("{locale}-{stage}"),
                (width, height),
            );
        }
    }
}
