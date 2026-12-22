use super::*;

impl TableView {
    fn change_summary(&self, cx: &App) -> gpui::Div {
        let pending = self.changes.count()
            + match &self.panel {
                Some(ChangePanel::Insert(form)) => usize::from(form.index.is_none()),
                Some(ChangePanel::Cell(form)) => {
                    usize::from(!self.changes.rows.contains_key(&form.r))
                }
                _ => 0,
            };
        let rows = if pending == 1 {
            "1 row".into()
        } else {
            format!("{pending} rows")
        };
        let deletes = self.changes.rows.values().filter(|row| row.delete).count();
        match deletes {
            0 => hint(cx, rows),
            n if n == pending => hint(cx, format!("Delete {rows}")).text_color(cx.theme().danger),
            n => hint(cx, format!("{rows} · {n} to delete")).text_color(cx.theme().danger),
        }
    }

    pub(in crate::tables) fn row_actions(&self, cx: &Context<Self>) -> gpui::Div {
        let disabled = self.locked();
        let can_delete = !self.selected.is_empty()
            && self
                .data
                .as_ref()
                .is_some_and(|d| self.selected.iter().all(|&i| identity(d, i).is_some()));
        let count = self.selected.len();
        h_flex()
            .flex_none()
            .when(
                self.editing() || (self.changes.count() > 0 && self.panel.is_none()),
                |bar| {
                    let busy = self.busy() || self.session_busy;
                    bar.child(self.change_summary(cx).mr_1())
                        .child(
                            action_icon("discard", "Discard all table changes", IconName::X)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.changes = Changes::default();
                                    this.sync_changes(cx);
                                })),
                        )
                        .child(
                            action_icon(
                                "apply-changes",
                                "Apply all changes in a separate transaction",
                                IconName::Check,
                            )
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, w, cx| this.apply(w, cx))),
                        )
                        .child(div().mx_2().w(px(1.)).h(px(16.)).bg(cx.theme().border))
                },
            )
            .child(
                action_icon("add-row", "Insert row", IconName::Plus)
                    .disabled(disabled || self.data.is_none())
                    .on_click(cx.listener(|this, _, w, cx| this.insert(None, None, w, cx))),
            )
            .child(
                action_icon(
                    "delete-rows",
                    format!("Toggle deletion for selected rows ({count})"),
                    IconName::Trash,
                )
                .disabled(disabled || !can_delete)
                .on_click(cx.listener(|this, _, _, cx| {
                    let rows = std::mem::take(&mut this.selected);
                    this.toggle_delete(&rows, cx);
                })),
            )
    }

    pub(in crate::tables) fn pending_inserts(&self, cx: &Context<Self>) -> impl IntoElement {
        let disabled = self.locked();
        v_flex()
            .flex_none()
            .id("inserts")
            .max_h(px(118.))
            .overflow_y_scroll()
            .children(self.changes.inserts.iter().enumerate().map(|(i, insert)| {
                let fields = insert
                    .values
                    .iter()
                    .map(|v| format!("{} = {}", v.column, v.value.as_deref().unwrap_or("NULL")))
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
                            .on_click(
                                cx.listener(move |this, _, w, cx| {
                                    this.insert(None, Some(i), w, cx)
                                }),
                            ),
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
            }))
    }

    pub(in crate::tables) fn panel_view(
        &self,
        panel: &ChangePanel,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let back = btn(
            "back-to-table",
            if self.record_editor() {
                "Cancel"
            } else {
                "Back to table"
            },
        )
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
                    .child(div().truncate().child(format!("{label} · {column}")))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Textarea::new(&form.input).h(relative(1.)).aria_label(label)),
                    )
                    .child(
                        row().flex_wrap()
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
            ChangePanel::Insert(_) => unreachable!("insert is rendered in the grid"),
            ChangePanel::Review(request, preview) => content
                .child("Review generated SQL")
                .child(hint(
                    cx,
                    if self.recovered.is_some() {
                        "Recovered edits may already have committed. Verify the target and existing rows before applying."
                    } else { "Apply commits separately from console transactions." },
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
                            format!("Apply {} change(s)", request.changes.len() + request.inserts.len()),
                        )
                        .primary()
                        .disabled(self.busy() || self.session_busy)
                        .on_click(cx.listener(|this, _, w, cx| this.apply(w, cx))),
                    ),
                ),
        }
    }
}
