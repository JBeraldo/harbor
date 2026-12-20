use super::*;
use gpui_kit::{TestAppContext, base::Root, component::WindowExt, test::TestWindowExt};

#[gpui_kit::test]
fn disconnected_workspace_preserves_the_pending_active_table(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, _, cx| {
        workspace.update(cx, |this, cx| {
            this.session_path = Some(path.clone());
            this.pending = Some(Session {
                profile_id: "profile".into(),
                table_target: Some("original".into()),
                active: "table-1".into(),
                tables: vec![(
                    "table-1".into(),
                    TableSpec {
                        database: "app".into(),
                        table: "users".into(),
                        ..Default::default()
                    },
                )],
                ..Default::default()
            });
            this.snapshot(true, cx).write(&path).unwrap();
        });
    })
    .unwrap();
    let restored = Session::load(&path).unwrap();
    assert_eq!(restored.profile_id, "profile");
    assert_eq!(restored.table_target.as_deref(), Some("original"));
    assert_eq!(restored.active, "table-1");
    assert_eq!(restored.tables[0].1.table, "users");
}

#[gpui_kit::test]
fn selecting_a_console_without_executions_hides_output(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        window.click("toggle-output", cx);
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected console")
        };
        assert!(view.read(cx).output_visible());
        window.click("workspace-new-console", cx);
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected console")
        };
        assert!(!view.read(cx).output_visible());
        workspace.update(cx, |workspace, cx| {
            let first = workspace.tabs[0].id().to_owned();
            workspace.select(first, false, cx);
        });
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected console")
        };
        assert!(!view.read(cx).output_visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn offline_writing_focuses_the_editor_and_preserves_sql_when_hiding_sidebar(
    cx: &mut TestAppContext,
) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        window.click("welcome-write", cx);
        window.render_frame(cx);
        window.input("SELECT 1", cx);
        window.click("toggle-explorer", cx);
        window.render_frame(cx);
        assert!(!workspace.read(cx).layout.explorer);
        assert!(window.find("open").visible());
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected SQL console")
        };
        assert_eq!(view.read(cx).editor.read(cx).value().as_ref(), "SELECT 1");
    })
    .unwrap();
}

#[gpui_kit::test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn new_window_keeps_its_title_bar_while_connections_is_open(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        let strip = window.find("modal-window-drag").bounds();
        assert_eq!(
            strip.size.height,
            window.find("workspace-title").bounds().size.height
        );
        // The lower part of the toolbar is below GPUI's default title strip.
        window.click_at(
            "modal-window-drag",
            gpui::point(
                strip.size.width - gpui::px(8.),
                strip.size.height - gpui::px(8.),
            ),
            cx,
        );
        assert!(gpui::component::GlobalState::is_text_selection_suppressed(
            cx
        ));
        assert!(window.has_active_dialog(cx));
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        assert!(window.try_find("modal-window-drag").is_none());
        assert!(window.find("workspace-title").visible());
        crate::settings::open(window, cx);
        window.render_frame(cx);
        window.click_at(
            "modal-window-drag",
            gpui::point(gpui::px(70.), gpui::px(46.)),
            cx,
        );
        assert!(
            window.has_active_dialog(cx),
            "pressing the exposed toolbar dismissed Settings"
        );
        let header = window.find("dialog-handle").bounds().center();
        window.drag(header, gpui::point(header.x, gpui::px(24.)), cx);
        let top = window.find("dialog-handle").bounds().center();
        assert!(top.y < strip.bottom());
        window.drag(top, header, cx);
        assert!(window.find("dialog-handle").bounds().center().y > strip.bottom());
    })
    .unwrap();
}

// GPUI's test platform implements start_window_move with unimplemented!().
// Match GPUI Kit's TitleBar test to check dispatch up to that platform boundary.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[gpui_kit::test]
#[should_panic(expected = "not implemented")]
fn moving_from_toolbar_edge_reaches_platform_move(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let strip = w.find("modal-window-drag").bounds();
        let start = gpui::point(strip.center().x, strip.bottom() - gpui::px(1.));
        w.drag(start, start + gpui::point(gpui::px(0.), gpui::px(120.)), cx);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn close_commands_respect_unsaved_connection_changes(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.wait_for(handle.into(), std::time::Duration::from_secs(5), |w, _| {
        w.try_find("new-profile")
            .is_some_and(|b| b.disabled() != Some(true))
    })
    .await;
    cx.update_window(handle.into(), |_, w, cx| {
        w.click("new-profile", cx);
        w.render_frame(cx);
        w.click("backend-sqlite", cx);
        w.render_frame(cx);
        assert!(w.try_find("browse-sqlite").is_some());
        workspace.update(cx, |this, cx| {
            this.handle(Event::OpenSettings, w, cx);
            this.handle(Event::CloseActiveTab, w, cx);
        });
    })
    .unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(workspace.read(cx).tabs.len(), 1);
        assert!(w.find("keep").visible());
        w.click("keep", cx);
        workspace.update(cx, |this, cx| this.handle(Event::CloseWindow, w, cx));
    })
    .unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("keep").visible());
        w.click("confirm", cx);
        assert!(!w.has_active_dialog(cx));
        assert_eq!(workspace.read(cx).tabs.len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_menu_opens_settings_by_keyboard_when_offline(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        window.click("welcome-write", cx);
        window.render_frame(cx);
        window.click("more-files", cx);
        window.render_frame(cx);
        let popup = window.find("popup-menu").bounds();
        assert!(popup.right() <= window.viewport_size().width);
        let quick_open = window.within("popup-menu").find(0usize);
        assert_eq!(quick_open.disabled(), Some(true));
        window.press("up", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("dialog-handle").label(), Some("Settings"));
        assert!(window.try_find("popup-menu").is_none());
        window.press("escape", cx);
    })
    .unwrap();
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        window.input("SELECT 2", cx);
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected SQL console")
        };
        assert_eq!(view.read(cx).editor.read(cx).value().as_ref(), "SELECT 2");
    })
    .unwrap();
}

#[gpui_kit::test]
fn tab_menu_disables_empty_sides_and_closes_only_its_target(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    let active = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.close_all_dialogs(cx);
            window.render_frame(cx);
            let first = gpui::SharedString::from(format!("tab-{}", workspace.read(cx).active));
            window.click("workspace-new-console", cx);
            window.right_click(first, cx);
            workspace.read(cx).active.clone()
        })
        .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert_eq!(menu.find(2usize).disabled(), Some(true));
        assert_ne!(menu.find(3usize).disabled(), Some(true));
        window.press("down", cx);
        window.press("enter", cx);
        assert_eq!(workspace.read(cx).tabs.len(), 1);
        assert_eq!(workspace.read(cx).active, active);
    })
    .unwrap();
}

#[gpui_kit::test]
fn tabs_open_after_active_and_can_be_dragged(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        window.click("workspace-new-console", cx);
        window.click("workspace-new-console", cx);
        let ids: Vec<String> = workspace
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id().to_owned())
            .collect();
        workspace.update(cx, |v, cx| v.select(ids[0].clone(), false, cx));
        window.render_frame(cx);
        window.click("workspace-new-console", cx);
        let ordered: Vec<String> = workspace
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id().to_owned())
            .collect();
        assert_eq!(ordered[0], ids[0]);
        assert_eq!(ordered[2], ids[1]);
        let source = format!("tab-{}", ordered[3]);
        let target = format!("tab-{}", ordered[0]);
        window.render_frame(cx);
        window.drag_to(
            gpui::SharedString::from(source),
            gpui::SharedString::from(target),
            cx,
        );
        assert_eq!(workspace.read(cx).tabs[0].id(), ordered[3]);
        assert_eq!(workspace.read(cx).active, ordered[1]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_opens_and_creates_independent_consoles(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        assert!(window.find("workspace-new-console").visible());
        window.click("workspace-new-console", cx);
        assert_eq!(workspace.read(cx).tabs.len(), 2);
        assert_ne!(
            workspace.read(cx).tabs[0].id(),
            workspace.read(cx).tabs[1].id()
        );
        workspace.update(cx, |workspace, cx| {
            let first = workspace.tabs[0].id().to_owned();
            workspace.handle(Event::CloseActiveTab, window, cx);
            assert_eq!(workspace.tabs.len(), 1);
            assert_eq!(workspace.active, first);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
async fn recovery_writes_drafts_and_rolls_back_a_failed_setting_change(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;
    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        workspace.update(cx, |this, cx| {
            this.session_path = Some(path.clone());
            let Tab::Sql { view, .. } = this.active_tab().unwrap() else {
                panic!("expected console")
            };
            view.read(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_value("SELECT 42", window, cx));
            this.toggle_drafts(cx);
        });
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        !workspace.read(cx).saves.pending()
    })
    .await;
    assert_eq!(
        Session::load(&path).unwrap().documents[0].draft.as_deref(),
        Some("SELECT 42")
    );

    // A file cannot serve as the parent directory of another file.
    cx.update(|cx| {
        workspace.update(cx, |this, cx| {
            this.session_path = Some(path.join("invalid"));
            this.toggle_drafts(cx);
        })
    });
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        !workspace.read(cx).saves.pending()
    })
    .await;
    cx.update(|cx| {
        assert!(workspace.read(cx).recover);
        assert!(
            workspace
                .read(cx)
                .status
                .contains("Could not update recovery settings")
        );
    });
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |this, cx| this.save_and_close(window, cx));
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        !workspace.read(cx).saves.pending()
    })
    .await;
    cx.update(|cx| {
        assert!(
            workspace
                .read(cx)
                .status
                .contains("Could not save workspace")
        );
        assert!(!workspace.read(cx).prompting);
    });
}

#[gpui_kit::test]
fn bulk_close_uses_the_context_tab_as_the_boundary(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for (direction, expected) in [
        (CloseTabs::Left, vec![1, 2, 3]),
        (CloseTabs::Right, vec![0, 1]),
        (CloseTabs::Others, vec![1]),
        (CloseTabs::All, vec![]),
    ] {
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |this, cx| {
                for _ in 0..3 {
                    this.new_console(String::new(), None, window, cx);
                }
                let ids: Vec<String> = this.tabs.iter().map(|tab| tab.id().to_owned()).collect();
                this.request_close_group(&ids[1], direction, window, cx);
                let remaining: Vec<&str> = this.tabs.iter().map(|tab| tab.id()).collect();
                let expected: Vec<&str> = expected.iter().map(|i| ids[*i].as_str()).collect();
                assert_eq!(remaining, expected);
                assert!(this.active.is_empty() || remaining.contains(&this.active.as_str()));
            });
        })
        .unwrap();
    }
}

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
    cx.update(|cx| assert!(workspace.read(cx).connection.is_some()));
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
            !workspace.read(cx).database_busy
        })
        .await;
        assert_eq!(session.transaction().active, Some(active));
    }
}

#[gpui_kit::test]
fn unclaimed_table_drafts_survive_closing_offline_until_recovery_is_disabled(
    cx: &mut TestAppContext,
) {
    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let draft = serde_json::from_value(serde_json::json!({
        "profile":"original", "target":"test-endpoint",
        "request":{"database":"app","table":"users","primaryKeyColumns":["id"],
            "changes":[{"keys":[{"type":"int","value":"1"}],"version":"v1","delete":false,
                "updates":[{"column":"name","value":"private draft"}]}]}
    }))
    .unwrap();
    cx.add_window(|window, cx| {
        let workspace = cx.new(|cx| Workspace::new(false, window, cx));
        workspace.update(cx, |this, cx| {
            this.recover_rows = true;
            this.waiting_drafts.insert("old-tab".into(), draft);
            this.snapshot(true, cx).write(&path).unwrap();
            assert_eq!(Session::load(&path).unwrap().staged.len(), 1);
            this.recover_rows = false;
            this.snapshot(false, cx).write(&path).unwrap();
            assert!(
                !std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("private draft")
            );
        });
        Root::new(workspace, window, cx)
    });
}

#[gpui_kit::test]
async fn table_recovery_requires_separate_consent(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;

    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let mut workspace = None;
    let handle = cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::new(false, w, cx));
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let workspace = workspace.unwrap();
    for (answer, expected) in [("Cancel", false), ("Enable recovery", true)] {
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.close_all_dialogs(cx);
            workspace.update(cx, |this, cx| {
                this.session_path = Some(path.clone());
                this.request_row_recovery(w, cx);
                assert!(this.prompting);
                assert!(!this.recover_rows);
            });
        })
        .unwrap();
        cx.simulate_prompt_answer(answer);
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            let view = workspace.read(cx);
            !view.prompting && !view.saves.pending()
        })
        .await;
        cx.update(|cx| assert_eq!(workspace.read(cx).recover_rows, expected));
    }
    let state = Session::load(&path).unwrap();
    assert!(state.recover_rows);
    assert!(!state.recover);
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
                this.open_table(spec.clone(), None, w, cx);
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

async fn sqlite_workspace(
    cx: &mut TestAppContext,
) -> (gpui::AnyWindowHandle, Entity<Workspace>, gpui::SharedString) {
    use gpui_kit::test::TestAppContextExt;
    use harbor_core::{
        profiles::{ConnectionProfile, ProfileStore},
        session::DatabaseSession,
    };
    use std::{sync::Arc, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.json"));
    store
        .save_profile(
            ConnectionProfile::sqlite("local".into(), "Local".into(), ":memory:".into()),
            None,
            false,
        )
        .unwrap();
    let (session, info) = DatabaseSession::connect(&store, "local", None).unwrap();
    let session = Arc::new(session);
    let setup = session
        .begin_query("setup".into())
        .unwrap()
        .execute(concat!(
            "CREATE TABLE items(id INTEGER PRIMARY KEY); ",
            "CREATE VIEW order_items AS SELECT * FROM items;"
        ))
        .unwrap();
    assert!(setup.batch.error.is_none());
    let connection = Connection {
        profile_id: "local".into(),
        database: info.selected_database.clone(),
        info: Arc::new(info),
        session,
    };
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
            .explorer
            .clone()
            .update(cx, |e, cx| e.connected(connection, cx));
    })
    .unwrap();
    let timeout = Duration::from_secs(5);
    let id = gpui::SharedString::from(format!("table:{:?}", ("main", "items")));
    cx.wait_for(handle.into(), timeout, |w, _| {
        w.try_find(id.clone()).is_some()
    })
    .await;
    (handle.into(), workspace, id)
}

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
