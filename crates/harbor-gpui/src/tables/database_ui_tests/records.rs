use super::*;

#[gpui_kit::test]
async fn record_sidebar_steps_stages_and_reverts(cx: &mut TestAppContext) {
    let (handle, view) = sqlite_items(cx).await;
    click_actions(cx, handle, &view, &["record-view"]).await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        let start = w.find("record-resize").bounds().center();
        let width = view.read(cx).record.width;
        w.drag(start, start - gpui::point(px(40.), px(0.)), cx);
        assert!(view.read(cx).record.width > width);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["record-next"]).await;
    let positions = cx
        .update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(view.read(cx).selected, [1]);
            assert_eq!(w.find(("record-edit", 0usize)).disabled(), Some(true));
            assert_eq!(w.find(("record-revert", 1usize)).disabled(), Some(true));
            let positions = (
                w.find(("record-edit", 1usize)).bounds(),
                w.find(("record-inspect", 1usize)).bounds(),
            );
            w.click(("record-edit", 1usize), cx);
            positions
        })
        .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(view.read(cx).record_editor());
        w.input("new", cx);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["stage-cell"]).await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(view.read(cx).dirty());
        assert_eq!(w.find(("record-edit", 1usize)).bounds(), positions.0);
        assert_eq!(w.find(("record-inspect", 1usize)).bounds(), positions.1);
        assert_eq!(view.read(cx).data.as_ref().unwrap().rows[1][1], "a");
        w.click(("record-revert", 1usize), cx);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["record-prev"]).await;
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(view.read(cx).selected, [0]);
        assert!(!view.read(cx).dirty());
        w.click(("record-edit", 1usize), cx);
    })
    .unwrap();
    click_actions(cx, handle, &view, &["set-null", "apply-changes"]).await;
    cx.update(|cx| assert!(view.read(cx).data.as_ref().unwrap().null_cells[0][1]));
}

#[gpui_kit::test]
async fn record_inspector_expands_json_and_returns_to_fields(cx: &mut TestAppContext) {
    let (handle, view) = sqlite_items(cx).await;
    cx.update_window(handle, |_, w, cx| {
        view.update(cx, |table, cx| {
            table.stage(0, 1, Some(r#"{"customer":{"id":42}}"#.into()), cx)
        });
        w.render_frame(cx);
        w.click("record-view", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        w.click(("record-inspect", 1usize), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("Tree").visible());
        w.click("close-inspector", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find(("record-revert", 1usize)).visible());
        assert_eq!(view.read(cx).selected, [0]);
    })
    .unwrap();
}
