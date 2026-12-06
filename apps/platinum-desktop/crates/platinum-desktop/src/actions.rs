use gpui_kit::{App, KeyBinding, Menu, MenuItem, actions};

actions!(
    platinum_desktop,
    [
        Quit,
        NewThread,
        FocusComposer,
        OpenCommandPalette,
        StopActiveRun,
        ToggleSidebar,
        ToggleTerminalPanel,
        ToggleDiffPanel,
        OpenSettings,
        OpenHome,
        OpenDevices,
        ToggleThemeMode,
        RefreshWorkspace,
        CloseActivePanel,
    ]
);

/// Register application keybindings first, then macOS native menus (`gpui-kit`
/// coding guide: always bind keys before setting menus so shortcuts appear).
pub fn bind_keys_and_menus(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-k", OpenCommandPalette, None),
        KeyBinding::new("cmd-n", NewThread, None),
        KeyBinding::new("cmd-l", FocusComposer, None),
        KeyBinding::new("escape", StopActiveRun, Some("PlatinumWorkbench")),
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-j", ToggleTerminalPanel, None),
        KeyBinding::new("cmd-d", ToggleDiffPanel, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-shift-h", OpenHome, None),
        KeyBinding::new("cmd-shift-e", OpenDevices, None),
        KeyBinding::new("cmd-shift-t", ToggleThemeMode, None),
        KeyBinding::new("cmd-r", RefreshWorkspace, None),
        KeyBinding::new("cmd-w", CloseActivePanel, Some("PlatinumWorkbench")),
    ]);

    cx.set_menus(vec![
        Menu {
            name: "Platinum".into(),
            items: vec![
                MenuItem::action("Command Palette…", OpenCommandPalette),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Platinum", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "Threads".into(),
            items: vec![
                MenuItem::action("New Thread", NewThread),
                MenuItem::action("Focus Composer", FocusComposer),
                MenuItem::action("Stop Active Run", StopActiveRun),
                MenuItem::separator(),
                MenuItem::action("Home", OpenHome),
                MenuItem::action("Devices & Runtimes", OpenDevices),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Toggle Sidebar", ToggleSidebar),
                MenuItem::action("Toggle Terminal", ToggleTerminalPanel),
                MenuItem::action("Toggle Git & Review", ToggleDiffPanel),
                MenuItem::separator(),
                MenuItem::action("Toggle Light / Dark", ToggleThemeMode),
                MenuItem::action("Refresh Workspace", RefreshWorkspace),
                MenuItem::action("Close Active Panel", CloseActivePanel),
            ],
            disabled: false,
        },
    ]);
}
