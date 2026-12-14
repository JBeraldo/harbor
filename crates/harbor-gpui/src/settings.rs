use crate::appearance::{self, Backdrop, ThemeChoice};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Context, IntoElement, ParentElement, Render, Styled, Window,
    component::{
        ActiveTheme, WindowExt, h_flex,
        radio::{Radio, RadioGroup},
        v_flex,
    },
    div, px,
};

pub fn open(window: &mut Window, cx: &mut App) {
    let panel = cx.new(|_| SettingsPanel { error: None });
    window.open_dialog(cx, move |dialog, _, cx| {
        crate::components::dialog_surface(dialog, cx)
            .title("Settings")
            .width(px(620.))
            .centered()
            .child(panel.clone())
    });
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
        v_flex()
            .gap_5()
            .pb_2()
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Appearance"),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("Theme"),
                    )
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child("Choose how Harbor looks."),
                    )
                    .child(
                        RadioGroup::horizontal("settings-theme")
                            .selected_index(theme.iter().position(|value| *value == current.theme))
                            .child(Radio::new("theme-system").label("System"))
                            .child(Radio::new("theme-light").label("Light"))
                            .child(Radio::new("theme-dark").label("Dark"))
                            .on_change(cx.listener(move |this, index: &usize, window, cx| {
                                if let Some(choice) = theme.get(*index) {
                                    let mut settings = appearance::settings(cx);
                                    settings.theme = *choice;
                                    this.save(settings, window, cx);
                                }
                            })),
                    ),
            )
            .when(
                cfg!(any(target_os = "macos", target_os = "linux")),
                |panel| {
                    panel.child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Transparency"),
                            )
                            .child(
                                div()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Adjust the window background."),
                            )
                            .child(
                                RadioGroup::horizontal("settings-transparency")
                                    .selected_index(
                                        backdrop
                                            .iter()
                                            .position(|value| *value == current.backdrop),
                                    )
                                    .child(Radio::new("transparency-off").label("Off"))
                                    .child(Radio::new("transparency-subtle").label("Subtle"))
                                    .child(Radio::new("transparency-standard").label("Standard"))
                                    .on_change(cx.listener(
                                        move |this, index: &usize, window, cx| {
                                            if let Some(choice) = backdrop.get(*index) {
                                                let mut settings = appearance::settings(cx);
                                                settings.backdrop = *choice;
                                                this.save(settings, window, cx);
                                            }
                                        },
                                    )),
                            ),
                    )
                },
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("SQL preview memory"),
                    )
                    .child(
                        div().text_color(cx.theme().muted_foreground).child(
                            "Shared by all results in each new batch. Exports are unaffected.",
                        ),
                    )
                    .child(
                        RadioGroup::horizontal("preview-budget")
                            .selected_index(
                                budgets.iter().position(|b| *b == current.preview_budget),
                            )
                            .child(Radio::new("preview-small").label("8 MiB"))
                            .child(Radio::new("preview-standard").label("32 MiB"))
                            .child(Radio::new("preview-large").label("64 MiB"))
                            .on_change(cx.listener(move |this, index: &usize, window, cx| {
                                if let Some(&budget) = budgets.get(*index) {
                                    let mut settings = appearance::settings(cx);
                                    settings.preview_budget = budget;
                                    this.save(settings, window, cx);
                                }
                            })),
                    ),
            )
            .when_some(self.error.clone(), |panel, error| {
                panel.child(h_flex().text_color(cx.theme().danger).child(error))
            })
    }
}
