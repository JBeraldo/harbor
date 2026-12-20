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
        use harbor_core::session::Decision;
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let old = owner
            .read(cx)
            .connection
            .as_ref()
            .map(|c| c.session.clone());
        let decision = old.as_ref().map_or(Decision::Allow, |s| s.policy().switch);
        if !self.can_connect(cx) || decision == Decision::Block {
            return self.fail(
                "The current session is busy or has pending changes.".into(),
                cx,
            );
        }
        if decision == Decision::Allow {
            owner.update(cx, |owner, cx| owner.connected(connection, cx));
            window.close_dialog(cx);
            return;
        }
        self.busy = true;
        let answer = crate::components::confirm(
            window,
            "Switch connections with unknown transaction state?",
            Some("Switching may roll back uncommitted changes."),
            "Switch",
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let confirmed = answer.await;
            let _ = view.update_in(cx, |this, w, cx| {
                this.busy = false;
                cx.notify();
                if !confirmed {
                    return;
                }
                let still_allowed = old
                    .as_ref()
                    .zip(owner.read(cx).connection.as_ref())
                    .is_some_and(|(old, current)| {
                        Arc::ptr_eq(old, &current.session) && old.policy().switch != Decision::Block
                    });
                if !this.can_connect(cx) || !still_allowed {
                    return this.fail(
                        "The current session changed. Try connecting again.".into(),
                        cx,
                    );
                }
                owner.update(cx, |owner, cx| owner.connected(connection, cx));
                w.close_dialog(cx);
            });
        })
        .detach();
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
            return self.fail("Wait for current operations to finish and apply or discard staged table changes before connecting.".into(), cx);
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

impl Manager {
    fn editing_locked(&self) -> bool {
        self.busy || self.pending.is_some()
    }

    fn field_label(&self, cx: &App, key: &'static str) -> Stateful<Div> {
        div()
            .id(key)
            .text_size(px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .when(self.invalid == Some(key), |label| {
                label
                    .text_color(cx.theme().danger)
                    .anchor_scroll(Some(self.invalid_anchor.clone()))
            })
            .child(
                if key == DATABASE && self.backend == DatabaseBackend::Postgres {
                    "Database (blank uses username)"
                } else {
                    key
                },
            )
    }

    fn field(&self, cx: &App, key: &'static str) -> Div {
        v_flex()
            .flex_none()
            .min_w_0()
            .gap_1()
            .child(self.field_label(cx, key))
            .child(
                Input::new(&self.inputs[key])
                    .aria_label(key)
                    .disabled(self.editing_locked())
                    .when(self.invalid == Some(key), |input| {
                        input.border_color(cx.theme().danger)
                    }),
            )
    }

    fn pair(&self, cx: &App, a: &'static str, b: &'static str) -> Div {
        h_flex()
            .items_start()
            .gap_3()
            .flex_none()
            .child(self.field(cx, a).flex_1())
            .child(self.field(cx, b).flex_1())
    }

    fn switch(
        &self,
        label: &'static str,
        field: fn(&mut Self) -> &mut bool,
        value: bool,
        cx: &Context<Self>,
    ) -> Checkbox {
        Checkbox::new(label)
            .checked(value)
            .label(label)
            .text_size(px(13.))
            .disabled(self.editing_locked())
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                *field(this) = *checked;
                this.edited(label, cx);
                cx.notify();
            }))
    }

    fn choose_backend(
        &mut self,
        backend: DatabaseBackend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.backend == backend {
            return;
        }
        for (key, mysql, postgres) in [(PORT, "3306", "5432"), (USER, "root", "postgres")] {
            let (old, new) = match backend {
                DatabaseBackend::Postgres => (mysql, postgres),
                DatabaseBackend::MySql => (postgres, mysql),
                DatabaseBackend::Sqlite => break,
            };
            if self.inputs[key].read(cx).value() == old {
                self.inputs[key].update(cx, |input, cx| input.set_value(new, window, cx));
            }
        }
        self.inputs[PASSWORD].update(cx, |input, cx| input.set_value("", window, cx));
        self.save_pass = false;
        self.compression = false;
        self.backend = backend;
        self.invalid = None;
        self.status.clear();
        cx.notify();
    }

    fn credentials(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_none()
            .gap_1()
            .child(self.pair(cx, USER, PASSWORD))
            .child(
                h_flex()
                    .gap_2()
                    .min_h(px(26.))
                    .child(self.switch(
                        "Save typed password",
                        |s| &mut s.save_pass,
                        self.save_pass,
                        cx,
                    ))
                    .when(self.saved_pass, |r| {
                        r.child(div().flex_1())
                            .child(hint(cx, "Password saved"))
                            .child(
                                Button::new("forget")
                                    .small()
                                    .ghost()
                                    .label("Forget password")
                                    .disabled(self.editing_locked() || self.checking)
                                    .on_click(cx.listener(|s, _, w, cx| s.remove(false, w, cx))),
                            )
                    }),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(if DEV_PASSWORDS {
                        cx.theme().warning
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(if DEV_PASSWORDS {
                        "This development build saves passwords in an unencrypted local file."
                    } else {
                        "Saved passwords use your system keyring."
                    }),
            )
    }

    fn browse_sqlite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .set_title("Open SQLite database")
                .pick_file()
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                cx.notify();
                let Some(file) = file else { return };
                let Some(path) = file.path().to_str() else {
                    return this.fail("Choose a UTF-8 file path.".into(), cx);
                };
                this.inputs[SQLITE_PATH].update(cx, |input, cx| {
                    input.set_value(path.to_owned(), window, cx);
                });
                this.status.clear();
                this.invalid = None;
            });
        })
        .detach();
    }

    fn sqlite_fields(&self, cx: &Context<Self>) -> impl IntoElement {
        let hint = if self.read_only {
            "Choose an existing database file."
        } else {
            "Enter an absolute path to open or create a database, or :memory: for a temporary database."
        };
        v_flex()
            .flex_none()
            .gap_1()
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .child(self.field(cx, SQLITE_PATH).flex_1())
                    .child(
                        Button::new("browse-sqlite")
                            .label("Browse…")
                            .rounded(px(8.))
                            .icon(icon(IconName::FolderOpen))
                            .disabled(self.editing_locked())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.browse_sqlite(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(hint),
            )
    }

    fn connection_fields(&self, saved: bool, cx: &Context<Self>) -> impl IntoElement {
        let sqlite = self.backend == DatabaseBackend::Sqlite;
        let mut fields = v_flex().flex_none().gap(px(9.));
        if !saved {
            let engines = [
                ("backend-mysql", DatabaseBackend::MySql),
                ("backend-postgres", DatabaseBackend::Postgres),
                ("backend-sqlite", DatabaseBackend::Sqlite),
            ];
            fields = fields.child(
                ButtonGroup::new("database-type")
                    .disabled(self.editing_locked())
                    .w_full()
                    .children(engines.into_iter().map(|(id, backend)| {
                        let selected = self.backend == backend;
                        Button::new(id)
                            .flex_1()
                            .h(px(30.))
                            .label(backend_name(backend))
                            .selected(selected)
                            .when(selected, |b| {
                                b.bg(cx.theme().list_active).text_color(cx.theme().link)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_backend(backend, window, cx)
                            }))
                    })),
            );
        }
        if sqlite {
            fields = fields
                .child(self.field(cx, NAME))
                .child(self.sqlite_fields(cx));
        } else {
            fields = fields
                .child(self.pair(cx, NAME, DATABASE))
                .child(
                    h_flex()
                        .gap_3()
                        .child(self.field(cx, HOST).flex_1())
                        .child(self.field(cx, PORT).w(px(112.))),
                )
                .child(self.credentials(cx))
                .child(
                    h_flex()
                        .gap_3()
                        .min_h(px(32.))
                        .child(self.switch("Verified TLS", |s| &mut s.tls, self.tls, cx))
                        .when(self.tls, |r| r.child(self.field(cx, CA).flex_1()))
                        .when(!self.tls, |r| {
                            r.child(
                                hint(cx, "Unencrypted connections are limited to localhost.")
                                    .text_color(cx.theme().warning),
                            )
                        }),
                );
        }
        fields.child(
            h_flex()
                .items_start()
                .gap_3()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    self.switch("Production", |s| &mut s.production, self.production, cx)
                        .flex_1()
                        .child(hint(cx, "Confirm writes in the SQL console.")),
                )
                .child(
                    self.switch("Read-only", |s| &mut s.read_only, self.read_only, cx)
                        .flex_1()
                        .child(hint(cx, "Block writes and startup SQL.")),
                ),
        )
    }

    fn advanced_fields(&self, cx: &Context<Self>) -> impl IntoElement {
        let mut fields = v_flex().flex_none().gap_3();
        if self.backend == DatabaseBackend::Sqlite {
            fields = fields.child(self.field(cx, QUERY));
        } else {
            let postgres = self.backend == DatabaseBackend::Postgres;
            fields = fields
                .child(self.pair(cx, QUERY, TIMEOUT))
                .child(if postgres {
                    self.field(cx, KEEPALIVE)
                } else {
                    self.pair(cx, WRITE, KEEPALIVE)
                })
                .child(v_flex().gap_1().child(self.field(cx, SOCKET)).child(hint(
                    cx,
                    if postgres {
                        "Use the socket directory for a local connection without TCP or TLS."
                    } else {
                        "A local Unix socket bypasses TCP and TLS."
                    },
                )))
                .child(self.pair(cx, CERT, KEY))
                .when(!postgres, |r| {
                    r.child(self.switch(
                        "Enable protocol compression",
                        |s| &mut s.compression,
                        self.compression,
                        cx,
                    ))
                });
        }
        fields.child(
            v_flex()
                .gap_1()
                .child(self.field_label(cx, INIT))
                .child(
                    Textarea::new(&self.init)
                        .aria_label(INIT)
                        .disabled(self.editing_locked()),
                )
                .child(hint(cx, "Runs when each database session opens.")),
        )
    }

    fn form(&self, saved: bool, cx: &Context<Self>) -> impl IntoElement {
        let error_tab = self.invalid.map(advanced_field);
        let tab = |label: &'static str, advanced| {
            Tab::new()
                .label(label)
                .when(error_tab == Some(advanced), |tab| {
                    tab.aria_label(format!("{label}, invalid field"))
                        .suffix(icon(IconName::CircleAlert).text_color(cx.theme().danger))
                })
        };
        let kind = if saved {
            backend_name(self.backend)
        } else {
            "New profile"
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                TabBar::new("profile-tabs")
                    .underline()
                    .selected_index(usize::from(self.advanced))
                    .ml_1()
                    .child(tab("Connection", false))
                    .child(tab("Advanced", true))
                    .suffix(hint(cx, kind))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.advanced = *index == 1;
                        this.form_scroll.set_offset(Default::default());
                        cx.notify();
                    })),
            )
            .child(
                v_flex()
                    .id("profile-form")
                    .flex_1()
                    .min_h_0()
                    .pt_3()
                    .pb_1()
                    .pl_1()
                    .pr_3()
                    .overflow_y_scroll()
                    .track_scroll(&self.form_scroll)
                    .vertical_scrollbar(&self.form_scroll)
                    .when(self.advanced, |r| r.child(self.advanced_fields(cx)))
                    .when(!self.advanced, |r| {
                        r.child(self.connection_fields(saved, cx))
                    }),
            )
    }

    fn profile_row(&self, index: usize, profile: &ConnectionProfile, cx: &Context<Self>) -> Button {
        let selected = profile.id == self.id;
        let (symbol, address) = if profile.backend == DatabaseBackend::Sqlite {
            (IconName::Database, profile.sqlite_path.clone())
        } else {
            (
                IconName::Server,
                format!("{}@{}:{}", profile.username, profile.host, profile.port),
            )
        };
        let mut detail = format!(
            "{} · {} · {address}",
            profile.name,
            backend_name(profile.backend)
        );
        if profile.production {
            detail.push_str(" · Production");
        }
        let tint = if selected {
            cx.theme().link
        } else {
            cx.theme().muted_foreground
        };
        Button::new(("profile", index))
            .ghost()
            .w_full()
            .h(px(52.))
            .px_2()
            .rounded(px(8.))
            .disabled(self.editing_locked())
            .aria_selected(selected)
            .accessibility_label(detail.clone())
            .tooltip(detail)
            .when(selected, |s| s.bg(cx.theme().list_active))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(icon(symbol).with_size(px(16.)).text_color(tint))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .truncate()
                                    .child(profile.name.clone()),
                            )
                            .child(hint(cx, address).truncate()),
                    )
                    .when(profile.production, |r| {
                        r.child(icon(IconName::CircleAlert).text_color(cx.theme().warning))
                    }),
            )
            .on_click(cx.listener(move |this, _, w, cx| this.request(Action::Select(index), w, cx)))
    }

    fn profiles(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(220.))
            .h_full()
            .p_2()
            .gap_2()
            .rounded(px(10.))
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .px_2()
                    .h(px(24.))
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Saved connections"),
                    )
                    .child(hint(cx, self.profiles.len().to_string())),
            )
            .child(
                v_flex()
                    .id("profile-list")
                    .flex_1()
                    .min_h_0()
                    .gap_1()
                    .when(self.profiles.is_empty() && !self.busy, |r| {
                        r.child(
                            v_flex()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .flex_1()
                                .text_color(cx.theme().muted_foreground)
                                .child(icon(IconName::Database).with_size(px(24.)))
                                .child(hint(cx, "No saved connections")),
                        )
                    })
                    .children(
                        self.profiles
                            .iter()
                            .enumerate()
                            .map(|(i, p)| self.profile_row(i, p, cx)),
                    )
                    .overflow_y_scroll()
                    .track_scroll(&self.profile_scroll)
                    .vertical_scrollbar(&self.profile_scroll),
            )
            .child(
                Button::new("new-profile")
                    .h(px(32.))
                    .label("New connection")
                    .icon(icon(IconName::Plus))
                    .rounded(px(8.))
                    .disabled(self.editing_locked())
                    .on_click(cx.listener(|this, _, w, cx| this.request(Action::New, w, cx))),
            )
    }

    fn feedback(&self, cx: &Context<Self>) -> Option<Div> {
        let (message, color, symbol) = match self.status.as_str() {
            "" if self.checking => (
                "Checking for a saved password…",
                cx.theme().link,
                IconName::Clock,
            ),
            "" if !self.can_connect(cx) => (
                "Finish current operations and resolve staged changes before connecting.",
                cx.theme().warning,
                IconName::CircleAlert,
            ),
            "" => return None,
            message if self.failed => (message, cx.theme().danger, IconName::CircleAlert),
            message if self.busy => (message, cx.theme().link, IconName::Clock),
            message => (message, cx.theme().success, IconName::CircleCheck),
        };
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .rounded(px(8.))
                .bg(color.opacity(0.08))
                .text_color(color)
                .px_3()
                .py_2()
                .child(icon(symbol))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_h(px(58.))
                        .child(message.to_owned())
                        .overflow_y_scrollbar(),
                ),
        )
    }

    fn footer(&self, saved: bool, cx: &Context<Self>) -> Div {
        let row = dialog_footer(cx).flex_none();
        if let Some(pending) = &self.pending {
            let deleting = matches!(pending, Action::Delete);
            return row
                .child(icon(IconName::CircleAlert).text_color(cx.theme().danger))
                .child(div().flex_1().child(
                    if deleting && self.backend == DatabaseBackend::Sqlite {
                        "Delete this profile? The SQLite database file will be kept."
                    } else if deleting {
                        "Delete this profile and its saved password?"
                    } else {
                        "Discard unsaved connection changes?"
                    },
                ))
                .child(
                    dialog_action("keep", if deleting { "Cancel" } else { "Keep editing" })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.pending = None;
                            cx.notify();
                        })),
                )
                .child(
                    dialog_action(
                        "confirm",
                        if deleting {
                            "Delete profile"
                        } else {
                            "Discard"
                        },
                    )
                    .danger()
                    .on_click(cx.listener(|s, _, w, cx| {
                        if let Some(action) = s.pending.take() {
                            s.act(action, w, cx)
                        }
                    })),
                );
        }
        row.when(saved, |r| {
            r.child(
                dialog_action("delete", "Delete profile…")
                    .ghost()
                    .icon(icon(IconName::Trash))
                    .disabled(self.busy)
                    .on_click(cx.listener(|s, _, w, cx| s.request(Action::Delete, w, cx))),
            )
        })
        .child(div().flex_1())
        .child(
            dialog_action("cancel", "Cancel")
                .ghost()
                .disabled(self.busy)
                .on_click(cx.listener(|s, _, w, cx| s.request_close(w, cx))),
        )
        .child(
            dialog_action("save", "Save profile")
                .disabled(self.busy || self.checking)
                .on_click(cx.listener(|s, _, w, cx| s.submit(false, w, cx))),
        )
        .child(
            dialog_action("connect", "Save and connect")
                .primary()
                .disabled(self.busy || self.checking || !self.can_connect(cx))
                .on_click(cx.listener(|s, _, w, cx| s.submit(true, w, cx))),
        )
    }
}

fn backend_name(backend: DatabaseBackend) -> &'static str {
    match backend {
        DatabaseBackend::MySql => "MySQL / MariaDB",
        DatabaseBackend::Postgres => "PostgreSQL",
        DatabaseBackend::Sqlite => "SQLite",
    }
}

impl Render for Manager {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let saved = self.profiles.iter().any(|p| p.id == self.id);
        v_flex()
            .h((w.viewport_size().height - px(135.)).min(px(552.)))
            .gap_3()
            .text_size(px(13.))
            .child(
                h_flex()
                    .items_start()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .child(self.profiles(cx))
                    .child(self.form(saved, cx)),
            )
            .when(self.pending.is_none(), |r| r.children(self.feedback(cx)))
            .child(self.footer(saved, cx))
    }
}

#[cfg(test)]
mod tests {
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
}
