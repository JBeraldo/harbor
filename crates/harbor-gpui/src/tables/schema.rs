mod form;
mod sections;
#[cfg(test)]
mod tests;

use super::*;
use form::Form;
use harbor_core::{
    connection::DatabaseEngine,
    schema::{Section, TableTarget, schema_sql, template},
    table::metadata::TableDetails,
};

fn target(spec: &TableSpec) -> TableTarget<'_> {
    TableTarget {
        qualifier: spec.qualifier(),
        table: &spec.table,
    }
}

pub(super) struct Schema {
    details: Option<TableDetails>,
    section: Section,
    form: Option<Form>,
}

impl TableView {
    pub(super) fn generate(&self, insert: bool, cx: &mut Context<Self>) {
        if let Some(meta) = &self.metadata {
            cx.emit(Event::NewConsole(template(
                self.connection.info.engine,
                target(&self.spec),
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

    fn schema_tabs(&self, schema: &Schema, cx: &Context<Self>) -> impl IntoElement {
        let engine = self.connection.info.engine;
        row()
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
                    Section::Options => !self.spec.view && engine.capabilities().table_options,
                    Section::Checks => !self.spec.view && engine.capabilities().add_constraints,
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
            )
    }

    fn schema_heading(
        &self,
        schema: &Schema,
        meta: &TableMetadata,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let engine = self.connection.info.engine;
        let details = schema.details.as_ref();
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
            && (schema.section != Section::ForeignKeys || engine.capabilities().add_constraints)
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

        heading
    }

    pub(super) fn schema_view(&self, schema: &Schema, cx: &mut Context<Self>) -> gpui::Div {
        let mut content = v_flex()
            .id("structure-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_3();

        if let Some(meta) = &self.metadata {
            content = content.child(self.schema_heading(schema, meta, cx));
            if schema.section == Section::Options
                && let Some(details) = &schema.details
            {
                content = content.child(sections::options(details, cx));
            }
            if let Some(form) = &schema.form {
                content = content.child(self.form_view(form, schema.section, cx));
            }
            content = self.schema_rows(content, schema, meta, cx);
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .child(self.schema_tabs(schema, cx))
            .child(content)
    }
}
