//! Hit the production controls and check the tree on the originating SFTP channel.
use super::*;
use crate::panels::settings::click_setting;

fn send(cx: &mut VisualTestContext, panel: &Entity<Panels>, action: &'static str, path: PathBuf) {
    click(cx, action);
    cx.simulate_path_prompt_response(|opts| {
        assert_eq!(opts.directories, action != "Upload");
        Some(vec![path])
    });
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(panel, |p, _| p.files.ready() && p.files.report.is_some())
    });
    cx.read_entity(panel, |p, _| {
        let report = p.files.report.as_ref().unwrap();
        assert_eq!(report.completed, 1, "{:?}", report.failures);
        assert!(report.failures.is_empty());
        eprintln!("{action}: {:?}", report.notes);
    });
}

fn request(queue: &Sftp, command: Command) -> Response {
    queue
        .request(command)
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap()
}

fn names(queue: &Sftp, path: &str, expected: &[&str]) {
    let Response::Entries(entries) = request(queue, Command::List(format!("/fixture/{path}")))
    else {
        panic!("expected a listing")
    };
    let names = entries
        .into_iter()
        .map(|entry| {
            if entry.is_dir {
                format!("{}/", entry.name)
            } else {
                entry.name
            }
        })
        .collect::<Vec<_>>();
    eprintln!("remote {path}: {names:?}");
    assert_eq!(names, expected);
}

fn bytes(queue: &Sftp, path: &str, expected: &[u8]) {
    let Response::Data(data) = request(queue, Command::Read(format!("/fixture/{path}"))) else {
        panic!("expected a file")
    };
    assert_eq!(data, expected, "{path}");
    eprintln!("verified {path}: {} bytes", data.len());
}

#[gpui::test]
fn recursive_exclusions_deep_sync_and_conflicts(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    for (name, dir, action) in [
        ("tree", "src", "Upload folder"),
        ("source", "new/deep/src", "Sync into folder"),
    ] {
        let root = tmp.path().join(name);
        let sub = root.join(dir);
        for child in ["empty", "node_modules", ".git"] {
            fs::create_dir_all(sub.join(child)).unwrap();
        }
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        fs::write(sub.join(".gitignore"), "*.tmp\n!keep.log\n").unwrap();
        for file in [
            "node_modules/file",
            ".git/file",
            "omit.log",
            "omit.tmp",
            "keep.log",
            ".hidden",
        ] {
            fs::write(sub.join(file), file).unwrap();
        }
        if name == "tree" {
            fs::write(root.join("same"), b"old").unwrap();
            fs::write(root.join("remote-only"), b"extra").unwrap();
            fs::write(root.join("conflict"), b"file").unwrap();
        } else {
            fs::write(root.join("same"), b"new").unwrap();
            fs::write(root.join("src"), b"not a folder").unwrap();
            fs::create_dir(root.join("conflict")).unwrap();
            click(cx, "files-row-0");
        }
        send(cx, &panel, action, root);
    }
    cx.read_entity(&panel, |p, _| {
        let notes = &p.files.report.as_ref().unwrap().notes;
        assert_eq!(notes.len(), 3);
        assert!(notes.iter().any(|note| note.ends_with("/tree/src")));
        assert!(notes.iter().any(|note| note.ends_with("/tree/conflict")));
    });
    for dir in ["tree/src", "tree/new/deep/src"] {
        names(&q, dir, &["empty/", ".gitignore", ".hidden", "keep.log"]);
        bytes(&q, &format!("{dir}/keep.log"), b"keep.log");
        bytes(&q, &format!("{dir}/.hidden"), b".hidden");
    }
    bytes(&q, "tree/same", b"old");
    bytes(&q, "tree/remote-only", b"extra");
    bytes(&q, "tree/conflict", b"file");
    check_ssh(&f);
    assert_eq!(f.sftp_counts().0, 1);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn settings_apply_to_both_folder_actions_but_not_explicit_upload(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    cx.update(|w, _| w.activate_window());
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click_setting(cx, "folder-ignore-off");
    let off = f.backend.upload_rules().unwrap();
    assert!(!off.respect_gitignore && off.excluded_paths.iter().any(|p| p == "node_modules/"));
    click_setting(cx, "folder-patterns");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input("*.tmp\nartifacts/; *.tmp");
    // A real Tab in the middle of the first glob must not indent it.
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-up right right tab"
    } else {
        "ctrl-home right right tab"
    });
    assert_eq!(
        f.backend.upload_rules().unwrap().excluded_paths,
        ["*.tmp", "artifacts/"]
    );
    cx.simulate_keystrokes("shift-tab");
    assert_patterns(cx, "*.tmp\nartifacts/; *.tmp");
    click_setting(cx, "Save exclusions");
    let saved = f.backend.upload_rules().unwrap();
    assert!(!saved.respect_gitignore);
    assert_eq!(saved.excluded_paths, ["*.tmp", "artifacts/"]);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    at(cx, &panel, "/fixture");
    for (dir, action) in [("tree", "Upload folder"), ("source", "Sync into folder")] {
        let source = tmp.path().join(dir);
        let sub = source.join(dir);
        fs::create_dir_all(sub.join("node_modules")).unwrap();
        fs::create_dir(sub.join("artifacts")).unwrap();
        fs::write(sub.join(".gitignore"), "*.log\n").unwrap();
        for file in ["node_modules/a", "keep.log", "omit.tmp", "artifacts/omit"] {
            fs::write(sub.join(file), file).unwrap();
        }
        if dir == "source" {
            click(cx, "files-row-0");
        }
        send(cx, &panel, action, source);
    }
    let explicit = tmp.path().join("explicit.tmp");
    fs::write(&explicit, b"explicit").unwrap();
    send(cx, &panel, "Upload", explicit);
    bytes(&q, "explicit.tmp", b"explicit");
    for dir in ["tree/tree", "tree/source"] {
        names(&q, dir, &["node_modules/", ".gitignore", "keep.log"]);
        bytes(&q, &format!("{dir}/node_modules/a"), b"node_modules/a");
        bytes(&q, &format!("{dir}/keep.log"), b"keep.log");
    }
    check_ssh(&f);
    assert_eq!(f.sftp_counts().0, 1);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn chinese_settings_blur_reload_and_reset(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.simulate_accessibility_activation();
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click_setting(cx, "settings-language");
    click(cx, "简体中文");
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        assert!(tree.contains("保存排除规则"));
    });
    click_setting(cx, "folder-patterns");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input("build/;*.bak");
    click_setting(cx, "Terminal");
    let saved = f.backend.upload_rules().unwrap();
    assert!(saved.respect_gitignore);
    assert_eq!(saved.excluded_paths, ["build/", "*.bak"]);
    click_setting(cx, "folder-ignore-off");
    assert!(!f.backend.upload_rules().unwrap().respect_gitignore);
    click_setting(cx, "reset-settings");
    click_setting(cx, "reset-cancel");
    assert!(!f.backend.upload_rules().unwrap().respect_gitignore);
    click_setting(cx, "reset-settings");
    click_setting(cx, "reset-confirm");
    assert_eq!(f.backend.upload_rules().unwrap(), Default::default());
    check_ssh(&f);
}

#[cfg(unix)]
#[gpui::test]
fn nested_ignore_link_stops_sync_before_any_creation(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    mkdir(cx, &panel, "dest");
    let source = tmp.path().join("source");
    fs::create_dir_all(source.join("sub")).unwrap();
    fs::write(source.join("a"), b"would transfer").unwrap();
    fs::write(tmp.path().join("outside"), b"*").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("outside"), source.join("sub/.gitignore")).unwrap();
    click(cx, "files-row-0");
    click(cx, "Sync into folder");
    cx.simulate_path_prompt_response(|_| Some(vec![source]));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.report.is_some())
    });
    cx.read_entity(&panel, |p, _| {
        let report = p.files.report.as_ref().unwrap();
        assert_eq!(report.completed, 0);
        assert!(report.failures.iter().any(|e| e.contains("Links")));
    });
    names(&q, "dest", &[]);
    check_ssh(&f);
    assert_eq!(f.sftp_counts().0, 1);
    assert!(f.removal_requests().is_empty());
}

fn replace_patterns(cx: &mut VisualTestContext, rules: &str) {
    click_setting(cx, "folder-patterns");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(rules.to_owned()));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a cmd-v"
    } else {
        "ctrl-a ctrl-v"
    });
    assert_patterns(cx, rules);
}

fn assert_patterns(cx: &mut VisualTestContext, rules: &str) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".into()));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a cmd-c"
    } else {
        "ctrl-a ctrl-c"
    });
    clipboard(cx, rules);
}

fn exit_settings(cx: &mut VisualTestContext, escape: bool) {
    if escape {
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    } else {
        click(cx, "Close");
    }
}

fn close_then_transfer(cx: &mut TestAppContext, escape: bool) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    let draft = "*.second\n*.bin";
    replace_patterns(cx, draft);
    exit_settings(cx, escape);
    assert!(cx.read_entity(&ws, |w, _| w.dialog.is_none()));
    assert!(cx.debug_bounds("folder-patterns").is_none());
    assert_eq!(
        f.backend.upload_rules().unwrap().excluded_paths,
        ["*.second", "*.bin"]
    );
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click_setting(cx, "folder-patterns");
    assert_patterns(cx, draft);
    exit_settings(cx, escape);
    assert!(cx.read_entity(&ws, |w, _| w.dialog.is_none()));
    for (name, action) in [("tree", "Upload folder"), ("add", "Sync into folder")] {
        let root = tmp.path().join(name);
        let sub = root.join(name);
        fs::create_dir_all(&sub).unwrap();
        for file in ["omit.second", "omit.bin", "ok"] {
            fs::write(sub.join(file), file).unwrap();
        }
        if name == "add" {
            click(cx, "files-row-0");
        }
        send(cx, &panel, action, root);
    }
    for dir in ["tree/tree", "tree/add"] {
        names(&queue, dir, &["ok"]);
        bytes(&queue, &format!("{dir}/ok"), b"ok");
    }
    check_ssh(&f);
    assert_eq!(f.sftp_counts().0, 1);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn close_saves_focused_rules_before_upload_and_sync(cx: &mut TestAppContext) {
    close_then_transfer(cx, false);
}

#[gpui::test]
fn escape_saves_focused_rules_before_upload_and_sync(cx: &mut TestAppContext) {
    close_then_transfer(cx, true);
}

#[gpui::test]
fn invalid_and_stale_rules_stay_editable_until_corrected_or_discarded(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let original = f.backend.upload_rules().unwrap();
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    replace_patterns(cx, "[z-a]");
    for escape in [false, true] {
        exit_settings(cx, escape);
        assert_eq!(
            cx.read_entity(&ws, |w, _| w.dialog),
            Some(crate::Dialog::Settings)
        );
        assert!(cx.debug_bounds("Discard rule edits").is_some());
        assert_eq!(f.backend.upload_rules().unwrap(), original);
        click_setting(cx, "folder-patterns");
        assert_patterns(cx, "[z-a]");
    }
    replace_patterns(cx, "*.first");
    exit_settings(cx, true);
    assert!(cx.read_entity(&ws, |w, _| w.dialog.is_none()));
    let first = f.backend.upload_rules().unwrap();
    assert_eq!(first.excluded_paths, ["*.first"]);
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    replace_patterns(cx, "*.stale");
    let mut other = first.clone();
    other.excluded_paths = vec!["*.other".into()];
    f.backend.save_upload_rules(&first, other.clone()).unwrap();
    for escape in [true, false] {
        exit_settings(cx, escape);
        assert_eq!(
            cx.read_entity(&ws, |w, _| w.dialog),
            Some(crate::Dialog::Settings)
        );
        assert!(cx.debug_bounds("Discard rule edits").is_some());
        assert_eq!(f.backend.upload_rules().unwrap(), other);
        click_setting(cx, "folder-patterns");
        assert_patterns(cx, "*.stale");
    }
    click_setting(cx, "Discard rule edits");
    click_setting(cx, "folder-patterns");
    assert_patterns(cx, "*.other");
    exit_settings(cx, false);
    assert!(cx.read_entity(&ws, |w, _| w.dialog.is_none()));
    assert_eq!(f.backend.upload_rules().unwrap(), other);
    check_ssh(&f);
}

#[path = "update_tests.rs"]
mod update_tests;
