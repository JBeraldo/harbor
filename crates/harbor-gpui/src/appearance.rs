use gpui_kit::{
    App, Global, Hsla, ParentElement, Styled, Window,
    component::{Theme, ThemeMode},
    px, rgb,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Backdrop {
    Opaque,
    Subtle,
    Standard,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub theme: ThemeChoice,
    pub backdrop: Backdrop,
    pub preview_budget: harbor_core::database::PreviewBudget,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: if cfg!(target_os = "macos") {
                ThemeChoice::System
            } else {
                ThemeChoice::Dark
            },
            backdrop: Backdrop::Standard,
            preview_budget: Default::default(),
        }
    }
}
impl Global for Settings {}

pub fn settings(cx: &App) -> Settings {
    *cx.global::<Settings>()
}

pub fn set(settings: Settings, window: &Window, cx: &mut App) -> Result<(), String> {
    let dir = crate::config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let data = serde_json::to_vec(&settings).map_err(|e| e.to_string())?;
    harbor_core::storage::write_atomic(&dir, &dir.join("appearance.json"), &data)?;
    cx.set_global(settings);
    apply(mode(settings.theme, window.appearance().into()), cx);
    cx.refresh_windows();
    Ok(())
}

fn mode(choice: ThemeChoice, system: ThemeMode) -> ThemeMode {
    match choice {
        ThemeChoice::System => system,
        ThemeChoice::Light => ThemeMode::Light,
        ThemeChoice::Dark => ThemeMode::Dark,
    }
}

pub fn init(cx: &mut App) {
    let settings = std::fs::read(crate::config_dir().join("appearance.json"))
        .ok()
        .and_then(|data| serde_json::from_slice::<Settings>(&data).ok())
        .unwrap_or_default();
    cx.set_global(settings);
    apply(mode(settings.theme, cx.window_appearance().into()), cx);
}

pub fn observe(window: &Window) {
    window
        .observe_window_appearance(|window, cx| {
            let mode = mode(settings(cx).theme, window.appearance().into());
            if Theme::global(cx).mode != mode {
                apply(mode, cx);
            }
        })
        .detach();
}

fn apply(mode: ThemeMode, cx: &mut App) {
    // Load the matching editor and syntax theme before overriding the chrome.
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        let pair = |light, dark| -> Hsla { rgb(if mode.is_dark() { dark } else { light }).into() };
        if cfg!(target_os = "macos") {
            theme.font_family = ".SystemUIFont".into();
            theme.mono_font_family = "Menlo".into();
        }
        theme.radius = px(9.);
        theme.radius_lg = px(18.);
        let c = &mut theme.colors;
        c.background = pair(0xffffff, 0x1b1b20);
        c.foreground = pair(0x222128, 0xf2f2f5);
        c.muted_foreground = pair(0x62616a, 0xbbb9c2);
        c.border = pair(0xd9d9dd, 0x434346);
        c.input = pair(0xc7c7cc, 0x545458);
        c.sidebar = pair(0xeeeef4, 0x202027);
        c.title_bar = pair(0xf8f8fb, 0x27272e);
        c.title_bar_border = c.border;
        c.status_bar = c.title_bar;
        c.tab_bar = c.sidebar;
        c.tab_active = pair(0xffffff, 0x57565f).opacity(0.68);
        c.list_hover = c.foreground.opacity(0.07);
        c.list_active = pair(0xdce9f2, 0x303e49);
        c.primary = pair(0x476d8c, 0x476d8c);
        c.primary_hover = pair(0x537d9f, 0x537d9f);
        c.primary_active = pair(0x3b607c, 0x3b607c);
        c.primary_foreground = rgb(0xffffff).into();
        c.button_primary = c.primary;
        c.button_primary_hover = c.primary_hover;
        c.button_primary_active = c.primary_active;
        c.button_primary_foreground = c.primary_foreground;
        c.link = pair(0x365e7e, 0xa5c5df);
        c.ring = pair(0x476d8c, 0xa5c5df);
        c.caret = c.ring;
        c.selection = c.ring.opacity(0.28);
        c.success = pair(0x187442, 0x63d985);
        c.warning = pair(0x905300, 0xffc15e);
        c.danger = pair(0xb82726, 0xff8480);
        c.table = c.background;
        c.table_even = pair(0xf6f6f8, 0x252527);
        c.table_head = c.title_bar;
        c.table_head_foreground = c.foreground;
        c.table_row_border = c.border.opacity(0.55);
        // GPUI paints the selection over cell content, including the active editor.
        c.table_active = c.ring.opacity(0.10);
        c.table_active_border = c.ring.opacity(0.65);
        c.table_hover = c.list_hover;
        let syntax = &mut std::sync::Arc::make_mut(&mut theme.highlight_theme).style;
        syntax.editor_gutter_background = Some(gpui::transparent_black());
        syntax.editor_active_line = Some(c.foreground.opacity(0.045));
    });
}

// A single tint over the native backdrop lets the toolbar and sidebar share
// the same material. Data surfaces add their own contrast on top.
pub fn backdrop(cx: &App) -> gpui::Background {
    let theme = Theme::global(cx);
    let tint = theme.sidebar;
    let opacity = if !cfg!(any(target_os = "macos", target_os = "linux"))
        || settings(cx).backdrop == Backdrop::Opaque
    {
        1.
    } else if settings(cx).backdrop == Backdrop::Subtle {
        0.88
    } else if theme.is_dark() {
        0.61
    } else {
        0.68
    };
    gpui::linear_gradient(
        155.,
        gpui::linear_color_stop(tint.opacity(opacity), 0.),
        gpui::linear_color_stop(theme.title_bar.opacity((opacity + 0.11).min(1.)), 1.),
    )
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
    use gpui::component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
    };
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

pub fn action_icon(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    icon: gpui::assets::IconName,
) -> gpui::component::button::Button {
    use gpui::component::{
        Icon, Sizable,
        button::{Button, ButtonVariants},
    };
    let label = label.into();
    Button::new(id)
        .ghost()
        .small()
        .size(px(28.))
        .rounded(px(9.))
        .icon(Icon::new(icon).with_size(px(16.)))
        .accessibility_label(label.clone())
        .tooltip(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn table_selection_keeps_the_editor_visible(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                apply(mode, cx);
                assert!(Theme::global(cx).colors.table_active.a < 0.3);
            }
        });
    }
}
