use super::{actions::Object, *};
use crate::components::{dialog_action, dialog_footer, open_dialog};
use gpui_kit::component::{
    IndexPath,
    radio::{Radio, RadioGroup},
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
};
use harbor_core::explorer::alter::{can_alter, column_values};
use std::collections::BTreeMap;
type Values = BTreeMap<String, String>;
type Picker = SearchableVec<String>;
enum Control {
    Text(Entity<InputState>),
    Select(Entity<SelectState<Picker>>),
    Radio(Vec<String>),
    Check,
}
struct Field {
    label: &'static str,
    control: Control,
}
struct AlterDialog {
    engine: DatabaseEngine,
    object: Object,
    fields: Vec<Field>,
    original: Values,
    values: Values,
    loading: bool,
    error: Option<String>,
    eligible: bool,
}
impl AlterDialog {
    fn change(&mut self, k: &str, v: String, cx: &mut Context<Self>) {
        self.values.insert(k.into(), v);
        self.error = None;
        cx.notify();
    }
    fn setup(
        &mut self,
        engine: DatabaseEngine,
        mut data: Values,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut rows = vec![];
        let mut add =
            |label: &'static str, value: String, kind: &'static str, options: Vec<String>| {
                let mut options = options;
                let control = match kind {
                    "check" => Control::Check,
                    "radio" => Control::Radio(options),
                    "select" => {
                        if !options.contains(&value) {
                            options.insert(0, value.clone());
                        }
                        let index = options.iter().position(|s| s == &value).map(IndexPath::new);
                        let state = cx.new(|cx| {
                            SelectState::new(SearchableVec::new(options), index, window, cx)
                                .searchable(true)
                        });
                        cx.subscribe(&state, move |this, _, event: &SelectEvent<Picker>, cx| {
                            if let SelectEvent::Confirm(Some(v)) = event {
                                this.change(label, v.clone(), cx)
                            }
                        })
                        .detach();
                        Control::Select(state)
                    }
                    _ => {
                        let state =
                            cx.new(|cx| InputState::new(window, cx).default_value(value.clone()));
                        cx.subscribe(&state, move |this, input, event: &InputEvent, cx| {
                            if matches!(event, InputEvent::Change) {
                                let v = input.read(cx).value().to_string();
                                this.change(label, v, cx)
                            }
                        })
                        .detach();
                        Control::Text(state)
                    }
                };
                self.values.insert(label.into(), value);
                rows.push(Field { label, control });
            };
        let list = |s: &str| s.split(',').map(str::to_owned).collect::<Vec<_>>();
        let name = self.object.kind_and_name().1.to_owned();
        if !engine.capabilities().edit_properties {
            add("Name", name, "", vec![]);
            self.fields = rows;
            self.original = self.values.clone();
            return;
        }
        let first = data.remove("first").unwrap_or_default();
        let second = data.remove("second").unwrap_or_default();
        match &self.object {
            Object::Table(..) => {
                add("Name", name, "", vec![]);
                add("Comment", second, "", vec![]);
                add("Storage engine", first, "select", list(&data["engines"]));
                add(
                    "Collation",
                    data["collation"].clone(),
                    "select",
                    list(&data["collations"]),
                );
                add(
                    "Row format",
                    data["format"].clone(),
                    "select",
                    list("DEFAULT,DYNAMIC,COMPACT,COMPRESSED,REDUNDANT,FIXED"),
                );
                if let Some(n) = data.get("next") {
                    add("Next auto-increment", n.clone(), "", vec![]);
                }
                add("Checksum", data["checksum"].clone(), "check", vec![]);
                add(
                    "Apply collation",
                    "Table default".into(),
                    "radio",
                    list("Table default,Convert existing text"),
                );
            }
            Object::Database(..) => {
                let mut charsets: Vec<_> = data["collations"]
                    .split(',')
                    .filter_map(|c| c.split_once('_').map(|x| x.0.to_owned()))
                    .collect();
                charsets.dedup();
                add("Character set", first, "select", charsets);
                add("Collation", second, "select", list(&data["collations"]));
            }
            Object::Column(..) => {
                add("Name", name, "", vec![]);
                add(
                    "Type",
                    data["Type"].clone(),
                    "select",
                    list(
                        "tinyint,smallint,mediumint,int,bigint,decimal,float,double,char,varchar,text,mediumtext,longtext,binary,varbinary,blob,date,time,datetime,timestamp,year,json,bit",
                    ),
                );
                let mut charsets: Vec<_> = data["collations"]
                    .split(',')
                    .filter_map(|c| c.split_once('_').map(|x| x.0.to_owned()))
                    .collect();
                charsets.dedup();
                charsets.insert(0, "Inherit".into());
                let mut collations = list(&data["collations"]);
                collations.insert(0, "Inherit".into());
                for (k, opts) in [("Character set", charsets), ("Collation", collations)] {
                    if data[k].is_empty() {
                        data.insert(k.into(), "Inherit".into());
                    }
                    add(k, data[k].clone(), "select", opts);
                }
                for k in ["Length / precision", "Default", "Comment"] {
                    add(k, data[k].clone(), "", vec![]);
                }
                for k in ["Not null", "Unsigned", "Zero fill", "Auto increment"] {
                    add(k, data[k].clone(), "check", vec![]);
                }
                if !data["On update"].is_empty()
                    || matches!(data["Type"].as_str(), "timestamp" | "datetime")
                {
                    add(
                        "On update",
                        data["On update"].clone(),
                        "select",
                        list("CURRENT_TIMESTAMP,CURRENT_TIMESTAMP(6),"),
                    );
                }
            }
            Object::Event(..) => {
                add("Name", name, "", vec![]);
                add("Comment", second, "", vec![]);
                add("Status", first, "radio", list("ENABLED,DISABLED"));
            }
            Object::Function(..) | Object::Procedure(..) => {
                add("Comment", second, "", vec![]);
                add("SQL security", first, "radio", list("DEFINER,INVOKER"));
            }
            Object::Index(..) => {
                let opts = if engine.uses_ignored_indexes() {
                    "Unchanged,Ignored,Not ignored"
                } else {
                    "Unchanged,Visible,Invisible"
                };
                add("Visibility", "Unchanged".into(), "radio", list(opts));
            }
            Object::View(..) => add("SELECT statement", first, "", vec![]),
            _ => {}
        }
        self.fields = rows;
        if matches!(self.object, Object::Column(..)) {
            for k in ["On update", "Comment SQL", "Character set", "Collation"] {
                self.values.insert(k.into(), data[k].clone());
            }
        }
        self.original = self.values.clone();
    }

    fn auto_allowed(&self) -> bool {
        harbor_core::explorer::alter::auto_increment_allowed(self.eligible, &self.values["Type"])
    }
    fn sql(&self) -> Result<String, String> {
        if self.loading {
            return Err("Loading properties…".into());
        }
        harbor_core::explorer::alter::preview(
            self.engine,
            &self.object,
            &self.values,
            &self.original,
            self.eligible,
        )
    }
}
pub(super) fn open(
    explorer: &mut Explorer,
    object: Object,
    engine: DatabaseEngine,
    window: &mut Window,
    cx: &mut Context<Explorer>,
) {
    if explorer.locked || explorer.selecting || !explorer.mutations_allowed {
        return;
    }
    if !can_alter(&object, engine) {
        return;
    }
    let Some(session) = explorer.connection.as_ref().map(|c| c.session.clone()) else {
        return;
    };
    let (kind, db, name) = match &object {
        Object::Database(db) => ("database", db.clone(), db.clone()),
        Object::Table(db, name) => ("table", db.clone(), name.clone()),
        Object::View(db, name) => ("view", db.clone(), name.clone()),
        Object::Function(db, name) => ("function", db.clone(), name.clone()),
        Object::Procedure(db, name) => ("procedure", db.clone(), name.clone()),
        Object::Event(db, name) => ("event", db.clone(), name.clone()),
        _ => ("other", String::new(), String::new()),
    };
    let owner = cx.weak_entity();
    let panel = cx.new(|_| AlterDialog {
        engine,
        object: object.clone(),
        fields: vec![],
        original: Values::new(),
        values: Values::new(),
        eligible: false,
        loading: true,
        error: None,
    });
    let (object_kind, object_name) = object.kind_and_name();
    let title = match &object {
        Object::Column(_, table, _) | Object::Index(_, table, _) => {
            format!("Alter {object_kind} · {table}.{object_name}")
        }
        _ => format!("Alter {object_kind} · {object_name}"),
    };
    let reader = session.clone();
    let task = cx.background_spawn(async move {
        if !engine.capabilities().edit_properties {
            return Ok(Values::new());
        }
        if let Object::Column(db, table, column) = object {
            let ddl = reader.table_ddl(&db, &table).map_err(|e| e.to_string())?;
            let mut data = column_values(&ddl, &column)?;
            let props = reader
                .explorer_properties("database", &db, &db)
                .map_err(|e| e.to_string())?;
            data.insert("collations".into(), props["collations"].clone());
            let metadata = reader
                .table_structure(&db, &table)
                .map_err(|e| e.to_string())?
                .metadata;
            if metadata
                .indexes
                .iter()
                .any(|i| i.columns.first() == Some(&column))
                && !metadata
                    .columns
                    .iter()
                    .any(|c| c.name != column && c.extra.contains("auto_increment"))
            {
                data.insert("eligible".into(), "true".into());
            }
            Ok(data)
        } else {
            reader
                .explorer_properties(kind, &db, &name)
                .map_err(|e| e.to_string())
        }
    });
    let handle = panel.clone();
    cx.spawn_in(window, async move |_, cx| {
        let result = task.await;
        let _ = handle.update_in(cx, |panel, window, cx| {
            match result {
                Ok(data) => {
                    panel.eligible = data.contains_key("eligible");
                    panel.setup(engine, data, window, cx);
                }
                Err(e) => panel.error = Some(e),
            }
            panel.loading = false;
            cx.notify();
        });
    })
    .detach();
    open_dialog(
        window,
        cx,
        title,
        gpui_kit::assets::IconName::SquarePen,
        px(760.),
        move |dialog, _, cx| {
            let handle = panel.clone();
            let owner = owner.clone();
            let session = session.clone();
            let review = dialog_action("alter-review", "Review SQL…")
                .disabled(panel.read(cx).sql().is_err())
                .primary()
                .on_click(move |_, window, cx| {
                    let Some(explorer) = owner.upgrade() else {
                        return;
                    };
                    let current = explorer.read(cx);
                    let problem = if current
                        .connection
                        .as_ref()
                        .is_none_or(|c| !Arc::ptr_eq(&c.session, &session))
                    {
                        Some("The connection changed. Close this dialog and try again.")
                    } else if current.locked || current.selecting || !current.mutations_allowed {
                        Some(
                            "Finish the current operation or staged table edits before continuing.",
                        )
                    } else {
                        None
                    };
                    let result = handle.update(cx, |panel, cx| {
                        if let Some(message) = problem {
                            panel.error = Some(message.to_owned());
                            cx.notify();
                            return None;
                        }
                        // Invalid changes already have an explanation in the preview.
                        panel.sql().ok().map(|sql| (panel.object.clone(), sql))
                    });
                    if let Some((object, sql)) = result {
                        window.close_dialog(cx);
                        explorer.update(cx, |explorer, cx| {
                            explorer.confirm_action(object, sql, false, window, cx)
                        });
                    }
                });
            let footer = dialog_footer(cx)
                .child(crate::components::hint(
                    cx,
                    "Review the statement before you run it.",
                ))
                .child(div().flex_1())
                .child(
                    dialog_action("alter-cancel", "Cancel")
                        .ghost()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(review);
            dialog
                .overlay_closable(false)
                .on_ok(|_, _, _| false)
                .footer(footer)
                .child(panel.clone())
        },
    );
}

impl Render for AlterDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview = self.sql();
        let mut form = v_flex().w_full().p_1().gap_3();
        let mut checks = h_flex().gap_3().flex_wrap();
        let mut has_checks = false;
        for field in &self.fields {
            let k = field.label;
            let value = &self.values[k];
            if matches!(self.object, Object::Column(..))
                && matches!(k, "Character set" | "Collation")
                && !matches!(
                    self.values["Type"].as_str(),
                    "char"
                        | "varchar"
                        | "text"
                        | "longtext"
                        | "mediumtext"
                        | "tinytext"
                        | "enum"
                        | "set"
                )
                && value == "Inherit"
            {
                continue;
            }
            let control = match &field.control {
                Control::Text(state) => Input::new(state).small().aria_label(k).into_any_element(),
                Control::Select(state) => Select::new(state).small().into_any_element(),
                Control::Radio(opts) => {
                    let mut group = RadioGroup::horizontal(k)
                        .selected_index(opts.iter().position(|s| s == value));
                    for opt in opts {
                        group = group.child(
                            Radio::new(SharedString::from(format!("{k}-{opt}"))).label(opt.clone()),
                        );
                    }
                    let opts = opts.clone();
                    group
                        .on_change(cx.listener(move |this, i: &usize, _, cx| {
                            this.change(k, opts[*i].clone(), cx)
                        }))
                        .into_any_element()
                }
                Control::Check => {
                    if k == "Auto increment" && !self.auto_allowed() && value != "true" {
                        continue;
                    }
                    if matches!(k, "Unsigned" | "Zero fill")
                        && !matches!(
                            self.values["Type"].as_str(),
                            "tinyint"
                                | "smallint"
                                | "mediumint"
                                | "int"
                                | "bigint"
                                | "decimal"
                                | "float"
                                | "double"
                        )
                        && value != "true"
                    {
                        continue;
                    }
                    has_checks = true;
                    checks =
                        checks.child(Checkbox::new(k).label(k).checked(value == "true").on_click(
                            cx.listener(move |this, b: &bool, _, cx| {
                                this.change(k, b.to_string(), cx)
                            }),
                        ));
                    continue;
                }
            };
            form = form.child(
                h_flex()
                    .gap_4()
                    .child(div().w(px(165.)).child(k))
                    .child(div().min_w_0().flex_1().child(control)),
            );
        }
        if has_checks {
            form = form.child(
                h_flex()
                    .gap_4()
                    .child(div().w(px(165.)).child("Options"))
                    .child(checks),
            );
        }
        v_flex()
            .w_full()
            .gap_3()
            .pt_2()
            .child(
                div()
                    .id("modify-properties")
                    .max_h(px(275.))
                    .overflow_y_scroll()
                    .child(form),
            )
            .when_some(self.error.clone(), |panel, error| {
                panel.child(div().text_color(cx.theme().danger).child(error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(icon(IconName::FileCode).text_color(cx.theme().link))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("SQL preview"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .id("alter-preview")
                    .h(px(105.))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().sidebar)
                    .when(preview.is_ok(), |r| {
                        r.font_family(cx.theme().mono_font_family.clone())
                    })
                    .when(preview.is_err(), |r| {
                        r.text_color(if self.values == self.original {
                            cx.theme().muted_foreground
                        } else {
                            cx.theme().danger
                        })
                    })
                    .child(preview.unwrap_or_else(|message| message)),
            )
    }
}
