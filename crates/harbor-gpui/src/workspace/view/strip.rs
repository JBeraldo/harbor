use super::*;
impl Workspace {
    fn tab_menu(&self, menu: PopupMenu, owner: &WeakEntity<Self>, id: &str, cx: &App) -> PopupMenu {
        let Some(index) = self.tabs.iter().position(|t| t.id() == id) else {
            return menu;
        };
        let tab = &self.tabs[index];
        let active = self.active == id;
        let busy = tab.busy(cx);
        let locked = self.prompting || self.saves.pending() || self.file_busy;
        let left = &self.tabs[..index];
        let right = &self.tabs[index + 1..];
        let left_busy = left.iter().any(|t| t.busy(cx));
        let right_busy = right.iter().any(|t| t.busy(cx));
        let others_busy = left_busy || right_busy;
        let close_target = id.to_owned();
        let close_owner = owner.clone();
        let mut menu =
            action_menu(menu).accessibility_label(format!("Actions for {}", tab.label(cx)));
        if matches!(tab, Tab::Table { .. }) {
            let target = id.to_owned();
            let split_owner = owner.clone();
            let can_split = matches!(self.active_tab(), Some(Tab::Table { .. }))
                && !active
                && self.beside.as_deref() != Some(id)
                && !self.editing(cx);
            menu = menu
                .item(
                    PopupMenuItem::new("Open beside active table")
                        .icon(IconName::Columns2)
                        .disabled(!can_split)
                        .on_click(move |_, _, cx| {
                            let _ = split_owner
                                .update(cx, |this, cx| this.select(target.clone(), true, cx));
                        }),
                )
                .separator();
        }
        menu = menu
            .item(
                PopupMenuItem::new("Close tab")
                    .icon(IconName::X)
                    .when(active, |item| item.action(Box::new(CloseTab)))
                    .disabled(locked || self.sources[&tab.source()].database_busy || busy)
                    .on_click(move |_, window, cx| {
                        let _ = close_owner.update(cx, |this, cx| {
                            this.request_close(Some(close_target.clone()), window, cx)
                        });
                    }),
            )
            .separator();
        for (label, icon, direction, unavailable) in [
            (
                "Close tabs to the left",
                IconName::PanelLeftClose,
                CloseTabs::Left,
                left.is_empty() || left_busy,
            ),
            (
                "Close tabs to the right",
                IconName::PanelRightClose,
                CloseTabs::Right,
                right.is_empty() || right_busy,
            ),
            (
                "Close other tabs",
                IconName::LayersMinus,
                CloseTabs::Others,
                self.tabs.len() == 1 || others_busy,
            ),
            (
                "Close all tabs",
                IconName::CopyX,
                CloseTabs::All,
                busy || others_busy,
            ),
        ] {
            let target = id.to_owned();
            let owner = owner.clone();
            menu = menu.item(
                PopupMenuItem::new(label)
                    .icon(icon)
                    .disabled(locked || unavailable)
                    .on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.request_close_group(&target, direction, window, cx);
                        });
                    }),
            );
        }
        menu
    }

    pub(super) fn tab_strip(&self, cx: &Context<Self>) -> impl IntoElement {
        let mut strip = h_flex()
            .id("tabs")
            .track_scroll(&self.tab_scroll)
            .gap_1()
            .min_w_0()
            .flex_1()
            .h_full()
            .overflow_x_scroll();
        for tab in &self.tabs {
            let id = tab.id().to_owned();
            let active = self.active == id;
            let beside = self.beside.as_ref() == Some(&id);
            let sql = matches!(tab, Tab::Sql { .. });
            let busy = tab.busy(cx);
            let owner = cx.weak_entity();
            let select_id = id.clone();
            let close_id = id.clone();
            let label = tab.label(cx);
            let source_label = self.source_label(tab.source());
            let accessible_label = format!("{label} · {source_label}");
            let drag = DragTab {
                id: id.clone(),
                label: label.clone(),
                workspace: cx.entity_id(),
            };
            let drop_id = id.clone();
            let content = h_flex()
                .id(SharedString::from(format!("tab-{id}")))
                .test_support()
                .h_full()
                .flex_1()
                .min_w_0()
                .gap_1()
                .px_2()
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .role(gpui::Role::Tab)
                .aria_label(accessible_label)
                .aria_selected(active || beside)
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .focus_visible(|style| style.bg(cx.theme().list_active))
                .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                .drag_over::<DragTab>(|style, _, _, cx| style.bg(cx.theme().list_hover))
                .on_drop(cx.listener(move |this, drag: &DragTab, _, cx| {
                    if drag.workspace != cx.entity_id() || this.editing(cx) {
                        return;
                    }
                    let Some(from) = this.tabs.iter().position(|tab| tab.id() == drag.id) else {
                        return;
                    };
                    let Some(to) = this.tabs.iter().position(|tab| tab.id() == drop_id) else {
                        return;
                    };
                    if from != to {
                        let tab = this.tabs.remove(from);
                        this.tabs.insert(to, tab);
                        this.schedule_save(cx);
                        cx.notify();
                    }
                }))
                .child(
                    Icon::new(if sql {
                        IconName::FileCode
                    } else {
                        IconName::Table2
                    })
                    .small()
                    .text_color(if active || beside {
                        cx.theme().link
                    } else {
                        cx.theme().muted_foreground
                    }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().line_height(px(16.)).truncate().child(label))
                        .when(self.sources.len() > 1, |v| {
                            v.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.))
                                    .line_height(px(13.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(source_label),
                            )
                        }),
                )
                .when(tab.dirty(cx), |d| {
                    d.child(div().size(px(6.)).rounded_full().bg(cx.theme().warning))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.select(select_id.clone(), false, cx);
                }))
                .context_menu(move |menu, _, cx| {
                    let Some(view) = owner.upgrade() else {
                        return menu;
                    };
                    view.read(cx).tab_menu(menu, &owner, &id, cx)
                });
            strip = strip.child(
                h_flex()
                    .h(px(34.))
                    .w(px(200.))
                    .flex_none()
                    .px_1()
                    .rounded_full()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .when(active || beside, |d| {
                        d.bg(cx.theme().tab_active)
                            .border_color(cx.theme().foreground.opacity(0.08))
                            .shadow_xs()
                    })
                    .when(!active && !beside, |d| {
                        d.hover(|d| d.bg(cx.theme().list_hover))
                    })
                    .child(content)
                    .child(
                        Button::new(SharedString::from(format!("close-{close_id}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip("Close tab")
                            .accessibility_label("Close tab")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_close(Some(close_id.clone()), window, cx)
                            })),
                    ),
            );
        }
        h_flex()
            .h(px(46.))
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .child(
                        small_icon("table-back", "Back", IconName::ChevronLeft)
                            .disabled(!self.can_navigate(false, cx))
                            .on_click(cx.listener(|this, _, w, cx| this.navigate(false, w, cx))),
                    )
                    .child(
                        small_icon("table-forward", "Forward", IconName::ChevronRight)
                            .disabled(!self.can_navigate(true, cx))
                            .on_click(cx.listener(|this, _, w, cx| this.navigate(true, w, cx))),
                    ),
            )
            .child(strip)
            .child(
                small_icon("workspace-new-console", "New SQL console", IconName::Plus).on_click(
                    cx.listener(|this, _, w, cx| {
                        this.handle(Event::NewConsole(String::new()), w, cx)
                    }),
                ),
            )
            .when(self.beside.is_some(), |d| {
                d.child(
                    tool("single", "Close split").on_click(cx.listener(|this, _, _, cx| {
                        this.beside = None;
                        cx.notify();
                    })),
                )
            })
    }
}
