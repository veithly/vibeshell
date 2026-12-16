//! Explicit groups-only review of a closed Tauri SQLite copy. No legacy IDs
//! leave this scanner, and applying a review never reopens the source.
use super::{check_snapshot, displayable, open_projected_snapshot};
use crate::storage::{Database, GroupImportRow, MAX_GROUP_IMPORT_ROWS};
use anyhow::{ensure, Result};
use rusqlite::types::ValueRef;
use std::{
    collections::{HashMap, HashSet},
    fs::Metadata,
    path::Path,
};

pub struct GroupImport {
    rows: Vec<GroupImportRow>,
}

impl GroupImport {
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::scan(path).map_err(|_| {
            format!("Choose an ordinary, closed Tauri database copy with at most {MAX_GROUP_IMPORT_ROWS} valid groups. Duplicate names/IDs, missing parents, cycles and invalid names or colors are not imported.")
        })
    }

    pub fn rows(&self) -> &[GroupImportRow] {
        &self.rows
    }

    /// Consumes the exact reviewed snapshot. No profile is opened or attached.
    pub fn apply(self, db: &Database) -> Result<usize, String> {
        db.import_reviewed_groups(&self.rows)
            .map_err(|error| error.to_string())
    }

    fn scan(path: &Path) -> Result<Self> {
        let before = check_snapshot(path)?;
        let source = open_projected_snapshot(path, &["groups"])?;
        let mut query =
            source.prepare("SELECT id,name,parent_id,color FROM main.groups LIMIT ?1")?;
        let mut results = query.query([MAX_GROUP_IMPORT_ROWS + 1])?;
        let mut metadata = Vec::new();
        let mut names = HashSet::new();
        let mut ids = HashSet::new();
        while let Some(row) = results.next()? {
            ensure!(metadata.len() < MAX_GROUP_IMPORT_ROWS);
            let id = row.get_ref(0)?.as_str()?;
            let name = row.get_ref(1)?.as_str()?;
            let parent = match row.get_ref(2)? {
                ValueRef::Null => None,
                value => Some(value.as_str()?),
            };
            let color = row.get_ref(3)?.as_str()?;
            // Check the SQLite cells while borrowed, before retaining strings.
            ensure!(displayable(id) && parent.is_none_or(displayable));
            ensure!(displayable(name) && name.chars().count() <= 128);
            ensure!(crate::storage::valid_group_import_color(color));
            ensure!(ids.insert(id.to_owned()) && names.insert(name.to_owned()));
            metadata.push((
                id.to_owned(),
                name.to_owned(),
                parent.map(str::to_owned),
                color.to_owned(),
            ));
        }
        let after = check_snapshot(path)?;
        ensure!(same_snapshot(&before, &after)?);
        ensure!(metadata
            .iter()
            .all(|(_, _, parent, _)| parent.as_ref().is_none_or(|id| ids.contains(id))));

        // Deterministic and bounded topological ordering. Do not resolve a
        // legacy parent through any group already present in the new profile.
        metadata.sort_unstable_by(|a, b| a.1.cmp(&b.1));
        let mut rows = Vec::with_capacity(metadata.len());
        let mut remap = HashMap::new();
        while rows.len() < metadata.len() {
            let start = rows.len();
            for (id, name, parent, color) in &metadata {
                if remap.contains_key(id) {
                    continue;
                }
                let parent = match parent {
                    Some(id) if !remap.contains_key(id) => continue,
                    Some(id) => Some(remap[id]),
                    None => None,
                };
                remap.insert(id, rows.len());
                rows.push(GroupImportRow {
                    name: name.clone(),
                    parent,
                    color: color.clone(),
                });
            }
            ensure!(rows.len() > start, "Group cycle");
        }
        Ok(Self { rows })
    }
}

fn same_snapshot(before: &Metadata, after: &Metadata) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev()
            || before.ino() != after.ino()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return Ok(false);
        }
    }
    Ok(before.len() == after.len() && before.modified()? == after.modified()?)
}

#[cfg(test)]
mod tests;
