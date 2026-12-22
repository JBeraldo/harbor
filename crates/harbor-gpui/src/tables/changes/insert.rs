use super::*;
use gpui::Focusable;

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

pub(in crate::tables) struct InsertForm {
    pub(super) index: Option<usize>,
    source: Option<RowIdentity>,
    fields: Vec<Field>,
}

fn modes(col: &ColumnInfo, duplicate: bool, primary: bool) -> Vec<Mode> {
    let auto = row_ops::automatic(col);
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
    pub(in crate::tables) fn insert(
        &mut self,
        source_row: Option<usize>,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() || !self.connection.can_edit_rows(&self.spec) {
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
                        .accessibility_label(format!("Value mode for {name}"))
                        .dropdown_menu(move |menu, _, _| {
                            let mut menu = crate::components::choice_menu(menu)
                                .accessibility_label("Value mode");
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

    pub(super) fn move_insert_field(&self, back: bool, w: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn stage_insert(&mut self, cx: &mut Context<Self>) {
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
