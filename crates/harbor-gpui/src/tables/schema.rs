use super::*;
use harbor_core::{
    connection::DatabaseEngine,
    table::{metadata::TableDetails, row_ops::generated},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Columns,
    Options,
    Indexes,
    ForeignKeys,
    Checks,
}

pub(super) struct Schema {
    details: Option<TableDetails>,
    section: Section,
    form: Option<Form>,
}

struct Form {
    fields: Vec<(&'static str, Entity<InputState>)>,
    choices: Vec<(&'static str, &'static [&'static str], usize)>,
}

fn identifiers(engine: DatabaseEngine, list: &str) -> Result<String, String> {
    list.split(',')
        .map(|item| {
            if item.trim().is_empty() {
                Err("Enter comma-separated column names.".to_string())
            } else {
                Ok(engine.quote_identifier(item.trim()))
            }
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|items| items.join(", "))
}

fn template(
    engine: DatabaseEngine,
    spec: &TableSpec,
    metadata: &TableMetadata,
    insert: bool,
) -> String {
    let target = engine.qualified_name(spec.qualifier(), &spec.table);
    let columns = metadata
        .columns
        .iter()
        .filter(|c| !insert || (!generated(c) && !harbor_core::table::row_ops::automatic(c)))
        .map(|c| engine.quote_identifier(&c.name))
        .collect::<Vec<_>>();
    let names = columns.join(", ");
    if !insert {
        return format!("SELECT {names}\nFROM {target}\nLIMIT 500;");
    }
    if columns.is_empty() {
        let defaults = if engine.is_mysql_family() {
            "() VALUES ()"
        } else {
            "DEFAULT VALUES"
        };
        return format!("INSERT INTO {target} {defaults};");
    }
    let placeholders = (1..=columns.len())
        .map(|i| {
            if engine == DatabaseEngine::Postgres {
                format!("${i}")
            } else {
                "?".to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "-- Replace the placeholders with values, or bind parameters in your application.\nINSERT INTO {target} ({names})\nVALUES ({placeholders});"
    )
}

fn alter(engine: DatabaseEngine, spec: &TableSpec, clause: &str) -> String {
    format!(
        "ALTER TABLE {}\n  {clause};",
        engine.qualified_name(spec.qualifier(), &spec.table)
    )
}

fn schema_sql(
    engine: DatabaseEngine,
    spec: &TableSpec,
    section: Section,
    fields: &BTreeMap<&str, String>,
) -> Result<String, String> {
    let q = |name: &str| engine.quote_identifier(name);
    let identifiers = |names: &str| identifiers(engine, names);
    let get = |key: &str| fields.get(key).map_or("", |v| v.trim());
    let required = |key: &str| {
        if get(key).is_empty() {
            Err(format!("Enter {key}."))
        } else {
            Ok(get(key))
        }
    };
    let name = || required("Name").map(q);
    let clause = match section {
        Section::Options => {
            let mut parts = vec![];
            for (field, keyword) in [
                ("Engine", "ENGINE"),
                ("Default collation", "DEFAULT COLLATE"),
            ] {
                let value = get(field);
                if value.is_empty() {
                    continue;
                }
                if !value
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
                {
                    return Err(format!(
                        "{field} must contain only letters, numbers and underscores."
                    ));
                }
                if field == "Default collation" && get("Convert existing text columns") == "Yes" {
                    let charset = value
                        .split('_')
                        .next()
                        .filter(|s| !s.is_empty())
                        .ok_or("Enter a character set.")?;
                    parts.push(format!(
                        "CONVERT TO CHARACTER SET {charset} COLLATE {value}"
                    ));
                } else {
                    parts.push(format!("{keyword} = {value}"));
                }
            }
            for (field, keyword) in [
                ("Next auto-increment", "AUTO_INCREMENT"),
                ("Average row length", "AVG_ROW_LENGTH"),
                ("Maximum rows", "MAX_ROWS"),
            ] {
                let value = get(field);
                if value.is_empty() {
                    continue;
                }
                if !value.bytes().all(|ch| ch.is_ascii_digit()) {
                    return Err(format!("{field} must be a non-negative integer."));
                }
                parts.push(format!("{keyword} = {value}"));
            }
            for (field, keyword) in [
                ("Checksum", "CHECKSUM"),
                ("Row format", "ROW_FORMAT"),
                ("MERGE insert method", "INSERT_METHOD"),
            ] {
                if !get(field).is_empty() {
                    parts.push(format!("{keyword} = {}", get(field)));
                }
            }
            if !get("MERGE tables").is_empty() {
                parts.push(format!("UNION = ({})", identifiers(get("MERGE tables"))?));
            }
            if parts.is_empty() {
                return Err("Enter at least one option to change.".into());
            }
            parts.join(",\n  ")
        }
        Section::Checks => format!(
            "ADD CONSTRAINT {} CHECK ({})",
            name()?,
            required("Expression")?
        ),
        Section::Indexes => {
            let columns = identifiers(get("Columns"))?;
            let kind = get("Type");
            if kind == "PRIMARY KEY" {
                format!("ADD PRIMARY KEY ({columns})")
            } else if !engine.is_mysql_family() {
                let (index, table) = if engine == DatabaseEngine::Sqlite {
                    (
                        engine.qualified_name(spec.qualifier(), required("Name")?),
                        q(&spec.table),
                    )
                } else {
                    (
                        name()?,
                        engine.qualified_name(spec.qualifier(), &spec.table),
                    )
                };
                return Ok(format!("CREATE {kind} {index} ON {table} ({columns});"));
            } else {
                format!("ADD {kind} {} ({columns})", name()?)
            }
        }
        Section::ForeignKeys => {
            let local = get("Columns");
            let remote = get("Referenced columns");
            if local.split(',').count() != remote.split(',').count() {
                return Err("The number of local and referenced columns must match.".into());
            }
            format!(
                "ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {}.{} ({}) ON UPDATE {} ON DELETE {}",
                name()?,
                identifiers(local)?,
                q(required(if engine == DatabaseEngine::Postgres {
                    "Referenced schema"
                } else {
                    "Referenced database"
                })?),
                q(required("Referenced table")?),
                identifiers(remote)?,
                get("On update"),
                get("On delete")
            )
        }
        Section::Columns => format!("ADD COLUMN {} {}", name()?, required("Definition")?),
    };
    Ok(alter(engine, spec, &clause))
}

impl Form {
    fn new(
        section: Section,
        engine: DatabaseEngine,
        database: &str,
        w: &mut Window,
        cx: &mut Context<TableView>,
    ) -> Self {
        const RULES: &[&str] = &[
            "RESTRICT",
            "CASCADE",
            "SET NULL",
            "NO ACTION",
            "SET DEFAULT",
        ];
        let mut choices: Vec<(&'static str, &'static [&'static str], usize)> = vec![];
        let labels = match section {
            Section::Columns => vec!["Name", "Definition"],
            Section::Options => {
                choices.extend([
                    ("Convert existing text columns", &["No", "Yes"][..], 0),
                    ("Checksum", &["", "1", "0"][..], 0),
                    (
                        "Row format",
                        &[
                            "",
                            "DEFAULT",
                            "DYNAMIC",
                            "FIXED",
                            "COMPRESSED",
                            "REDUNDANT",
                            "COMPACT",
                        ][..],
                        0,
                    ),
                    ("MERGE insert method", &["", "NO", "FIRST", "LAST"][..], 0),
                ]);
                vec![
                    "Engine",
                    "Default collation",
                    "Next auto-increment",
                    "Average row length",
                    "Maximum rows",
                    "MERGE tables",
                ]
            }
            Section::Indexes => {
                choices.push((
                    "Type",
                    match engine {
                        DatabaseEngine::Sqlite => &["INDEX", "UNIQUE INDEX"],
                        DatabaseEngine::Postgres => &["INDEX", "UNIQUE INDEX", "PRIMARY KEY"],
                        _ => &[
                            "INDEX",
                            "UNIQUE INDEX",
                            "PRIMARY KEY",
                            "FULLTEXT INDEX",
                            "SPATIAL INDEX",
                        ],
                    },
                    0,
                ));
                vec!["Name", "Columns"]
            }
            Section::ForeignKeys => {
                choices.push(("On update", RULES, 0));
                choices.push(("On delete", RULES, 0));
                vec![
                    "Name",
                    "Columns",
                    if engine == DatabaseEngine::Postgres {
                        "Referenced schema"
                    } else {
                        "Referenced database"
                    },
                    "Referenced table",
                    "Referenced columns",
                ]
            }
            Section::Checks => vec!["Name", "Expression"],
        };
        let fields = labels
            .into_iter()
            .map(|key| {
                let value = if matches!(key, "Referenced database" | "Referenced schema") {
                    database.to_owned()
                } else {
                    String::new()
                };
                let placeholder =
                    if matches!(key, "Columns" | "Referenced columns" | "MERGE tables") {
                        "Comma-separated names"
                    } else {
                        ""
                    };
                (
                    key,
                    cx.new(|cx| {
                        InputState::new(w, cx)
                            .default_value(value)
                            .placeholder(placeholder)
                    }),
                )
            })
            .collect();
        Self { fields, choices }
    }
    fn build(
        &self,
        section: Section,
        engine: DatabaseEngine,
        spec: &TableSpec,
        cx: &App,
    ) -> Result<String, String> {
        let values = self
            .fields
            .iter()
            .map(|(label, state)| (*label, state.read(cx).value().to_string()))
            .chain(
                self.choices
                    .iter()
                    .map(|(label, choices, i)| (*label, choices[*i].to_owned())),
            )
            .collect();
        schema_sql(engine, spec, section, &values)
    }
}

fn empty_schema_section(cx: &App, title: &'static str, description: &'static str) -> gpui::Div {
    v_flex()
        .gap_1()
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(cx.theme().border.opacity(0.6))
        .child(div().font_weight(gpui::FontWeight::MEDIUM).child(title))
        .child(hint(cx, description))
}

impl TableView {
    pub(super) fn generate(&self, insert: bool, cx: &mut Context<Self>) {
        if let Some(meta) = &self.metadata {
            cx.emit(Event::NewConsole(template(
                self.connection.info.engine,
                &self.spec,
                meta,
                insert,
            )));
        }
    }
    pub(super) fn show_structure(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.blocked() {
            return;
        }
        let spec = self.spec.clone();
        let session = self.connection.session.clone();
        self.spec.ddl = false;
        self.schema.get_or_insert(Schema {
            details: None,
            section: Section::Columns,
            form: None,
        });
        self.run(
            "Loading structure…",
            w,
            cx,
            move || session.table_structure(spec.namespace(), &spec.table),
            |this, structure, _, cx| {
                this.cursors.clear();
                // The previous grid may have a different schema. Load a fresh page on return.
                this.data = None;
                this.grid = None;
                this.inspection = None;
                this.metadata = Some(structure.metadata);
                if let Some(schema) = &mut this.schema {
                    schema.details = match structure.details {
                        Ok(d) => Some(d),
                        Err(e) => {
                            this.error = e.to_string();
                            None
                        }
                    };
                }
                cx.notify();
            },
        );
    }

    fn form_view(&self, form: &Form, section: Section, cx: &mut Context<Self>) -> gpui::Div {
        let title = match section {
            Section::Options => "Change options",
            Section::Indexes => "New index",
            Section::ForeignKeys => "New foreign key",
            Section::Checks => "New check constraint",
            Section::Columns => "Columns",
        };
        let mut panel = v_flex()
            .gap_3()
            .flex_none()
            .w_full()
            .max_w(px(800.))
            .p_4()
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border.opacity(0.6))
            .bg(cx.theme().foreground.opacity(0.025))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(hint(cx, "Changes open in the SQL editor for review."));
        for (i, (label, choices, current)) in form.choices.iter().enumerate() {
            panel = panel.child(
                v_flex().gap_1().child(hint(cx, *label)).child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .children(choices.iter().enumerate().map(|(j, choice)| {
                            Button::new(("schema-choice", i * 16 + j))
                                .xsmall()
                                .label(if choice.is_empty() {
                                    "Unchanged"
                                } else {
                                    *choice
                                })
                                .when(*current == j, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(form) =
                                        this.schema.as_mut().and_then(|s| s.form.as_mut())
                                    {
                                        form.choices[i].2 = j;
                                        cx.notify();
                                    }
                                }))
                        })),
                ),
            );
        }
        for (key, state) in &form.fields {
            if *key == "Name" && section == Section::Indexes && form.choices[0].2 == 2 {
                continue;
            }
            panel = panel.child(
                v_flex()
                    .gap_1()
                    .child(hint(cx, *key))
                    .child(Input::new(state).small().aria_label(*key)),
            );
        }
        panel.child(
            h_flex()
                .gap_2()
                .child(
                    btn("schema-review", "Review SQL")
                        .primary()
                        .disabled(self.busy())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(schema) = &this.schema
                                && let Some(form) = &schema.form
                            {
                                match form.build(
                                    schema.section,
                                    this.connection.info.engine,
                                    &this.spec,
                                    cx,
                                ) {
                                    Ok(sql) => {
                                        this.error.clear();
                                        cx.emit(Event::NewConsole(sql));
                                    }
                                    Err(e) => this.error = e,
                                }
                                cx.notify();
                            }
                        })),
                )
                .when(section != Section::Options, |bar| {
                    bar.child(btn("cancel-schema", "Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Some(schema) = &mut this.schema {
                                schema.form = None;
                            }
                            this.error.clear();
                            cx.notify();
                        },
                    )))
                }),
        )
    }

    fn schema_item(
        &self,
        i: usize,
        title: String,
        summary: String,
        drop: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        row()
            .py_3()
            .border_b_1()
            .border_color(cx.theme().border.opacity(0.5))
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .gap_1()
                    .child(div().font_weight(gpui::FontWeight::MEDIUM).child(title))
                    .child(hint(cx, summary)),
            )
            .when_some(
                drop.filter(|_| !self.spec.view && !self.connection.session.read_only()),
                |v, sql| {
                    v.child(
                        Button::new(("remove-object", i))
                            .small()
                            .ghost()
                            .label("Remove…")
                            .disabled(self.busy())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Event::NewConsole(sql.clone()))
                            })),
                    )
                },
            )
    }

    pub(super) fn schema_view(&self, schema: &Schema, cx: &mut Context<Self>) -> gpui::Div {
        let engine = self.connection.info.engine;
        let q = |s: &str| engine.quote_identifier(s);
        let alter = |s: &str| alter(engine, &self.spec, s);
        let nav = row()
            .id("structure-tabs")
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border.opacity(0.6))
            .overflow_x_scroll()
            .children(
                [
                    (Section::Columns, "Columns"),
                    (Section::Options, "Options"),
                    (Section::Indexes, "Indexes"),
                    (Section::ForeignKeys, "Foreign keys"),
                    (Section::Checks, "Checks"),
                ]
                .into_iter()
                .filter(|(section, _)| match section {
                    Section::Options => {
                        !self.spec.view && self.connection.info.engine.is_mysql_family()
                    }
                    Section::Checks => {
                        !self.spec.view && self.connection.info.engine != DatabaseEngine::Sqlite
                    }
                    _ => true,
                })
                .map(|(section, label)| {
                    btn(label, label)
                        .when(section == schema.section, |b| b.primary())
                        .disabled(self.busy())
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if let Some(schema) = &mut this.schema {
                                schema.section = section;
                                schema.form = (section == Section::Options).then(|| {
                                    Form::new(
                                        section,
                                        this.connection.info.engine,
                                        this.spec.qualifier(),
                                        w,
                                        cx,
                                    )
                                });
                                this.error.clear();
                                cx.notify();
                            }
                        }))
                }),
            )
            .child(
                btn("refresh-structure", "Refresh structure")
                    .disabled(self.busy())
                    .on_click(cx.listener(|this, _, w, cx| this.show_structure(w, cx))),
            );
        let mut content = v_flex()
            .id("structure-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_3();
        let details = schema.details.as_ref();
        if let Some(meta) = &self.metadata {
            let (title, description, add) = match schema.section {
                Section::Columns => (
                    "Columns",
                    format!("{} columns", meta.columns.len()),
                    Some("Add column"),
                ),
                Section::Options => (
                    "Table options",
                    "Current settings and table options".into(),
                    None,
                ),
                Section::Indexes => (
                    "Indexes",
                    format!("{} indexes", meta.indexes.len()),
                    Some("Add index"),
                ),
                Section::ForeignKeys => (
                    "Foreign keys",
                    format!("{} foreign keys", meta.foreign_keys.len()),
                    Some("Add foreign key"),
                ),
                Section::Checks => (
                    "Checks",
                    details.map_or_else(
                        || "Check constraints".into(),
                        |d| {
                            if d.checks_error.is_some() {
                                "Check constraints".into()
                            } else {
                                format!("{} check constraints", d.checks.len())
                            }
                        },
                    ),
                    Some("Add check"),
                ),
            };
            let mut heading = h_flex().items_center().gap_3().child(
                v_flex()
                    .flex_1()
                    .gap_1()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .child(hint(cx, description)),
            );
            if !self.spec.view
                && !self.connection.session.read_only()
                && !(engine == DatabaseEngine::Sqlite && schema.section == Section::ForeignKeys)
                && let Some(label) = add
                && schema.form.is_none()
            {
                heading = heading.child(
                    btn("schema-add", label)
                        .primary()
                        .disabled(self.busy())
                        .on_click(cx.listener(|this, _, w, cx| {
                            if let Some(schema) = &mut this.schema {
                                schema.form = Some(Form::new(
                                    schema.section,
                                    this.connection.info.engine,
                                    this.spec.qualifier(),
                                    w,
                                    cx,
                                ));
                                cx.notify();
                            }
                        })),
                );
            }
            content = content.child(heading);
            if schema.section == Section::Options
                && let Some(d) = details
            {
                let values = [
                    ("Engine", d.engine.as_deref().unwrap_or("—")),
                    ("Collation", d.collation.as_deref().unwrap_or("—")),
                    (
                        "Next auto-increment",
                        d.auto_increment.as_deref().unwrap_or("—"),
                    ),
                    ("Row format", d.row_format.as_deref().unwrap_or("—")),
                    (
                        "Create options",
                        if d.create_options.is_empty() {
                            "—"
                        } else {
                            &d.create_options
                        },
                    ),
                ];
                content = content.child(
                    h_flex()
                        .gap_4()
                        .flex_wrap()
                        .p_4()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(cx.theme().border.opacity(0.6))
                        .children(values.into_iter().map(|(label, value)| {
                            v_flex()
                                .gap_1()
                                .min_w(px(140.))
                                .child(hint(cx, label))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(value.to_owned()),
                                )
                        })),
                );
            }
            if let Some(form) = &schema.form {
                content = content.child(self.form_view(form, schema.section, cx));
            }
            match schema.section {
                Section::Columns => {
                    let cell = |text: String, width: f32| {
                        div().w(px(width)).flex_none().min_w_0().child(text)
                    };
                    let header = h_flex()
                        .gap_4()
                        .px_3()
                        .py_2()
                        .text_size(px(12.))
                        .text_color(cx.theme().muted_foreground)
                        .bg(cx.theme().foreground.opacity(0.05))
                        .child(cell("Name".into(), 220.))
                        .child(cell("Type".into(), 160.))
                        .child(cell("Nullable".into(), 100.))
                        .child(cell("Default".into(), 180.))
                        .child(cell("Extra".into(), 180.));
                    let mut table = v_flex().min_w(px(952.)).child(header);
                    for c in &meta.columns {
                        table = table.child(
                            h_flex()
                                .gap_4()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(cx.theme().border.opacity(0.5))
                                .child(
                                    cell(c.name.clone(), 220.)
                                        .font_weight(gpui::FontWeight::MEDIUM),
                                )
                                .child(cell(c.column_type.clone(), 160.))
                                .child(cell(if c.nullable { "Yes" } else { "No" }.into(), 100.))
                                .child(cell(
                                    c.default_value
                                        .clone()
                                        .unwrap_or_else(|| "NULL / none".into()),
                                    180.,
                                ))
                                .child(cell(
                                    if c.extra.is_empty() {
                                        "—".into()
                                    } else {
                                        c.extra.clone()
                                    },
                                    180.,
                                )),
                        );
                    }
                    content = content.child(
                        div()
                            .id("structure-columns-table")
                            .w_full()
                            .overflow_x_scroll()
                            .child(table),
                    );
                }
                Section::Options => {}
                Section::Indexes => {
                    if meta.indexes.is_empty() {
                        content = content.child(empty_schema_section(
                            cx,
                            "No indexes defined",
                            "Add an index to organize or enforce uniqueness on columns.",
                        ));
                    }
                    for (i, index) in meta.indexes.iter().enumerate() {
                        let detail = details.and_then(|d| d.index_details.get(&index.name));
                        let columns = if let Some(detail) = detail.filter(|d| !d.columns.is_empty())
                        {
                            detail
                                .columns
                                .iter()
                                .map(|col| {
                                    format!(
                                        "{}{}{}",
                                        col.name.as_deref().unwrap_or("(expression)"),
                                        col.prefix_length
                                            .map_or_else(String::new, |n| format!("({n})")),
                                        if col.direction.as_deref() == Some("D") {
                                            " DESC"
                                        } else {
                                            ""
                                        }
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        } else {
                            index.columns.join(", ")
                        };
                        let kind = if index.name == "PRIMARY" {
                            "Primary"
                        } else if index.unique {
                            "Unique"
                        } else {
                            "Index"
                        };
                        let summary = format!(
                            "{kind} · {columns}   {}",
                            detail.map_or_else(String::new, |d| format!(
                                "{}   {}",
                                d.algorithm, d.comment
                            ))
                        );
                        let drop = if engine.is_mysql_family() {
                            Some(alter(&if index.name == "PRIMARY" {
                                "DROP PRIMARY KEY".into()
                            } else {
                                format!("DROP INDEX {}", q(&index.name))
                            }))
                        } else if index.name == "PRIMARY"
                            || index.name == "\"PRIMARY\""
                            || (engine == DatabaseEngine::Sqlite
                                && index.name.starts_with("sqlite_autoindex_"))
                        {
                            None
                        } else {
                            Some(format!(
                                "DROP INDEX {};",
                                engine.qualified_name(self.spec.qualifier(), &index.name)
                            ))
                        };
                        content = content.child(self.schema_item(
                            i,
                            index.name.clone(),
                            summary,
                            drop,
                            cx,
                        ));
                    }
                }
                Section::ForeignKeys => {
                    if meta.foreign_keys.is_empty() {
                        content = content.child(empty_schema_section(
                            cx,
                            "No foreign keys defined",
                            "Add a foreign key to link columns to another table.",
                        ));
                    }
                    for (i, fk) in meta.foreign_keys.iter().enumerate() {
                        let rules = details
                            .and_then(|d| d.foreign_key_rules.get(&fk.name))
                            .map_or_else(String::new, |r| {
                                format!("ON UPDATE {} · ON DELETE {}", r.update_rule, r.delete_rule)
                            });
                        let summary = format!(
                            "{} → {}.{} ({})   {rules}",
                            fk.columns.join(", "),
                            fk.referenced_qualifier(),
                            fk.referenced_table,
                            fk.referenced_columns.join(", ")
                        );
                        content = content.child(self.schema_item(
                            i,
                            fk.name.clone(),
                            summary,
                            match engine {
                                DatabaseEngine::Sqlite => None,
                                DatabaseEngine::Postgres => {
                                    Some(alter(&format!("DROP CONSTRAINT {}", q(&fk.name))))
                                }
                                _ => Some(alter(&format!("DROP FOREIGN KEY {}", q(&fk.name)))),
                            },
                            cx,
                        ));
                    }
                }
                Section::Checks => {
                    if let Some(d) = details {
                        if let Some(error) = &d.checks_error {
                            content = content.child(error.clone());
                        } else if d.checks.is_empty() {
                            content = content.child(empty_schema_section(
                                cx,
                                "No check constraints defined",
                                "Add a check to specify a condition for rows in this table.",
                            ));
                        }
                        for (i, check) in d.checks.iter().enumerate() {
                            let kind = engine.drop_check_keyword();
                            content = content.child(self.schema_item(
                                i,
                                check.name.clone(),
                                check.clause.clone(),
                                Some(alter(&format!("DROP {kind} {}", q(&check.name)))),
                                cx,
                            ));
                        }
                    }
                }
            }
        }
        v_flex().flex_1().min_h_0().child(nav).child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn postgres_templates_quote_the_schema_and_skip_identity_columns() {
        use harbor_core::table::metadata::ColumnInfo;
        let spec = TableSpec {
            database: "app".into(),
            schema: Some("a.b".into()),
            table: "t".into(),
            ..Default::default()
        };
        let mut meta = TableMetadata::default();
        for (name, extra) in [
            ("id", "GENERATED ALWAYS AS IDENTITY"),
            ("a\"b", ""),
            ("other", ""),
        ] {
            meta.columns.push(ColumnInfo {
                name: name.into(),
                extra: extra.into(),
                nullable: false,
                column_type: "integer".into(),
                default_value: None,
            });
        }
        let sql = template(DatabaseEngine::Postgres, &spec, &meta, true);
        assert!(
            sql.ends_with("INSERT INTO \"a.b\".\"t\" (\"a\"\"b\", \"other\")\nVALUES ($1, $2);")
        );
        assert!(
            template(DatabaseEngine::Postgres, &spec, &meta, false).starts_with("SELECT \"id\"")
        );
    }

    #[test]
    fn schema_indexes_use_dialect_qualification() {
        let spec = TableSpec {
            database: "main".into(),
            table: "items".into(),
            ..Default::default()
        };
        let fields = BTreeMap::from([
            ("Type", "INDEX".into()),
            ("Name", "i".into()),
            ("Columns", "a,b".into()),
        ]);
        assert_eq!(
            schema_sql(DatabaseEngine::Sqlite, &spec, Section::Indexes, &fields).unwrap(),
            r#"CREATE INDEX "main"."i" ON "items" ("a", "b");"#
        );
        assert_eq!(
            schema_sql(DatabaseEngine::Postgres, &spec, Section::Indexes, &fields).unwrap(),
            r#"CREATE INDEX "i" ON "main"."items" ("a", "b");"#
        );
    }

    #[test]
    fn option_numbers_are_lossless_and_tokens_are_validated() {
        let mut form = BTreeMap::from([("Next auto-increment", "18446744073709551615".into())]);
        assert_eq!(
            schema_sql(
                DatabaseEngine::MySql,
                &TableSpec::default(),
                Section::Options,
                &form
            )
            .unwrap(),
            "ALTER TABLE ``.``\n  AUTO_INCREMENT = 18446744073709551615;"
        );
        form.insert("Engine", "x; DROP".into());
        assert!(
            schema_sql(
                DatabaseEngine::MySql,
                &TableSpec::default(),
                Section::Options,
                &form
            )
            .is_err()
        );
    }
    #[test]
    fn index_names_and_columns_are_quoted() {
        let form = BTreeMap::from([
            ("Type", "UNIQUE INDEX".into()),
            ("Name", "idx`name".into()),
            ("Columns", "a, first name".into()),
        ]);
        assert_eq!(
            schema_sql(
                DatabaseEngine::MySql,
                &TableSpec::default(),
                Section::Indexes,
                &form
            )
            .unwrap(),
            "ALTER TABLE ``.``\n  ADD UNIQUE INDEX `idx``name` (`a`, `first name`);"
        );
    }
    #[test]
    fn foreign_keys_require_matching_arity() {
        let form = BTreeMap::from([
            ("Columns", "a,b".into()),
            ("Referenced columns", "c".into()),
        ]);
        assert!(
            schema_sql(
                DatabaseEngine::MySql,
                &TableSpec::default(),
                Section::ForeignKeys,
                &form
            )
            .unwrap_err()
            .contains("must match")
        );
    }
}
