use super::*;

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
