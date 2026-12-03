//! Recent Locations: the places last visited, or last changed, each listed with
//! its line of code above a preview, like JetBrains' Recent Locations.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use editor::{Editor, EditorEvent};
use file_icons::FileIcons;
use fuzzy::StringMatchCandidate;
use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, Global, Subscription, Task, WeakEntity, Window, actions, rems,
};
use language::{Buffer, BufferEvent, BufferSnapshot, HighlightId};
use picker::{MatchLocation, Picker, PickerDelegate, PreviewLayout, PreviewUpdate};
use project::{Project, ProjectPath};
use settings::Settings as _;
use text::{Anchor, Bias, Point, ToOffset as _, ToPoint as _};
use ui::{Checkbox, KeyBinding, ListItem, ListItemSpacing, ToggleState, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace, item::ItemSettings};

actions!(
    recent_locations,
    [
        /// Lists the places last visited, each with its line of code, like
        /// JetBrains' Recent Locations. While the list is open, switches it
        /// between all of those places and the changed ones.
        Toggle,
    ]
);

const WIDTH: f32 = 54.;
const HEIGHT: f32 = 34.;
const PREVIEW_FRACTION: f32 = 0.3;
/// Places in a file at most this many rows apart count as one place.
const NEARBY_ROWS: u32 = 2;
const MAX_PLACES: usize = 50;

pub fn init(cx: &mut App) {
    cx.observe_new(|_: &mut Editor, _, cx: &mut Context<Editor>| {
        cx.subscribe_self(|editor, event: &EditorEvent, cx| {
            if let EditorEvent::Edited { .. } = event {
                record_change(editor, cx);
            }
        })
        .detach();
    })
    .detach();
    cx.observe_new(|workspace: &mut Workspace, _, _: &mut Context<Workspace>| {
        workspace.register_action(toggle);
    })
    .detach();
}

/// Where edits were made, most recent last.
#[derive(Default)]
struct ChangedPlaces(VecDeque<ChangedPlace>);

impl Global for ChangedPlaces {}

struct ChangedPlace {
    path: ProjectPath,
    buffer: WeakEntity<Buffer>,
    anchor: Anchor,
    /// The row of the last edit, for when the buffer is gone.
    row: u32,
}

fn record_change(editor: &Editor, cx: &mut App) {
    let head = editor.selections.newest_anchor().head();
    let Some((buffer, anchor)) = editor.buffer().read(cx).text_anchor_for_position(head, cx) else {
        return;
    };
    let Some(path) = project_path(&buffer, cx) else {
        return;
    };
    let snapshot = buffer.read(cx).snapshot();
    let row = anchor.to_point(&snapshot).row;
    let buffer_id = buffer.entity_id();
    let places = &mut cx.default_global::<ChangedPlaces>().0;
    // An edit near an earlier one moves that place instead of adding one.
    places.retain(|place| {
        let place_row = if place.buffer.entity_id() == buffer_id {
            place.anchor.to_point(&snapshot).row
        } else {
            place.row
        };
        place.path != path || place_row.abs_diff(row) > NEARBY_ROWS
    });
    places.push_back(ChangedPlace {
        path,
        buffer: buffer.downgrade(),
        anchor,
        row,
    });
    if places.len() > MAX_PLACES {
        places.pop_front();
    }
}

fn project_path(buffer: &Entity<Buffer>, cx: &App) -> Option<ProjectPath> {
    let file = buffer.read(cx).file()?;
    Some(ProjectPath {
        worktree_id: file.worktree_id(cx),
        path: file.path().clone(),
    })
}

/// A position in a file to list, with the buffer holding it when one is open.
struct Place {
    path: ProjectPath,
    position: Point,
    buffer: Option<Entity<Buffer>>,
}

fn is_near(place: &Place, path: &ProjectPath, row: u32) -> bool {
    place.path == *path && place.position.row.abs_diff(row) <= NEARBY_ROWS
}

/// Where the cursor of the active editor is, which isn't listed: the list is of
/// places to go back to.
fn current_place(workspace: &Workspace, cx: &App) -> Option<(ProjectPath, u32)> {
    let editor = workspace.active_item_as::<Editor>(cx)?;
    let editor = editor.read(cx);
    let head = editor.selections.newest_anchor().head();
    let (buffer, anchor) = editor
        .buffer()
        .read(cx)
        .text_anchor_for_position(head, cx)?;
    let row = anchor.to_point(&buffer.read(cx).snapshot()).row;
    Some((project_path(&buffer, cx)?, row))
}

/// The places left in every pane's navigation history, most recent first.
fn visited_places(
    workspace: &Workspace,
    current: Option<&(ProjectPath, u32)>,
    cx: &App,
) -> Vec<Place> {
    let mut visits = Vec::new();
    for pane in workspace.panes() {
        pane.read(cx)
            .nav_history()
            .for_each_entry(cx, &mut |entry, (path, _)| {
                if let Some(position) = entry
                    .data
                    .as_deref()
                    .and_then(editor::navigation_cursor_position)
                {
                    visits.push((entry.timestamp, path, position));
                }
            });
    }
    visits.sort_by_key(|(timestamp, _, _)| std::cmp::Reverse(*timestamp));
    // Opening a file at a line records its top as a place left, though it was
    // never looked at; it's listed only for files with no other place.
    let has_other_places = |path: &ProjectPath| {
        visits
            .iter()
            .any(|(_, other, position)| other == path && *position != Point::zero())
    };
    let visits = visits
        .iter()
        .filter(|(_, path, position)| *position != Point::zero() || !has_other_places(path))
        .cloned()
        .collect::<Vec<_>>();

    let mut places: Vec<Place> = Vec::new();
    for (_, path, position) in visits {
        let place = Place {
            path,
            position,
            buffer: None,
        };
        let is_current = current.is_some_and(|(path, row)| is_near(&place, path, *row));
        let is_listed = places
            .iter()
            .any(|listed| is_near(listed, &place.path, place.position.row));
        if !is_current && !is_listed && places.len() < MAX_PLACES {
            places.push(place);
        }
    }
    places
}

/// The places edited in this project, most recent first.
fn changed_places(project: &Project, current: Option<&(ProjectPath, u32)>, cx: &App) -> Vec<Place> {
    let Some(changed) = cx.try_global::<ChangedPlaces>() else {
        return Vec::new();
    };
    changed
        .0
        .iter()
        .rev()
        .filter(|changed| {
            project
                .worktree_for_id(changed.path.worktree_id, cx)
                .is_some()
        })
        .map(|changed| {
            let buffer = changed.buffer.upgrade();
            let position = match &buffer {
                Some(buffer) => changed.anchor.to_point(&buffer.read(cx).snapshot()),
                None => Point::new(changed.row, 0),
            };
            Place {
                path: changed.path.clone(),
                position,
                buffer,
            }
        })
        .filter(|place| !current.is_some_and(|(path, row)| is_near(place, path, *row)))
        .collect()
}

/// Opens the buffer of each place that has none at hand, dropping the places
/// whose file can't be opened anymore.
fn load_places(
    project: &Entity<Project>,
    places: Vec<Place>,
    cx: &mut App,
) -> impl Future<Output = Vec<(Place, Entity<Buffer>)>> + use<> {
    let loads = places
        .into_iter()
        .map(|place| {
            let buffer = match &place.buffer {
                Some(buffer) => Task::ready(Ok(buffer.clone())),
                None => project.update(cx, |project, cx| {
                    project.open_buffer(place.path.clone(), cx)
                }),
            };
            async move { buffer.await.log_err().map(|buffer| (place, buffer)) }
        })
        .collect::<Vec<_>>();
    async move {
        futures::future::join_all(loads)
            .await
            .into_iter()
            .flatten()
            .collect()
    }
}

fn toggle(workspace: &mut Workspace, _: &Toggle, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(recent_locations) = workspace.active_modal::<RecentLocations>(cx) {
        recent_locations.update(cx, |recent_locations, cx| {
            recent_locations.toggle_changed_only(window, cx)
        });
        return;
    }
    let project = workspace.project().clone();
    let current = current_place(workspace, cx);
    let visited = visited_places(workspace, current.as_ref(), cx);
    let changed = changed_places(project.read(cx), current.as_ref(), cx);
    let visited = load_places(&project, visited, cx);
    let changed = load_places(&project, changed, cx);
    cx.spawn_in(window, async move |workspace, cx| {
        let visited = visited.await;
        let changed = changed.await;
        let handle = workspace.clone();
        workspace.update_in(cx, |workspace, window, cx| {
            // Pressed again before the files loaded, the list opens once
            // rather than closing as soon as it opens.
            if workspace.active_modal::<RecentLocations>(cx).is_some() {
                return;
            }
            workspace.toggle_modal(window, cx, |window, cx| {
                RecentLocations::new(handle, project, visited, changed, window, cx)
            });
        })
    })
    .detach_and_log_err(cx);
}

pub struct RecentLocations {
    picker: Entity<Picker<RecentLocationsDelegate>>,
    _subscriptions: Vec<Subscription>,
}

impl RecentLocations {
    fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        visited: Vec<(Place, Entity<Buffer>)>,
        changed: Vec<(Place, Entity<Buffer>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let visited = visited
            .into_iter()
            .map(|(place, buffer)| Row::new(place, buffer, cx))
            .collect::<Vec<_>>();
        let changed = changed
            .into_iter()
            .map(|(place, buffer)| Row::new(place, buffer, cx))
            .collect::<Vec<_>>();
        let mut buffers = Vec::<Entity<Buffer>>::new();
        for row in visited.iter().chain(&changed) {
            if !buffers.contains(&row.buffer) {
                buffers.push(row.buffer.clone());
            }
        }

        let delegate = RecentLocationsDelegate::new(workspace, visited, changed);
        let preview = picker_preview::editor_preview(project, window, cx);
        let picker = cx.new(|cx| {
            Picker::uniform_list_with_preview(delegate, preview, window, cx).default_preview_layout(
                PreviewLayout::Below,
                rems(WIDTH),
                rems(HEIGHT),
                PREVIEW_FRACTION,
                window,
                cx,
            )
        });

        let mut subscriptions = vec![cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
            cx.emit(DismissEvent);
        })];
        // Rows of files opened just for this list have no syntax highlights
        // until those files are parsed.
        for buffer in buffers {
            subscriptions.push(cx.subscribe(&buffer, |this, buffer, event, cx| {
                if matches!(event, BufferEvent::Reparsed) {
                    let snapshot = buffer.read(cx).snapshot();
                    this.picker.update(cx, |picker, cx| {
                        picker
                            .delegate
                            .refresh_syntax_highlights(&buffer, &snapshot);
                        cx.notify();
                    });
                }
            }));
        }

        Self {
            picker,
            _subscriptions: subscriptions,
        }
    }

    fn toggle_changed_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker
            .update(cx, |picker, cx| switch_list(picker, window, cx));
    }
}

fn switch_list(
    picker: &mut Picker<RecentLocationsDelegate>,
    window: &mut Window,
    cx: &mut Context<Picker<RecentLocationsDelegate>>,
) {
    picker.delegate.changed_only = !picker.delegate.changed_only;
    picker.delegate.list_rows();
    picker.refresh(window, cx);
}

impl ModalView for RecentLocations {}

impl EventEmitter<DismissEvent> for RecentLocations {}

impl Focusable for RecentLocations {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for RecentLocations {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("RecentLocations")
            .child(self.picker.clone())
    }
}

/// A listed place: its file, its line, and that line's text as it was when the
/// list opened.
struct Row {
    path: ProjectPath,
    buffer: Entity<Buffer>,
    anchor: Anchor,
    line_number: u32,
    text: String,
    syntax_highlights: Vec<(Range<usize>, HighlightId)>,
}

impl Row {
    fn new(place: Place, buffer: Entity<Buffer>, cx: &App) -> Self {
        let snapshot = buffer.read(cx).snapshot();
        let position = snapshot.clip_point(place.position, Bias::Left);
        Self {
            path: place.path,
            anchor: snapshot.anchor_before(position),
            line_number: position.row + 1,
            text: lsp_locations::line_text(&snapshot, position.row)
                .trim_start()
                .to_string(),
            syntax_highlights: lsp_locations::line_syntax_highlights(&snapshot, position.row),
            buffer,
        }
    }
}

struct RecentLocationsDelegate {
    workspace: WeakEntity<Workspace>,
    visited: Vec<Row>,
    changed: Vec<Row>,
    changed_only: bool,
    /// Each listed row's file, with enough of its path to tell apart files of
    /// the same name.
    file_labels: Vec<SharedString>,
    candidates: Arc<[StringMatchCandidate]>,
    /// Indices into the listed rows, in the order shown.
    matches: Vec<usize>,
    selected_index: usize,
}

impl RecentLocationsDelegate {
    fn new(workspace: WeakEntity<Workspace>, visited: Vec<Row>, changed: Vec<Row>) -> Self {
        let mut this = Self {
            workspace,
            visited,
            changed,
            changed_only: false,
            file_labels: Vec::new(),
            candidates: Arc::from([]),
            matches: Vec::new(),
            selected_index: 0,
        };
        this.list_rows();
        this
    }

    fn rows(&self) -> &[Row] {
        if self.changed_only {
            &self.changed
        } else {
            &self.visited
        }
    }

    /// Lists every row of the list being shown, as the query is applied anew.
    fn list_rows(&mut self) {
        let rows = self.rows();
        let file_labels = lsp_locations::disambiguated_file_labels(
            &rows
                .iter()
                .map(|row| row.path.path.as_ref())
                .collect::<Vec<_>>(),
        );
        let candidates = rows
            .iter()
            .zip(&file_labels)
            .enumerate()
            .map(|(index, (row, file_label))| {
                StringMatchCandidate::new(index, &format!("{file_label} {}", row.text))
            })
            .collect();
        self.matches = (0..rows.len()).collect();
        self.file_labels = file_labels;
        self.candidates = candidates;
        self.selected_index = 0;
    }

    fn selected_row(&self) -> Option<&Row> {
        self.rows().get(*self.matches.get(self.selected_index)?)
    }

    fn refresh_syntax_highlights(&mut self, buffer: &Entity<Buffer>, snapshot: &BufferSnapshot) {
        for row in self.visited.iter_mut().chain(&mut self.changed) {
            if row.buffer != *buffer {
                continue;
            }
            // A line edited since the list opened keeps the highlights of the
            // text it shows.
            let row_number = row.anchor.to_point(snapshot).row;
            if lsp_locations::line_text(snapshot, row_number).trim_start() == row.text {
                row.syntax_highlights = lsp_locations::line_syntax_highlights(snapshot, row_number);
            }
        }
    }

    fn open_selected(&mut self, split: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let buffer = row.buffer.clone();
        let anchor = row.anchor;
        let path = row.path.clone();
        let open = workspace.update(cx, |workspace, cx| {
            if split {
                workspace.split_path_preview(path, false, None, window, cx)
            } else {
                workspace.open_path_preview(path, None, true, false, true, window, cx)
            }
        });
        cx.spawn_in(window, async move |_, cx| {
            let item = open.await?;
            if let Some(editor) = item.downcast::<Editor>() {
                editor.update_in(cx, |editor, window, cx| {
                    let position = anchor.to_point(&buffer.read(cx).snapshot());
                    editor.go_to_singleton_buffer_point(position, window, cx);
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
        cx.emit(DismissEvent);
    }
}

impl PickerDelegate for RecentLocationsDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "recent locations"
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(
        &mut self,
        ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = ix;
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Type to filter…".into()
    }

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        Some(if self.changed_only {
            "No recently changed places".into()
        } else {
            "No recently visited places".into()
        })
    }

    fn update_matches(
        &mut self,
        query: String,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let query = query.trim().to_owned();
        let candidates = self.candidates.clone();
        cx.spawn(async move |picker, cx| {
            let matches = if query.is_empty() {
                (0..candidates.len()).collect()
            } else {
                let string_matches = fuzzy::match_strings(
                    &candidates,
                    &query,
                    false,
                    true,
                    candidates.len(),
                    &Default::default(),
                    cx.background_executor().clone(),
                )
                .await;
                let mut indices = string_matches
                    .into_iter()
                    .map(|string_match| string_match.candidate_id)
                    .collect::<Vec<_>>();
                // Keep the most recent places first; fuzzy matching orders by score.
                indices.sort_unstable();
                indices
            };
            picker
                .update(cx, |picker, cx| {
                    picker.delegate.matches = matches;
                    picker.delegate.selected_index = 0;
                    cx.notify();
                })
                .ok();
        })
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.open_selected(secondary, window, cx);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn try_get_preview_data_for_match(&self, cx: &App) -> Option<PreviewUpdate> {
        let row = self.selected_row()?;
        let offset = row.anchor.to_offset(&row.buffer.read(cx).snapshot());
        Some(PreviewUpdate::from_buffer(
            row.buffer.clone(),
            MatchLocation {
                anchor_range: row.anchor..row.anchor,
                range: offset..offset,
            },
        ))
    }

    fn render_header(
        &self,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        let title = if self.changed_only {
            "Recently Changed Locations"
        } else {
            "Recent Locations"
        };
        Some(
            h_flex()
                .w_full()
                .gap_2()
                .px(DynamicSpacing::Base08.rems(cx))
                .py(DynamicSpacing::Base04.rems(cx))
                .border_b_1()
                .border_color(cx.theme().colors().border_variant)
                .child(Label::new(title).weight(FontWeight::SEMIBOLD))
                .child(div().flex_1())
                .child(
                    Checkbox::new("recent-locations-changed-only", self.changed_only.into())
                        .label("Show changed only")
                        .on_click(cx.listener(|picker, _: &ToggleState, window, cx| {
                            switch_list(picker, window, cx)
                        })),
                )
                .child(KeyBinding::for_action(&Toggle, cx))
                .into_any_element(),
        )
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let row_index = *self.matches.get(ix)?;
        let row = self.rows().get(row_index)?;
        let file_label = self.file_labels.get(row_index)?.clone();
        let file_icon = ItemSettings::get_global(cx)
            .file_icons
            .then(|| FileIcons::get_icon(row.path.path.as_std_path(), cx))
            .flatten()
            .map(|icon| {
                Icon::from_path(icon)
                    .color(Color::Muted)
                    .size(IconSize::Small)
            });
        Some(
            ListItem::new(ix)
                .spacing(ListItemSpacing::Sparse)
                .inset(true)
                .toggle_state(selected)
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .children(file_icon)
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_0p5()
                                .child(Label::new(file_label).size(LabelSize::Small))
                                .child(
                                    Label::new(format!(":{}", row.line_number))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(
                            lsp_locations::render_code_line(
                                &row.text,
                                &row.syntax_highlights,
                                0..0,
                                false,
                                cx,
                            ),
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use project::FakeFs;
    use serde_json::json;
    use settings::SettingsStore;
    use util::{path, rel_path::rel_path};
    use workspace::MultiWorkspace;

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let store = SettingsStore::test(cx);
            cx.set_global(store);
            // Saved sizes and layouts stay with each test.
            cx.set_global(db::AppDatabase::test_new());
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            release_channel::init(semver::Version::new(0, 0, 0), cx);
            editor::init(cx);
            init(cx);
        });
    }

    fn numbered_lines(prefix: &str) -> String {
        (0..30)
            .map(|line| format!("let {prefix}{line} = {line};\n"))
            .collect()
    }

    async fn open_workspace(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/dir"),
            json!({
                "a.rs": numbered_lines("a"),
                "b.rs": numbered_lines("b"),
                "c.rs": numbered_lines("c"),
            }),
        )
        .await;
        let project = Project::test(fs, [path!("/dir").as_ref()], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        (workspace, cx)
    }

    async fn open_at(
        workspace: &Entity<Workspace>,
        file: &str,
        row: u32,
        cx: &mut VisualTestContext,
    ) -> Entity<Editor> {
        let worktree_id = workspace.read_with(cx, |workspace, cx| {
            workspace
                .project()
                .read(cx)
                .worktrees(cx)
                .next()
                .expect("the project has a worktree")
                .read(cx)
                .id()
        });
        let editor = workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_path(
                    ProjectPath {
                        worktree_id,
                        path: rel_path(file).into(),
                    },
                    None,
                    true,
                    window,
                    cx,
                )
            })
            .await
            .expect("the file opens")
            .downcast::<Editor>()
            .expect("the file opens in an editor");
        editor.update_in(cx, |editor, window, cx| {
            editor.go_to_singleton_buffer_point(Point::new(row, 0), window, cx);
        });
        cx.run_until_parked();
        editor
    }

    fn toggle_recent_locations(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        workspace.update_in(cx, |workspace, window, cx| {
            toggle(workspace, &Toggle, window, cx)
        });
        cx.run_until_parked();
    }

    fn listed(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        workspace.read_with(cx, |workspace, cx| {
            let recent_locations = workspace
                .active_modal::<RecentLocations>(cx)
                .expect("Recent Locations is open");
            let delegate = &recent_locations.read(cx).picker.read(cx).delegate;
            delegate
                .matches
                .iter()
                .map(|&index| {
                    let row = &delegate.rows()[index];
                    format!(
                        "{}:{} {}",
                        delegate.file_labels[index], row.line_number, row.text
                    )
                })
                .collect()
        })
    }

    #[gpui::test]
    async fn test_lists_visited_places_most_recent_first(cx: &mut TestAppContext) {
        init_test(cx);
        let (workspace, cx) = open_workspace(cx).await;
        open_at(&workspace, "a.rs", 3, cx).await;
        open_at(&workspace, "b.rs", 7, cx).await;
        open_at(&workspace, "c.rs", 0, cx).await;

        toggle_recent_locations(&workspace, cx);
        assert_eq!(
            listed(&workspace, cx),
            ["b.rs:8 let b7 = 7;", "a.rs:4 let a3 = 3;"],
            "the places left, most recent first, without the current one"
        );

        let recent_locations = workspace
            .read_with(cx, |workspace, cx| {
                workspace.active_modal::<RecentLocations>(cx)
            })
            .expect("Recent Locations is open");
        recent_locations.update_in(cx, |recent_locations, window, cx| {
            recent_locations.picker.update(cx, |picker, cx| {
                picker.update_matches("a3".to_string(), window, cx)
            })
        });
        cx.run_until_parked();
        assert_eq!(listed(&workspace, cx), ["a.rs:4 let a3 = 3;"]);

        recent_locations.update_in(cx, |recent_locations, window, cx| {
            recent_locations
                .picker
                .update(cx, |picker, cx| picker.delegate.confirm(false, window, cx))
        });
        cx.run_until_parked();
        let (path, row) = workspace
            .read_with(cx, |workspace, cx| current_place(workspace, cx))
            .expect("an editor is active");
        assert_eq!(
            (path.path.as_unix_str(), row),
            ("a.rs", 3),
            "confirming opens the place"
        );
        assert!(
            workspace
                .read_with(cx, |workspace, cx| workspace
                    .active_modal::<RecentLocations>(cx))
                .is_none()
        );
    }

    #[gpui::test]
    async fn test_lists_changed_places_once_per_area(cx: &mut TestAppContext) {
        init_test(cx);
        let (workspace, cx) = open_workspace(cx).await;
        let b = open_at(&workspace, "b.rs", 2, cx).await;
        b.update_in(cx, |editor, window, cx| {
            editor.handle_input("x", window, cx)
        });
        b.update_in(cx, |editor, window, cx| {
            editor.go_to_singleton_buffer_point(Point::new(3, 0), window, cx);
            editor.handle_input("y", window, cx);
        });
        let a = open_at(&workspace, "a.rs", 5, cx).await;
        a.update_in(cx, |editor, window, cx| {
            editor.handle_input("z", window, cx)
        });
        open_at(&workspace, "c.rs", 0, cx).await;

        toggle_recent_locations(&workspace, cx);
        toggle_recent_locations(&workspace, cx);
        assert_eq!(
            listed(&workspace, cx),
            ["a.rs:6 zlet a5 = 5;", "b.rs:4 ylet b3 = 3;"],
            "pressing the shortcut again lists the changed places, with nearby edits as one"
        );

        toggle_recent_locations(&workspace, cx);
        assert_eq!(
            listed(&workspace, cx),
            ["a.rs:6 zlet a5 = 5;", "b.rs:4 ylet b3 = 3;"],
            "and again lists the visited places, here the same ones"
        );
    }
}
