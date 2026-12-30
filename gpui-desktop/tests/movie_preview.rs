//! Run explicitly with the synthetic --codec-control fixture directory.
#![cfg(all(target_os = "macos", feature = "media-qa", debug_assertions))]

#[test]
#[ignore = "requires a synthetic MP4 set, AVFoundation, and a Metal device"]
fn movie_preview_local_and_sftp() {
    use std::{env, fs, path::PathBuf, process::Command};
    let root = PathBuf::from(env::var_os("VIBESHELL_MOVIE_QA").expect("set VIBESHELL_MOVIE_QA"));
    let fixtures = root.join("fixtures");
    let images = root.join("frames");
    assert!(root.is_absolute() && !images.exists());
    for file in [
        "small.mp4",
        "large.mp4",
        "codec-control.mp4",
        "receipt.json",
    ] {
        let metadata = fs::symlink_metadata(fixtures.join(file)).unwrap();
        assert!(metadata.is_file() && metadata.len() > 0 && metadata.len() <= 64 << 20);
    }
    // AVPlayer completion delivery requires the process's main run loop.
    let status = Command::new(env!("CARGO_BIN_EXE_vibeshell-gpui"))
        .arg("--verify-mp4")
        .arg(fixtures)
        .arg(&images)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(images.join("early.png").is_file() && images.join("late.png").is_file());
}
