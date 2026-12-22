mod browsing;
mod editing;
mod records;
mod review;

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
