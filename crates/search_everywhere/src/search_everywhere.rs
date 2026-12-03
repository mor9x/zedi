use std::{
    cell::Cell,
    cmp::Reverse,
    rc::Rc,
    sync::{
        Arc,
        atomic::{self, AtomicBool},
    },
};

use command_palette::humanize_action_name;
use command_palette_hooks::CommandPaletteFilter;
use db::kvp::KeyValueStore;
use editor::{Bias, Editor, SelectionEffects, scroll::Autoscroll, styled_runs_for_code_label};
use file_icons::FileIcons;
use fuzzy::{StringMatch, StringMatchCandidate};
use gpui::{
    Action, Anchor, AnchoredPositionMode, App, Bounds, ClickEvent, Context, DismissEvent,
    DragMoveEvent, EmptyView, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle,
    MouseButton, MouseDownEvent, Pixels, Point, StyledText, Subscription, Task, TextStyle,
    WeakEntity, Window, actions, anchored, canvas, point, relative,
};
use language::{Buffer, SymbolKind, ToPoint as _};
use ordered_float::OrderedFloat;
use picker::{ErasedEditor, Picker, PickerDelegate};
use project::{
    Candidates, PathMatchCandidateSet, Project, ProjectPath, Symbol, WorktreeId,
    lsp_store::SymbolLocation,
    search::{SearchQuery, SearchResult},
};
use settings::Settings;
use theme::ActiveTheme;
use theme_settings::ThemeSettings;
use ui::{Divider, HighlightedLabel, KeyBinding, ListItem, ListItemSpacing, prelude::*};
use util::{ResultExt, paths::PathMatcher, post_inc, rel_path::RelPath};
use workspace::{DismissDecision, ModalView, Workspace};

actions!(
    search_everywhere,
    [
        /// Searches project files and symbols in one place, like JetBrains'
        /// Search Everywhere.
        Toggle,
        /// Switches Search Everywhere to its next tab.
        NextTab,
        /// Switches Search Everywhere to its previous tab.
        PreviousTab,
    ]
);

const WIDTH: f32 = 54.;
const MAX_HEIGHT: f32 = 26.;
/// Where Search Everywhere was moved to, relative to the place the modal layer
/// gives it, in fractions of the window's size, so it opens there again.
const POSITION_KEY: &str = "search_everywhere_position";
/// How close to the window's edges Search Everywhere can be moved.
const WINDOW_MARGIN: Pixels = px(8.);
const MAX_RECENT_FILES: usize = 20;
const MAX_TAB_RESULTS: usize = 100;
const MAX_GROUP_RESULTS_IN_ALL_TAB: usize = 8;
/// How much of a long line a text match shows, around the match.
const MAX_TEXT_LINE_LEN: usize = 300;

pub fn init(cx: &mut App) {
    cx.observe_new(
        |workspace: &mut Workspace, _window, _: &mut Context<Workspace>| {
            workspace.register_action(|workspace, _: &Toggle, window, cx| {
                // Like the command palette, actions run where the focus was
                // before Search Everywhere opened.
                let previous_focus_handle = window.focused(cx);
                let filter = CommandPaletteFilter::try_global(cx);
                let actions = window
                    .available_actions(cx)
                    .into_iter()
                    .filter(|action| !filter.is_some_and(|filter| filter.is_hidden(&**action)))
                    .map(|action| ActionEntry {
                        name: humanize_action_name(action.name()).into(),
                        action,
                    })
                    .collect();
                let project = workspace.project().clone();
                let recent_files = workspace
                    .recent_navigation_history(Some(MAX_RECENT_FILES), cx)
                    .into_iter()
                    .map(|(project_path, _)| project_path)
                    .collect();
                let active_path = workspace
                    .active_item(cx)
                    .and_then(|item| item.project_path(cx));
                let handle = cx.entity().downgrade();
                workspace.toggle_modal(window, cx, move |window, cx| {
                    SearchEverywhere::new(
                        handle,
                        project,
                        recent_files,
                        active_path,
                        previous_focus_handle,
                        actions,
                        window,
                        cx,
                    )
                });
            });
        },
    )
    .detach();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    All,
    Types,
    Files,
    Symbols,
    Actions,
    Text,
}

impl Tab {
    const ORDER: [Tab; 6] = [
        Tab::All,
        Tab::Types,
        Tab::Files,
        Tab::Symbols,
        Tab::Actions,
        Tab::Text,
    ];

    fn label(self) -> &'static str {
        match self {
            Tab::All => "All",
            Tab::Types => "Types",
            Tab::Files => "Files",
            Tab::Symbols => "Symbols",
            Tab::Actions => "Actions",
            Tab::Text => "Text",
        }
    }

    fn next(self) -> Self {
        let index = Self::ORDER.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ORDER[(index + 1) % Self::ORDER.len()]
    }

    fn previous(self) -> Self {
        let index = Self::ORDER.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ORDER[(index + Self::ORDER.len() - 1) % Self::ORDER.len()]
    }

    fn searches_files(self) -> bool {
        matches!(self, Tab::All | Tab::Files)
    }

    fn searches_symbols(self) -> bool {
        matches!(self, Tab::All | Tab::Types | Tab::Symbols)
    }

    fn searches_actions(self) -> bool {
        matches!(self, Tab::All | Tab::Actions)
    }
}

struct ActionEntry {
    name: SharedString,
    action: Box<dyn Action>,
}

pub struct SearchEverywhere {
    picker: Entity<Picker<SearchEverywhereDelegate>>,
    /// Where it opened, relative to the place the modal layer gives it.
    opened_at: Point<Pixels>,
    _subscription: Subscription,
}

impl SearchEverywhere {
    fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        recent_files: Vec<ProjectPath>,
        active_path: Option<ProjectPath>,
        previous_focus_handle: Option<FocusHandle>,
        actions: Vec<ActionEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut delegate = SearchEverywhereDelegate::new(
            workspace,
            project,
            recent_files,
            active_path,
            previous_focus_handle,
            actions,
        );
        let opened_at = saved_offset(window, cx).unwrap_or_default();
        delegate.offset = opened_at;
        let picker = cx.new(|cx| {
            Picker::uniform_list(delegate, window, cx)
                .initial_width(rems(WIDTH))
                .max_height(rems(MAX_HEIGHT))
                .resizable(true)
                .positioned_by_owner()
        });
        let subscription = cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
            cx.emit(DismissEvent);
        });
        // Where it was saved may not fit a window that got smaller since, and
        // the modal is then drawn pushed back into the window. Once it is
        // drawn, it is placed there, which resizing it starts from.
        cx.on_next_frame(window, |_, window, cx| {
            cx.on_next_frame(window, |this, window, cx| {
                this.place_where_drawn(window, cx)
            });
        });
        Self {
            picker,
            opened_at,
            _subscription: subscription,
        }
    }

    fn place_where_drawn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            let shift = picker.horizontal_shift(window);
            if let Some(offset) = picker.delegate.drawn.offset() {
                picker.delegate.offset = offset - point(shift, px(0.));
                cx.notify();
            }
        });
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            let tab = picker.delegate.tab.next();
            set_tab(picker, tab, window, cx);
        });
    }

    fn previous_tab(&mut self, _: &PreviousTab, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            let tab = picker.delegate.tab.previous();
            set_tab(picker, tab, window, cx);
        });
    }
}

fn set_tab(
    picker: &mut Picker<SearchEverywhereDelegate>,
    tab: Tab,
    window: &mut Window,
    cx: &mut Context<Picker<SearchEverywhereDelegate>>,
) {
    if picker.delegate.tab != tab {
        picker.delegate.tab = tab;
        picker.refresh(window, cx);
    }
    cx.notify();
}

impl ModalView for SearchEverywhere {
    fn on_before_dismiss(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DismissDecision {
        if let Some(offset) = self.picker.read(cx).delegate.drawn.offset()
            && (offset - self.opened_at).magnitude() >= 1.
        {
            save_offset(offset, window, cx);
        }
        DismissDecision::Dismiss(true)
    }
}

/// Where Search Everywhere was when it last closed, relative to the place the
/// modal layer gives it.
fn saved_offset(window: &Window, cx: &App) -> Option<Point<Pixels>> {
    let saved = KeyValueStore::global(cx)
        .read_kvp(POSITION_KEY)
        .log_err()
        .flatten()?;
    let (x, y) = saved.split_once(',')?;
    let viewport = window.viewport_size();
    Some(point(
        viewport.width * x.trim().parse::<f32>().ok()?,
        viewport.height * y.trim().parse::<f32>().ok()?,
    ))
}

fn save_offset(offset: Point<Pixels>, window: &Window, cx: &App) {
    let viewport = window.viewport_size();
    let value = format!(
        "{},{}",
        offset.x / viewport.width,
        offset.y / viewport.height
    );
    let kvp = KeyValueStore::global(cx);
    db::write_and_log(cx, move || async move {
        kvp.write_kvp(POSITION_KEY.to_string(), value).await
    });
}

/// Where Search Everywhere was last drawn.
#[derive(Default)]
struct Drawn {
    /// The top center of the place the modal layer gives it.
    slot: Cell<Option<Point<Pixels>>>,
    bounds: Cell<Option<Bounds<Pixels>>>,
}

impl Drawn {
    /// How far its top center was drawn from the place the modal layer gives it.
    fn offset(&self) -> Option<Point<Pixels>> {
        let slot = self.slot.get()?;
        let bounds = self.bounds.get()?;
        Some(point(bounds.center().x - slot.x, bounds.top() - slot.y))
    }
}

/// Search Everywhere being moved by its tab bar.
struct Move {
    pointer: Point<Pixels>,
    offset: Point<Pixels>,
    bounds: Bounds<Pixels>,
}

/// The value dragged while moving Search Everywhere.
#[derive(Clone, Copy)]
struct MoveDrag;

impl EventEmitter<DismissEvent> for SearchEverywhere {}

impl Focusable for SearchEverywhere {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for SearchEverywhere {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = self.picker.read(cx);
        // Moving or resizing Search Everywhere moves it from the place the
        // modal layer gives its modals, where it is drawn relative to.
        let offset = picker.delegate.offset + point(picker.horizontal_shift(window), px(0.));
        let drawn = picker.delegate.drawn.clone();
        div()
            .child(
                canvas(
                    {
                        let drawn = drawn.clone();
                        move |bounds, _window, _cx| drawn.slot.set(Some(bounds.origin))
                    },
                    |_bounds, _state, _window, _cx| {},
                )
                .absolute(),
            )
            .child(
                anchored()
                    .position_mode(AnchoredPositionMode::Local)
                    .anchor(Anchor::TopCenter)
                    .position(offset)
                    .snap_to_window_with_margin(WINDOW_MARGIN)
                    .child(
                        v_flex()
                            .relative()
                            // An anchored element takes up no space in the
                            // modal layer, which dismisses the modal on any
                            // click outside the space its modal takes up, so
                            // Search Everywhere claims its clicks itself.
                            .occlude()
                            .key_context("SearchEverywhere")
                            .on_action(cx.listener(Self::next_tab))
                            .on_action(cx.listener(Self::previous_tab))
                            .child(
                                canvas(
                                    move |bounds, _window, _cx| drawn.bounds.set(Some(bounds)),
                                    |_bounds, _state, _window, _cx| {},
                                )
                                .absolute()
                                .size_full(),
                            )
                            .child(self.picker.clone()),
                    ),
            )
    }
}

struct FileEntry {
    project_path: ProjectPath,
    /// The path shown in the row; it starts with the worktree's name when the
    /// project has several worktrees.
    display_path: Arc<RelPath>,
    /// Byte offsets of the query's matched characters in `display_path`.
    positions: Vec<usize>,
}

/// A line of a project file with the query in it, for the Text tab.
struct TextMatch {
    path: ProjectPath,
    buffer: Entity<Buffer>,
    position: language::Anchor,
    line_number: u32,
    /// The line, without its indentation, or the part of a long line around
    /// the match.
    line: String,
    match_range: std::ops::Range<usize>,
}

impl TextMatch {
    fn from_search_result(
        buffer: &Entity<Buffer>,
        ranges: &[std::ops::Range<language::Anchor>],
        cx: &App,
    ) -> Vec<Self> {
        let snapshot = buffer.read(cx).snapshot();
        let Some(file) = snapshot.file() else {
            return Vec::new();
        };
        let path = ProjectPath {
            worktree_id: file.worktree_id(cx),
            path: file.path().clone(),
        };
        ranges
            .iter()
            .map(|range| {
                let start = range.start.to_point(&snapshot);
                let end = range.end.to_point(&snapshot);
                let row = start.row;
                let line = snapshot
                    .text_for_range(
                        language::Point::new(row, 0)
                            ..language::Point::new(row, snapshot.line_len(row)),
                    )
                    .collect::<String>();
                let indent = line.len() - line.trim_start().len();
                let line = &line[indent..];
                let match_start = (start.column as usize)
                    .saturating_sub(indent)
                    .min(line.len());
                let match_end = if end.row == row {
                    (end.column as usize).saturating_sub(indent)
                } else {
                    line.len()
                };
                let match_end = match_end.clamp(match_start, line.len());
                let shown_start = if line.len() > MAX_TEXT_LINE_LEN {
                    line.floor_char_boundary(match_start.saturating_sub(MAX_TEXT_LINE_LEN / 3))
                } else {
                    0
                };
                let shown_end =
                    line.ceil_char_boundary((shown_start + MAX_TEXT_LINE_LEN).min(line.len()));
                Self {
                    path: path.clone(),
                    buffer: buffer.clone(),
                    position: range.start,
                    line_number: row + 1,
                    line: line[shown_start..shown_end].to_string(),
                    match_range: match_start - shown_start
                        ..match_end.min(shown_end).max(match_start) - shown_start,
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    File(usize),
    Symbol(usize),
    Action(usize),
    Text(usize),
}

/// What an entry shows. Unlike its index, it stays the same when results
/// arrive around it.
#[derive(Clone, PartialEq)]
enum EntryKey {
    File(ProjectPath),
    Symbol {
        path: SymbolLocation,
        name: String,
        /// The row and column the symbol starts at.
        start: (u32, u32),
    },
    Action(usize),
    Text {
        path: ProjectPath,
        line_number: u32,
        match_start: usize,
    },
}

struct SearchEverywhereDelegate {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    tab: Tab,
    recent_files: Vec<ProjectPath>,
    active_path: Option<ProjectPath>,
    files: Vec<FileEntry>,
    symbols: Vec<Symbol>,
    symbol_matches: Vec<StringMatch>,
    previous_focus_handle: Option<FocusHandle>,
    actions: Vec<ActionEntry>,
    action_candidates: Arc<[StringMatchCandidate]>,
    action_matches: Vec<StringMatch>,
    text_matches: Vec<TextMatch>,
    entries: Vec<Entry>,
    /// Group labels for the All tab, keyed by the index of each group's first entry.
    group_starts: Vec<(usize, &'static str)>,
    selected_index: usize,
    /// Whether the user moved the selection since the query last changed; until
    /// then the top result stays selected as late results arrive.
    selection_moved: bool,
    query: String,
    search_count: usize,
    latest_search_id: usize,
    cancel_flag: Arc<AtomicBool>,
    /// How far Search Everywhere was moved from the place the modal layer
    /// gives it; resizing it moves it further (see `Picker::horizontal_shift`).
    offset: Point<Pixels>,
    current_move: Option<Move>,
    drawn: Rc<Drawn>,
}

impl SearchEverywhereDelegate {
    fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        recent_files: Vec<ProjectPath>,
        active_path: Option<ProjectPath>,
        previous_focus_handle: Option<FocusHandle>,
        actions: Vec<ActionEntry>,
    ) -> Self {
        let action_candidates = actions
            .iter()
            .enumerate()
            .map(|(id, entry)| StringMatchCandidate::new(id, &entry.name))
            .collect();
        Self {
            workspace,
            project,
            tab: Tab::All,
            recent_files,
            active_path,
            files: Vec::new(),
            symbols: Vec::new(),
            symbol_matches: Vec::new(),
            previous_focus_handle,
            actions,
            action_candidates,
            action_matches: Vec::new(),
            text_matches: Vec::new(),
            entries: Vec::new(),
            group_starts: Vec::new(),
            selected_index: 0,
            selection_moved: false,
            query: String::new(),
            search_count: 0,
            latest_search_id: 0,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            offset: Point::default(),
            current_move: None,
            drawn: Rc::default(),
        }
    }

    /// Starts moving Search Everywhere from where it was drawn, which the
    /// window's edges may have kept from where it was moved or resized to.
    /// `shift` is how far resizing moved it.
    fn start_move(&mut self, pointer: Point<Pixels>, shift: Pixels) {
        let (Some(offset), Some(bounds)) = (self.drawn.offset(), self.drawn.bounds.get()) else {
            return;
        };
        self.offset = offset - point(shift, px(0.));
        self.current_move = Some(Move {
            pointer,
            offset: self.offset,
            bounds,
        });
    }

    /// Moves Search Everywhere with the pointer, keeping it in the window.
    fn move_to(&mut self, pointer: Point<Pixels>, window: &Window) {
        let Some(current_move) = &self.current_move else {
            return;
        };
        let viewport = window.viewport_size();
        let start = current_move.bounds.origin;
        let size = current_move.bounds.size;
        let origin = start + (pointer - current_move.pointer);
        let max_x = (viewport.width - WINDOW_MARGIN - size.width).max(WINDOW_MARGIN);
        let max_y = (viewport.height - WINDOW_MARGIN - size.height).max(WINDOW_MARGIN);
        let origin = point(
            origin.x.clamp(WINDOW_MARGIN, max_x),
            origin.y.clamp(WINDOW_MARGIN, max_y),
        );
        self.offset = current_move.offset + (origin - start);
    }

    fn show_worktree_names(&self, cx: &App) -> bool {
        self.project.read(cx).visible_worktrees(cx).nth(1).is_some()
    }

    fn recent_file_entries(&self, cx: &App) -> Vec<FileEntry> {
        let project = self.project.read(cx);
        let show_worktree_names = self.show_worktree_names(cx);
        self.recent_files
            .iter()
            .filter_map(|project_path| {
                let worktree = project.worktree_for_id(project_path.worktree_id, cx)?;
                let worktree = worktree.read(cx);
                let display_path = if show_worktree_names {
                    worktree.root_name().join(&project_path.path).into()
                } else {
                    project_path.path.clone()
                };
                Some(FileEntry {
                    project_path: project_path.clone(),
                    display_path,
                    positions: Vec::new(),
                })
            })
            .collect()
    }

    fn search_files(&self, query: &str, cx: &App) -> Task<Vec<FileEntry>> {
        if !self.tab.searches_files() {
            return Task::ready(Vec::new());
        }
        if query.is_empty() {
            return Task::ready(self.recent_file_entries(cx));
        }
        let include_root_name = self.show_worktree_names(cx);
        let candidate_sets = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .map(|worktree| {
                let worktree = worktree.read(cx);
                PathMatchCandidateSet {
                    snapshot: worktree.snapshot(),
                    include_ignored: false,
                    include_root_name,
                    candidates: Candidates::Files,
                }
            })
            .collect::<Vec<_>>();
        let relative_to = self
            .active_path
            .as_ref()
            .map(|project_path| project_path.path.clone());
        let query = query.to_owned();
        let cancel_flag = self.cancel_flag.clone();
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            fuzzy_nucleo::match_path_sets(
                candidate_sets.as_slice(),
                &query,
                &relative_to,
                fuzzy_nucleo::PathMatchOptions {
                    max_results: fuzzy_nucleo::MaxResults::limit::<MAX_TAB_RESULTS>(),
                    cancel_flag: Some(&cancel_flag),
                    ..Default::default()
                },
                executor,
            )
            .await
            .into_iter()
            .map(|path_match| FileEntry {
                project_path: ProjectPath {
                    worktree_id: WorktreeId::from_usize(path_match.worktree_id),
                    path: path_match.path.clone(),
                },
                display_path: path_match.path_prefix.join(&path_match.path).into(),
                positions: path_match.positions,
            })
            .collect()
        })
    }

    /// Fuzzy-matches `symbols`, the project's (dependencies are left out, like
    /// JetBrains does unless "Include non-project items" is checked).
    fn match_symbols(&self, symbols: &[Symbol], query: &str, cx: &App) -> Task<Vec<StringMatch>> {
        // rust-analyzer supports path queries like `foo::Bar`; match the last
        // segment, once there is one.
        let query = query
            .rsplit_once("::")
            .map_or(query, |(_, suffix)| suffix)
            .to_owned();
        if !self.tab.searches_symbols() || query.is_empty() {
            return Task::ready(Vec::new());
        }
        let project = self.project.read(cx);
        let candidates = symbols
            .iter()
            .enumerate()
            .filter(|(_, symbol)| match &symbol.path {
                SymbolLocation::InProject(path) => project
                    .entry_for_path(path, cx)
                    .is_some_and(|entry| !entry.is_ignored),
                SymbolLocation::OutsideProject { .. } => false,
            })
            .filter(|(_, symbol)| self.tab != Tab::Types || is_type(symbol.kind))
            .map(|(id, symbol)| StringMatchCandidate::new(id, symbol.label.filter_text()))
            .collect::<Vec<_>>();
        let cancel_flag = self.cancel_flag.clone();
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let mut matches = fuzzy::match_strings(
                &candidates,
                &query,
                false,
                true,
                MAX_TAB_RESULTS,
                &cancel_flag,
                executor,
            )
            .await;
            matches.sort_unstable_by_key(|string_match| {
                (
                    Reverse(OrderedFloat(string_match.score)),
                    string_match.candidate_id,
                )
            });
            matches
        })
    }

    fn set_symbol_matches(&mut self, mut matches: Vec<StringMatch>) {
        for string_match in &mut matches {
            if let Some(symbol) = self.symbols.get(string_match.candidate_id) {
                let filter_start = symbol.label.filter_range.start;
                for position in &mut string_match.positions {
                    *position += filter_start;
                }
            }
        }
        self.symbol_matches = matches;
    }

    fn match_actions(&self, query: &str, cx: &App) -> Task<Vec<StringMatch>> {
        if !self.tab.searches_actions() {
            return Task::ready(Vec::new());
        }
        if query.is_empty() {
            // The Actions tab lists every action, like the command palette;
            // the All tab only shows actions once something is typed.
            if self.tab != Tab::Actions {
                return Task::ready(Vec::new());
            }
            let mut matches = self
                .action_candidates
                .iter()
                .map(|candidate| StringMatch {
                    candidate_id: candidate.id,
                    score: 0.,
                    positions: Vec::new(),
                    string: candidate.string.to_string(),
                })
                .collect::<Vec<_>>();
            matches.sort_unstable_by(|a, b| a.string.cmp(&b.string));
            return Task::ready(matches);
        }
        let candidates = self.action_candidates.clone();
        let query = query.to_owned();
        let cancel_flag = self.cancel_flag.clone();
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            fuzzy::match_strings(
                &candidates,
                &query,
                false,
                true,
                MAX_TAB_RESULTS,
                &cancel_flag,
                executor,
            )
            .await
        })
    }

    fn entry_key(&self, entry: Entry) -> Option<EntryKey> {
        Some(match entry {
            Entry::File(index) => EntryKey::File(self.files.get(index)?.project_path.clone()),
            Entry::Symbol(index) => {
                let symbol = self
                    .symbols
                    .get(self.symbol_matches.get(index)?.candidate_id)?;
                EntryKey::Symbol {
                    path: symbol.path.clone(),
                    name: symbol.name.clone(),
                    start: (symbol.range.start.0.row, symbol.range.start.0.column),
                }
            }
            Entry::Action(index) => EntryKey::Action(self.action_matches.get(index)?.candidate_id),
            Entry::Text(index) => {
                let text_match = self.text_matches.get(index)?;
                EntryKey::Text {
                    path: text_match.path.clone(),
                    line_number: text_match.line_number,
                    match_start: text_match.match_range.start,
                }
            }
        })
    }

    /// The entry the user moved the selection to, which stays selected as the
    /// results change.
    fn moved_selection(&self) -> Option<EntryKey> {
        if !self.selection_moved {
            return None;
        }
        self.entry_key(*self.entries.get(self.selected_index)?)
    }

    /// Lists the current results, keeping `previously_selected` selected.
    fn rebuild_entries(&mut self, previously_selected: Option<EntryKey>) {
        let (types, others): (Vec<usize>, Vec<usize>) =
            (0..self.symbol_matches.len()).partition(|&index| {
                self.symbols
                    .get(self.symbol_matches[index].candidate_id)
                    .is_some_and(|symbol| is_type(symbol.kind))
            });
        let files = (0..self.files.len()).collect::<Vec<_>>();

        let mut entries = Vec::new();
        let mut group_starts = Vec::new();
        match self.tab {
            Tab::All => {
                let groups = [
                    (
                        "Types",
                        types.into_iter().map(Entry::Symbol).collect::<Vec<_>>(),
                    ),
                    ("Files", files.into_iter().map(Entry::File).collect()),
                    ("Symbols", others.into_iter().map(Entry::Symbol).collect()),
                    (
                        "Actions",
                        (0..self.action_matches.len()).map(Entry::Action).collect(),
                    ),
                ];
                for (label, group) in groups {
                    if group.is_empty() {
                        continue;
                    }
                    group_starts.push((entries.len(), label));
                    entries.extend(group.into_iter().take(MAX_GROUP_RESULTS_IN_ALL_TAB));
                }
            }
            Tab::Types => entries.extend(types.into_iter().map(Entry::Symbol)),
            Tab::Files => entries.extend(files.into_iter().map(Entry::File)),
            Tab::Symbols => {
                entries.extend((0..self.symbol_matches.len()).map(Entry::Symbol));
            }
            Tab::Actions => entries.extend((0..self.action_matches.len()).map(Entry::Action)),
            Tab::Text => entries.extend((0..self.text_matches.len()).map(Entry::Text)),
        }
        self.selected_index = previously_selected
            .and_then(|selected| {
                entries
                    .iter()
                    .position(|entry| self.entry_key(*entry).as_ref() == Some(&selected))
            })
            .unwrap_or(0);
        self.entries = entries;
        self.group_starts = group_starts;
    }

    fn selected_location(&self, cx: &App) -> Option<SharedString> {
        let path_style = self.project.read(cx).path_style(cx);
        match self.entries.get(self.selected_index)? {
            Entry::File(index) => {
                let file = self.files.get(*index)?;
                Some(file.display_path.display(path_style).into_owned().into())
            }
            Entry::Symbol(index) => {
                let symbol = self
                    .symbols
                    .get(self.symbol_matches.get(*index)?.candidate_id)?;
                let line = symbol.range.start.0.row + 1;
                Some(format!("{}:{line}", self.symbol_path(symbol, cx)).into())
            }
            Entry::Action(index) => {
                let entry = self
                    .actions
                    .get(self.action_matches.get(*index)?.candidate_id)?;
                Some(entry.action.name().into())
            }
            Entry::Text(index) => {
                let text_match = self.text_matches.get(*index)?;
                Some(
                    format!(
                        "{}:{}",
                        text_match.path.path.display(path_style),
                        text_match.line_number
                    )
                    .into(),
                )
            }
        }
    }

    fn symbol_path(&self, symbol: &Symbol, cx: &App) -> String {
        match &symbol.path {
            SymbolLocation::InProject(project_path) => {
                let project = self.project.read(cx);
                let path_style = project.path_style(cx);
                match project.worktree_for_id(project_path.worktree_id, cx) {
                    Some(worktree) if self.show_worktree_names(cx) => worktree
                        .read(cx)
                        .root_name()
                        .join(&project_path.path)
                        .display(path_style)
                        .into_owned(),
                    _ => project_path.path.display(path_style).into_owned(),
                }
            }
            SymbolLocation::OutsideProject { abs_path, .. } => {
                abs_path.to_string_lossy().into_owned()
            }
        }
    }

    fn open_file(
        &self,
        project_path: ProjectPath,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            let open_task = if split {
                workspace.split_path_preview(project_path, false, None, window, cx)
            } else {
                workspace.open_path_preview(project_path, None, true, false, true, window, cx)
            };
            open_task.detach_and_log_err(cx);
        });
    }

    fn open_symbol(
        &self,
        symbol: Symbol,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let buffer = self.project.update(cx, |project, cx| {
            project.open_buffer_for_symbol(&symbol, cx)
        });
        let workspace = self.workspace.clone();
        cx.spawn_in(window, async move |_, cx| {
            let buffer = buffer.await?;
            workspace.update_in(cx, |workspace, window, cx| {
                let position = buffer
                    .read(cx)
                    .clip_point_utf16(symbol.range.start, Bias::Left);
                let pane = split.then(|| workspace.adjacent_pane(window, cx));
                // Like JetBrains, navigating opens a regular tab, never a preview.
                let editor = workspace
                    .open_project_item::<Editor>(pane, buffer, true, true, true, false, window, cx);
                editor.update(cx, |editor, cx| {
                    let multibuffer_snapshot = editor.buffer().read(cx).snapshot(cx);
                    let Some(buffer_snapshot) = multibuffer_snapshot.as_singleton() else {
                        return;
                    };
                    let text_anchor = buffer_snapshot.anchor_before(position);
                    let Some(anchor) = multibuffer_snapshot.anchor_in_buffer(text_anchor) else {
                        return;
                    };
                    editor.change_selections(
                        SelectionEffects::scroll(Autoscroll::center()).unfold(),
                        window,
                        cx,
                        |selections| selections.select_ranges([anchor..anchor]),
                    );
                });
            })?;
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn open_text_match(
        &self,
        buffer: Entity<Buffer>,
        position: language::Anchor,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            let pane = split.then(|| workspace.adjacent_pane(window, cx));
            // Like JetBrains, navigating opens a regular tab, never a preview.
            let editor = workspace
                .open_project_item::<Editor>(pane, buffer, true, true, true, false, window, cx);
            editor.update(cx, |editor, cx| {
                let multibuffer_snapshot = editor.buffer().read(cx).snapshot(cx);
                let Some(anchor) = multibuffer_snapshot.anchor_in_buffer(position) else {
                    return;
                };
                editor.change_selections(
                    SelectionEffects::scroll(Autoscroll::center()).unfold(),
                    window,
                    cx,
                    |selections| selections.select_ranges([anchor..anchor]),
                );
            });
        });
    }

    fn group_label(&self, ix: usize) -> Option<&'static str> {
        self.group_starts
            .iter()
            .find(|(start, _)| *start == ix)
            .map(|(_, label)| *label)
    }

    fn render_file(&self, file: &FileEntry, cx: &App) -> (Option<Icon>, AnyElement) {
        let path_style = self.project.read(cx).path_style(cx);
        let file_name = file
            .display_path
            .file_name()
            .unwrap_or_default()
            .to_string();
        let file_name_start = file.display_path.as_unix_str().len() - file_name.len();
        let file_name_positions = file
            .positions
            .iter()
            .filter_map(|position| position.checked_sub(file_name_start))
            .collect::<Vec<_>>();
        let directory = file
            .display_path
            .parent()
            .map(|parent| parent.display(path_style).into_owned())
            .unwrap_or_default();
        let icon = FileIcons::get_icon(file.display_path.as_std_path(), cx)
            .map(|icon| Icon::from_path(icon).color(Color::Muted));
        let label = h_flex()
            .min_w_0()
            .gap_2()
            .child(HighlightedLabel::new(file_name, file_name_positions))
            .when(!directory.is_empty(), |this| {
                this.child(
                    Label::new(directory)
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .single_line()
                        .truncate_start(),
                )
            })
            .into_any_element();
        (icon, label)
    }

    fn render_symbol(&self, string_match: &StringMatch, cx: &App) -> Option<(Icon, AnyElement)> {
        let symbol = self.symbols.get(string_match.candidate_id)?;
        let theme = cx.theme();
        let local_player = theme.players().local();
        let syntax_runs = styled_runs_for_code_label(&symbol.label, theme.syntax(), &local_player);
        let text = symbol.label.text.clone();
        let match_style = HighlightStyle {
            background_color: Some(theme.colors().text_accent.alpha(0.3)),
            ..Default::default()
        };
        let match_highlights = string_match.positions.iter().map(|position| {
            (
                *position..text.ceil_char_boundary(position + 1),
                match_style,
            )
        });
        let highlights =
            gpui::combine_highlights(match_highlights, syntax_runs).collect::<Vec<_>>();
        let settings = ThemeSettings::get_global(cx);
        let text_style = TextStyle {
            color: theme.colors().text,
            font_family: settings.buffer_font.family.clone(),
            font_features: settings.buffer_font.features.clone(),
            font_fallbacks: settings.buffer_font.fallbacks.clone(),
            // The UI font size keeps symbol rows the same height as file rows.
            font_size: settings.ui_font_size(cx).into(),
            font_weight: settings.buffer_font.weight,
            line_height: relative(1.),
            ..Default::default()
        };
        let symbol_path = self.symbol_path(symbol, cx);
        let (directory, file_name) = match symbol_path.rsplit_once(['/', '\\']) {
            Some((directory, file_name)) => (directory.to_string(), file_name.to_string()),
            None => (String::new(), symbol_path),
        };
        let location = format!("{file_name}:{}", symbol.range.start.0.row + 1);
        let icon = Icon::new(if is_type(symbol.kind) {
            IconName::Box
        } else {
            IconName::Code
        })
        .color(Color::Muted);
        let label = h_flex()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(StyledText::new(text).with_default_highlights(&text_style, highlights)),
            )
            .child(
                Label::new(location)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .single_line(),
            )
            .when(!directory.is_empty(), |this| {
                this.child(
                    Label::new(directory)
                        .size(LabelSize::Small)
                        .color(Color::Placeholder)
                        .single_line()
                        .truncate_start(),
                )
            })
            .into_any_element();
        Some((icon, label))
    }
}

impl SearchEverywhereDelegate {
    fn render_text_match(&self, text_match: &TextMatch, cx: &App) -> (Option<Icon>, AnyElement) {
        let icon = FileIcons::get_icon(text_match.path.path.as_std_path(), cx)
            .map(|icon| Icon::from_path(icon).color(Color::Muted));
        let theme = cx.theme();
        let settings = ThemeSettings::get_global(cx);
        let text_style = TextStyle {
            color: theme.colors().text,
            font_family: settings.buffer_font.family.clone(),
            font_features: settings.buffer_font.features.clone(),
            font_fallbacks: settings.buffer_font.fallbacks.clone(),
            // The UI font size keeps text rows the same height as file rows.
            font_size: settings.ui_font_size(cx).into(),
            font_weight: settings.buffer_font.weight,
            line_height: relative(1.),
            ..Default::default()
        };
        let match_style = HighlightStyle {
            background_color: Some(theme.colors().search_match_background),
            font_weight: Some(gpui::FontWeight::BOLD),
            ..Default::default()
        };
        let file_name = text_match.path.path.file_name().unwrap_or_default();
        let label = h_flex()
            .min_w_0()
            .gap_2()
            .child(div().min_w_0().truncate().child(
                StyledText::new(text_match.line.clone()).with_default_highlights(
                    &text_style,
                    [(text_match.match_range.clone(), match_style)],
                ),
            ))
            .child(
                Label::new(format!("{file_name}:{}", text_match.line_number))
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .single_line(),
            )
            .into_any_element();
        (icon, label)
    }

    fn render_action(&self, string_match: &StringMatch, cx: &App) -> Option<AnyElement> {
        let entry = self.actions.get(string_match.candidate_id)?;
        Some(
            h_flex()
                .min_w_0()
                .gap_2()
                .child(HighlightedLabel::new(
                    entry.name.clone(),
                    string_match.positions.clone(),
                ))
                .children(self.previous_focus_handle.as_ref().map(|focus_handle| {
                    KeyBinding::for_action_in(&*entry.action, focus_handle, cx)
                }))
                .into_any_element(),
        )
    }
}

/// Symbols listed on the Types tab: what JetBrains calls classes.
fn is_type(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Struct
            | SymbolKind::Interface
            | SymbolKind::Enum
            | SymbolKind::TypeParameter
    )
}

impl PickerDelegate for SearchEverywhereDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "search everywhere"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Search files and symbols…".into()
    }

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        if self.query.is_empty() && matches!(self.tab, Tab::Types | Tab::Symbols) {
            Some("Type to search symbols".into())
        } else if self.query.is_empty() && self.tab == Tab::Text {
            Some("Type to search text".into())
        } else {
            Some("No matches".into())
        }
    }

    fn match_count(&self) -> usize {
        self.entries.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(
        &mut self,
        ix: usize,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = ix;
        self.selection_moved = true;
        cx.notify();
    }

    fn render_editor(
        &self,
        editor: &Arc<dyn ErasedEditor>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Div> {
        let current_tab = self.tab;
        // Like JetBrains' Search Everywhere, it moves by its tab bar, and goes
        // back to its usual place on a double click.
        let tabs = h_flex()
            .id("search-everywhere-tabs")
            .debug_selector(|| "search-everywhere-tabs".into())
            .w_full()
            .px_2()
            .pt_1p5()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|picker, event: &MouseDownEvent, window, _cx| {
                    let shift = picker.horizontal_shift(window);
                    picker.delegate.start_move(event.position, shift);
                }),
            )
            .on_drag(MoveDrag, |_, _, _, cx| cx.new(|_| EmptyView))
            .on_drag_move::<MoveDrag>(cx.listener(
                |picker, event: &DragMoveEvent<MoveDrag>, window, cx| {
                    picker.delegate.move_to(event.event.position, window);
                    cx.notify();
                },
            ))
            .on_click(cx.listener(|picker, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    let shift = picker.horizontal_shift(window);
                    picker.delegate.offset = point(-shift, px(0.));
                    cx.notify();
                }
            }))
            .children(Tab::ORDER.into_iter().map(|tab| {
                let selected = tab == current_tab;
                div()
                    .id(tab.label())
                    .px_2()
                    .pb_1()
                    .border_b_2()
                    .border_color(if selected {
                        cx.theme().colors().text_accent
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .child(Label::new(tab.label()).color(if selected {
                        Color::Default
                    } else {
                        Color::Muted
                    }))
                    .on_click(cx.listener(move |picker, _, window, cx| {
                        // Not a click on the tab bar, which a double click
                        // would move.
                        cx.stop_propagation();
                        set_tab(picker, tab, window, cx);
                    }))
            }))
            .child(div().flex_1())
            .child(
                Label::new("Tab to switch")
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
            );
        Some(
            v_flex()
                .child(tabs)
                .child(
                    h_flex()
                        .h_9()
                        .px_2p5()
                        .flex_none()
                        .overflow_hidden()
                        .child(div().flex_1().child(editor.render(window, cx))),
                )
                .child(Divider::horizontal()),
        )
    }

    fn render_footer(
        &self,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        let location = self.selected_location(cx)?;
        Some(
            h_flex()
                .w_full()
                .min_w_0()
                .px_2()
                .py_1()
                .border_t_1()
                .border_color(cx.theme().colors().border_variant)
                .child(
                    Label::new(location)
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .single_line()
                        .truncate_start(),
                )
                .into_any_element(),
        )
    }

    fn separators_after_indices(&self) -> Vec<usize> {
        self.group_starts
            .iter()
            .skip(1)
            .map(|(start, _)| start.saturating_sub(1))
            .collect()
    }

    fn update_matches(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let query = query.trim().to_owned();
        if query != self.query {
            self.selection_moved = false;
        }
        self.query = query.clone();
        self.cancel_flag.store(true, atomic::Ordering::Release);
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let search_id = post_inc(&mut self.search_count);

        let files = self.search_files(&query, cx);
        let action_matches = self.match_actions(&query, cx);
        // Re-filter the symbols from the previous query right away, so results
        // don't flicker while the language servers answer the new one.
        let previous_symbol_matches = self.match_symbols(&self.symbols, &query, cx);
        let symbols = (self.tab.searches_symbols() && !query.is_empty()).then(|| {
            self.project
                .update(cx, |project, cx| project.symbols(&query, cx))
        });
        let text_search = (self.tab == Tab::Text && !query.is_empty())
            .then(|| {
                SearchQuery::text(
                    &query,
                    false,
                    false,
                    false,
                    PathMatcher::default(),
                    PathMatcher::default(),
                    false,
                    None,
                )
                .log_err()
            })
            .flatten()
            .map(|search_query| {
                self.project
                    .update(cx, |project, cx| project.search(search_query, cx))
            });

        cx.spawn_in(window, async move |picker, cx| {
            let files = files.await;
            let action_matches = action_matches.await;
            let previous_symbol_matches = previous_symbol_matches.await;
            let applied = picker
                .update(cx, |picker, cx| {
                    let delegate = &mut picker.delegate;
                    if search_id < delegate.latest_search_id {
                        return false;
                    }
                    delegate.latest_search_id = search_id;
                    let selected = delegate.moved_selection();
                    delegate.files = files;
                    delegate.action_matches = action_matches;
                    delegate.set_symbol_matches(previous_symbol_matches);
                    if text_search.is_none() {
                        delegate.text_matches.clear();
                    }
                    delegate.rebuild_entries(selected);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if let Some(search) = text_search.filter(|_| applied) {
                // The search runs as long as its task is kept.
                let _search_task = search.task_handle;
                // The previous query's lines stay listed until this query's
                // first ones are found, then the list grows as more are.
                let mut replaced = false;
                loop {
                    let (matches, done) = match search.rx.recv().await {
                        Ok(SearchResult::Buffer { buffer, ranges }) => {
                            let Ok(matches) = cx.update(|_, cx| {
                                TextMatch::from_search_result(&buffer, &ranges, cx)
                            }) else {
                                return;
                            };
                            (matches, false)
                        }
                        Ok(_) => continue,
                        Err(_) => (Vec::new(), true),
                    };
                    if matches.is_empty() && !done {
                        continue;
                    }
                    let keep_searching = picker
                        .update(cx, |picker, cx| {
                            let delegate = &mut picker.delegate;
                            if search_id < delegate.latest_search_id {
                                return false;
                            }
                            if !replaced {
                                delegate.text_matches.clear();
                            }
                            delegate.text_matches.extend(matches);
                            delegate.text_matches.truncate(MAX_TAB_RESULTS);
                            delegate.text_matches.sort_by(|a, b| {
                                (&a.path, a.line_number, a.match_range.start).cmp(&(
                                    &b.path,
                                    b.line_number,
                                    b.match_range.start,
                                ))
                            });
                            let selected = delegate.moved_selection();
                            delegate.rebuild_entries(selected);
                            cx.notify();
                            delegate.text_matches.len() < MAX_TAB_RESULTS
                        })
                        .unwrap_or(false);
                    replaced = true;
                    if done || !keep_searching {
                        break;
                    }
                }
                return;
            }
            let Some(symbols) = symbols.filter(|_| applied) else {
                return;
            };
            let Some(symbols) = symbols.await.log_err() else {
                return;
            };
            // The rows keep showing the current symbols until these are matched.
            let Some(symbol_matches) = picker
                .update(cx, |picker, cx| {
                    let delegate = &picker.delegate;
                    if search_id < delegate.latest_search_id {
                        return None;
                    }
                    Some(delegate.match_symbols(&symbols, &query, cx))
                })
                .ok()
                .flatten()
            else {
                return;
            };
            let symbol_matches = symbol_matches.await;
            picker
                .update(cx, |picker, cx| {
                    let delegate = &mut picker.delegate;
                    if search_id < delegate.latest_search_id {
                        return;
                    }
                    let selected = delegate.moved_selection();
                    delegate.symbols = symbols;
                    delegate.set_symbol_matches(symbol_matches);
                    delegate.rebuild_entries(selected);
                    cx.notify();
                })
                .log_err();
        })
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        match self.entries.get(self.selected_index).copied() {
            Some(Entry::File(index)) => {
                let Some(file) = self.files.get(index) else {
                    return;
                };
                self.open_file(file.project_path.clone(), secondary, window, cx);
            }
            Some(Entry::Symbol(index)) => {
                let Some(symbol) = self
                    .symbol_matches
                    .get(index)
                    .and_then(|string_match| self.symbols.get(string_match.candidate_id))
                    .cloned()
                else {
                    return;
                };
                self.open_symbol(symbol, secondary, window, cx);
            }
            Some(Entry::Action(index)) => {
                let Some(entry) = self
                    .action_matches
                    .get(index)
                    .and_then(|string_match| self.actions.get(string_match.candidate_id))
                else {
                    return;
                };
                let action = entry.action.boxed_clone();
                if let Some(focus_handle) = &self.previous_focus_handle {
                    window.focus(focus_handle, cx);
                }
                cx.emit(DismissEvent);
                window.dispatch_action(action, cx);
                return;
            }
            Some(Entry::Text(index)) => {
                let Some(text_match) = self.text_matches.get(index) else {
                    return;
                };
                self.open_text_match(
                    text_match.buffer.clone(),
                    text_match.position,
                    secondary,
                    window,
                    cx,
                );
            }
            None => return,
        }
        cx.emit(DismissEvent);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let (icon, label) = match self.entries.get(ix)? {
            Entry::File(index) => self.render_file(self.files.get(*index)?, cx),
            Entry::Symbol(index) => {
                let (icon, label) = self.render_symbol(self.symbol_matches.get(*index)?, cx)?;
                (Some(icon), label)
            }
            Entry::Action(index) => {
                let label = self.render_action(self.action_matches.get(*index)?, cx)?;
                (
                    Some(Icon::new(IconName::BoltOutlined).color(Color::Muted)),
                    label,
                )
            }
            Entry::Text(index) => self.render_text_match(self.text_matches.get(*index)?, cx),
        };
        Some(
            ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .start_slot::<Icon>(icon)
                .child(label)
                .when_some(self.group_label(ix), |item, group_label| {
                    item.end_slot(
                        Label::new(group_label)
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;
    use gpui::{
        Modifiers, MouseMoveEvent, MouseUpEvent, PlatformInput, TestAppContext, VisualTestContext,
    };
    use language::{FakeLspAdapter, Language, LanguageConfig, LanguageMatcher};
    use lsp::OneOf;
    use project::FakeFs;
    use serde_json::json;
    use settings::SettingsStore;
    use std::sync::Mutex;
    use util::path;
    use workspace::MultiWorkspace;

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let store = SettingsStore::test(cx);
            cx.set_global(store);
            // Saved sizes and positions stay with each test.
            cx.set_global(db::AppDatabase::test_new());
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            release_channel::init(semver::Version::new(0, 0, 0), cx);
            editor::init(cx);
        });
    }

    fn symbol(name: &str, kind: lsp::SymbolKind, path: &str, line: u32) -> lsp::SymbolInformation {
        #[allow(deprecated)]
        lsp::SymbolInformation {
            name: name.to_string(),
            kind,
            tags: None,
            deprecated: None,
            container_name: None,
            location: lsp::Location::new(
                lsp::Uri::from_file_path(path).expect("absolute path"),
                lsp::Range::new(lsp::Position::new(line, 0), lsp::Position::new(line, 1)),
            ),
        }
    }

    async fn open_search(
        actions: Vec<Box<dyn Action>>,
        cx: &mut TestAppContext,
    ) -> (
        Entity<Picker<SearchEverywhereDelegate>>,
        Entity<SearchEverywhere>,
        &mut VisualTestContext,
    ) {
        let symbols = Arc::new(Mutex::new(vec![
            symbol(
                "Shape",
                lsp::SymbolKind::INTERFACE,
                path!("/dir/shapes.rs"),
                2,
            ),
            symbol(
                "shape_area",
                lsp::SymbolKind::FUNCTION,
                path!("/dir/shapes.rs"),
                9,
            ),
        ]));
        open_search_with_symbols(actions, symbols, cx).await
    }

    /// Opens Search Everywhere on a project whose language server answers
    /// with `symbols`, as they are when it is asked.
    async fn open_search_with_symbols(
        actions: Vec<Box<dyn Action>>,
        symbols: Arc<Mutex<Vec<lsp::SymbolInformation>>>,
        cx: &mut TestAppContext,
    ) -> (
        Entity<Picker<SearchEverywhereDelegate>>,
        Entity<SearchEverywhere>,
        &mut VisualTestContext,
    ) {
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/dir"),
            json!({
                "main.rs": "",
                "shapes.rs": "",
                "src": {
                    "square.rs": "fn square_area(side: f64) -> f64 {\n    side * side // the area of a square\n}\n",
                },
            }),
        )
        .await;
        let project = Project::test(fs, [path!("/dir").as_ref()], cx).await;
        let language_registry = project.read_with(cx, |project, _| project.languages().clone());
        language_registry.add(Arc::new(Language::new(
            LanguageConfig {
                name: "Rust".into(),
                matcher: (LanguageMatcher {
                    path_suffixes: vec!["rs".into()],
                    ..Default::default()
                })
                .into(),
                ..Default::default()
            },
            None,
        )));
        let mut fake_servers = language_registry.register_fake_lsp(
            "Rust",
            FakeLspAdapter {
                capabilities: lsp::ServerCapabilities {
                    workspace_symbol_provider: Some(OneOf::Left(true)),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let _buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer_with_lsp(path!("/dir/main.rs"), cx)
            })
            .await
            .expect("open main.rs");
        let fake_server = fake_servers.next().await.expect("fake language server");
        fake_server.set_request_handler::<lsp::WorkspaceSymbolRequest, _, _>(move |_, _| {
            let symbols = symbols.lock().expect("symbols are not poisoned").clone();
            async move { Ok(Some(lsp::WorkspaceSymbolResponse::Flat(symbols))) }
        });

        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        let modal = cx.new_window_entity(|window, cx| {
            SearchEverywhere::new(
                workspace.downgrade(),
                project.clone(),
                Vec::new(),
                None,
                None,
                actions
                    .into_iter()
                    .map(|action| ActionEntry {
                        name: humanize_action_name(action.name()).into(),
                        action,
                    })
                    .collect(),
                window,
                cx,
            )
        });
        let picker = modal.read_with(cx, |modal, _| modal.picker.clone());
        (picker, modal, cx)
    }

    fn rows(
        picker: &Entity<Picker<SearchEverywhereDelegate>>,
        cx: &mut VisualTestContext,
    ) -> Vec<String> {
        picker.read_with(cx, |picker, _| {
            let delegate = &picker.delegate;
            delegate
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::File(index) => Some(format!(
                        "file {}",
                        delegate.files.get(*index)?.display_path.as_unix_str()
                    )),
                    Entry::Symbol(index) => {
                        let string_match = delegate.symbol_matches.get(*index)?;
                        let symbol = delegate.symbols.get(string_match.candidate_id)?;
                        Some(format!("symbol {}", symbol.name))
                    }
                    Entry::Action(index) => {
                        let string_match = delegate.action_matches.get(*index)?;
                        let entry = delegate.actions.get(string_match.candidate_id)?;
                        Some(format!("action {}", entry.name))
                    }
                    Entry::Text(index) => {
                        let text_match = delegate.text_matches.get(*index)?;
                        Some(format!(
                            "text {}:{} {}",
                            text_match.path.path.file_name()?,
                            text_match.line_number,
                            text_match.line
                        ))
                    }
                })
                .collect()
        })
    }

    /// Opens Search Everywhere in the workspace's modal layer, as `Toggle`
    /// does.
    async fn open_search_modal(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/dir"), json!({ "main.rs": "" }))
            .await;
        let project = Project::test(fs, [path!("/dir").as_ref()], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        toggle_search(&workspace, cx);
        (workspace, cx)
    }

    fn toggle_search(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        workspace.update_in(cx, |workspace, window, cx| {
            let project = workspace.project().clone();
            let handle = cx.entity().downgrade();
            workspace.toggle_modal(window, cx, move |window, cx| {
                SearchEverywhere::new(
                    handle,
                    project,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                    window,
                    cx,
                )
            });
        });
        cx.run_until_parked();
    }

    fn tab_bar(cx: &mut VisualTestContext) -> gpui::Bounds<Pixels> {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("search-everywhere-tabs")
            .expect("the tab bar is drawn")
    }

    /// A point on the tab bar right of its tabs, where it is empty.
    fn empty_tab_bar_point(cx: &mut VisualTestContext) -> Point<Pixels> {
        let tab_bar = tab_bar(cx);
        point(tab_bar.right() - px(150.), tab_bar.center().y)
    }

    #[gpui::test]
    async fn test_moving_by_the_tab_bar(cx: &mut TestAppContext) {
        init_test(cx);
        let (workspace, cx) = open_search_modal(cx).await;
        let usual = tab_bar(cx).origin;

        let start = empty_tab_bar_point(cx);
        let movement = point(px(-120.), px(60.));
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            start + movement / 2.,
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_move(start + movement, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(start + movement, MouseButton::Left, Modifiers::none());
        assert_eq!(
            tab_bar(cx).origin,
            usual + movement,
            "Search Everywhere follows the pointer"
        );

        workspace.update_in(cx, |workspace, window, cx| workspace.hide_modal(window, cx));
        cx.run_until_parked();
        toggle_search(&workspace, cx);
        assert_eq!(
            tab_bar(cx).origin,
            usual + movement,
            "Search Everywhere opens where it was left"
        );

        let position = empty_tab_bar_point(cx);
        cx.simulate_click(position, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        assert_eq!(
            tab_bar(cx).origin,
            usual,
            "a double click on the tab bar takes Search Everywhere back"
        );
    }

    const LEFT_EDGE: &str = "picker::render::window_controls::Left";
    const RIGHT_EDGE: &str = "picker::render::window_controls::Right";

    /// Drags the resize handle on Search Everywhere's `edge` by `movement`.
    /// No frame is drawn between pressing the handle and dragging it, as when
    /// events arrive faster than frames.
    fn drag_edge(edge: &'static str, movement: Pixels, cx: &mut VisualTestContext) {
        let handle = cx
            .debug_bounds(edge)
            .expect("Search Everywhere can be resized");
        let start = handle.center();
        let end = start + point(movement, px(0.));
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: start,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            for position in [start + point(movement / 2., px(0.)), end] {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::none(),
                    }),
                    cx,
                );
            }
        });
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    }

    #[gpui::test]
    async fn test_resizing_moves_only_the_dragged_edge(cx: &mut TestAppContext) {
        init_test(cx);
        let (_workspace, cx) = open_search_modal(cx).await;
        let before = tab_bar(cx);

        drag_edge(RIGHT_EDGE, px(80.), cx);
        let after = tab_bar(cx);
        assert_eq!(after.left(), before.left(), "the left edge stays");
        assert_eq!(after.right(), before.right() + px(80.));
    }

    #[gpui::test]
    async fn test_resizing_after_being_pushed_into_the_window(cx: &mut TestAppContext) {
        init_test(cx);
        // Saved further right than the window has room for, as when the
        // window got smaller since.
        let kvp = cx.update(|cx| KeyValueStore::global(cx));
        kvp.write_kvp(POSITION_KEY.to_string(), "0.4,0".to_string())
            .await
            .expect("saving the position");
        let (_workspace, cx) = open_search_modal(cx).await;
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
            });
        }
        let window_width = cx.update(|window, _| window.viewport_size().width);
        assert!(
            tab_bar(cx).right() < window_width,
            "Search Everywhere is drawn in the window"
        );

        // It opens as narrow as it can be, so it is widened first.
        drag_edge(LEFT_EDGE, px(-200.), cx);
        let before = tab_bar(cx);
        drag_edge(RIGHT_EDGE, px(-100.), cx);
        let after = tab_bar(cx);
        assert_eq!(after.left(), before.left(), "the left edge stays");
        assert_eq!(after.right(), before.right() - px(100.));
    }

    #[gpui::test]
    async fn test_all_tab_groups_types_files_and_symbols(cx: &mut TestAppContext) {
        init_test(cx);
        let (picker, _modal, cx) = open_search(Vec::new(), cx).await;

        picker.update_in(cx, |picker, window, cx| {
            picker.update_matches("shape".to_string(), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            rows(&picker, cx),
            vec!["symbol Shape", "file shapes.rs", "symbol shape_area"],
            "the All tab lists types, then files, then other symbols"
        );
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.delegate.separators_after_indices(), vec![0, 1]);
        });
    }

    #[gpui::test]
    async fn test_tabs_filter_results(cx: &mut TestAppContext) {
        init_test(cx);
        let (picker, modal, cx) = open_search(Vec::new(), cx).await;
        picker.update_in(cx, |picker, window, cx| {
            picker.set_query("shape", window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            rows(&picker, cx),
            vec!["symbol Shape", "file shapes.rs", "symbol shape_area"],
            "All tab"
        );

        let switch = |cx: &mut VisualTestContext| {
            modal.update_in(cx, |modal, window, cx| modal.next_tab(&NextTab, window, cx));
            cx.run_until_parked();
        };
        switch(cx);
        assert_eq!(rows(&picker, cx), vec!["symbol Shape"], "Types tab");
        switch(cx);
        assert_eq!(rows(&picker, cx), vec!["file shapes.rs"], "Files tab");
        switch(cx);
        assert_eq!(
            rows(&picker, cx),
            vec!["symbol Shape", "symbol shape_area"],
            "Symbols tab"
        );
        switch(cx);
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.delegate.tab, Tab::Actions)
        });
        switch(cx);
        picker.read_with(cx, |picker, _| assert_eq!(picker.delegate.tab, Tab::Text));
        assert_eq!(
            rows(&picker, cx),
            Vec::<String>::new(),
            "Text tab: no file has the query in it"
        );
        switch(cx);
        picker.read_with(cx, |picker, _| assert_eq!(picker.delegate.tab, Tab::All));
    }

    #[gpui::test]
    async fn test_text_tab_lists_lines_with_the_query(cx: &mut TestAppContext) {
        init_test(cx);
        let (picker, _modal, cx) = open_search(Vec::new(), cx).await;
        picker.update_in(cx, |picker, window, cx| {
            set_tab(picker, Tab::Text, window, cx);
            picker.set_query("area", window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            rows(&picker, cx),
            vec![
                "text square.rs:1 fn square_area(side: f64) -> f64 {",
                "text square.rs:2 side * side // the area of a square",
            ]
        );
        assert_eq!(
            picker.read_with(cx, |picker, _| {
                picker.delegate.text_matches[1].match_range.clone()
            }),
            19..23,
            "the match is found in the line as shown, without its indentation"
        );

        let workspace = picker
            .read_with(cx, |picker, _| picker.delegate.workspace.upgrade())
            .expect("the workspace is open");
        picker.update_in(cx, |picker, window, cx| {
            picker.delegate.set_selected_index(1, window, cx);
            picker.delegate.confirm(false, window, cx);
        });
        cx.run_until_parked();
        let (file_name, position) = workspace.read_with(cx, |workspace, cx| {
            let editor = workspace
                .active_item_as::<Editor>(cx)
                .expect("the file opens in an editor");
            let editor = editor.read(cx);
            let buffer = editor
                .buffer()
                .read(cx)
                .as_singleton()
                .expect("one file is open");
            let file_name = buffer
                .read(cx)
                .file()
                .map(|file| file.file_name(cx).to_string());
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let head = editor.selections.newest_anchor().head();
            (file_name, editor::ToPoint::to_point(&head, &snapshot))
        });
        assert_eq!(file_name.as_deref(), Some("square.rs"));
        assert_eq!(
            (position.row, position.column),
            (1, 23),
            "the cursor is at the match"
        );
    }

    #[gpui::test]
    async fn test_actions_tab_and_all_tab_list_matching_actions(cx: &mut TestAppContext) {
        init_test(cx);
        let (picker, modal, cx) =
            open_search(vec![Box::new(NextTab), Box::new(PreviousTab)], cx).await;

        picker.update_in(cx, |picker, window, cx| {
            picker.set_query("next tab", window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            rows(&picker, cx),
            vec!["action search everywhere: next tab"],
            "the All tab lists matching actions last"
        );

        modal.update_in(cx, |modal, window, cx| {
            for _ in 0..4 {
                modal.next_tab(&NextTab, window, cx);
            }
        });
        picker.update_in(cx, |picker, window, cx| picker.set_query("", window, cx));
        cx.run_until_parked();
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.delegate.tab, Tab::Actions)
        });
        assert_eq!(
            rows(&picker, cx),
            vec![
                "action search everywhere: next tab",
                "action search everywhere: previous tab"
            ],
            "with an empty query the Actions tab lists every action"
        );
    }

    #[gpui::test]
    async fn test_selection_stays_on_its_symbol_as_results_arrive(cx: &mut TestAppContext) {
        init_test(cx);
        let symbols = Arc::new(Mutex::new(vec![
            symbol(
                "Shape",
                lsp::SymbolKind::INTERFACE,
                path!("/dir/shapes.rs"),
                2,
            ),
            symbol(
                "shape_area",
                lsp::SymbolKind::FUNCTION,
                path!("/dir/shapes.rs"),
                9,
            ),
        ]));
        let (picker, modal, cx) = open_search_with_symbols(Vec::new(), symbols.clone(), cx).await;
        modal.update_in(cx, |modal, window, cx| {
            for _ in 0..3 {
                modal.next_tab(&NextTab, window, cx);
            }
        });
        picker.update_in(cx, |picker, window, cx| {
            picker.set_query("shape", window, cx)
        });
        cx.run_until_parked();
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.delegate.tab, Tab::Symbols)
        });
        let index = rows(&picker, cx)
            .iter()
            .position(|row| row == "symbol shape_area")
            .expect("shape_area is listed");
        picker.update_in(cx, |picker, window, cx| {
            picker.delegate.set_selected_index(index, window, cx)
        });

        // The language server's next answer has a symbol that ranks above it.
        symbols.lock().expect("symbols are not poisoned").insert(
            0,
            symbol(
                "shape",
                lsp::SymbolKind::FUNCTION,
                path!("/dir/shapes.rs"),
                12,
            ),
        );
        picker.update_in(cx, |picker, window, cx| picker.refresh(window, cx));
        cx.run_until_parked();
        let rows = rows(&picker, cx);
        let selected_index = picker.read_with(cx, |picker, _| picker.delegate.selected_index);
        assert!(rows.contains(&"symbol shape".to_string()), "{rows:?}");
        assert_eq!(
            rows.get(selected_index).map(String::as_str),
            Some("symbol shape_area"),
            "the selection stays on the symbol it was moved to"
        );
    }

    #[gpui::test]
    async fn test_path_query_matches_symbols_once_named(cx: &mut TestAppContext) {
        init_test(cx);
        let (picker, _modal, cx) = open_search(Vec::new(), cx).await;
        picker.update_in(cx, |picker, window, cx| {
            picker.set_query("shapes::", window, cx)
        });
        cx.run_until_parked();
        assert!(
            rows(&picker, cx)
                .iter()
                .all(|row| !row.starts_with("symbol ")),
            "a path without a name after it matches no symbols"
        );
        picker.update_in(cx, |picker, window, cx| {
            picker.set_query("shapes::area", window, cx)
        });
        cx.run_until_parked();
        assert!(rows(&picker, cx).contains(&"symbol shape_area".to_string()));
    }

    #[gpui::test]
    async fn test_empty_query_does_not_query_symbols(cx: &mut TestAppContext) {
        init_test(cx);
        let (picker, _modal, cx) = open_search(Vec::new(), cx).await;
        picker.update_in(cx, |picker, window, cx| {
            picker.update_matches("shape".to_string(), window, cx)
        });
        cx.run_until_parked();
        picker.update_in(cx, |picker, window, cx| {
            picker.update_matches(String::new(), window, cx)
        });
        cx.run_until_parked();
        assert!(
            rows(&picker, cx).iter().all(|row| row.starts_with("file ")),
            "an empty query lists recent files only"
        );
    }
}
