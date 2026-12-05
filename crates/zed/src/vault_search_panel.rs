use std::{ops::Range, time::Duration};

use collections::{HashMap, HashSet};
use editor::{Editor, EditorEvent, SelectionEffects, scroll::Autoscroll};
use futures::FutureExt as _;
use gpui::{
    App, AsyncWindowContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, Pixels, Render, StyledText, Subscription, Task, WeakEntity, Window, div,
    prelude::*, px,
};
use language::{Anchor, Buffer, Point, ToPoint};
use project::{
    Project, ProjectItem as _, ProjectPath,
    markdown_index::is_indexable_markdown_path,
    search::{SearchQuery, SearchResult},
};
use settings::Settings as _;
use theme::ActiveTheme as _;
use ui::{
    Color, Icon, IconButton, IconName, IconSize, Label, LabelCommon as _, LabelSize, ListItem,
    ListItemSpacing, Tooltip, h_flex, prelude::*, v_flex,
};
use util::{
    ResultExt as _,
    paths::{PathMatcher, PathStyle},
    rel_path::RelPath,
};
use workspace::{
    Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

gpui::actions!(workspace, [ShowVaultSearch]);

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(220);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HITS_PER_FILE: usize = 25;
const DEFAULT_VISIBLE_HITS_PER_FILE: usize = 5;
const MAX_TOTAL_HITS: usize = 2000;
const MAX_COLLECTED_FILES: usize = 500;
const MAX_DISPLAY_FILES: usize = 120;
const MAX_EXCERPT_CHARS: usize = 180;

#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchHit {
    path: ProjectPath,
    row: u32,
    excerpt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GroupedSearchFile {
    path: ProjectPath,
    title: String,
    folder: Option<String>,
    hits: Vec<SearchHit>,
    total_line_matches: usize,
    has_more_in_file: bool,
}

fn note_title_and_folder(path: &RelPath) -> (String, Option<String>) {
    let raw_name = path.file_name().unwrap_or_else(|| path.as_unix_str());
    let lower = raw_name.to_ascii_lowercase();
    let title = if lower.ends_with(".markdown") {
        &raw_name[..raw_name.len() - ".markdown".len()]
    } else if lower.ends_with(".md") {
        &raw_name[..raw_name.len() - ".md".len()]
    } else {
        raw_name
    };
    let folder = path
        .parent()
        .map(RelPath::as_unix_str)
        .filter(|dir| !dir.is_empty())
        .map(str::to_owned);
    (title.to_owned(), folder)
}

#[cfg(test)]
fn group_search_hits(hits: &[SearchHit]) -> Vec<GroupedSearchFile> {
    let mut groups: Vec<GroupedSearchFile> = Vec::new();
    for hit in hits {
        if let Some(group) = groups.iter_mut().find(|group| group.path == hit.path) {
            group.total_line_matches += 1;
            if group.hits.len() < MAX_HITS_PER_FILE {
                group.hits.push(hit.clone());
            } else {
                group.has_more_in_file = true;
            }
        } else {
            let (title, folder) = note_title_and_folder(&hit.path.path);
            groups.push(GroupedSearchFile {
                path: hit.path.clone(),
                title,
                folder,
                hits: vec![hit.clone()],
                total_line_matches: 1,
                has_more_in_file: false,
            });
        }
    }
    groups
}

fn file_relevance_key(group: &GroupedSearchFile, query_lower: &str) -> (u8, bool, usize) {
    if query_lower.is_empty() {
        return (0, false, group.total_line_matches);
    }
    let title_lower = group.title.to_lowercase();
    let (tier, starts_with) = if title_lower == query_lower {
        (3, true)
    } else if title_lower.contains(query_lower) {
        (2, title_lower.starts_with(query_lower))
    } else if group
        .path
        .path
        .as_unix_str()
        .to_lowercase()
        .contains(query_lower)
    {
        (1, false)
    } else {
        (0, false)
    };
    (tier, starts_with, group.total_line_matches)
}

fn rank_and_finalize_groups(
    mut groups: Vec<GroupedSearchFile>,
    query: &str,
    stream_limited: bool,
) -> (Vec<GroupedSearchFile>, usize, bool) {
    let query_lower = query.trim().to_lowercase();
    groups.sort_by(|a, b| {
        let key_a = file_relevance_key(a, &query_lower);
        let key_b = file_relevance_key(b, &query_lower);
        key_b
            .cmp(&key_a)
            .then_with(|| {
                util::paths::localized_natural_sort(
                    a.path.path.as_unix_str(),
                    b.path.path.as_unix_str(),
                )
            })
            .then_with(|| a.path.path.as_unix_str().cmp(b.path.path.as_unix_str()))
    });
    let file_truncated = groups.len() > MAX_DISPLAY_FILES;
    if file_truncated {
        groups.truncate(MAX_DISPLAY_FILES);
    }
    let total_matches = groups.iter().map(|group| group.total_line_matches).sum();
    let limited =
        stream_limited || file_truncated || groups.iter().any(|group| group.has_more_in_file);
    (groups, total_matches, limited)
}

fn excerpt_highlight_ranges(excerpt: &str, query: &str) -> Vec<Range<usize>> {
    let needle = query.trim();
    if needle.is_empty() || excerpt.is_empty() {
        return Vec::new();
    }
    let needle_lower: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_lower.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = excerpt.char_indices().collect();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut cursor = i;
        let mut matched = 0;
        let mut ok = true;
        'match_loop: while matched < needle_lower.len() {
            if cursor >= chars.len() {
                ok = false;
                break;
            }
            for ch in chars[cursor].1.to_lowercase() {
                if matched >= needle_lower.len() || ch != needle_lower[matched] {
                    ok = false;
                    break 'match_loop;
                }
                matched += 1;
            }
            cursor += 1;
        }
        if ok && matched == needle_lower.len() && cursor > i {
            let start = chars[i].0;
            let end = chars.get(cursor).map_or(excerpt.len(), |entry| entry.0);
            ranges.push(start..end);
            i = cursor;
        } else {
            i += 1;
        }
    }
    ranges
}

enum SearchState {
    Idle,
    Searching,
    Results {
        files: Vec<GroupedSearchFile>,
        total_matches: usize,
        limited: bool,
    },
    Failed(&'static str),
}

pub(crate) struct VaultSearchPanel {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    focus: FocusHandle,
    input: Entity<Editor>,
    is_active: bool,
    state: SearchState,
    expanded_files: HashSet<ProjectPath>,
    search_task: Option<Task<()>>,
    _input_subscription: Subscription,
}

impl VaultSearchPanel {
    pub(crate) fn load(
        workspace: WeakEntity<Workspace>,
        cx: AsyncWindowContext,
    ) -> Task<anyhow::Result<Entity<Self>>> {
        cx.spawn(async move |cx| {
            workspace.update_in(cx, |workspace, window, cx| {
                let weak = cx.weak_entity();
                let project = workspace.project().clone();
                cx.new(|cx| Self::new(weak, project, window, cx))
            })
        })
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = Editor::single_line(window, cx);
            input.set_placeholder_text("搜索笔记内容", window, cx);
            input
        });
        let subscription = cx.subscribe(&input, |panel, _, event, cx| {
            if matches!(event, EditorEvent::BufferEdited) {
                panel.queue_search(cx);
            }
        });
        Self {
            workspace,
            project,
            focus: cx.focus_handle(),
            input,
            is_active: false,
            state: SearchState::Idle,
            expanded_files: HashSet::default(),
            search_task: None,
            _input_subscription: subscription,
        }
    }

    fn queue_search(&mut self, cx: &mut Context<Self>) {
        self.search_task.take();
        self.expanded_files.clear();
        let term = self.input.read(cx).text(cx);
        let term = term.trim();
        if term.is_empty() || !self.is_active {
            self.state = SearchState::Idle;
            cx.notify();
            return;
        }
        let term = term.to_owned();
        self.state = SearchState::Searching;
        let project = self.project.clone();
        self.search_task = Some(cx.spawn(async move |panel, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let state = match markdown_query(&term) {
                Ok(query) => collect_matches(project, query, &term, cx).await,
                Err(_) => SearchState::Failed("无法搜索此关键词"),
            };
            let _ = panel.update(cx, |panel, cx| {
                panel.state = state;
                panel.search_task.take();
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn render_file_group(
        &self,
        group_index: usize,
        group: &GroupedSearchFile,
        query: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let workspace = self.workspace.clone();
        let header_path = group.path.clone();
        let toggle_path = group.path.clone();
        let is_expanded = self.expanded_files.contains(&group.path);
        let visible_len = if is_expanded {
            group.hits.len()
        } else {
            group.hits.len().min(DEFAULT_VISIBLE_HITS_PER_FILE)
        };
        let hidden_collected = group.hits.len().saturating_sub(visible_len);
        let colors = cx.theme().colors();
        let highlight_style = HighlightStyle {
            background_color: Some(colors.search_match_background),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let count_text = if group.has_more_in_file {
            format!("{}+", group.hits.len())
        } else {
            format!("{}", group.total_line_matches)
        };

        v_flex()
            .id(("vault-search-group", group_index))
            .w_full()
            .pb_1()
            .child(
                h_flex()
                    .id(("vault-search-file", group_index))
                    .w_full()
                    .px_2()
                    .py_1()
                    .gap_1p5()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.element_hover))
                    .rounded_sm()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let path = header_path.clone();
                        workspace
                            .update(cx, |workspace, cx| {
                                workspace
                                    .open_path(path, None, true, window, cx)
                                    .detach_and_log_err(cx);
                            })
                            .log_err();
                    }))
                    .child(
                        Icon::new(IconName::File)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(
                        Label::new(group.title.clone())
                            .size(LabelSize::Small)
                            .weight(FontWeight::SEMIBOLD)
                            .truncate(),
                    )
                    .when_some(group.folder.clone(), |row, folder| {
                        row.child(
                            Label::new(folder)
                                .size(LabelSize::XSmall)
                                .color(Color::Muted)
                                .truncate(),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .px_1p5()
                            .rounded_sm()
                            .bg(colors.element_background)
                            .child(
                                Label::new(count_text)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            ),
                    ),
            )
            .children(
                group
                    .hits
                    .iter()
                    .take(visible_len)
                    .enumerate()
                    .map(|(hit_index, hit)| {
                        let workspace = self.workspace.clone();
                        let path = hit.path.clone();
                        let row = hit.row;
                        let highlights = excerpt_highlight_ranges(&hit.excerpt, query)
                            .into_iter()
                            .map(|range| (range, highlight_style));
                        ListItem::new(("vault-search-hit", group_index * 1024 + hit_index))
                            .spacing(ListItemSpacing::Dense)
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .pl_4()
                                    .gap_1p5()
                                    .items_baseline()
                                    .child(
                                        Label::new(format!("L{}", row + 1))
                                            .size(LabelSize::XSmall)
                                            .color(Color::Muted),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_xs()
                                            .text_color(colors.text_muted)
                                            .child(
                                                StyledText::new(hit.excerpt.clone())
                                                    .with_highlights(highlights),
                                            ),
                                    ),
                            )
                            .on_click(cx.listener(move |_, _, window, cx| {
                                let path = path.clone();
                                workspace
                                    .update(cx, |workspace, cx| {
                                        let open =
                                            workspace.open_path(path, None, true, window, cx);
                                        window
                                            .spawn(cx, async move |cx| {
                                                let item = open.await?;
                                                if let Some(editor) = item.downcast::<Editor>() {
                                                    editor.update_in(
                                                        cx,
                                                        |editor, window, cx| {
                                                            let snapshot = editor
                                                                .buffer()
                                                                .read(cx)
                                                                .snapshot(cx);
                                                            let target = Point::new(
                                                                row.min(snapshot.max_point().row),
                                                                0,
                                                            );
                                                            editor.change_selections(
                                                                SelectionEffects::scroll(
                                                                    Autoscroll::center(),
                                                                ),
                                                                window,
                                                                cx,
                                                                |selections| {
                                                                    selections.select_ranges([
                                                                        target..target,
                                                                    ])
                                                                },
                                                            );
                                                        },
                                                    )?;
                                                }
                                                anyhow::Ok(())
                                            })
                                            .detach_and_log_err(cx);
                                    })
                                    .log_err();
                            }))
                    }),
            )
            .when(
                group.hits.len() > DEFAULT_VISIBLE_HITS_PER_FILE || group.has_more_in_file,
                |container| {
                    let action_label = if is_expanded {
                        if group.has_more_in_file {
                            format!("收起（仅显示前 {} 条）", group.hits.len())
                        } else {
                            "收起".to_owned()
                        }
                    } else {
                        format!("展开其余 {hidden_collected} 条")
                    };
                    container.child(
                        ListItem::new(("vault-search-expand", group_index))
                            .spacing(ListItemSpacing::Dense)
                            .child(
                                h_flex().w_full().pl_4().child(
                                    Label::new(action_label)
                                        .size(LabelSize::XSmall)
                                        .color(Color::Accent),
                                ),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.expanded_files.contains(&toggle_path) {
                                    this.expanded_files.remove(&toggle_path);
                                } else {
                                    this.expanded_files.insert(toggle_path.clone());
                                }
                                cx.notify();
                            })),
                    )
                },
            )
    }
}

fn markdown_query(term: &str) -> anyhow::Result<SearchQuery> {
    let style = PathStyle::local();
    let include = PathMatcher::new(
        ["**/*.[mM][dD]", "**/*.[mM][aA][rR][kK][dD][oO][wW][nN]"],
        style,
    )?;
    let exclude = PathMatcher::new(["**/.obsidian/**", "**/.git/**"], style)?;
    SearchQuery::text(term, false, false, false, include, exclude, false, None)
}

async fn collect_matches(
    project: Entity<Project>,
    query: SearchQuery,
    term: &str,
    cx: &mut gpui::AsyncApp,
) -> SearchState {
    let results = project.update(cx, |project, cx| project.search(query, cx));
    let timeout = cx.background_executor().timer(SEARCH_TIMEOUT).fuse();
    futures::pin_mut!(timeout);
    let mut groups: Vec<GroupedSearchFile> = Vec::new();
    let mut group_indices: HashMap<ProjectPath, usize> = HashMap::default();
    let mut total_collected_hits = 0usize;
    let mut stream_limited = false;
    loop {
        let message = futures::select! {
            message = results.rx.recv().fuse() => message,
            _ = timeout => return SearchState::Failed("搜索超时，请重试"),
        };
        match message {
            Ok(SearchResult::Buffer { buffer, ranges }) => {
                buffer.read_with(cx, |buffer, cx| {
                    append_matches(
                        buffer,
                        ranges,
                        &mut groups,
                        &mut group_indices,
                        &mut total_collected_hits,
                        cx,
                    );
                });
                if total_collected_hits >= MAX_TOTAL_HITS || groups.len() >= MAX_COLLECTED_FILES {
                    stream_limited = true;
                    break;
                }
            }
            Ok(SearchResult::LimitReached) => {
                stream_limited = true;
                break;
            }
            Ok(SearchResult::WaitingForScan | SearchResult::Searching) => {}
            Err(_) => break,
        }
    }
    let (files, total_matches, limited) = rank_and_finalize_groups(groups, term, stream_limited);
    SearchState::Results {
        files,
        total_matches,
        limited,
    }
}

fn append_matches(
    buffer: &Buffer,
    ranges: Vec<Range<Anchor>>,
    groups: &mut Vec<GroupedSearchFile>,
    group_indices: &mut HashMap<ProjectPath, usize>,
    total_collected_hits: &mut usize,
    cx: &App,
) {
    let Some(path) = buffer.project_path(cx) else {
        return;
    };
    if !is_indexable_markdown_path(&path.path) {
        return;
    }
    let group_index = if let Some(&idx) = group_indices.get(&path) {
        idx
    } else {
        let (title, folder) = note_title_and_folder(&path.path);
        let idx = groups.len();
        group_indices.insert(path.clone(), idx);
        groups.push(GroupedSearchFile {
            path: path.clone(),
            title,
            folder,
            hits: Vec::new(),
            total_line_matches: 0,
            has_more_in_file: false,
        });
        idx
    };
    let group = &mut groups[group_index];
    let snapshot = buffer.snapshot();
    let mut last_row = None;
    for range in ranges {
        let row = range.start.to_point(&snapshot).row;
        if last_row == Some(row) {
            continue;
        }
        last_row = Some(row);
        group.total_line_matches += 1;
        if group.hits.len() >= MAX_HITS_PER_FILE || *total_collected_hits >= MAX_TOTAL_HITS {
            group.has_more_in_file = true;
            continue;
        }
        let excerpt: String = snapshot
            .chars_at(Point::new(row, 0))
            .take_while(|ch| *ch != '\n')
            .take(MAX_EXCERPT_CHARS)
            .collect();
        group.hits.push(SearchHit {
            path: path.clone(),
            row,
            excerpt: excerpt.trim().to_owned(),
        });
        *total_collected_hits += 1;
    }
}

impl Panel for VaultSearchPanel {
    fn persistent_name() -> &'static str {
        "Vault Search"
    }
    fn panel_key() -> &'static str {
        "VaultSearchPanel"
    }
    fn position(&self, _: &Window, _: &App) -> DockPosition {
        DockPosition::Left
    }
    fn position_is_valid(&self, position: DockPosition) -> bool {
        position == DockPosition::Left
    }
    fn set_position(&mut self, _: DockPosition, _: &mut Window, _: &mut Context<Self>) {}
    fn default_size(&self, _: &Window, cx: &App) -> Pixels {
        project_panel::project_panel_settings::ProjectPanelSettings::get_global(cx).default_width
    }
    fn min_size(&self, _: &Window, _: &App) -> Option<Pixels> {
        Some(px(160.))
    }
    fn icon(&self, _: &Window, _: &App) -> Option<IconName> {
        Some(IconName::MagnifyingGlass)
    }
    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("搜索笔记")
    }
    fn toggle_action(&self) -> Box<dyn gpui::Action> {
        Box::new(ShowVaultSearch)
    }
    fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
    fn activation_priority(&self) -> u32 {
        9
    }

    fn set_active(&mut self, is_active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.is_active = is_active;
        if matches!(self.state, SearchState::Idle | SearchState::Searching) {
            self.queue_search(cx);
        }
    }
}

impl EventEmitter<PanelEvent> for VaultSearchPanel {}

impl Focusable for VaultSearchPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for VaultSearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = match &self.state {
            SearchState::Idle => None,
            SearchState::Searching => Some("正在搜索笔记…".to_owned()),
            SearchState::Results { files, .. } if files.is_empty() => {
                Some("没有匹配的笔记".to_owned())
            }
            SearchState::Results {
                files,
                total_matches,
                limited: true,
            } => Some(format!(
                "按相关性显示前 {} 篇笔记（共 {} 处命中）",
                files.len(),
                total_matches
            )),
            SearchState::Results {
                files,
                total_matches,
                limited: false,
            } => Some(format!("{} 篇笔记，{} 处命中", files.len(), total_matches)),
            SearchState::Failed(message) => Some((*message).to_owned()),
        };
        let grouped = match &self.state {
            SearchState::Results { files, .. } => files.as_slice(),
            _ => &[],
        };
        let query_text = self.input.read(cx).text(cx);
        let colors = cx.theme().colors();
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .bg(colors.panel_background)
            .child(
                h_flex()
                    .m_2()
                    .pl_2()
                    .pr_1()
                    .min_h_9()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border_variant)
                    .bg(colors.editor_background)
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(
                        IconButton::new("clear-vault-search", IconName::Close)
                            .size(ButtonSize::Medium)
                            .aria_label("清除搜索")
                            .disabled(self.input.read(cx).text(cx).is_empty())
                            .tooltip(Tooltip::text("清除搜索"))
                            .on_click(cx.listener(|panel, _, window, cx| {
                                panel
                                    .input
                                    .update(cx, |input, cx| input.set_text("", window, cx));
                            })),
                    ),
            )
            .when_some(status, |panel, status| {
                panel.child(
                    h_flex().px_3().pb_1().child(
                        Label::new(status)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
            })
            .child(
                v_flex()
                    .id("vault-search-results")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .px_1()
                    .children(grouped.iter().enumerate().map(|(index, group)| {
                        self.render_file_group(index, group, &query_text, cx)
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    async fn matches_chinese_text_in_notes_only(cx: &mut TestAppContext) {
        let app = crate::zed::tests::init_test(cx);
        app.fs
            .as_fake()
            .insert_tree(
                "/vault",
                serde_json::json!({
                    "日报.md": "# 日报\n搜索用例，搜索用例\n",
                    "other.txt": "搜索用例",
                    ".obsidian": { "config.md": "搜索用例" }
                }),
            )
            .await;
        let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let query = markdown_query("搜索用例").unwrap();
        let state = cx
            .update(|cx| {
                cx.spawn(async move |cx| collect_matches(project, query, "搜索用例", cx).await)
            })
            .await;
        let SearchState::Results {
            files,
            total_matches,
            limited: false,
        } = state
        else {
            panic!("expected complete search results");
        };
        assert_eq!(total_matches, 1);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path.path.as_unix_str(), "日报.md");
        assert_eq!(files[0].hits[0].row, 1);
        assert_eq!(files[0].hits[0].excerpt, "搜索用例，搜索用例");
    }

    #[gpui::test]
    async fn single_heavy_file_cannot_flood_results_and_title_ranks_first(cx: &mut TestAppContext) {
        let app = crate::zed::tests::init_test(cx);
        let heavy_body = (0..200)
            .map(|i| format!("第 {i} 行提到 Rust笔记 正文"))
            .collect::<Vec<_>>()
            .join("\n");
        app.fs
            .as_fake()
            .insert_tree(
                "/vault",
                serde_json::json!({
                    "heavy_spam.md": heavy_body,
                    "Rust笔记.md": "# 标题\n唯一一次提到 Rust笔记\n",
                    "notes": {
                        "Rust笔记指南.md": "Rust笔记 第一行\nRust笔记 第二行\n"
                    },
                    "z_other.md": "Rust笔记 一次\nRust笔记 两次\nRust笔记 三次\n"
                }),
            )
            .await;
        let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let query = markdown_query("Rust笔记").unwrap();
        let state = cx
            .update(|cx| {
                cx.spawn(async move |cx| collect_matches(project, query, "Rust笔记", cx).await)
            })
            .await;
        let SearchState::Results {
            files,
            total_matches,
            limited: true,
        } = state
        else {
            panic!("expected ranked search results marked limited for heavy file");
        };
        assert_eq!(files.len(), 4);
        assert_eq!(total_matches, 206);
        assert_eq!(files[0].title, "Rust笔记");
        assert_eq!(files[1].title, "Rust笔记指南");
        assert_eq!(files[2].title, "heavy_spam");
        assert_eq!(files[2].total_line_matches, 200);
        assert_eq!(files[2].hits.len(), MAX_HITS_PER_FILE);
        assert!(files[2].has_more_in_file);
        assert_eq!(files[3].title, "z_other");

        let mut expanded = HashSet::default();
        assert!(!expanded.contains(&files[2].path));
        expanded.insert(files[2].path.clone());
        assert!(expanded.contains(&files[2].path));
        expanded.remove(&files[2].path);
        assert!(!expanded.contains(&files[2].path));
    }

    #[test]
    fn groups_hits_strips_markdown_suffix_and_highlights_cjk_and_ascii() {
        use util::rel_path::rel_path;

        let p1 = ProjectPath {
            worktree_id: project::WorktreeId::from_usize(1),
            path: std::sync::Arc::from(rel_path("folder/项目计划.md")),
        };
        let p2 = ProjectPath {
            worktree_id: project::WorktreeId::from_usize(1),
            path: std::sync::Arc::from(rel_path("README.markdown")),
        };
        assert_eq!(
            note_title_and_folder(&p1.path),
            ("项目计划".to_owned(), Some("folder".to_owned()))
        );
        assert_eq!(note_title_and_folder(&p2.path), ("README".to_owned(), None));

        let hits = vec![
            SearchHit {
                path: p1.clone(),
                row: 1,
                excerpt: "Todo 任务 one".to_owned(),
            },
            SearchHit {
                path: p2,
                row: 0,
                excerpt: "todo 概览".to_owned(),
            },
            SearchHit {
                path: p1,
                row: 8,
                excerpt: "第二个 TODO".to_owned(),
            },
        ];
        let groups = group_search_hits(&hits);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].title, "项目计划");
        assert_eq!(groups[0].folder.as_deref(), Some("folder"));
        assert_eq!(groups[0].hits.len(), 2);
        assert_eq!(groups[1].title, "README");
        assert_eq!(groups[1].hits.len(), 1);

        let sample = "Todo 和 TODO 计划";
        let ranges = excerpt_highlight_ranges(sample, "todo");
        assert_eq!(ranges, vec![0..4, 9..13]);
        assert_eq!(
            ranges.into_iter().map(|r| &sample[r]).collect::<Vec<_>>(),
            vec!["Todo", "TODO"]
        );
        let cjk_ranges = excerpt_highlight_ranges("中文测试关键词高亮", "关键词");
        assert_eq!(
            cjk_ranges.into_iter().map(|r| &"中文测试关键词高亮"[r]).collect::<Vec<_>>(),
            vec!["关键词"]
        );
    }
}
