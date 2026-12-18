use super::*;

impl TableView {
    pub(in crate::tables) fn change_request(&self) -> Option<TableChangeRequest> {
        if let Some(draft) = &self.recovered {
            return Some(draft.request.clone());
        }
        if let Some(ChangePanel::Review(request, _)) = &self.panel {
            return Some(request.clone());
        }
        let data = self.data.as_ref()?;
        self.dirty().then(|| TableChangeRequest {
            database: self.spec.database.clone(),
            schema: self.spec.schema.clone(),
            table: self.spec.table.clone(),
            primary_key_columns: data.primary_key_columns.clone(),
            changes: self.changes.rows.values().cloned().collect(),
            inserts: self.changes.inserts.clone(),
        })
    }

    pub(in crate::tables) fn review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.session_busy || self.panel.is_some() || self.csv.is_some() {
            return;
        }
        let Some(request) = self.change_request() else {
            return;
        };
        let session = self.connection.session.clone();
        self.run(
            "Preparing SQL…",
            w,
            cx,
            move || {
                let preview = session.preview_changes(&request)?;
                Ok((request, preview))
            },
            |this, (request, preview), _, _| {
                this.panel = Some(ChangePanel::Review(request, preview))
            },
        );
    }

    pub(super) fn apply(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if (self.recovered.is_some() && !matches!(self.panel, Some(ChangePanel::Review(..))))
            || self.busy()
            || self.session_busy
            || self.csv.is_some()
            || !self.connection.can_edit_rows(&self.spec)
        {
            return;
        }
        match self.panel {
            Some(ChangePanel::Cell(_)) => self.commit_cell(cx),
            Some(ChangePanel::Insert(_)) => self.stage_insert(cx),
            _ => {}
        }
        // A failed validation leaves the editor open. Do not apply earlier edits alone.
        if self.editing() {
            return;
        }
        let Some(request) = self.change_request() else {
            return;
        };
        let session = self.connection.session.clone();
        self.run(
            "Applying changes…",
            w,
            cx,
            move || session.apply_changes(&request),
            |this, count, w, cx| {
                this.recovered = None;
                this.changes = Changes::default();
                this.data = None;
                this.grid = None;
                this.sync_changes(cx);
                cx.emit(Event::Message(format!("Applied {count} row change(s)")));
                this.load(this.spec.clone(), this.offset, true, w, cx);
            },
        );
    }
}
