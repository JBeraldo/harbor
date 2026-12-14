//! Shared GPUI controls. Keep action handlers and session checks with their owners.
use crate::appearance::{Backdrop, settings};
use gpui_kit::{
    App, ParentElement, PromptLevel, SharedString, Styled, Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable, Theme,
        button::{Button, ButtonVariants},
        h_flex,
    },
    div, px,
};

/// Dismissing the prompt or losing its window always cancels the action.
pub fn confirm(
    window: &mut Window,
    title: &str,
    detail: Option<&str>,
    action: &'static str,
    cx: &mut App,
) -> impl Future<Output = bool> + use<> {
    let answer = window.prompt(PromptLevel::Warning, title, detail, &["Cancel", action], cx);
    async move { matches!(answer.await, Ok(1)) }
}

fn icon_control(id: &'static str, label: impl Into<SharedString>, icon: Icon) -> Button {
    let label = label.into();
    Button::new(id)
        .ghost()
        .icon(icon)
        .tooltip(label.clone())
        .accessibility_label(label)
}

pub fn small_icon(id: &'static str, label: &'static str, icon: IconName) -> Button {
    icon_control(id, label, Icon::new(icon)).small()
}

pub fn title_action(id: &'static str, label: &'static str, icon: IconName) -> Button {
    icon_control(id, label, Icon::new(icon).with_size(px(17.))).rounded(px(16.))
}

pub fn action_icon(id: &'static str, label: impl Into<SharedString>, icon: IconName) -> Button {
    icon_control(id, label, Icon::new(icon).with_size(px(16.)))
        .small()
        .size(px(28.))
        .rounded(px(9.))
}

pub fn text_action(id: &'static str, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().ghost().label(label)
}

pub fn labeled_action(id: &'static str, label: impl Into<SharedString>, icon: IconName) -> Button {
    text_action(id, label)
        .rounded(px(14.))
        .h(px(28.))
        .icon(Icon::new(icon))
}

pub fn button(id: &'static str, label: impl Into<SharedString>) -> Button {
    Button::new(id).label(label).small().rounded(px(13.))
}

pub fn toolbar_row() -> gpui::Div {
    h_flex().flex_none().gap_2().px_3().py_1p5()
}

pub fn hint(cx: &App, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_color(cx.theme().muted_foreground)
        .text_size(px(12.))
        .child(text.into())
}

pub fn dialog_surface(
    dialog: gpui::component::dialog::Dialog,
    cx: &App,
) -> gpui::component::dialog::Dialog {
    let theme = Theme::global(cx);
    let opacity = match settings(cx).backdrop {
        Backdrop::Opaque => 1.0,
        Backdrop::Subtle => 0.97,
        Backdrop::Standard => 0.93,
    };
    dialog
        .bg(theme.background.opacity(opacity))
        .border_color(
            theme
                .foreground
                .opacity(if theme.is_dark() { 0.16 } else { 0.14 }),
        )
        .rounded(px(16.))
}

pub fn glass(cx: &App) -> gpui::Div {
    let theme = Theme::global(cx);
    gpui_kit::component::h_flex()
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(theme.foreground.opacity(0.09))
        .bg(if theme.is_dark() {
            theme.foreground.opacity(0.08)
        } else {
            theme.background.opacity(0.58)
        })
        .shadow_xs()
        .p(px(2.))
}

pub fn section(label: &'static str, cx: &App) -> gpui::Div {
    gpui::div()
        .pl_2()
        .py_1()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(Theme::global(cx).muted_foreground)
        .child(label)
}

pub fn sidebar_item(
    id: &'static str,
    label: &'static str,
    icon: gpui::assets::IconName,
    cx: &App,
) -> gpui::component::button::Button {
    Button::new(id)
        .ghost()
        .rounded(px(10.))
        .w_full()
        .h(px(35.))
        .accessibility_label(label)
        .child(
            h_flex()
                .w_full()
                .gap_3()
                .child(
                    Icon::new(icon)
                        .with_size(px(17.))
                        .text_color(Theme::global(cx).link),
                )
                .child(label),
        )
}
