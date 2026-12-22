mod header;

use super::*;
use gpui_kit::component::{Selectable, input::Editor};
use harbor_core::database::SqlValue;

impl TableView {
    fn pagination(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.data.as_ref().map_or(0, |d| d.rows.len());
        let size = self.spec.page_size as u64;
        let blocked = self.blocked() || self.filter.read(cx).value().as_ref() != self.spec.filter;
        let start = if count == 0 { 0 } else { self.offset + 1 };
        row()
            .id("page-tools")
            .test_support()
            .overflow_x_scroll()
            .child(
                action_icon("prev", "Previous page", IconName::ChevronLeft)
                    .disabled(blocked || self.offset == 0)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.load(
                            this.spec.clone(),
                            this.trail.previous(this.offset, size),
                            false,
                            w,
                            cx,
                        )
                    })),
            )
            .child(hint(
                cx,
                format!(
                    "Page {} · rows {start}–{}",
                    self.trail.index + 1,
                    self.offset + count as u64
                ),
            ))
            .child(
                action_icon("next", "Next page", IconName::ChevronRight)
                    .disabled(blocked || self.next_offset.is_none())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(offset) = this.next_offset {
                            this.load(this.spec.clone(), offset, false, w, cx);
                        }
                    })),
            )
            .child(div().flex_1())
            .child(hint(cx, "Rows per page"))
            .child(
                h_flex()
                    .flex_none()
                    .p(px(2.))
                    .rounded(px(10.))
                    .bg(cx.theme().foreground.opacity(0.065))
                    .children([50, 100, 250, 500].into_iter().map(|n| {
                        Button::new(("size", n))
                            .ghost()
                            .xsmall()
                            .w(px(36.))
                            .rounded(px(8.))
                            .label(n.to_string())
                            .disabled(blocked)
                            .selected(n == self.spec.page_size)
                            .when(n == self.spec.page_size, |b| {
                                b.bg(cx.theme().tab_active).text_color(cx.theme().link)
                            })
                            .on_click(cx.listener(move |this, _, w, cx| {
                                let mut spec = this.spec.clone();
                                spec.page_size = n;
                                this.load(spec, 0, true, w, cx);
                            }))
                    })),
            )
    }

    fn filters(&self, cx: &Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        let value = self.filter.read(cx).value();
        let changed = value.as_ref() != self.spec.filter;
        row()
            .id("table-filters")
            .overflow_x_scroll()
            .pt_0()
            .pb_2()
            .gap_1()
            .child(
                div()
                    .id("where-input")
                    .test_support()
                    .flex_1()
                    .min_w(px(112.))
                    .child(
                        Input::new(&self.filter)
                            .list(&self.filter_completions)
                            .small()
                            .prefix(Icon::new(IconName::ListFilter).small().text_color(
                                if self.spec.filter.is_empty() {
                                    cx.theme().muted_foreground
                                } else {
                                    cx.theme().link
                                },
                            ))
                            .aria_label("WHERE filter expression")
                            .disabled(blocked),
                    ),
            )
            .when(!value.is_empty() || !self.spec.filter.is_empty(), |bar| {
                bar.child(
                    action_icon("clear", "Clear filter", IconName::X)
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.filter
                                .update(cx, |state, cx| state.set_value("", w, cx));
                            this.refresh(w, cx);
                        })),
                )
            })
            .when(changed, |bar| {
                bar.child(
                    action_icon("filter", "Apply filter (Return)", IconName::ArrowRight)
                        .primary()
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| this.refresh(w, cx))),
                )
            })
            .when_some(self.grid.as_ref(), |bar, grid| {
                bar.child(grid.read(cx).tools(grid.downgrade(), cx))
            })
    }

    fn cell_filter_chips(&self, cx: &Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        h_flex().flex_wrap().gap_1().px_2().py_1().children(
            self.spec
                .cell_filters
                .iter()
                .enumerate()
                .map(|(i, filter)| {
                    use harbor_core::database::FilterOp;
                    let op = match filter.op {
                        FilterOp::Equal => "=",
                        FilterOp::NotEqual => "≠",
                        FilterOp::Contains => "contains",
                        FilterOp::IsNull => "IS NULL",
                        FilterOp::IsNotNull => "IS NOT NULL",
                    };
                    let value = match &filter.value {
                        SqlValue::Text(s) => format!(" {s:?}"),
                        SqlValue::Int(s) | SqlValue::UInt(s) | SqlValue::Double(s) => {
                            format!(" {s}")
                        }
                        _ => String::new(),
                    };
                    let label = format!("{} {op}{value}", filter.column);
                    Button::new(("remove-cell-filter", i))
                        .small()
                        .outline()
                        .child(div().max_w(px(260.)).truncate().child(label.clone()))
                        .icon(IconName::X)
                        .tooltip(format!("Remove filter · {label}"))
                        .disabled(blocked)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let mut next = this.spec.clone();
                            next.cell_filters.remove(i);
                            this.load(next, 0, true, window, cx);
                        }))
                }),
        )
    }

    fn data_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        let relation = !self.spec.equality_filters.is_empty();
        let inspector = if self.record.open {
            Some(self.record_view(cx).into_any_element())
        } else {
            self.inspection
                .as_ref()
                .map(|i| self.inspector_view(i, cx).into_any_element())
        };
        let mut area = h_flex().flex_1().min_h_0().min_w_0().items_stretch();
        let mut inspector = inspector;
        if self.dock_right {
            area = area.children(inspector.take());
        }
        area = area
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(self.grid.clone()),
            )
            .children(inspector);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(self.filters(cx))
            .when(!self.spec.cell_filters.is_empty(), |v| v.child(self.cell_filter_chips(cx)))
            .when(relation, |v| {
                let columns = self.spec.equality_filters.iter().map(|f| f.column.as_str()).collect::<Vec<_>>().join(" + ");
                v.child(row().child(hint(cx, format!("Related row · {columns}")))
                    .child(action_icon("clear-fk", "Clear related-row filter", IconName::X)
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| {
                            let mut spec = this.spec.clone();
                            spec.equality_filters.clear();
                            spec.filter = this.filter.read(cx).value().to_string();
                            this.load(spec, 0, true, w, cx);
                        }))))
            })
            .when(self.connection.can_edit_rows(&self.spec) && self.data.as_ref().is_some_and(|d| d.primary_key_columns.is_empty()), |v| {
                v.child(hint(cx, "No primary key. Existing rows are read-only. New rows can still be inserted."))
            })
            .when(self.dirty(), |v| v.child(self.pending_inserts(cx)))
            .child(area)
            .child(self.pagination(cx))
    }
}

impl Render for TableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load_initial(window, cx);
        let blocked = self.blocked();
        let ddl = self.spec.ddl;
        let mut page = v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(self.editing(), |v| {
                v.capture_action(
                    cx.listener(|this, _: &gpui::component::input::Escape, _, cx| {
                        this.cancel_editor(cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .when(self.inline_editor(), |v| {
                v.capture_action(cx.listener(
                    |this, _: &gpui::component::input::IndentInline, w, cx| {
                        this.move_field(false, w, cx)
                    },
                ))
                .capture_action(cx.listener(
                    |this, _: &gpui::component::input::OutdentInline, w, cx| {
                        this.move_field(true, w, cx)
                    },
                ))
            })
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                if let Some((start, width)) = this.record.drag {
                    if ev.pressed_button != Some(gpui::MouseButton::Left) {
                        this.record.drag = None;
                        return;
                    }
                    let delta = f32::from(ev.position.x) - start;
                    this.record.width =
                        (width + if this.dock_right { delta } else { -delta }).clamp(240., 720.);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, _| this.record.drag = None),
            )
            .child(self.table_header(cx))
            .when(self.recovered.is_some() && self.panel.is_none(), |v| {
                v.child(self.recovery_bar(cx))
            })
            .when(!self.error.is_empty(), |v| {
                v.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_color(cx.theme().danger)
                        .child(self.error.clone()),
                )
            });
        if let Some(csv) = &self.csv {
            page = page.child(self.csv_view(csv, cx));
        } else if let Some(panel) = &self.panel
            && !self.inline_editor()
            && !self.record_editor()
        {
            page = page.child(self.panel_view(panel, cx));
        } else if let Some(schema) = &self.schema {
            page = page.child(self.schema_view(schema, cx));
        } else if ddl {
            page = page.child(
                row()
                    .child(hint(
                        cx,
                        if self.spec.view {
                            "View definition"
                        } else {
                            "Table definition"
                        },
                    ))
                    .child(
                        btn("refresh-ddl", "Refresh table definition")
                            .disabled(blocked)
                            .on_click(cx.listener(|this, _, w, cx| this.show_ddl(w, cx))),
                    ),
            );
            if let Some(ddl) = &self.ddl {
                page = page.child(
                    div().flex_1().min_h_0().child(
                        Editor::new(ddl)
                            .h(relative(1.))
                            .readonly(true)
                            .aria_label("Table definition"),
                    ),
                );
            }
        } else {
            page = page.child(self.data_view(cx));
        }
        page
    }
}
