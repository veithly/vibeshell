//! Shell command construction for remote archive operations.
//!
//! SFTP has no archive protocol. These commands are executed through the
//! originating SSH session only; this module deliberately contains no local
//! filesystem fallback. All user/server supplied path components are quoted
//! for a POSIX shell and archive operands that begin with '-' receive a './'
//! prefix so utilities cannot interpret them as options.

use crate::sftp::helpers::validate_remote_entry_name;

fn shell_escape(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn archive_operand(value: &str) -> Result<String, String> {
    if value.is_empty() || value.contains('\0') {
        return Err("Archive paths must not be empty or contain NUL".into());
    }
    Ok(if value.starts_with('-') {
        format!("./{value}")
    } else {
        value.to_owned()
    })
}

/// Build a remote compression command for entries from one directory.
pub(crate) fn build_compress_command(
    paths: &[String],
    archive_path: &str,
    format: &str,
) -> Result<String, String> {
    if paths.is_empty() {
        return Err("No files to compress".into());
    }

    let mut parent: Option<&str> = None;
    let mut names = Vec::with_capacity(paths.len());
    for source in paths {
        let source = source.trim_end_matches('/');
        let (directory, name) = source
            .rsplit_once('/')
            .map(|(dir, name)| (if dir.is_empty() { "/" } else { dir }, name))
            .unwrap_or((".", source));
        validate_remote_entry_name(name)?;
        if parent.is_some_and(|old| old != directory) {
            return Err(
                "Select files from the same directory to avoid ambiguous archive members".into(),
            );
        }
        parent = Some(directory);
        names.push(shell_escape(&format!("./{name}")));
    }

    let directory = shell_escape(&archive_operand(parent.unwrap_or("."))?);
    let archive = shell_escape(&archive_operand(archive_path)?);
    let names = names.join(" ");
    // Write the stream through a noclobber redirect. Passing a filename
    // directly to zip would update an archive that appeared after LSTAT.
    let tool = match format {
        "tar.gz" | "tgz" => "tar -czf -",
        "zip" => "zip -qry -",
        _ => return Err(format!("Unsupported compression format: {format}")),
    };
    Ok(format!(
        "cd {directory} && set -C && test ! -L {archive} && {tool} {names} > {archive}"
    ))
}

fn output_name(archive_path: &str, suffix: &str) -> Result<String, String> {
    let name = archive_path
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "Archive path must name a file".to_string())?;
    let name = name
        .get(..name.len().saturating_sub(suffix.len()))
        .filter(|_| name.len() >= suffix.len())
        .ok_or_else(|| "Archive path must name a file".to_string())?;
    validate_remote_entry_name(name)?;
    Ok(name.to_owned())
}

/// Build a remote extraction command. The destination is always the current
/// command's working directory, and no shell command is run for unsupported
/// formats.
pub(crate) fn build_extract_command(
    archive_path: &str,
    destination_path: &str,
) -> Result<String, String> {
    let archive = archive_operand(archive_path)?;
    let destination = archive_operand(destination_path)?;
    let lower = archive_path.to_ascii_lowercase();
    let cd = shell_escape(&destination);
    let file = shell_escape(&archive);

    let command = if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        format!("cd {cd} && tar -xzf {file}")
    } else if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
        format!("cd {cd} && tar -xjf {file}")
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        format!("cd {cd} && tar -xJf {file}")
    } else if lower.ends_with(".tar") {
        format!("cd {cd} && tar -xf {file}")
    } else if lower.ends_with(".zip") {
        // unzip interprets wildcards in the archive operand even when the
        // shell does not. Never expand one reviewed item into several.
        if archive.contains(['*', '?', '[']) {
            return Err("Ambiguous ZIP filename".into());
        }
        format!("cd {cd} && unzip -o {file}")
    } else if lower.ends_with(".gz") {
        let output = output_name(archive_path, ".gz")?;
        format!("cd {cd} && gunzip -c {file} > {}", shell_escape(&output))
    } else if lower.ends_with(".bz2") {
        let output = output_name(archive_path, ".bz2")?;
        format!("cd {cd} && bunzip2 -c {file} > {}", shell_escape(&output))
    } else if lower.ends_with(".xz") {
        let output = output_name(archive_path, ".xz")?;
        format!("cd {cd} && xz -dc {file} > {}", shell_escape(&output))
    } else if lower.ends_with(".7z") {
        format!("cd {cd} && 7z x {file}")
    } else if lower.ends_with(".rar") {
        format!("cd {cd} && unrar x {file}")
    } else {
        return Err(format!(
            "Unsupported archive format: {archive_path}. Supported formats: tar.gz, tar.bz2, tar.xz, tar, zip, gz, bz2, xz, 7z, rar"
        ));
    };

    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compression_quotes_paths_and_rejects_ambiguous_selection() {
        let command = build_compress_command(
            &["/tmp/a b.txt".into(), "/tmp/-dash's".into()],
            "/tmp/out.tar.gz",
            "tar.gz",
        )
        .unwrap();
        assert!(command.contains("cd '/tmp'"));
        assert!(command.contains("'./a b.txt'"));
        assert!(command.contains("./-dash"));
        assert!(command.ends_with("> '/tmp/out.tar.gz'"));
        assert!(command.contains("set -C"));
        assert!(build_extract_command("/tmp/*.zip", "/tmp").is_err());
        assert!(build_compress_command(&[], "/tmp/a.zip", "zip").is_err());
        assert!(
            build_compress_command(&["/tmp/a".into(), "/var/b".into()], "/tmp/a.zip", "zip",)
                .is_err()
        );
    }

    #[test]
    fn archive_operands_cannot_be_options_or_shell_injection() {
        let command =
            build_compress_command(&["/tmp/a".into()], "-out; touch /tmp/pwned.zip", "zip")
                .unwrap();
        assert!(command.contains("'./-out; touch /tmp/pwned.zip'"));
        assert!(!command.contains(" && touch"));
        assert!(build_extract_command("", "/tmp").is_err());
        assert!(build_extract_command("/tmp/a.zip", "").is_err());
        assert!(build_extract_command("/tmp/a.zip\0", "/tmp").is_err());
    }

    #[test]
    fn extraction_selects_supported_tools_and_single_file_output() {
        assert_eq!(
            build_extract_command("/tmp/archive.TAR.GZ", "/tmp/out").unwrap(),
            "cd '/tmp/out' && tar -xzf '/tmp/archive.TAR.GZ'"
        );
        assert_eq!(
            build_extract_command("/tmp/readme.gz", "/tmp/out").unwrap(),
            "cd '/tmp/out' && gunzip -c '/tmp/readme.gz' > 'readme'"
        );
        for (suffix, tool) in [
            ("tgz", "tar -xzf"),
            ("tar.bz2", "tar -xjf"),
            ("tbz2", "tar -xjf"),
            ("tar.xz", "tar -xJf"),
            ("txz", "tar -xJf"),
            ("tar", "tar -xf"),
            ("zip", "unzip -o"),
            ("bz2", "bunzip2 -c"),
            ("xz", "xz -dc"),
            ("7z", "7z x"),
            ("rar", "unrar x"),
        ] {
            let command = build_extract_command(&format!("/tmp/a.{suffix}"), "/tmp/out").unwrap();
            assert!(command.starts_with(&format!("cd '/tmp/out' && {tool} ")));
        }
        assert!(build_extract_command("/tmp/a.cpio", "/tmp/out").is_err());
    }
}
