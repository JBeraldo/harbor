mod insert;
mod record;
mod review;
mod state;
mod view;
use super::*;
use crate::console::{CloseInspector, EditInspector, Inspector};
use crate::grid::GridEditor;
use harbor_core::{
    database::{CellUpdate, ChangePreview, RowChange, TableChangeRequest},
    table::{
        metadata::ColumnInfo,
        row_ops::{self, CellRequest, InsertRow, RowIdentity},
    },
};
use insert::InsertForm;
pub(super) use record::Record;
pub(super) use state::Changes;
use state::identity;

pub(super) struct Inspection {
    view: Entity<Inspector>,
    row: usize,
    col: usize,
    original: Option<String>,
    editable: bool,
}

enum EditOrigin {
    Grid,
    Record,
    Inspector,
}

pub(super) struct CellForm {
    r: usize,
    c: usize,
    input: Entity<TextareaState>,
    json: bool,
    nullable: bool,
    inline: bool,
    record: bool,
    untouched_null: bool,
}

pub(super) enum ChangePanel {
    Cell(CellForm),
    Insert(InsertForm),
    Review(TableChangeRequest, Vec<ChangePreview>),
}

impl TableView {
    fn editable(&self, r: usize, c: usize) -> bool {
        if self.recovered.is_some() || !self.connection.can_edit_rows(&self.spec) {
            return false;
        }
        let Some(data) = &self.data else { return false };
        let Some(name) = data.columns.get(c) else {
            return false;
        };
        crate::grid::row_identity(data, r)
            && !data.binary_columns[c]
            && !data.primary_key_columns.contains(name)
            && !self.changes.rows.get(&r).is_some_and(|row| row.delete)
            && self
                .column(name)
                .is_some_and(|col| !row_ops::generated(col))
    }

    fn column(&self, name: &str) -> Option<&ColumnInfo> {
        self.metadata
            .as_ref()?
            .columns
            .iter()
            .find(|col| col.name == name)
    }

    fn sync_changes(&mut self, cx: &mut Context<Self>) {
        self.close_editor(cx);
        self.inspection = None;
        self.error.clear();
        if let Some(grid) = &self.grid {
            grid.update(cx, |grid, cx| {
                grid.set_changes(
                    self.changes.rows.values().cloned().collect(),
                    !self.changes.inserts.is_empty(),
                    cx,
                )
            });
        }
        cx.emit(Event::RowDraftChanged);
        self.changed(cx);
    }

    pub(super) fn stage(
        &mut self,
        r: usize,
        c: usize,
        value: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.editable(r, c) || self.busy() {
            return;
        }
        let Some(data) = &self.data else { return };
        let Some(id) = identity(data, r) else { return };
        let column = data.columns[c].clone();
        if value.is_none() && !self.column(&column).is_some_and(|col| col.nullable) {
            return;
        }
        let original = if data.truncated_cells[r][c] {
            let Some(inspection) = self
                .inspection
                .as_ref()
                .filter(|i| i.row == r && i.col == c && i.editable)
            else {
                return;
            };
            inspection.original.as_deref()
        } else {
            (!data.null_cells[r][c]).then(|| data.rows[r][c].as_str())
        };
        self.changes
            .edit(r, id, CellUpdate { column, value }, original);
        self.sync_changes(cx);
    }

    pub(super) fn revert(&mut self, r: usize, c: usize, cx: &mut Context<Self>) {
        if !self.editable(r, c) {
            return;
        }
        if let (Some(d), Some(change)) = (&self.data, self.changes.rows.get_mut(&r)) {
            change.updates.retain(|u| u.column != d.columns[c]);
            if change.updates.is_empty() {
                self.changes.rows.remove(&r);
            }
            self.sync_changes(cx);
        }
    }

    pub(super) fn toggle_delete(&mut self, rows: &[usize], cx: &mut Context<Self>) {
        if self.locked() || !self.connection.can_edit_rows(&self.spec) {
            return;
        }
        let Some(data) = &self.data else { return };
        for &r in rows {
            if let Some(id) = identity(data, r) {
                self.changes.toggle(r, id);
            }
        }
        if let Some(grid) = &self.grid {
            grid.update(cx, |grid, cx| grid.clear_selection(cx));
        }
        self.sync_changes(cx);
    }

    pub(super) fn inspect(
        &mut self,
        r: usize,
        c: usize,
        explicit: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspection = None;
        cx.notify();
        let Some(d) = &self.data else { return };
        if d.binary_columns[c] {
            return;
        }
        let column = d.columns[c].clone();
        let json = d.json_columns[c]
            || self
                .column(&column)
                .is_some_and(|col| col.column_type.eq_ignore_ascii_case("json"));
        let value = (!d.null_cells[r][c]).then(|| d.rows[r][c].clone());
        let current = self
            .changes
            .update(r, &column)
            .map_or(value.as_deref(), |u| u.value.as_deref());
        let truncated = d.truncated_cells[r][c];
        if !explicit
            && !json
            && !current.is_some_and(|s| {
                s.trim_start().starts_with(['{', '['])
                    && (truncated || serde_json::from_str::<serde_json::Value>(s).is_ok())
            })
        {
            return;
        }
        if truncated && let Some(source) = identity(d, r) {
            let request = CellRequest {
                database: self.spec.database.clone(),
                schema: self.spec.schema.clone(),
                table: self.spec.table.clone(),
                primary_key_columns: d.primary_key_columns.clone(),
                source,
                column,
            };
            let session = self.connection.session.clone();
            self.run(
                "Loading full value…",
                w,
                cx,
                move || session.full_cell(&request),
                move |this, full, w, cx| {
                    this.open_inspection((r, c), full.value, json || full.json, false, w, cx)
                },
            );
        } else {
            self.open_inspection((r, c), value, json, truncated, w, cx);
        }
    }

    fn open_inspection(
        &mut self,
        (row, col): (usize, usize),
        original: Option<String>,
        json: bool,
        truncated: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = &self.data else { return };
        let name = data.columns[col].clone();
        let value = self
            .changes
            .update(row, &name)
            .map_or_else(|| original.clone(), |u| u.value.clone());
        let json = json
            || value.as_deref().is_some_and(|s| {
                s.trim_start().starts_with(['{', '['])
                    && serde_json::from_str::<serde_json::Value>(s).is_ok()
            });
        let editable = (json || self.record.open) && !truncated && self.editable(row, col);
        let view = cx.new(|cx| Inspector::new(name, value, json, truncated, w, cx));
        view.update(cx, |view, _| view.set_editable(editable));
        cx.subscribe_in(&view, w, move |this, _, _: &EditInspector, w, cx| {
            this.start_cell(row, col, EditOrigin::Inspector, w, cx);
        })
        .detach();
        cx.subscribe(&view, |this, _, _: &CloseInspector, cx| {
            this.inspection = None;
            cx.notify();
        })
        .detach();
        self.inspection = Some(Inspection {
            view,
            row,
            col,
            original,
            editable,
        });
    }

    pub(super) fn inspector_view(
        &self,
        inspection: &Inspection,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        v_flex()
            .w(px(350.))
            .h_full()
            .min_w(px(180.))
            .bg(cx.theme().title_bar)
            .child(div().flex_1().min_h_0().child(inspection.view.clone()))
    }

    pub(super) fn edit_cell(&mut self, r: usize, c: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.start_cell(r, c, EditOrigin::Grid, w, cx);
    }

    fn start_cell(
        &mut self,
        r: usize,
        c: usize,
        origin: EditOrigin,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() || !self.editable(r, c) {
            return;
        }
        let Some(d) = &self.data else { return };
        let inspected = matches!(origin, EditOrigin::Inspector);
        let record = self.record.open && !matches!(origin, EditOrigin::Grid);
        if d.truncated_cells[r][c] && !inspected {
            return;
        }
        let name = &d.columns[c];
        let original = if inspected {
            self.inspection.as_ref().and_then(|i| i.original.clone())
        } else {
            (!d.null_cells[r][c]).then(|| d.rows[r][c].clone())
        };
        let value = self
            .changes
            .update(r, name)
            .map_or(original, |u| u.value.clone());
        let untouched_null = value.is_none();
        let value = value.unwrap_or_default();
        let json = ((inspected || record) && crate::console::json_container(&value))
            || d.json_columns[c]
            || self
                .column(name)
                .is_some_and(|col| col.column_type.eq_ignore_ascii_case("json"));
        let inline = !record && !json && !value.contains(['\n', '\r']);
        let nullable = self.column(name).is_some_and(|col| col.nullable);
        let input = cx.new(|cx| {
            let input = TextareaState::new(w, cx);
            let input = if inline { input.rows(1) } else { input };
            input
                .default_value(value)
                .placeholder(if untouched_null { "NULL" } else { "" })
                .submit_on_enter(inline)
        });
        cx.subscribe(&input, move |this, input, event, cx| {
            let Some(ChangePanel::Cell(form)) = &mut this.panel else {
                return;
            };
            if form.input != input {
                return;
            }
            match event {
                InputEvent::Change => form.untouched_null = false,
                InputEvent::PressEnter { secondary, .. } if inline || *secondary => {
                    this.commit_cell(cx)
                }
                InputEvent::Blur if inline => this.commit_cell(cx),
                _ => {}
            }
        })
        .detach();
        if inline && let Some(grid) = &self.grid {
            grid.update(cx, |grid, cx| {
                grid.set_editor(Some(GridEditor::Cell(r, c, input.clone())), cx)
            });
        }
        input.update(cx, |input, cx| {
            input.focus(w, cx);
            if inline {
                input.select_all(w, cx);
            }
        });
        self.panel = Some(ChangePanel::Cell(CellForm {
            r,
            c,
            input,
            json,
            nullable,
            inline,
            record,
            untouched_null,
        }));
        self.changed(cx);
    }

    pub(super) fn commit_cell(&mut self, cx: &mut Context<Self>) {
        let Some(ChangePanel::Cell(form)) = &self.panel else {
            return;
        };
        if form.untouched_null && form.input.read(cx).value().is_empty() {
            self.cancel_editor(cx);
            return;
        }
        let value = form.input.read(cx).value().to_string();
        if form.json
            && let Err(error) = serde_json::from_str::<serde_json::Value>(&value)
        {
            self.error = format!("Invalid JSON · {error}");
            cx.notify();
            return;
        }
        self.stage(form.r, form.c, Some(value), cx);
    }

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        if self.inline_editor()
            && let Some(grid) = &self.grid
        {
            grid.update(cx, |grid, cx| grid.set_editor(None, cx));
        }
        self.panel = None;
    }

    pub(super) fn inline_editor(&self) -> bool {
        matches!(
            &self.panel,
            Some(ChangePanel::Insert(_)) | Some(ChangePanel::Cell(CellForm { inline: true, .. }))
        )
    }

    pub(super) fn cancel_editor(&mut self, cx: &mut Context<Self>) {
        self.error.clear();
        self.close_editor(cx);
        self.changed(cx);
    }

    pub(super) fn move_field(&mut self, back: bool, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(ChangePanel::Cell(form)) = &self.panel {
            let (row, col) = (form.r, form.c);
            self.commit_cell(cx);
            if let Some(grid) = &self.grid
                && let Some(next) =
                    grid.update(cx, |grid, cx| grid.adjacent_cell(row, col, back, cx))
            {
                self.edit_cell(row, next, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        self.move_insert_field(back, w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harbor_core::database::SqlValue;
    fn id() -> RowIdentity {
        RowIdentity {
            keys: vec![SqlValue::Int("7".into()), SqlValue::UInt("8".into())],
            version: "v1".into(),
        }
    }
    fn change(value: Option<&str>) -> CellUpdate {
        CellUpdate {
            column: "note".into(),
            value: value.map(str::to_owned),
        }
    }
    #[test]
    fn deletion_retains_updates_and_reverting_drops_empty_changes() {
        let mut changes = Changes::default();
        changes.edit(0, id(), change(Some("")), None);
        changes.toggle(0, id());
        changes.edit(0, id(), change(Some("ignored")), None);
        changes.toggle(0, id());
        assert_eq!(changes.rows[&0].updates[0].value.as_deref(), Some(""));
        changes.edit(0, id(), change(None), None);
        assert_eq!(changes.count(), 0);
    }
}
