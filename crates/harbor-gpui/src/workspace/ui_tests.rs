mod connections;
mod history;
mod live_databases;
mod recovery;
mod tabs;
mod windows;

use super::*;
use gpui_kit::{TestAppContext, base::Root, component::WindowExt, test::TestWindowExt};

fn sqlite_connection(id: &str, name: &str) -> Connection {
    use harbor_core::{
        profiles::{ConnectionProfile, ProfileStore},
        session::DatabaseSession,
    };
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.json"));
    store
        .save_profile(
            ConnectionProfile::sqlite(id.into(), name.into(), ":memory:".into()),
            None,
            false,
        )
        .unwrap();
    let (session, info) = DatabaseSession::connect(&store, id, None).unwrap();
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
    Connection {
        profile_id: id.into(),
        database: info.selected_database.clone(),
        info: Arc::new(info),
        session,
    }
}

async fn sqlite_workspace(
    cx: &mut TestAppContext,
) -> (gpui::AnyWindowHandle, Entity<Workspace>, gpui::SharedString) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;
    let connection = sqlite_connection("local", "Local");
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
    let id = gpui::SharedString::from(format!("table:{:?}", ("main", "items")));
    cx.wait_for(handle.into(), timeout, |w, _| {
        w.try_find(id.clone()).is_some()
    })
    .await;
    (handle.into(), workspace, id)
}
