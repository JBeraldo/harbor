use super::*;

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
