use gpui::{App, Menu, MenuItem, OsAction};
use release_channel::ReleaseChannel;
use zed_actions::{Quit, dev, project_panel};

pub fn app_menus(cx: &mut App) -> Vec<Menu> {
    let mut view_items = vec![
        MenuItem::action(
            "Zoom In",
            zed_actions::IncreaseBufferFontSize { persist: false },
        ),
        MenuItem::action(
            "Zoom Out",
            zed_actions::DecreaseBufferFontSize { persist: false },
        ),
        MenuItem::action(
            "Reset Zoom",
            zed_actions::ResetBufferFontSize { persist: false },
        ),
        MenuItem::action(
            "Reset All Zoom",
            zed_actions::ResetAllZoom { persist: false },
        ),
        MenuItem::separator(),
        MenuItem::action("Toggle Left Sidebar", workspace::ToggleLeftDock),
        MenuItem::action("Toggle Right Sidebar", workspace::ToggleRightDock),
        MenuItem::action("Toggle All Sidebars", workspace::ToggleAllDocks),
        MenuItem::action(
            "展开 / 收起独立左侧栏",
            workspace::ToggleStandaloneLeftSidebar,
        ),
        MenuItem::action(
            "展开 / 收起独立右侧栏",
            workspace::ToggleStandaloneRightSidebar,
        ),
        MenuItem::separator(),
        MenuItem::action("Files", project_panel::ToggleFocus),
        MenuItem::action("大纲", outline_panel::ToggleFocus),
        MenuItem::action("大纲与链接侧栏", crate::markdown_notes_panel::ToggleFocus),
        MenuItem::submenu(Menu::new("日历").items([
            MenuItem::action("显示 / 隐藏日历", crate::note_calendar::ToggleCalendar),
            MenuItem::separator(),
            MenuItem::action(
                "停靠到左侧栏顶部",
                crate::note_calendar::PlaceCalendarLeftTop,
            ),
            MenuItem::action(
                "停靠到左侧栏底部",
                crate::note_calendar::PlaceCalendarLeftBottom,
            ),
            MenuItem::action(
                "停靠到右侧栏顶部",
                crate::note_calendar::PlaceCalendarRightTop,
            ),
            MenuItem::action(
                "停靠到右侧栏底部",
                crate::note_calendar::PlaceCalendarRightBottom,
            ),
            MenuItem::action("停靠到顶部", crate::note_calendar::PlaceCalendarTop),
            MenuItem::action("停靠到底部", crate::note_calendar::PlaceCalendarBottom),
            MenuItem::separator(),
            MenuItem::action(
                "独立左侧栏 · 顶部",
                crate::note_calendar::PlaceCalendarStandaloneLeft,
            ),
            MenuItem::action(
                "独立左侧栏 · 底部",
                crate::note_calendar::PlaceCalendarStandaloneLeftBottom,
            ),
            MenuItem::action(
                "独立右侧栏 · 顶部",
                crate::note_calendar::PlaceCalendarStandaloneRight,
            ),
            MenuItem::action(
                "独立右侧栏 · 底部",
                crate::note_calendar::PlaceCalendarStandaloneRightBottom,
            ),
            MenuItem::separator(),
            MenuItem::action("隐藏日历", crate::note_calendar::HideCalendar),
        ])),
        MenuItem::submenu(Menu::new("Apple Music").items([
            MenuItem::action(
                "显示 / 隐藏 Apple Music",
                crate::apple_music::ToggleAppleMusic,
            ),
            MenuItem::action(
                "展开 / 收起播放列表",
                crate::apple_music::ToggleAppleMusicPlaylist,
            ),
            MenuItem::separator(),
            MenuItem::action("播放 / 暂停", crate::apple_music::AppleMusicPlayPause),
            MenuItem::action("上一首", crate::apple_music::AppleMusicPreviousTrack),
            MenuItem::action("下一首", crate::apple_music::AppleMusicNextTrack),
            MenuItem::separator(),
            MenuItem::action(
                "停靠到左侧栏顶部",
                crate::apple_music::PlaceAppleMusicLeftTop,
            ),
            MenuItem::action(
                "停靠到左侧栏底部",
                crate::apple_music::PlaceAppleMusicLeftBottom,
            ),
            MenuItem::action(
                "停靠到右侧栏顶部",
                crate::apple_music::PlaceAppleMusicRightTop,
            ),
            MenuItem::action(
                "停靠到右侧栏底部",
                crate::apple_music::PlaceAppleMusicRightBottom,
            ),
            MenuItem::action("停靠到顶部", crate::apple_music::PlaceAppleMusicTop),
            MenuItem::action("停靠到底部", crate::apple_music::PlaceAppleMusicBottom),
            MenuItem::separator(),
            MenuItem::action(
                "独立左侧栏 · 顶部",
                crate::apple_music::PlaceAppleMusicStandaloneLeft,
            ),
            MenuItem::action(
                "独立左侧栏 · 底部",
                crate::apple_music::PlaceAppleMusicStandaloneLeftBottom,
            ),
            MenuItem::action(
                "独立右侧栏 · 顶部",
                crate::apple_music::PlaceAppleMusicStandaloneRight,
            ),
            MenuItem::action(
                "独立右侧栏 · 底部",
                crate::apple_music::PlaceAppleMusicStandaloneRightBottom,
            ),
            MenuItem::separator(),
            MenuItem::action("隐藏 Apple Music", crate::apple_music::HideAppleMusic),
        ])),
        MenuItem::action("添加属性", crate::markdown_notes_panel::EditProperties),
        MenuItem::action("知识链…", crate::markdown_notes_panel::OpenRelations),
        MenuItem::action(
            "切换阅读／编辑",
            crate::markdown_notes_panel::ToggleReadingView,
        ),
        MenuItem::action(
            "切换 Markdown 源码编辑",
            crate::markdown_notes_panel::ToggleEditingMode,
        ),
        MenuItem::separator(),
    ];

    if ReleaseChannel::try_global(cx) == Some(ReleaseChannel::Dev) {
        view_items.push(MenuItem::action(
            "Toggle GPUI Inspector",
            dev::ToggleInspector,
        ));
        view_items.push(MenuItem::separator());
    }

    vec![
        Menu {
            name: "BottleBook".into(),
            disabled: false,
            items: vec![
                MenuItem::action("About BottleBook", zed_actions::About),
                MenuItem::separator(),
                MenuItem::submenu(Menu::new("Settings").items([
                    MenuItem::action("Open Settings", zed_actions::OpenSettings),
                    MenuItem::action("Open Settings File", super::OpenSettingsFile),
                    MenuItem::action("Open Default Settings", super::OpenDefaultSettings),
                    MenuItem::separator(),
                    MenuItem::action("Open Keymap", zed_actions::OpenKeymap),
                    MenuItem::action("Open Keymap File", zed_actions::OpenKeymapFile),
                    MenuItem::action("Open Default Key Bindings", zed_actions::OpenDefaultKeymap),
                    MenuItem::separator(),
                    MenuItem::action(
                        "Select Theme...",
                        zed_actions::theme_selector::Toggle::default(),
                    ),
                    MenuItem::action(
                        "Select Icon Theme...",
                        zed_actions::icon_theme_selector::Toggle::default(),
                    ),
                ])),
                MenuItem::separator(),
                #[cfg(target_os = "macos")]
                MenuItem::os_submenu("Services", gpui::SystemMenuType::Services),
                MenuItem::separator(),
                #[cfg(target_os = "macos")]
                MenuItem::action("Hide BottleBook", super::Hide),
                #[cfg(target_os = "macos")]
                MenuItem::action("Hide Others", super::HideOthers),
                #[cfg(target_os = "macos")]
                MenuItem::action("Show All", super::ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit BottleBook", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("New Note", workspace::NewFile),
                MenuItem::action("New Window", workspace::NewWindow),
                MenuItem::separator(),
                #[cfg(not(target_os = "windows"))]
                MenuItem::action("Open File...", workspace::OpenFiles),
                MenuItem::action("Open Vault…", workspace::Open::default()),
                MenuItem::action("Open Recent Vault…", zed_actions::OpenRecent::default()),
                MenuItem::separator(),
                MenuItem::action("Save", workspace::Save { save_intent: None }),
                MenuItem::action("Save As…", workspace::SaveAs),
                MenuItem::action("Save All", workspace::SaveAll { save_intent: None }),
                MenuItem::separator(),
                MenuItem::action(
                    "Close Tab",
                    workspace::CloseActiveItem {
                        save_intent: None,
                        close_pinned: true,
                    },
                ),
                MenuItem::action("Close Vault", workspace::CloseProject),
                MenuItem::action("Close Window", workspace::CloseWindow),
            ],
        },
        Menu {
            name: "Edit".into(),
            disabled: false,
            items: vec![
                MenuItem::os_action("Undo", editor::actions::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", editor::actions::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", editor::actions::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", editor::actions::Copy, OsAction::Copy),
                MenuItem::action("Copy and Trim", editor::actions::CopyAndTrim),
                MenuItem::os_action("Paste", editor::actions::Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::action("Find", search::buffer_search::Deploy::find()),
                MenuItem::action("搜索笔记库", crate::vault_search_panel::ShowVaultSearch),
            ],
        },
        Menu {
            name: "Selection".into(),
            disabled: false,
            items: vec![
                MenuItem::os_action(
                    "Select All",
                    editor::actions::SelectAll,
                    OsAction::SelectAll,
                ),
                MenuItem::separator(),
                MenuItem::action("Move Line Up", editor::actions::MoveLineUp),
                MenuItem::action("Move Line Down", editor::actions::MoveLineDown),
                MenuItem::action("Duplicate Line", editor::actions::DuplicateLineDown),
            ],
        },
        Menu {
            name: "View".into(),
            disabled: false,
            items: view_items,
        },
        Menu {
            name: "Go".into(),
            disabled: false,
            items: vec![
                MenuItem::action("返回上一浏览位置", workspace::GoBack),
                MenuItem::action("前进到下一浏览位置", workspace::GoForward),
                MenuItem::separator(),
                MenuItem::action("Command Palette...", zed_actions::command_palette::Toggle),
                MenuItem::separator(),
                MenuItem::action("Quick Open...", workspace::ToggleFileFinder::default()),
                MenuItem::action("Outline...", zed_actions::outline::ToggleOutline),
                MenuItem::action("Go to Line...", editor::actions::ToggleGoToLine),
            ],
        },
        Menu {
            name: "Window".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Minimize", super::Minimize),
                MenuItem::action("Zoom", super::Zoom),
                MenuItem::separator(),
            ],
        },
        Menu {
            name: "Help".into(),
            disabled: false,
            items: vec![MenuItem::action(
                "View Dependency Licenses",
                zed_actions::OpenLicenses,
            )],
        },
    ]
}
