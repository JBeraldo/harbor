use super::*;
use gpui_kit::component::button::{Button, ButtonVariants};

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.visible.len() + self.draft_rows()
    }
    fn column(&self, col: usize, _: &App) -> Column {
        let c = self.columns[col];
        Column::new(c.to_string(), self.data.columns[c].clone())
            .width(self.widths.get(&c).copied().unwrap_or(px(160.)))
            .resizable(true)
    }

    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let c = self.columns[col];
        let owner = self.owner.clone();
        h_flex()
            .id(("column", c))
            .h_full()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(self.data.columns[c].clone()),
            )
            .when_some(
                self.sort.filter(|(column, _)| *column == c),
                |header, (_, descending)| header.child(if descending { "↓" } else { "↑" }),
            )
            .when(self.sortable, |d| {
                d.cursor_pointer().on_click(move |_, _, cx| {
                    let _ = owner.update(cx, |grid, cx| {
                        if !grid.disabled {
                            cx.emit(GridEvent::Sort(c));
                        }
                    });
                })
            })
    }

    fn cell_text(&self, row: usize, col: usize, _: &App) -> String {
        self.coordinates(row, col)
            .map(|(r, c)| self.display(r, c).to_owned())
            .unwrap_or_default()
    }
    fn cell_label(&self, row: usize, col: usize, cx: &App) -> Option<SharedString> {
        Some(self.cell_text(row, col, cx).into())
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if row == 0
            && let Some(GridEditor::Insert { render, .. }) = &self.editor
        {
            return div()
                .size_full()
                .bg(cx.theme().success.opacity(0.10))
                .child(render(self.columns[col], cx))
                .into_any_element();
        }
        let Some((r, c)) = self.coordinates(row, col) else {
            return div().into_any_element();
        };
        if let Some(GridEditor::Cell(er, ec, input)) = &self.editor
            && (r, c) == (*er, *ec)
        {
            let owner = self.owner.clone();
            return div()
                .size_full()
                .on_mouse_down_out(move |_, _, cx| {
                    let _ = owner.update(cx, |_, cx| cx.emit(GridEvent::FinishEdit));
                })
                .child(
                    gpui::component::input::Textarea::new(input)
                        .appearance(false)
                        .bordered(false)
                        .small()
                        .h(px(24.))
                        .aria_label(format!("Edit {}", self.data.columns[c])),
                )
                .into_any_element();
        }
        let change = self.changes.get(&r);
        let updated = change.is_some_and(|change| {
            change
                .updates
                .iter()
                .any(|u| u.column == self.data.columns[c])
        });
        let deleted = change.is_some_and(|change| change.delete);
        let value = self.value(r, c);
        let relationships = self.owner.upgrade().map(|grid| {
            let grid = grid.read(cx);
            grid.metadata.as_ref().map_or_else(Vec::new, |meta| {
                meta.foreign_keys.iter().enumerate()
                    .filter(|(_, key)| key.columns.contains(&self.data.columns[c]))
                    .map(|(i, key)| {
                        let enabled = !grid.disabled && self.changes.is_empty() && !grid.pending_inserts
                            && !key.columns.is_empty()
                            && key.columns.len() == key.referenced_columns.len()
                            && self.data.foreign_key_values.get(r).is_some_and(|values| {
                                key.columns.iter().all(|column| matches!(values.get(column), Some(value) if !matches!(value, SqlValue::Null)))
                            });
                        (i, format!("Follow {} → {}", key.name, key.referenced_table), enabled)
                    }).collect::<Vec<_>>()
            })
        }).unwrap_or_default();
        let owner = self.owner.clone();
        let follow_owner = self.owner.clone();
        div()
            .id(("cell", c))
            .size_full()
            .flex()
            .items_center()
            .text_size(px(13.))
            .when(self.selection.rows.contains(&r), |d| {
                d.bg(cx.theme().ring.opacity(0.09))
            })
            .when(value.is_none(), |d| {
                d.italic().text_color(cx.theme().muted_foreground)
            })
            .when(updated, |d| {
                d.bg(cx.theme().success.opacity(0.15))
                    .text_color(cx.theme().success)
            })
            .when(deleted, |d| {
                d.bg(cx.theme().danger.opacity(0.15))
                    .text_color(cx.theme().danger)
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(value.unwrap_or("NULL").replace(['\n', '\r'], " ")),
            )
            .when(!relationships.is_empty(), |cell| {
                cell.children(relationships.into_iter().map(|(index, label, enabled)| {
                    let owner = follow_owner.clone();
                    Button::new(("follow-foreign-key", index))
                        .ghost()
                        .small()
                        .size(px(28.))
                        .rounded(px(9.))
                        .icon(Icon::new(IconName::ExternalLink).with_size(px(16.)))
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .disabled(!enabled)
                        .on_click(move |_, _, cx| {
                            let _ = owner.update(cx, |grid, cx| {
                                if !grid.disabled {
                                    cx.emit(GridEvent::Follow(r, index));
                                }
                            });
                        })
                }))
            })
            .context_menu(move |menu, _, cx| {
                if let Some(grid) = owner.upgrade() {
                    return grid.read(cx).menu(menu, r, c, owner.clone(), cx);
                }
                menu
            })
            .into_any_element()
    }
}

impl Grid {
    fn menu(
        &self,
        mut menu: PopupMenu,
        r: usize,
        c: usize,
        owner: WeakEntity<Self>,
        cx: &App,
    ) -> PopupMenu {
        let rows = self.table.read(cx).delegate();
        let data = &rows.data;
        let name = &data.columns[c];
        menu = copy_menu(menu, &owner, Some((r, c)), true).separator();
        let item = |label: String, event: GridEvent, enabled: bool| {
            let grid = owner.clone();
            PopupMenuItem::new(label)
                .disabled(!enabled || self.disabled)
                .on_click(move |_, _, cx| {
                    let _ = grid.update(cx, |grid, cx| {
                        if !grid.disabled {
                            cx.emit(event.clone())
                        }
                    });
                })
        };
        let keyed = row_identity(data, r);
        menu = menu.item(item(
            "View full value".into(),
            GridEvent::Inspect(r, c),
            !data.binary_columns[c] && (!data.truncated_cells[r][c] || (self.editable && keyed)),
        ));
        if self.editable {
            let change = rows.changes.get(&r);
            let deleted = change.is_some_and(|x| x.delete);
            let edit = self.can_edit(r, c, cx);
            let col = self
                .metadata
                .as_ref()
                .and_then(|m| m.columns.iter().find(|col| col.name == *name));
            let text = col.is_some_and(|col| {
                matches!(
                    col.column_type
                        .split(['(', ' '])
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                    "char" | "varchar" | "text" | "tinytext" | "mediumtext" | "longtext"
                )
            });
            menu = menu
                .item(item(
                    "Duplicate row".into(),
                    GridEvent::Duplicate(r),
                    keyed && !deleted,
                ))
                .item(item("Edit cell".into(), GridEvent::Edit(r, c), edit))
                .item(item(
                    "Set NULL".into(),
                    GridEvent::SetNull(r, c),
                    edit && rows.value(r, c).is_some() && col.is_some_and(|c| c.nullable),
                ))
                .item(item(
                    "Set empty string".into(),
                    GridEvent::SetEmpty(r, c),
                    edit && text && rows.value(r, c) != Some(""),
                ))
                .item(item(
                    "Revert cell change".into(),
                    GridEvent::Revert(r, c),
                    self.edit_identity(r, c, cx)
                        && change.is_some_and(|ch| ch.updates.iter().any(|u| u.column == *name)),
                ))
                .item(item(
                    if deleted {
                        "Undo row deletion"
                    } else {
                        "Stage row deletion"
                    }
                    .into(),
                    GridEvent::ToggleDelete(r),
                    keyed,
                ));
            if let Some(meta) = &self.metadata {
                for (i, key) in meta
                    .foreign_keys
                    .iter()
                    .enumerate()
                    .filter(|(_, key)| key.columns.contains(name))
                {
                    let can_follow = rows.changes.is_empty()
                        && !self.pending_inserts
                        && data.foreign_key_values.get(r).is_some_and(|values| {
                            key.columns.iter().all(
                                |k| matches!(values.get(k), Some(v) if !matches!(v,SqlValue::Null)),
                            )
                        });
                    menu = menu.item(item(
                        format!("Follow {} → {}", key.name, key.referenced_table),
                        GridEvent::Follow(r, i),
                        can_follow,
                    ));
                }
            }
        }
        menu.item(
            PopupMenuItem::new("Hide column")
                .disabled(rows.columns.len() <= 1 || self.disabled)
                .on_click(move |_, _, cx| {
                    let _ = owner.update(cx, |g, cx| g.layout(Some(c), cx));
                }),
        )
    }
}

fn copy_menu(
    mut menu: PopupMenu,
    owner: &WeakEntity<Grid>,
    target: Option<(usize, usize)>,
    selected: bool,
) -> PopupMenu {
    for (title, kind) in [
        ("Copy cell", CopyKind::Cell),
        ("Copy row", CopyKind::Row),
        ("Copy results", CopyKind::Results),
    ] {
        let grid = owner.clone();
        menu = menu.item(
            PopupMenuItem::new(title)
                .disabled(!selected && !matches!(kind, CopyKind::Results))
                .on_click(move |_, _, cx| {
                    let _ = grid.update(cx, |grid, cx| grid.copy(kind, target, cx));
                }),
        );
    }
    menu
}

impl Grid {
    // Editable tables place these controls alongside the WHERE expression.
    pub fn tools(&self, grid: WeakEntity<Self>, cx: &App) -> gpui::Div {
        let rows = self.table.read(cx).delegate();
        let selected = rows.selection.cell.is_some();
        let owner = grid.clone();
        let columns = action_icon("columns", "Choose visible columns", IconName::Columns3)
            .disabled(self.disabled)
            .dropdown_menu(move |mut menu, _, cx| {
                let Some(entity) = owner.upgrade() else {
                    return menu;
                };
                let rows = entity.read(cx).table.read(cx).delegate();
                for (i, name) in rows.data.columns.iter().enumerate() {
                    let grid = owner.clone();
                    let shown = rows.columns.contains(&i);
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(shown)
                            .disabled(shown && rows.columns.len() == 1)
                            .on_click(move |_, _, cx| {
                                let _ = grid.update(cx, |g, cx| g.layout(Some(i), cx));
                            }),
                    );
                }
                let grid = owner.clone();
                menu.item(
                    PopupMenuItem::new("Reset layout").on_click(move |_, _, cx| {
                        let _ = grid.update(cx, |g, cx| g.layout(None, cx));
                    }),
                )
            });
        let copy = action_icon(
            "copy-menu",
            "Copy",
            if self.copied.is_some() {
                IconName::Check
            } else {
                IconName::Copy
            },
        )
        .dropdown_menu(move |menu, _, _| copy_menu(menu, &grid, None, selected));
        let total = rows.data.rows.len();
        let count = rows.visible.len();
        h_flex()
            .gap_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .when(self.metadata.is_none() || count != total, |bar| {
                bar.child(div().flex_none().px_1().child(if count == total {
                    format!("{total} rows")
                } else {
                    format!("{count}/{total}")
                }))
            })
            .child(
                div().id("search-loaded").w(px(168.)).min_w(px(100.)).child(
                    Input::new(&self.search)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).small())
                        .aria_label("Search loaded rows")
                        .disabled(self.disabled),
                ),
            )
            .child(columns)
            .child(copy)
    }
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(self.metadata.is_none(), |v| {
                v.child(
                    h_flex()
                        .id("grid-tools")
                        .flex_none()
                        .overflow_x_scroll()
                        .px_3()
                        .py_1()
                        .child(self.tools(cx.weak_entity(), cx)),
                )
            })
            .child(
                div().flex_1().min_h_0().overflow_hidden().child(
                    DataTable::new(&self.table)
                        .small()
                        .bordered(false)
                        .stripe(true)
                        .accessibility_label("Results"),
                ),
            )
    }
}
