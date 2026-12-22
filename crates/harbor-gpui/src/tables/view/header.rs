use super::*;

impl TableView {
    fn table_actions(&self, cx: &Context<Self>) -> impl IntoElement {
        let transfers = !self.spec.view;
        let owner = cx.weak_entity();
        action_icon(
            "table-more",
            if transfers {
                "Import, export and SQL actions"
            } else {
                "Generate SQL"
            },
            IconName::Ellipsis,
        )
        .disabled(self.locked())
        .dropdown_menu(move |menu, _, cx| {
            let mut menu =
                crate::components::action_menu(menu).accessibility_label("Table actions");
            let Some(view) = owner.upgrade() else {
                return menu;
            };
            let blocked = view.read(cx).blocked();
            if view.read(cx).dirty() {
                let table = owner.clone();
                menu = menu
                    .item(
                        PopupMenuItem::new("Review changes")
                            .icon(IconName::FileDiff)
                            .on_click(move |_, w, cx| {
                                let _ = table.update(cx, |this, cx| this.review(w, cx));
                            }),
                    )
                    .separator();
            }
            if transfers {
                let caps = view.read(cx).connection.info.engine.capabilities();
                for (label, icon, import, ext) in [
                    ("Import CSV…", IconName::Upload, true, "csv"),
                    ("Export CSV…", IconName::FileSpreadsheet, false, "csv"),
                    ("Export JSON…", IconName::FileBraces, false, "json"),
                    ("Export SQL inserts…", IconName::FileCode, false, "sql"),
                ] {
                    let table = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .icon(icon)
                            .disabled(
                                blocked
                                    || (import
                                        && (!caps.table_import
                                            || view.read(cx).connection.session.read_only()))
                                    || (!import && !caps.table_export),
                            )
                            .on_click(move |_, w, cx| {
                                let _ = table.update(cx, |this, cx| {
                                    this.choose_transfer(import, ext, w, cx)
                                });
                            }),
                    );
                }
                menu = menu.separator();
            }
            for (label, insert) in [("Generate SELECT", false), ("Generate INSERT", true)] {
                if insert && view.read(cx).spec.view {
                    continue;
                }
                let table = owner.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(IconName::SquareTerminal)
                        .on_click(move |_, _, cx| {
                            let _ = table.update(cx, |this, cx| this.generate(insert, cx));
                        }),
                );
            }
            menu
        })
    }

    pub(super) fn table_header(&self, cx: &Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        let ddl = self.spec.ddl;
        let structure = self.schema.is_some();
        let data = !ddl && !structure;
        let show_more = self.metadata.is_some();
        let mode = |id, label: &'static str, icon, active| {
            action_icon(id, label, icon)
                .selected(active)
                .disabled(blocked)
                .when(active, |b| {
                    b.bg(cx.theme().tab_active)
                        .text_color(cx.theme().link)
                        .shadow_xs()
                })
        };
        row()
            .id("table-header")
            .h(px(48.))
            .overflow_x_scroll()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(80.))
                    .gap_1()
                    .child(
                        Icon::new(IconName::Table2)
                            .small()
                            .text_color(cx.theme().link),
                    )
                    .child(
                        hint(cx, self.spec.qualifier().to_owned())
                            .max_w(relative(0.35))
                            .truncate(),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .xsmall()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .child(self.spec.table.clone()),
                    )
                    .when_some(self.busy, |bar, text| bar.child(hint(cx, text).flex_none())),
            )
            .child(
                action_icon(
                    "record-view",
                    "Record view",
                    if self.dock_right {
                        IconName::PanelLeft
                    } else {
                        IconName::PanelRight
                    },
                )
                .selected(self.record.open)
                .disabled(!data || self.locked() || self.grid.is_none())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_record(cx))),
            )
            .when(data, |bar| {
                bar.when(self.connection.can_edit_rows(&self.spec), |b| {
                    b.child(self.row_actions(cx))
                })
                .child(
                    action_icon("refresh", "Refresh table", IconName::RefreshCw)
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| this.refresh(w, cx))),
                )
            })
            .when(show_more, |bar| bar.child(self.table_actions(cx)))
            .when(data || show_more, |bar| {
                bar.child(div().w(px(1.)).h(px(16.)).bg(cx.theme().border))
            })
            .child(
                h_flex()
                    .flex_none()
                    .p(px(2.))
                    .rounded(px(11.))
                    .bg(cx.theme().foreground.opacity(0.065))
                    .child(mode("data", "Table data", IconName::Table2, data).on_click(
                        cx.listener(move |this, _, w, cx| {
                            if !data {
                                this.show_data(w, cx)
                            }
                        }),
                    ))
                    .child(
                        mode("structure", "Structure", IconName::ListTree, structure).on_click(
                            cx.listener(move |this, _, w, cx| {
                                if !structure {
                                    this.show_structure(w, cx)
                                }
                            }),
                        ),
                    )
                    .child(
                        mode("ddl", "Table definition (DDL)", IconName::FileCode, ddl).on_click(
                            cx.listener(move |this, _, w, cx| {
                                if !ddl {
                                    this.show_ddl(w, cx)
                                }
                            }),
                        ),
                    ),
            )
    }
}
