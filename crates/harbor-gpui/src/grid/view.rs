use super::*;
use crate::components::{action_menu, choice_menu};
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
            // The table delivers selection after the click. Modifiers may already be released.
            .on_click(cx.listener(move |table, event: &gpui::ClickEvent, _, _| {
                table.delegate_mut().click = Some((r, c, event.modifiers()));
            }))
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
            .context_menu(move |menu, window, cx| {
                if let Some(grid) = owner.upgrade() {
                    return Grid::menu(&grid, menu, r, c, window, cx);
                }
                menu
            })
            .into_any_element()
    }
}

impl Grid {
    fn menu(
        grid: &Entity<Self>,
        mut menu: PopupMenu,
        r: usize,
        c: usize,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let owner = grid.downgrade();
        let this = grid.read(cx);
        let rows = this.table.read(cx).delegate();
        let data = &rows.data;
        let copy = CopyMenu {
            grid: owner.clone(),
            target: Some((r, c)),
            selected: true,
            inserts: this.insert_table.is_some(),
        };
        let multi = rows.selection.rows.contains(&r) && rows.selection.rows.len() > 1;
        menu = copy
            .rows(menu, multi)
            .accessibility_label(format!("Actions for {}", data.columns[c]));
        let filters = if this.metadata.is_some()
            && !this.disabled
            && rows.changes.is_empty()
            && !this.pending_inserts
        {
            [
                ("Equals", FilterOp::Equal),
                ("Does not equal", FilterOp::NotEqual),
                ("Contains", FilterOp::Contains),
                ("Is NULL", FilterOp::IsNull),
                ("Is not NULL", FilterOp::IsNotNull),
            ]
            .into_iter()
            .filter_map(|(title, op)| data.cell_filter(r, c, op).map(|filter| (title, filter)))
            .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if copy.inserts {
            menu = menu.submenu_with_icon(
                Some(IconName::FileCode.into()),
                "Copy as SQL",
                window,
                cx,
                move |menu, _, _| copy.sql(action_menu(menu)),
            );
        } else {
            menu = copy.sql(menu);
        }
        menu = menu.separator();
        if !filters.is_empty() {
            let target = owner.clone();
            menu = menu.submenu_with_icon(
                Some(IconName::ListFilter.into()),
                "Filter by value",
                window,
                cx,
                move |menu, _, _| {
                    let mut menu = action_menu(menu);
                    for (title, filter) in &filters {
                        let target = target.clone();
                        let filter = filter.clone();
                        menu = menu.item(PopupMenuItem::new(*title).on_click(move |_, _, cx| {
                            let _ = target
                                .update(cx, |_, cx| cx.emit(GridEvent::Filter(filter.clone())));
                        }));
                    }
                    menu
                },
            );
        }
        grid.read(cx).row_menu(menu, r, c, owner, cx)
    }

    fn row_menu(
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
        let item = |label: String, icon: IconName, event: GridEvent, enabled: bool| {
            let grid = owner.clone();
            PopupMenuItem::new(label)
                .icon(icon)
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
            IconName::Eye,
            GridEvent::Inspect(r, c),
            !data.binary_columns[c] && (!data.truncated_cells[r][c] || (self.editable && keyed)),
        ));
        if self.editable
            && let Some(meta) = &self.metadata
        {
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
                    IconName::ExternalLink,
                    GridEvent::Follow(r, i),
                    can_follow,
                ));
            }
        }
        let hide = owner.clone();
        menu = menu.item(
            PopupMenuItem::new("Hide column")
                .icon(IconName::EyeOff)
                .disabled(rows.columns.len() <= 1 || self.disabled)
                .on_click(move |_, _, cx| {
                    let _ = hide.update(cx, |g, cx| g.layout(Some(c), cx));
                }),
        );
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
                .separator()
                .item(item(
                    "Edit cell".into(),
                    IconName::Pencil,
                    GridEvent::Edit(r, c),
                    edit,
                ))
                .when(col.is_some_and(|c| c.nullable), |menu| {
                    menu.item(item(
                        "Set NULL".into(),
                        IconName::CircleSlash,
                        GridEvent::SetNull(r, c),
                        edit && rows.value(r, c).is_some(),
                    ))
                })
                .when(text, |menu| {
                    menu.item(item(
                        "Set empty string".into(),
                        IconName::Quote,
                        GridEvent::SetEmpty(r, c),
                        edit && rows.value(r, c) != Some(""),
                    ))
                })
                .when(
                    change.is_some_and(|ch| ch.updates.iter().any(|u| u.column == *name)),
                    |menu| {
                        menu.item(item(
                            "Revert cell change".into(),
                            IconName::Undo,
                            GridEvent::Revert(r, c),
                            self.edit_identity(r, c, cx),
                        ))
                    },
                )
                .separator()
                .item(item(
                    "Duplicate row".into(),
                    IconName::CopyPlus,
                    GridEvent::Duplicate(r),
                    keyed && !deleted,
                ))
                .item(if deleted {
                    item(
                        "Undo row deletion".into(),
                        IconName::Undo,
                        GridEvent::ToggleDelete(r),
                        keyed,
                    )
                } else {
                    item(
                        "Stage row deletion".into(),
                        IconName::Trash,
                        GridEvent::ToggleDelete(r),
                        keyed,
                    )
                    .danger()
                });
        }
        menu
    }
}

struct CopyMenu {
    grid: WeakEntity<Grid>,
    target: Option<(usize, usize)>,
    selected: bool,
    inserts: bool,
}

impl CopyMenu {
    fn item(&self, kind: CopyKind) -> PopupMenuItem {
        let (title, icon) = match kind {
            CopyKind::Cell => ("Copy cell", IconName::Copy),
            CopyKind::Row => ("Copy row", IconName::Rows2),
            CopyKind::Selected => ("Copy selected rows with headers", IconName::Rows3),
            CopyKind::Results => ("Copy visible results", IconName::Table2),
            CopyKind::Values => ("Copy column values as SQL", IconName::Columns3),
            CopyKind::Inserts { skip_ids: false } => ("Copy as INSERT", IconName::FileCode),
            CopyKind::Inserts { skip_ids: true } => {
                ("Copy as INSERT without automatic IDs", IconName::FileCode)
            }
        };
        let grid = self.grid.clone();
        let target = self.target;
        PopupMenuItem::new(title)
            .icon(icon)
            .disabled(!self.selected && !matches!(kind, CopyKind::Results))
            .on_click(move |_, _, cx| {
                let _ = grid.update(cx, |grid, cx| grid.copy(kind, target, cx));
            })
    }

    fn rows(&self, menu: PopupMenu, include_selection: bool) -> PopupMenu {
        action_menu(menu)
            .item(self.item(CopyKind::Cell))
            .item(self.item(CopyKind::Row))
            .when(include_selection, |menu| {
                menu.item(self.item(CopyKind::Selected))
            })
            .item(self.item(CopyKind::Results))
    }

    fn sql(&self, menu: PopupMenu) -> PopupMenu {
        menu.item(self.item(CopyKind::Values))
            .when(self.inserts, |menu| {
                menu.item(self.item(CopyKind::Inserts { skip_ids: false }))
                    .item(self.item(CopyKind::Inserts { skip_ids: true }))
            })
    }
}

impl Grid {
    // Editable tables place these controls alongside the WHERE expression.
    pub fn tools(&self, grid: WeakEntity<Self>, cx: &App) -> gpui::Div {
        let rows = self.table.read(cx).delegate();
        let owner = grid.clone();
        let columns = action_icon("columns", "Choose visible columns", IconName::Columns3)
            .disabled(self.disabled)
            .dropdown_menu(move |menu, _, cx| {
                let mut menu = choice_menu(menu).accessibility_label("Visible columns");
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
                menu.separator().item(
                    PopupMenuItem::new("Reset layout")
                        .icon(IconName::RotateCcw)
                        .on_click(move |_, _, cx| {
                            let _ = grid.update(cx, |g, cx| g.layout(None, cx));
                        }),
                )
            });
        let options = CopyMenu {
            grid,
            target: None,
            selected: rows.selection.cell.is_some(),
            inserts: self.insert_table.is_some(),
        };
        let copy = action_icon(
            "copy-menu",
            "Copy",
            if self.copied.is_some() {
                IconName::Check
            } else {
                IconName::Copy
            },
        )
        .dropdown_menu(move |menu, _, _| {
            let menu = options.rows(menu, true).accessibility_label("Copy");
            options.sql(menu.separator())
        });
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
