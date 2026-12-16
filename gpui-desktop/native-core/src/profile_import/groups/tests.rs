use super::*;
use crate::{AddServerSpec, Backend};
use rusqlite::{params, Connection};

const SCHEMA: &str =
    "CREATE TABLE groups (id TEXT,name TEXT,parent_id TEXT,color TEXT,unread BLOB);";

fn snapshot(path: &Path, groups: &[(&str, &str, Option<&str>, &str)]) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    for (id, name, parent, color) in groups {
        conn.execute(
            "INSERT INTO groups VALUES (?1,?2,?3,?4,zeroblob(4096))",
            params![id, name, parent, color],
        )
        .unwrap();
    }
}

const PARENT: (&str, &str, Option<&str>, &str) = ("old-root", "根", None, "#03Ab09");
const CHILD: (&str, &str, Option<&str>, &str) =
    ("old-child", "A child", Some("old-root"), "#a3BB42");

#[test]
fn parent_first_review_is_groups_only_and_apply_never_reopens_source() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Tauri · #%.db");
    snapshot(&path, &[CHILD, PARENT]);
    let old = std::fs::read(&path).unwrap();
    let import = GroupImport::read(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert_eq!(import.rows()[0].name, PARENT.1);
    assert_eq!(import.rows()[0].color, PARENT.3);
    assert_eq!(import.rows()[1].parent, Some(0));
    std::fs::rename(&path, root.path().join("closed-moved.db")).unwrap();

    let backend = Backend::open_at(&root.path().join("dest")).unwrap();
    assert!(backend.database().group_list().unwrap().is_empty());
    assert_eq!(import.apply(backend.database()).unwrap(), 2);
    let db = backend.database();
    let cards = db.group_cards().unwrap();
    assert_eq!(cards.len(), 2);
    let parent = cards
        .iter()
        .find(|card| card.group.name == PARENT.1)
        .unwrap();
    let child = cards
        .iter()
        .find(|card| card.group.name == CHILD.1)
        .unwrap();
    assert_ne!(parent.group.id, PARENT.0);
    assert_ne!(child.group.id, CHILD.0);
    assert_eq!(child.group.parent_id.as_ref(), Some(&parent.group.id));
    assert_eq!(parent.children, 1);
    assert!(cards.iter().all(|card| card.members == 0));
    assert!(backend.profiles().unwrap().is_empty());
    assert!(backend.trusted_hosts().unwrap().is_empty());
}

#[test]
fn late_name_conflict_leaves_existing_profile_group_and_source_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("source.db");
    snapshot(&path, &[CHILD, PARENT]);
    let review = GroupImport::read(&path).unwrap();
    let old = std::fs::read(&path).unwrap();
    let backend = Backend::open_at(&root.path().join("dest")).unwrap();
    let db = backend.database();
    let existing = db
        .save_group_reviewed(None, CHILD.1, None, "#0055FF")
        .unwrap();
    backend
        .add_profile(AddServerSpec {
            name: "existing-fixture".into(),
            host: "localhost.invalid".into(),
            username: "qa".into(),
            port: 22,
            credential: Some("retained".into()),
            auth_type: "password".into(),
            group_id: Some(existing.id.clone()),
            ..Default::default()
        })
        .unwrap();

    let error = review.apply(db).unwrap_err();
    assert!(error.contains("already exists"));
    let cards = db.group_cards().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].group.id, existing.id);
    assert_eq!(cards[0].group.color, existing.color);
    assert_eq!(cards[0].members, 1);
    assert_eq!(backend.profiles().unwrap().len(), 1);
    assert_eq!(std::fs::read(path).unwrap(), old);
}

#[test]
fn malformed_duplicate_cyclic_and_unbounded_batches_are_not_reviewed() {
    let root = tempfile::tempdir().unwrap();
    for (i, rows) in [
        vec![PARENT, ("other", PARENT.1, None, "#000000")],
        vec![PARENT, (PARENT.0, "other", None, "#000000")],
        vec![CHILD], // missing parent, not elevated to root
        vec![("a", "One", Some("a"), "#000000")],
        vec![
            ("a", "One", Some("b"), "#000000"),
            ("b", "Two", Some("a"), "#000000"),
        ],
        vec![("a", " hidden", None, "#000000")],
        vec![("a", "name\u{202e}", None, "#000000")],
        vec![("a", "One", None, "aabbcc")],
    ]
    .into_iter()
    .enumerate()
    {
        let path = root.path().join(format!("{i}.db"));
        snapshot(&path, &rows);
        let before = std::fs::read(&path).unwrap();
        assert!(
            GroupImport::read(&path).is_err(),
            "accepted malformed case {i}"
        );
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
    let path = root.path().join("many.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    for index in 0..=MAX_GROUP_IMPORT_ROWS {
        conn.execute(
            "INSERT INTO groups(id,name,color) VALUES (?1,?1,'#000000')",
            [index.to_string()],
        )
        .unwrap();
    }
    drop(conn);
    assert!(GroupImport::read(&path).is_err());
}

#[test]
fn aliases_sidecars_and_non_table_projections_are_blocked() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("source.db");
    snapshot(&path, &[PARENT]);
    let alias = root.path().join("alias.db");
    std::fs::hard_link(&path, &alias).unwrap();
    assert!(GroupImport::read(&alias).is_err());
    assert!(GroupImport::read(&path).is_err());
    std::fs::remove_file(alias).unwrap();
    let marker = root.path().join("source.db-wal");
    std::fs::write(&marker, "fixture marker").unwrap();
    assert!(GroupImport::read(&path).is_err());
    assert_eq!(std::fs::read(marker).unwrap(), b"fixture marker");
    let view = root.path().join("view.db");
    let conn = Connection::open(&view).unwrap();
    conn.execute_batch(
        "CREATE TABLE other(id,name,parent_id,color); CREATE VIEW groups AS SELECT * FROM other;",
    )
    .unwrap();
    assert!(GroupImport::read(&view).is_err());
}
