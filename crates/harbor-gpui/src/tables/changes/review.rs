use super::*;

impl TableView {
    pub(super) fn review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.locked() || !self.dirty() {
            return;
        }
        let Some(d) = &self.data else { return };
        let request = TableChangeRequest {
            database: self.spec.database.clone(),
            table: self.spec.table.clone(),
            primary_key_columns: d.primary_key_columns.clone(),
            changes: self.changes.rows.values().cloned().collect(),
            inserts: self.changes.inserts.clone(),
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
        let Some(ChangePanel::Review(request, _)) = &self.panel else {
            return;
        };
        let session = self.connection.session.clone();
        let request = request.clone();
        self.run(
            "Applying changes…",
            w,
            cx,
            move || session.apply_changes(&request),
            |this, count, w, cx| {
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
