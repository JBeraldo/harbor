use super::*;
use harbor_core::{
    explorer::Object,
    table::metadata::{IndexDetails, IndexInfo},
};

pub(super) fn options(d: &TableDetails, cx: &App) -> gpui::Div {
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
        }))
}

fn columns(meta: &TableMetadata, cx: &App) -> gpui::Stateful<gpui::Div> {
    let cell = |text: String, width: f32| div().w(px(width)).flex_none().min_w_0().child(text);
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
                .child(cell(c.name.clone(), 220.).font_weight(gpui::FontWeight::MEDIUM))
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
    div()
        .id("structure-columns-table")
        .w_full()
        .overflow_x_scroll()
        .child(table)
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

    fn schema_index(
        &self,
        i: usize,
        index: &IndexInfo,
        detail: Option<&IndexDetails>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let engine = self.connection.info.engine;
        let columns = if let Some(detail) = detail.filter(|d| !d.columns.is_empty()) {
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
            detail.map_or_else(String::new, |d| format!("{}   {}", d.algorithm, d.comment))
        );
        let drop = Object::Index(
            self.spec.qualifier().into(),
            self.spec.table.clone(),
            index.name.clone(),
        )
        .drop_sql(engine);
        self.schema_item(i, index.name.clone(), summary, drop, cx)
    }

    pub(super) fn schema_rows(
        &self,
        mut content: gpui::Stateful<gpui::Div>,
        schema: &Schema,
        meta: &TableMetadata,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let details = schema.details.as_ref();
        let engine = self.connection.info.engine;
        let constraint_drop = |name: &str, kind: &str| {
            Object::Constraint(
                self.spec.qualifier().into(),
                self.spec.table.clone(),
                name.into(),
                kind.into(),
            )
            .drop_sql(engine)
        };
        match schema.section {
            Section::Columns => content = content.child(columns(meta, cx)),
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
                    content = content.child(self.schema_index(i, index, detail, cx));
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
                        constraint_drop(&fk.name, "FOREIGN KEY"),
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
                        content = content.child(self.schema_item(
                            i,
                            check.name.clone(),
                            check.clause.clone(),
                            constraint_drop(&check.name, "CHECK"),
                            cx,
                        ));
                    }
                }
            }
        }
        content
    }
}
