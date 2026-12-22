use super::*;

pub(in crate::tables) struct Record {
    pub open: bool,
    pub width: f32,
    pub drag: Option<(f32, f32)>,
}

impl Default for Record {
    fn default() -> Self {
        Self {
            open: false,
            width: 340.,
            drag: None,
        }
    }
}

impl TableView {
    pub(in crate::tables) fn toggle_record(&mut self, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        self.record.open = !self.record.open;
        self.inspection = None;
        self.record.drag = None;
        if self.record.open
            && let Some(grid) = &self.grid
            && grid.read(cx).record_position(cx).0.is_none()
        {
            grid.update(cx, |grid, cx| grid.select_record(0, cx));
        }
        cx.notify();
    }

    pub(in crate::tables) fn record_editor(&self) -> bool {
        matches!(
            self.panel,
            Some(ChangePanel::Cell(CellForm { record: true, .. }))
        )
    }

    fn record_step(&self, index: usize, cx: &mut Context<Self>) {
        if !self.locked()
            && let Some(grid) = &self.grid
        {
            grid.update(cx, |grid, cx| grid.select_record(index, cx));
        }
    }

    pub(in crate::tables) fn record_view(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (current, count) = self
            .grid
            .as_ref()
            .map(|g| g.read(cx).record_position(cx))
            .unwrap_or_default();
        let index = current.map(|(_, i)| i);
        let previous = index.and_then(|i| i.checked_sub(1));
        let next = index.map_or(0, |i| i + 1);
        let title = index.map_or_else(
            || "Record".to_owned(),
            |i| format!("Record {} of {count}", i + 1),
        );
        let header = h_flex()
            .px_2()
            .py_1()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                action_icon("record-prev", "Previous record", IconName::ChevronLeft)
                    .disabled(self.locked() || previous.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(i) = previous {
                            this.record_step(i, cx)
                        }
                    })),
            )
            .child(
                action_icon("record-next", "Next record", IconName::ChevronRight)
                    .disabled(self.locked() || next >= count)
                    .on_click(cx.listener(move |this, _, _, cx| this.record_step(next, cx))),
            )
            .child(
                action_icon("record-close", "Close record view", IconName::X)
                    .disabled(self.locked())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_record(cx))),
            );
        let mut body = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(header);
        if self.record_editor()
            && let Some(panel) = &self.panel
        {
            body = body.child(self.panel_view(panel, cx));
        } else if let Some(inspection) = &self.inspection {
            body = body.child(div().flex_1().min_h_0().child(inspection.view.clone()));
        } else if let (Some((r, _)), Some(data)) = (current, &self.data) {
            body = body.child(
                v_flex()
                    .id("record-fields")
                    .overflow_y_scroll()
                    .min_h_0()
                    .flex_1()
                    .children(
                        data.columns
                            .iter()
                            .enumerate()
                            .map(|(c, name)| self.record_field(r, c, name, data, cx)),
                    ),
            );
        } else {
            body = body.child(
                hint(
                    cx,
                    if count == 0 {
                        "No matching rows"
                    } else {
                        "Select a row to inspect it"
                    },
                )
                .p_3(),
            );
        }
        let grip = div()
            .id("record-resize")
            .test_support()
            .w(px(6.))
            .h_full()
            .flex_none()
            .cursor(gpui::CursorStyle::ResizeColumn)
            .hover(|v| v.bg(cx.theme().ring.opacity(0.4)))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, _, _| {
                    this.record.drag = Some((e.position.x.into(), this.record.width));
                }),
            );
        let pane = h_flex()
            .w(px(self.record.width))
            .max_w(relative(0.65))
            .h_full()
            .flex_none()
            .bg(cx.theme().title_bar);
        if self.dock_right {
            pane.child(body).child(grip)
        } else {
            pane.child(grip).child(body)
        }
    }

    fn record_field(
        &self,
        r: usize,
        c: usize,
        name: &str,
        data: &QueryResults,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let update = self.changes.update(r, name);
        let value = update.map_or_else(
            || (!data.null_cells[r][c]).then(|| data.rows[r][c].as_str()),
            |u| u.value.as_deref(),
        );
        let ty = self
            .column(name)
            .map_or("—", |col| col.column_type.as_str());
        let preview = value.map_or_else(
            || "NULL".into(),
            |s| {
                if s.is_empty() {
                    "(empty)".into()
                } else {
                    s.chars()
                        .take(240)
                        .collect::<String>()
                        .replace(['\n', '\r'], " ")
                }
            },
        );
        let editable = self.editable(r, c);
        let truncated = data.truncated_cells[r][c];
        let json = data.json_columns[c]
            || ty.eq_ignore_ascii_case("json")
            || value.is_some_and(|s| s.trim_start().starts_with(['{', '[']));
        let locked = self.locked();
        v_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .when(update.is_some(), |v| v.bg(cx.theme().link.opacity(0.09)))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    )
                    .child(hint(cx, ty.to_owned()).max_w(relative(0.5)).truncate()),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(value.is_none(), |v| {
                                v.italic().text_color(cx.theme().muted_foreground)
                            })
                            .child(preview),
                    )
                    .child(
                        Button::new(("record-revert", c))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Undo2)
                            .tooltip("Modified · Revert field")
                            .accessibility_label(format!("Revert {name}"))
                            .disabled(locked || !editable || update.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| this.revert(r, c, cx))),
                    )
                    .child(
                        Button::new(("record-inspect", c))
                            .xsmall()
                            .ghost()
                            .icon(if json {
                                IconName::FileBraces
                            } else {
                                IconName::ExternalLink
                            })
                            .tooltip(if json {
                                "Expand JSON"
                            } else {
                                "Inspect full value"
                            })
                            .accessibility_label(format!("Inspect {name}"))
                            .disabled(locked || data.binary_columns[c])
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.inspect(r, c, true, w, cx)),
                            ),
                    )
                    .child(
                        Button::new(("record-edit", c))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Pencil)
                            .tooltip("Edit field")
                            .accessibility_label(format!("Edit {name}"))
                            .disabled(locked || !editable || truncated)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.start_cell(r, c, EditOrigin::Record, w, cx)
                            })),
                    ),
            )
    }
}
