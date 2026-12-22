use super::*;

pub(super) struct Form {
    fields: Vec<(&'static str, Entity<InputState>)>,
    choices: Vec<(&'static str, &'static [&'static str], usize)>,
}

impl Form {
    pub(super) fn new(
        section: Section,
        engine: DatabaseEngine,
        database: &str,
        w: &mut Window,
        cx: &mut Context<TableView>,
    ) -> Self {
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
                choices.push(("Type", engine.capabilities().index_types, 0));
                vec!["Name", "Columns"]
            }
            Section::ForeignKeys => {
                choices.push(("On update", harbor_core::schema::FOREIGN_KEY_RULES, 0));
                choices.push(("On delete", harbor_core::schema::FOREIGN_KEY_RULES, 0));
                vec![
                    "Name",
                    "Columns",
                    if engine.capabilities().separate_schema {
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
        schema_sql(engine, target(spec), section, &values)
    }
}

impl TableView {
    pub(super) fn form_view(
        &self,
        form: &Form,
        section: Section,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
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
}
