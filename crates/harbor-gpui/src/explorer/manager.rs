#[cfg(test)]
mod tests;
mod view;
use super::*;
use crate::components::{dialog_action, dialog_footer, hint};
use gpui_kit::component::{
    Selectable,
    input::{Textarea, TextareaState},
    scroll::ScrollableElement,
    tab::{Tab, TabBar},
};
use gpui_kit::{ScrollAnchor, ScrollHandle, assets::IconName};
use harbor_core::profiles::{ConnectionProfile, DatabaseBackend, TlsMode};
use std::collections::BTreeMap;

const NAME: &str = "Connection name";
const SQLITE_PATH: &str = "SQLite database path";
const HOST: &str = "Host";
const PORT: &str = "Port";
const USER: &str = "Username";
const DATABASE: &str = "Default database";
const CA: &str = "CA certificate path";
const PASSWORD: &str = "Password";
const QUERY: &str = "Query timeout (seconds)";
const TIMEOUT: &str = "Connection timeout (seconds)";
const WRITE: &str = "Write timeout (seconds)";
const SOCKET: &str = "Unix socket path";
const INIT: &str = "Session initialization SQL";
const CERT: &str = "Client certificate path";
const KEY: &str = "Client private key path";
const KEEPALIVE: &str = "TCP keepalive (seconds)";
const DEV_PASSWORDS: bool = cfg!(all(debug_assertions, target_os = "macos"));

#[derive(PartialEq)]
struct Fields {
    backend: DatabaseBackend,
    text: BTreeMap<&'static str, String>,
    init_sql: String,
    tls: bool,
    production: bool,
    read_only: bool,
    compression: bool,
    save_pass: bool,
}

fn advanced_field(key: &str) -> bool {
    matches!(
        key,
        QUERY | TIMEOUT | WRITE | SOCKET | CERT | KEY | KEEPALIVE | INIT
    )
}

fn optional(value: Option<impl ToString>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

impl Fields {
    fn from_profile(profile: Option<&ConnectionProfile>) -> Self {
        let mut text = BTreeMap::from([
            (NAME, String::new()),
            (SQLITE_PATH, String::new()),
            (HOST, "127.0.0.1".into()),
            (PORT, "3306".into()),
            (USER, "root".into()),
            (DATABASE, String::new()),
            (CA, String::new()),
            (PASSWORD, String::new()),
            (QUERY, "30".into()),
            (TIMEOUT, "8".into()),
            (WRITE, String::new()),
            (SOCKET, String::new()),
            (CERT, String::new()),
            (KEY, String::new()),
            (KEEPALIVE, String::new()),
        ]);
        if let Some(p) = profile {
            text.extend([
                (NAME, p.name.clone()),
                (SQLITE_PATH, p.sqlite_path.clone()),
                (HOST, p.host.clone()),
                (PORT, p.port.to_string()),
                (USER, p.username.clone()),
                (DATABASE, p.database.clone()),
                (CA, p.tls_ca_path.clone()),
                (QUERY, p.query_timeout_seconds.to_string()),
                (TIMEOUT, p.connect_timeout_seconds.to_string()),
                (WRITE, optional(p.write_timeout_seconds)),
                (SOCKET, p.socket_path.clone()),
                (CERT, p.tls_client_cert_path.clone()),
                (KEY, p.tls_client_key_path.clone()),
                (KEEPALIVE, optional(p.tcp_keepalive_seconds)),
            ]);
        }
        Self {
            backend: profile.map(|p| p.backend).unwrap_or_default(),
            text,
            init_sql: profile.map_or(String::new(), |p| p.init_sql.clone()),
            tls: profile.is_none_or(|p| p.tls_mode == TlsMode::Required),
            production: profile.is_some_and(|p| p.production),
            read_only: profile.is_some_and(|p| p.read_only),
            compression: profile.is_some_and(|p| p.compression),
            save_pass: false,
        }
    }

    fn validate(
        &self,
        id: &str,
        has_pass: bool,
    ) -> Result<ConnectionProfile, (&'static str, String)> {
        let val = |label| self.text[label].trim().to_owned();
        let seconds = |key| {
            val(key)
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=3600).contains(n))
                .ok_or_else(|| (key, "Enter a value from 1 to 3600 seconds.".to_string()))
        };
        if val(NAME).is_empty() {
            return Err((NAME, "Enter a connection name.".into()));
        }
        let validation_error = |message: String| {
            let field = if message.contains("startup SQL") {
                INIT
            } else if self.backend == DatabaseBackend::Sqlite {
                SQLITE_PATH
            } else if self.backend == DatabaseBackend::Postgres
                && !val(SOCKET).is_empty()
                && !val(SOCKET).starts_with('/')
            {
                SOCKET
            } else if message.contains("certificate") {
                CERT
            } else {
                HOST
            };
            (field, message)
        };
        if self.backend == DatabaseBackend::Sqlite {
            let mut profile =
                ConnectionProfile::sqlite(id.into(), val(NAME), self.text[SQLITE_PATH].clone());
            profile.query_timeout_seconds = seconds(QUERY)?;
            profile.production = self.production;
            profile.read_only = self.read_only;
            profile.init_sql = self.init_sql.trim().into();
            profile
                .validate_connection_settings()
                .map_err(validation_error)?;
            return Ok(profile);
        }
        for (key, message) in [
            (HOST, "Enter a host name or IP address."),
            (USER, "Enter a username."),
        ] {
            if val(key).is_empty() {
                return Err((key, message.into()));
            }
        }
        let port = val(PORT)
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| (PORT, "Enter a port from 1 to 65535.".to_string()))?;
        let optional_seconds = |key| (!val(key).is_empty()).then(|| seconds(key)).transpose();
        if val(CERT).is_empty() != val(KEY).is_empty() {
            return Err((
                if val(CERT).is_empty() { CERT } else { KEY },
                "Both client certificate and private key are required.".into(),
            ));
        }
        if self.save_pass && !has_pass && self.text[PASSWORD].is_empty() {
            return Err((PASSWORD, "Enter a password to save it.".into()));
        }
        let profile = ConnectionProfile {
            backend: self.backend,
            id: id.to_owned(),
            name: val(NAME),
            host: val(HOST),
            port,
            username: val(USER),
            database: val(DATABASE),
            sqlite_path: String::new(),
            tls_mode: if self.tls {
                TlsMode::Required
            } else {
                TlsMode::DisabledLocal
            },
            tls_ca_path: if self.tls { val(CA) } else { String::new() },
            query_timeout_seconds: seconds(QUERY)?,
            connect_timeout_seconds: seconds(TIMEOUT)?,
            write_timeout_seconds: if self.backend == DatabaseBackend::MySql {
                optional_seconds(WRITE)?
            } else {
                None
            },
            socket_path: val(SOCKET),
            tls_client_cert_path: val(CERT),
            tls_client_key_path: val(KEY),
            production: self.production,
            read_only: self.read_only,
            compression: self.compression,
            tcp_keepalive_seconds: optional_seconds(KEEPALIVE)?.map(|v| v as u32),
            init_sql: self.init_sql.trim().into(),
            password_valid: false,
        };
        profile
            .validate_connection_settings()
            .map_err(validation_error)?;
        Ok(profile)
    }
}

#[derive(Clone)]
enum Action {
    Close,
    New,
    Select(usize),
    Delete,
}

pub(super) struct Manager {
    store: ProfileStore,
    owner: WeakEntity<Explorer>,
    profiles: Vec<ConnectionProfile>,
    id: String,
    inputs: BTreeMap<&'static str, Entity<InputState>>,
    init: Entity<TextareaState>,
    baseline: Fields,
    backend: DatabaseBackend,
    tls: bool,
    production: bool,
    read_only: bool,
    compression: bool,
    save_pass: bool,
    saved_pass: bool,
    advanced: bool,
    profile_scroll: ScrollHandle,
    form_scroll: ScrollHandle,
    invalid_anchor: ScrollAnchor,
    busy: bool,
    checking: bool,
    status: String,
    failed: bool,
    invalid: Option<&'static str>,
    pending: Option<Action>,
    generation: u64,
}

impl Manager {
    pub(super) fn new(
        store: ProfileStore,
        owner: WeakEntity<Explorer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if let Some(explorer) = owner.upgrade() {
            cx.observe(&explorer, |_, _, cx| cx.notify()).detach();
        }
        let baseline = Fields::from_profile(None);
        let inputs: BTreeMap<_, _> = baseline
            .text
            .iter()
            .map(|(&key, val)| {
                (
                    key,
                    cx.new(|cx| {
                        InputState::new(window, cx)
                            .default_value(val.clone())
                            .placeholder(match key {
                                NAME => "e.g. Local development",
                                DATABASE | CA | WRITE | KEEPALIVE | CERT | KEY => "Optional",
                                _ => "",
                            })
                            .masked(key == PASSWORD)
                    }),
                )
            })
            .collect();
        let init = cx.new(|cx| TextareaState::new(window, cx).rows(3));
        for (&key, input) in &inputs {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.edited(key, cx);
                }
            })
            .detach();
        }
        cx.subscribe(&init, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.edited(INIT, cx);
            }
        })
        .detach();
        let loading = store.clone();
        let task = cx.background_spawn(async move { loading.list() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(profiles) => {
                        this.profiles = profiles;
                        this.select(Some(0), window, cx)
                    }
                    Err(error) => this.fail(error, cx),
                }
            });
        })
        .detach();
        let form_scroll = ScrollHandle::new();
        Self {
            store,
            owner,
            profiles: vec![],
            inputs,
            init,
            backend: baseline.backend,
            baseline,
            id: uuid::Uuid::new_v4().to_string(),
            tls: true,
            production: false,
            read_only: false,
            compression: false,
            save_pass: false,
            saved_pass: false,
            advanced: false,
            profile_scroll: ScrollHandle::new(),
            invalid_anchor: ScrollAnchor::for_handle(form_scroll.clone()),
            form_scroll,
            busy: true,
            checking: false,
            status: "Loading profiles…".into(),
            failed: false,
            invalid: None,
            pending: None,
            generation: 0,
        }
    }

    fn fields(&self, cx: &App) -> Fields {
        Fields {
            backend: self.backend,
            text: self
                .inputs
                .iter()
                .map(|(&key, input)| (key, input.read(cx).value().to_string()))
                .collect(),
            init_sql: self.init.read(cx).value().to_string(),
            tls: self.tls,
            production: self.production,
            read_only: self.read_only,
            compression: self.compression,
            save_pass: self.save_pass,
        }
    }

    fn edited(&mut self, key: &'static str, cx: &mut Context<Self>) {
        if self.invalid == Some(key) || (!self.failed && !self.status.is_empty()) {
            self.invalid = None;
            self.failed = false;
            self.status.clear();
            cx.notify();
        }
    }

    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.failed = true;
        self.status = message;
        cx.notify();
    }

    fn select(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let profile = index.and_then(|i| {
            self.profile_scroll.scroll_to_item(i);
            self.profiles.get(i)
        });
        self.id = profile.map_or_else(|| uuid::Uuid::new_v4().to_string(), |p| p.id.clone());
        self.baseline = Fields::from_profile(profile);
        self.backend = self.baseline.backend;
        self.save_pass = false;
        self.saved_pass = false;
        self.production = self.baseline.production;
        self.read_only = self.baseline.read_only;
        self.compression = self.baseline.compression;
        self.tls = self.baseline.tls;
        self.advanced = false;
        self.form_scroll.set_offset(Default::default());
        self.invalid = None;
        self.status.clear();
        self.failed = false;
        self.generation += 1;
        for (&k, value) in &self.baseline.text {
            self.inputs[&k].update(cx, |input, cx| input.set_value(value.clone(), window, cx));
        }
        self.init.update(cx, |input, cx| {
            input.set_value(self.baseline.init_sql.clone(), window, cx)
        });
        self.checking = profile.is_some() && self.backend.uses_password();
        if self.checking {
            let token = self.generation;
            let store = self.store.clone();
            let id = self.id.clone();
            let task = cx.background_spawn(async move { store.has_password(&id) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    if token != this.generation {
                        return;
                    }
                    this.checking = false;
                    match result {
                        Ok(saved) => this.saved_pass = saved,
                        Err(err) => this.fail(
                            format!(
                                "Password storage unavailable. You can still type a password. {err}"
                            ),
                            cx,
                        ),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.take().is_some() {
            cx.notify();
            return;
        }
        self.request(Action::Close, window, cx)
    }

    fn request(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Action::Select(index) = action
            && self.profiles[index].id == self.id
        {
            return;
        }
        if matches!(action, Action::Delete) || self.fields(cx) != self.baseline {
            self.pending = Some(action);
            cx.notify();
        } else {
            self.act(action, window, cx)
        }
    }

    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.pending = None;
        match action {
            Action::Close => window.close_dialog(cx),
            Action::New => self.select(None, window, cx),
            Action::Select(i) => self.select(Some(i), window, cx),
            Action::Delete => self.remove(true, window, cx),
        }
    }

    fn remove(&mut self, profile: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let store = self.store.clone();
        let id = self.id.clone();
        self.failed = false;
        self.status = if profile {
            "Deleting profile…"
        } else {
            "Removing saved password…"
        }
        .into();
        self.busy = true;
        cx.notify();
        let task = cx.background_spawn(async move {
            if profile {
                store.delete_profile(&id).map(Some)
            } else {
                store.forget_password(&id).map(|()| None)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let _ = this.update_in(cx, |this, w, cx| {
                this.busy = false;
                this.failed = false;
                match outcome {
                    Ok(Some(profiles)) => {
                        this.profiles = profiles;
                        this.select(Some(0), w, cx);
                        this.status = "Connection profile deleted.".into()
                    }
                    Ok(None) => {
                        this.save_pass = false;
                        this.saved_pass = false;
                        this.baseline.save_pass = false;
                        this.status = "Saved password removed.".into()
                    }
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install_connection(
        &mut self,
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        if !self.can_connect(cx) {
            return self.fail("Finish the current edit before connecting.".into(), cx);
        }
        owner.update(cx, |_, cx| cx.emit(Event::Connect(connection)));
        window.close_dialog(cx);
    }

    fn can_connect(&self, cx: &App) -> bool {
        self.owner
            .upgrade()
            .is_some_and(|explorer| explorer.read(cx).connect_allowed)
    }

    fn submit(&mut self, login: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.checking {
            return;
        }
        if login && !self.can_connect(cx) {
            return self.fail("Finish the current edit before connecting.".into(), cx);
        }
        let fields = self.fields(cx);
        self.pending = None;
        self.invalid = None;
        let profile = match fields.validate(&self.id, self.saved_pass) {
            Ok(profile) => profile,
            Err((key, message)) => {
                self.invalid = Some(key);
                self.advanced = advanced_field(key);
                self.invalid_anchor.scroll_to(window, cx);
                if key == INIT {
                    let init = self.init.clone();
                    window.on_next_frame(move |w, cx| {
                        init.update(cx, |input, cx| input.focus(w, cx))
                    });
                } else {
                    let input = self.inputs[key].clone();
                    window.on_next_frame(move |w, cx| {
                        input.update(cx, |input, cx| input.focus(w, cx))
                    });
                }
                return self.fail(message, cx);
            }
        };
        let same = self
            .profiles
            .iter()
            .find(|p| p.id == profile.id)
            .is_some_and(|p| p.same_endpoint(&profile));
        let uses_password = self.backend.uses_password();
        let use_saved = uses_password && same && self.saved_pass;
        let password = fields.text[PASSWORD].clone();
        let stored = uses_password && fields.save_pass && !password.is_empty();
        let store = self.store.clone();
        self.status = if login {
            format!("Connecting to {}…", profile.name)
        } else {
            "Saving connection profile…".into()
        };
        self.failed = false;
        self.busy = true;
        cx.notify();
        let task = cx.background_spawn(async move {
            let id = profile.id.clone();
            let updated = store.save_profile(profile, stored.then(|| password.clone()), stored)?;
            let connected = login.then(|| {
                connect(
                    &store,
                    id,
                    (uses_password && (!password.is_empty() || !use_saved)).then_some(password),
                )
            });
            Ok::<_, String>((updated, connected))
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let _ = this.update_in(cx, |this, w, cx| {
                this.busy = false;
                let (profiles, result) = match outcome {
                    Ok(pair) => pair,
                    Err(e) => return this.fail(e, cx),
                };
                this.profiles = profiles;
                if let Some(index) = this.profiles.iter().position(|p| p.id == this.id) {
                    this.profile_scroll.scroll_to_item(index);
                }
                this.saved_pass = stored || use_saved;
                if stored {
                    this.inputs[PASSWORD].update(cx, |p, cx| p.set_value("", w, cx))
                }
                this.baseline = this.fields(cx);
                this.status = "Connection profile saved.".into();
                if let Some(result) = result {
                    match result {
                        Ok(connection) => this.install_connection(connection, w, cx),
                        Err(error) => this.fail(format!("Could not connect. {error}"), cx),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
