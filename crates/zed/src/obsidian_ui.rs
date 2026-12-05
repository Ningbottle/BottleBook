use std::{any::TypeId, sync::Arc};

use editor::{Editor, EditorEvent, EditorSettings, MarkdownEditMode, actions as editor_actions};
use gpui::{
    Action, Anchor, App, ClipboardItem, Context, Entity, Focusable as _, MouseButton, Pixels,
    Render, Subscription, WeakEntity, Window, div, prelude::*, px, relative,
};
use language::BufferVersion;
use project::{
    Project,
    markdown_index::{MarkdownIndexEvent, VaultNoteKey, is_indexable_markdown_path},
    worktree_store::WorktreeStoreEvent,
};
use search::buffer_search;
use settings::{
    MarkdownPaper, MarkdownWritingWidth, Settings as _, SettingsStore, update_settings_file,
};
use ui::{
    ActiveTheme as _, Button, ButtonCommon as _, ButtonLike, ButtonSize, ButtonStyle, Color,
    ContextMenu, Icon, IconButton, IconName, IconPosition, IconSize, Label, LabelCommon as _,
    LabelSize, PopoverMenu, Tooltip, h_flex, prelude::*, right_click_menu,
    v_flex,
};
use workspace::{
    HideStatusItem, Open, StatusItemView, ToggleFileFinder, Workspace,
    dock::DockPosition,
    item::{Item as _, ItemHandle},
};
use zed_actions::outline::ToggleOutline;

use crate::vault_search_panel::ShowVaultSearch;

const OBSIDIAN_RIBBON_WIDTH: Pixels = px(40.);
pub(crate) const VAULT_SWITCHER_MIN_WIDTH: Pixels = px(96.);
pub(crate) const VAULT_SWITCHER_MAX_WIDTH_FRACTION: f32 = 0.3;

pub(crate) fn install_obsidian_ribbon(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    workspace.set_left_ribbon(
        OBSIDIAN_RIBBON_WIDTH,
        vec![TypeId::of::<ShowVaultSearch>()],
        Arc::new(|workspace, window, cx| {
            render_obsidian_ribbon(workspace, window, cx).into_any_element()
        }),
        cx,
    );
}

pub(crate) struct VaultStatusItem {
    project: Entity<Project>,
    _worktree_subscription: Subscription,
}

impl VaultStatusItem {
    pub(crate) fn new(project: Entity<Project>, cx: &mut Context<Self>) -> Self {
        let worktrees = project.read(cx).worktree_store();
        let subscription = cx.subscribe(&worktrees, |_, _, event, cx| {
            if matches!(
                event,
                WorktreeStoreEvent::WorktreeAdded(_)
                    | WorktreeStoreEvent::WorktreeRemoved(_, _)
                    | WorktreeStoreEvent::WorktreeOrderChanged
            ) {
                cx.notify();
            }
        });
        Self {
            project,
            _worktree_subscription: subscription,
        }
    }
}

impl Render for VaultStatusItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        render_vault_status(&self.project, cx)
    }
}

fn render_vault_status(project: &Entity<Project>, cx: &App) -> impl IntoElement + use<> {
    let vault_name = project
        .read(cx)
        .visible_worktrees(cx)
        .next()
        .and_then(|worktree| {
            worktree
                .read(cx)
                .root_name()
                .file_name()
                .map(|name| name.to_string())
        })
        .unwrap_or_else(|| "选择笔记库".to_string());
    let switcher = ButtonLike::new("vault-switcher-btn")
        // ButtonLike is flex_none, so it only truncates with a definite width.
        // full_width resolves against the content-sized, bounded parent below,
        // which keeps the button at content width while capping long names.
        .full_width()
        .size(ButtonSize::Default)
        .style(ButtonStyle::Subtle)
        .aria_label(format!("切换笔记库 · {vault_name}"))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .justify_between()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(
                            Icon::new(IconName::BookCopy)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .child(Label::new(vault_name).truncate()),
                )
                .child(Icon::new(IconName::ChevronUpDown).size(IconSize::XSmall)),
        );
    h_flex()
        .id("vault-status")
        .flex_initial()
        .min_w(VAULT_SWITCHER_MIN_WIDTH)
        .max_w(relative(VAULT_SWITCHER_MAX_WIDTH_FRACTION))
        .items_center()
        .child(
            PopoverMenu::new("vault-switcher-menu")
                .anchor(Anchor::BottomCenter)
                .attach(Anchor::TopCenter)
                .trigger_with_tooltip(switcher, Tooltip::text("切换笔记库"))
                .menu(|window, cx| {
                    Some(ContextMenu::build(window, cx, |menu, _, _| {
                        menu.action("打开其他笔记库…", Box::new(Open::default()))
                            .action("最近笔记库…", Box::new(zed_actions::OpenRecent::default()))
                    }))
                }),
        )
}

pub(crate) struct SettingsStatusItem;

impl StatusItemView for SettingsStatusItem {
    fn set_active_pane_item(
        &mut self,
        _: Option<&dyn ItemHandle>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn hide_setting(&self, _: &gpui::App) -> Option<HideStatusItem> {
        None
    }
}

impl Render for SettingsStatusItem {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        IconButton::new("settings-status-btn", IconName::Settings)
            .size(ButtonSize::Default)
            .icon_size(IconSize::Small)
            .style(ButtonStyle::Transparent)
            .aria_label("设置")
            .tooltip(Tooltip::text("设置 (Cmd+,)"))
            .on_click(|_, window, cx| {
                window.dispatch_action(zed_actions::OpenSettings.boxed_clone(), cx);
            })
    }
}

fn render_obsidian_ribbon(
    workspace: &Workspace,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let colors = cx.theme().colors();
    let header_height = ui::utils::platform_title_bar_height(window);
    let ribbon_btn =
        |id: &'static str, icon: IconName, label: &'static str, action: Box<dyn Action>| {
            IconButton::new(id, icon)
                .size(ButtonSize::Medium)
                .style(ButtonStyle::Subtle)
                .aria_label(label)
                .tooltip(Tooltip::text(label))
                .on_click(move |_, window, cx| {
                    window.dispatch_action(action.boxed_clone(), cx);
                })
        };

    let calendar_entity = workspace.dock_accessories().iter().find_map(|acc| {
        acc.view()
            .downcast::<crate::note_calendar::NoteCalendarView>()
            .ok()
    });
    let calendar_visible = calendar_entity
        .as_ref()
        .is_some_and(|cal| cal.read(cx).is_visible_in_workspace(workspace, cx));
    let calendar_weak = calendar_entity.as_ref().map(Entity::downgrade);

    let music_entity = workspace.dock_accessories().iter().find_map(|acc| {
        acc.view()
            .downcast::<crate::apple_music::AppleMusicView>()
            .ok()
    });
    let music_visible = music_entity
        .as_ref()
        .is_some_and(|music| music.read(cx).is_visible_in_workspace(workspace, cx));
    let music_weak = music_entity.as_ref().map(Entity::downgrade);

    let calendar_btn = h_flex()
        .id("ribbon-calendar-slot")
        .debug_selector(|| "ribbon-calendar".into())
        .child(
            right_click_menu("ribbon-calendar-menu")
                .anchor(Anchor::TopLeft)
                .attach(Anchor::TopRight)
                .maybe_menu(move |window, cx| {
                    calendar_weak
                        .as_ref()?
                        .update(cx, |cal, cx| cal.placement_menu(window, cx))
                        .ok()
                })
                .trigger(move |_, _, _| {
                    IconButton::new("ribbon-calendar", IconName::Calendar)
                        .size(ButtonSize::Medium)
                        .style(ButtonStyle::Subtle)
                        .toggle_state(calendar_visible)
                        .selected_icon_color(Color::Accent)
                        .aria_label("日历")
                        .tooltip(Tooltip::text("日历 · 点击显示或隐藏，右键调整位置"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(
                                crate::note_calendar::ToggleCalendar.boxed_clone(),
                                cx,
                            );
                        })
                }),
        );

    let music_btn = h_flex()
        .id("ribbon-apple-music-slot")
        .debug_selector(|| "ribbon-apple-music".into())
        .child(
            right_click_menu("ribbon-apple-music-menu")
                .anchor(Anchor::TopLeft)
                .attach(Anchor::TopRight)
                .maybe_menu(move |window, cx| {
                    music_weak
                        .as_ref()?
                        .update(cx, |music, cx| music.placement_menu(window, cx))
                        .ok()
                })
                .trigger(move |_, _, _| {
                    IconButton::new("ribbon-apple-music", IconName::MusicNote)
                        .size(ButtonSize::Medium)
                        .style(ButtonStyle::Subtle)
                        .toggle_state(music_visible)
                        .selected_icon_color(Color::Accent)
                        .aria_label("Apple Music")
                        .tooltip(Tooltip::text(
                            "Apple Music · 点击显示或隐藏，右键调整位置",
                        ))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(
                                crate::apple_music::ToggleAppleMusic.boxed_clone(),
                                cx,
                            );
                        })
                }),
        );

    v_flex()
        .id("obsidian-ribbon")
        .w(OBSIDIAN_RIBBON_WIDTH)
        .h_full()
        .flex_none()
        .bg(colors.tab_bar_background)
        .child(
            Workspace::draggable_chrome_strip("obsidian-ribbon-drag", header_height)
                .when(workspace.is_dock_open(DockPosition::Left, cx), |this| {
                    this.border_b_1().border_color(colors.border)
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .py_2()
                .border_r_1()
                .border_color(colors.border_variant)
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .gap_1()
                        .items_center()
                        .child(ribbon_btn(
                            "ribbon-quick-open",
                            IconName::FolderSearch,
                            "快速打开笔记",
                            Box::new(ToggleFileFinder::default()),
                        ))
                        .child(ribbon_btn(
                            "ribbon-search",
                            IconName::MagnifyingGlass,
                            "全文搜索 (Cmd+Shift+F)",
                            Box::new(ShowVaultSearch),
                        ))
                        .child(ribbon_btn(
                            "ribbon-command-palette",
                            IconName::Command,
                            "命令面板 (Cmd+Shift+P)",
                            Box::new(zed_actions::command_palette::Toggle),
                        ))
                        .child(
                            div()
                                .w(px(18.))
                                .h(px(1.))
                                .my_1()
                                .bg(colors.border_variant),
                        )
                        .child(calendar_btn)
                        .child(music_btn),
                )
                .when(!workspace.status_bar_visible(cx), |this| {
                    this.child(
                        v_flex()
                            .gap_1()
                            .items_center()
                            .child(ribbon_btn(
                                "ribbon-open-vault",
                                IconName::BookCopy,
                                "切换笔记库",
                                Box::new(Open::default()),
                            ))
                            .child(ribbon_btn(
                                "ribbon-settings",
                                IconName::Settings,
                                "设置 (Cmd+,)",
                                Box::new(zed_actions::OpenSettings),
                            )),
                    )
                }),
        )
}

pub(crate) struct NoteBottomLeftItem {
    active_editor: Option<WeakEntity<Editor>>,
    _editor_subscriptions: Vec<Subscription>,
}

impl NoteBottomLeftItem {
    pub(crate) fn new() -> Self {
        Self {
            active_editor: None,
            _editor_subscriptions: Vec::new(),
        }
    }

    fn show_history_for(editor: &Editor, cx: &gpui::App) -> bool {
        editor.markdown_edit_mode(cx) != Some(MarkdownEditMode::Reading) && !editor.read_only(cx)
    }
}

fn note_breadcrumb_path(editor: &Editor, cx: &App) -> Option<String> {
    if editor.markdown_edit_mode(cx).is_none() {
        return None;
    }
    let (segments, _) = editor.breadcrumbs(cx)?;
    if segments.is_empty() {
        return None;
    }
    Some(
        segments
            .iter()
            .map(|segment| segment.text.as_ref())
            .collect::<Vec<_>>()
            .join(" / "),
    )
}

impl StatusItemView for NoteBottomLeftItem {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = active_pane_item.and_then(|item| item.downcast::<Editor>());
        let changed = self.active_editor.as_ref().map(|e| e.entity_id())
            != editor.as_ref().map(Entity::entity_id);
        if changed {
            self._editor_subscriptions.clear();
            self.active_editor = editor.as_ref().map(Entity::downgrade);
            if let Some(editor) = &editor {
                let obs = cx.observe(editor, |_, _, cx| cx.notify());
                let sub = cx.subscribe(editor, |_, _, event: &EditorEvent, cx| {
                    if matches!(
                        event,
                        EditorEvent::BufferEdited
                            | EditorEvent::Edited { .. }
                            | EditorEvent::TransactionUndone { .. }
                            | EditorEvent::CapabilityChanged
                            | EditorEvent::TitleChanged
                            | EditorEvent::BreadcrumbsChanged
                            | EditorEvent::Saved
                    ) {
                        cx.notify();
                    }
                });
                self._editor_subscriptions.push(obs);
                self._editor_subscriptions.push(sub);
            }
        }
        cx.notify();
    }

    fn hide_setting(&self, _: &gpui::App) -> Option<HideStatusItem> {
        None
    }
}

impl Render for NoteBottomLeftItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.active_editor.as_ref().and_then(|weak| weak.upgrade()) else {
            return div().into_any_element();
        };
        let (show_history, can_undo, can_redo, note_path) = {
            let editor_ref = editor.read(cx);
            (
                Self::show_history_for(editor_ref, cx),
                editor_ref.can_undo(cx),
                editor_ref.can_redo(cx),
                note_breadcrumb_path(editor_ref, cx),
            )
        };
        if !show_history && note_path.is_none() {
            return div().into_any_element();
        }
        let hover_bg = cx.theme().colors().ghost_element_hover;
        let editor_undo = editor.clone();
        let editor_redo = editor.clone();
        let outline_editor = editor.clone();
        let copy_editor = editor;

        h_flex()
            .id("obsidian-note-bottom-left")
            .min_w_0()
            .gap_1()
            .items_center()
            .when(show_history, |row| {
                row.child(
                    h_flex()
                        .id("obsidian-editor-history")
                        .pl_1()
                        .gap_0p5()
                        .child(
                            IconButton::new("editor-history-undo", IconName::Undo)
                                .size(ButtonSize::Compact)
                                .icon_size(IconSize::Small)
                                .style(ButtonStyle::Subtle)
                                .disabled(!can_undo)
                                .aria_label("撤销")
                                .tooltip(Tooltip::text("撤销 (Cmd+Z)"))
                                .on_click(move |_, window, cx| {
                                    editor_undo.update(cx, |editor, cx| {
                                        editor.commit_markdown_table_cell(window, cx);
                                        editor.undo(&editor_actions::Undo, window, cx);
                                    });
                                }),
                        )
                        .child(
                            IconButton::new("editor-history-redo", IconName::Redo)
                                .size(ButtonSize::Compact)
                                .icon_size(IconSize::Small)
                                .style(ButtonStyle::Subtle)
                                .disabled(!can_redo)
                                .aria_label("重做")
                                .tooltip(Tooltip::text("重做 (Cmd+Shift+Z)"))
                                .on_click(move |_, window, cx| {
                                    editor_redo.update(cx, |editor, cx| {
                                        editor.commit_markdown_table_cell(window, cx);
                                        editor.redo(&editor_actions::Redo, window, cx);
                                    });
                                }),
                        ),
                )
            })
            .when_some(note_path, |row, path| {
                row.child(
                    div()
                        .id("status-note-path")
                        .min_w_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg))
                        .tooltip(Tooltip::text("跳转到标题 (Cmd+Shift+O) · 右键复制路径"))
                        .on_click(move |_, window, cx| {
                            outline::toggle(outline_editor.clone(), &ToggleOutline, window, cx);
                        })
                        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                            cx.stop_propagation();
                            if let Some(abs_path) =
                                copy_editor.update(cx, |editor, cx| editor.target_file_abs_path(cx))
                                && let Some(path_str) = abs_path.to_str()
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    path_str.to_string(),
                                ));
                            }
                        })
                        .child(
                            Label::new(path)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate_middle(),
                        ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
impl NoteBottomLeftItem {
    pub(crate) fn tracked_editor_id(&self) -> Option<gpui::EntityId> {
        self.active_editor.as_ref().map(|e| e.entity_id())
    }
}

pub(crate) struct ObsidianStatusItem {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    active_editor: Option<WeakEntity<Editor>>,
    active_note_key: Option<VaultNoteKey>,
    cached_word_count: Option<(BufferVersion, usize)>,
    _index_subscription: Subscription,
    _settings_subscription: Subscription,
    _editor_subscriptions: Vec<Subscription>,
}

impl ObsidianStatusItem {
    pub(crate) fn new(workspace: &Workspace, cx: &mut Context<Self>) -> Self {
        let project = workspace.project().clone();
        let index = project.read(cx).markdown_index();
        let _index_subscription = cx.subscribe(&index, |_, _, event: &MarkdownIndexEvent, cx| {
            if matches!(event, MarkdownIndexEvent::Updated) {
                cx.notify();
            }
        });
        let note_display = |cx: &App| {
            let editor = EditorSettings::get_global(cx);
            (
                editor.markdown_writing_width,
                editor.markdown_paper,
                editor.markdown_line_numbers,
            )
        };
        let mut display = note_display(cx);
        let _settings_subscription = cx.observe_global::<SettingsStore>(move |_, cx| {
            let next = note_display(cx);
            if next != display {
                display = next;
                cx.notify();
            }
        });

        Self {
            workspace: workspace.weak_handle(),
            project,
            active_editor: None,
            active_note_key: None,
            cached_word_count: None,
            _index_subscription,
            _settings_subscription,
            _editor_subscriptions: Vec::new(),
        }
    }

    fn word_count_for(&mut self, editor: &Entity<Editor>, cx: &gpui::App) -> Option<usize> {
        let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
        let buffer_ref = buffer.read(cx);
        let version = buffer_ref.version();
        if let Some((cached_version, count)) = &self.cached_word_count
            && *cached_version == version
        {
            return Some(*count);
        }
        let count = count_markdown_words(&buffer_ref.text());
        self.cached_word_count = Some((version, count));
        Some(count)
    }
}

pub(crate) fn count_markdown_words(text: &str) -> usize {
    let body = strip_yaml_frontmatter(text);
    let mut count = 0usize;
    let mut in_ascii_word = false;
    for ch in body.chars() {
        if is_cjk_word_char(ch) {
            if in_ascii_word {
                count += 1;
                in_ascii_word = false;
            }
            count += 1;
        } else if ch.is_alphanumeric() {
            in_ascii_word = true;
        } else if in_ascii_word {
            count += 1;
            in_ascii_word = false;
        }
    }
    if in_ascii_word {
        count += 1;
    }
    count
}

fn strip_yaml_frontmatter(text: &str) -> &str {
    let after_open = if let Some(rest) = text.strip_prefix("---\n") {
        rest
    } else if let Some(rest) = text.strip_prefix("---\r\n") {
        rest
    } else {
        return text;
    };
    let mut offset = 0;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        offset += line.len();
        if trimmed == "---" || trimmed == "..." {
            return &after_open[offset..];
        }
    }
    text
}

fn is_cjk_word_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2CEAF // CJK Extensions B..F
    )
}

fn markdown_reading_button_meta(
    mode: MarkdownEditMode,
) -> (IconName, &'static str, &'static str, MarkdownEditMode) {
    match mode {
        MarkdownEditMode::LivePreview => (
            IconName::Book,
            "阅读",
            "切换到阅读视图",
            MarkdownEditMode::Reading,
        ),
        MarkdownEditMode::Reading => (
            IconName::Pencil,
            "编辑",
            "返回实时预览编辑",
            MarkdownEditMode::LivePreview,
        ),
        MarkdownEditMode::Source => (
            IconName::Pencil,
            "退出源码",
            "返回实时预览编辑",
            MarkdownEditMode::LivePreview,
        ),
    }
}

fn render_note_display_menu(
    fs: Arc<dyn fs::Fs>,
    mode: MarkdownEditMode,
    cx: &App,
) -> impl IntoElement + use<> {
    let settings = EditorSettings::get_global(cx);
    let paper = settings.markdown_paper;
    let width = settings.markdown_writing_width;
    let line_numbers = settings.markdown_line_numbers;
    let title = match paper {
        MarkdownPaper::Plain => "纯色",
        MarkdownPaper::Grid => "方格纸",
    };
    PopoverMenu::new("markdown-note-display")
        .anchor(Anchor::BottomRight)
        .attach(Anchor::TopRight)
        .trigger_with_tooltip(
            Button::new("markdown-note-display-trigger", title)
                .size(ButtonSize::Compact)
                .style(ButtonStyle::Subtle)
                .end_icon(Icon::new(IconName::ChevronDown).size(IconSize::XSmall))
                .aria_label(format!("笔记显示：{title}")),
            Tooltip::text("正文背景、写作宽度和行号"),
        )
        .menu(move |window, cx| {
            Some(ContextMenu::build(window, cx, |menu, _, _| {
                let menu = [
                    ("纯色", MarkdownPaper::Plain),
                    ("方格纸", MarkdownPaper::Grid),
                ]
                .into_iter()
                .fold(menu.header("正文背景"), |menu, (label, choice)| {
                    let fs = fs.clone();
                    menu.toggleable_entry(
                        label,
                        paper == choice,
                        IconPosition::Start,
                        None,
                        move |_, cx| {
                            update_settings_file(fs.clone(), cx, move |settings, _| {
                                settings.editor.markdown_paper = Some(choice);
                            });
                        },
                    )
                });
                let menu = if mode == MarkdownEditMode::Source {
                    menu
                } else {
                    [
                        ("标准", MarkdownWritingWidth::Standard),
                        ("宽屏", MarkdownWritingWidth::Wide),
                    ]
                    .into_iter()
                    .fold(
                        menu.separator().header("写作宽度"),
                        |menu, (label, choice)| {
                            let fs = fs.clone();
                            menu.toggleable_entry(
                                label,
                                width == choice,
                                IconPosition::Start,
                                None,
                                move |_, cx| {
                                    update_settings_file(fs.clone(), cx, move |settings, _| {
                                        settings.editor.markdown_writing_width = Some(choice);
                                    });
                                },
                            )
                        },
                    )
                };
                let fs = fs.clone();
                menu.separator().toggleable_entry(
                    "显示行号",
                    line_numbers,
                    IconPosition::Start,
                    None,
                    move |_, cx| {
                        update_settings_file(fs.clone(), cx, move |settings, _| {
                            settings.editor.markdown_line_numbers = Some(!line_numbers);
                        });
                    },
                )
            }))
        })
}

fn render_note_more_menu(editor: Entity<Editor>, mode: MarkdownEditMode) -> impl IntoElement {
    let outline_editor = editor.clone();
    let source_editor = editor;
    PopoverMenu::new("markdown-note-menu")
        .anchor(Anchor::BottomRight)
        .trigger_with_tooltip(
            IconButton::new("markdown-note-menu-trigger", IconName::Ellipsis)
                .size(ButtonSize::Compact)
                .icon_size(IconSize::Small)
                .style(ButtonStyle::Subtle)
                .aria_label("笔记操作"),
            Tooltip::text("笔记操作"),
        )
        .menu(move |window, cx| {
            let outline_editor = outline_editor.clone();
            let source_editor = source_editor.clone();
            let is_read_only = source_editor.read(cx).read_only(cx);
            Some(ContextMenu::build(window, cx, move |menu, _, _| {
                let menu = menu
                    .entry(
                        "跳转到标题…",
                        Some(Box::new(ToggleOutline)),
                        move |window, cx| {
                            outline::toggle(outline_editor.clone(), &ToggleOutline, window, cx);
                        },
                    )
                    .action(
                        "知识链…",
                        Box::new(crate::markdown_notes_panel::OpenRelations),
                    );
                let menu = if is_read_only {
                    menu
                } else {
                    menu.action(
                        "添加属性",
                        Box::new(crate::markdown_notes_panel::EditProperties),
                    )
                };
                menu.separator().toggleable_entry(
                    "源码模式",
                    mode == MarkdownEditMode::Source,
                    IconPosition::Start,
                    None,
                    move |window, cx| {
                        let next_mode = if mode == MarkdownEditMode::Source {
                            MarkdownEditMode::LivePreview
                        } else {
                            MarkdownEditMode::Source
                        };
                        source_editor.update(cx, |editor, cx| {
                            editor.set_markdown_edit_mode(next_mode, window, cx);
                            window.focus(&editor.focus_handle(cx), cx);
                        });
                    },
                )
            }))
        })
}

impl StatusItemView for ObsidianStatusItem {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = active_pane_item
            .and_then(|item| item.downcast::<Editor>())
            .filter(|editor| {
                let is_markdown_mode = editor.read(cx).markdown_edit_mode(cx).is_some();
                let is_markdown_file = editor
                    .read(cx)
                    .buffer()
                    .read(cx)
                    .as_singleton()
                    .and_then(|buffer| buffer.read(cx).file())
                    .is_some_and(|file| is_indexable_markdown_path(file.path()));
                is_markdown_mode || is_markdown_file
            });

        let changed = self.active_editor.as_ref().map(|e| e.entity_id())
            != editor.as_ref().map(Entity::entity_id);
        if changed {
            self._editor_subscriptions.clear();
            self.cached_word_count = None;
            self.active_editor = editor.as_ref().map(Entity::downgrade);
            if let Some(editor) = &editor {
                let obs = cx.observe(editor, |_, _, cx| cx.notify());
                let sub = cx.subscribe(editor, |this, _, event: &EditorEvent, cx| {
                    if matches!(
                        event,
                        EditorEvent::BufferEdited
                            | EditorEvent::Edited { .. }
                            | EditorEvent::TransactionUndone { .. }
                            | EditorEvent::CapabilityChanged
                    ) {
                        this.cached_word_count = None;
                        cx.notify();
                    }
                });
                self._editor_subscriptions.push(obs);
                self._editor_subscriptions.push(sub);
            }
        }

        self.active_note_key = editor
            .as_ref()
            .and_then(|editor| editor.read(cx).buffer().read(cx).as_singleton())
            .and_then(|buffer| {
                let file = buffer.read(cx).file()?;
                let path = file.path();
                is_indexable_markdown_path(path).then(|| VaultNoteKey {
                    worktree_id: file.worktree_id(cx),
                    path: path.clone(),
                })
            });

        cx.notify();
    }

    fn hide_setting(&self, _: &gpui::App) -> Option<HideStatusItem> {
        None
    }
}

impl Render for ObsidianStatusItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.active_editor.as_ref().and_then(|w| w.upgrade()) else {
            return div().into_any_element();
        };
        let word_count = self.word_count_for(&editor, cx);
        let edit_mode = editor.read(cx).markdown_edit_mode(cx);
        let backlinks_count = self
            .active_note_key
            .as_ref()
            .map(|key| {
                self.project
                    .read(cx)
                    .markdown_index()
                    .read(cx)
                    .backlink_count_for(key)
            })
            .unwrap_or(0);

        if word_count.is_none() && edit_mode.is_none() && backlinks_count == 0 {
            return div().into_any_element();
        }
        let fs = self
            .workspace
            .read_with(cx, |workspace, _| workspace.app_state().fs.clone())
            .ok();

        h_flex()
            .id("obsidian-status-item")
            .gap_1()
            .items_center()
            .when_some(word_count, |row, count| {
                row.child(
                    div().px_1().child(
                        Label::new(format!("{count} 字"))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
            })
            .when(backlinks_count > 0, |row| {
                row.child(
                    div().px_1().child(
                        Label::new(format!("{backlinks_count} 条反链"))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
            })
            .when_some(edit_mode, |row, mode| {
                let (icon, label, description, target_mode) = markdown_reading_button_meta(mode);
                let mode_editor = editor.clone();
                let menu_editor = editor;
                row.child(
                    IconButton::new("note-search-in-buffer", search::SEARCH_ICON)
                        .size(ButtonSize::Compact)
                        .icon_size(IconSize::Small)
                        .style(ButtonStyle::Subtle)
                        .aria_label("在笔记中查找 (Cmd+F)")
                        .tooltip(Tooltip::text("在笔记中查找 (Cmd+F)"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(buffer_search::Deploy::find()), cx);
                        }),
                )
                .when_some(fs, |row, fs| {
                    row.child(render_note_display_menu(fs, mode, cx))
                })
                .child(
                    Button::new("markdown-reading-toggle", label)
                        .size(ButtonSize::Compact)
                        .start_icon(Icon::new(icon).size(IconSize::Small))
                        .style(ButtonStyle::Subtle)
                        .when(mode == MarkdownEditMode::Source, |btn| {
                            btn.color(Color::Accent)
                        })
                        .aria_label(description)
                        .tooltip(Tooltip::text(description))
                        .on_click(move |_, window, cx| {
                            mode_editor.update(cx, |editor, cx| {
                                editor.set_markdown_edit_mode(target_mode, window, cx);
                                window.focus(&editor.focus_handle(cx), cx);
                            });
                        }),
                )
                .child(render_note_more_menu(menu_editor, mode))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use language::{Buffer, Language, LanguageConfig};
    use std::sync::Arc;

    fn build_md_editor<'a>(
        source: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Editor>, &'a mut gpui::VisualTestContext) {
        let buffer = cx.update(|cx| {
            cx.new(|cx| {
                let mut buffer = Buffer::local(source, cx);
                buffer.set_language(
                    Some(Arc::new(Language::new(
                        LanguageConfig {
                            name: "Markdown".into(),
                            ..Default::default()
                        },
                        None,
                    ))),
                    cx,
                );
                buffer
            })
        });
        cx.add_window_view(|window, cx| Editor::for_buffer(buffer, None, window, cx))
    }

    #[gpui::test]
    fn bottom_left_item_hides_history_in_reading_mode_and_tracks_undo_redo(
        cx: &mut TestAppContext,
    ) {
        crate::zed::tests::init_test(cx);
        let (editor, cx) = build_md_editor("# 笔记\n\n内容\n", cx);
        let item = cx.new(|_| NoteBottomLeftItem::new());

        editor.update_in(cx, |editor, window, cx| {
            editor.set_markdown_edit_mode(MarkdownEditMode::LivePreview, window, cx);
        });
        item.update_in(cx, |item, window, cx| {
            item.set_active_pane_item(Some(&editor as &dyn ItemHandle), window, cx);
        });
        assert_eq!(
            item.read_with(cx, |i, _| i.tracked_editor_id()),
            Some(editor.entity_id())
        );

        editor.read_with(cx, |ed, cx| {
            assert!(NoteBottomLeftItem::show_history_for(ed, cx));
            assert!(!ed.can_undo(cx));
            assert!(!ed.can_redo(cx));
        });

        editor.update_in(cx, |editor, window, cx| {
            editor.insert("新增", window, cx);
            assert!(editor.can_undo(cx));
            editor.undo(&editor_actions::Undo, window, cx);
            assert!(editor.can_redo(cx));
            editor.set_markdown_edit_mode(MarkdownEditMode::Reading, window, cx);
        });
        cx.run_until_parked();
        editor.read_with(cx, |ed, cx| {
            assert!(!NoteBottomLeftItem::show_history_for(ed, cx));
        });

        item.update_in(cx, |item, window, cx| {
            item.set_active_pane_item(None, window, cx);
        });
        assert_eq!(item.read_with(cx, |i, _| i.tracked_editor_id()), None);
    }

    #[test]
    fn word_counter_handles_cjk_english_and_frontmatter() {
        assert_eq!(count_markdown_words(""), 0);
        assert_eq!(count_markdown_words("你好世界"), 4);
        assert_eq!(count_markdown_words("Hello BottleBook 2026!"), 3);
        assert_eq!(count_markdown_words("中文 mixed 词数123"), 6);
        assert_eq!(
            count_markdown_words("---\ntags: [a, b]\ntitle: 测试\n---\n正文内容 two words"),
            6
        );
        assert_eq!(count_markdown_words("---\n未闭合标题"), 5);
    }

    #[test]
    fn mode_button_meta_keeps_single_clear_reading_or_exit_toggle() {
        let (_, live_label, _, live_target) =
            markdown_reading_button_meta(MarkdownEditMode::LivePreview);
        assert_eq!(live_label, "阅读");
        assert_eq!(live_target, MarkdownEditMode::Reading);

        let (_, read_label, _, read_target) =
            markdown_reading_button_meta(MarkdownEditMode::Reading);
        assert_eq!(read_label, "编辑");
        assert_eq!(read_target, MarkdownEditMode::LivePreview);

        let (_, src_label, _, src_target) = markdown_reading_button_meta(MarkdownEditMode::Source);
        assert_eq!(src_label, "退出源码");
        assert_eq!(src_target, MarkdownEditMode::LivePreview);
    }
}
