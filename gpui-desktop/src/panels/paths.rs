//! Remote paths are POSIX, including on Windows. Never use PathBuf::join with
//! a name supplied by the remote server.
pub(super) fn child(dir: &str, name: &str) -> Result<String, String> {
    if name.trim().is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.chars().any(char::is_control)
    {
        return Err("Enter one file name without slashes or control characters.".into());
    }
    Ok(format!("{}/{}", dir.trim_end_matches('/'), name))
}

/// Use only a portable leaf as the OS save dialog's suggested filename.
/// A remote file may legally contain Windows path separators or device names.
pub(super) fn download_name(name: &str) -> &str {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric))
    });
    if device
        || name.ends_with(['.', ' '])
        || name.contains(['\\', ':', '<', '>', '|', '"', '*', '?'])
        || child(".", name).is_err()
    {
        "download"
    } else {
        name
    }
}

pub(super) fn parent(path: &str) -> String {
    // The local backend normalizes drive paths to forward slashes.
    // C: alone is drive-relative on Windows, not the drive root.
    if let [drive, b':', b'/', tail @ ..] = path.as_bytes()
        && drive.is_ascii_alphabetic()
        && !tail.strip_suffix(b"/").unwrap_or(tail).contains(&b'/')
    {
        return path[..3].to_owned();
    }
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return "/".into();
    }
    if path == "." || path == ".." || path.ends_with("/..") {
        return format!("{path}/..");
    }
    match path.rsplit_once('/') {
        Some(("", _)) => "/".into(),
        Some((parent, _)) => parent.into(),
        None => ".".into(),
    }
}

pub(super) fn size_label(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB"] {
        if size < 1024. {
            return format!("{size:.1} {unit}");
        }
        size /= 1024.;
    }
    format!("{size:.1} EiB")
}

pub(crate) use vibeshell_native_core::EDIT_LIMIT as MAX_EDIT_BYTES;

pub(crate) fn text(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_EDIT_BYTES {
        return Err("This file exceeds the 4 MiB editor limit. Download it instead.".into());
    }
    let binary = "Not a UTF-8 text file. Download it instead.";
    if bytes.contains(&0) {
        return Err(binary.into());
    }
    String::from_utf8(bytes).map_err(|_| binary.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_leaf_preserves_spaces_and_unicode() {
        assert_eq!(child("/", " 文本 "), Ok("/ 文本 ".into()));
        assert_eq!(child("/tmp///", ".dot"), Ok("/tmp/.dot".into()));
        assert_eq!(child(".", "f"), Ok("./f".into()));
        for unsafe_name in ["", ".", "..", "/a", "a/b", "a\0", "a\n"] {
            assert!(child("/home/me", unsafe_name).is_err());
        }
    }

    #[test]
    fn remote_parent_understands_root_and_relative_home() {
        assert_eq!(parent("/"), "/");
        assert_eq!(parent("/usr/"), "/");
        assert_eq!(parent("/usr/bin"), "/usr");
        assert_eq!(parent("."), "./..");
        assert_eq!(parent("./.."), "./../..");
    }

    #[test]
    fn drive_parent_is_never_relative() {
        assert_eq!(parent("C:/"), "C:/");
        assert_eq!(parent("D:/Temp/"), "D:/");
        assert_eq!(parent("C:/Temp/Sub"), "C:/Temp");
        assert_eq!(child("C:/", "sample.txt"), Ok("C:/sample.txt".into()));
    }

    #[test]
    fn os_save_suggestion_cannot_be_a_path_or_device() {
        for name in [
            "C:secret",
            r"..\escape",
            "../escape",
            "/etc/passwd",
            "aux",
            "NUL.txt",
            "conin$",
            "ConOut$.log",
            "CoM1",
            "LPT²",
            "a.",
            ".. ",
            "a:b",
        ] {
            assert_eq!(download_name(name), "download");
        }
        assert_eq!(download_name("report 2.csv"), "report 2.csv");
    }

    #[test]
    fn editor_never_decodes_lossily_or_changes_line_endings() {
        assert_eq!(text(b"abc\r\n".to_vec()).unwrap(), "abc\r\n");
        assert!(text(vec![0]).is_err());
        assert!(text(vec![0xff]).is_err());
        assert!(text(vec![b'x'; MAX_EDIT_BYTES + 1]).is_err());
        assert_eq!(text(vec![]).unwrap(), "");
    }

    #[test]
    fn size_label_uses_binary_units() {
        assert_eq!(size_label(0), "0 B");
        assert_eq!(size_label(1536), "1.5 KiB");
        assert_eq!(size_label(1 << 30), "1.0 GiB");
    }
}
