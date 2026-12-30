//! Only the selected document owns a decoder. Inactive tabs retain their
//! immutable snapshots, last frame and position, never a playing AVPlayer.
mod decoder;
#[cfg(all(feature = "media-qa", debug_assertions))]
mod qa;

use super::{
    Context, Div, Loaded, PageId, Palette, Preview, Window, Workspace, button, div, px, tr,
};
use decoder::{Decoder, Status};
use gpui::{
    Bounds, Corners, MouseButton, MouseDownEvent, ObjectFit, Pixels, RenderImage, Task, canvas,
    prelude::*, relative,
};
use std::{
    cell::Cell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use vibeshell_native_core::MovieFile;

fn audio_probe() -> bool {
    #[cfg(all(feature = "media-qa", debug_assertions))]
    if qa::RUNNING.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    cfg!(all(test, feature = "ui-tests"))
}

pub(in crate::documents) const BUDGET: usize = decoder::FRAME_BUDGET;
const BAD: &str = "Cannot play this MP4. Use H.264 video with optional AAC audio.";
const STALLED: &str = "Video playback stalled. Close the tab and reopen the file.";
pub(in crate::documents) const DISCONNECTED: &str =
    "Original SSH session unavailable. Reopen the video in Files.";
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(in crate::documents) struct Movie {
    pub(in crate::documents) origin: Option<gpui::WeakEntity<crate::Session>>,
    snapshot: Option<MovieFile>,
    preparing: bool,
    pub(super) image: Option<Arc<RenderImage>>,
    status: Status,
    ready: bool,
    playing: bool,
    muted: bool,
    error: Option<&'static str>,
}

pub(in crate::documents) struct Player {
    id: PageId,
    decoder: Decoder,
    last_progress: Instant,
    resume: Option<f64>,
    timer: Option<Task<()>>,
    idle: bool,
}

#[derive(Clone, Copy)]
enum Action {
    Toggle,
    Mute,
    Seek(f64),
    Skip(f64),
}

impl Movie {
    pub(in crate::documents) fn loaded(file: MovieFile) -> Loaded {
        Loaded {
            text: String::new(),
            preview: Preview::Movie(Self {
                snapshot: Some(file),
                ..Self::default()
            }),
        }
    }

    fn fail(&mut self, message: &'static str, w: Option<&mut Window>, cx: &mut Context<Workspace>) {
        self.error = Some(message);
        self.preparing = false;
        self.ready = false;
        self.snapshot = None;
        self.playing = false;
        if let Some(image) = self.image.take() {
            cx.drop_image(image, w);
        }
    }

    fn tick(
        &mut self,
        player: &mut Player,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Result<bool, &'static str> {
        let (status, image) = player.decoder.poll().map_err(|_| BAD)?;
        if let Some(target) = player.resume {
            if status.duration > 0. {
                player.resume = None;
                player
                    .decoder
                    .seek(target.min((status.duration - 0.05).max(0.)));
            }
        } else if status.duration > 0. && !status.seeking {
            if self.status.seeking && image.is_none() && !status.ended {
                return if player.last_progress.elapsed() > TIMEOUT {
                    Err(STALLED)
                } else {
                    Ok(true)
                };
            }
            if let Some(image) = image {
                if let Some(previous) = self.image.replace(image) {
                    cx.drop_image(previous, Some(w));
                }
                self.ready = true;
                self.preparing = false;
                player.last_progress = Instant::now();
            }
            if status.ended {
                self.playing = false;
            }
            self.status = status;
            if self.ready && !self.playing {
                return Ok(false);
            }
        }
        if player.last_progress.elapsed() > TIMEOUT {
            return Err(STALLED);
        }
        Ok(true)
    }

    fn action(s: &mut Workspace, id: PageId, action: Action, cx: &mut Context<Workspace>) {
        if s.active != Some(id) || s.dialog.is_some() {
            return;
        }
        let Some(player) = s.documents.player.as_mut().filter(|p| p.id == id) else {
            return;
        };
        let Some(Preview::Movie(movie)) = s
            .documents
            .tabs
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| &mut d.preview)
        else {
            return;
        };
        if !movie.ready {
            return;
        }
        let target = match action {
            Action::Toggle => {
                movie.playing = !movie.playing;
                (movie.playing && movie.status.ended).then_some(0.)
            }
            Action::Mute => {
                movie.muted = !movie.muted;
                None
            }
            Action::Seek(fraction) => Some(fraction * movie.status.duration),
            Action::Skip(delta) => Some(movie.status.position + delta),
        };
        if let Some(target) = target {
            let seconds = target.clamp(0., (movie.status.duration - 0.05).max(0.));
            movie.status.position = seconds;
            movie.status.ended = false;
            movie.status.seeking = true;
            player.decoder.seek(seconds);
        }
        player.idle = false;
        player.decoder.play(movie.playing, movie.muted);
        player.last_progress = Instant::now();
        cx.notify();
    }

    fn timeline(&self, id: PageId, p: Palette, cx: &Context<Workspace>) -> impl IntoElement {
        let layout = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let capture = layout.clone();
        let progress = (self.status.position / self.status.duration).clamp(0., 1.) as f32;
        div()
            .id(("movie-timeline", id))
            .debug_selector(|| "movie-timeline".into())
            .aria_label(tr(cx, "Seek video"))
            .cursor_pointer()
            .flex_1()
            .min_w(px(80.))
            .h(px(28.))
            .flex()
            .items_center()
            .relative()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    let bounds = layout.get();
                    if bounds.contains(&e.position) && bounds.size.width > px(0.) {
                        let fraction =
                            f32::from(e.position.x - bounds.left()) / f32::from(bounds.size.width);
                        Self::action(s, id, Action::Seek(fraction.into()), cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                canvas(move |bounds, _, _| capture.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                div().w_full().h(px(5.)).rounded_full().bg(p.bg_hl).child(
                    div()
                        .h_full()
                        .w(relative(progress))
                        .rounded_full()
                        .bg(p.accent),
                ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(progress))
                    .ml(px(-5.))
                    .size(px(10.))
                    .rounded_full()
                    .bg(p.accent),
            )
    }

    pub(super) fn view(&self, id: PageId, p: Palette, cx: &Context<Workspace>) -> Div {
        let mut body = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .px_3()
            .pb_2();
        let mut viewport = div()
            .relative()
            .flex_1()
            .min_h_0()
            .bg(p.bg_dark)
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded_md();
        if let Some(error) = self.error {
            return body.child(viewport.child(div().p_3().text_color(p.red).child(tr(cx, error))));
        }
        if let Some(image) = self.image.clone() {
            viewport = viewport.debug_selector(|| "movie-pixels".into()).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), w, _| {
                        if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
                            let fit = ObjectFit::Contain.get_bounds(bounds, image.size(0));
                            let _ = w.paint_image(
                                bounds,
                                fit,
                                Corners::default(),
                                image.clone(),
                                0,
                                false,
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        } else {
            viewport = viewport.child(tr(
                cx,
                if self.preparing {
                    "Preparing video…"
                } else {
                    "Select this tab to view the video."
                },
            ));
        }
        body = body.child(viewport);
        if !self.ready {
            return body;
        }
        let mut bar = div()
            .flex()
            .flex_none()
            .items_center()
            .flex_wrap()
            .gap_2()
            .pt_2();
        let play = if self.playing {
            "Pause"
        } else if self.status.ended {
            "Replay"
        } else {
            "Play"
        };
        let mute = if self.muted { "Unmute" } else { "Mute" };
        for (name, selector, action) in [
            (play, "movie-play", Action::Toggle),
            ("−5 s", "movie-back", Action::Skip(-5.)),
            ("+5 s", "movie-forward", Action::Skip(5.)),
            (mute, "movie-mute", Action::Mute),
        ] {
            if matches!(action, Action::Mute) && !self.status.audio {
                continue;
            }
            bar = bar.child(
                button(cx, name, p, matches!(action, Action::Toggle))
                    .debug_selector(move || selector.into())
                    .on_click(cx.listener(move |s, _, _, cx| Self::action(s, id, action, cx))),
            );
        }
        let clock = |s: f64| format!("{:02}:{:02}", s as u64 / 60, s as u64 % 60);
        body.child(
            bar.child(self.timeline(id, p, cx))
                .child(div().flex_none().text_sm().child(format!(
                    "{} / {}",
                    clock(self.status.position),
                    clock(self.status.duration)
                ))),
        )
    }
}

impl Workspace {
    pub(crate) fn movie_key(&mut self, key: &str, held: bool, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.documents.player.as_ref().map(|p| p.id) else {
            return false;
        };
        if self.active != Some(id) || self.dialog.is_some() {
            return false;
        }
        let action = match key {
            "space" if !held => Action::Toggle,
            "left" => Action::Skip(-5.),
            "right" => Action::Skip(5.),
            _ => return false,
        };
        Movie::action(self, id, action, cx);
        true
    }

    pub(crate) fn movie_progress(&self, p: Palette, cx: &Context<Self>) -> Option<Div> {
        self.documents.movie_read.as_ref()?;
        if self.file_review_active(cx) {
            return None;
        }
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .right(px(16.))
                .flex()
                .gap_3()
                .items_center()
                .p_2()
                .occlude()
                .bg(p.bg)
                .rounded_md()
                .shadow_md()
                .child(tr(cx, "Reading video from SFTP…"))
                .child(
                    button(cx, "Cancel", p, false)
                        .debug_selector(|| "movie-cancel".into())
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.documents.cancel_movie();
                            cx.notify();
                        })),
                ),
        )
    }

    pub(crate) fn stop_movie(&mut self) {
        if let Some(player) = self.documents.player.take()
            && let Some(Preview::Movie(movie)) = self
                .documents
                .tabs
                .iter_mut()
                .find(|d| d.id == player.id)
                .map(|d| &mut d.preview)
        {
            movie.playing = false;
            movie.preparing = false;
            movie.ready = false;
        }
    }

    // The read and its eventual document follow the same SSH view, including
    // across window handoff. A paused or hidden window may never draw again.
    pub(in crate::documents) fn observe_movie_origin(
        &self,
        origin: &gpui::Entity<crate::Session>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Subscription> {
        let id = origin.entity_id();
        let connection = origin.read(cx).connected.clone();
        let mut bindings = vec![
            cx.observe(origin, move |s, entity, cx| {
                let session = entity.read(cx);
                if session.ended
                    || session.connected != connection
                    || !s.session_tabs(cx).any(|t| t.session == entity)
                {
                    s.revoke_movie_origin(id, cx);
                }
            }),
            cx.observe_release(origin, move |s, _, cx| s.revoke_movie_origin(id, cx)),
        ];
        if let Some(owner) = self.parent_workspace().and_then(|w| w.upgrade()) {
            let main = owner.read(cx).window_handle.window_id();
            let child = cx.weak_entity();
            bindings.push(cx.on_window_closed(move |cx, closed| {
                if closed == main {
                    let _ = child.update(cx, |s, cx| s.revoke_movie_origin(id, cx));
                }
            }));
        }
        bindings
    }

    fn revoke_movie_origin(&mut self, id: gpui::EntityId, cx: &mut Context<Self>) {
        if self
            .documents
            .movie_read
            .as_ref()
            .is_some_and(|job| job.origin.entity_id() == id)
        {
            self.documents.cancel_movie();
            // Closing or detaching the view intentionally cancels its read.
            // Only a connection lost with the originating tab still open is
            // a failure to announce over the workspace.
            if !self.file_review_active(cx)
                && self
                    .session_tabs(cx)
                    .any(|tab| tab.session.entity_id() == id)
            {
                self.notice = Some(tr(cx, DISCONNECTED).into());
            }
            cx.notify();
        }
        for doc in &mut self.documents.tabs {
            if let Preview::Movie(movie) = &mut doc.preview
                && movie.snapshot.is_some()
                && movie.origin.as_ref().is_some_and(|o| o.entity_id() == id)
            {
                if self
                    .documents
                    .player
                    .as_ref()
                    .is_some_and(|p| p.id == doc.id)
                {
                    self.documents.player = None;
                }
                movie.fail(DISCONNECTED, None, cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn update_movie(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let docs = &self.documents.tabs;
        let lost = docs
            .iter()
            .enumerate()
            .filter_map(|(i, doc)| {
                if let Preview::Movie(movie) = &doc.preview
                    && movie.snapshot.is_some()
                    && let Some(remote) = &doc.remote
                    && (movie.origin.as_ref().and_then(|o| o.upgrade()).is_none()
                        || !remote.can_observe(self, cx))
                {
                    return Some(i);
                }
                None
            })
            .collect::<Vec<_>>();
        for i in lost {
            if let Preview::Movie(movie) = &mut self.documents.tabs[i].preview {
                movie.fail(DISCONNECTED, Some(window), cx);
            }
        }
        let selected = self.documents.tabs.iter().position(|doc| {
            self.active == Some(doc.id)
                && self.dialog.is_none()
                && window.is_visible()
                && matches!(&doc.preview, Preview::Movie(movie) if movie.snapshot.is_some())
        });
        let Some(i) = selected else {
            self.stop_movie();
            return;
        };
        let id = self.documents.tabs[i].id;
        if self
            .documents
            .player
            .as_ref()
            .is_some_and(|player| player.id != id)
        {
            self.stop_movie();
        }
        let Preview::Movie(movie) = &mut self.documents.tabs[i].preview else {
            return;
        };
        if self.documents.player.is_none() {
            let Some(decoder) = Decoder::open(movie.snapshot.as_ref().unwrap(), audio_probe())
            else {
                movie.fail(BAD, Some(window), cx);
                return;
            };
            movie.playing = false;
            movie.preparing = true;
            movie.ready = false;
            self.documents.player = Some(Player {
                id,
                decoder,
                last_progress: Instant::now(),
                timer: None,
                idle: false,
                resume: (movie.status.position > 0.).then_some(movie.status.position),
            });
        }
        let player = self.documents.player.as_mut().unwrap();
        if player.idle || player.timer.is_some() {
            return;
        }
        match movie.tick(player, window, cx) {
            Ok(true) => {
                player.timer = Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    let _ = weak.update(cx, |s, cx| {
                        if let Some(player) = &mut s.documents.player {
                            player.timer = None;
                            cx.notify();
                        }
                    });
                }));
            }
            Ok(false) => player.idle = true,
            Err(message) => {
                self.documents.player = None;
                movie.fail(message, Some(window), cx);
            }
        }
    }
}
