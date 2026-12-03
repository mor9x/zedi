//! Paste from History: pastes something copied earlier, chosen from what was
//! copied, each with a preview, like JetBrains' Paste from History.

use std::path::PathBuf;
use std::sync::Arc;

use editor::{ClipboardHistory, ClipboardSelection, Editor};
use fuzzy::StringMatchCandidate;
use gpui::{
    AnyElement, App, ClipboardEntry, ClipboardItem, Context, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, Subscription, Task, WeakEntity, Window, actions, rems,
};
use language::Buffer;
use picker::{Picker, PickerDelegate, PreviewLayout, PreviewSource, PreviewUpdate};
use project::Project;
use ui::{ListItem, ListItemSpacing, prelude::*};
use util::ResultExt as _;
use workspace::ModalView;

actions!(
    clipboard_history,
    [
        /// Pastes something copied earlier, chosen from what was copied, like
        /// JetBrains' Paste from History.
        PasteFromHistory,
    ]
);

const WIDTH: f32 = 54.;
const HEIGHT: f32 = 30.;
const PREVIEW_FRACTION: f32 = 0.35;
/// How much of an entry the filter looks at.
const MAX_FILTERED_LEN: usize = 2000;
const MAX_ROW_LEN: usize = 200;

pub fn init(cx: &mut App) {
    cx.observe_new(|editor: &mut Editor, _, cx: &mut Context<Editor>| {
        let handle = cx.entity().downgrade();
        editor
            .register_action(move |_: &PasteFromHistory, window, cx| {
                if let Some(editor) = handle.upgrade() {
                    open(editor, window, cx);
                }
            })
            .detach();
    })
    .detach();
}

fn open(editor: Entity<Editor>, window: &mut Window, cx: &mut App) {
    let (workspace, read_only) = {
        let editor = editor.read(cx);
        (editor.workspace(), editor.read_only(cx))
    };
    let Some(workspace) = workspace.filter(|_| !read_only) else {
        return;
    };
    // What another app copied since comes first, as it's on the clipboard.
    if let Some(item) = cx.read_from_clipboard()
        && item.text().is_some()
        && ClipboardHistory::entries(cx)
            .first()
            .and_then(|latest| latest.text())
            != item.text()
    {
        ClipboardHistory::push(item, cx);
    }
    let items = ClipboardHistory::entries(cx);
    let target = editor.downgrade();
    workspace.update(cx, |workspace, cx| {
        let project = workspace.project().clone();
        workspace.toggle_modal(window, cx, |window, cx| {
            PasteFromHistoryModal::new(target, project, items, window, cx)
        });
    });
}

pub struct PasteFromHistoryModal {
    picker: Entity<Picker<PasteFromHistoryDelegate>>,
    _subscription: Subscription,
}

impl PasteFromHistoryModal {
    fn new(
        target: WeakEntity<Editor>,
        project: Entity<Project>,
        items: Vec<ClipboardItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let entries = items
            .into_iter()
            .filter_map(|item| Entry::new(item, &project, cx))
            .collect();
        let delegate = PasteFromHistoryDelegate::new(target, entries);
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
        let subscription = cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
            cx.emit(DismissEvent);
        });
        Self {
            picker,
            _subscription: subscription,
        }
    }
}

impl ModalView for PasteFromHistoryModal {}

impl EventEmitter<DismissEvent> for PasteFromHistoryModal {}

impl Focusable for PasteFromHistoryModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for PasteFromHistoryModal {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("PasteFromHistory")
            .child(self.picker.clone())
    }
}

/// Something copied, shown by its first line and previewed whole.
struct Entry {
    item: ClipboardItem,
    text: String,
    first_line: SharedString,
    more_lines: usize,
    /// Where it was copied from, when an editor copied it from a file.
    source: Option<SharedString>,
    buffer: Entity<Buffer>,
}

impl Entry {
    fn new(item: ClipboardItem, project: &Entity<Project>, cx: &mut App) -> Option<Self> {
        let text = item.text()?;
        let first_line = text
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .trim();
        let first_line = match first_line.char_indices().nth(MAX_ROW_LEN) {
            Some((end, _)) => format!("{}…", &first_line[..end]),
            None => first_line.to_string(),
        };
        let more_lines = text.trim_end().lines().count().saturating_sub(1);

        let copied_from = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::String(string) => string
                .metadata_json::<Vec<ClipboardSelection>>()?
                .into_iter()
                .next(),
            _ => None,
        });
        let source = copied_from.as_ref().and_then(|selection| {
            let file_name = selection.file_path.as_ref()?.file_name()?.to_string_lossy();
            Some(match &selection.line_range {
                Some(lines) => format!("{file_name}:{}", lines.start() + 1).into(),
                None => file_name.to_string().into(),
            })
        });

        let buffer = cx.new(|cx| Buffer::local(text.clone(), cx));
        if let Some(path) = copied_from.and_then(|selection| selection.file_path) {
            highlight_as(&buffer, path, project, cx);
        }
        Some(Self {
            item,
            text,
            first_line: first_line.into(),
            more_lines,
            source,
            buffer,
        })
    }
}

/// Gives the preview of something copied from `path` the language of that file.
fn highlight_as(buffer: &Entity<Buffer>, path: PathBuf, project: &Entity<Project>, cx: &mut App) {
    let languages = project.read(cx).languages().clone();
    let buffer = buffer.downgrade();
    cx.spawn(async move |cx| {
        let language = languages
            .load_language_for_file_path(&path)
            .await
            .log_err()?;
        buffer
            .update(cx, |buffer, cx| buffer.set_language(Some(language), cx))
            .log_err()
    })
    .detach();
}

struct PasteFromHistoryDelegate {
    target: WeakEntity<Editor>,
    entries: Vec<Entry>,
    candidates: Arc<[StringMatchCandidate]>,
    /// Indices into the entries, in the order shown.
    matches: Vec<usize>,
    selected_index: usize,
}

impl PasteFromHistoryDelegate {
    fn new(target: WeakEntity<Editor>, entries: Vec<Entry>) -> Self {
        let candidates = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let filtered = match entry.text.char_indices().nth(MAX_FILTERED_LEN) {
                    Some((end, _)) => &entry.text[..end],
                    None => &entry.text,
                };
                StringMatchCandidate::new(index, filtered)
            })
            .collect();
        Self {
            target,
            matches: (0..entries.len()).collect(),
            entries,
            candidates,
            selected_index: 0,
        }
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(*self.matches.get(self.selected_index)?)
    }
}

impl PickerDelegate for PasteFromHistoryDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "paste from history"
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
        Some(if self.entries.is_empty() {
            "Nothing copied yet".into()
        } else {
            "No matches".into()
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
                // Keep the latest copies first; fuzzy matching orders by score.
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

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let item = entry.item.clone();
        let target = self.target.clone();
        cx.emit(DismissEvent);
        // Like JetBrains, what's pasted becomes what's on the clipboard.
        window.defer(cx, move |window, cx| {
            ClipboardHistory::push(item.clone(), cx);
            cx.write_to_clipboard(item.clone());
            target
                .update(cx, |editor, cx| editor.paste_item(&item, window, cx))
                .log_err();
        });
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn try_get_preview_data_for_match(&self, _cx: &App) -> Option<PreviewUpdate> {
        Some(PreviewUpdate {
            source: PreviewSource::Buffer(self.selected_entry()?.buffer.clone()),
            match_location: None,
        })
    }

    fn render_header(
        &self,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        Some(
            h_flex()
                .w_full()
                .px(DynamicSpacing::Base08.rems(cx))
                .py(DynamicSpacing::Base04.rems(cx))
                .border_b_1()
                .border_color(cx.theme().colors().border_variant)
                .child(Label::new("Paste from History").weight(FontWeight::SEMIBOLD))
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
        let entry = self.entries.get(*self.matches.get(ix)?)?;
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
                        .child(
                            div().flex_1().min_w_0().child(
                                Label::new(entry.first_line.clone())
                                    .buffer_font(cx)
                                    .single_line()
                                    .truncate(),
                            ),
                        )
                        .when(entry.more_lines > 0, |this| {
                            this.child(
                                Label::new(format!("+{} lines", entry.more_lines))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                        })
                        .when_some(entry.source.clone(), |this, source| {
                            this.child(
                                Label::new(source)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .single_line(),
                            )
                        }),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor::actions::Copy;
    use gpui::{TestAppContext, VisualTestContext};
    use project::{FakeFs, ProjectPath};
    use serde_json::json;
    use settings::SettingsStore;
    use text::Point;
    use util::{path, rel_path::rel_path};
    use workspace::{MultiWorkspace, Workspace};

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

    async fn open_editor(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, Entity<Editor>, &mut VisualTestContext) {
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/dir"), json!({ "main.rs": "one\ntwo\nthree\n" }))
            .await;
        let project = Project::test(fs, [path!("/dir").as_ref()], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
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
                        path: rel_path("main.rs").into(),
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
        cx.run_until_parked();
        (workspace, editor, cx)
    }

    fn copy_row(editor: &Entity<Editor>, row: u32, cx: &mut VisualTestContext) {
        editor.update_in(cx, |editor, window, cx| {
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([Point::new(row, 0)..Point::new(row, 3)])
            });
        });
        cx.dispatch_action(Copy);
    }

    fn listed(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        workspace.read_with(cx, |workspace, cx| {
            let modal = workspace
                .active_modal::<PasteFromHistoryModal>(cx)
                .expect("Paste from History is open");
            let delegate = &modal.read(cx).picker.read(cx).delegate;
            delegate
                .matches
                .iter()
                .map(|&index| {
                    let entry = &delegate.entries[index];
                    match &entry.source {
                        Some(source) => format!("{} ({source})", entry.first_line),
                        None => entry.first_line.to_string(),
                    }
                })
                .collect()
        })
    }

    #[gpui::test]
    async fn test_pastes_an_earlier_copy(cx: &mut TestAppContext) {
        init_test(cx);
        let (workspace, editor, cx) = open_editor(cx).await;
        copy_row(&editor, 0, cx);
        copy_row(&editor, 1, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("from another app".to_string()));

        cx.dispatch_action(PasteFromHistory);
        cx.run_until_parked();
        assert_eq!(
            listed(&workspace, cx),
            ["from another app", "two (main.rs:2)", "one (main.rs:1)"],
            "the latest copy first, including one made in another app"
        );

        editor.update_in(cx, |editor, window, cx| {
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([Point::new(2, 5)..Point::new(2, 5)])
            });
        });
        let modal = workspace
            .read_with(cx, |workspace, cx| {
                workspace.active_modal::<PasteFromHistoryModal>(cx)
            })
            .expect("Paste from History is open");
        modal.update_in(cx, |modal, window, cx| {
            modal.picker.update(cx, |picker, cx| {
                picker.delegate.set_selected_index(2, window, cx);
                picker.delegate.confirm(false, window, cx);
            })
        });
        cx.run_until_parked();

        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "one\ntwo\nthreeone\n"
        );
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("one".to_string()),
            "what's pasted is on the clipboard"
        );
        assert_eq!(
            cx.update(|_, cx| ClipboardHistory::entries(cx))
                .iter()
                .filter_map(|item| item.text())
                .collect::<Vec<_>>(),
            ["one", "from another app", "two"],
            "and first in the history"
        );
    }
}
