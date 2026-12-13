use super::*;

#[derive(Default)]
pub(in crate::tables) struct Changes {
    // Row indices are stable while pending edits lock sorting, filtering and paging.
    pub(super) rows: BTreeMap<usize, RowChange>,
    pub(super) inserts: Vec<InsertRow>,
}

pub(super) fn identity(data: &QueryResults, row: usize) -> Option<RowIdentity> {
    let keys = data.row_keys.get(row)?;
    let version = data.row_versions.get(row)?;
    if keys.is_empty() || keys.len() != data.primary_key_columns.len() || version.is_empty() {
        return None;
    }
    Some(RowIdentity {
        keys: keys.clone(),
        version: version.clone(),
    })
}

impl Changes {
    pub(in crate::tables) fn count(&self) -> usize {
        self.rows.len() + self.inserts.len()
    }

    pub(super) fn edit(
        &mut self,
        r: usize,
        id: RowIdentity,
        update: CellUpdate,
        original: Option<&str>,
    ) {
        let change = self.rows.entry(r).or_insert_with(|| RowChange {
            keys: id.keys,
            version: id.version,
            delete: false,
            updates: vec![],
        });
        if change.delete {
            return;
        }
        change.updates.retain(|u| u.column != update.column);
        if update.value.as_deref() != original {
            change.updates.push(update);
        }
        if change.updates.is_empty() {
            self.rows.remove(&r);
        }
    }

    pub(super) fn toggle(&mut self, r: usize, id: RowIdentity) {
        let change = self.rows.entry(r).or_insert_with(|| RowChange {
            keys: id.keys,
            version: id.version,
            delete: false,
            updates: vec![],
        });
        change.delete = !change.delete;
        if !change.delete && change.updates.is_empty() {
            self.rows.remove(&r);
        }
    }

    pub(super) fn update(&self, r: usize, name: &str) -> Option<&CellUpdate> {
        self.rows.get(&r)?.updates.iter().find(|u| u.column == name)
    }
}
