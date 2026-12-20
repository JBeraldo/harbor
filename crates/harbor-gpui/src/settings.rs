use crate::appearance::{self, Backdrop, ThemeChoice};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Context, IntoElement, ParentElement, Render, Styled, Window,
    component::{
        ActiveTheme, WindowExt,
        button::ButtonVariants,
        h_flex,
        radio::{Radio, RadioGroup},
        v_flex,
    },
    div, px,
};

pub fn open(window: &mut Window, cx: &mut App) {
    let panel = cx.new(|_| SettingsPanel { error: None });
    crate::components::open_dialog(
        window,
        cx,
        "Settings",
        gpui_kit::assets::IconName::Settings,
        px(600.),
        move |dialog, _, cx| {
            dialog.child(panel.clone()).footer(
                crate::components::dialog_footer(cx)
                    .child(crate::components::hint(cx, "Changes save automatically."))
                    .child(div().flex_1())
                    .child(
                        crate::components::dialog_action("settings-done", "Done")
                            .primary()
                            .on_click(|_, w, cx| w.close_dialog(cx)),
                    ),
            )
        },
    );
}

struct SettingsPanel {
    error: Option<String>,
}

impl SettingsPanel {
    fn save(&mut self, settings: appearance::Settings, window: &Window, cx: &mut Context<Self>) {
        self.error = appearance::set(settings, window, cx)
            .err()
            .map(|error| format!("Could not save settings: {error}"));
        cx.notify();
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use harbor_core::database::PreviewBudget::*;
        let budgets = [Small, Standard, Large];
        let current = appearance::settings(cx);
        let theme = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];
        let backdrop = [Backdrop::Opaque, Backdrop::Subtle, Backdrop::Standard];
        let row = |name: &'static str, detail: &'static str, controls: RadioGroup| {
            v_flex()
                .gap_2()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                .child(controls.flex_none().w_full().gap_2())
                .when(!detail.is_empty(), |r| {
                    r.child(crate::components::hint(cx, detail))
                })
        };
        let option = |id, label: &'static str, selected| {
            Radio::new(id)
                .label(label)
                .flex_1()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(if selected {
                    cx.theme().ring
                } else {
                    cx.theme().border
                })
                .when(selected, |r| r.bg(cx.theme().accent))
        };
        let themes = RadioGroup::horizontal("settings-theme")
            .selected_index(theme.iter().position(|v| *v == current.theme))
            .children(
                [
                    ("theme-system", "System", ThemeChoice::System),
                    ("theme-light", "Light", ThemeChoice::Light),
                    ("theme-dark", "Dark", ThemeChoice::Dark),
                ]
                .map(|(id, label, choice)| option(id, label, choice == current.theme)),
            )
            .on_change(cx.listener(move |this, index: &usize, window, cx| {
                if let Some(&theme) = theme.get(*index) {
                    this.save(
                        appearance::Settings {
                            theme,
                            ..appearance::settings(cx)
                        },
                        window,
                        cx,
                    );
                }
            }));
        let transparency = RadioGroup::horizontal("settings-transparency")
            .selected_index(backdrop.iter().position(|v| *v == current.backdrop))
            .children(
                [
                    ("transparency-off", "Off", Backdrop::Opaque),
                    ("transparency-subtle", "Subtle", Backdrop::Subtle),
                    ("transparency-standard", "Standard", Backdrop::Standard),
                ]
                .map(|(id, label, choice)| option(id, label, choice == current.backdrop)),
            )
            .on_change(cx.listener(move |this, index: &usize, window, cx| {
                if let Some(&backdrop) = backdrop.get(*index) {
                    this.save(
                        appearance::Settings {
                            backdrop,
                            ..appearance::settings(cx)
                        },
                        window,
                        cx,
                    );
                }
            }));
        let memory = RadioGroup::horizontal("preview-budget")
            .selected_index(budgets.iter().position(|v| *v == current.preview_budget))
            .children(
                [
                    ("preview-small", "8 MiB", Small),
                    ("preview-standard", "32 MiB", Standard),
                    ("preview-large", "64 MiB", Large),
                ]
                .map(|(id, label, choice)| option(id, label, choice == current.preview_budget)),
            )
            .on_change(cx.listener(move |this, index: &usize, window, cx| {
                if let Some(&preview_budget) = budgets.get(*index) {
                    this.save(
                        appearance::Settings {
                            preview_budget,
                            ..appearance::settings(cx)
                        },
                        window,
                        cx,
                    );
                }
            }));
        v_flex()
            .pt_2()
            .gap_4()
            .child(row("Theme", "", themes))
            .when(
                cfg!(any(target_os = "macos", target_os = "linux")),
                |panel| panel.child(row("Window transparency", "", transparency)),
            )
            .child(row(
                "SQL preview memory",
                "Shared by all results in each new batch. Exports are unaffected.",
                memory,
            ))
            .when_some(self.error.clone(), |panel, error| {
                panel.child(h_flex().text_color(cx.theme().danger).child(error))
            })
    }
}
