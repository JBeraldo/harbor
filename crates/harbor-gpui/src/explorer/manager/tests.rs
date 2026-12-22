use super::*;
fn fixture() -> Fields {
    let mut form = Fields::from_profile(None);
    form.text.insert(NAME, "Example".into());
    form
}
#[gpui_kit::test]
async fn manager_allows_profile_editing_when_connect_is_temporarily_blocked(
    cx: &mut gpui::TestAppContext,
) {
    use gpui_kit::{
        base::Root,
        test::{TestAppContextExt, TestQueryExt, TestWindowExt},
    };
    use std::time::Duration;
    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("connections.json");
    let mut explorer = None;
    let handle = cx.add_window(|window, cx| {
        let entity = cx.new(|cx| Explorer::new(window, cx));
        entity.update(cx, |explorer, cx| {
            explorer.store = ProfileStore::new(path.clone());
            explorer.skip_startup();
            explorer.set_connect_allowed(false, cx);
        });
        explorer = Some(entity.clone());
        Root::new(entity, window, cx)
    });
    let explorer = explorer.unwrap();
    cx.simulate_window_resize(handle.into(), gpui::size(px(980.), px(640.)));
    cx.update_window(handle.into(), |_, window, cx| {
        explorer.update(cx, |explorer, cx| explorer.manage(window, cx));
    })
    .unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(5), |window, _| {
        window
            .try_find("save")
            .is_some_and(|element| element.disabled() != Some(true))
    })
    .await;
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(window.find("connect").disabled(), Some(true));
        explorer.update(cx, |explorer, cx| explorer.set_connect_allowed(true, cx));
        window.render_frame(cx);
        assert_ne!(window.find("connect").disabled(), Some(true));
        window.click("backend-postgres", cx);
        window.render_frame(cx);
        assert_ne!(window.find("connect").disabled(), Some(true));
        assert_ne!(window.find("save").disabled(), Some(true));
        assert!(window.find_by_label("Read-only").visible());
        window.click("backend-sqlite", cx);
        window.render_frame(cx);
        assert_ne!(window.find("connect").disabled(), Some(true));
        assert!(window.find("browse-sqlite").visible());
        let before = window.find("connect").bounds();
        window.within("profile-tabs").click(1usize, cx);
        window.render_frame(cx);
        assert!(window.find_by_label(QUERY).visible());
        assert!(window.try_find("browse-sqlite").is_none());
        window.click("save", cx);
        window.render_frame(cx);
        assert!(window.find("browse-sqlite").visible());
        assert!(window.find_by_label(NAME).visible());
        assert!(window.find_by_label("Connection, invalid field").visible());
        assert_eq!(before, window.find("connect").bounds());
        window.click("cancel", cx);
        window.render_frame(cx);
        assert!(window.find("confirm").visible());
        assert_eq!(window.find("backend-mysql").disabled(), Some(true));
        window.click("keep", cx);
        window.render_frame(cx);
        assert!(window.find("browse-sqlite").visible());
        window.click("backend-mysql", cx);
        window.render_frame(cx);
        assert_ne!(window.find("connect").disabled(), Some(true));
        assert!(window.try_find("browse-sqlite").is_none());
    })
    .unwrap();
}

#[test]
fn sqlite_validates_only_local_settings_and_round_trips() {
    let mut form = fixture();
    form.backend = DatabaseBackend::Sqlite;
    assert_eq!(form.validate("db", false).unwrap_err().0, SQLITE_PATH);
    form.text.insert(SQLITE_PATH, ":memory:".into());
    form.text.insert(PORT, "invalid".into());
    form.text.insert(HOST, "remote.example".into());
    form.text.insert(CERT, "key.pem".into());
    form.text.insert(QUERY, "40".into());
    form.init_sql = "PRAGMA foreign_keys=ON".into();
    let profile = form.validate("db", false).unwrap();
    assert_eq!(profile.sqlite_path, ":memory:");
    assert!(profile.host.is_empty() && profile.database.is_empty());
    assert!(profile.tls_client_cert_path.is_empty());
    assert_eq!(profile.query_timeout_seconds, 40);
    assert_eq!(profile.init_sql, form.init_sql);
    let restored = Fields::from_profile(Some(&profile));
    assert_eq!(restored.validate("db", false).unwrap(), profile);
    form.read_only = true;
    assert_eq!(form.validate("db", false).unwrap_err().0, INIT);
}

#[gpui_kit::test]
async fn startup_skips_missing_files_and_connects_without_a_password(
    cx: &mut gpui::TestAppContext,
) {
    use gpui_kit::{base::Root, test::TestAppContextExt};
    use std::time::Duration;
    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.db");
    let store = ProfileStore::new(dir.path().join("connections.json"));
    for (id, path) in [("first", missing.to_str().unwrap()), ("second", ":memory:")] {
        let profile = ConnectionProfile::sqlite(id.into(), id.into(), path.into());
        store.save_profile(profile, None, false).unwrap();
    }
    let mut explorer = None;
    let handle = cx.add_window(|window, cx| {
        let entity = cx.new(|cx| Explorer::new(window, cx));
        entity.update(cx, |explorer, _| explorer.store = store);
        explorer = Some(entity.clone());
        Root::new(entity, window, cx)
    });
    let explorer = explorer.unwrap();
    cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
        explorer.read(cx).connection.as_ref().is_some()
    })
    .await;
    cx.update(|cx| {
        let connection = explorer.read(cx).connection.as_ref().unwrap();
        assert_eq!(connection.profile_id, "second");
        assert_eq!(connection.database.as_deref(), Some("main"));
    });
    assert!(!missing.exists());
}

#[test]
fn postgres_profile_keeps_its_backend_and_database() {
    let mut form = fixture();
    form.backend = DatabaseBackend::Postgres;
    form.text.insert(PORT, "5432".into());
    form.text.insert(USER, "postgres".into());
    form.text.insert(DATABASE, "app".into());
    let profile = form.validate("pg", false).unwrap();
    assert!(Fields::from_profile(Some(&profile)) == form);
    form.text.insert(SOCKET, "relative".into());
    assert_eq!(form.validate("pg", false).unwrap_err().0, SOCKET);
}

#[test]
fn advanced_values_round_trip() {
    let mut form = fixture();
    form.text.insert(KEEPALIVE, "120".into());
    form.text.insert(WRITE, "15".into());
    form.init_sql = "SET time_zone = '+00:00'".into();
    form.compression = true;
    let profile = form.validate("abc", false).unwrap();
    assert!(Fields::from_profile(Some(&profile)) == form);
}
#[test]
fn validation_links_errors_to_fields() {
    for (field, text) in [
        (PORT, "65536"),
        (USER, " "),
        (QUERY, "0"),
        (TIMEOUT, "1.2"),
        (WRITE, "3601"),
        (KEEPALIVE, "0"),
    ] {
        let mut form = fixture();
        form.text.insert(field, text.into());
        assert_eq!(form.validate("abc", false).unwrap_err().0, field);
    }
}
#[test]
fn never_moves_a_password_or_tls_settings_into_profile_text() {
    let mut form = fixture();
    form.text.insert(PASSWORD, "secret".into());
    form.tls = false;
    form.text.insert(HOST, "db.example".into());
    assert_eq!(form.validate("abc", false).unwrap_err().0, HOST);
    form.tls = true;
    let p = form.validate("abc", false).unwrap();
    assert!(Fields::from_profile(Some(&p)).text[PASSWORD].is_empty());
}
