use super::*;

#[gpui_kit::test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn new_window_keeps_its_title_bar_while_connections_is_open(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        let strip = window.find("modal-window-drag").bounds();
        assert_eq!(
            strip.size.height,
            window.find("workspace-title").bounds().size.height
        );
        // The lower part of the toolbar is below GPUI's default title strip.
        window.click_at(
            "modal-window-drag",
            gpui::point(
                strip.size.width - gpui::px(8.),
                strip.size.height - gpui::px(8.),
            ),
            cx,
        );
        assert!(gpui::component::GlobalState::is_text_selection_suppressed(
            cx
        ));
        assert!(window.has_active_dialog(cx));
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        assert!(window.try_find("modal-window-drag").is_none());
        assert!(window.find("workspace-title").visible());
        crate::settings::open(window, cx);
        window.render_frame(cx);
        window.click_at(
            "modal-window-drag",
            gpui::point(gpui::px(70.), gpui::px(46.)),
            cx,
        );
        assert!(
            window.has_active_dialog(cx),
            "pressing the exposed toolbar dismissed Settings"
        );
        let header = window.find("dialog-handle").bounds().center();
        window.drag(header, gpui::point(header.x, gpui::px(24.)), cx);
        let top = window.find("dialog-handle").bounds().center();
        assert!(top.y < strip.bottom());
        window.drag(top, header, cx);
        assert!(window.find("dialog-handle").bounds().center().y > strip.bottom());
    })
    .unwrap();
}

// GPUI's test platform implements start_window_move with unimplemented!().
// Match GPUI Kit's TitleBar test to check dispatch up to that platform boundary.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[gpui_kit::test]
#[should_panic(expected = "not implemented")]
fn moving_from_toolbar_edge_reaches_platform_move(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let strip = w.find("modal-window-drag").bounds();
        let start = gpui::point(strip.center().x, strip.bottom() - gpui::px(1.));
        w.drag(start, start + gpui::point(gpui::px(0.), gpui::px(120.)), cx);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn close_commands_respect_unsaved_connection_changes(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.wait_for(handle.into(), std::time::Duration::from_secs(5), |w, _| {
        w.try_find("new-profile")
            .is_some_and(|b| b.disabled() != Some(true))
    })
    .await;
    cx.update_window(handle.into(), |_, w, cx| {
        w.click("new-profile", cx);
        w.render_frame(cx);
        w.click("backend-sqlite", cx);
        w.render_frame(cx);
        assert!(w.try_find("browse-sqlite").is_some());
        workspace.update(cx, |this, cx| {
            this.handle(Event::OpenSettings, w, cx);
            this.handle(Event::CloseActiveTab, w, cx);
        });
    })
    .unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(workspace.read(cx).tabs.len(), 1);
        assert!(w.find("keep").visible());
        w.click("keep", cx);
        workspace.update(cx, |this, cx| this.handle(Event::CloseWindow, w, cx));
    })
    .unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("keep").visible());
        w.click("confirm", cx);
        assert!(!w.has_active_dialog(cx));
        assert_eq!(workspace.read(cx).tabs.len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_menu_opens_settings_by_keyboard_when_offline(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        window.click("welcome-write", cx);
        window.render_frame(cx);
        window.click("more-files", cx);
        window.render_frame(cx);
        let popup = window.find("popup-menu").bounds();
        assert!(popup.right() <= window.viewport_size().width);
        let quick_open = window.within("popup-menu").find(0usize);
        assert_eq!(quick_open.disabled(), Some(true));
        window.press("up", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("dialog-handle").label(), Some("Settings"));
        assert!(window.try_find("popup-menu").is_none());
        window.press("escape", cx);
    })
    .unwrap();
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        window.input("SELECT 2", cx);
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected SQL console")
        };
        assert_eq!(view.read(cx).editor.read(cx).value().as_ref(), "SELECT 2");
    })
    .unwrap();
}

#[gpui_kit::test]
async fn cancelling_application_quit_keeps_other_windows_open(cx: &mut TestAppContext) {
    use gpui_kit::test::TestAppContextExt;
    use std::time::Duration;
    cx.update(crate::init);
    let mut workspaces = Vec::new();
    let mut handles = Vec::new();
    for _ in 0..2 {
        let mut view = None;
        let handle = cx.add_window(|w, cx| {
            let workspace = cx.new(|cx| Workspace::new(false, w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        handles.push(handle);
        workspaces.push(view.unwrap());
    }
    let workspace = workspaces[0].clone();
    cx.update_window(handles[0].into(), |_, w, cx| {
        w.render_frame(cx);
        w.close_all_dialogs(cx);
        workspace.update(cx, |ws, cx| {
            let Tab::Sql { view, .. } = ws.active_tab().unwrap() else {
                panic!()
            };
            view.read(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_value("SELECT 1", w, cx));
            cx.global_mut::<super::QuitState>().0 = true;
            ws.request_close(None, w, cx);
            assert!(ws.prompting);
        });
    })
    .unwrap();
    cx.simulate_prompt_answer("Cancel");
    cx.wait_for(handles[0].into(), Duration::from_secs(5), |_, cx| {
        !workspace.read(cx).prompting
    })
    .await;
    cx.update(|cx| {
        assert!(!cx.global::<super::QuitState>().0);
        assert!(workspaces.iter().all(|view| !view.read(cx).tabs.is_empty()));
    });
}
