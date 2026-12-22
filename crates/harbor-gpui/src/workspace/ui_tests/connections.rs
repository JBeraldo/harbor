use super::*;

#[gpui_kit::test]
async fn alter_from_explorer_restores_focus_and_validates_edits(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestAppContextExt, TestQueryExt};
    let (handle, _, id) = sqlite_workspace(cx).await;
    let previous = cx
        .update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click(id.clone(), cx);
            let previous = w.focused(cx).unwrap();
            w.right_click(id, cx);
            previous
        })
        .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        let mut menu = w.within("popup-menu");
        let command = menu.find_by_label("Alter table…");
        menu.click(command.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.wait_for(handle, std::time::Duration::from_secs(5), |w, _| {
        w.try_find_by_label("Name").is_some()
    })
    .await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("alter-review").disabled(), Some(true));
        let field = w.find_by_label("Name");
        w.within("surface")
            .click(field.path().last().unwrap().clone(), cx);
        w.input("2", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_ne!(w.find("alter-review").disabled(), Some(true));
        w.press("escape", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(!w.has_active_dialog(cx));
        assert!(previous.is_focused(w));
    })
    .unwrap();
}

#[gpui_kit::test]
async fn quick_open_selects_a_qualified_view_by_keyboard(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    let (handle, workspace, id) = sqlite_workspace(cx).await;
    let timeout = std::time::Duration::from_secs(5);
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click(id, cx);
        w.press(
            if cfg!(target_os = "macos") {
                "cmd-p"
            } else {
                "ctrl-p"
            },
            cx,
        );
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.has_active_dialog(cx));
        w.input("main.orditm", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.wait_for(handle, timeout, |_, cx| {
        matches!(
            workspace.read(cx).active_tab(),
            Some(Tab::Table { view, .. })
                if view.read(cx).spec().view && view.read(cx).spec().table == "order_items"
        )
    })
    .await;
}

#[gpui_kit::test]
async fn two_explorers_open_the_same_table_in_independent_tabs(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestAppContextExt, TestQueryExt};
    use std::time::Duration;
    let (handle, workspace, items) = sqlite_workspace(cx).await;
    let timeout = Duration::from_secs(5);
    cx.simulate_window_resize(handle, gpui::size(gpui::px(1440.), gpui::px(1000.)));
    let first = cx.update(|cx| workspace.read(cx).active_source());
    let other = sqlite_connection("other", "Other");
    cx.update_window(handle, |_, w, cx| {
        let explorer = workspace.read(cx).current().explorer.clone();
        explorer.update(cx, |_, cx| cx.emit(Event::Connect(other)));
        w.render_frame(cx);
    })
    .unwrap();
    cx.wait_for(handle, timeout, |w, _| w.find_all(items.clone()).len() == 2)
        .await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find_all_by_label("Find database, table or view").len(), 1);
        workspace
            .read(cx)
            .explorer_search
            .clone()
            .update(cx, |input, cx| input.set_value("order_items", w, cx));
        w.render_frame(cx);
        let view = gpui::SharedString::from(format!("table:{:?}", ("main", "order_items")));
        assert!(w.within(("explorer", 0usize)).find(view.clone()).visible());
        assert!(w.within(("explorer", 1usize)).find(view).visible());
        workspace
            .read(cx)
            .explorer_search
            .clone()
            .update(cx, |input, cx| input.set_value("", w, cx));
    })
    .unwrap();
    let second = cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.tabs.len(), 2);
        assert_ne!(ws.active_source(), first);
        assert_eq!(ws.current().name(), "Other");
        ws.active_source()
    });
    for (idx, source) in [first, second, first].into_iter().enumerate() {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let mut tree = w.within(("explorer", idx % 2));
            assert!(tree.find(items.clone()).visible());
            tree.double_click(items.clone(), cx);
        })
        .unwrap();
        cx.wait_for(handle, timeout, |_, cx| {
            let ws = workspace.read(cx);
            ws.active_source() == source
                && matches!(ws.active_tab(), Some(Tab::Table { .. }))
                && !ws.busy(cx)
        })
        .await;
    }
    cx.update_window(handle, |_, w, cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.tabs.len(), 4);
        let saved = ws.snapshot(false, cx);
        assert_eq!(saved.current.profile_id, "local");
        assert_eq!(saved.current.tables.len(), 1);
        assert_eq!(saved.other_sources[0].profile_id, "other");
        assert_eq!(saved.other_sources[0].tables.len(), 1);
        assert_eq!(
            saved.tab_order,
            ws.tabs.iter().map(Tab::id).collect::<Vec<_>>()
        );
        let json = serde_json::to_value(&saved).unwrap();
        assert!(json["otherSources"][0].get("tabOrder").is_none());
        let restored: Session = serde_json::from_value(json).unwrap();
        assert_eq!(restored.tab_order, saved.tab_order);
        let other_table = ws
            .tabs
            .iter()
            .find(|t| t.source() == second && matches!(t, Tab::Table { .. }))
            .unwrap()
            .id();
        w.click(gpui::SharedString::from(format!("tab-{other_table}")), cx);
        assert_eq!(workspace.read(cx).active_source(), second);
        w.render_frame(cx);
        w.within(("explorer", 0usize)).click("disconnect", cx);
    })
    .unwrap();
    cx.wait_for(handle, timeout, |_, cx| {
        workspace.read(cx).sources.len() == 1
    })
    .await;
    cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.tabs.len(), 2);
        assert!(ws.tabs.iter().all(|t| t.source() == second));
        assert!(matches!(ws.active_tab(), Some(Tab::Table { .. })));
    });
}

#[gpui_kit::test]
async fn transactions_and_recovered_sql_stay_on_their_connection(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;
    let (handle, workspace, _) = sqlite_workspace(cx).await;
    let timeout = Duration::from_secs(5);
    let first = cx.update(|cx| workspace.read(cx).active_source());
    use harbor_core::profiles::{ConnectionProfile, ProfileStore};
    let path = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(path.path().join("profiles.json"));
    store
        .save_profile(
            ConnectionProfile::sqlite("other".into(), "Other".into(), ":memory:".into()),
            None,
            false,
        )
        .unwrap();
    cx.update_window(handle, |_, w, cx| {
        workspace
            .read(cx)
            .current()
            .explorer
            .clone()
            .update(cx, |e, _| e.set_test_store(store));
        w.click("begin-transaction", cx);
    })
    .unwrap();
    cx.wait_for(handle, timeout, |_, cx| !workspace.read(cx).busy(cx))
        .await;
    cx.update_window(handle, |_, w, cx| {
        assert_eq!(workspace.read(cx).policy(first, cx).switch, Decision::Block);
        w.click("manage", cx);
    })
    .unwrap();
    cx.wait_for(handle, timeout, |w, _| {
        w.try_find("connect")
            .is_some_and(|b| b.disabled() != Some(true))
    })
    .await;
    cx.update_window(handle, |_, w, cx| w.click("connect", cx))
        .unwrap();
    cx.wait_for(handle, timeout, |_, cx| {
        workspace.read(cx).sources.len() == 2
    })
    .await;
    // The first session still needs a close warning even with the second selected.
    cx.update_window(handle, |_, w, cx| {
        workspace.update(cx, |ws, cx| {
            ws.handle(Event::CloseWindow, w, cx);
            assert!(ws.prompting);
        });
    })
    .unwrap();
    cx.simulate_prompt_answer("Cancel");
    cx.wait_for(handle, timeout, |_, cx| !workspace.read(cx).prompting)
        .await;
    let file = path.path().join("workspace.json");
    cx.update_window(handle, |_, w, cx| {
        workspace.update(cx, |ws, cx| {
            assert_eq!(ws.policy(first, cx).switch, Decision::Block);
            assert_eq!(ws.policy(ws.active_source(), cx).switch, Decision::Allow);
            ws.sources[&first]
                .explorer
                .update(cx, |_, cx| cx.emit(Event::DatabaseUnknown));
            ws.recover = true;
            for tab in &ws.tabs {
                let Tab::Sql { view, .. } = tab else { panic!() };
                let sql = format!("SELECT '{}'", ws.sources[&tab.source()].name());
                view.read(cx)
                    .editor
                    .clone()
                    .update(cx, |e, cx| e.set_value(sql, w, cx));
            }
            ws.snapshot(false, cx).write(&file).unwrap();
        });
    })
    .unwrap();
    cx.update(|cx| {
        let ws = workspace.read(cx);
        assert!(!ws.sources[&first].known);
        assert!(ws.current().known);
        assert_eq!(
            ws.current()
                .connection
                .as_ref()
                .unwrap()
                .database
                .as_deref(),
            Some("main")
        );
    });
    let snapshot = Session::load(&file).unwrap();
    let mut restored = None;
    let restored_handle = cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::from_session(None, Some(snapshot), String::new(), w, cx));
        restored = Some(view.clone());
        Root::new(view, w, cx)
    });
    let restored = restored.unwrap();
    cx.update_window(restored_handle.into(), |_, w, cx| {
        restored.update(cx, |ws, cx| {
            assert_eq!(ws.tabs.len(), 2);
            assert_eq!(ws.current().name(), "Other");
            for (i, name) in ["Local", "Other"].iter().enumerate() {
                let tab = &ws.tabs[i];
                assert_eq!(ws.sources[&tab.source()].name(), *name);
                assert_eq!(
                    ws.sql_snapshot(tab.id(), cx).unwrap(),
                    format!("SELECT '{name}'")
                );
            }
            ws.handle(Event::Connect(sqlite_connection("local", "Local")), w, cx);
        });
    })
    .unwrap();
    cx.update(|cx| {
        let ws = restored.read(cx);
        assert_eq!(ws.sources.len(), 2);
        assert_eq!(ws.current().name(), "Local");
        assert!(ws.current().connection.is_some());
        assert!(ws.sources[&ws.tabs[1].source()].connection.is_none());
    });
}
