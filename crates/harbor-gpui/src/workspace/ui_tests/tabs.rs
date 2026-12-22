use super::*;

#[gpui_kit::test]
fn selecting_a_console_without_executions_hides_output(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        assert_eq!(window.find("table-back").disabled(), Some(true));
        assert_eq!(window.find("table-forward").disabled(), Some(true));
        window.click("toggle-output", cx);
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected console")
        };
        assert!(view.read(cx).output_visible());
        window.click("workspace-new-console", cx);
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected console")
        };
        assert!(!view.read(cx).output_visible());
        workspace.update(cx, |workspace, cx| {
            let first = workspace.tabs[0].id().to_owned();
            workspace.select(first, false, cx);
        });
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected console")
        };
        assert!(!view.read(cx).output_visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn offline_writing_focuses_the_editor_and_preserves_sql_when_hiding_sidebar(
    cx: &mut TestAppContext,
) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        window.click("welcome-write", cx);
        window.render_frame(cx);
        window.input("SELECT 1", cx);
        window.click("toggle-explorer", cx);
        window.render_frame(cx);
        assert!(!workspace.read(cx).layout.explorer);
        assert!(window.find("open").visible());
        let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
            panic!("expected SQL console")
        };
        assert_eq!(view.read(cx).editor.read(cx).value().as_ref(), "SELECT 1");
    })
    .unwrap();
}

#[gpui_kit::test]
fn tab_menu_disables_empty_sides_and_closes_only_its_target(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    let active = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.close_all_dialogs(cx);
            window.render_frame(cx);
            let first = gpui::SharedString::from(format!("tab-{}", workspace.read(cx).active));
            window.click("workspace-new-console", cx);
            window.right_click(first, cx);
            workspace.read(cx).active.clone()
        })
        .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert_eq!(menu.find(2usize).disabled(), Some(true));
        assert_ne!(menu.find(3usize).disabled(), Some(true));
        window.press("down", cx);
        window.press("enter", cx);
        assert_eq!(workspace.read(cx).tabs.len(), 1);
        assert_eq!(workspace.read(cx).active, active);
    })
    .unwrap();
}

#[gpui_kit::test]
fn tabs_open_after_active_and_can_be_dragged(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        window.click("workspace-new-console", cx);
        window.click("workspace-new-console", cx);
        let ids: Vec<String> = workspace
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id().to_owned())
            .collect();
        workspace.update(cx, |v, cx| v.select(ids[0].clone(), false, cx));
        window.render_frame(cx);
        window.click("workspace-new-console", cx);
        let ordered: Vec<String> = workspace
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id().to_owned())
            .collect();
        assert_eq!(ordered[0], ids[0]);
        assert_eq!(ordered[2], ids[1]);
        let source = format!("tab-{}", ordered[3]);
        let target = format!("tab-{}", ordered[0]);
        window.render_frame(cx);
        window.drag_to(
            gpui::SharedString::from(source),
            gpui::SharedString::from(target),
            cx,
        );
        assert_eq!(workspace.read(cx).tabs[0].id(), ordered[3]);
        assert_eq!(workspace.read(cx).active, ordered[1]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_opens_and_creates_independent_consoles(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut workspace = None;
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| Workspace::new(false, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.close_all_dialogs(cx);
        window.render_frame(cx);
        assert!(window.find("workspace-new-console").visible());
        window.click("workspace-new-console", cx);
        assert_eq!(workspace.read(cx).tabs.len(), 2);
        assert_ne!(
            workspace.read(cx).tabs[0].id(),
            workspace.read(cx).tabs[1].id()
        );
        workspace.update(cx, |workspace, cx| {
            let first = workspace.tabs[0].id().to_owned();
            workspace.handle(Event::CloseActiveTab, window, cx);
            assert_eq!(workspace.tabs.len(), 1);
            assert_eq!(workspace.active, first);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn bulk_close_uses_the_context_tab_as_the_boundary(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for (direction, expected) in [
        (CloseTabs::Left, vec![1, 2, 3]),
        (CloseTabs::Right, vec![0, 1]),
        (CloseTabs::Others, vec![1]),
        (CloseTabs::All, vec![]),
    ] {
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |this, cx| {
                for _ in 0..3 {
                    this.new_console(this.active_source(), String::new(), window, cx);
                }
                let ids: Vec<String> = this.tabs.iter().map(|tab| tab.id().to_owned()).collect();
                this.request_close_group(&ids[1], direction, window, cx);
                let remaining: Vec<&str> = this.tabs.iter().map(|tab| tab.id()).collect();
                let expected: Vec<&str> = expected.iter().map(|i| ids[*i].as_str()).collect();
                assert_eq!(remaining, expected);
                assert!(this.active.is_empty() || remaining.contains(&this.active.as_str()));
            });
        })
        .unwrap();
    }
}
