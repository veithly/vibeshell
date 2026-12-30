//! Desktop entry points. Bind the OS inbox to the original workspace, never
//! whichever window happens to be active when the event loop drains.
use crate::{
    Workspace,
    documents::MAX_FILES,
    i18n::{chinese, tr},
    panels::Page,
    terminal::Preferences,
};
use async_channel::Receiver;
#[cfg(target_os = "macos")]
use gpui::KeyBinding;
use gpui::{App, AsyncApp, Context, Div, Menu, MenuItem, WindowHandle, prelude::*};
use std::{collections::VecDeque, path::PathBuf};

fn local_file_url(raw: &str) -> Option<PathBuf> {
    // NSURL.absoluteString is an absolute URL, not a command line. Reject
    // ambiguous input before WHATWG parsing can repair it into a local path.
    let (scheme, rest) = raw.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file")
        || !rest.starts_with('/')
        || rest.starts_with("////")
        || rest.contains(['\\', '?', '#'])
        || rest.chars().any(char::is_control)
        || rest.as_bytes().iter().enumerate().any(|(i, &b)| {
            b == b'%'
                && !rest.as_bytes().get(i + 1..i + 3).is_some_and(|escape| {
                    escape.iter().all(u8::is_ascii_hexdigit)
                        && !escape.eq_ignore_ascii_case(b"2f")
                        && !escape.eq_ignore_ascii_case(b"5c")
                        && escape != b"00"
                })
        })
    {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    // The URL parser normalizes localhost to the empty file authority.
    if url.has_host() || url.path().starts_with("//") {
        return None;
    }
    let path = url.to_file_path().ok()?;
    path.is_absolute().then_some(path)
}

pub(crate) fn file_events() -> (impl FnMut(Vec<String>), Receiver<PathBuf>) {
    let (tx, rx) = async_channel::bounded(MAX_FILES);
    // This callback is the sole producer. The unread paths are exactly the
    // FIFO suffix left by receive_files, even across pre-launch callbacks.
    let mut unread = VecDeque::new();
    let on_open = move |urls: Vec<String>| {
        unread.drain(..unread.len() - tx.len());
        for path in urls.iter().filter_map(|raw| local_file_url(raw)) {
            if unread.contains(&path) {
                continue;
            }
            // Keep the first MAX_FILES distinct paths in arrival order. Do
            // not evict a pending request or keep an unbounded overflow list.
            if unread.len() == MAX_FILES {
                eprintln!("VibeShell: file inbox full ({MAX_FILES}); excess files skipped.");
                break;
            }
            if tx.try_send(path.clone()).is_err() {
                break;
            }
            unread.push_back(path);
        }
    };
    (on_open, rx)
}

pub(crate) async fn receive_files(
    main: WindowHandle<Workspace>,
    incoming: Receiver<PathBuf>,
    cx: &mut AsyncApp,
) {
    while let Ok(first) = incoming.recv().await {
        let paths = std::iter::once(first).chain(std::iter::from_fn(|| incoming.try_recv().ok()));
        if main
            .update(cx, |s, window, cx| s.queue_local_paths(paths, window, cx))
            .is_err()
        {
            break; // Only detached windows remain. Never retarget the inbox.
        }
    }
}

gpui::actions!(
    workspace,
    [
        OpenFiles,
        NewSession,
        WorkspaceTools,
        Settings,
        SaveFile,
        Hide,
        Quit
    ]
);

pub(crate) fn init_menus(cx: &mut App) {
    // AppKit derives the displayed shortcuts from the keymap. Existing
    // workspace capture still owns Ctrl bindings (including terminal ^S).
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-o", OpenFiles, None),
        KeyBinding::new("cmd-t", NewSession, None),
        KeyBinding::new("cmd-,", Settings, None),
        KeyBinding::new("cmd-s", SaveFile, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    cx.on_action(|_: &Hide, cx| cx.hide());
    set_menus(cx);
    let mut zh = chinese(cx);
    cx.observe_global::<Preferences>(move |cx| {
        if zh != chinese(cx) {
            zh = chinese(cx);
            set_menus(cx);
        }
    })
    .detach();
}

fn set_menus(cx: &App) {
    cx.set_menus([
        Menu::new("VibeShell").items([
            MenuItem::action(tr(cx, "Settings…"), Settings),
            MenuItem::separator(),
            MenuItem::action(tr(cx, "Hide VibeShell"), Hide),
            MenuItem::action(tr(cx, "Quit VibeShell"), Quit),
        ]),
        Menu::new(tr(cx, "Workspace")).items([
            MenuItem::action(tr(cx, "Open Files…"), OpenFiles),
            MenuItem::action(tr(cx, "Save"), SaveFile),
            MenuItem::separator(),
            MenuItem::action(tr(cx, "New Session…"), NewSession),
            MenuItem::action(tr(cx, "Workspace tools"), WorkspaceTools),
        ]),
    ]);
}

impl Workspace {
    fn can_quit_from_menu(&self) -> bool {
        // Closing a main window while detached windows exist is not an app
        // quit. Leave disposition to the existing Return / native close flow.
        self.owner.is_none()
            && self.detached_windows.is_empty()
            && self.opening_windows.is_empty()
            && self.opening.is_none()
    }

    pub(crate) fn menu_actions(&self, frame: Div, cx: &Context<Self>) -> Div {
        // GPUI validates menu items against the focused window's action tree.
        // Recheck on dispatch too: the last rendered frame can be stale.
        if self.file_review_active(cx) || self.opening_files() {
            return frame;
        }
        frame
            .on_action(cx.listener(|s, _: &Settings, w, cx| {
                if !s.file_review_active(cx) && !s.opening_files() {
                    s.panel(Page::Settings, w, cx);
                }
            }))
            .when(
                self.owner.is_none() || self.parent_workspace().and_then(|p| p.upgrade()).is_some(),
                |d| d.on_action(cx.listener(|s, _: &OpenFiles, w, cx| s.pick_documents(w, cx))),
            )
            .when(self.can_save_active(), |d| {
                d.on_action(cx.listener(|s, _: &SaveFile, _, cx| {
                    if !s.file_review_active(cx) && s.can_save_active() {
                        s.save_document(cx);
                    }
                }))
            })
            .when(self.owner.is_none(), |d| {
                d.on_action(cx.listener(|s, _: &WorkspaceTools, w, cx| {
                    if !s.file_review_active(cx) && !s.opening_files() {
                        s.open_workspace_tools(w, cx);
                    }
                }))
                .on_action(cx.listener(|s, _: &NewSession, w, cx| {
                    if !s.file_review_active(cx) && !s.opening_files() {
                        s.open_launcher(w, cx);
                    }
                }))
            })
            .when(self.can_quit_from_menu(), |d| {
                d.on_action(cx.listener(|s, _: &Quit, w, cx| {
                    if s.can_quit_from_menu() && !s.file_review_active(cx) && !s.opening_files() {
                        s.request_close(w, cx);
                    }
                }))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_file_events_bound_distinct_unread_paths_across_batches() {
        let dir = tempfile::tempdir().unwrap();
        let path = |i: usize| dir.path().join(format!("{i}.txt"));
        let url = |i| String::from(url::Url::from_file_path(path(i)).unwrap());
        let (mut send, rx) = file_events();
        assert_eq!(rx.capacity(), Some(128));
        // Neither invalid URLs nor duplicates (even across callbacks) spend slots.
        let mut first = vec!["ssh://host/a".into(); 128];
        first.extend(vec![url(0); 128]);
        first.push(url(1));
        send(first);
        for _ in 0..128 {
            send(vec![url(0), url(1)]);
        }
        assert_eq!(rx.len(), 2);
        send((2..=128).map(url).collect());
        assert_eq!(rx.len(), 128);
        assert_eq!(rx.try_recv().unwrap(), path(0));
        // 128 was dropped, not deferred. A fresh request for 0 is valid again,
        // but 1 is still unread and must not consume the newly available slot.
        send(vec![url(1), url(0)]);
        for i in 1..128 {
            assert_eq!(rx.try_recv().unwrap(), path(i));
        }
        assert_eq!(rx.try_recv().unwrap(), path(0));
        assert!(rx.is_empty());
        send(vec![url(128)]);
        assert_eq!(rx.try_recv().unwrap(), path(128));
    }

    #[test]
    fn native_file_events_accept_only_local_absolute_file_urls() {
        let (mut send, rx) = file_events();
        send(
            [
                "ssh://host/run",
                "sftp://host/a",
                "https://example.invalid/x",
                "vibeshell://connect",
                "file://server/share",
                "file:relative",
                "file:////server/x",
                "file:///tmp/foo?arg",
                "file:///tmp/foo#fragment",
                "file:///tmp/%00",
                "file:///tmp/%2F",
                "file:///tmp/%5c",
                "file:///tmp/%",
                "file:///tmp/%zz",
                "--flag",
                "file:///tmp/bad\nurl",
            ]
            .map(String::from)
            .to_vec(),
        );
        assert!(rx.is_empty());
        #[cfg(unix)]
        {
            send(vec![
                "file:///tmp/%E7%AC%94%E8%AE%B0%20%23%3F%2520+a.txt".into(),
                "file://localhost/tmp/second".into(),
            ]);
            assert_eq!(
                rx.try_recv().unwrap(),
                PathBuf::from("/tmp/笔记 #?%20+a.txt")
            );
            assert_eq!(rx.try_recv().unwrap(), PathBuf::from("/tmp/second"));
        }
    }
}
