//! Local group management. Renames and moves preserve the group's stable ID.
//! Unlike the legacy ungroup-and-delete API, empty-only deletion cannot
//! detach even a profile or nested group added while confirmation is open.
use super::{sync, Database, Group, SyncEntityKind};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::HashSet;

pub struct GroupCard {
    pub group: Group,
    pub members: usize,
    pub children: usize,
}

pub const MAX_GROUP_IMPORT_ROWS: usize = 128;

/// A reviewed insertion. Parents refer only to preceding rows in the batch,
/// never to source database IDs or an existing local group.
pub struct GroupImportRow {
    pub name: String,
    pub parent: Option<usize>,
    pub color: String,
}

pub fn valid_group_import_color(color: &str) -> bool {
    color
        .strip_prefix('#')
        .is_some_and(|rgb| rgb.len() == 6 && rgb.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn reviewed(conn: &Connection, previous: &Group) -> Result<()> {
    let same = conn
        .prepare("SELECT 1 FROM groups WHERE id=?1 AND name=?2 AND parent_id IS ?3 AND color=?4")?
        .exists(params![
            previous.id,
            previous.name,
            previous.parent_id,
            previous.color
        ])?;
    ensure!(
        same,
        "Group changed or removed. Refresh and review it again."
    );
    Ok(())
}

impl Database {
    pub fn group_cards(&self) -> Result<Vec<GroupCard>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT g.id,g.name,g.parent_id,g.color,
                    (SELECT count(*) FROM servers WHERE group_id=g.id),
                    (SELECT count(*) FROM groups WHERE parent_id=g.id)
             FROM groups g ORDER BY g.name COLLATE NOCASE,g.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(GroupCard {
                group: Group {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    parent_id: r.get(2)?,
                    color: r.get(3)?,
                },
                members: r.get(4)?,
                children: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Insert new groups and their local sync records together. This method
    /// has no network I/O and never changes existing groups or profiles.
    pub fn import_reviewed_groups(&self, drafts: &[GroupImportRow]) -> Result<usize> {
        let no_changes = "Could not save the imported groups. No groups were added.";
        ensure!(
            (1..=MAX_GROUP_IMPORT_ROWS).contains(&drafts.len()),
            "No groups to import or too many groups. No groups were added."
        );
        let mut seen = HashSet::new();
        for (index, draft) in drafts.iter().enumerate() {
            ensure!(
                !draft.name.is_empty()
                    && draft.name == draft.name.trim()
                    && draft.name.chars().count() <= 128
                    && !draft.name.chars().any(char::is_control)
                    && seen.insert(&draft.name)
                    && valid_group_import_color(&draft.color)
                    && draft.parent.is_none_or(|parent| parent < index),
                "The group review is invalid. No groups were added."
            );
        }

        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context(no_changes)?;
        {
            let mut existing = tx
                .prepare("SELECT 1 FROM groups WHERE name=?1")
                .context(no_changes)?;
            for draft in drafts {
                ensure!(
                    !existing.exists([&draft.name]).context(no_changes)?,
                    "A group named “{}” already exists. Nothing was imported.",
                    draft.name
                );
            }
        }

        let mut ids: Vec<String> = Vec::with_capacity(drafts.len());
        for draft in drafts {
            let group = Group {
                id: uuid::Uuid::new_v4().to_string(),
                name: draft.name.clone(),
                parent_id: draft.parent.map(|index| ids[index].clone()),
                color: draft.color.clone(),
            };
            ensure!(
                tx.execute(
                    "INSERT INTO groups (id,name,parent_id,color) VALUES (?1,?2,?3,?4)",
                    params![group.id, group.name, group.parent_id, group.color]
                )
                .context(no_changes)?
                    == 1,
                "{no_changes}"
            );
            sync::record_group_upsert(&tx, &group).context(no_changes)?;
            ids.push(group.id);
        }
        tx.commit()
            .context("Could not confirm the import. Refresh the group list before retrying.")?;
        Ok(ids.len())
    }

    pub fn save_group_reviewed(
        &self,
        previous: Option<&Group>,
        name: &str,
        parent: Option<&Group>,
        color: &str,
    ) -> Result<Group> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 128 && !name.chars().any(char::is_control),
            "Enter a group name of up to 128 characters."
        );
        let color = match color.trim() {
            "" => "#808080", // Same stored default as the legacy profile importer.
            c => c,
        };
        ensure!(valid_group_import_color(color), "Color must use #RRGGBB.");
        let next = Group {
            id: previous
                .map(|g| g.id.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            name: name.to_owned(),
            parent_id: parent.map(|g| g.id.clone()),
            color: color.to_owned(),
        };

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if let Some(old) = previous {
            reviewed(&tx, old)?;
        }
        if let Some(parent) = parent {
            reviewed(&tx, parent)?;
        }
        let mut visited = HashSet::from([next.id.clone()]);
        let mut cursor = next.parent_id.clone();
        while let Some(id) = cursor {
            ensure!(
                visited.insert(id.clone()),
                "A group cannot be its own ancestor."
            );
            cursor = tx
                .query_row("SELECT parent_id FROM groups WHERE id=?1", [id], |r| {
                    r.get::<_, Option<String>>(0)
                })
                .optional()?
                .ok_or_else(|| anyhow::anyhow!("Parent group no longer exists."))?;
        }
        ensure!(
            !tx.prepare("SELECT 1 FROM groups WHERE name=?1 AND id<>?2")?
                .exists(params![next.name, next.id])?,
            "A group with that name already exists."
        );
        let sql = if previous.is_some() {
            "UPDATE groups SET name=?2,parent_id=?3,color=?4 WHERE id=?1"
        } else {
            "INSERT INTO groups (id,name,parent_id,color) VALUES (?1,?2,?3,?4)"
        };
        ensure!(
            tx.execute(sql, params![next.id, next.name, next.parent_id, next.color])? == 1,
            "Group was not saved."
        );
        sync::record_group_upsert(&tx, &next)?;
        tx.commit()?;
        Ok(next)
    }

    pub fn delete_empty_group_reviewed(&self, previous: &Group) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        reviewed(&tx, previous)?;
        let count = tx.execute(
            "DELETE FROM groups WHERE id=?1
            AND NOT EXISTS(SELECT 1 FROM groups WHERE parent_id=?1)
            AND NOT EXISTS(SELECT 1 FROM servers WHERE group_id=?1)",
            [&previous.id],
        )?;
        ensure!(count == 1, "Move all servers and child groups out first.");
        sync::record_local_delete(&tx, SyncEntityKind::Group, &previous.id)?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod import_tests {
    use super::*;

    #[test]
    fn group_import_rolls_back_earlier_insert_and_outbox_when_child_fails() {
        let root = tempfile::tempdir().unwrap();
        let db =
            Database::new_isolated_at(root.path().canonicalize().unwrap().join("dest.db")).unwrap();
        // Synthetic destination failure after both group rows have been
        // attempted and after the parent's journal entry was inserted.
        db.conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER abort_child_group_sync BEFORE INSERT ON sync_outbox
             WHEN json_extract(NEW.payload,'$.name')='Synthetic child'
             BEGIN SELECT RAISE(ABORT, 'synthetic fixture'); END;",
            )
            .unwrap();
        let rows = [
            GroupImportRow {
                name: "Synthetic parent".into(),
                parent: None,
                color: "#123456".into(),
            },
            GroupImportRow {
                name: "Synthetic child".into(),
                parent: Some(0),
                color: "#112233".into(),
            },
        ];
        assert!(db.import_reviewed_groups(&rows).is_err());
        assert!(db.group_list().unwrap().is_empty());
        let conn = db.conn.lock().unwrap();
        for table in ["sync_outbox", "sync_entity_state"] {
            assert_eq!(
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                    .get::<_, u32>(0))
                    .unwrap(),
                0
            );
        }
    }
}
