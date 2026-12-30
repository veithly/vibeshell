//! AVFoundation owns the clock and audio output. This wrapper lives on the
//! GPUI thread only: no callbacks into a closed window or a moved document.
use gpui::RenderImage;
use std::{ffi::c_void, os::fd::AsRawFd, ptr::NonNull, sync::Arc};
use vibeshell_native_core::MovieFile;

const FRAME: usize = 1280 * 1280 * 4;
pub(super) const FRAME_BUDGET: usize = 2 * FRAME;

#[repr(C)]
#[derive(Default)]
pub(super) struct Status {
    pub position: f64,
    pub duration: f64,
    width: u32,
    height: u32,
    pub hz: u32,
    pub audio: bool,
    pub ended: bool,
    pub seeking: bool,
}

unsafe extern "C" {
    fn vs_movie_open(fd: i32, length: i64, probe: bool) -> *mut c_void;
    fn vs_movie_close(movie: *mut c_void);
    fn vs_movie_play(movie: *mut c_void, play: bool, muted: bool);
    fn vs_movie_seek(movie: *mut c_void, seconds: f64);
    fn vs_movie_poll(movie: *mut c_void, out: *mut Status, bytes: *mut u8, capacity: usize) -> i32;
}

pub(super) struct Decoder(NonNull<c_void>);

impl Decoder {
    pub fn open(file: &MovieFile, probe: bool) -> Option<Self> {
        // The native object duplicates this fd synchronously and owns the dup.
        NonNull::new(unsafe {
            vs_movie_open(file.descriptor().as_raw_fd(), file.size() as i64, probe)
        })
        .map(Self)
    }

    pub fn play(&mut self, play: bool, muted: bool) {
        unsafe { vs_movie_play(self.0.as_ptr(), play, muted) }
    }

    pub fn seek(&mut self, seconds: f64) {
        unsafe { vs_movie_seek(self.0.as_ptr(), seconds) }
    }

    pub fn poll(&mut self) -> Result<(Status, Option<Arc<RenderImage>>), ()> {
        let mut status = Status::default();
        let mut pixels = Vec::with_capacity(FRAME);
        let code =
            unsafe { vs_movie_poll(self.0.as_ptr(), &mut status, pixels.as_mut_ptr(), FRAME) };
        if code < 0 {
            return Err(());
        }
        if status.width == 0 || status.height == 0 {
            return Ok((status, None));
        }
        if status.width > 1280 || status.height > 1280 {
            return Err(());
        }
        // A successful copy wrote exactly width*height contiguous BGRA pixels.
        unsafe { pixels.set_len(status.width as usize * status.height as usize * 4) };
        let data = image::RgbaImage::from_raw(status.width, status.height, pixels).ok_or(())?;
        let frame = RenderImage::new([image::Frame::new(data)]);
        Ok((status, Some(Arc::new(frame))))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // One retained Objective-C object, released exactly once, on its owner thread.
        unsafe { vs_movie_close(self.0.as_ptr()) }
    }
}
