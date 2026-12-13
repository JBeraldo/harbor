extern crate gpui_kit as gpui;

mod appearance;
mod console;
mod explorer;
mod grid;
mod tables;
mod workspace;

use gpui_kit::{
    App, AppContext, Bounds, TaskExt, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, prelude::*, px, size, transparent_black,
};
use harbor_core::{connection::ConnectionInfo, database::EqualityFilter, session::DatabaseSession};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};
use workspace::Workspace;

#[derive(Clone)]
pub struct Connection {
    pub profile_id: String,
    pub info: Arc<ConnectionInfo>,
    pub session: Arc<DatabaseSession>,
    pub database: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TableSpec {
    pub database: String,
    pub table: String,
    pub ddl: bool,
    #[serde(rename = "appliedFilter")]
    pub filter: String,
    pub sort_column: Option<String>,
    pub sort_descending: bool,
    pub page_size: usize,
    #[serde(skip)]
    pub equality_filters: Vec<EqualityFilter>,
}

impl Default for TableSpec {
    fn default() -> Self {
        Self {
            database: String::new(),
            table: String::new(),
            ddl: false,
            filter: String::new(),
            sort_column: None,
            sort_descending: false,
            page_size: 100,
            equality_filters: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub enum Event {
    Changed,
    Connected(Connection),
    Disconnected,
    Manage,
    RequestDisconnect,
    Database(Option<String>),
    SelectDatabase(String),
    DatabaseUnknown,
    DatabaseFailed,
    OpenTable {
        database: String,
        table: String,
        ddl: bool,
    },
    Related(TableSpec),
    NewWindow,
    NewConsole(String),
    OpenSaved {
        sql: String,
        profile_id: String,
        database: Option<String>,
        name: String,
    },
    DockRight(bool),
    HideExplorer,
    OutputLayout(bool, f32),
    Message(String),
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .expect("Unable to locate the OS configuration directory")
        .join("com.example.harbor")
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
                }
            })
            .detach();
            open_workspace(true, cx);
            cx.activate(true);
        });
}
