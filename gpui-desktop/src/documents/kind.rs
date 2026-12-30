//! The Files panel and document loader must agree before treating any bytes
//! as editable text. An all-ASCII PDF, for example, passes UTF-8 validation.
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileKind {
    Text,
    Raster,
    Zip,
    Tar,
    TarGz,
    Wave,
    #[cfg(target_os = "macos")]
    Movie,
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    Pdf,
    Unsupported,
}

impl FileKind {
    pub(super) fn preview_kind(self) -> vibeshell_native_core::PreviewKind {
        use vibeshell_native_core::PreviewKind;
        match self {
            Self::Text => PreviewKind::Text,
            Self::Zip | Self::Tar | Self::TarGz => PreviewKind::Archive,
            _ => PreviewKind::Binary,
        }
    }

    pub(crate) const NO_VIEWER: &str = "This file format has no native viewer yet.";

    pub(crate) fn for_path(path: &Path) -> Self {
        Self::named(&path.file_name().unwrap_or_default().to_string_lossy())
    }

    /// A backslash can be part of the SFTP leaf even on a Windows client.
    pub(crate) fn for_remote(path: &str) -> Self {
        Self::named(path.rsplit('/').next().unwrap_or(path))
    }

    pub(crate) fn named(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        match name.rsplit_once('.').map_or("", |(_, ext)| ext) {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => Self::Raster,
            "zip" => Self::Zip,
            "tar" => Self::Tar,
            "tgz" => Self::TarGz,
            "gz" if name.ends_with(".tar.gz") => Self::TarGz,
            "wav" | "wave" => Self::Wave,
            #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
            "pdf" => Self::Pdf,
            #[cfg(not(any(target_os = "macos", all(windows, feature = "windows-pdf"))))]
            "pdf" => Self::Unsupported,
            #[cfg(target_os = "macos")]
            "mp4" => Self::Movie,
            #[cfg(not(target_os = "macos"))]
            "mp4" => Self::Unsupported,
            // Binary media and containers recognized by the old workspace,
            // including formats without a GPUI decoder. Never edit as source.
            "mp3" | "mov" | "mkv" | "ogg" | "webm" | "m4a" | "flac" | "avi" | "aac" | "3gp"
            | "m4v" | "oga" | "ogv" | "opus" | "avif" | "ico" | "tbz2" | "txz" | "gz" | "bz2"
            | "xz" | "7z" | "rar" => Self::Unsupported,
            // SVG stays editable source. Unknown extensions must still pass
            // the usual size, NUL and UTF-8 checks.
            _ => Self::Text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_routes_are_case_insensitive_and_leaf_only() {
        #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
        let pdf = FileKind::Pdf;
        #[cfg(not(any(target_os = "macos", all(windows, feature = "windows-pdf"))))]
        let pdf = FileKind::Unsupported;
        assert_eq!(FileKind::for_remote("/fixture/a.PDF\\"), FileKind::Text);
        assert_eq!(FileKind::for_remote("/fixture/a\\b.PDF"), pdf);
        #[cfg(target_os = "macos")]
        let mp4 = FileKind::Movie;
        #[cfg(not(target_os = "macos"))]
        let mp4 = FileKind::Unsupported;
        for (kind, names) in [
            (mp4, &["a.Mp4", ".MP4"][..]),
            (
                FileKind::Raster,
                &["a.PnG", "a.jpg", "a.JPEG", "a.gif", "a.WeBp", "a.bmp"][..],
            ),
            (FileKind::Zip, &["a.ZIP"]),
            (FileKind::Tar, &["a.Tar"]),
            (FileKind::TarGz, &["a.tGz", "a.TAR.gZ"]),
            (pdf, &[".PDF", "a.pDf"]),
            (FileKind::Wave, &["a.WAV", "a.wave"]),
            (
                FileKind::Unsupported,
                &["a.AVIF", "a.Opus", "a.GZ", "a.tar.xz", "a.7Z"],
            ),
            (
                FileKind::Text,
                &["a.SvG", "README", "a.pdf.txt", "a.mp4.rs", "a.mdx", ".env"],
            ),
        ] {
            for name in names {
                assert_eq!(FileKind::named(name), kind, "{name}");
                assert_eq!(
                    FileKind::for_path(&Path::new("folder.pdf").join(name)),
                    kind,
                    "{name}"
                );
            }
        }
    }
}
