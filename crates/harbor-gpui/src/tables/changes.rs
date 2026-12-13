use super::*;
use crate::console::{CloseInspector, EditInspector, Inspector};
use crate::grid::GridEditor;
use gpui::Focusable;
use harbor_core::{
    database::{CellUpdate, ChangePreview, RowChange, TableChangeRequest},
    table::{
        metadata::ColumnInfo,
        row_ops::{self, CellRequest, InsertRow, RowIdentity},
    },
};

#[derive(Default)]
pub(super) struct Changes {
    // Row indices are stable while pending edits lock sorting, filtering and paging.
    rows: BTreeMap<usize, RowChange>,
    inserts: Vec<InsertRow>,
}

fn identity(data: &QueryResults, row: usize) -> Option<RowIdentity> {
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
    pub(super) fn count(&self) -> usize {
        self.rows.len() + self.inserts.len()
    }

    fn edit(&mut self, r: usize, id: RowIdentity, update: CellUpdate, original: Option<&str>) {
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

    fn toggle(&mut self, r: usize, id: RowIdentity) {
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

    fn update(&self, r: usize, name: &str) -> Option<&CellUpdate> {
        self.rows.get(&r)?.updates.iter().find(|u| u.column == name)
    }
}

pub(super) struct Inspection {
    view: Entity<Inspector>,
    row: usize,
    col: usize,
    original: Option<String>,
    editable: bool,
}

pub(super) struct CellForm {
    r: usize,
    c: usize,
    input: Entity<TextareaState>,
    json: bool,
    nullable: bool,
    inline: bool,
    untouched_null: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Copy,
    Default,
    Null,
    Value,
}
impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy saved value",
            Self::Default => "Default",
            Self::Null => "NULL",
            Self::Value => "Value",
        }
    }
}

struct Field {
    column: ColumnInfo,
    modes: Vec<Mode>,
    mode: Mode,
    input: Entity<TextareaState>,
}

pub(super) struct InsertForm {
    index: Option<usize>,
    source: Option<RowIdentity>,
    fields: Vec<Field>,
}

pub(super) enum ChangePanel {
    Cell(CellForm),
    Insert(InsertForm),
    Delete(Vec<usize>),
    Review(TableChangeRequest, Vec<ChangePreview>),
}

fn modes(col: &ColumnInfo, duplicate: bool, primary: bool) -> Vec<Mode> {
    let auto = col.extra.to_ascii_lowercase().contains("auto_increment");
    let mut modes = vec![];
    if duplicate && !auto && !primary {
        modes.push(Mode::Copy);
    }
    if auto || col.nullable || col.default_value.is_some() {
        modes.push(Mode::Default);
    }
    if col.nullable {
        modes.push(Mode::Null);
    }
    modes.push(Mode::Value);
    modes
}

impl TableView {
    fn editable(&self, r: usize, c: usize) -> bool {
        let Some(data) = &self.data else { return false };
        let Some(name) = data.columns.get(c) else {
            return false;
        };
        identity(data, r).is_some()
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
                move || row_ops::full_cell(&mut session.lock_connection()?.conn, &request),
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
        let editable = json && !truncated && self.editable(row, col);
        let view = cx.new(|cx| Inspector::new(name, value, json, truncated, w, cx));
        view.update(cx, |view, _| view.set_editable(editable));
        cx.subscribe_in(&view, w, move |this, _, _: &EditInspector, w, cx| {
            this.edit_cell(row, col, true, w, cx);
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

    pub(super) fn edit_cell(
        &mut self,
        r: usize,
        c: usize,
        json: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() || !self.editable(r, c) {
            return;
        }
        let Some(d) = &self.data else { return };
        if d.truncated_cells[r][c] && !json {
            return;
        }
        let name = &d.columns[c];
        let original = if json {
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
        let json = json
            || d.json_columns[c]
            || self
                .column(name)
                .is_some_and(|col| col.column_type.eq_ignore_ascii_case("json"));
        let inline = !json && !value.contains(['\n', '\r']);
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

    pub(super) fn insert(
        &mut self,
        source_row: Option<usize>,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() {
            return;
        }
        let (Some(data), Some(meta)) = (&self.data, &self.metadata) else {
            return;
        };
        let initial = index.and_then(|i| self.changes.inserts.get(i));
        let source = if let Some(r) = source_row {
            if self.changes.rows.get(&r).is_some_and(|row| row.delete) {
                return;
            }
            let Some(id) = identity(data, r) else { return };
            Some(id)
        } else {
            initial.and_then(|i| i.source.clone())
        };
        let fields = meta
            .columns
            .iter()
            .filter(|col| !row_ops::generated(col))
            .map(|col| {
                let modes = modes(
                    col,
                    source.is_some(),
                    data.primary_key_columns.contains(&col.name),
                );
                let provided = initial.and_then(|i| i.values.iter().find(|v| v.column == col.name));
                let mode = if let Some(v) = provided {
                    if v.value.is_some() {
                        Mode::Value
                    } else {
                        Mode::Null
                    }
                } else if initial.is_some_and(|i| i.defaults.contains(&col.name)) {
                    Mode::Default
                } else {
                    modes[0]
                };
                let input = cx.new(|cx| {
                    TextareaState::new(w, cx)
                        .rows(1)
                        .submit_on_enter(true)
                        .placeholder(if mode == Mode::Value {
                            ""
                        } else {
                            mode.label()
                        })
                        .default_value(provided.and_then(|v| v.value.clone()).unwrap_or_default())
                });
                Field {
                    column: col.clone(),
                    modes,
                    mode,
                    input,
                }
            })
            .collect();
        let form = InsertForm {
            index,
            source,
            fields,
        };
        for (i, field) in form.fields.iter().enumerate() {
            cx.subscribe_in(&field.input, w, move |this, input, event, w, cx| {
                let Some(ChangePanel::Insert(form)) = &mut this.panel else {
                    return;
                };
                let Some(field) = form.fields.get_mut(i).filter(|f| f.input == *input) else {
                    return;
                };
                match event {
                    InputEvent::Change
                        if field.mode != Mode::Value && !input.read(cx).value().is_empty() =>
                    {
                        field.mode = Mode::Value;
                        input.update(cx, |state, cx| state.set_placeholder("", w, cx));
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.stage_insert(cx),
                    _ => {}
                }
            })
            .detach();
        }
        let first = form
            .fields
            .iter()
            .position(|f| f.mode == Mode::Value)
            .unwrap_or(0);
        self.inspection = None;
        self.selected.clear();
        self.panel = Some(ChangePanel::Insert(form));
        let owner = cx.weak_entity();
        let editor = GridEditor::Insert {
            previous_columns: Vec::new(),
            render: Box::new(move |col, cx| {
                owner
                    .upgrade()
                    .map(|v| v.read(cx).draft_cell(col, owner.clone(), cx))
                    .unwrap_or_else(div)
                    .into_any_element()
            }),
        };
        if let Some(grid) = &self.grid {
            grid.update(cx, |grid, cx| grid.set_editor(Some(editor), cx));
        }
        self.focus_field(first, w, cx);
        self.changed(cx);
    }

    fn focus_field(&self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(ChangePanel::Insert(form)) = &self.panel else {
            return;
        };
        let Some(field) = form.fields.get(i) else {
            return;
        };
        if let Some(grid) = &self.grid
            && let Some(col) = self
                .data
                .as_ref()
                .and_then(|d| d.columns.iter().position(|name| name == &field.column.name))
        {
            grid.update(cx, |grid, cx| grid.reveal_column(col, cx));
        }
        field.input.update(cx, |state, cx| {
            state.focus(w, cx);
            state.select_all(w, cx);
        });
    }

    fn draft_cell(&self, col: usize, owner: gpui::WeakEntity<Self>, cx: &App) -> gpui::Div {
        let Some(ChangePanel::Insert(form)) = &self.panel else {
            return div();
        };
        let Some(name) = self.data.as_ref().and_then(|d| d.columns.get(col)) else {
            return div();
        };
        let Some((i, field)) = form
            .fields
            .iter()
            .enumerate()
            .find(|(_, f)| &f.column.name == name)
        else {
            return hint(cx, "Generated");
        };
        let modes = field.modes.clone();
        let current = field.mode;
        h_flex()
            .size_full()
            .child(
                div().flex_1().min_w_0().child(
                    Textarea::new(&field.input)
                        .small()
                        .h(px(24.))
                        .aria_label(format!("Insert {name}")),
                ),
            )
            .when(modes.len() > 1, |v| {
                v.child(
                    Button::new(("insert-mode", i))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ChevronDown).xsmall())
                        .tooltip("Value, default or NULL")
                        .dropdown_menu(move |mut menu, _, _| {
                            for mode in modes.iter().copied() {
                                let owner = owner.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(mode.label())
                                        .checked(current == mode)
                                        .on_click(move |_, w, cx| {
                                            let _ = owner.update(cx, |this, cx| {
                                                if let Some(ChangePanel::Insert(form)) =
                                                    &mut this.panel
                                                    && let Some(field) = form.fields.get_mut(i)
                                                {
                                                    field.input.update(cx, |state, cx| {
                                                        if mode != Mode::Value {
                                                            state.set_value("", w, cx);
                                                        }
                                                        state.set_placeholder(
                                                            if mode == Mode::Value {
                                                                ""
                                                            } else {
                                                                mode.label()
                                                            },
                                                            w,
                                                            cx,
                                                        );
                                                    });
                                                    field.mode = mode;
                                                    cx.notify();
                                                }
                                            });
                                        }),
                                );
                            }
                            menu
                        }),
                )
            })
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
                self.edit_cell(row, next, false, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        if let Some(ChangePanel::Insert(form)) = &self.panel
            && !form.fields.is_empty()
        {
            let n = form.fields.len();
            let current = form
                .fields
                .iter()
                .position(|f| f.input.read(cx).focus_handle(cx).is_focused(w))
                .unwrap_or(0);
            self.focus_field(
                if back {
                    (current + n - 1) % n
                } else {
                    (current + 1) % n
                },
                w,
                cx,
            );
            cx.stop_propagation();
        }
    }

    fn stage_insert(&mut self, cx: &mut Context<Self>) {
        let Some(ChangePanel::Insert(form)) = &self.panel else {
            return;
        };
        let mut insert = InsertRow {
            values: vec![],
            defaults: vec![],
            source: form.source.clone(),
        };
        for field in &form.fields {
            let column = field.column.name.clone();
            let value = field.input.read(cx).value();
            // A rapid submit can arrive before the input's Change event.
            let mode = if value.is_empty() {
                field.mode
            } else {
                Mode::Value
            };
            match mode {
                Mode::Copy => {}
                Mode::Default => insert.defaults.push(column),
                mode => insert.values.push(CellUpdate {
                    column,
                    value: (mode == Mode::Value).then(|| value.to_string()),
                }),
            }
        }
        if let Some(i) = form.index {
            self.changes.inserts[i] = insert;
        } else {
            self.changes.inserts.push(insert);
        }
        self.sync_changes(cx);
    }

    fn review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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
                let preview = database::preview_table_changes(
                    &mut session.lock_connection()?.conn,
                    &request,
                )?;
                Ok((request, preview))
            },
            |this, (request, preview), _, _| {
                this.panel = Some(ChangePanel::Review(request, preview))
            },
        );
    }

    fn apply(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(ChangePanel::Review(request, _)) = &self.panel else {
            return;
        };
        let options = self.connection.session.options.clone();
        let request = request.clone();
        self.run(
            "Applying changes…",
            w,
            cx,
            move || database::apply_table_changes_isolated(options, &request),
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

    pub(super) fn row_actions(&self, cx: &Context<Self>) -> gpui::Div {
        if matches!(self.panel, Some(ChangePanel::Insert(_))) {
            return h_flex()
                .gap_1()
                .child(hint(cx, "New row"))
                .child(
                    action_icon("back-to-table", "Cancel (Esc)", IconName::X)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_editor(cx))),
                )
                .child(
                    action_icon("stage-row", "Stage row (Return)", IconName::Check)
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.stage_insert(cx))),
                );
        }
        let disabled = self.locked();
        let can_delete = !self.selected.is_empty()
            && self
                .data
                .as_ref()
                .is_some_and(|d| self.selected.iter().all(|&i| identity(d, i).is_some()));
        let count = self.selected.len();
        h_flex()
            .flex_none()
            .child(
                action_icon("add-row", "Insert row", IconName::Plus)
                    .disabled(disabled || self.data.is_none())
                    .on_click(cx.listener(|this, _, w, cx| this.insert(None, None, w, cx))),
            )
            .child(
                action_icon(
                    "delete-rows",
                    format!("Remove selected rows ({count})"),
                    IconName::Trash,
                )
                .disabled(disabled || !can_delete)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.panel = Some(ChangePanel::Delete(this.selected.clone()));
                    this.changed(cx);
                })),
            )
    }

    pub(super) fn changes_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let disabled = self.locked();
        v_flex()
            .flex_none()
            .child(
                row()
                    .id("change-actions")
                    .overflow_x_scroll()
                    .when_some(self.spec.sort_column.as_ref(), |v, col| {
                        v.child(hint(
                            cx,
                            format!(
                                "{col} {}",
                                if self.spec.sort_descending {
                                    "↓"
                                } else {
                                    "↑"
                                }
                            ),
                        ))
                    })
                    .when(self.dirty(), |v| {
                        v.child(hint(
                            cx,
                            format!("{} pending row change(s)", self.changes.count()),
                        ))
                        .child(
                            btn("discard", "Discard")
                                .ghost()
                                .disabled(disabled)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.changes = Changes::default();
                                    this.sync_changes(cx);
                                })),
                        )
                        .child(
                            btn("review", "Review changes")
                                .primary()
                                .disabled(disabled)
                                .on_click(cx.listener(|this, _, w, cx| this.review(w, cx))),
                        )
                    }),
            )
            .when(!self.changes.inserts.is_empty(), |v| {
                v.child(
                    v_flex()
                        .id("inserts")
                        .max_h(px(118.))
                        .overflow_y_scroll()
                        .children(self.changes.inserts.iter().enumerate().map(|(i, insert)| {
                            let fields = insert
                                .values
                                .iter()
                                .map(|v| {
                                    format!(
                                        "{} = {}",
                                        v.column,
                                        v.value.as_deref().unwrap_or("NULL")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            row()
                                .child(
                                    hint(cx, format!("New row {} · {fields}", i + 1))
                                        .flex_1()
                                        .truncate(),
                                )
                                .child(
                                    Button::new(("edit-insert", i))
                                        .small()
                                        .label("Edit row")
                                        .disabled(disabled)
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            this.insert(None, Some(i), w, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("remove-insert", i))
                                        .small()
                                        .label("Remove")
                                        .disabled(disabled)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.changes.inserts.remove(i);
                                            this.sync_changes(cx);
                                        })),
                                )
                        })),
                )
            })
    }

    pub(super) fn panel_view(&self, panel: &ChangePanel, cx: &mut Context<Self>) -> gpui::Div {
        let back = btn("back-to-table", "Back to table")
            .disabled(self.busy())
            .on_click(cx.listener(|this, _, _, cx| {
                this.error.clear();
                this.panel = None;
                this.changed(cx);
            }));
        let content = v_flex().flex_1().min_h_0().p_3().gap_3();
        match panel {
            ChangePanel::Cell(form) => {
                let (r, c) = (form.r, form.c);
                let label = if form.json { "Edit JSON" } else { "Edit cell" };
                let column = self.data.as_ref().map_or("", |d| &d.columns[c]);
                content
                    .child(format!("{label} · {column}"))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Textarea::new(&form.input).h(relative(1.)).aria_label(label)),
                    )
                    .child(
                        row()
                            .child(back)
                            .when(form.nullable, |v| {
                                v.child(btn("set-null", "Set NULL").on_click(
                                    cx.listener(move |this, _, _, cx| this.stage(r, c, None, cx)),
                                ))
                            })
                            .child(
                                btn("stage-cell", "Stage edit")
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| this.commit_cell(cx))),
                            ),
                    )
            }
            ChangePanel::Delete(rows) => {
                let rows = rows.clone();
                content
                    .child(format!(
                        "Toggle staged deletion for {} selected row(s)?",
                        rows.len()
                    ))
                    .child(hint(
                        cx,
                        "Review and apply changes to write them to the database.",
                    ))
                    .child(row().child(back).child(
                        btn("confirm-delete", "Confirm").primary().on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_delete(&rows, cx)),
                        ),
                    ))
            }
            ChangePanel::Insert(_) => unreachable!("insert is rendered in the grid"),
            ChangePanel::Review(_, preview) => content
                .child("Review generated SQL")
                .child(hint(
                    cx,
                    "Changes run in a single transaction when you apply.",
                ))
                .child(
                    v_flex()
                        .id("review-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .gap_3()
                        .children(preview.iter().map(|p| {
                            v_flex()
                                .flex_none()
                                .gap_1()
                                .child(p.sql.clone())
                                .child(hint(
                                    cx,
                                    format!("Parameters · {}", p.parameters.join(", ")),
                                ))
                        })),
                )
                .child(
                    row().child(back).child(
                        btn(
                            "apply-changes",
                            format!("Apply {} change(s)", self.changes.count()),
                        )
                        .primary()
                        .disabled(self.busy())
                        .on_click(cx.listener(|this, _, w, cx| this.apply(w, cx))),
                    ),
                ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn duplicate_only_copies_ordinary_columns() {
        let mut col = ColumnInfo {
            name: "id".into(),
            column_type: "bigint".into(),
            nullable: false,
            default_value: None,
            extra: String::new(),
        };
        assert!(modes(&col, true, false)[0] == Mode::Copy);
        assert!(modes(&col, true, true) == [Mode::Value]);
        col.extra = "auto_increment".into();
        assert!(modes(&col, true, true)[0] == Mode::Default);
    }
}
