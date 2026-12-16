use super::*;
use std::fs;

const SESSION: &str = "09afbb21-eddd-4d91-817e-30ac445dddee";
const LOG: &str = "2024-02-29_23-59-59.log";
const BYTES: &[u8] = b"\x1b[31mreview\x1b[0m\r\n\xe4\xbd\xa0";

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().to_owned();
    // macOS temporary directories can be reached via /var -> /private/var.
    #[cfg(unix)]
    let parent = parent.canonicalize().unwrap();
    let root = parent.join("recordings");
    let dir = root.join(SESSION);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(LOG);
    fs::write(&path, BYTES).unwrap();
    (temp, root, path)
}

#[test]
fn explicit_copy_only_no_db_lookup_or_writes() {
    let (_temp, root, file) = fixture();
    let dir = file.parent().unwrap();
    let before = file.metadata().unwrap();
    let database = root.parent().unwrap().join("vibeshell.db");
    fs::write(&database, b"not sqlite").unwrap();
    for name in [
        "2025-02-29_23-59-59.log",
        "2025-12-30_23-59-60.log",
        "2024-02-29_23-59-59_uuid.log",
        "2024-02-29_2-00-01.log",
        "2024-03-01_02-00-01.LOG",
    ] {
        fs::write(dir.join(name), b"ignore").unwrap();
    }
    let sub = dir.join("nested");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join(LOG), b"ignore").unwrap();
    // Two starts within the same second have only one physical slot. No
    // fabricated metadata, no attempt to recover truncated bytes.
    let newer = dir.join("2026-01-01_00-00-00.log");
    fs::write(&newer, b"first").unwrap();
    fs::write(&newer, b"last").unwrap();
    let snapshot = Export::scan(&root, &[]).unwrap();
    assert_eq!(snapshot.slots().len(), 2);
    assert_eq!(snapshot.review(0).unwrap().preview, b"last");
    let receipt = snapshot.review(1).unwrap();
    assert_eq!(receipt.preview, BYTES);
    assert!(!receipt.truncated);
    assert_eq!(
        receipt.digest,
        "4e295dacf15a42f3d4bcaf765af9651f1a95276b64e8ad8ffd8507a57bc19e21"
    );
    assert_eq!(fs::read(&file).unwrap(), BYTES);
    let after = file.metadata().unwrap();
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    assert_eq!(before.permissions(), after.permissions());
    assert_eq!(fs::read(database).unwrap(), b"not sqlite");
    assert_eq!(fs::read_dir(root.parent().unwrap()).unwrap().count(), 2);
    assert!(snapshot.review(2).is_err());
}

#[test]
fn reject_profile_overlap_noncanonical_session_and_changes() {
    let (_temp, root, file) = fixture();
    for protected in [&root, root.parent().unwrap(), file.parent().unwrap()] {
        assert!(Export::scan(&root, &[protected.into()]).is_err());
    }
    let foreign = root.join(SESSION.replace('-', ""));
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join(LOG), b"ignore").unwrap();
    let snapshot = Export::scan(&root, &[]).unwrap();
    assert_eq!(snapshot.slots().len(), 1);
    fs::rename(&file, file.with_extension("previous")).unwrap();
    fs::write(&file, BYTES).unwrap();
    assert!(snapshot.review(0).is_err());
    let snapshot = Export::scan(&root, &[]).unwrap();
    fs::remove_file(&file).unwrap();
    assert!(snapshot.review(0).is_err());
    fs::write(&file, BYTES).unwrap();
    let snapshot = Export::scan(&root, &[]).unwrap();
    fs::rename(root.join(SESSION), root.join("previous-session")).unwrap();
    fs::create_dir(root.join(SESSION)).unwrap();
    fs::write(&file, BYTES).unwrap();
    assert!(snapshot.review(0).is_err());
}

#[test]
fn equal_prefix_hashes_full_accepted_files_not_oversized_files() {
    let (_temp, root, file) = fixture();
    let dir = file.parent().unwrap();
    let mut content = vec![b'a'; MAX_LOG as usize];
    fs::write(&file, &content).unwrap();
    *content.last_mut().unwrap() = b'b';
    fs::write(dir.join("2024-02-29_23-59-58.log"), &content).unwrap();
    content.push(b'c');
    fs::write(dir.join("2024-02-29_23-59-57.log"), &content).unwrap();
    let snapshot = Export::scan(&root, &[]).unwrap();
    let a = snapshot.review(0).unwrap();
    let b = snapshot.review(1).unwrap();
    assert!(a.truncated && b.truncated && a.preview.len() == TRANSCRIPT_BYTES);
    assert_eq!(a.preview, b.preview);
    assert_ne!(a.digest, b.digest);
    assert!(!snapshot.slots()[2].supported());
    assert!(snapshot.review(2).is_err());
}

#[test]
fn count_unrelated_entries_and_reject_hard_links() {
    let (_temp, root, file) = fixture();
    let other = root.parent().unwrap().join("outside");
    fs::hard_link(&file, &other).unwrap();
    assert!(Export::scan(&root, &[]).is_err());
    fs::remove_file(other).unwrap();
    for i in 0..256 {
        fs::write(file.parent().unwrap().join(i.to_string()), []).unwrap();
    }
    assert!(matches!(Export::scan(&root, &[]), Err(e) if e.is::<OverBudget>()));
    let (_temp, root, _) = fixture();
    for i in 0..64 {
        fs::write(root.join(i.to_string()), []).unwrap();
    }
    assert!(matches!(Export::scan(&root, &[]), Err(e) if e.is::<OverBudget>()));
}

#[cfg(unix)]
#[test]
fn reject_links_at_every_level_and_mutation_during_read() {
    use std::os::unix::fs::symlink;
    let (_temp, root, file) = fixture();
    let snapshot = Export::scan(&root, &[]).unwrap();
    assert!(snapshot
        .checked_review(0, || fs::write(&file, b"changed").unwrap())
        .is_err());
    let outside = root.parent().unwrap().join("sentinel");
    fs::write(&outside, b"not viewable").unwrap();
    fs::remove_file(&file).unwrap();
    symlink(&outside, &file).unwrap();
    assert!(Export::scan(&root, &[]).is_err());
    let dir = root.join(SESSION);
    let moved = root.join("other");
    fs::rename(&dir, &moved).unwrap();
    fs::remove_file(moved.join(LOG)).unwrap();
    fs::write(moved.join(LOG), BYTES).unwrap();
    symlink(&moved, &dir).unwrap();
    assert!(Export::scan(&root, &[]).is_err());
    fs::remove_file(&dir).unwrap();
    fs::rename(&moved, &dir).unwrap();
    let alias = root.parent().unwrap().join("alias");
    symlink(root.parent().unwrap(), &alias).unwrap();
    assert!(Export::scan(&alias.join("recordings"), &[]).is_err());
    let moved = root.with_extension("copy");
    fs::rename(&root, &moved).unwrap();
    symlink(&moved, &root).unwrap();
    assert!(Export::scan(&root, &[]).is_err());
}
