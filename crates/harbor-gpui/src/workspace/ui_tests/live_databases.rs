use super::*;

fn test_connection() -> Connection {
    use harbor_core::{
        connection::{ConnectionInfo, DatabaseEngine},
        session::DatabaseSession,
    };
    use std::sync::Arc;
    let opts = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
    let database = opts.get_db_name().map(str::to_owned);
    let session = Arc::new(DatabaseSession::from_options(opts.clone()).unwrap());
    Connection {
        profile_id: "test".into(),
        info: Arc::new(ConnectionInfo {
            profile_name: "Test".into(),
            host: opts.get_ip_or_hostname().into_owned(),
            port: opts.get_tcp_port(),
            engine: DatabaseEngine::MySql,
            databases: database.iter().cloned().collect(),
            selected_database: database.clone(),
        }),
        database,
        session,
    }
}

#[gpui_kit::test]
#[ignore = "requires disposable MYSQL_TEST_URL"]
async fn transaction_bar_controls_the_shared_transaction(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;
    let connection = test_connection();
    let session = connection.session.clone();
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::new(false, w, cx));
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.close_all_dialogs(cx);
        workspace.update(cx, |this, cx| {
            this.handle(Event::Connected(connection), w, cx)
        });
    })
    .unwrap();
    // from_options starts with unknown transaction state until the first query.
    cx.update_window(handle.into(), |_, w, cx| {
        workspace.update(cx, |this, cx| {
            this.handle(Event::RequestDisconnect, w, cx);
            assert!(this.prompting);
        });
    })
    .unwrap();
    cx.simulate_prompt_answer("Cancel");
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        !workspace.read(cx).prompting
    })
    .await;
    cx.update(|cx| assert!(workspace.read(cx).current().connection.is_some()));
    session
        .begin_query("state".into())
        .unwrap()
        .execute("SELECT 1")
        .unwrap();
    cx.update(|cx| workspace.update(cx, |_, cx| cx.notify()));
    // A connected table tab hides the entire group. Returning to SQL restores it.
    cx.update_window(handle.into(), |_, w, cx| {
        let console = workspace.read(cx).active.clone();
        workspace.update(cx, |this, cx| {
            this.open_table(
                this.active_source(),
                TableSpec {
                    database: "information_schema".into(),
                    table: "TABLES".into(),
                    ..Default::default()
                },
                None,
                w,
                cx,
            );
            assert!(matches!(this.active_tab(), Some(Tab::Table { .. })));
        });
        w.render_frame(cx);
        for id in [
            "session-actions",
            "begin-transaction",
            "rollback-transaction",
            "commit-transaction",
        ] {
            assert!(w.try_find(id).is_none());
        }
        workspace.update(cx, |this, cx| this.select(console, false, cx));
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        !workspace.read(cx).busy(cx)
    })
    .await;
    for (action, active) in [
        ("begin-transaction", true),
        ("rollback-transaction", false),
        ("begin-transaction", true),
        ("commit-transaction", false),
    ] {
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            for id in [
                "begin-transaction",
                "commit-transaction",
                "rollback-transaction",
            ] {
                assert!(w.within("transaction-bar").find(id).visible());
            }
            w.within("transaction-bar").click(action, cx);
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            !workspace.read(cx).current().database_busy
        })
        .await;
        assert_eq!(session.transaction().active, Some(active));
    }
}

#[gpui_kit::test]
#[ignore = "requires disposable MYSQL_TEST_URL"]
async fn saved_draft_waits_for_its_profile_and_follows_the_table_across_tab_ids(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;

    let connection = test_connection();
    let mut other = connection.clone();
    other.profile_id = "other-profile".into();
    let spec = TableSpec {
        database: "information_schema".into(),
        table: "TABLES".into(),
        ..Default::default()
    };
    let draft = serde_json::from_value(serde_json::json!({
        "profile":connection.profile_id, "target":connection.session.recovery_target(),
        "request":{"database":spec.database,"table":spec.table,"primaryKeyColumns":["id"],
            "changes":[{"keys":[{"type":"int","value":"1"}],"version":"v1","delete":true,"updates":[]}]}
    })).unwrap();
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::new(false, w, cx));
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let workspace = workspace.unwrap();
    cx.update(|cx| {
        workspace.update(cx, |this, _| {
            this.recover_rows = true;
            this.waiting_drafts.insert("old-tab".into(), draft);
        })
    });
    for (conn, matched) in [(other, false), (connection, true)] {
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.close_all_dialogs(cx);
            workspace.update(cx, |this, cx| {
                this.handle(Event::Connected(conn), w, cx);
                this.open_table(this.active_source(), spec.clone(), None, w, cx);
                assert_eq!(this.waiting_drafts.is_empty(), matched);
                assert_eq!(this.activity(cx).table_dirty(), matched);
                assert_eq!(this.snapshot(false, cx).staged.len(), 1);
                assert_eq!(this.snapshot(true, cx).staged.is_empty(), matched);
            });
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            !workspace.read(cx).busy(cx)
        })
        .await;
    }
}

#[gpui_kit::test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
async fn postgres_console_disables_commit_and_offers_rollback_after_failure(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;

    let connection = crate::postgres_test_connection();
    let session = connection.session.clone();
    let result = session
        .begin_query("fail".into())
        .unwrap()
        .execute("BEGIN; SELECT 1/0")
        .unwrap();
    assert!(result.batch.error.is_some());
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::new(false, w, cx));
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.close_all_dialogs(cx);
        workspace.update(cx, |ws, cx| ws.handle(Event::Connected(connection), w, cx));
        w.render_frame(cx);
        assert_eq!(w.find("commit-transaction").disabled(), Some(true));
        assert_ne!(w.find("rollback-transaction").disabled(), Some(true));
        w.click("rollback-transaction", cx);
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        !workspace.read(cx).current().database_busy && session.transaction().active == Some(false)
    })
    .await;
    cx.update(|cx| assert!(workspace.read(cx).status.contains("ROLLBACK completed")));
}

#[gpui_kit::test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
async fn postgres_explorer_opens_tables_and_views_in_the_grid(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;

    let connection = crate::postgres_test_connection();
    let db = connection.database.clone().unwrap();
    let session = connection.session.clone();
    let schema = format!("ui.grid.{}", uuid::Uuid::new_v4().simple());
    let setup = connection
        .session
        .begin_query("setup".into())
        .unwrap()
        .execute(&format!(
            r#"CREATE SCHEMA "{schema}";
           SET search_path TO "{schema}";
           CREATE TABLE items(id int PRIMARY KEY, name text);
           INSERT INTO items VALUES (1,'b'),(2,'a');
           CREATE VIEW names AS SELECT name FROM items;"#
        ))
        .unwrap();
    assert!(setup.batch.error.is_none(), "{:?}", setup.batch.error);
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::new(false, w, cx));
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.close_all_dialogs(cx);
        workspace
            .read(cx)
            .current()
            .explorer
            .clone()
            .update(cx, |e, cx| e.connected(connection, cx));
    })
    .unwrap();
    let timeout = Duration::from_secs(5);
    for (name, is_view) in [("items", false), ("names", true)] {
        let id = gpui::SharedString::from(format!("table:{:?}", (&db, name)));
        cx.wait_for(handle.into(), timeout, |w, _| {
            w.try_find(id.clone()).is_some()
        })
        .await;
        cx.update_window(handle.into(), |_, w, cx| w.double_click(id, cx))
            .unwrap();
        cx.wait_for(handle.into(), timeout, |_, cx| {
            matches!(workspace.read(cx).active_tab(), Some(Tab::Table { view, .. }) if view.read(cx).spec().table == name && !view.read(cx).busy())
        }).await;
        cx.update_window(handle.into(), |_, w, cx| {
            let Some(Tab::Table { view, .. }) = workspace.read(cx).active_tab() else {
                unreachable!()
            };
            let spec = view.read(cx).spec();
            assert_eq!(spec.schema.as_deref(), Some(schema.as_str()));
            assert_eq!(spec.view, is_view);
            assert!(w.find(("table-cell", 0usize)).visible());
            assert!(w.find("where-input").visible());
            assert!(w.find("page-tools").visible());
            assert_eq!(w.try_find("add-row").is_none(), is_view);
            assert!(w.try_find("apply-changes").is_none());
            w.click(("col-header", 0usize), cx);
        })
        .unwrap();
        cx.wait_for(handle.into(), timeout, |_, cx| {
            matches!(workspace.read(cx).active_tab(), Some(Tab::Table { view, .. }) if view.read(cx).spec().sort_column.is_some() && !view.read(cx).busy())
        }).await;
        if !is_view {
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                w.double_click(("table-cell", 1usize), cx);
            })
            .unwrap();
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                w.input("edited", cx);
            })
            .unwrap();
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                w.click("apply-changes", cx);
            })
            .unwrap();
            cx.wait_for(handle.into(), timeout, |_, cx| !workspace.read(cx).busy(cx))
                .await;
            let rows = session
                .begin_query("check".into())
                .unwrap()
                .execute("SELECT name FROM items WHERE name='edited'")
                .unwrap();
            assert_eq!(rows.batch.results[0].rows, [["edited"]]);
        }
        for action in ["structure", "ddl", "data"] {
            cx.update_window(handle.into(), |_, w, cx| w.click(action, cx))
                .unwrap();
            cx.wait_for(handle.into(), timeout, |_, cx| !workspace.read(cx).busy(cx))
                .await;
        }
    }
    let cleanup = session
        .begin_query("cleanup".into())
        .unwrap()
        .execute(&format!(r#"DROP SCHEMA "{schema}" CASCADE"#))
        .unwrap();
    assert!(cleanup.batch.error.is_none());
}
