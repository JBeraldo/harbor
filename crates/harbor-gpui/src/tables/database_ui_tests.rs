use super::*;
use gpui_kit::{
    TestAppContext,
    base::Root,
    test::{TestAppContextExt, TestWindowExt},
};
use harbor_core::{
    connection::{ConnectionInfo, DatabaseEngine},
    session::DatabaseSession,
};
use mysql::prelude::Queryable;
use std::time::Duration;

async fn open_table(
    cx: &mut TestAppContext,
    many: bool,
) -> (
    gpui::AnyWindowHandle,
    Entity<TableView>,
    mysql::Opts,
    String,
) {
    let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
    let mut conn = mysql::Conn::new(options.clone()).unwrap();
    let table = format!("gpui_{}", uuid::Uuid::new_v4().simple());
    conn.query_drop(format!(
        "CREATE TABLE `{table}` (id INT PRIMARY KEY, body TEXT) ENGINE=InnoDB"
    ))
    .unwrap();
    conn.query_drop(format!("INSERT INTO `{table}` VALUES (1, 'before')"))
        .unwrap();
    if many {
        let values = (2..=51)
            .map(|id| format!("({id}, '{}')", r#"{"active":true}"#))
            .collect::<Vec<_>>()
            .join(",");
        conn.query_drop(format!("INSERT INTO `{table}` VALUES {values}"))
            .unwrap();
    }
    let database = options.get_db_name().unwrap().to_owned();
    let connection = Connection {
        profile_id: "integration".into(),
        info: Arc::new(ConnectionInfo {
            profile_name: "Integration".into(),
            host: options.get_ip_or_hostname().into_owned(),
            port: options.get_tcp_port(),
            engine: DatabaseEngine::MySql,
            databases: vec![database.clone()],
            selected_database: Some(database.clone()),
        }),
        session: Arc::new(DatabaseSession::from_options(options.clone()).unwrap()),
        database: Some(database.clone()),
    };
    let (handle, view) = mount_table(cx, connection, table.clone()).await;
    (handle, view, options, table)
}

async fn mount_table(
    cx: &mut TestAppContext,
    connection: Connection,
    table: String,
) -> (gpui::AnyWindowHandle, Entity<TableView>) {
    let database = connection.database.clone().unwrap();
    cx.update(crate::init);
    let mut view = None;
    let handle = cx.add_window(|window, cx| {
        let entity = cx.new(|cx| {
            TableView::new(
                TableSpec {
                    database,
                    page_size: 50,
                    table,
                    ..Default::default()
                },
                connection,
                window,
                cx,
            )
        });
        view = Some(entity.clone());
        Root::new(entity, window, cx)
    });
    let view = view.unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        view.read(cx).data.is_some() || !view.read(cx).error.is_empty()
    })
    .await;
    (handle.into(), view)
}

async fn sqlite_items(cx: &mut TestAppContext) -> (gpui::AnyWindowHandle, Entity<TableView>) {
    use harbor_core::profiles::{ConnectionProfile, ProfileStore};
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.json"));
    let profile = ConnectionProfile::sqlite("local".into(), "Local".into(), ":memory:".into());
    store.save_profile(profile, None, false).unwrap();
    let (session, info) = DatabaseSession::connect(&store, "local", None).unwrap();
    let session = Arc::new(session);
    let setup = session
        .begin_query("setup".into())
        .unwrap()
        .execute(
            "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT);
                  INSERT INTO items VALUES (1, 'b'), (2, 'a');",
        )
        .unwrap();
    assert!(setup.batch.error.is_none(), "{:?}", setup.batch.error);
    let connection = Connection {
        profile_id: "local".into(),
        database: info.selected_database.clone(),
        info: Arc::new(info),
        session,
    };
    mount_table(cx, connection, "items".into()).await
}

#[gpui_kit::test]
async fn sqlite_copies_selected_rows_and_filters_by_cell(cx: &mut TestAppContext) {
    let (handle, view) = sqlite_items(cx).await;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("table-cell", 1usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(view.read(cx).selected, [0]);
        window.click_with_modifiers(
            ("table-cell", (1u64 << 32) | 1),
            gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
            cx,
        );
    })
    .unwrap();
    for (label, expected) in [
        ("Copy selected rows with headers", "id\tname\n1\tb\n2\ta"),
        ("Copy column values as SQL", "'b', 'a'"),
        (
            "Copy as INSERT",
            concat!(
                "INSERT INTO \"items\" (\"id\", \"name\") VALUES (1, 'b');\n",
                "INSERT INTO \"items\" (\"id\", \"name\") VALUES (2, 'a');"
            ),
        ),
        (
            "Copy as INSERT without automatic IDs",
            concat!(
                "INSERT INTO \"items\" (\"name\") VALUES ('b');\n",
                "INSERT INTO \"items\" (\"name\") VALUES ('a');"
            ),
        ),
    ] {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click("copy-menu", cx);
            w.render_frame(cx);
            let mut menu = w.within("popup-menu");
            let command = menu.find_by_label(label);
            menu.click(command.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.update(|cx| {
            let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
            assert_eq!(text, expected);
        });
    }
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.right_click(("table-cell", (1u64 << 32) | 1), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        let mut menu = w.within("popup-menu");
        let filter = menu.find_by_label("Filter by value");
        menu.hover(filter.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.within("submenu").click(0usize, cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        !view.read(cx).busy()
    })
    .await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(view.read(cx).data.as_ref().unwrap().rows, [["2", "a"]]);
        w.click(("remove-cell-filter", 0usize), cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        !view.read(cx).busy()
    })
    .await;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).data.as_ref().unwrap().rows.len(), 2);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn sqlite_cell_menu_copies_the_target_and_can_undo_staged_deletion(cx: &mut TestAppContext) {
    let (handle, view) = sqlite_items(cx).await;
    let open_menu = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.right_click(("table-cell", (1u64 << 32) | 1), cx);
        })
        .unwrap();
    };
    open_menu(cx);
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        let mut menu = w.within("popup-menu");
        let sql = menu.find_by_label("Copy as SQL");
        menu.hover(sql.path().last().unwrap().clone(), cx);
        w.press("enter", cx);
        w.press("enter", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("'a'")
        );
    })
    .unwrap();
    for (label, dirty) in [("Stage row deletion", true), ("Undo row deletion", false)] {
        open_menu(cx);
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let mut menu = w.within("popup-menu");
            let command = menu.find_by_label(label);
            assert!(command.visible());
            menu.click(command.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.update(|cx| {
            let table = view.read(cx);
            assert_eq!(table.dirty(), dirty);
            assert_eq!(table.data.as_ref().unwrap().rows.len(), 2);
        });
    }
}

#[gpui_kit::test]
async fn sqlite_browses_sorts_and_applies_inline_edits(cx: &mut TestAppContext) {
    let (handle, view) = sqlite_items(cx).await;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).error.is_empty(), "{}", view.read(cx).error);
        assert!(window.find("add-row").visible());
        assert!(window.find("table-more").visible());
        window.click(("col-header", 1usize), cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        !view.read(cx).busy()
    })
    .await;
    cx.update(|cx| {
        let table = view.read(cx);
        assert_eq!(table.spec.sort_column.as_deref(), Some("name"));
        assert_eq!(table.data.as_ref().unwrap().rows[0][1], "a");
    });
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.double_click(("table-cell", 1usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(view.read(cx).editing());
        w.input("aaa", cx);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["apply-changes"]).await;
    cx.update(|cx| assert_eq!(view.read(cx).data.as_ref().unwrap().rows[0][1], "aaa"));
    click_actions(cx, handle, &view, &["structure", "Indexes"]).await;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("schema-add").visible());
        assert!(window.try_find("Options").is_none());
    })
    .unwrap();
    click_actions(cx, handle, &view, &["ddl", "data"]).await;
}

async fn click_actions(
    cx: &mut TestAppContext,
    handle: gpui::AnyWindowHandle,
    view: &Entity<TableView>,
    actions: &[&'static str],
) {
    for &id in actions {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click(id, cx);
        })
        .unwrap();
        cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
            !view.read(cx).busy()
        })
        .await;
        cx.update(|cx| assert!(view.read(cx).error.is_empty(), "{}", view.read(cx).error));
    }
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn toolbar_discards_or_applies_an_active_cell(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    let mut db = mysql::Conn::new(options).unwrap();
    for (action, expected) in [("discard", "before"), ("apply-changes", "edited")] {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("apply-changes").is_none());
            assert!(w.try_find("discard").is_none());
            w.double_click(("table-cell", 1usize), cx);
        })
        .unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(view.read(cx).editing());
            w.input("edited", cx);
        })
        .unwrap();
        click_actions(cx, handle, &view, &[action]).await;
        cx.update(|cx| {
            let table = view.read(cx);
            assert!(!table.dirty() && table.panel.is_none());
            assert_eq!(table.data.as_ref().unwrap().rows[0][1], expected);
        });
        let value: Option<String> = db
            .query_first(format!("SELECT body FROM `{table}`"))
            .unwrap();
        assert_eq!(value.as_deref(), Some(expected));
    }
    db.query_drop(format!("DROP TABLE `{table}`")).unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn trash_only_marks_rows_until_apply(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    let mut db = mysql::Conn::new(options).unwrap();
    let count = format!("SELECT COUNT(*) FROM `{table}`");
    for (action, remaining) in [("discard", 1), ("apply-changes", 0)] {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click(("table-cell", 1usize), cx);
        })
        .unwrap();
        click_actions(cx, handle, &view, &["delete-rows"]).await;
        cx.update(|cx| {
            let table = view.read(cx);
            assert!(table.dirty() && table.panel.is_none());
        });
        assert_eq!(db.query_first::<u64, _>(&count).unwrap(), Some(1));
        click_actions(cx, handle, &view, &[action]).await;
        assert_eq!(db.query_first::<u64, _>(&count).unwrap(), Some(remaining));
    }
    db.query_drop(format!("DROP TABLE `{table}`")).unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn tab_moves_between_editable_cells(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    let mut db = mysql::Conn::new(options).unwrap();
    db.query_drop(format!("ALTER TABLE `{table}` ADD note VARCHAR(100)"))
        .unwrap();
    click_actions(cx, handle, &view, &["structure", "data"]).await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.double_click(("table-cell", 1usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.input("alpha", cx);
        w.press("tab", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(view.read(cx).dirty() && view.read(cx).editing());
        w.input("beta", cx);
        w.press("shift-tab", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.press("escape", cx);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["apply-changes"]).await;
    let row: Option<(String, String)> = db
        .query_first(format!("SELECT body,note FROM `{table}`"))
        .unwrap();
    assert_eq!(row, Some(("alpha".into(), "beta".into())));
    db.query_drop(format!("DROP TABLE `{table}`")).unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn nullable_edits_and_draft_cancellation(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    let mut db = mysql::Conn::new(options).unwrap();
    db.query_drop(format!("UPDATE `{table}` SET body=NULL"))
        .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click("refresh", cx)
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        !view.read(cx).busy()
    })
    .await;
    for changed in [false, true] {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.double_click(("table-cell", 1usize), cx);
        })
        .unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(view.read(cx).editing());
            if changed {
                w.input("x", cx);
                w.press("backspace", cx);
                w.click(("table-cell", 0usize), cx);
            } else {
                w.press("enter", cx);
            }
        })
        .unwrap();
        cx.update(|cx| {
            assert!(
                !view.read(cx).editing(),
                "blur or enter left editor open changed={changed}"
            );
            assert_eq!(view.read(cx).dirty(), changed);
        });
    }
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click("add-row", cx);
        w.render_frame(cx);
        w.input("2", cx);
        w.press("escape", cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(!view.read(cx).editing());
        assert_eq!(view.read(cx).changes.count(), 1);
    });
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click("add-row", cx);
        w.render_frame(cx);
        w.input("2", cx);
        w.press("tab", cx);
        w.input("replace with NULL", cx);
        w.click(("insert-mode", 1usize), cx);
        w.render_frame(cx);
        w.within("popup-menu").click(1usize, cx);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["apply-changes"]).await;
    let rows: Vec<(i32, Option<String>)> = db
        .query(format!("SELECT * FROM `{table}` ORDER BY id"))
        .unwrap();
    assert_eq!(rows, vec![(1, Some(String::new())), (2, None)]);
    db.query_drop(format!("DROP TABLE `{table}`")).unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn inline_edits_and_inserts(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    for key in ["escape", "enter"] {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.double_click(("table-cell", 1usize), cx);
        })
        .unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("table-inner").visible());
            assert!(view.read(cx).editing());
            w.input("updated", cx);
            w.press(key, cx);
        })
        .unwrap();
        cx.update(|cx| {
            assert!(!view.read(cx).editing(), "{key}");
            assert_eq!(view.read(cx).dirty(), key == "enter");
        });
    }
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click("add-row", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("table-inner").visible());
        assert_eq!(w.find_all(("row", 1usize)).len(), 1);
        w.input("2", cx);
        w.press("tab", cx);
        w.input("new", cx);
        w.press("enter", cx);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["apply-changes"]).await;
    let mut verify = mysql::Conn::new(options).unwrap();
    let rows: Vec<(i32, String)> = verify
        .query(format!("SELECT * FROM `{table}` ORDER BY id"))
        .unwrap();
    assert_eq!(rows, vec![(1, "updated".to_owned()), (2, "new".to_owned())]);
    verify.query_drop(format!("DROP TABLE `{table}`")).unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn enter_applies_where_filter(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("where-input").click("input-state", cx);
        window.input("id = 2", cx);
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        let view = view.read(cx);
        !view.busy() && (view.spec.filter == "id = 2" || !view.error.is_empty())
    })
    .await;
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.error.is_empty(), "{}", view.error);
        assert_eq!(view.spec.filter, "id = 2");
        assert!(view.data.as_ref().unwrap().rows.is_empty());
    });
    mysql::Conn::new(options)
        .unwrap()
        .query_drop(format!("DROP TABLE `{table}`"))
        .unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn filters_and_menus_restore_the_grid_after_cancelling_an_insert(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    for (input, button, count) in [
        ("id = 2", "filter", 0),
        ("", "clear", 1),
        ("unknown_column = 3", "filter", 1),
        ("", "clear", 1),
    ] {
        if !input.is_empty() {
            cx.update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                w.within("where-input").click("input-state", cx);
                w.input(input, cx);
            })
            .unwrap();
        }
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click(button, cx);
        })
        .unwrap();
        cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
            !view.read(cx).busy()
        })
        .await;
        cx.update(|cx| {
            let v = view.read(cx);
            assert_eq!(
                v.error.is_empty(),
                !input.starts_with("unknown"),
                "{}",
                v.error
            );
            assert_eq!(v.data.as_ref().unwrap().rows.len(), count);
        });
        if count == 0 {
            cx.update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                w.click("add-row", cx);
                w.render_frame(cx);
                assert!(w.find(("table-cell", 1usize)).visible());
                w.input("2", cx);
                w.press("tab", cx);
                w.input("draft", cx);
                w.press("shift-tab", cx);
                w.press("escape", cx);
            })
            .unwrap();
            cx.update(|cx| assert!(!view.read(cx).editing() && !view.read(cx).dirty()));
        }
    }
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click(("table-cell", 1usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click("copy-menu", cx);
        w.render_frame(cx);
        w.within("popup-menu").click(0usize, cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("before")
        )
    });
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click("columns", cx);
        w.render_frame(cx);
        w.within("popup-menu").click(1usize, cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(("table-cell", 1usize)).is_none());
        assert!(view.read(cx).selected.is_empty());
        w.click("add-row", cx);
        w.render_frame(cx);
        assert!(w.find(("insert-mode", 1usize)).visible());
        w.click("discard", cx);
        w.render_frame(cx);
        assert!(w.try_find(("table-cell", 1usize)).is_none());
        w.click("columns", cx);
        w.render_frame(cx);
        let mut menu = w.within("popup-menu");
        let reset = menu.find_by_label("Reset layout");
        menu.click(reset.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find(("table-cell", 1usize)).visible());
        w.click("table-more", cx);
        w.render_frame(cx);
        w.within("popup-menu").click(5usize, cx);
    })
    .unwrap();
    mysql::Conn::new(options)
        .unwrap()
        .query_drop(format!("DROP TABLE `{table}`"))
        .unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn navigate_pages_and_clear_a_filtered_json_selection(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, true).await;
    for action in [
        "next",
        "prev",
        "structure",
        "ddl",
        "data",
        "refresh",
        "next",
    ] {
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click(action, cx);
        })
        .unwrap();
        cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
            !view.read(cx).busy()
        })
        .await;
        cx.update(|cx| {
            let v = view.read(cx);
            assert!(v.error.is_empty(), "{action} {}", v.error);
            match action {
                "next" => assert_eq!(v.offset, 50),
                "structure" => assert!(v.schema.is_some()),
                "ddl" => assert!(v.spec.ddl && v.ddl.is_some()),
                _ => assert_eq!(v.offset, 0),
            }
        });
    }
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click(("table-cell", 1usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(view.read(cx).selected, vec![0]);
        assert!(view.read(cx).inspection.is_some());
        w.click("edit-json", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.input("invalid", cx);
        w.click("apply-changes", cx);
        w.render_frame(cx);
        assert!(view.read(cx).error.contains("Invalid JSON"));
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!view.read(cx).editing() && !view.read(cx).dirty());
        assert!(view.read(cx).error.is_empty());
        w.click("delete-rows", cx);
        w.render_frame(cx);
        assert!(view.read(cx).dirty());
        w.click("discard", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(!view.read(cx).dirty());
        assert!(view.read(cx).selected.is_empty());
        w.click(("table-cell", 1usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(view.read(cx).inspection.is_some());
        w.within("search-loaded").click("input-state", cx);
        w.input("no matches", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(view.read(cx).selected.is_empty());
        assert!(view.read(cx).inspection.is_none());
    })
    .unwrap();
    mysql::Conn::new(options)
        .unwrap()
        .query_drop(format!("DROP TABLE `{table}`"))
        .unwrap();
}

#[gpui_kit::test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
async fn review_and_apply_updates_a_database_row(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |table, cx| {
            assert!(table.error.is_empty(), "{}", table.error);
            let body = table
                .data
                .as_ref()
                .unwrap()
                .columns
                .iter()
                .position(|c| c == "body")
                .unwrap();
            table.stage(0, body, Some("after".into()), cx);
            assert!(table.dirty());
        });
        window.render_frame(cx);
        window.click("table-more", cx);
        window.render_frame(cx);
        window.within("popup-menu").click(0usize, cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        matches!(view.read(cx).panel, Some(ChangePanel::Review(..)))
            || !view.read(cx).error.is_empty()
    })
    .await;
    cx.update_window(handle, |_, window, cx| {
        assert!(view.read(cx).error.is_empty(), "{}", view.read(cx).error);
        window.click("apply-changes", cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        !view.read(cx).dirty() || !view.read(cx).error.is_empty()
    })
    .await;
    cx.update(|cx| assert!(view.read(cx).error.is_empty(), "{}", view.read(cx).error));
    let mut verify = mysql::Conn::new(options.clone()).unwrap();
    let value: Option<String> = verify
        .query_first(format!("SELECT body FROM `{table}` WHERE id=1"))
        .unwrap();
    assert_eq!(value.as_deref(), Some("after"));
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        (!view.read(cx).busy() && view.read(cx).data.is_some()) || !view.read(cx).error.is_empty()
    })
    .await;
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |table, cx| {
            assert!(table.error.is_empty(), "{}", table.error);
            let body = table
                .data
                .as_ref()
                .unwrap()
                .columns
                .iter()
                .position(|c| c == "body")
                .unwrap();
            table.stage(0, body, Some("local draft".into()), cx);
            assert!(table.dirty());
        });
        window.render_frame(cx);
    })
    .unwrap();
    verify
        .query_drop(format!(
            "UPDATE `{table}` SET body = 'external change' WHERE id = 1"
        ))
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        assert!(view.read(cx).error.is_empty(), "{}", view.read(cx).error);
        window.click("apply-changes", cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        !view.read(cx).error.is_empty()
    })
    .await;
    cx.update(|cx| assert!(view.read(cx).dirty()));
    let value: Option<String> = verify
        .query_first(format!("SELECT body FROM `{table}` WHERE id=1"))
        .unwrap();
    assert_eq!(value.as_deref(), Some("external change"));
    verify.query_drop(format!("DROP TABLE `{table}`")).unwrap();
}

#[gpui_kit::test]
#[ignore = "requires a disposable MYSQL_TEST_URL"]
async fn recovered_changes_require_review_and_never_replay_on_load(cx: &mut TestAppContext) {
    let (handle, view, options, table) = open_table(cx, false).await;
    let mut db = mysql::Conn::new(options).unwrap();
    let sql = format!("SELECT body FROM `{table}`");
    cx.update(|cx| {
        view.update(cx, |this, cx| {
            this.stage(0, 1, Some("restored".into()), cx);
            let bytes = serde_json::to_vec(&this.row_draft().unwrap()).unwrap();
            this.changes = Changes::default();
            let mut wrong: RowDraft = serde_json::from_slice(&bytes).unwrap();
            wrong.request.table = "unrelated".into();
            this.offer_recovery(wrong, cx);
            assert!(!this.dirty());
            this.offer_recovery(serde_json::from_slice(&bytes).unwrap(), cx);
            assert!(this.dirty());
        })
    });
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("apply-changes").is_none());
        assert!(w.find("review-recovered").visible());
    })
    .unwrap();
    click_actions(cx, handle, &view, &["review-recovered"]).await;
    assert_eq!(
        db.query_first::<String, _>(&sql).unwrap().as_deref(),
        Some("before")
    );
    click_actions(cx, handle, &view, &["apply-changes"]).await;
    assert_eq!(
        db.query_first::<String, _>(&sql).unwrap().as_deref(),
        Some("restored")
    );
    cx.update(|cx| assert!(view.read(cx).row_draft().is_none()));
    db.query_drop(format!("DROP TABLE `{table}`")).unwrap();
}
