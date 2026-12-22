use super::*;

#[gpui_kit::test]
async fn back_and_forward_restore_table_selection_sort_and_foreign_key(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    let (handle, workspace, _) = sqlite_workspace(cx).await;
    cx.simulate_window_resize(handle, gpui::size(gpui::px(1440.), gpui::px(900.)));
    let timeout = std::time::Duration::from_secs(5);
    let orders = cx.update_window(handle,|_,w,cx|{
        workspace.update(cx,|ws,cx|{
            let session=&ws.current().connection.as_ref().unwrap().session;
            let setup=session.begin_query("setup_orders".into()).unwrap().execute(
                "INSERT INTO items VALUES (1); CREATE TABLE orders(id INTEGER PRIMARY KEY,item_id INTEGER REFERENCES items(id)); INSERT INTO orders VALUES (1,1),(2,1);"
            ).unwrap();
            assert!(setup.batch.error.is_none());
            ws.open_table(ws.active_source(),TableSpec {database:"main".into(),table:"orders".into(),..Default::default()},None,w,cx);
            let Some(Tab::Table{view,..})=ws.active_tab() else {panic!()};
            view.clone()
        })
    }).unwrap();
    cx.wait_for(handle, timeout, |_, cx| !orders.read(cx).busy())
        .await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click(("table-cell", 1u64 << 32), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click("record-view", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(orders.read(cx).selected_rows(), &[1]);
        w.click(("col-header", 0usize), cx);
    })
    .unwrap();
    cx.wait_for(handle, timeout, |_, cx| !orders.read(cx).busy())
        .await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(orders.read(cx).spec().sort_column.as_deref(), Some("id"));
        w.press(
            if cfg!(target_os = "macos") {
                "cmd-["
            } else {
                "ctrl-["
            },
            cx,
        );
    })
    .unwrap();
    cx.wait_for(handle, timeout, |_, cx| !orders.read(cx).busy())
        .await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(orders.read(cx).spec().sort_column.is_none());
        assert_eq!(orders.read(cx).selected_rows(), &[1]);
        w.click("table-forward", cx);
    })
    .unwrap();
    cx.wait_for(handle, timeout, |_, cx| !orders.read(cx).busy())
        .await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(orders.read(cx).spec().sort_column.as_deref(), Some("id"));
        w.within(("table-cell", 1usize))
            .click(("follow-foreign-key", 0usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        let Some(Tab::Table { view, .. }) = workspace.read(cx).active_tab() else {
            panic!()
        };
        assert_eq!(view.read(cx).spec().table, "items");
        assert_eq!(view.read(cx).spec().equality_filters.len(), 1);
        w.press(
            if cfg!(target_os = "macos") {
                "cmd-["
            } else {
                "ctrl-["
            },
            cx,
        );
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(
            matches!(workspace.read(cx).active_tab(),Some(Tab::Table{view,..}) if view==&orders)
        );
        assert_eq!(orders.read(cx).spec().sort_column.as_deref(), Some("id"));
        assert_eq!(orders.read(cx).selected_rows(), &[0]);
        w.press(
            if cfg!(target_os = "macos") {
                "cmd-]"
            } else {
                "ctrl-]"
            },
            cx,
        );
    })
    .unwrap();
    cx.update(|cx|assert!(matches!(workspace.read(cx).active_tab(),Some(Tab::Table{view,..}) if view.read(cx).spec().table=="items")));
}

#[gpui_kit::test]
async fn table_history_restores_pages_and_filters_and_branches(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    let (handle, workspace, items) = sqlite_workspace(cx).await;
    let timeout = std::time::Duration::from_secs(5);
    cx.simulate_window_resize(handle, gpui::size(gpui::px(1440.), gpui::px(900.)));
    cx.update_window(handle,|_,w,cx|{
        let session=&workspace.read(cx).current().connection.as_ref().unwrap().session;
        let setup=session.begin_query("many".into()).unwrap().execute(
            "WITH RECURSIVE n(id) AS (SELECT 1 UNION ALL SELECT id+1 FROM n WHERE id<105) INSERT INTO items SELECT id FROM n"
        ).unwrap();
        assert!(setup.batch.error.is_none());
        w.render_frame(cx);
        w.double_click(items,cx);
    }).unwrap();
    cx.wait_for(handle,timeout,|_,cx| matches!(workspace.read(cx).active_tab(),Some(Tab::Table{view,..}) if !view.read(cx).busy())).await;
    let table = cx.update(|cx| match workspace.read(cx).active_tab().unwrap() {
        Tab::Table { view, .. } => view.clone(),
        _ => panic!(),
    });
    for action in [
        "next",
        "select",
        "filter",
        "table-back",
        "table-forward",
        "table-back",
        "sort",
    ] {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            match action {
                "select" => w.click(("table-cell", 2u64 << 32), cx),
                "filter" => {
                    assert_eq!(table.read(cx).selected_rows(), &[2]);
                    w.within("where-input").click("input-state", cx);
                    w.input("id = 4", cx);
                    w.render_frame(cx);
                    w.press("enter", cx);
                }
                "sort" => w.click(("col-header", 0usize), cx),
                other => w.click(other, cx),
            }
        })
        .unwrap();
        cx.wait_for(handle, timeout, |_, cx| !table.read(cx).busy())
            .await;
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            match action {
                "filter" | "table-forward" => {
                    assert_eq!(table.read(cx).spec().filter, "id = 4");
                    assert!(w.try_find("clear").is_some());
                }
                "table-back" => {
                    assert!(table.read(cx).spec().filter.is_empty());
                    assert!(w.try_find("clear").is_none());
                    assert_eq!(table.read(cx).selected_rows(), &[2]);
                    assert!(w.try_find(("table-cell", 5u64 << 32)).is_none());
                    assert!(workspace.read(cx).can_navigate(true, cx));
                }
                "sort" => assert!(!workspace.read(cx).can_navigate(true, cx)),
                _ => {}
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
async fn short_pages_round_trip_through_paging_and_workspace_history(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;
    let (handle, workspace, _) = sqlite_workspace(cx).await;
    let table = cx
        .update_window(handle, |_, w, cx| {
            workspace.update(cx, |ws, cx| {
                let session = &ws.current().connection.as_ref().unwrap().session;
                let cols = (0..80)
                    .map(|i| format!(", c{i} TEXT AS (printf('%0500d',id))"))
                    .collect::<String>();
                let setup = session
                    .begin_query("wide".into())
                    .unwrap()
                    .execute(&format!(
                        "CREATE TABLE wide(id INTEGER PRIMARY KEY{cols});
                 WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<500)
                 INSERT INTO wide(id) SELECT n FROM seq"
                    ))
                    .unwrap();
                assert!(setup.batch.error.is_none());
                ws.open_table(
                    ws.active_source(),
                    TableSpec {
                        database: "main".into(),
                        table: "wide".into(),
                        page_size: 500,
                        ..Default::default()
                    },
                    None,
                    w,
                    cx,
                );
                let Some(Tab::Table { view, .. }) = ws.active_tab() else {
                    panic!()
                };
                view.clone()
            })
        })
        .unwrap();
    let mut pages = Vec::new();
    for action in [
        None,
        Some("next"),
        Some("next"),
        Some("prev"),
        Some("table-back"),
        Some("prev"),
    ] {
        if let Some(action) = action {
            cx.update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                w.click(action, cx);
            })
            .unwrap();
        }
        cx.wait_for(handle, Duration::from_secs(10), |_, cx| {
            !table.read(cx).busy()
        })
        .await;
        pages.push(cx.update(|cx| table.read(cx).loaded_ids()));
    }
    assert_eq!(pages[..3].concat(), (1..=500).collect::<Vec<_>>());
    assert_eq!(pages[3], pages[1]);
    assert_eq!(pages[4], pages[2]);
    assert_eq!(pages[5], pages[1]);
}
