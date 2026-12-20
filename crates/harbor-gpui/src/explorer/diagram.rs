use super::mermaid::{self, Schema, Selection};
use super::*;

use std::{cell::Cell, rc::Rc};

pub(super) fn open(
    connection: Connection,
    db: String,
    namespace: Option<String>,
    initial: Option<String>,
    window: &mut Window,
    cx: &mut Context<Explorer>,
) {
    let title = format!("Schema diagram · {}", namespace.as_deref().unwrap_or(&db));
    let diagram = cx.new(|cx| Diagram::new(connection, db, namespace, initial, window, cx));
    crate::components::open_dialog(
        window,
        cx,
        title,
        gpui_kit::assets::IconName::Network,
        px(1440.),
        move |dialog, _, _| dialog.child(diagram.clone()),
    );
}

const CARD: f32 = 272.;
const GAP: f32 = 90.;
const HEADER: f32 = 32.;
const LINE: f32 = 23.;

struct Node {
    name: String,
    x: f32,
    y: f32,
    height: f32,
    links: Vec<String>,
}

#[derive(Default)]
struct Layout {
    nodes: Vec<Node>,
    edges: Vec<(usize, usize)>,
    width: f32,
    height: f32,
    overview: bool,
    too_large: bool,
}

impl Layout {
    fn new(db: &str, schema: &Schema, selected: &Selection) -> Self {
        let overview = mermaid::source(db, schema, selected, true)
            .encode_utf16()
            .count()
            > 50_000;
        if overview
            && mermaid::source(db, schema, selected, false)
                .encode_utf16()
                .count()
                > 250_000
        {
            return Self {
                too_large: true,
                ..Default::default()
            };
        }
        let ids: HashMap<_, _> = selected
            .iter()
            .enumerate()
            .map(|(i, name)| (name, i))
            .collect();
        let columns = (selected.len() as f32).sqrt().ceil().max(1.) as usize;
        let mut out = Self {
            overview,
            ..Default::default()
        };
        let mut y = 0.;
        for (index, name) in selected.iter().enumerate() {
            let info = &schema[name];
            let x = (index % columns) as f32 * (CARD + GAP);
            if index > 0 && index % columns == 0 {
                y = out.height + GAP
            }
            let mut links = vec![];
            for key in &info.foreign_keys {
                if key.referenced_qualifier() == db
                    && let Some(&parent) = ids.get(&key.referenced_table)
                {
                    out.edges.push((index, parent));
                    links.push(format!(
                        "{}  {}  {}",
                        key.referenced_table,
                        mermaid::relation(&schema[&key.referenced_table], info, key),
                        key.name
                    ));
                }
            }
            let rows = if overview {
                0
            } else {
                info.columns.len() + links.len()
            };
            let height = HEADER + LINE * rows as f32;
            out.width = out.width.max(x + CARD);
            out.height = out.height.max(y + height);
            out.nodes.push(Node {
                name: name.clone(),
                x,
                y,
                height,
                links,
            });
        }
        out
    }
}

#[derive(Default)]
struct View {
    scale: f32,
    min: f32,
    x: f32,
    y: f32,
}

impl View {
    fn reset(&mut self, layout: &Layout, w: f32, h: f32) {
        let scale = if layout.overview && w > 0. && h > 0. {
            (w / layout.width).min(h / layout.height).min(1.)
        } else {
            1.
        };
        *self = Self {
            scale,
            min: scale.min(0.1),
            x: 0.,
            y: 0.,
        };
    }

    fn zoom(&mut self, factor: f32, x: f32, y: f32) {
        let next = (self.scale * factor).clamp(self.min, 4.);
        let ratio = next / self.scale;
        self.x = x + (self.x - x) * ratio;
        self.y = y + (self.y - y) * ratio;
        self.scale = next;
    }
}

struct Diagram {
    db: String,
    schema: Schema,
    chosen: Selection,
    loading: bool,
    error: String,
    unavailable: bool,
    exporting: bool,
    search: Entity<InputState>,
    layout: Layout,
    view: View,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Point<Pixels>>,
}

impl Diagram {
    fn new(
        connection: Connection,
        db: String,
        namespace: Option<String>,
        initial: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search tables…"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let target = namespace.clone().unwrap_or_else(|| db.clone());
        let task = cx.background_spawn(async move {
            connection
                .session
                .schema_metadata(harbor_core::session::Namespace {
                    database: Some(&db),
                    schema: namespace.as_deref(),
                })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Err(e) => this.error = format!("Could not load the schema. {e}"),
                    Ok(schema) => {
                        this.schema = schema;
                        if let Some(name) = initial {
                            if this.schema.contains_key(&name) {
                                this.chosen.insert(name);
                            } else {
                                this.unavailable = true;
                            }
                        }
                        this.refresh();
                    }
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            db: target,
            schema: Schema::new(),
            chosen: Selection::new(),
            loading: true,
            error: String::new(),
            unavailable: false,
            exporting: false,
            search,
            layout: Layout::default(),
            view: View {
                scale: 1.,
                min: 0.1,
                ..Default::default()
            },
            bounds: Rc::default(),
            drag: None,
        }
    }

    fn refresh(&mut self) {
        self.layout = Layout::new(&self.db, &self.schema, &self.chosen);
        self.reset();
    }

    fn reset(&mut self) {
        let size = self.bounds.get().size;
        self.view.reset(
            &self.layout,
            f32::from(size.width) - 32.,
            f32::from(size.height) - 32.,
        );
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        if self.chosen.is_empty() || self.exporting {
            return;
        }
        self.exporting = true;
        self.error.clear();
        let text = mermaid::source(&self.db, &self.schema, &self.chosen, true);
        cx.spawn(async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("Mermaid", &["mmd"])
                .set_file_name("schema.mmd")
                .save_file()
                .await;
            let result = if let Some(file) = file {
                cx.background_spawn(async move { std::fs::write(file.path(), text) })
                    .await
            } else {
                Ok(())
            };
            let _ = this.update(cx, |this, cx| {
                this.exporting = false;
                if let Err(e) = result {
                    this.error = format!("Could not export Mermaid code. {e}");
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn controls(&self, cx: &Context<Self>) -> impl IntoElement {
        let filter = self.search.read(cx).value().trim().to_lowercase();
        let filtered = self
            .schema
            .keys()
            .filter(|name| name.to_lowercase().contains(&filter))
            .collect::<Vec<_>>();
        let count = self.chosen.len();
        let select_all = crate::components::text_action("select-all", "Select all")
            .accessibility_label("Select all tables")
            .disabled(count == self.schema.len())
            .on_click(cx.listener(|s, _, _, cx| {
                s.chosen = s.schema.keys().cloned().collect();
                s.unavailable = false;
                s.refresh();
                cx.notify()
            }));
        let clear = crate::components::text_action("clear", "Clear")
            .accessibility_label("Clear selection")
            .disabled(count == 0)
            .on_click(cx.listener(|s, _, _, cx| {
                s.chosen.clear();
                s.unavailable = false;
                s.refresh();
                cx.notify()
            }));
        v_flex()
            .w(px(254.))
            .h_full()
            .p_3()
            .gap_2()
            .bg(cx.theme().sidebar)
            .rounded(px(10.))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Tables"),
                    )
                    .child(crate::components::hint(
                        cx,
                        format!("{count} of {} selected", self.schema.len()),
                    )),
            )
            .child(
                Input::new(&self.search)
                    .small()
                    .cleanable(true)
                    .aria_label("Search diagram tables"),
            )
            .child(h_flex().justify_between().child(select_all).child(clear))
            .when(count > 100, |root| {
                root.child(
                    div()
                        .text_color(cx.theme().warning)
                        .child("Rendering a diagram with more than 100 tables may be slow."),
                )
            })
            .when(!self.error.is_empty(), |root| {
                root.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(self.error.clone()),
                )
            })
            .child(
                v_flex()
                    .id("diagram-tables")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_2()
                    .when(!filter.is_empty() && filtered.is_empty(), |root| {
                        root.child("No tables match your search.")
                    })
                    .children(filtered.into_iter().map(|name| {
                        let table = name.clone();
                        Checkbox::new(SharedString::from(format!("choose-{table}")))
                            .label(name.clone())
                            .checked(self.chosen.contains(name))
                            .on_click(cx.listener(move |s, checked: &bool, _, cx| {
                                if *checked {
                                    s.chosen.insert(table.clone());
                                } else {
                                    s.chosen.remove(&table);
                                }
                                s.unavailable = false;
                                s.refresh();
                                cx.notify();
                            }))
                    })),
            )
            .child(
                crate::components::dialog_action(
                    "export-mermaid",
                    if self.exporting {
                        "Exporting…"
                    } else {
                        "Export Mermaid…"
                    },
                )
                .w_full()
                .icon(icon(IconName::Download))
                .primary()
                .disabled(count == 0 || self.exporting)
                .on_click(cx.listener(|s, _, _, cx| s.export(cx))),
            )
    }

    fn graph(&self, cx: &App) -> Div {
        let s = self.view.scale;
        let mut graph = div()
            .absolute()
            .left(relative(0.5))
            .top(relative(0.5))
            .ml(px(self.view.x - self.layout.width * s / 2.))
            .mt(px(self.view.y - self.layout.height * s / 2.));
        let segment = |x1: f32, y1: f32, x2: f32, y2: f32| {
            div()
                .absolute()
                .left(px(x1.min(x2) * s))
                .top(px(y1.min(y2) * s))
                .w(px(((x2 - x1).abs() * s).max(1.)))
                .h(px(((y2 - y1).abs() * s).max(1.)))
                .bg(cx.theme().success)
        };
        for (i, &(from, to)) in self.layout.edges.iter().enumerate() {
            let child = &self.layout.nodes[from];
            let parent = &self.layout.nodes[to];
            let offset = 18. + (i % 5) as f32 * 5.;
            let start = child.x + CARD;
            let end = parent.x;
            let top = child.y.min(parent.y) - offset;
            let y = child.y + HEADER / 2.;
            let target = parent.y + HEADER / 2.;
            // Route links in the gutters between tables, including cycles and self references.
            graph = graph
                .child(segment(start, y, start + offset, y))
                .child(segment(start + offset, y, start + offset, top))
                .child(segment(start + offset, top, end - offset, top))
                .child(segment(end - offset, top, end - offset, target))
                .child(segment(end - offset, target, end, target))
                .child(
                    div()
                        .absolute()
                        .left(px(end * s - 4.))
                        .top(px(target * s - 4.))
                        .size(px(8.))
                        .rounded_full()
                        .bg(cx.theme().success),
                );
        }
        for node in &self.layout.nodes {
            let meta = &self.schema[&node.name];
            let mut card = v_flex()
                .absolute()
                .left(px(node.x * s))
                .top(px(node.y * s))
                .w(px(CARD * s))
                .h(px(node.height * s))
                .bg(cx.theme().background)
                .border_1()
                .border_color(cx.theme().border)
                .text_size(px(12. * s))
                .overflow_hidden()
                .child(
                    div()
                        .bg(cx.theme().list_active)
                        .h(px(HEADER * s))
                        .line_height(px(HEADER * s))
                        .px(px(8. * s))
                        .truncate()
                        .text_color(cx.theme().link)
                        .child(node.name.clone()),
                );
            if !self.layout.overview {
                card = card
                    .children(meta.columns.iter().enumerate().map(|(i, col)| {
                        h_flex()
                            .h(px(LINE * s))
                            .line_height(px(LINE * s))
                            .px(px(7. * s))
                            .gap(px(5. * s))
                            .when(i % 2 == 1, |r| r.bg(cx.theme().table_even))
                            .child(div().flex_1().truncate().child(col.name.clone()))
                            .child(
                                div()
                                    .max_w(px(117. * s))
                                    .truncate()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(col.column_type.clone()),
                            )
                            .child(
                                div()
                                    .text_color(cx.theme().link)
                                    .child(mermaid::markers(meta, &col.name)),
                            )
                    }))
                    .children(node.links.iter().map(|link| {
                        div()
                            .h(px(LINE * s))
                            .line_height(px(LINE * s))
                            .truncate()
                            .px(px(7. * s))
                            .text_color(cx.theme().success)
                            .child(link.clone())
                    }));
            }
            graph = graph.child(card);
        }
        graph
    }

    fn viewport(&self, cx: &Context<Self>) -> impl IntoElement {
        let bounds = self.bounds.clone();
        let empty = if self.loading {
            "Loading schema…"
        } else if self.layout.too_large {
            "The selection is too large to preview. Select fewer tables or export the Mermaid file."
        } else if self.unavailable {
            "This table is unavailable. Select another table to view its diagram."
        } else if self.schema.is_empty() {
            "No accessible tables in this database."
        } else {
            "Select tables to display their relationships."
        };
        let ready = !self.layout.nodes.is_empty();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id("diagram")
                    .rounded(px(10.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .focusable()
                    .tab_stop(true)
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(cx.theme().background)
                    .child(
                        canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .when(!ready, |r| {
                        r.child(
                            div()
                                .flex()
                                .size_full()
                                .justify_center()
                                .items_center()
                                .child(empty),
                        )
                    })
                    .when(ready, |r| r.child(self.graph(cx)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, _| s.drag = Some(e.position)),
                    )
                    .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, _| s.drag = None))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|s, _, _, _| s.drag = None))
                    .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                        if let Some(start) = s.drag
                            && e.pressed_button == Some(MouseButton::Left)
                        {
                            let delta = e.position - start;
                            s.view.x += f32::from(delta.x);
                            s.view.y += f32::from(delta.y);
                            s.drag = Some(e.position);
                            cx.notify();
                        }
                    }))
                    .on_scroll(cx.listener(|s, e: &ScrollEvent, _, cx| {
                        let offset = e.position - s.bounds.get().center();
                        let factor = (f32::from(e.delta.pixel_delta(px(16.)).y) / 500.).exp();
                        s.view.zoom(factor, offset.x.into(), offset.y.into());
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                        match e.keystroke.key.as_str() {
                            "left" => s.view.x += 40.,
                            "right" => s.view.x -= 40.,
                            "up" => s.view.y += 40.,
                            "down" => s.view.y -= 40.,
                            "=" | "+" => s.view.zoom(1.2, 0., 0.),
                            "-" => s.view.zoom(1. / 1.2, 0., 0.),
                            "0" => s.reset(),
                            _ => return,
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .when(ready, |r| {
                r.child(
                    h_flex()
                        .p_2()
                        .gap_2()
                        .when(self.layout.overview, |r| {
                            r.child("Overview · Columns are included in the Mermaid export")
                        })
                        .child(div().flex_1())
                        .child(
                            tool("out", "Zoom out", gpui_kit::assets::IconName::Minus)
                                .disabled(self.view.scale <= self.view.min)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.view.zoom(1. / 1.2, 0., 0.);
                                    cx.notify();
                                })),
                        )
                        .child(format!("{:.1}%", self.view.scale * 100.))
                        .child(
                            tool("in", "Zoom in", gpui_kit::assets::IconName::Plus)
                                .disabled(self.view.scale >= 4.)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.view.zoom(1.2, 0., 0.);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("reset")
                                .small()
                                .label("Reset")
                                .accessibility_label("Reset diagram view")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.reset();
                                    cx.notify()
                                })),
                        ),
                )
            })
    }
}

impl Render for Diagram {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(window.viewport_size().height - px(144.))
            .w_full()
            .gap_3()
            .text_size(px(13.))
            .child(self.controls(cx))
            .child(self.viewport(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overview_resets_to_fit_and_keeps_the_cursor_stationary() {
        let layout = Layout {
            width: 10000.,
            height: 800.,
            overview: true,
            ..Default::default()
        };
        let mut view = View::default();
        view.reset(&layout, 600., 400.);
        assert_eq!(view.min, 0.06);
        view.zoom(2., 75., 80.);
        assert_eq!((view.x, view.y), (-75., -80.));
        view.reset(&layout, 600., 400.);
        assert_eq!(view.scale, view.min);
        assert_eq!((view.x, view.y), (0., 0.));
    }
}
