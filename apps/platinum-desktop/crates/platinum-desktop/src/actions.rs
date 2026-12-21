use gpui_kit::{
    Action, App, KeyBinding, KeyBindingContextPredicate, KeyBindingMetaIndex, Menu, MenuItem,
    actions,
};
use platinum_core::keybindings::KeybindingStore;
use std::rc::Rc;

actions!(
    platinum_desktop,
    [
        Quit,
        NewThread,
        FocusComposer,
        OpenCommandPalette,
        StopActiveRun,
        FindInThread,
        CyclePermissionMode,
        ToggleSidebar,
        ToggleFilesPanel,
        ToggleTerminalPanel,
        ToggleDiffPanel,
        OpenSettings,
        OpenHome,
        OpenDevices,
        ToggleThemeMode,
        RefreshWorkspace,
        CloseActivePanel,
        SaveActiveFile,
        InvokeReviewRefresh,
        InvokeReviewShowDiff,
        InvokeReviewOpenLine,
        InvokeReviewInspectHistorical,
        InvokeReviewAttach,
        InvokeDeclaredAction1,
        InvokeDeclaredAction2,
        InvokeDeclaredAction3,
        InvokeDeclaredAction4,
    ]
);

/// Result of binding shortcuts from [`KeybindingStore`] into GPUI's keymap (`V2-05`).
///
/// Surfaces any unbound action IDs instead of silently swallowing unknown actions,
/// and reports which dynamic declared actions were assigned to slots 1..=4.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeybindRegistrationReport {
    pub dynamic_slots: [Option<String>; 4],
    pub unbound_action_ids: Vec<String>,
}

/// Register application keybindings from [`KeybindingStore`] (falling back to defaults)
/// and then macOS native menus (`gpui-kit` coding guide: always bind keys before setting
/// menus so shortcuts appear accurately in the menu bar).
pub fn bind_keys_and_menus(cx: &mut App) {
    bind_keys_from_store(cx, &KeybindingStore::new_in_memory());
    install_native_menus(cx);
}

/// Tags the bindings Platinum owns in the app-wide GPUI keymap. GPUI Kit's own bindings
/// carry no tag, so a rebind can replace exactly Platinum's set.
const PLATINUM_KEYMAP: KeyBindingMetaIndex = KeyBindingMetaIndex(0x504c_4154);

/// Make the keymap dispatch exactly the shortcuts in `store`: Platinum's previous bindings
/// are replaced, so an edited, unassigned or reset chord stops answering, while every
/// GPUI Kit binding stays in place, once, ahead of Platinum's.
pub fn bind_keys_from_store(cx: &mut App, store: &KeybindingStore) -> KeybindRegistrationReport {
    let mut bindings = Vec::new();
    let mut report = KeybindRegistrationReport::default();
    let mut next_dynamic_slot = 0usize;

    for entry in store.effective_bindings() {
        let Some(ref chord) = entry.chord else {
            continue;
        };
        let predicate: Option<Rc<KeyBindingContextPredicate>> = entry
            .context
            .as_gpui_context()
            .and_then(|ctx| KeyBindingContextPredicate::parse(ctx).ok())
            .map(Rc::new);
        let action: Option<Box<dyn Action>> = match entry.action_id.as_str() {
            "app.quit" => Some(Box::new(Quit)),
            "app.command_palette" => Some(Box::new(OpenCommandPalette)),
            "app.settings" => Some(Box::new(OpenSettings)),
            "thread.new" => Some(Box::new(NewThread)),
            "thread.focus_composer" => Some(Box::new(FocusComposer)),
            "thread.find" => Some(Box::new(FindInThread)),
            "thread.stop" => Some(Box::new(StopActiveRun)),
            "thread.cycle_permission_mode" => Some(Box::new(CyclePermissionMode)),
            "nav.home" => Some(Box::new(OpenHome)),
            "nav.devices" => Some(Box::new(OpenDevices)),
            "view.sidebar" => Some(Box::new(ToggleSidebar)),
            "view.files" => Some(Box::new(ToggleFilesPanel)),
            "view.terminal" => Some(Box::new(ToggleTerminalPanel)),
            "view.review" => Some(Box::new(ToggleDiffPanel)),
            "view.theme_mode" => Some(Box::new(ToggleThemeMode)),
            "view.refresh" => Some(Box::new(RefreshWorkspace)),
            "view.close_panel" => Some(Box::new(CloseActivePanel)),
            "editor.save" => Some(Box::new(SaveActiveFile)),
            "refresh" | "review.refresh" => Some(Box::new(InvokeReviewRefresh)),
            "showDiff" | "review.show_diff" => Some(Box::new(InvokeReviewShowDiff)),
            "editFile" | "review.edit_file" => Some(Box::new(InvokeReviewOpenLine)),
            "inspectHistorical" | "review.inspect_historical" => {
                Some(Box::new(InvokeReviewInspectHistorical))
            }
            "attach" | "review.attach" => Some(Box::new(InvokeReviewAttach)),
            other if store.is_action_registered(other) && next_dynamic_slot < 4 => {
                let slot_action: Box<dyn Action> = match next_dynamic_slot {
                    0 => Box::new(InvokeDeclaredAction1),
                    1 => Box::new(InvokeDeclaredAction2),
                    2 => Box::new(InvokeDeclaredAction3),
                    _ => Box::new(InvokeDeclaredAction4),
                };
                report.dynamic_slots[next_dynamic_slot] = Some(other.to_string());
                next_dynamic_slot += 1;
                Some(slot_action)
            }
            unknown => {
                report.unbound_action_ids.push(unknown.to_string());
                None
            }
        };
        if let Some(action) = action
            && let Ok(binding) = KeyBinding::load(chord, action, predicate, false, None, cx)
        {
            bindings.push(binding.with_meta(PLATINUM_KEYMAP));
        }
    }
    let kept: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| binding.meta() != Some(PLATINUM_KEYMAP))
        .cloned()
        .collect();
    cx.clear_key_bindings();
    cx.bind_keys(kept.into_iter().chain(bindings));
    report
}

fn install_native_menus(cx: &mut App) {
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
            name: "File".into(),
            items: vec![
                MenuItem::action("Toggle Files & Editor", ToggleFilesPanel),
                MenuItem::action("Save Active File", SaveActiveFile),
                MenuItem::separator(),
                MenuItem::action("Close Active Panel", CloseActivePanel),
            ],
            disabled: false,
        },
        Menu {
            name: "Threads".into(),
            items: vec![
                MenuItem::action("New Thread", NewThread),
                MenuItem::action("Focus Composer", FocusComposer),
                MenuItem::action("Find in Thread…", FindInThread),
                MenuItem::action("Cycle Permission Mode", CyclePermissionMode),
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
                MenuItem::action("Toggle Files & Editor", ToggleFilesPanel),
                MenuItem::action("Toggle Terminal", ToggleTerminalPanel),
                MenuItem::action("Toggle Code Review", ToggleDiffPanel),
                MenuItem::separator(),
                MenuItem::action("Toggle Light / Dark", ToggleThemeMode),
                MenuItem::action("Refresh Workspace", RefreshWorkspace),
            ],
            disabled: false,
        },
    ]);
}
