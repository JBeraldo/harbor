extern crate gpui_kit as gpui;

mod appearance;
mod background;
mod components;
mod console;
mod explorer;
mod grid;
mod settings;
mod tables;
mod workspace;

use gpui_kit::{
    App, AppContext, Bounds, TaskExt, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, prelude::*, px, size, transparent_black,
};
use harbor_core::{connection::ConnectionInfo, database::EqualityFilter, session::DatabaseSession};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};
use workspace::{Event, Workspace};

#[derive(Clone)]
pub struct Connection {
    pub profile_id: String,
    pub info: Arc<ConnectionInfo>,
    pub session: Arc<DatabaseSession>,
    pub database: Option<String>,
}

impl Connection {
    fn can_edit_rows(&self, spec: &TableSpec) -> bool {
        !spec.view && !self.session.read_only()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TableSpec {
    pub database: String,
    pub schema: Option<String>,
    pub table: String,
    pub view: bool,
    pub ddl: bool,
    #[serde(rename = "appliedFilter")]
    pub filter: String,
    pub sort_column: Option<String>,
    pub sort_descending: bool,
    pub page_size: usize,
    #[serde(skip)]
    pub cell_filters: Vec<harbor_core::database::CellFilter>,
    #[serde(skip)]
    pub equality_filters: Vec<EqualityFilter>,
}

impl TableSpec {
    fn namespace(&self) -> harbor_core::session::Namespace<'_> {
        harbor_core::session::Namespace {
            database: Some(&self.database),
            schema: self.schema.as_deref(),
        }
    }

    fn qualifier(&self) -> &str {
        self.schema.as_deref().unwrap_or(&self.database)
    }
}

impl Default for TableSpec {
    fn default() -> Self {
        Self {
            database: String::new(),
            schema: None,
            table: String::new(),
            view: false,
            ddl: false,
            filter: String::new(),
            sort_column: None,
            sort_descending: false,
            page_size: 100,
            equality_filters: Vec::new(),
            cell_filters: Vec::new(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    static CONFIG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let parent =
                dirs::config_dir().expect("Unable to locate the OS configuration directory");
            migrate_config(&parent).expect("Unable to migrate Harbor configuration")
        })
        .clone()
}

fn migrate_config(parent: &std::path::Path) -> std::io::Result<PathBuf> {
    let target = parent.join("io.jberaldo.harbor");
    let legacy = parent.join("com.example.harbor");
    if target.exists() || !legacy.is_dir() {
        return Ok(target);
    }
    std::fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    for entry in std::fs::read_dir(&legacy)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), staging.path().join(entry.file_name()))?;
        }
    }
    match std::fs::rename(staging.path(), &target) {
        Ok(()) => (),
        Err(_) if target.is_dir() => (),
        Err(error) => return Err(error),
    }
    Ok(target)
}

fn open_workspace(primary: bool, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1440.), px(900.)),
            cx,
        ))),
        window_min_size: Some(size(px(980.), px(640.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Harbor".into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: cfg!(target_os = "macos")
                .then(|| gpui::point(px(19.), px(22.))),
        }),
        app_owns_titlebar_drag: cfg!(target_os = "macos"),
        window_background: if cfg!(any(target_os = "macos", target_os = "linux")) {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        },
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        appearance::observe(window);
        let view = cx.new(|cx| Workspace::new(primary, window, cx));
        cx.new(|cx| {
            let root = gpui_kit::base::Root::new(view, window, cx);
            if cfg!(any(target_os = "macos", target_os = "linux")) {
                root.bg(transparent_black())
            } else {
                root
            }
        })
    })
    .detach_and_log_err(cx);
}

fn init(cx: &mut App) {
    gpui_kit::init(cx);
    appearance::init(cx);
    workspace::init_quit(cx);
    workspace::bind_keys(cx);
    #[cfg(target_os = "macos")]
    workspace::set_macos_menus(cx);
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                } else {
                    workspace::close_next_for_quit(cx);
                }
            })
            .detach();
            open_workspace(true, cx);
            cx.activate(true);
        });
}

#[cfg(test)]
fn postgres_test_connection() -> Connection {
    use harbor_core::profiles::{ConnectionProfile, ProfileStore};
    use tokio_postgres::config::Host;
    let config = std::env::var("POSTGRES_TEST_URL")
        .unwrap()
        .parse::<tokio_postgres::Config>()
        .unwrap();
    let Host::Tcp(host) = &config.get_hosts()[0] else {
        panic!("Use a TCP test URL")
    };
    let ca = std::env::var("POSTGRES_TEST_CA").ok();
    let profile: ConnectionProfile = serde_json::from_value(serde_json::json!({
        "id": "pg", "name": "PostgreSQL", "backend": "postgres",
        "host": host, "port": config.get_ports().first().copied().unwrap_or(5432),
        "username": config.get_user().unwrap(), "database": config.get_dbname().unwrap(),
        "tlsMode": if ca.is_some() { "required" } else { "disabledLocal" },
        "tlsCaPath": ca.unwrap_or_default()
    }))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.json"));
    store.save_profile(profile, None, false).unwrap();
    let password = String::from_utf8(config.get_password().unwrap_or_default().into()).unwrap();
    let (session, info) = DatabaseSession::connect(&store, "pg", Some(password)).unwrap();
    Connection {
        profile_id: "pg".into(),
        database: info.selected_database.clone(),
        info: Arc::new(info),
        session: Arc::new(session),
    }
}

#[cfg(test)]
mod identity_tests {
    #[test]
    fn copies_previous_settings_once_without_overwriting_either_directory() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("com.example.harbor");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("connections.json"), "original").unwrap();
        std::fs::write(old.join("workspace-gpui.json"), "drafts").unwrap();

        let new = super::migrate_config(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(new.join("connections.json")).unwrap(),
            "original"
        );
        assert_eq!(
            std::fs::read_to_string(new.join("workspace-gpui.json")).unwrap(),
            "drafts"
        );
        std::fs::write(new.join("connections.json"), "updated").unwrap();
        super::migrate_config(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(new.join("connections.json")).unwrap(),
            "updated"
        );
        assert_eq!(
            std::fs::read_to_string(old.join("connections.json")).unwrap(),
            "original"
        );
    }
}
