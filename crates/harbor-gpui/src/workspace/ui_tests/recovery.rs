use super::*;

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
            this.sources.get_mut(&this.active_source()).unwrap().pending = Some(SavedSource {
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
    assert_eq!(restored.current.profile_id, "profile");
    assert_eq!(restored.current.table_target.as_deref(), Some("original"));
    assert_eq!(restored.current.active, "table-1");
    assert_eq!(restored.current.tables[0].1.table, "users");
}

#[gpui_kit::test]
async fn unreadable_workspace_survives_autosave_and_quit(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;

    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let damaged = br#"{"recover":true,"documents":[{"id":"one","draft":"SELECT 42"}]"#;
    std::fs::write(&path, damaged).unwrap();
    let mut workspace = None;
    let handle = cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::open_primary(path.clone(), w, cx));
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let workspace = workspace.unwrap();
    let recovery = cx.update(|cx| workspace.read(cx).session_path.clone().unwrap());
    assert_ne!(recovery, path);
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, _| {
        recovery.exists()
    })
    .await;
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
    cx.update(|cx| workspace.update(cx, |ws, cx| ws.flush_on_quit(cx)))
        .await;
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
    assert_eq!(Session::load(&recovery).unwrap().current.documents.len(), 1);
}

#[gpui_kit::test]
fn invalid_layout_restores_the_sql_draft_and_preserves_original_bytes(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let damaged = br#"{"recover":true,"documents":[{"id":"one","draft":"SELECT 42"}],"layout":{"width":"invalid"}}"#;
    std::fs::write(&path, damaged).unwrap();
    cx.add_window(|w, cx| {
        let view = cx.new(|cx| Workspace::open_primary(path.clone(), w, cx));
        let ws = view.read(cx);
        assert_eq!(ws.sql_snapshot("one", cx).as_deref(), Some("SELECT 42"));
        assert_eq!(ws.layout.width, Layout::default().width);
        let recovery = ws.session_path.as_ref().unwrap();
        assert_ne!(recovery, &path);
        assert!(ws.status.contains(&recovery.display().to_string()));
        ws.snapshot(true, cx).write(recovery).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), damaged);
        Root::new(view, w, cx)
    });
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
        Session::load(&path).unwrap().current.documents[0]
            .draft
            .as_deref(),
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
async fn table_drafts_follow_their_saved_tab_ids(cx: &mut TestAppContext) {
    let (handle, workspace, _) = sqlite_workspace(cx).await;
    cx.update_window(handle, |_, w, cx| workspace.update(cx, |ws, cx| {
        let source = ws.active_source();
        let conn = ws.current().connection.as_ref().unwrap().clone();
        let spec = TableSpec { database: "main".into(), table: "items".into(), ..Default::default() };
        ws.recover_rows = true;
        for (key, id) in [("a", "1"), ("z", "2")] {
            let draft = serde_json::from_value(serde_json::json!({
                "profile":conn.profile_id,"target":conn.session.recovery_target(),
                "request":{"database":"main","table":"items","primaryKeyColumns":["id"],
                "changes":[{"keys":[{"type":"int","value":id}],"version":"v1","delete":true,"updates":[]}]}
            })).unwrap();
            ws.waiting_drafts.insert(key.into(), draft);
        }
        ws.open_table(source, spec.clone(), None, w, cx);
        assert_eq!(ws.waiting_drafts.len(), 2);
        assert!(ws.status.contains("Several saved drafts"));
        let temp_id = ws.active.clone();
        ws.tabs.retain(|tab| tab.id() != temp_id);
        ws.open_table(source, spec, Some("z".into()), w, cx);
        let Some(Tab::Table { view, .. }) = ws.active_tab() else { panic!() };
        let draft = serde_json::to_value(view.read(cx).row_draft().unwrap()).unwrap();
        assert_eq!(draft["request"]["changes"][0]["keys"][0]["value"], "2");
        assert!(ws.waiting_drafts.contains_key("a"));
    })).unwrap();
}

#[gpui_kit::test]
async fn reconnect_reads_only_visible_tables_and_preserves_deferred_drafts(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::{Duration, Instant};

    let (handle, workspace, _) = sqlite_workspace(cx).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reconnected.json");
    let conn = cx.update(|cx| workspace.read(cx).current().connection.clone().unwrap());
    let setup = (0..20)
        .map(|i| format!("CREATE TABLE t{i}(id INTEGER PRIMARY KEY); INSERT INTO t{i} VALUES (1);"))
        .collect::<String>();
    assert!(
        conn.session
            .begin_query("setup".into())
            .unwrap()
            .execute(&setup)
            .unwrap()
            .batch
            .error
            .is_none()
    );
    let started = Instant::now();
    let views = cx.update_window(handle, |_, w, cx| {
        workspace.update(cx, |ws, cx| {
            let source = ws.active_source();
            ws.recover_rows = true;
            ws.waiting_drafts.insert("t7".into(), serde_json::from_value(serde_json::json!({
                "profile":conn.profile_id,"target":conn.session.recovery_target(),
                "request":{"database":"main","table":"t7","primaryKeyColumns":["id"],
                "changes":[{"keys":[{"type":"int","value":"1"}],"version":"v1","delete":true,"updates":[]}]}
            })).unwrap());
            ws.sources.get_mut(&source).unwrap().pending = Some(SavedSource {
                profile_id: conn.profile_id.clone(),
                table_target: Some(conn.session.recovery_target()),
                active: "t12".into(),
                tables: (0..20).map(|i| (format!("t{i}"), TableSpec {
                    database: "main".into(), table: format!("t{i}"), ddl: i == 4, ..Default::default()
                })).collect(),
                ..Default::default()
            });
            ws.change_connection(source, Some(conn), w, cx);
            assert_eq!(ws.active, "t12");
            assert!(ws.waiting_drafts.is_empty());
            cx.notify();
        });
        w.render_frame(cx);
        workspace.read(cx).tabs.iter().filter_map(|tab| match tab {
            Tab::Table { id, view, .. } => Some((id.clone(), view.clone())),
            _ => None,
        }).collect::<std::collections::BTreeMap<_, _>>()
    }).unwrap();
    assert_eq!(views.len(), 20);
    for (name, beside, visible) in [("t12", false, 1), ("t4", true, 2), ("t7", false, 3)] {
        cx.update_window(handle, |_, w, cx| {
            workspace.update(cx, |ws, cx| ws.select(name.into(), beside, cx));
            w.render_frame(cx);
            assert_eq!(
                views
                    .values()
                    .filter(|v| !v.read(cx).awaiting_first_read())
                    .count(),
                visible
            );
            assert!(!views[name].read(cx).awaiting_first_read());
        })
        .unwrap();
        cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
            !views[name].read(cx).busy()
        })
        .await;
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            if name == "t12" {
                assert!(w.try_find(("table-cell", 0u64)).is_some());
                eprintln!(
                    "20 restored tables, first grid ready in {:?}",
                    started.elapsed()
                );
            }
            if name == "t7" {
                assert!(w.find("review-recovered").visible());
                assert!(w.try_find(("table-cell", 0u64)).is_some());
            }
            let snapshot = workspace.read(cx).snapshot(false, cx);
            snapshot.write(&path).unwrap();
            let saved = Session::load(&path).unwrap();
            assert_eq!(saved.current.tables.len(), 20);
            assert_eq!(saved.staged.len(), 1);
            assert!(saved.staged.contains_key("t7"));
        })
        .unwrap();
    }
}
