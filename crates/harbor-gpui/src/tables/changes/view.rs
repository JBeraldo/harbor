use super::*;

impl TableView {
    pub(in crate::tables) fn row_actions(&self, cx: &Context<Self>) -> gpui::Div {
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

    pub(in crate::tables) fn changes_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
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

    pub(in crate::tables) fn panel_view(
        &self,
        panel: &ChangePanel,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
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
