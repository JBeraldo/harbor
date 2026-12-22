use super::*;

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
