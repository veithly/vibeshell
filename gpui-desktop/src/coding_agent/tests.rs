//! Explicit isolated QA only. Never discover or launch a developer's installed tools.
use super::*;
use crate::{Backend, Theme, panels};
use gpui::{TestAppContext, VisualTestContext, size};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

fn fixture() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("VS_AGENT_ROOT").unwrap());
    assert!(root.is_absolute());
    let bin = root.join("bin");
    assert_eq!(
        std::env::var("PATH").unwrap(),
        format!("{}:/usr/bin:/bin", bin.display())
    );
    let shell = bin.join("fixture-shell");
    assert_eq!(PathBuf::from(std::env::var_os("SHELL").unwrap()), shell);
    assert_eq!(
        fs::read_to_string(shell).unwrap(),
        include_str!("tests/shell.sh")
    );
    for agent in ["claude", "codex", "opencode", "pi"] {
        let executable = bin.join(agent);
        assert!(executable.symlink_metadata().unwrap().is_file());
        assert_eq!(
            fs::read_to_string(executable).unwrap(),
            include_str!("tests/inert.sh")
        );
    }
    for agent in vibeshell_native_core::coding_agent::list_agents() {
        assert_eq!(
            PathBuf::from(agent.executable_path.unwrap()),
            bin.join(agent.id)
        );
    }
    let repo = root.join("review space");
    assert_eq!(
        PathBuf::from(std::env::var_os("VS_AGENT_REPO").unwrap()),
        repo
    );
    assert!(repo.join(".git").is_dir());
    assert_eq!(std::env::var("GIT_CONFIG_GLOBAL").unwrap(), "/dev/null");
    assert_eq!(std::env::var("GIT_CONFIG_NOSYSTEM").unwrap(), "1");
    repo
}

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let start = Instant::now();
    while !ready(cx) {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "coding agent timeout"
        );
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(32));
        cx.run_until_parked();
    }
}

#[track_caller]
fn click(cx: &mut VisualTestContext, key: &'static str) {
    wait(cx, |cx| cx.debug_bounds(key).is_some());
    let bounds = cx.debug_bounds(key).unwrap();
    assert!(
        bounds.size.width > px(0.) && bounds.size.height > px(0.),
        "empty {key}"
    );
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

fn choose(cx: &mut VisualTestContext, repo: &std::path::Path) {
    click(cx, "agent-folder");
    cx.simulate_path_prompt_response(|opt| {
        assert!(opt.directories && !opt.files && !opt.multiple);
        Some(vec![repo.to_path_buf()])
    });
    cx.run_until_parked();
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    b: &Backend,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(Ok(b.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    (ws, cx)
}

#[gpui::test]
#[ignore = "requires the four isolated inert programs and synthetic Git fixture"]
fn all_supported_launch_modes_and_agent_tabs(cx: &mut TestAppContext) {
    let repo = fixture();
    let receipt = PathBuf::from(std::env::var_os("VS_AGENT_RECEIPT").unwrap());
    assert!(!receipt.exists());
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let (ws, cx) = open(cx, &b);
    let mut expected = String::new();
    for (tool, name, label) in [
        ("claude", "Claude Code", "agent-claude"),
        ("codex", "Codex", "agent-codex"),
        ("opencode", "OpenCode", "agent-opencode"),
        ("pi", "Pi", "agent-pi"),
    ] {
        for (start, mode) in ["agent-New", "agent-Continue last", "agent-Resume…"]
            .into_iter()
            .enumerate()
        {
            if tool == "opencode" && start == 2 {
                continue;
            }
            for (access, permission) in ["agent-Default", "agent-Read-only", "agent-Auto-edit"]
                .into_iter()
                .enumerate()
            {
                if tool == "pi" && access == 2 {
                    continue;
                }
                crate::ui_tests::open_workspace_tools(cx);
                click(cx, "coding-agent-launcher");
                click(cx, label);
                assert_eq!(
                    cx.debug_bounds("agent-Resume…").is_some(),
                    tool != "opencode"
                );
                assert_eq!(cx.debug_bounds("agent-Auto-edit").is_some(), tool != "pi");
                choose(cx, &repo);
                click(cx, "agent-prompt");
                let prompt = "synthetic 'one' $HOME";
                cx.simulate_input(prompt);
                if start == 2 && matches!(tool, "claude" | "codex") {
                    cx.simulate_keystrokes("enter");
                    cx.simulate_input("  deferred line");
                }
                cx.run_until_parked();
                click(cx, mode);
                click(cx, permission);
                let deferred = start == 2 && matches!(tool, "claude" | "codex");
                assert_eq!(cx.debug_bounds("agent-prompt").is_none(), deferred);
                click(cx, "agent-start");
                cx.read_entity(&ws, |w, cx| {
                    assert!(w.dialog.is_none());
                    let session = w.current().unwrap().read(cx);
                    assert_eq!(session.title, name);
                    assert_eq!(session.agent_workspace(), repo.to_str());
                });
                wait(cx, |cx| {
                    cx.read_entity(&ws, |w, cx| w.current().unwrap().read(cx).ended)
                });
                assert!(cx.debug_bounds("reconnect-session").is_none());
                let mut args = vec![tool, repo.to_str().unwrap()];
                if tool == "codex" {
                    args.push("--no-alt-screen");
                    if access == 1 {
                        args.extend(["--sandbox", "read-only"]);
                    }
                    if access == 2 {
                        args.extend([
                            "--sandbox",
                            "workspace-write",
                            "--ask-for-approval",
                            "on-request",
                        ]);
                    }
                    if start != 0 {
                        args.push("resume");
                    }
                    if start == 1 {
                        args.push("--last");
                    }
                } else {
                    if start == 1 {
                        args.push("--continue");
                    }
                    if start == 2 {
                        args.push("--resume");
                    }
                    match (tool, access) {
                        ("claude", 1) => args.extend(["--permission-mode", "plan"]),
                        ("claude", 2) => args.extend(["--permission-mode", "acceptEdits"]),
                        ("opencode", 1) => args.extend(["--agent", "plan"]),
                        ("opencode", 2) => args.push("--auto"),
                        ("pi", 1) => args.extend(["--tools", "read,grep,find,ls"]),
                        _ => (),
                    }
                    if tool == "opencode" {
                        args.push("--prompt");
                    }
                }
                if !deferred {
                    args.push(prompt);
                }
                expected.push_str(&args.join("\t"));
                expected.push('\n');
                assert_eq!(fs::read_to_string(&receipt).unwrap(), expected);
                if start == 0 && access == 0 {
                    crate::ui_tests::open_more(cx);
                    click(cx, "agent-changes");
                    check_diff(cx, &ws, "agent-diff-0", "alpha.txt", "-original\n+revised");
                    click(cx, "git-back");
                    click(cx, "git-back");
                }
            }
        }
    }
    assert_eq!(expected.lines().count(), 30);
}

fn check_diff(
    cx: &mut VisualTestContext,
    ws: &Entity<Workspace>,
    button: &'static str,
    path: &str,
    content: &str,
) {
    click(cx, button);
    wait(cx, |cx| cx.debug_bounds("agent-diff").is_some());
    cx.read_entity(ws, |w, _| {
        let Some(Picker::Changes(review)) = &w.coding_agent else {
            panic!()
        };
        let data = &review.diff.as_ref().unwrap().as_ref().unwrap().data;
        assert_eq!(data.path, path);
        assert!(data.content.contains(content));
    });
}

#[gpui::test]
#[ignore = "uses the isolated synthetic Git workspace and inert programs"]
fn review_files_and_launcher_errors(cx: &mut TestAppContext) {
    let repo = fixture();
    let receipt = PathBuf::from(std::env::var_os("VS_AGENT_RECEIPT").unwrap());
    let before = fs::read(&receipt).ok();
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let (ws, cx) = open(cx, &b);
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "coding-agent-launcher");
    click(cx, "agent-start");
    assert!(cx.debug_bounds("agent-error").is_some());
    click(cx, "agent-cwd");
    cx.simulate_input(tmp.path().join("missing").to_str().unwrap());
    cx.run_until_parked();
    click(cx, "agent-start");
    cx.read_entity(&ws, |w, _| {
        let Some(Picker::Launch(form)) = &w.coding_agent else {
            panic!()
        };
        assert!(form.error.as_ref().unwrap().contains("does not exist"));
        assert!(w.tabs.is_empty());
    });
    choose(cx, tmp.path());
    click(cx, "agent-status");
    wait(cx, |cx| cx.debug_bounds("git-error").is_some());
    click(cx, "git-back");
    choose(cx, &repo);
    click(cx, "agent-status");
    check_diff(cx, &ws, "agent-diff-0", "alpha.txt", "-original\n+revised");
    click(cx, "git-back");
    check_diff(
        cx,
        &ws,
        "agent-diff-1",
        "beta.txt",
        "-revision 1\n+revision 2",
    );
    click(cx, "git-back");
    cx.read_entity(&ws, |w, _| {
        let Some(Picker::Changes(review)) = &w.coding_agent else {
            panic!()
        };
        let status = review.status.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(status.files.len(), 23);
        assert!(status.files[0].unstaged && status.files[1].staged);
        assert_eq!(status.branch.as_deref(), Some("review"));
    });
    let position = cx.debug_bounds("agent-files").unwrap().center();
    cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1800.))),
        ..Default::default()
    });
    cx.run_until_parked();
    check_diff(cx, &ws, "agent-diff-22", "sample 21.txt", "+sample 21");
    click(cx, "git-refresh");
    wait(cx, |cx| {
        cx.read_entity(
            &ws,
            |w, _| matches!(&w.coding_agent, Some(Picker::Changes(r)) if r.task.is_none()),
        )
    });
    assert!(cx.debug_bounds("agent-diff").is_some());
    click(cx, "git-back");
    assert!(cx.debug_bounds("agent-diff-22").is_some());
    click(cx, "git-back");
    assert!(cx.debug_bounds("agent-start").is_some());
    assert_eq!(fs::read(receipt).ok(), before);
}

#[test]
#[ignore = "requires the isolated inert tools, synthetic Git fixture and offscreen renderer"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn capture_coding_agent() {
    use crate::{
        i18n::Language,
        terminal::Preferences,
        visual_tests::{capture, context},
    };
    let repo = fixture();
    let out = PathBuf::from(std::env::var_os("VS_AGENT_FRAMES").unwrap());
    assert!(out.is_dir() && fs::read_dir(&out).unwrap().next().is_none());
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    for (name, theme, language, width, height) in [
        ("en", "paper-white", Language::En, 1000, 740),
        ("zh", "ink-black", Language::Zh, 800, 600),
    ] {
        let mut cx = context();
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language,
                theme: Some(theme.into()),
                follow_system: false,
                glass_enabled: false,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(width as f32), px(height as f32)), |w, cx| {
                cx.new(|cx| Workspace::new(Ok(b.clone()), None, Ok(None), w, cx))
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        view.update(&mut cx, |s, w, cx| {
            s.show_coding_agent(w, cx);
            let Some(Picker::Launch(form)) = &mut s.coding_agent else {
                panic!()
            };
            form.workspace.update(cx, |input, cx| {
                input.set_value(repo.to_string_lossy().into_owned(), w, cx)
            });
            form.prompt.update(cx, |input, cx| {
                input.set_value(
                    if name == "en" {
                        "Review this change:\n  Explain the new behavior."
                    } else {
                        "检查这次变更：\n  说明修改后的行为。"
                    },
                    w,
                    cx,
                );
            });
            form.start_mode = AgentStartMode::ContinueLast;
            form.access_mode = AgentAccessMode::ReadOnly;
        })
        .unwrap();
        capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{name}-form"),
            (width, height),
        );
        view.update(&mut cx, |s, w, cx| s.show_form_changes(w, cx))
            .unwrap();
        let start = Instant::now();
        for stage in ["files", "diff"] {
            while !view.read_with(&cx,|s,_|matches!(&s.coding_agent,Some(Picker::Changes(r)) if if stage=="files" {matches!(r.status,Some(Ok(_)))} else {matches!(r.diff,Some(Ok(_)))})).unwrap(){
                assert!(start.elapsed()<Duration::from_secs(8));
                std::thread::sleep(Duration::from_millis(10));
                cx.run_until_parked();
            }
            capture(
                &mut cx,
                view.into(),
                &out,
                &format!("{name}-{stage}"),
                (width, height),
            );
            if stage == "files" {
                view.update(&mut cx, |s, _, cx| s.read_diff("alpha.txt".into(), cx))
                    .unwrap();
            }
        }
    }
}

#[gpui::test]
#[ignore = "uses an isolated inert Codex and synthetic Git fixture"]
fn multiline_prompt_and_launcher_defaults(cx: &mut TestAppContext) {
    let repo = fixture();
    let receipt = PathBuf::from(std::env::var_os("VS_AGENT_RECEIPT").unwrap());
    assert!(!receipt.exists());
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    cx.update(|cx| {
        cx.set_global(crate::terminal::PreferenceStore(Ok(b
            .profile_path()
            .to_owned())))
    });
    let (ws, cx) = open(cx, &b);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "coding-agent-launcher");
    click(cx, "agent-codex");
    choose(cx, &repo);
    click(cx, "agent-prompt");
    let prompt = "Task A\n  echo '$HOME'\n\n    第二步";
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(prompt.into()));
    #[cfg(target_os = "macos")]
    cx.simulate_keystrokes("cmd-v");
    #[cfg(not(target_os = "macos"))]
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.simulate_input("done");
    cx.run_until_parked();
    let expected = format!("{prompt}\ndone");
    let check = |cx: &VisualTestContext, content: &str| {
        cx.read_entity(&ws, |w, cx| {
            let Some(Picker::Launch(form)) = &w.coding_agent else {
                panic!()
            };
            let tool = &form.tools[form.selected];
            assert_eq!(tool.id, "codex");
            assert_eq!(
                PathBuf::from(tool.executable_path.as_ref().unwrap()),
                repo.parent().unwrap().join("bin/codex")
            );
            assert_eq!(
                form.workspace.read(cx).value().as_ref(),
                repo.to_str().unwrap()
            );
            assert_eq!(form.prompt.read(cx).value().as_ref(), content);
        });
    };
    check(cx, &expected);
    click(cx, "agent-Resume…");
    assert!(cx.debug_bounds("agent-prompt").is_none());
    click(cx, "agent-Continue last");
    ws.update(cx, |w, _| {
        let Some(Picker::Launch(form)) = &mut w.coding_agent else {
            panic!()
        };
        form.tools[form.selected].executable_path = None;
    });
    click(cx, "agent-detect");
    check(cx, &expected);
    click(cx, "agent-status");
    check_diff(cx, &ws, "agent-diff-0", "alpha.txt", "-original\n+revised");
    click(cx, "git-back");
    click(cx, "git-back");
    check(cx, &expected);
    click(cx, "agent-start");
    wait(cx, |cx| {
        cx.read_entity(&ws, |w, cx| w.current().unwrap().read(cx).ended)
    });
    let record = fs::read_to_string(&receipt).unwrap();
    assert_eq!(
        record,
        format!(
            "codex\t{}\t--no-alt-screen\tresume\t--last\t{expected}\n",
            repo.display()
        )
    );
    let close = cx.debug_bounds("active-session-close").unwrap();
    assert!(close.right() <= cx.debug_bounds("toolbar-New session").unwrap().left());
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "coding-agent-launcher");
    check(cx, "");
    cx.read_entity(&ws, |w, _| {
        let Some(Picker::Launch(form)) = &w.coding_agent else {
            panic!()
        };
        assert_eq!(form.start_mode, AgentStartMode::New);
        assert_eq!(w.tabs.len(), 1);
    });
    let prefs: serde_json::Value = serde_json::from_slice(
        &fs::read(b.profile_path().join("gpui-coding-agent-v1.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(prefs, serde_json::json!({"tool":"codex","directory":repo}));
    assert_eq!(fs::read_to_string(receipt).unwrap(), record);
}

#[gpui::test]
#[ignore = "requires a fresh independent copy of the synthetic Git fixture at TMPDIR/poll"]
fn foreground_refresh_keeps_reading_position(cx: &mut TestAppContext) {
    use std::io::Write;
    let original = fixture();
    let repo = std::env::temp_dir().join("poll");
    assert!(repo.join(".git").is_dir());
    assert_ne!(
        repo.canonicalize().unwrap(),
        original.canonicalize().unwrap()
    );
    let file = repo.join("000-long.txt");
    let mut source = fs::File::create_new(&file).unwrap();
    for i in 0..150 {
        writeln!(source, "{i:03} {}", "long line ".repeat(20)).unwrap();
    }
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let (ws, cx) = open(cx, &b);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "coding-agent-launcher");
    choose(cx, &repo);
    click(cx, "agent-status");
    check_diff(cx, &ws, "agent-diff-2", "000-long.txt", "+149 long line");
    let scroll = |cx: &mut VisualTestContext, x, y| {
        let position = cx.debug_bounds("agent-diff").unwrap().center();
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(x), px(y))),
            touch_phase: gpui::TouchPhase::Started,
            ..Default::default()
        });
        cx.run_until_parked();
    };
    let state = |cx: &VisualTestContext| {
        cx.read_entity(&ws, |s, _| {
            let Some(Picker::Changes(r)) = &s.coding_agent else {
                panic!()
            };
            let diff = r.diff.as_ref().unwrap().as_ref().unwrap();
            let top = diff.lines.logical_scroll_top();
            (
                top.item_ix,
                top.offset_in_item,
                diff.horizontal.offset().x,
                diff.data.content.contains("new tail"),
                r.wrap,
                r.task.is_none(),
            )
        })
    };
    // GPUI only knows the heights of painted and overscan rows.
    for _ in 0..6 {
        scroll(cx, 0., -80.);
    }
    assert_eq!(state(cx).2, px(0.));
    scroll(cx, -360., 0.);
    let before = state(cx);
    assert!(before.0 > 10 && before.2 < px(0.), "{before:?}");
    click(cx, "git-refresh");
    wait(cx, |cx| state(cx).5);
    assert_eq!(state(cx), before);
    cx.deactivate_window();
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.run_until_parked();
    writeln!(source, "new tail").unwrap();
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(state(cx), before);
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    wait(cx, |cx| state(cx).3);
    assert_eq!(state(cx), (before.0, before.1, before.2, true, false, true));
    click(cx, "git-wrap");
    assert!(state(cx).4);
    cx.read_entity(&ws, |s, _| {
        let Some(Picker::Changes(r)) = &s.coding_agent else {
            panic!()
        };
        let diff = r.diff.as_ref().unwrap().as_ref().unwrap();
        let top = diff.lines.logical_scroll_top();
        assert!(
            diff.lines
                .bounds_for_item(top.item_ix + 1)
                .unwrap()
                .size
                .height
                > px(20.)
        );
    });
    let moved = repo.join("moved-long.txt");
    assert!(!moved.exists());
    fs::rename(file, moved).unwrap();
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    wait(cx, |cx| cx.debug_bounds("agent-files").is_some());
    assert!(cx.debug_bounds("agent-diff").is_none());
    // Back during a pending request must drop it, even across directories.
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.read_diff("moved-long.txt".into(), cx);
            s.back_from_changes(w, cx);
            s.back_from_changes(w, cx);
        })
    });
    cx.run_until_parked();
    choose(cx, &original);
    click(cx, "agent-status");
    check_diff(cx, &ws, "agent-diff-0", "alpha.txt", "-original\n+revised");
}

#[gpui::test]
#[ignore = "only run with the isolated inert coding-agent fixture"]
fn plus_launcher_scrolls_to_start_and_checks_the_selected_executable(cx: &mut TestAppContext) {
    let repo = fixture();
    let receipt = PathBuf::from(std::env::var_os("VS_AGENT_RECEIPT").unwrap());
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    cx.update(|cx| cx.set_global(crate::terminal::PreferenceStore(Ok(tmp.path().to_owned()))));
    let (ws, cx) = open(cx, &b);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    click(cx, "toolbar-New session");
    click(cx, "launcher-Coding Agent");
    click(cx, "agent-codex");
    choose(cx, &repo);
    assert!(!receipt.exists());
    let position = cx.debug_bounds("agent-claude").unwrap().center();
    let reveal = |cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-600.))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("agent-start").unwrap().bottom() < px(584.));
    };
    reveal(cx);
    click(cx, "agent-prompt");
    cx.simulate_input("plan");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("  next");
    cx.run_until_parked();
    let previous = ws.update(cx, |s, _| {
        let Some(Picker::Launch(f)) = &mut s.coding_agent else {
            panic!()
        };
        f.tools[f.selected]
            .executable_path
            .replace("/invalid/unreviewed".into())
            .unwrap()
    });
    cx.run_until_parked();
    click(cx, "agent-start");
    cx.read_entity(&ws, |s, _| {
        let Some(Picker::Launch(f)) = &s.coding_agent else {
            panic!()
        };
        assert!(f.error.as_deref().unwrap().contains("path changed"));
        assert!(s.tabs.is_empty() && !receipt.exists());
    });
    ws.update(cx, |s, cx| {
        let Some(Picker::Launch(f)) = &mut s.coding_agent else {
            panic!()
        };
        f.tools[f.selected].executable_path = Some(previous);
        f.error = None;
        cx.notify();
    });
    cx.run_until_parked();
    reveal(cx);
    click(cx, "agent-start");
    wait(cx, |cx| {
        cx.read_entity(&ws, |s, cx| s.current().is_some_and(|t| t.read(cx).ended))
    });
    let record = fs::read_to_string(&receipt).unwrap();
    assert!(record.ends_with("\tplan\n  next\n"), "{record}");
    click(cx, "toolbar-New session");
    cx.read_entity(&ws, |s, cx| {
        let Some(Picker::Launch(f)) = &s.coding_agent else {
            panic!()
        };
        assert!(f.prompt.read(cx).value().is_empty());
        assert_eq!(f.tools[f.selected].id, "codex");
        assert!(s.snapshot(cx).tabs.is_empty());
    });
    assert_eq!(fs::read_to_string(receipt).unwrap(), record);
}
