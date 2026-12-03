use std::any::TypeId;
use std::ops::Range;
use std::sync::Arc;

use collections::HashMap;
use editor::actions::{
    FindAllReferences, GoToDeclaration, GoToDefinition, GoToImplementation, GoToTypeDefinition,
};
use editor::hover_links::{HoverLink, OpenDefinitionLocations};
use editor::{Editor, EditorSettings, GotoDefinitionKind, OpenResultsIn};
use file_icons::FileIcons;
use fuzzy::StringMatchCandidate;
use gpui::{
    Anchor as Corner, AnyElement, App, AppContext, AsyncWindowContext, Context, DismissEvent,
    DispatchPhase, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, HighlightStyle,
    Pixels, StyledText, Subscription, Task, TextStyle, WeakEntity, actions, anchored, point,
    prelude::*, px,
};
use language::{Buffer, BufferEvent, HighlightId, LanguageAwareStyling};
use picker::{ErasedEditor, Picker, PickerDelegate, PreviewLayout};
use project::{Location, LocationLink, Project, ProjectPath};
use settings::{GoToDefinitionFallback, Settings as _};
use text::{Anchor, Point, ToPoint as _};
use theme_settings::ThemeSettings;
use ui::{Divider, FluentBuilder};
use ui::{ListItem, ListItemSpacing, prelude::*};
use util::{ResultExt as _, rel_path::RelPath};
use workspace::item::{Item as _, ItemSettings};
use workspace::notifications::NotificationId;
use workspace::pane::NavigationEntry;
use workspace::{ModalView, Toast, Workspace};

actions!(
    lsp_locations,
    [
        /// Shows the definition of the symbol at the cursor in a popup, without
        /// moving the cursor, like JetBrains' Quick Definition.
        QuickDefinition,
    ]
);

pub fn init(cx: &mut App) {
    cx.observe_new(register).detach();
}

/// Registers handlers for the navigation actions on each full editor. When the
/// action resolves to [`OpenResultsIn::Picker`], we open the filterable picker;
/// otherwise we `cx.propagate()` so the editor's own handler runs and builds a
/// multibuffer.
fn register(editor: &mut Editor, _window: Option<&mut Window>, cx: &mut Context<Editor>) {
    if !editor.mode().is_full() {
        return;
    }
    editor
        .register_action_renderer(|editor, window, _| {
            if editor.lsp_data_enabled() {
                window.on_action(
                    TypeId::of::<OpenDefinitionLocations>(),
                    |action, phase, window, cx| {
                        if phase == DispatchPhase::Bubble {
                            handle_definition_locations(
                                action.downcast_ref().expect("definition action"),
                                window,
                                cx,
                            );
                        }
                    },
                );
            }
        })
        .detach();
    let handle = cx.entity().downgrade();
    editor
        .register_action({
            let handle = handle.clone();
            move |action: &GoToDefinition, window, cx| {
                handle_nav_action(
                    action.open_results_in,
                    LspPickerKind::Definition,
                    &handle,
                    window,
                    cx,
                );
            }
        })
        .detach();
    editor
        .register_action({
            let handle = handle.clone();
            move |action: &GoToDeclaration, window, cx| {
                handle_nav_action(
                    action.open_results_in,
                    LspPickerKind::Declaration,
                    &handle,
                    window,
                    cx,
                );
            }
        })
        .detach();
    editor
        .register_action({
            let handle = handle.clone();
            move |action: &GoToImplementation, window, cx| {
                handle_nav_action(
                    action.open_results_in,
                    LspPickerKind::Implementation,
                    &handle,
                    window,
                    cx,
                );
            }
        })
        .detach();
    editor
        .register_action({
            let handle = handle.clone();
            move |action: &GoToTypeDefinition, window, cx| {
                handle_nav_action(
                    action.open_results_in,
                    LspPickerKind::TypeDefinition,
                    &handle,
                    window,
                    cx,
                );
            }
        })
        .detach();
    editor
        .register_action({
            let handle = handle.clone();
            move |_: &QuickDefinition, window, cx| {
                LspLocationsPicker::open_for_editor(
                    LspPickerKind::QuickDefinition,
                    true,
                    handle.clone(),
                    window,
                    cx,
                );
            }
        })
        .detach();
    editor
        .register_action(move |action: &FindAllReferences, window, cx| {
            handle_nav_action(
                action.open_results_in,
                LspPickerKind::References,
                &handle,
                window,
                cx,
            );
        })
        .detach();
}

/// Either opens the picker for the editor, or propagates the action so the
/// editor's built-in (multibuffer) handler runs. A `None` argument falls back to
/// the `lsp_results_location` setting.
fn handle_nav_action(
    open_results_in: Option<OpenResultsIn>,
    kind: LspPickerKind,
    editor: &WeakEntity<Editor>,
    window: &mut Window,
    cx: &mut App,
) {
    let open_results_in =
        open_results_in.unwrap_or_else(|| EditorSettings::get_global(cx).lsp_results_location);
    let popup = match open_results_in {
        OpenResultsIn::Picker => false,
        OpenResultsIn::Popup => true,
        OpenResultsIn::MultiBuffer | OpenResultsIn::AdjacentPane => {
            cx.propagate();
            return;
        }
    };
    LspLocationsPicker::open_for_editor(kind, popup, editor.clone(), window, cx);
}

fn handle_definition_locations(
    action: &OpenDefinitionLocations,
    window: &mut Window,
    cx: &mut App,
) {
    let action = &action.0;
    let Some(editor) = action.editor.upgrade() else {
        return;
    };
    if !editor.read(cx).lsp_data_enabled()
        || !editor
            .read(cx)
            .buffer()
            .read(cx)
            .snapshot(cx)
            .can_resolve(&action.position)
    {
        return;
    }
    let Some(workspace) = editor.read(cx).workspace() else {
        cx.propagate();
        return;
    };
    let popup = match EditorSettings::get_global(cx).lsp_results_location {
        OpenResultsIn::Picker => false,
        OpenResultsIn::Popup => true,
        OpenResultsIn::MultiBuffer | OpenResultsIn::AdjacentPane => {
            cx.propagate();
            return;
        }
    };
    if action
        .locations
        .iter()
        .any(|location| location.buffer.read(cx).file().is_none())
    {
        cx.propagate();
        return;
    }
    let matches = build_location_matches(&action.locations, cx);
    if matches.len() < 2 {
        cx.propagate();
        return;
    }
    let kind = match action.kind {
        _ if action.references => LspPickerKind::References,
        GotoDefinitionKind::Symbol => LspPickerKind::Definition,
        GotoDefinitionKind::Type => LspPickerKind::TypeDefinition,
        GotoDefinitionKind::Declaration => LspPickerKind::Declaration,
        GotoDefinitionKind::Implementation => LspPickerKind::Implementation,
    };
    // This action only comes from a click (on a symbol or a code lens), so the
    // popup opens at the pointer.
    let presentation = if popup {
        // A code lens' references are to the symbol it sits on.
        let declaration = action
            .references
            .then(|| word_location(&editor, action.position, cx))
            .flatten();
        Presentation::popup(
            kind,
            &editor,
            Some(action.position),
            Some(window.mouse_position()),
            declaration.as_ref(),
            cx,
        )
    } else {
        Presentation::Modal
    };
    workspace.update(cx, |workspace, cx| {
        let project = workspace.project().clone();
        workspace.toggle_modal(window, cx, |window, cx| {
            LspLocationsPicker::new(
                kind,
                matches,
                project,
                action.editor.clone(),
                action.origin.clone(),
                presentation,
                window,
                cx,
            )
        });
    });
}

/// Runs the LSP query for `kind` and returns the raw locations. Returns `None`
/// (and reports any error) when there is nothing to query, so the caller stops
/// without an empty-results toast. Deduplication and dropping fileless results
/// happen later in [`build_location_matches`].
async fn run_picker_query(
    kind: LspPickerKind,
    editor: &WeakEntity<Editor>,
    workspace: &WeakEntity<Workspace>,
    project: &Entity<Project>,
    cx: &mut AsyncWindowContext,
) -> Option<Vec<Location>> {
    let query = editor
        .update(cx, |editor, cx| kind.run_query(editor, project, cx))
        .ok()
        .flatten()?;
    match query.await {
        Ok(locations) => Some(locations),
        Err(error) => {
            log::error!("LSP {kind:?} query failed: {error:#}");
            workspace
                .update(cx, |workspace, cx| workspace.show_error(error, cx))
                .log_err();
            None
        }
    }
}

/// Runs the query for `kind` and builds the displayable, deduped matches.
async fn run_picker_matches(
    kind: LspPickerKind,
    editor: &WeakEntity<Editor>,
    workspace: &WeakEntity<Workspace>,
    project: &Entity<Project>,
    cx: &mut AsyncWindowContext,
) -> Option<Vec<LocationMatch>> {
    let locations = run_picker_query(kind, editor, workspace, project, cx).await?;
    editor
        .update(cx, |_, cx| build_location_matches(&locations, cx))
        .ok()
}

fn show_no_results_toast(
    workspace: &WeakEntity<Workspace>,
    kind: LspPickerKind,
    cx: &mut AsyncWindowContext,
) {
    workspace
        .update(cx, |workspace, cx| {
            struct NoLspResults;
            workspace.show_toast(
                Toast::new(
                    NotificationId::unique::<NoLspResults>(),
                    kind.empty_message(),
                )
                .autohide(),
                cx,
            );
        })
        .log_err();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LspPickerKind {
    References,
    Definition,
    Declaration,
    Implementation,
    TypeDefinition,
    /// The definitions of the symbol, shown in the popup even when there is
    /// just one, rather than jumped to.
    QuickDefinition,
}

impl LspPickerKind {
    fn placeholder(self) -> &'static str {
        match self {
            LspPickerKind::References => "Filter references…",
            LspPickerKind::Definition | LspPickerKind::QuickDefinition => "Filter definitions…",
            LspPickerKind::Declaration => "Filter declarations…",
            LspPickerKind::Implementation => "Filter implementations…",
            LspPickerKind::TypeDefinition => "Filter type definitions…",
        }
    }

    /// Title of the popup presentation, followed by the symbol's name. Usages
    /// are titled with the symbol's kind when it is known instead.
    fn popup_title(self) -> &'static str {
        match self {
            LspPickerKind::References => "Usages of",
            LspPickerKind::Definition | LspPickerKind::Declaration => "Choose Declaration of",
            LspPickerKind::Implementation => "Choose Implementation of",
            LspPickerKind::TypeDefinition => "Choose Type Declaration of",
            LspPickerKind::QuickDefinition => "Definition of",
        }
    }

    fn result_count_label(self, count: usize) -> String {
        match (self, count) {
            (LspPickerKind::References, 1) => "1 usage".to_string(),
            (LspPickerKind::References, _) => format!("{count} usages"),
            (LspPickerKind::QuickDefinition, 1) => String::new(),
            (_, _) => format!("{count} found"),
        }
    }

    /// Message shown when the query produces no results, so the command does not
    /// appear to silently do nothing.
    fn empty_message(self) -> &'static str {
        match self {
            LspPickerKind::References => "No references found",
            LspPickerKind::Definition | LspPickerKind::QuickDefinition => "No definitions found",
            LspPickerKind::Declaration => "No declarations found",
            LspPickerKind::Implementation => "No implementations found",
            LspPickerKind::TypeDefinition => "No type definitions found",
        }
    }

    /// Runs the query for this kind against the active editor, returning the raw
    /// locations to populate the picker.
    fn run_query(
        self,
        editor: &mut Editor,
        project: &Entity<Project>,
        cx: &mut Context<Editor>,
    ) -> Option<Task<anyhow::Result<Vec<Location>>>> {
        match self {
            LspPickerKind::References => editor.find_all_references_locations(project, cx),
            LspPickerKind::Definition | LspPickerKind::QuickDefinition => {
                editor.definition_locations_of_kind(GotoDefinitionKind::Symbol, cx)
            }
            LspPickerKind::Declaration => {
                editor.definition_locations_of_kind(GotoDefinitionKind::Declaration, cx)
            }
            LspPickerKind::Implementation => {
                editor.definition_locations_of_kind(GotoDefinitionKind::Implementation, cx)
            }
            LspPickerKind::TypeDefinition => {
                editor.definition_locations_of_kind(GotoDefinitionKind::Type, cx)
            }
        }
    }
}

/// How [`LspLocationsPicker`] shows its results.
enum Presentation {
    /// The centered modal with a preview ([`OpenResultsIn::Picker`]).
    Modal,
    /// A list with a preview below, opened next to the line the query was made
    /// on, like JetBrains' "Show Usages" ([`OpenResultsIn::Popup`]).
    Popup {
        placement: PopupPlacement,
        header: PopupHeader,
    },
}

/// The line, in window coordinates, the popup opens next to.
struct PopupPlacement {
    /// The popup's left edge, lining its rows up with the symbol.
    left: Pixels,
    line_top: Pixels,
    line_bottom: Pixels,
    /// The symbol the popup is about, to place the popup again where the
    /// editor ends up drawing it.
    editor: WeakEntity<Editor>,
    symbol_position: editor::Anchor,
}

impl PopupPlacement {
    /// Places the popup at the symbol where the editor last drew it, or at
    /// `fallback`, the vertical center of a line, when it was not drawn.
    fn new(
        editor: &Entity<Editor>,
        symbol_position: editor::Anchor,
        fallback: Option<gpui::Point<Pixels>>,
        cx: &App,
    ) -> Self {
        let center = editor
            .read(cx)
            .window_position_of_anchor(symbol_position)
            .or(fallback)
            .unwrap_or_default();
        let mut placement = Self {
            left: px(0.),
            line_top: px(0.),
            line_bottom: px(0.),
            editor: editor.downgrade(),
            symbol_position,
        };
        placement.set_center(center, cx);
        placement
    }

    fn set_center(&mut self, center: gpui::Point<Pixels>, cx: &App) {
        let theme_settings = ThemeSettings::get_global(cx);
        let line_height = theme_settings.buffer_font_size(cx) * theme_settings.line_height();
        self.left = center.x - px(16.);
        self.line_top = center.y - line_height / 2.;
        self.line_bottom = center.y + line_height / 2.;
    }

    /// Moves the placement to where the editor last drew the symbol. Returns
    /// whether it moved.
    fn update(&mut self, cx: &App) -> bool {
        let Some(center) = self.editor.upgrade().and_then(|editor| {
            editor
                .read(cx)
                .window_position_of_anchor(self.symbol_position)
        }) else {
            return false;
        };
        let previous = (self.left, self.line_top);
        self.set_center(center, cx);
        previous != (self.left, self.line_top)
    }

    /// Where to anchor a popup of `size`: below the line, or above it when
    /// there is more room there and not enough below. A resizable picker
    /// reports how far a resize moved its horizontal center, so it is
    /// anchored there.
    fn anchor(
        &self,
        size: gpui::Size<Pixels>,
        chooser: bool,
        viewport: gpui::Size<Pixels>,
    ) -> (gpui::Point<Pixels>, Corner) {
        let space_below = viewport.height - self.line_bottom;
        let below = space_below >= size.height || space_below >= self.line_top;
        let y = if below {
            self.line_bottom + px(2.)
        } else {
            self.line_top - px(2.)
        };
        let left = fit_in_window(self.left, size.width, viewport.width);
        match (chooser, below) {
            (true, true) => (point(left, y), Corner::TopLeft),
            (true, false) => (point(left, y), Corner::BottomLeft),
            (false, true) => (point(left + size.width / 2., y), Corner::TopCenter),
            (false, false) => (point(left + size.width / 2., y), Corner::BottomCenter),
        }
    }
}

/// How close to the window's edges a popup is placed.
const WINDOW_MARGIN: Pixels = px(8.);

/// Moves a popup's `left` edge so the popup, `width` wide, is in the window.
/// The popup is placed there rather than pushed into the window where it is
/// drawn, so it is drawn where it was placed, which resizing it starts from.
fn fit_in_window(left: Pixels, width: Pixels, window_width: Pixels) -> Pixels {
    left.min(window_width - WINDOW_MARGIN - width)
        .max(WINDOW_MARGIN)
}

struct PopupHeader {
    title: SharedString,
    location: Option<SharedString>,
    /// JetBrains' "Choose Implementation" style: centered title, one row per
    /// target and no preview, rather than "Show Usages" with a preview.
    chooser: bool,
}

const CHOOSER_MIN_WIDTH: f32 = 24.;
const CHOOSER_MAX_HEIGHT: f32 = 24.;

/// Wide enough for the chooser's title and its longest row, the way JetBrains
/// sizes its choosers, within the window.
fn chooser_width(delegate: &LspLocationsDelegate, window: &mut Window, cx: &App) -> gpui::Rems {
    let settings = ThemeSettings::get_global(cx);
    let font_size = settings.ui_font_size(cx);
    let text_system = window.text_system();
    let character_width = |font: &gpui::Font| {
        text_system
            .ch_advance(text_system.resolve_font(font), font_size)
            .log_err()
            .unwrap_or(font_size * 0.6)
    };
    let longest_row = delegate
        .all_matches
        .iter()
        .map(|location_match| chooser_row_text(location_match).0.chars().count())
        .max()
        .unwrap_or(0);
    let title = delegate
        .popup_header
        .as_ref()
        .map(|header| {
            format!(
                "{} ({})",
                header.title,
                delegate.kind.result_count_label(delegate.all_matches.len())
            )
        })
        .unwrap_or_default();
    let rows_width = character_width(&settings.buffer_font) * longest_row as f32;
    let title_width = character_width(&settings.ui_font) * title.chars().count() as f32;
    let rem_size = window.rem_size();
    // The rows' icon and gaps, and the list's padding.
    let chrome = rems(4.).to_pixels(rem_size);
    let width = (rows_width.max(title_width) + chrome)
        .max(rems(CHOOSER_MIN_WIDTH).to_pixels(rem_size))
        .min(window.viewport_size().width - px(32.));
    rems(width / rem_size)
}

/// The word at `position` as a location, standing in for the declaration of
/// the symbol there.
fn word_location(editor: &Entity<Editor>, position: editor::Anchor, cx: &App) -> Option<Location> {
    let (buffer, text_anchor) = editor
        .read(cx)
        .buffer()
        .read(cx)
        .text_anchor_for_position(position, cx)?;
    let snapshot = buffer.read(cx).snapshot();
    let (word_range, _) = snapshot.surrounding_word(text_anchor, None);
    let range = snapshot.anchor_before(word_range.start)..snapshot.anchor_after(word_range.end);
    Some(Location { buffer, range })
}

/// The popup's size the first time it opens; afterwards it reopens at the size
/// the user last resized it to. The list above the preview is only as tall as
/// its rows, up to what this height leaves it.
const POPUP_WIDTH: f32 = 50.;
const POPUP_HEIGHT: f32 = 40.;
const POPUP_PREVIEW_FRACTION: f32 = 0.22;
const QUICK_DEFINITION_PREVIEW_FRACTION: f32 = 0.35;

impl Presentation {
    /// Builds the popup presentation for a query about the symbol at
    /// `symbol_position` (the newest cursor when `None`), opened next to it.
    /// `pointer` is where the query was clicked, if it was. `declaration` is
    /// where the symbol is declared, when known, for the title.
    fn popup(
        kind: LspPickerKind,
        editor_entity: &Entity<Editor>,
        symbol_position: Option<editor::Anchor>,
        pointer: Option<gpui::Point<Pixels>>,
        declaration: Option<&Location>,
        cx: &App,
    ) -> Self {
        let editor = editor_entity.read(cx);
        let symbol_position = symbol_position.unwrap_or(editor.selections.newest_anchor().head());
        let placement = PopupPlacement::new(
            editor_entity,
            symbol_position,
            pointer.or_else(|| editor.pixel_position_of_cursor(cx)),
            cx,
        );

        let multi_buffer = editor.buffer().read(cx);
        let snapshot = multi_buffer.snapshot(cx);
        let (word_range, _) = snapshot.surrounding_word(
            editor::ToOffset::to_offset(&symbol_position, &snapshot),
            None,
        );
        let symbol_name = snapshot.text_for_range(word_range).collect::<String>();
        let symbol_name = symbol_name.trim();

        let declared_kind = declaration.and_then(|declaration| declaration_kind(declaration, cx));
        let title = match (kind, declared_kind) {
            (LspPickerKind::References, Some(declared_kind)) => {
                format!("{declared_kind} {symbol_name}")
            }
            _ if symbol_name.is_empty() => kind.popup_title().trim_end_matches(" of").to_string(),
            _ => format!("{} {symbol_name}", kind.popup_title()),
        };
        let location = (kind == LspPickerKind::References)
            .then(|| {
                let declaring_buffer = declaration
                    .map(|declaration| declaration.buffer.clone())
                    .or_else(|| multi_buffer.as_singleton())?;
                let file_name = declaring_buffer.read(cx).file()?.file_name(cx).to_string();
                Some(SharedString::from(format!("(in {file_name})")))
            })
            .flatten();

        Presentation::Popup {
            placement,
            header: PopupHeader {
                title: title.into(),
                location,
                chooser: !matches!(
                    kind,
                    LspPickerKind::References | LspPickerKind::QuickDefinition
                ),
            },
        }
    }
}

/// The kind of the symbol declared at `declaration` ("Trait", "Method", …),
/// read from the declaring file's outline.
fn declaration_kind(declaration: &Location, cx: &App) -> Option<&'static str> {
    let buffer = declaration.buffer.read(cx);
    let snapshot = buffer.snapshot();
    let declared_name = snapshot
        .text_for_range(declaration.range.clone())
        .collect::<String>();
    let mut items = snapshot.symbols_containing(declaration.range.start, None);
    items.sort_by_key(|item| item.depth);
    let is_go = buffer
        .language()
        .is_some_and(|language| language.name().as_ref() == "Go");
    let (innermost, ancestors) = items.split_last()?;
    let innermost_name = innermost
        .name_ranges
        .last()
        .and_then(|range| innermost.text.get(range.clone()));
    if innermost_name != Some(declared_name.trim()) {
        // Locals are not in the outline; the item found is their container.
        let row = declaration.range.start.to_point(&snapshot).row;
        let line = snapshot
            .text_for_range(Point::new(row, 0)..Point::new(row, snapshot.line_len(row)))
            .collect::<String>();
        let line = line.trim_start();
        return (line.starts_with("let ") || line.starts_with("var ") || line.contains(":="))
            .then_some("Variable");
    }
    outline_item_kind(
        &innermost.text,
        ancestors.last().map(|item| item.text.as_ref()),
        is_go,
    )
}

fn outline_item_kind(text: &str, parent: Option<&str>, is_go: bool) -> Option<&'static str> {
    let in_type_body = parent.is_some_and(|parent| {
        let parent = parent.trim_start();
        parent.starts_with("impl")
            || parent.contains("trait ")
            || parent.contains("interface ")
            || parent.contains("class ")
    });
    let mut tokens = text.split_whitespace().peekable();
    while let Some(token) = tokens.next() {
        let kind = match token {
            "trait" => "Trait",
            "struct" => "Struct",
            "enum" => "Enum",
            "union" => "Union",
            "interface" => "Interface",
            "class" => "Class",
            "fn" | "func" | "function" | "def" => {
                let is_method = in_type_body
                    || (token == "func" && tokens.peek().is_some_and(|next| next.starts_with('(')));
                if is_method { "Method" } else { "Function" }
            }
            // A modifier of a class's member, like TypeScript's `static foo()`.
            "static" if in_type_body => continue,
            "type" => match tokens.nth(1) {
                Some("struct") => "Struct",
                Some("interface") => "Interface",
                _ if is_go => "Type",
                _ => "Type alias",
            },
            "const"
                if tokens
                    .peek()
                    .is_some_and(|next| *next == "fn" || *next == "unsafe") =>
            {
                continue;
            }
            "const" => "Constant",
            "static" => "Static",
            "mod" | "module" | "package" | "namespace" => "Module",
            "macro_rules!" => "Macro",
            "impl" => "Impl",
            "let" | "var" => "Variable",
            _ => continue,
        };
        return Some(kind);
    }
    // Members are listed without a keyword.
    let parent = parent?;
    if parent.contains("struct ") || parent.contains("union ") {
        Some("Field")
    } else if parent.contains("enum ") {
        Some("Variant")
    } else {
        None
    }
}

pub struct LspLocationsPicker {
    picker: Entity<Picker<LspLocationsDelegate>>,
    popup_placement: Option<PopupPlacement>,
    popup_anchor: Option<(gpui::Point<Pixels>, Corner)>,
    /// Whether the popup was placed for the size it was drawn at; it stays
    /// hidden until then, rather than showing at a guess and then moving.
    popup_placed: bool,
    chooser: bool,
    _subscriptions: Vec<Subscription>,
}

impl LspLocationsPicker {
    fn open_for_editor(
        kind: LspPickerKind,
        popup: bool,
        editor: WeakEntity<Editor>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(editor) = editor.upgrade() else {
            return;
        };
        let Some(workspace) = editor.read(cx).workspace() else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            Self::open(kind, popup, editor, workspace, window, cx);
        });
    }

    /// Opens the picker for `kind`: runs a fresh LSP query and shows the
    /// results. An empty definitions query falls back to references when the
    /// `go_to_definition_fallback` setting calls for it, matching
    /// [`Editor::go_to_definition`].
    fn open(
        kind: LspPickerKind,
        popup: bool,
        editor: Entity<Editor>,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let project = workspace.project().clone();
        let fallback = EditorSettings::get_global(cx).go_to_definition_fallback;
        let editor = editor.downgrade();
        cx.spawn_in(window, async move |workspace, cx| {
            // The kind the user invoked, kept for user-facing messages even if
            // the query below falls back to references.
            let invoked_kind = kind;
            let mut kind = kind;
            // The popup's title names the symbol's kind and declaring file.
            let declaration_query = (popup && kind == LspPickerKind::References)
                .then(|| {
                    editor
                        .update(cx, |editor, cx| {
                            editor.definition_locations_of_kind(GotoDefinitionKind::Symbol, cx)
                        })
                        .ok()
                        .flatten()
                })
                .flatten();

            // Count on the built matches (not raw locations): they are deduped by
            // range and exclude fileless results, so a single distinct result
            // jumps directly and a fileless-only result reports "no results"
            // instead of opening a blank picker.
            let Some(mut matches) =
                run_picker_matches(kind, &editor, &workspace, &project, cx).await
            else {
                return;
            };

            if matches.is_empty()
                && kind == LspPickerKind::Definition
                && fallback == GoToDefinitionFallback::FindAllReferences
            {
                kind = LspPickerKind::References;
                let Some(references) =
                    run_picker_matches(kind, &editor, &workspace, &project, cx).await
                else {
                    return;
                };
                matches = references;
            }

            if matches.is_empty() {
                show_no_results_toast(&workspace, invoked_kind, cx);
                return;
            }

            if matches.len() == 1 && kind != LspPickerKind::QuickDefinition {
                if let Some(location_match) = matches.into_iter().next() {
                    let location = Location {
                        buffer: location_match.buffer,
                        range: location_match.anchor_range,
                    };
                    if let Ok(task) = editor.update_in(cx, |editor, window, cx| {
                        editor.open_location(location, false, window, cx)
                    }) {
                        task.await.log_err();
                    }
                }
                return;
            }

            let declaration = match declaration_query {
                Some(query) => query
                    .await
                    .log_err()
                    .and_then(|locations| locations.into_iter().next()),
                None => None,
            };
            workspace
                .update_in(cx, |workspace, window, cx| {
                    let presentation = match editor.upgrade() {
                        Some(editor) if popup => {
                            Presentation::popup(kind, &editor, None, None, declaration.as_ref(), cx)
                        }
                        _ => Presentation::Modal,
                    };
                    workspace.toggle_modal(window, cx, |window, cx| {
                        Self::new(
                            kind,
                            matches,
                            project,
                            editor,
                            None,
                            presentation,
                            window,
                            cx,
                        )
                    });
                })
                .log_err();
        })
        .detach();
    }

    fn new(
        kind: LspPickerKind,
        matches: Vec<LocationMatch>,
        project: Entity<Project>,
        editor: WeakEntity<Editor>,
        origin: Option<NavigationEntry>,
        presentation: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (placement, popup_header) = match presentation {
            Presentation::Modal => (None, None),
            Presentation::Popup { placement, header } => (Some(placement), Some(header)),
        };
        let is_popup = popup_header.is_some();
        let chooser = popup_header.as_ref().is_some_and(|header| header.chooser);
        let delegate =
            LspLocationsDelegate::new(kind, matches, project.clone(), editor, origin, popup_header);
        let picker = if chooser {
            let width = chooser_width(&delegate, window, cx);
            cx.new(|cx| {
                Picker::list(delegate, window, cx)
                    .popover()
                    .initial_width(width)
                    .max_height(rems(CHOOSER_MAX_HEIGHT))
            })
        } else {
            let quick_definition = kind == LspPickerKind::QuickDefinition;
            let preview = if quick_definition {
                picker_preview::popover_definition_preview(project, window, cx)
            } else if is_popup {
                picker_preview::popover_editor_preview(project, window, cx)
            } else {
                picker_preview::editor_preview(project, window, cx)
            };
            // A quick definition is mostly its preview.
            let preview_fraction = if quick_definition {
                QUICK_DEFINITION_PREVIEW_FRACTION
            } else {
                POPUP_PREVIEW_FRACTION
            };
            cx.new(|cx| {
                let picker = Picker::list_with_preview(delegate, preview, window, cx);
                if is_popup {
                    picker
                        .default_preview_layout(
                            PreviewLayout::Below,
                            rems(POPUP_WIDTH),
                            rems(POPUP_HEIGHT),
                            preview_fraction,
                            window,
                            cx,
                        )
                        .fit_results_to_content()
                        .positioned_by_owner()
                } else {
                    picker
                }
            })
        };
        let popup_anchor = placement.as_ref().map(|placement| {
            placement.anchor(
                picker.read(cx).rendered_size(window),
                chooser,
                window.viewport_size(),
            )
        });
        if placement.is_some() {
            // The click that opened the popup may scroll the editor in the next
            // frame, to keep the cursor away from its edges, and the popup's
            // list is only as tall as its rows once it is drawn; after that
            // frame, place the popup for both.
            cx.on_next_frame(window, |_, window, cx| {
                cx.on_next_frame(window, |this, window, cx| {
                    this.update_popup_anchor(window, cx)
                });
            });
        }

        let mut subscriptions = vec![cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
            cx.emit(DismissEvent);
        })];
        // Rows of files opened just for this query have no syntax highlights
        // until those files are parsed.
        let mut buffers = Vec::<Entity<Buffer>>::new();
        for location_match in &picker.read(cx).delegate.all_matches {
            if !buffers.contains(&location_match.buffer) {
                buffers.push(location_match.buffer.clone());
            }
        }
        for buffer in buffers {
            subscriptions.push(cx.subscribe(&buffer, |this, buffer, event, cx| {
                if matches!(event, BufferEvent::Reparsed) {
                    this.picker.update(cx, |picker, cx| {
                        picker.delegate.update_syntax_highlights(&buffer, cx);
                        cx.notify();
                    });
                }
            }));
        }

        let mut this = Self {
            picker,
            popup_placement: placement,
            popup_anchor: None,
            popup_placed: false,
            chooser,
            _subscriptions: subscriptions,
        };
        if let Some(anchor) = popup_anchor {
            this.set_popup_anchor(anchor, cx);
        }
        this
    }

    fn update_popup_anchor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(placement) = self.popup_placement.as_mut() else {
            return;
        };
        placement.update(cx);
        let anchor = placement.anchor(
            self.picker.read(cx).rendered_size(window),
            self.chooser,
            window.viewport_size(),
        );
        self.set_popup_anchor(anchor, cx);
        self.popup_placed = true;
        cx.notify();
    }

    fn set_popup_anchor(&mut self, anchor: (gpui::Point<Pixels>, Corner), cx: &mut Context<Self>) {
        self.popup_anchor = Some(anchor);
        // A popup above the line is anchored by its bottom edge, so it grows
        // upwards, from its top edge.
        let pinned_to_bottom = matches!(anchor.1, Corner::BottomLeft | Corner::BottomCenter);
        self.picker.update(cx, |picker, cx| {
            picker.set_pinned_to_bottom(pinned_to_bottom, cx)
        });
    }
}

impl ModalView for LspLocationsPicker {}

impl EventEmitter<DismissEvent> for LspLocationsPicker {}

impl Focusable for LspLocationsPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for LspLocationsPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.popup_anchor {
            Some((anchor, corner)) => {
                // Resizing the popup moves its center by this much, keeping the
                // edges that aren't dragged in place.
                let shift = self.picker.read(cx).horizontal_shift(window);
                anchored()
                    .anchor(corner)
                    .position(anchor + point(shift, px(0.)))
                    .snap_to_window_with_margin(WINDOW_MARGIN)
                    // An anchored element takes up no space in the modal layer,
                    // which dismisses the modal on any click outside the space
                    // its modal takes up, so the popup claims its clicks itself.
                    .child(
                        div()
                            .occlude()
                            .when(!self.popup_placed, |this| this.invisible())
                            .child(self.picker.clone()),
                    )
                    .into_any_element()
            }
            None => v_flex().child(self.picker.clone()).into_any_element(),
        }
    }
}

struct LocationMatch {
    path: ProjectPath,
    buffer: Entity<Buffer>,
    anchor_range: Range<Anchor>,
    range: Range<usize>,
    display_text: String,
    syntax_highlights: Vec<(Range<usize>, HighlightId)>,
    match_range: Range<usize>,
    line_number: u32,
}

/// A row in the grouped display list: a non-selectable file header, a match, or
/// a separator between file groups. `selected_index` indexes into this list.
enum Entry {
    Header(ProjectPath),
    Match(usize),
    Separator,
}

struct LspLocationsDelegate {
    kind: LspPickerKind,
    project: Entity<Project>,
    editor: WeakEntity<Editor>,
    origin: Option<NavigationEntry>,
    all_matches: Vec<LocationMatch>,
    candidates: Arc<[StringMatchCandidate]>,
    matches: Vec<usize>,
    entries: Vec<Entry>,
    selected_index: usize,
    max_line_number: u32,
    /// Set for [`Presentation::Popup`], which lists one flat row per result.
    popup_header: Option<PopupHeader>,
    /// Popup only: each match's file, with enough of its path to tell apart
    /// files of the same name.
    file_labels: Vec<SharedString>,
    max_file_name_len: usize,
}

impl LspLocationsDelegate {
    fn new(
        kind: LspPickerKind,
        all_matches: Vec<LocationMatch>,
        project: Entity<Project>,
        editor: WeakEntity<Editor>,
        origin: Option<NavigationEntry>,
        popup_header: Option<PopupHeader>,
    ) -> Self {
        // Match against the line text and the file path, mirroring the fuzzy
        // matching every other Zed picker uses.
        let candidates = all_matches
            .iter()
            .enumerate()
            .map(|(index, location_match)| {
                StringMatchCandidate::new(
                    index,
                    &format!(
                        "{} {}",
                        location_match.display_text,
                        location_match.path.path.as_unix_str()
                    ),
                )
            })
            .collect();
        let matches = (0..all_matches.len()).collect();
        let file_labels = if popup_header.is_some() {
            disambiguated_file_labels(
                &all_matches
                    .iter()
                    .map(|location_match| location_match.path.path.as_ref())
                    .collect::<Vec<_>>(),
            )
        } else {
            Vec::new()
        };
        let mut this = Self {
            kind,
            project,
            editor,
            origin,
            all_matches,
            candidates,
            matches,
            entries: Vec::new(),
            selected_index: 0,
            max_line_number: 0,
            popup_header,
            file_labels,
            max_file_name_len: 0,
        };
        this.rebuild_entries();
        this
    }

    /// Rebuilds the grouped [`Self::entries`] from the filtered [`Self::matches`]:
    /// one header per file, its matches, and a separator before every group
    /// after the first. Selection snaps to the first selectable row.
    fn rebuild_entries(&mut self) {
        let mut entries = Vec::with_capacity(self.matches.len());
        let mut last_path: Option<&ProjectPath> = None;
        let mut max_line_number = 0;
        let mut max_file_name_len = 0;
        for &match_index in &self.matches {
            let location_match = &self.all_matches[match_index];
            if self.popup_header.is_some() {
                let file_label_len = self
                    .file_labels
                    .get(match_index)
                    .map_or(0, |label| label.chars().count());
                max_file_name_len = max_file_name_len.max(file_label_len);
            } else if last_path != Some(&location_match.path) {
                if last_path.is_some() {
                    entries.push(Entry::Separator);
                }
                entries.push(Entry::Header(location_match.path.clone()));
                last_path = Some(&location_match.path);
            }
            max_line_number = max_line_number.max(location_match.line_number);
            entries.push(Entry::Match(match_index));
        }
        self.entries = entries;
        self.max_line_number = max_line_number;
        self.max_file_name_len = max_file_name_len;
        self.selected_index = self.first_selectable_index().unwrap_or(0);
    }

    fn first_selectable_index(&self) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| matches!(entry, Entry::Match(_)))
    }

    fn selected_location_match(&self) -> Option<&LocationMatch> {
        match self.entries.get(self.selected_index)? {
            Entry::Match(match_index) => self.all_matches.get(*match_index),
            Entry::Header(_) | Entry::Separator => None,
        }
    }

    fn open_selected(&mut self, split: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(location_match) = self.selected_location_match() else {
            return;
        };
        let location = Location {
            buffer: location_match.buffer.clone(),
            range: location_match.anchor_range.clone(),
        };
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        editor
            .update(cx, |editor, cx| {
                if let Some(origin) = self.origin.take() {
                    editor.navigate_to_hover_links(
                        None,
                        vec![HoverLink::Text(LocationLink {
                            origin: None,
                            target: location,
                        })],
                        Some(origin),
                        split,
                        window,
                        cx,
                    )
                } else {
                    editor.open_location(location, split, window, cx)
                }
            })
            .detach_and_log_err(cx);
        cx.emit(DismissEvent);
    }
}

fn build_location_matches(locations: &[Location], cx: &App) -> Vec<LocationMatch> {
    use gpui::EntityId;
    let mut snapshots: HashMap<EntityId, language::BufferSnapshot> = HashMap::default();
    let mut matches = Vec::with_capacity(locations.len());

    for location in locations {
        let snapshot = snapshots
            .entry(location.buffer.entity_id())
            .or_insert_with(|| location.buffer.read(cx).snapshot());

        let Some(file) = snapshot.file() else {
            continue;
        };
        let path = ProjectPath {
            worktree_id: file.worktree_id(cx),
            path: file.path().clone(),
        };

        let mut anchor_range = location.range.clone();
        let mut start_offset: usize = snapshot.summary_for_anchor(&location.range.start);
        let end_offset: usize = snapshot.summary_for_anchor(&location.range.end);
        let mut row = snapshot.offset_to_point(start_offset).row;
        // A server may report an item's whole range, which starts at the
        // comments and attributes above it; show and open its first line of
        // code instead.
        let end_row = snapshot.offset_to_point(end_offset).row;
        let first_row = row;
        while row < end_row && is_preamble_line(snapshot, row) {
            row += 1;
        }
        if row != first_row {
            let line = line_text(snapshot, row);
            let indent = line.len() - line.trim_start().len();
            start_offset = snapshot.point_to_offset(Point::new(row, indent as u32));
            anchor_range.start = snapshot.anchor_after(start_offset);
        }
        let line_end = snapshot.point_to_offset(Point::new(row, snapshot.line_len(row)));

        // The row shows the line with leading indentation trimmed. Offsets below
        // are relative to that displayed text.
        let display_text = line_text(snapshot, row).trim_start().to_string();
        let visible_start = line_end.saturating_sub(display_text.len());
        let visible_end = line_end;

        // Precompute syntax highlights for the displayed text so rendering a row
        // never re-snapshots the buffer or re-runs highlighting.
        let syntax_highlights = line_syntax_highlights(snapshot, row);

        // The match span, clamped into the displayed text. `clamp` bounds each
        // endpoint to the line; `min`/`max` then keep the range well-ordered even
        // for a malformed/inverted LSP range (clamping alone preserves bounds but
        // not `start <= end`).
        let clamped_start = start_offset.clamp(visible_start, visible_end) - visible_start;
        let clamped_end = end_offset.clamp(visible_start, visible_end) - visible_start;
        let match_range = clamped_start.min(clamped_end)..clamped_start.max(clamped_end);

        matches.push(LocationMatch {
            path,
            buffer: location.buffer.clone(),
            anchor_range,
            range: start_offset..end_offset,
            display_text,
            syntax_highlights,
            match_range,
            line_number: row + 1,
        });
    }

    // Group by file and order by position so the grouped display list is stable,
    // then drop exact-duplicate ranges a server may report more than once.
    matches.sort_by(|a, b| a.path.cmp(&b.path).then(a.range.start.cmp(&b.range.start)));
    matches.dedup_by(|a, b| a.path == b.path && a.range == b.range);
    matches
}

/// The text of line `row`, without its newline.
pub fn line_text(snapshot: &language::BufferSnapshot, row: u32) -> String {
    snapshot
        .text_for_range(Point::new(row, 0)..Point::new(row, snapshot.line_len(row)))
        .collect()
}

/// Whether line `row` is blank or starts with a comment, attribute or
/// annotation: what a server may include of the lines above an item when
/// reporting its range. This goes by the syntax tree, not the text, as code
/// can start like a comment does (C's `*out = 0;`, Lua's `--`).
fn is_preamble_line(snapshot: &language::BufferSnapshot, row: u32) -> bool {
    let line = line_text(snapshot, row);
    let code = line.trim_start();
    if code.is_empty() {
        return true;
    }
    let start = snapshot.point_to_offset(Point::new(row, (line.len() - code.len()) as u32));
    let Some(layer) = snapshot.syntax_layer_at(start) else {
        return false;
    };
    let is_preamble = |kind: &str| {
        kind.contains("comment")
            || kind.starts_with("attribute")
            || kind.ends_with("attribute_item")
            || kind.ends_with("annotation")
            || kind == "decorator"
    };
    let mut node = layer.node().descendant_for_byte_range(start, start + 1);
    // A comment can start on an earlier line; anything else the line starts
    // with starts where its code does.
    if node.is_some_and(|node| is_preamble(node.kind())) {
        return true;
    }
    while let Some(current) = node.filter(|node| node.start_byte() == start) {
        if is_preamble(current.kind()) {
            return true;
        }
        node = current.parent();
    }
    false
}

/// The syntax highlights of line `row` with its indentation trimmed, relative
/// to the trimmed text.
pub fn line_syntax_highlights(
    snapshot: &language::BufferSnapshot,
    row: u32,
) -> Vec<(Range<usize>, HighlightId)> {
    let line = line_text(snapshot, row);
    let line_end = snapshot.point_to_offset(Point::new(row, snapshot.line_len(row)));
    let visible_start = line_end - line.trim_start().len();
    let mut syntax_highlights = Vec::new();
    let mut offset = 0;
    for chunk in snapshot.chunks(
        visible_start..line_end,
        LanguageAwareStyling {
            tree_sitter: true,
            diagnostics: false,
        },
    ) {
        let chunk_len = chunk.text.len();
        if let Some(id) = chunk.syntax_highlight_id {
            syntax_highlights.push((offset..offset + chunk_len, id));
        }
        offset += chunk_len;
    }
    syntax_highlights
}

impl PickerDelegate for LspLocationsDelegate {
    type ListItem = AnyElement;

    fn name() -> &'static str {
        "lsp locations picker"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> std::sync::Arc<str> {
        if self.popup_header.is_some() {
            "Type to filter…".into()
        } else {
            self.kind.placeholder().into()
        }
    }

    fn render_editor(
        &self,
        editor: &Arc<dyn ErasedEditor>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Div> {
        let header = self.render_popup_title(cx)?;
        // Like JetBrains' speed search, the filter only shows once you type.
        // The editor stays in the tree, collapsed, so it keeps the focus.
        let filtering = !editor.text(cx).is_empty();
        Some(
            v_flex()
                .child(header)
                .child(
                    h_flex()
                        .map(|this| if filtering { this.h_8() } else { this.h_0() })
                        .px(DynamicSpacing::Base08.rems(cx))
                        .flex_none()
                        .overflow_hidden()
                        .child(div().flex_1().child(editor.render(window, cx))),
                )
                .when(filtering, |this| this.child(Divider::horizontal())),
        )
    }

    fn render_footer(
        &self,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        if self.popup_header.as_ref()?.chooser {
            return None;
        }
        let location_match = self.selected_location_match()?;
        let path_style = self.project.read(cx).path_style(cx);
        let location = format!(
            "{}:{}",
            location_match.path.path.display(path_style),
            location_match.line_number
        );
        Some(
            h_flex()
                .w_full()
                .min_w_0()
                .px(DynamicSpacing::Base08.rems(cx))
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

    fn match_count(&self) -> usize {
        self.entries.len()
    }

    fn can_select(&self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> bool {
        matches!(self.entries.get(ix), Some(Entry::Match(_)))
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn select_on_hover(&self) -> bool {
        false
    }

    fn confirm_on_double_click(&self) -> bool {
        self.popup_header
            .as_ref()
            .is_some_and(|header| !header.chooser)
    }

    fn persistence_name(&self) -> &'static str {
        if self.kind == LspPickerKind::QuickDefinition {
            "quick definition popup"
        } else if self.popup_header.is_some() {
            "lsp locations popup"
        } else {
            Self::name()
        }
    }

    fn set_selected_index(
        &mut self,
        ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = ix;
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
                // Restore the file-grouped, positional order (fuzzy returns by score).
                indices.sort_unstable();
                indices
            };
            picker
                .update(cx, |picker, cx| {
                    picker.delegate.matches = matches;
                    picker.delegate.rebuild_entries();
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

    fn try_get_preview_data_for_match(&self, _cx: &App) -> Option<picker::PreviewUpdate> {
        let location_match = self.selected_location_match()?;
        Some(picker::PreviewUpdate::from_buffer(
            location_match.buffer.clone(),
            picker::MatchLocation {
                anchor_range: location_match.anchor_range.clone(),
                range: location_match.range.clone(),
            },
        ))
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        match self.entries.get(ix)? {
            Entry::Separator => Some(
                div()
                    .py(DynamicSpacing::Base04.rems(cx))
                    .child(Divider::horizontal())
                    .into_any_element(),
            ),
            Entry::Header(path) => {
                let path_style = self.project.read(cx).path_style(cx);
                let file_name = path
                    .path
                    .file_name()
                    .map(|name| name.to_string())
                    .unwrap_or_default();
                let directory = path
                    .path
                    .parent()
                    .map(|parent| parent.display(path_style))
                    .map(SharedString::new)
                    .unwrap_or_default();
                let file_icon = ItemSettings::get_global(cx)
                    .file_icons
                    .then(|| FileIcons::get_icon(path.path.as_std_path(), cx))
                    .flatten()
                    .map(|icon| {
                        Icon::from_path(icon)
                            .color(Color::Muted)
                            .size(IconSize::Small)
                    });
                Some(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .px(DynamicSpacing::Base06.rems(cx))
                        .py_1()
                        .gap_1p5()
                        .children(file_icon)
                        .child(
                            h_flex()
                                .gap_1()
                                .child(Label::new(file_name).size(LabelSize::Small))
                                .when(!directory.is_empty(), |this| {
                                    this.child(
                                        Label::new(directory)
                                            .size(LabelSize::Small)
                                            .color(Color::Muted)
                                            .truncate_start(),
                                    )
                                }),
                        )
                        .into_any_element(),
                )
            }
            Entry::Match(match_index)
                if self
                    .popup_header
                    .as_ref()
                    .is_some_and(|header| header.chooser) =>
            {
                let location_match = self.all_matches.get(*match_index)?;
                Some(render_chooser_row(ix, selected, location_match, cx))
            }
            Entry::Match(match_index) if self.popup_header.is_some() => {
                let location_match = self.all_matches.get(*match_index)?;
                Some(self.render_popup_row(ix, selected, *match_index, location_match, cx))
            }
            Entry::Match(match_index) => {
                let location_match = self.all_matches.get(*match_index)?;
                Some(
                    ListItem::new(ix)
                        .spacing(ListItemSpacing::Sparse)
                        .inset(true)
                        .toggle_state(selected)
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_2p5()
                                .text_sm()
                                .child(
                                    h_flex()
                                        .w(rems(
                                            (self.max_line_number.max(1).ilog10() + 1) as f32 * 0.5,
                                        ))
                                        .justify_end()
                                        .child(
                                            Label::new(location_match.line_number.to_string())
                                                .color(Color::Custom(
                                                    cx.theme().colors().text_muted.opacity(0.5),
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(render_matched_line(location_match, false, cx)),
                                ),
                        )
                        .into_any_element(),
                )
            }
        }
    }
}

impl LspLocationsDelegate {
    fn update_syntax_highlights(&mut self, buffer: &Entity<Buffer>, cx: &App) {
        let snapshot = buffer.read(cx).snapshot();
        for location_match in &mut self.all_matches {
            if location_match.buffer != *buffer {
                continue;
            }
            // The row keeps the text it had when the query ran, so a line
            // edited since (say, by a formatter) keeps highlights that fit it.
            let row = location_match.anchor_range.start.to_point(&snapshot).row;
            if line_text(&snapshot, row).trim_start() == location_match.display_text {
                location_match.syntax_highlights = line_syntax_highlights(&snapshot, row);
            }
        }
    }

    fn render_popup_title(&self, cx: &App) -> Option<Div> {
        let header = self.popup_header.as_ref()?;
        if header.chooser {
            return Some(
                h_flex()
                    .w_full()
                    .justify_center()
                    .px(DynamicSpacing::Base08.rems(cx))
                    .py(DynamicSpacing::Base04.rems(cx))
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        Label::new(format!(
                            "{} ({})",
                            header.title,
                            self.kind.result_count_label(self.all_matches.len())
                        ))
                        .weight(FontWeight::SEMIBOLD)
                        .single_line()
                        .truncate(),
                    ),
            );
        }
        Some(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .px(DynamicSpacing::Base08.rems(cx))
                .py(DynamicSpacing::Base04.rems(cx))
                .border_b_1()
                .border_color(cx.theme().colors().border_variant)
                .child(
                    Label::new(header.title.clone())
                        .weight(FontWeight::SEMIBOLD)
                        .single_line(),
                )
                .when_some(header.location.clone(), |this, location| {
                    this.child(
                        Label::new(location)
                            .color(Color::Muted)
                            .single_line()
                            .truncate_start(),
                    )
                })
                .child(div().flex_1())
                .child(
                    Label::new(self.kind.result_count_label(self.all_matches.len()))
                        .color(Color::Muted)
                        .size(LabelSize::Small),
                ),
        )
    }

    /// A row of the popup: file icon, file name, line number and the line
    /// itself, with the file and line columns aligned across rows.
    fn render_popup_row(
        &self,
        ix: usize,
        selected: bool,
        match_index: usize,
        location_match: &LocationMatch,
        cx: &App,
    ) -> AnyElement {
        let path = &location_match.path.path;
        let file_name = self
            .file_labels
            .get(match_index)
            .cloned()
            .unwrap_or_else(|| path.file_name().unwrap_or_default().to_string().into());
        let file_icon = ItemSettings::get_global(cx)
            .file_icons
            .then(|| FileIcons::get_icon(path.as_std_path(), cx))
            .flatten()
            .map(|icon| {
                Icon::from_path(icon)
                    .color(Color::Muted)
                    .size(IconSize::Small)
            });
        // Columns are sized in characters of the small UI label font.
        let file_column_width = rems(self.max_file_name_len.clamp(4, 40) as f32 * 0.45 + 0.25);
        let line_column_width =
            rems((self.max_line_number.max(1).ilog10() + 1) as f32 * 0.45 + 0.25);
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
                        div().w(file_column_width).flex_none().min_w_0().child(
                            Label::new(file_name)
                                .size(LabelSize::Small)
                                .single_line()
                                .truncate(),
                        ),
                    )
                    .child(
                        div().w(line_column_width).flex_none().child(
                            Label::new(location_match.line_number.to_string())
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(render_matched_line(location_match, true, cx)),
                    ),
            )
            .into_any_element()
    }
}

/// A row of the chooser: the target's declaration line, trimmed to what names
/// it (`Database for CacheDB<ExtDB>`), then its file and line, the way
/// JetBrains lists implementations: in the editor font, without syntax colors.
fn render_chooser_row(
    ix: usize,
    selected: bool,
    location_match: &LocationMatch,
    cx: &App,
) -> AnyElement {
    let (text, label_len) = chooser_row_text(location_match);
    let location_range = label_len + 1..text.len();
    let settings = ThemeSettings::get_global(cx);
    let text_style = TextStyle {
        color: cx.theme().colors().text,
        font_family: settings.buffer_font.family.clone(),
        font_features: settings.buffer_font.features.clone(),
        font_fallbacks: settings.buffer_font.fallbacks.clone(),
        font_size: settings.ui_font_size(cx).into(),
        font_weight: settings.buffer_font.weight,
        line_height: relative(1.),
        ..Default::default()
    };
    let location_style = HighlightStyle {
        color: Some(cx.theme().colors().text_muted),
        ..HighlightStyle::default()
    };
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
                    Icon::new(IconName::Box)
                        .color(Color::Muted)
                        .size(IconSize::Small),
                )
                .child(
                    div().min_w_0().truncate().child(
                        StyledText::new(text).with_default_highlights(
                            &text_style,
                            [(location_range, location_style)],
                        ),
                    ),
                ),
        )
        .into_any_element()
}

/// A chooser row's text, `Database for CacheDB<ExtDB> (in lib.rs[12])`, and
/// the length of its first part, the name.
fn chooser_row_text(location_match: &LocationMatch) -> (String, usize) {
    let label = &location_match.display_text[chooser_label_range(&location_match.display_text)];
    let file_name = location_match.path.path.file_name().unwrap_or_default();
    (
        format!("{label} (in {file_name}[{}])", location_match.line_number),
        label.len(),
    )
}

/// The part of a declaration line that names it: drops visibility, `impl`
/// and its generics, `type` and a trailing `{`, `where` or `struct {`.
fn chooser_label_range(line: &str) -> Range<usize> {
    let mut start = 0;
    let mut rest = line;
    loop {
        let trimmed = rest.trim_start();
        start += rest.len() - trimmed.len();
        rest = trimmed;
        let skipped = if rest.starts_with("pub(") {
            rest.find(')').map(|close| close + 1)
        } else if rest.starts_with("pub ") || rest.starts_with("unsafe ") {
            rest.find(' ')
        } else if rest.starts_with("impl<") {
            let mut depth = 0usize;
            rest.char_indices().skip(4).find_map(|(index, character)| {
                match character {
                    '<' => depth += 1,
                    '>' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                (depth == 0).then_some(index + 1)
            })
        } else if rest.starts_with("impl ")
            || rest.starts_with("type ")
            || rest.starts_with("func ")
        {
            Some(4)
        } else {
            None
        };
        match skipped {
            Some(length) => {
                start += length;
                rest = &line[start..];
            }
            None => break,
        }
    }
    let mut end = line.len();
    for suffix in ["{", "where", " struct", " interface"] {
        let trimmed = line[start..end].trim_end();
        end = start + trimmed.len();
        if let Some(stripped) = line[start..end].strip_suffix(suffix) {
            end = start + stripped.trim_end().len();
        }
    }
    if end <= start {
        0..line.len()
    } else {
        start..end
    }
}

/// Labels each path by its file name, adding parent directories only where
/// several files share that name, the way JetBrains does: up to two parents in
/// full (`my_evm/src/evm.rs`), deeper ones elided (`inspector/.../handler.rs`).
pub fn disambiguated_file_labels(paths: &[&RelPath]) -> Vec<SharedString> {
    let mut paths_by_name: HashMap<&str, Vec<&RelPath>> = HashMap::default();
    for path in paths {
        let same_name = paths_by_name
            .entry(path.file_name().unwrap_or_default())
            .or_default();
        if !same_name.contains(path) {
            same_name.push(path);
        }
    }
    let ends_with = |path: &RelPath, suffix: &[&str]| {
        let components = path.components().collect::<Vec<_>>();
        components.len() >= suffix.len() && components[components.len() - suffix.len()..] == *suffix
    };
    paths
        .iter()
        .map(|path| {
            let file_name = path.file_name().unwrap_or_default();
            let same_name = paths_by_name.get(file_name).map_or(&[][..], Vec::as_slice);
            if same_name.len() < 2 {
                return SharedString::from(file_name.to_string());
            }
            let components = path.components().collect::<Vec<_>>();
            let mut depth = 2.min(components.len());
            while depth < components.len()
                && same_name.iter().any(|other| {
                    other != path && ends_with(other, &components[components.len() - depth..])
                })
            {
                depth += 1;
            }
            let suffix = &components[components.len() - depth..];
            if suffix.len() <= 3 {
                suffix.join("/").into()
            } else {
                format!("{}/.../{file_name}", suffix[0]).into()
            }
        })
        .collect()
}

/// Renders the precomputed displayed line, resolving the stored syntax highlight
/// ids against the current theme and overlaying the match with a highlighted
/// background and bold weight.
fn render_matched_line(location_match: &LocationMatch, ui_font: bool, cx: &App) -> StyledText {
    render_code_line(
        &location_match.display_text,
        &location_match.syntax_highlights,
        location_match.match_range.clone(),
        ui_font,
        cx,
    )
}

/// Renders a line of code with its precomputed syntax highlights, resolved
/// against the current theme, and `match_range` in a highlighted background
/// and bold weight.
pub fn render_code_line(
    text: &str,
    syntax_highlights: &[(Range<usize>, HighlightId)],
    match_range: Range<usize>,
    ui_font: bool,
    cx: &App,
) -> StyledText {
    let settings = ThemeSettings::get_global(cx);
    // The popup uses the UI font, like JetBrains, so rows read as a list
    // rather than as code.
    let (font, font_size) = if ui_font {
        (&settings.ui_font, settings.ui_font_size(cx))
    } else {
        (&settings.buffer_font, settings.buffer_font_size(cx))
    };
    let text_style = TextStyle {
        color: cx.theme().colors().text,
        font_family: font.family.clone(),
        font_features: font.features.clone(),
        font_fallbacks: font.fallbacks.clone(),
        font_size: font_size.into(),
        font_weight: font.weight,
        line_height: relative(1.),
        ..Default::default()
    };

    let syntax_theme = cx.theme().syntax();
    let syntax_highlights = syntax_highlights
        .iter()
        .filter_map(|(range, id)| Some((range.clone(), syntax_theme.get(*id).copied()?)))
        .collect::<Vec<_>>();

    let match_style = HighlightStyle {
        background_color: Some(cx.theme().colors().search_match_background),
        font_weight: Some(gpui::FontWeight::BOLD),
        ..Default::default()
    };
    let match_highlight = (match_range, match_style);

    let highlights = gpui::combine_highlights(syntax_highlights, [match_highlight]);
    StyledText::new(text.to_string()).with_default_highlights(&text_style, highlights)
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor::test::editor_lsp_test_context::EditorLspTestContext;
    use gpui::{Modifiers, TestAppContext};
    use indoc::indoc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{sync::Mutex, time::Duration};
    use text::OffsetRangeExt as _;

    async fn rust_cx(
        capabilities: lsp::ServerCapabilities,
        cx: &mut TestAppContext,
    ) -> EditorLspTestContext {
        EditorLspTestContext::new_rust(capabilities, cx).await
    }

    fn open(cx: &mut EditorLspTestContext, kind: LspPickerKind) {
        let editor = cx.editor.clone();
        let workspace = cx.workspace.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                LspLocationsPicker::open(kind, false, editor, workspace, window, cx);
            });
        });
        cx.run_until_parked();
    }

    fn active_picker(cx: &mut EditorLspTestContext) -> Option<Entity<LspLocationsPicker>> {
        let workspace = cx.workspace.clone();
        cx.update(|_window, cx| workspace.read(cx).active_modal::<LspLocationsPicker>(cx))
    }

    /// Draws the frames after a popup opens, after which it is placed for the
    /// size it was drawn at.
    fn place_popup(cx: &mut EditorLspTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
            });
        }
        cx.run_until_parked();
    }

    fn references(uri: lsp::Uri, ranges: &[(u32, u32, u32)]) -> Vec<lsp::Location> {
        ranges
            .iter()
            .map(|&(row, start, end)| lsp::Location {
                uri: uri.clone(),
                range: lsp::Range::new(
                    lsp::Position::new(row, start),
                    lsp::Position::new(row, end),
                ),
            })
            .collect()
    }

    const SOURCE: &str = indoc! {r#"
        fn main() {
            let aˇbc = 123;
            let xyz = abc;
        }
    "#};

    #[gpui::test]
    async fn test_multiple_references_open_picker(cx: &mut TestAppContext) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(1, 8, 11), (2, 14, 17)])))
            });

        open(&mut cx, LspPickerKind::References);

        assert!(
            active_picker(&mut cx).is_some(),
            "multiple references should open the picker"
        );
    }

    #[gpui::test]
    async fn test_popup_keeps_its_own_layout(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.update(|_window, cx| cx.set_global(db::AppDatabase::test_new()));
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::GotoDefinition, _, _>(async move |_params, _| {
                Ok(None)
            });
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(1, 8, 11), (2, 14, 17)])))
            });

        open(&mut cx, LspPickerKind::References);
        active_picker(&mut cx).expect("the references picker should open");
        cx.dispatch_action(picker::SetPreviewHidden);
        cx.run_until_parked();
        let workspace = cx.workspace.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.hide_modal(window, cx));
        });

        let editor = cx.editor.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                LspLocationsPicker::open(
                    LspPickerKind::References,
                    true,
                    editor,
                    workspace,
                    window,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        let popup = active_picker(&mut cx).expect("the references popup should open");
        place_popup(&mut cx);
        assert_eq!(
            cx.update(|_window, cx| popup.read(cx).picker.read(cx).preview_layout()),
            Some(PreviewLayout::Below),
            "hiding the picker's preview leaves the popup's below its list"
        );
    }

    #[gpui::test]
    async fn test_rows_keep_highlights_that_fit_them(cx: &mut TestAppContext) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(1, 8, 11), (2, 14, 17)])))
            });
        open(&mut cx, LspPickerKind::References);
        let modal = active_picker(&mut cx).expect("multiple references should open the picker");

        // Something else, a formatter say, lengthens a listed line while the
        // picker is open, and the file is parsed again.
        cx.update_buffer(|buffer, cx| {
            buffer.edit(
                [(Point::new(2, 4)..Point::new(2, 4), "let unused = 1; ")],
                None,
                cx,
            );
        });
        cx.run_until_parked();

        cx.update(|_window, cx| {
            for location_match in &modal.read(cx).picker.read(cx).delegate.all_matches {
                assert!(
                    location_match
                        .syntax_highlights
                        .iter()
                        .all(|(range, _)| range.end <= location_match.display_text.len()),
                    "the highlights of {:?} fit its text",
                    location_match.display_text
                );
            }
        });
    }

    #[gpui::test]
    async fn test_single_result_jumps_without_picker(cx: &mut TestAppContext) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(2, 14, 17)])))
            });

        open(&mut cx, LspPickerKind::References);

        assert!(
            active_picker(&mut cx).is_none(),
            "a single result should jump directly instead of opening the picker"
        );
        // The lone result at row 2 should be selected directly, moving the
        // cursor off its starting position on row 1.
        cx.assert_editor_state(indoc! {r#"
            fn main() {
                let abc = 123;
                let xyz = «abcˇ»;
            }
        "#});
    }

    #[gpui::test]
    async fn test_quick_definition_shows_a_single_definition_in_place(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.update(|_window, cx| cx.set_global(db::AppDatabase::test_new()));
        let source = indoc! {r#"
            fn main() {
                let abc = 123;
                let xyz = aˇbc;
            }
        "#};
        cx.set_state(source);
        cx.lsp
            .set_request_handler::<lsp::request::GotoDefinition, _, _>(async move |params, _| {
                let uri = params.text_document_position_params.text_document.uri;
                Ok(Some(lsp::GotoDefinitionResponse::Array(references(
                    uri,
                    &[(1, 8, 11)],
                ))))
            });

        cx.dispatch_action(QuickDefinition);
        cx.run_until_parked();
        let popup = active_picker(&mut cx).expect("a single definition shows in the popup");
        place_popup(&mut cx);
        cx.update(|_window, cx| {
            let delegate = &popup.read(cx).picker.read(cx).delegate;
            assert_eq!(
                delegate
                    .all_matches
                    .iter()
                    .map(|location_match| location_match.display_text.as_str())
                    .collect::<Vec<_>>(),
                ["let abc = 123;"]
            );
            assert_eq!(
                delegate
                    .popup_header
                    .as_ref()
                    .map(|header| (header.title.as_ref(), header.chooser)),
                Some(("Definition of abc", false)),
                "listed above a preview, not as a chooser"
            );
        });
        cx.assert_editor_state(source);

        cx.update(|window, cx| {
            popup.update(cx, |popup, cx| {
                popup
                    .picker
                    .update(cx, |picker, cx| picker.delegate.confirm(false, window, cx))
            })
        });
        cx.run_until_parked();
        cx.assert_editor_state(indoc! {r#"
            fn main() {
                let «abcˇ» = 123;
                let xyz = abc;
            }
        "#});
    }

    #[gpui::test]
    async fn test_no_results_does_not_open_picker(cx: &mut TestAppContext) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |_params, _| {
                Ok(Some(Vec::new()))
            });

        open(&mut cx, LspPickerKind::References);

        assert!(
            active_picker(&mut cx).is_none(),
            "an empty result should not open the picker"
        );
    }

    #[gpui::test]
    async fn test_definition_falls_back_to_references_picker(cx: &mut TestAppContext) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::GotoDefinition, _, _>(async move |_params, _| {
                Ok(None)
            });
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(1, 8, 11), (2, 14, 17)])))
            });

        open(&mut cx, LspPickerKind::Definition);

        assert!(
            active_picker(&mut cx).is_some(),
            "an empty definition query should fall back to the references picker"
        );
    }

    #[gpui::test]
    async fn test_fuzzy_filter_matches_subsequence(cx: &mut TestAppContext) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(1, 8, 11), (2, 14, 17)])))
            });

        open(&mut cx, LspPickerKind::References);
        let modal = active_picker(&mut cx).expect("multiple references should open the picker");
        let picker = cx.update(|_window, cx| modal.read(cx).picker.clone());

        let matches = |cx: &mut EditorLspTestContext, query: &str| -> usize {
            cx.update(|window, cx| {
                picker.update(cx, |picker, cx| picker.set_query(query, window, cx));
            });
            cx.run_until_parked();
            cx.update(|_window, cx| picker.read(cx).delegate.matches.len())
        };

        // "lx" is a subsequence of "let xyz" but not a substring of either line,
        // so it only matches with fuzzy matching.
        assert_eq!(matches(&mut cx, "lx"), 1);
        assert_eq!(matches(&mut cx, "zzzz"), 0);
        assert_eq!(matches(&mut cx, ""), 2);
    }

    #[gpui::test]
    async fn test_cmd_click_fallback_honors_lsp_results_location(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.update(|_window, cx| {
            cx.update_global::<settings::SettingsStore, _>(|settings, cx| {
                settings.update_user_settings(cx, |settings| {
                    settings.editor.lsp_results_location = Some(OpenResultsIn::Picker);
                });
            });
        });
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::GotoDefinition, _, _>(async move |_params, _| {
                Ok(None)
            });
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(1, 8, 11), (2, 14, 17)])))
            });

        let screen_coord = cx
            .editor(|editor, _, cx| editor.pixel_position_of_cursor(cx))
            .unwrap();
        let modifiers = cx.read(gpui::Modifiers::secondary_key);
        cx.simulate_click(screen_coord, modifiers);
        cx.run_until_parked();

        assert!(
            active_picker(&mut cx).is_some(),
            "the cmd-click go-to-definition fallback should open the references picker when lsp_results_location is picker"
        );
    }

    #[test]
    fn test_disambiguated_file_labels() {
        let paths = [
            "crates/inspector/src/handler.rs",
            "examples/my_evm/src/handler.rs",
            "examples/my_evm/src/evm.rs",
            "crates/handler/src/evm.rs",
            "crates/inspector/src/mainnet_inspect.rs",
            "crates/inspector/src/handler.rs",
        ]
        .map(|path| RelPath::from_unix_str(path).expect("relative path"));
        assert_eq!(
            disambiguated_file_labels(&paths)
                .iter()
                .map(|label| label.as_ref())
                .collect::<Vec<_>>(),
            vec![
                "inspector/src/handler.rs",
                "my_evm/src/handler.rs",
                "my_evm/src/evm.rs",
                "handler/src/evm.rs",
                "mainnet_inspect.rs",
                "inspector/src/handler.rs",
            ]
        );
        let deep = ["a/x/one/two/mod.rs", "b/x/one/two/mod.rs"]
            .map(|path| RelPath::from_unix_str(path).expect("relative path"));
        assert_eq!(
            disambiguated_file_labels(&deep)
                .iter()
                .map(|label| label.as_ref())
                .collect::<Vec<_>>(),
            vec!["a/.../mod.rs", "b/.../mod.rs"]
        );
    }

    #[gpui::test]
    fn test_preamble_lines(cx: &mut TestAppContext) {
        let text = [
            "",
            "  // Implementing Tr",
            "/// Docs",
            "/* A block",
            " * comment */",
            "#[cfg(test)]",
            "fn set(out: &mut i32) {",
            "    *out = 1;",
            "}",
        ]
        .join("\n");
        let buffer = cx.new(|cx| Buffer::local(text, cx).with_language(language::rust_lang(), cx));
        cx.run_until_parked();
        let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
        let preamble_rows = (0..=snapshot.max_point().row)
            .filter(|row| is_preamble_line(&snapshot, *row))
            .collect::<Vec<_>>();
        assert_eq!(
            preamble_rows,
            [0, 1, 2, 3, 4, 5],
            "blank lines, comments and attributes, but not code that starts like a comment"
        );
    }

    #[gpui::test]
    async fn test_item_ranges_start_at_their_code(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                implementation_provider: Some(lsp::ImplementationProviderCapability::Simple(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.update(|_window, cx| {
            cx.update_global::<settings::SettingsStore, _>(|settings, cx| {
                settings.update_user_settings(cx, |settings| {
                    settings.editor.lsp_results_location = Some(OpenResultsIn::Picker);
                });
            });
        });
        cx.set_state(indoc! {r#"
            trait Tˇr {}
            // Implementing Tr for A
            #[cfg(test)]
            impl Tr for A {
            }
            impl Tr for B {}
        "#});
        cx.lsp
            .set_request_handler::<lsp::request::GotoImplementation, _, _>(
                async move |params, _| {
                    let uri = params.text_document_position_params.text_document.uri;
                    let location = |start: (u32, u32), end: (u32, u32)| lsp::Location {
                        uri: uri.clone(),
                        range: lsp::Range::new(
                            lsp::Position::new(start.0, start.1),
                            lsp::Position::new(end.0, end.1),
                        ),
                    };
                    Ok(Some(lsp::GotoDefinitionResponse::Array(vec![
                        location((1, 0), (4, 1)),
                        location((5, 0), (5, 16)),
                    ])))
                },
            );

        open(&mut cx, LspPickerKind::Implementation);
        cx.run_until_parked();

        let modal = active_picker(&mut cx).expect("the implementations picker should open");
        cx.update(|_window, cx| {
            let rows = modal
                .read(cx)
                .picker
                .read(cx)
                .delegate
                .all_matches
                .iter()
                .map(|location_match| {
                    (
                        location_match.line_number,
                        location_match.display_text.clone(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                rows,
                [
                    (4, "impl Tr for A {".to_string()),
                    (6, "impl Tr for B {}".to_string())
                ],
                "a range starting at comments and attributes is listed by its first line of code"
            );
        });
    }

    #[test]
    fn test_chooser_label_range() {
        let label = |line: &str| line[chooser_label_range(line)].to_string();
        assert_eq!(
            label("impl<T: DatabaseAsync> Database for AsyncDb<T> {"),
            "Database for AsyncDb<T>"
        );
        assert_eq!(
            label("impl Database for BenchmarkDB {"),
            "Database for BenchmarkDB"
        );
        assert_eq!(
            label("impl<CTX, INSP> InspectorEvmTr for CustomEvm<CTX, INSP>"),
            "InspectorEvmTr for CustomEvm<CTX, INSP>"
        );
        assert_eq!(
            label("unsafe impl Send for Handle where"),
            "Send for Handle"
        );
        assert_eq!(label("type Square struct {"), "Square");
        assert_eq!(label("pub(crate) struct Cmd {"), "struct Cmd");
    }

    #[test]
    fn test_outline_item_kind() {
        assert_eq!(
            outline_item_kind("pub trait Database", None, false),
            Some("Trait")
        );
        assert_eq!(
            outline_item_kind("pub(crate) struct Cmd", None, false),
            Some("Struct")
        );
        assert_eq!(
            outline_item_kind("fn basic", Some("pub trait Database"), false),
            Some("Method")
        );
        assert_eq!(
            outline_item_kind("pub const fn get", None, false),
            Some("Function")
        );
        assert_eq!(
            outline_item_kind("pub const MAX", None, false),
            Some("Constant")
        );
        assert_eq!(
            outline_item_kind("pub balance", Some("pub struct AccountInfo"), false),
            Some("Field")
        );
        assert_eq!(
            outline_item_kind("Analysis", Some("pub enum BenchName"), false),
            Some("Variant")
        );
        assert_eq!(
            outline_item_kind("func (s Square) Area", None, true),
            Some("Method")
        );
        assert_eq!(
            outline_item_kind("type Shape interface", None, true),
            Some("Interface")
        );
        assert_eq!(
            outline_item_kind("pub static COUNTER", None, false),
            Some("Static")
        );
        assert_eq!(
            outline_item_kind("static create ( )", Some("class Factory"), false),
            None,
            "a class's static method is not a static variable"
        );
    }

    #[test]
    fn test_popups_are_placed_in_the_window() {
        let window_width = px(1000.);
        assert_eq!(
            fit_in_window(px(100.), px(400.), window_width),
            px(100.),
            "a popup that fits stays where it was placed"
        );
        assert_eq!(
            fit_in_window(px(800.), px(400.), window_width),
            px(592.),
            "a popup past the window's right edge moves left"
        );
        assert_eq!(fit_in_window(px(-20.), px(400.), window_width), px(8.));
    }

    #[gpui::test]
    async fn test_references_popup_lists_flat_rows_below_symbol(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                references_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.update(|_window, cx| {
            cx.update_global::<settings::SettingsStore, _>(|settings, cx| {
                settings.update_user_settings(cx, |settings| {
                    settings.editor.lsp_results_location = Some(OpenResultsIn::Popup);
                });
            });
        });
        cx.set_state(SOURCE);
        cx.lsp
            .set_request_handler::<lsp::request::GotoDefinition, _, _>(async move |_params, _| {
                Ok(None)
            });
        cx.lsp
            .set_request_handler::<lsp::request::References, _, _>(async move |params, _| {
                let uri = params.text_document_position.text_document.uri;
                Ok(Some(references(uri, &[(1, 8, 11), (2, 14, 17)])))
            });

        let symbol_position = cx
            .editor(|editor, _, cx| editor.pixel_position_of_cursor(cx))
            .expect("cursor position");
        let modifiers = cx.read(gpui::Modifiers::secondary_key);
        cx.simulate_click(symbol_position, modifiers);
        cx.run_until_parked();

        let modal = active_picker(&mut cx).expect("the references popup should open");
        assert!(
            !cx.update(|_window, cx| modal.read(cx).popup_placed),
            "the popup is hidden until it is placed for the size it is drawn at"
        );
        place_popup(&mut cx);
        let (anchor, second_row) = cx.update(|_window, cx| {
            let modal = modal.read(cx);
            assert!(modal.popup_placed);
            let (anchor, _) = modal.popup_anchor.expect("popup presentation");
            assert!(
                anchor.y > symbol_position.y,
                "the popup should open below the symbol's line"
            );
            let delegate = &modal.picker.read(cx).delegate;
            let header = delegate.popup_header.as_ref().expect("popup header");
            assert_eq!(header.title.as_ref(), "Usages of abc");
            assert_eq!(delegate.entries.len(), 2, "one flat row per usage");
            assert!(
                delegate
                    .entries
                    .iter()
                    .all(|entry| matches!(entry, Entry::Match(_))),
                "the popup has no file headers or separators"
            );
            let second_row = modal
                .picker
                .read(cx)
                .item_bounds(1)
                .expect("the second row is drawn")
                .center();
            (anchor, second_row)
        });

        // The popup is anchored, so it lies outside the space its modal takes
        // up; clicking its title must not count as clicking outside it.
        cx.simulate_click(anchor + point(px(0.), px(10.)), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            active_picker(&mut cx).is_some(),
            "clicking inside the popup keeps it open"
        );

        // A click selects a row, for the preview, without going to it.
        cx.simulate_click(second_row, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            active_picker(&mut cx).is_some(),
            "a click only selects the row"
        );
        cx.update(|_window, cx| {
            assert_eq!(modal.read(cx).picker.read(cx).delegate.selected_index, 1);
        });

        // A double click goes to it.
        cx.simulate_event(gpui::MouseDownEvent {
            position: second_row,
            modifiers: gpui::Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: second_row,
            modifiers: gpui::Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
        });
        cx.run_until_parked();
        assert!(
            active_picker(&mut cx).is_none(),
            "a double click goes to the row"
        );
        cx.assert_editor_state(indoc! {r#"
            fn main() {
                let abc = 123;
                let xyz = «abcˇ»;
            }
        "#});
    }

    #[gpui::test]
    async fn test_cmd_click_cold_locations(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for results in [OpenResultsIn::Picker, OpenResultsIn::MultiBuffer] {
            for shift in [false, true] {
                for split in [false, true] {
                    assert_cmd_click(cx, None, shift, false, results, split, false).await;
                }
            }
            assert_cmd_click(cx, None, false, false, results, false, true).await;
        }
    }

    #[gpui::test]
    async fn test_cmd_click_cached_locations(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for results in [OpenResultsIn::Picker, OpenResultsIn::MultiBuffer] {
            for shift in [false, true] {
                for split in [false, true] {
                    assert_cmd_click(cx, Some(shift), shift, false, results, split, false).await;
                }
                for pending in [false, true] {
                    assert_cmd_click(cx, Some(!shift), shift, pending, results, false, false).await;
                }
            }
        }
    }

    #[gpui::test]
    async fn test_cmd_click_empty_hover_requeries(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for count in [1, 0, 2] {
            let targets = vec![(2, 14, 17); count];
            let (mut cx, requests) = cmd_click_request(cx, true, &targets).await;
            let target = SOURCE.replace('ˇ', "").replace("= abc", "= «abcˇ»");
            cx.assert_editor_state(if count == 0 { SOURCE } else { &target });
            assert!(active_picker(&mut cx).is_none());
            cx.update_workspace(|workspace, _, cx| assert_eq!(workspace.items(cx).count(), 1));
            assert_eq!(requests.load(Ordering::SeqCst), 2);
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    async fn test_cmd_click_pending_hidden_source(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (mut cx, requests) = cmd_click_request(cx, false, &[(2, 14, 17)]).await;
        let other = cx
            .update_workspace(Editor::new_in_workspace)
            .await
            .expect("tab");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update_workspace(|workspace, _, cx| {
            assert_eq!(workspace.active_item_as::<Editor>(cx), Some(other.clone()));
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_workspace(|workspace, _, cx| {
            assert_eq!(workspace.active_item_as::<Editor>(cx), Some(other));
        });
        cx.assert_editor_state(&SOURCE.replace('ˇ', "").replace("= abc", "= «abcˇ»"));
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[gpui::test]
    async fn test_cmd_click_pending_preserves_tag_origin(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (mut cx, requests) = cmd_click_request(cx, false, &[(0, 3, 7), (2, 14, 17)]).await;
        let moved = format!("ˇ{}", SOURCE.replace('ˇ', ""));
        cx.set_selections_state(&moved);
        assert!(active_picker(&mut cx).is_none());
        cx.assert_editor_state(&moved);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.assert_editor_state(&moved);
        let modal = active_picker(&mut cx).expect("locations picker");
        cx.update(|window, cx| {
            modal.read(cx).picker.clone().update(cx, |picker, cx| {
                let matches = &picker.delegate.all_matches;
                let ranges = matches.iter().map(|location| location.range.clone());
                assert_eq!(ranges.collect::<Vec<_>>(), vec![3..7, 45..48]);
                picker.delegate.confirm(false, window, cx);
            });
        });
        cx.run_until_parked();
        cx.assert_editor_state(&SOURCE.replace('ˇ', "").replace("main", "«mainˇ»"));
        cx.dispatch_action(workspace::ReopenLastPicker);
        cx.run_until_parked();
        let modal = active_picker(&mut cx).expect("reopened locations picker");
        cx.update(|window, cx| {
            modal.read(cx).picker.clone().update(cx, |picker, cx| {
                picker.set_selected_index(2, None, true, window, cx);
                picker.delegate.confirm(false, window, cx);
            });
        });
        cx.run_until_parked();
        cx.assert_editor_state(&SOURCE.replace('ˇ', "").replace("= abc", "= «abcˇ»"));
        cx.dispatch_action(workspace::pane::GoToOlderTag);
        cx.assert_editor_state(&SOURCE.replace('ˇ', "").replace("main", "mainˇ"));
        cx.dispatch_action(workspace::pane::GoToOlderTag);
        cx.assert_editor_state(SOURCE);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[gpui::test]
    async fn test_type_definition_honors_lsp_results_location(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                type_definition_provider: Some(lsp::TypeDefinitionProviderCapability::Simple(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.update(|_window, cx| {
            cx.update_global::<settings::SettingsStore, _>(|settings, cx| {
                settings.update_user_settings(cx, |settings| {
                    settings.editor.lsp_results_location = Some(OpenResultsIn::Picker);
                });
            });
        });
        cx.set_state(indoc! {r#"
            fn main() {
                struct Foo<T>(T);
                struct Bar;
                let fˇoo: Foo<Bar>;
            }
        "#});
        cx.lsp
            .set_request_handler::<lsp::request::GotoTypeDefinition, _, _>(
                async move |params, _| {
                    let uri = params.text_document_position_params.text_document.uri;
                    Ok(Some(lsp::GotoDefinitionResponse::Array(references(
                        uri,
                        &[(1, 11, 14), (2, 11, 14)],
                    ))))
                },
            );

        cx.dispatch_action(GoToTypeDefinition::default());

        assert!(
            active_picker(&mut cx).is_some(),
            "type definition should open the picker when lsp_results_location is picker"
        );
    }

    #[gpui::test]
    async fn test_declaration_honors_lsp_results_location(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                declaration_provider: Some(lsp::DeclarationCapability::Simple(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.update(|_window, cx| {
            cx.update_global::<settings::SettingsStore, _>(|settings, cx| {
                settings.update_user_settings(cx, |settings| {
                    settings.editor.lsp_results_location = Some(OpenResultsIn::Picker);
                });
            });
        });
        cx.set_state(indoc! {r#"
            fn main() {
                let foo = ();
                let foo = ();
                let bar = fˇoo;
            }
        "#});
        cx.lsp
            .set_request_handler::<lsp::request::GotoDeclaration, _, _>(async move |params, _| {
                let uri = params.text_document_position_params.text_document.uri;
                Ok(Some(lsp::GotoDefinitionResponse::Array(references(
                    uri,
                    &[(1, 8, 11), (2, 8, 11)],
                ))))
            });

        cx.dispatch_action(GoToDeclaration::default());

        assert!(
            active_picker(&mut cx).is_some(),
            "declaration should open the picker when lsp_results_location is picker"
        );
    }

    async fn assert_cmd_click(
        cx: &mut TestAppContext,
        hover: Option<bool>,
        shift: bool,
        pending: bool,
        results: OpenResultsIn,
        split: bool,
        disabled: bool,
    ) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                type_definition_provider: Some(lsp::TypeDefinitionProviderCapability::Simple(true)),
                ..lsp::ServerCapabilities::default()
            },
            cx,
        )
        .await;
        let scenario = format!(
            "hover={hover:?}, shift={shift}, pending={pending}, results={results:?}, split={split}, disabled={disabled}"
        );
        cx.update_global::<settings::SettingsStore, _>(|settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.editor.lsp_results_location = Some(results);
                settings.editor.excerpt_context_lines = Some(0);
            });
        });
        let source = indoc! {r#"
            fn main() {
                let foo = ();

                let foo = ();
                let bar = fˇoo;
            }
        "#}
        .replace("\n    let bar", "\n\n\n\n\n\n    let bar");
        cx.set_state(&source);
        if disabled {
            cx.update_editor(|editor, _, _| {
                editor.set_mode(editor::EditorMode::AutoHeight {
                    min_lines: 1,
                    max_lines: None,
                })
            });
        }
        let position = cx
            .editor(|editor, _, cx| editor.pixel_position_of_cursor(cx))
            .expect("click pixel");
        cx.set_selections_state(&source.replace('ˇ', "").replace("main", "ˇmain"));
        cx.assert_editor_selections(vec![3..3]);
        let buffer = cx.multibuffer(|buffer, _| buffer.as_singleton().expect("source buffer"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let completed = Arc::new(AtomicUsize::new(0));
        let delay = Duration::from_secs(1);
        for kind in [false, true] {
            let requests = requests.clone();
            let completed = completed.clone();
            let handler = move |params: lsp::GotoDefinitionParams, app: gpui::AsyncApp| {
                let requests = requests.clone();
                let completed = completed.clone();
                async move {
                    let params = params.text_document_position_params;
                    requests.lock().expect("lock").push((kind, params.clone()));
                    if pending && kind == shift {
                        app.background_executor().timer(delay).await;
                    }
                    completed.fetch_add(1, Ordering::SeqCst);
                    let (start, end) = if kind { (14, 16) } else { (8, 11) };
                    Ok(Some(lsp::GotoDefinitionResponse::Array(references(
                        params.text_document.uri,
                        &[(1, start, end), (3, start, end)],
                    ))))
                }
            };
            if kind {
                cx.lsp
                    .set_request_handler::<lsp::request::GotoTypeDefinition, _, _>(handler);
            } else {
                cx.lsp
                    .set_request_handler::<lsp::request::GotoDefinition, _, _>(handler);
            }
        }
        let modifiers = Modifiers {
            shift,
            alt: split,
            ..cx.read(Modifiers::secondary_key)
        };
        let mut expected_requests = Vec::new();
        let query = lsp::TextDocumentPositionParams {
            text_document: lsp::TextDocumentIdentifier::new(cx.buffer_lsp_url.clone()),
            position: lsp::Position::new(9, 15),
        };
        if let Some(shift) = hover {
            let mut modifiers = modifiers;
            modifiers.shift = shift;
            cx.simulate_mouse_move(position, None, modifiers);
            expected_requests.push((shift, query.clone()));
        }
        if pending {
            cx.simulate_mouse_move(position, None, modifiers);
            expected_requests.push((shift, query.clone()));
        }
        assert_eq!(*requests.lock().expect("requests"), expected_requests);
        assert_eq!(
            completed.load(Ordering::SeqCst),
            usize::from(hover.is_some())
        );
        cx.simulate_click(position, modifiers);
        if pending {
            cx.executor().advance_clock(delay);
        }
        cx.run_until_parked();
        if !disabled && hover != Some(shift) {
            expected_requests.push((shift, query));
        }
        assert_eq!(
            *requests.lock().expect("requests"),
            expected_requests,
            "{scenario}"
        );
        let picker = active_picker(&mut cx);
        let source_editor = cx.editor.clone();
        let (start, end) = if shift { (14, 16) } else { (8, 11) };
        let expected_ranges = vec![
            Point::new(1, start)..Point::new(1, end),
            Point::new(3, start)..Point::new(3, end),
        ];
        cx.update_workspace(|workspace, _, cx| {
            assert_eq!(workspace.panes().len(), 1 + usize::from(split));
            let active = workspace.active_item_as::<Editor>(cx).expect("editor");
            if disabled {
                assert!(picker.is_none());
                assert_eq!(active, source_editor);
                assert_eq!(workspace.items(cx).count(), 1);
                return;
            }
            let actual_ranges = if results == OpenResultsIn::Picker && !split {
                let picker = picker.expect("locations picker");
                let delegate = &picker.read(cx).picker.read(cx).delegate;
                let kind = match shift {
                    true => LspPickerKind::TypeDefinition,
                    false => LspPickerKind::Definition,
                };
                assert_eq!(delegate.kind, kind);
                assert_eq!(workspace.items(cx).count(), 1);
                delegate
                    .all_matches
                    .iter()
                    .map(|location| {
                        assert_eq!(location.buffer, buffer);
                        location.anchor_range.to_point(buffer.read(cx))
                    })
                    .collect::<Vec<_>>()
            } else {
                assert!(picker.is_none());
                let multibuffer = active.read(cx).buffer().read(cx);
                assert!(!multibuffer.is_singleton());
                assert_eq!(
                    multibuffer.all_buffers_iter().collect::<Vec<_>>(),
                    vec![buffer.clone()]
                );
                assert_eq!(workspace.items(cx).count(), 2);
                multibuffer
                    .snapshot(cx)
                    .excerpts()
                    .map(|excerpt| excerpt.primary.to_point(buffer.read(cx)))
                    .collect::<Vec<_>>()
            };
            assert_eq!(actual_ranges, expected_ranges);
        });
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }

    async fn cmd_click_request(
        cx: &mut TestAppContext,
        empty_hover: bool,
        targets: &[(u32, u32, u32)],
    ) -> (EditorLspTestContext, Arc<AtomicUsize>) {
        let mut cx = rust_cx(
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..lsp::ServerCapabilities::default()
            },
            cx,
        )
        .await;
        cx.update_global::<settings::SettingsStore, _>(|settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.editor.lsp_results_location = Some(OpenResultsIn::Picker);
                settings.editor.go_to_definition_fallback = Some(GoToDefinitionFallback::None);
            });
        });
        cx.set_state(SOURCE);
        let requests = Arc::new(AtomicUsize::new(0));
        let locations = references(cx.buffer_lsp_url.clone(), targets);
        cx.set_request_handler::<lsp::request::GotoDefinition, _, _>({
            let requests = requests.clone();
            move |uri, params, app| {
                let params = params.text_document_position_params;
                assert_eq!(params.text_document.uri, uri);
                assert_eq!(params.position, lsp::Position::new(1, 9));
                let empty = requests.fetch_add(1, Ordering::SeqCst) == 0 && empty_hover;
                let locations = locations.clone();
                async move {
                    if !empty_hover {
                        app.background_executor()
                            .timer(Duration::from_secs(1))
                            .await;
                    }
                    Ok(Some(lsp::GotoDefinitionResponse::Array(if empty {
                        Vec::new()
                    } else {
                        locations
                    })))
                }
            }
        });
        let position = cx
            .editor(|editor, _, cx| editor.pixel_position_of_cursor(cx))
            .expect("click pixel");
        if empty_hover {
            let modifiers = cx.read(Modifiers::secondary_key);
            cx.simulate_mouse_move(position, None, modifiers);
        }
        let modifiers = cx.read(Modifiers::secondary_key);
        cx.simulate_click(position, modifiers);
        cx.simulate_modifiers_change(Modifiers::none());
        (cx, requests)
    }
}
