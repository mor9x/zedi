use super::*;
use gpui::{ClipboardItem, DismissEvent, HighlightStyle, StyledText, anchored};
use language::{HighlightId, LanguageAwareStyling};
use ui::{IconButton, Tooltip};
use workspace::ModalView;

/// Shows a change from the gutter the way JetBrains does: its original text in
/// a popup below it, with buttons to move between changes, roll the change
/// back, expand it inline or copy the original text.
pub(crate) struct DiffHunkPopup {
    editor: WeakEntity<Editor>,
    hunk_range: Range<Anchor>,
    hunk_start: Point,
    /// Whether the change only adds lines, so there is no original text.
    /// A changed blank line has an empty original text too.
    is_addition: bool,
    /// The original text, as copied.
    original_text: String,
    /// The original text as shown: with its tabs expanded the way the editor
    /// shows them, so it lines up with the code.
    shown_text: String,
    /// The syntax highlights of `shown_text`.
    shown_highlights: Vec<(Range<usize>, HighlightId)>,
    /// The words of `shown_text` the change replaced.
    changed_words: Vec<Range<usize>>,
    anchor: gpui::Point<Pixels>,
    focus_handle: FocusHandle,
}

impl Editor {
    /// Opens the popup for the change containing `range`, below its last line.
    pub(crate) fn show_diff_hunk_popup(
        &mut self,
        range: Range<Anchor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        let Some(position_map) = self.last_position_map.clone() else {
            return;
        };
        let multi_buffer_snapshot = self.buffer.read(cx).snapshot(cx);
        let Some(hunk) = self
            .diff_hunks_in_ranges(&[range], &multi_buffer_snapshot)
            .next()
        else {
            return;
        };
        let Some(diff) = self.buffer.read(cx).diff_for(hunk.buffer_id) else {
            return;
        };
        let base_text = diff.read(cx).base_text(cx);
        let base_range = hunk.diff_base_byte_range.start.0..hunk.diff_base_byte_range.end.0;
        let (original_text, mut shown_highlights) =
            highlighted_text(&base_text, base_range.clone());
        // The same word diff Zed shows when it expands the change inline. It is
        // relative to the start of the original text.
        let mut changed_words: Vec<Range<usize>> = self
            .buffer
            .read(cx)
            .buffer(hunk.buffer_id)
            .and_then(|buffer| {
                let buffer_snapshot = buffer.read(cx).snapshot();
                diff.read(cx)
                    .snapshot(cx)
                    .hunks_intersecting_range(hunk.buffer_range.clone(), &buffer_snapshot)
                    .find(|diff_hunk| diff_hunk.diff_base_byte_range == base_range)
            })
            .map(|diff_hunk| {
                diff_hunk
                    .base_word_diffs
                    .into_iter()
                    .filter_map(|range| {
                        let range = range.start..range.end.min(original_text.len());
                        (range.start < range.end).then_some(range)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let shown_text = expand_tabs(
            &original_text,
            position_map.snapshot.tab_snapshot().tab_size.get() as usize,
            shown_highlights
                .iter_mut()
                .map(|(range, _)| range)
                .chain(changed_words.iter_mut()),
        );

        // A removal has no rows of its own; it sits above `row_range.start`.
        let (row_below, rows_after) = if hunk.row_range.is_empty() {
            (hunk.row_range.start.0, 0.)
        } else {
            (hunk.row_range.end.0.saturating_sub(1), 1.)
        };
        let display_row = Point::new(row_below, 0)
            .to_display_point(&position_map.snapshot)
            .row();
        let rows_from_top = display_row.as_f64() + rows_after - position_map.scroll_position.y;
        // Line the original text up with the code it was replaced by: the
        // popup insets its text by its padding and border.
        let text_inset = rems(0.5).to_pixels(window.rem_size()) + px(1.);
        let code_left = position_map.content_origin.x
            - position_map.scroll_position.x as f32 * position_map.em_layout_width;
        let anchor = point(
            (code_left - text_inset).max(position_map.gutter_hitbox.origin.x),
            position_map.text_hitbox.origin.y + position_map.line_height * rows_from_top as f32,
        );
        let hunk_start = hunk
            .multi_buffer_range
            .start
            .to_point(&multi_buffer_snapshot);
        let editor = cx.weak_entity();
        let hunk_range = hunk.multi_buffer_range;
        let is_addition = base_range.is_empty();
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, move |_window, cx| DiffHunkPopup {
                editor,
                hunk_range,
                hunk_start,
                is_addition,
                original_text,
                shown_text,
                shown_highlights,
                changed_words,
                anchor,
                focus_handle: cx.focus_handle(),
            });
        });
    }
}

/// The text of `range` in `snapshot`, without its final newline, with its
/// syntax highlights.
fn highlighted_text(
    snapshot: &language::BufferSnapshot,
    range: Range<usize>,
) -> (String, Vec<(Range<usize>, HighlightId)>) {
    let mut text = String::new();
    let mut highlights = Vec::new();
    for chunk in snapshot.chunks(
        range,
        LanguageAwareStyling {
            tree_sitter: true,
            diagnostics: false,
        },
    ) {
        let start = text.len();
        text.push_str(chunk.text);
        if let Some(id) = chunk.syntax_highlight_id {
            highlights.push((start..text.len(), id));
        }
    }
    if text.ends_with('\n') {
        text.pop();
        let len = text.len();
        highlights.retain_mut(|(range, _)| {
            range.end = range.end.min(len);
            range.start < range.end
        });
    }
    (text, highlights)
}

/// `text` with each tab replaced by spaces up to the next tab stop, the way
/// the editor shows tabs, and `ranges` of `text` moved to match.
fn expand_tabs<'a>(
    text: &str,
    tab_size: usize,
    ranges: impl IntoIterator<Item = &'a mut Range<usize>>,
) -> String {
    let mut expanded = String::with_capacity(text.len());
    // Where each byte of `text`, and its end, ends up in `expanded`.
    let mut offsets = Vec::with_capacity(text.len() + 1);
    let mut column = 0;
    for character in text.chars() {
        offsets.extend(std::iter::repeat_n(expanded.len(), character.len_utf8()));
        match character {
            '\t' => {
                let spaces = tab_size - column % tab_size;
                expanded.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            '\n' => {
                expanded.push('\n');
                column = 0;
            }
            _ => {
                expanded.push(character);
                column += 1;
            }
        }
    }
    offsets.push(expanded.len());
    for range in ranges {
        range.start = offsets.get(range.start).copied().unwrap_or(expanded.len());
        range.end = offsets.get(range.end).copied().unwrap_or(expanded.len());
    }
    expanded
}

impl DiffHunkPopup {
    #[cfg(test)]
    pub(crate) fn original_text(&self) -> &str {
        &self.original_text
    }

    #[cfg(test)]
    pub(crate) fn is_addition(&self) -> bool {
        self.is_addition
    }

    #[cfg(test)]
    pub(crate) fn changed_words(&self) -> Vec<&str> {
        self.changed_words
            .iter()
            .filter_map(|range| self.shown_text.get(range.clone()))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn top_left(&self) -> gpui::Point<Pixels> {
        self.anchor
    }

    fn go_to_change(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.clone();
        let hunk_start = self.hunk_start;
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| {
            editor
                .update(cx, |editor, cx| {
                    let snapshot = editor.snapshot(window, cx);
                    editor.go_to_hunk_before_or_after_position(
                        &snapshot, hunk_start, direction, true, window, cx,
                    );
                    // Place the popup once the editor is drawn scrolled to the
                    // change. Next-frame callbacks run before their frame is
                    // drawn, so that is the frame after next.
                    cx.on_next_frame(window, |_, window, cx| {
                        cx.on_next_frame(window, |editor, window, cx| {
                            let head = editor.selections.newest_anchor().head();
                            editor.show_diff_hunk_popup(head..head, window, cx);
                        });
                    });
                })
                .ok();
        });
    }

    fn rollback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hunk_range = self.hunk_range.clone();
        cx.emit(DismissEvent);
        self.editor
            .update(cx, |editor, cx| {
                let snapshot = editor.buffer().read(cx).snapshot(cx);
                let range =
                    hunk_range.start.to_point(&snapshot)..hunk_range.end.to_point(&snapshot);
                editor.restore_hunks_in_ranges(vec![range], window, cx);
            })
            .ok();
    }

    fn show_diff(&mut self, cx: &mut Context<Self>) {
        let hunk_range = self.hunk_range.clone();
        cx.emit(DismissEvent);
        self.editor
            .update(cx, |editor, cx| {
                editor.toggle_single_diff_hunk(hunk_range, cx)
            })
            .ok();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.original_text.clone()));
        cx.emit(DismissEvent);
    }
}

impl ModalView for DiffHunkPopup {}

impl EventEmitter<DismissEvent> for DiffHunkPopup {}

impl Focusable for DiffHunkPopup {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DiffHunkPopup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = ThemeSettings::get_global(cx);
        let text_style = TextStyle {
            color: cx.theme().colors().text,
            font_family: settings.buffer_font.family.clone(),
            font_features: settings.buffer_font.features.clone(),
            font_fallbacks: settings.buffer_font.fallbacks.clone(),
            font_size: settings.buffer_font_size(cx).into(),
            font_weight: settings.buffer_font.weight,
            line_height: relative(settings.line_height()),
            ..Default::default()
        };
        let syntax_theme = cx.theme().syntax();
        let syntax_highlights = self
            .shown_highlights
            .iter()
            .filter_map(|(range, id)| Some((range.clone(), syntax_theme.get(*id).copied()?)))
            .collect::<Vec<_>>();
        let changed_word_style = HighlightStyle {
            background_color: Some(cx.theme().colors().version_control_word_deleted),
            ..HighlightStyle::default()
        };
        let highlights = gpui::combine_highlights(
            syntax_highlights,
            self.changed_words
                .iter()
                .map(|range| (range.clone(), changed_word_style)),
        )
        .collect::<Vec<_>>();

        let button = |id: &'static str, icon: IconName, tooltip: &'static str| {
            IconButton::new(id, icon)
                .icon_size(IconSize::Small)
                .tooltip(Tooltip::text(tooltip))
        };
        let toolbar = h_flex()
            .gap_0p5()
            .px_1()
            .py_0p5()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                button("previous-change", IconName::ArrowUp, "Previous Change").on_click(
                    cx.listener(|this, _, window, cx| {
                        this.go_to_change(Direction::Prev, window, cx)
                    }),
                ),
            )
            .child(
                button("next-change", IconName::ArrowDown, "Next Change").on_click(cx.listener(
                    |this, _, window, cx| this.go_to_change(Direction::Next, window, cx),
                )),
            )
            .child(
                button("rollback", IconName::Undo, "Rollback Lines")
                    .on_click(cx.listener(|this, _, window, cx| this.rollback(window, cx))),
            )
            .child(
                button("show-diff", IconName::Diff, "Show Diff")
                    .on_click(cx.listener(|this, _, _, cx| this.show_diff(cx))),
            )
            .child(
                button("copy", IconName::Copy, "Copy Original Text")
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
            );

        let original = if self.is_addition {
            div()
                .px_2()
                .py_1()
                .child(
                    Label::new("Added lines")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element()
        } else {
            // A changed blank line still takes up its line.
            let text = if self.shown_text.is_empty() {
                " ".to_string()
            } else {
                self.shown_text.clone()
            };
            div()
                .id("diff-hunk-popup-original")
                .px_2()
                .py_1()
                .max_h(rems(20.))
                .overflow_y_scroll()
                .bg(cx.theme().colors().editor_background)
                // A text's runs carry its font but not its size and line
                // height, which come from here: the editor's, so that the
                // text lines up with the code.
                .text_size(text_style.font_size)
                .line_height(text_style.line_height)
                .child(StyledText::new(text).with_default_highlights(&text_style, highlights))
                .into_any_element()
        };

        anchored()
            .position(self.anchor)
            .snap_to_window_with_margin(px(8.))
            .child(
                v_flex()
                    .id("diff-hunk-popup")
                    .key_context("DiffHunkPopup")
                    .track_focus(&self.focus_handle)
                    // An anchored element takes up no space in the modal layer,
                    // which dismisses the modal on any click outside the space
                    // its modal takes up, so the popup claims its clicks itself.
                    .occlude()
                    .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
                    .elevation_2(cx)
                    .min_w(rems(24.))
                    .max_w(rems(80.))
                    .overflow_hidden()
                    .child(toolbar)
                    .child(original),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expand_tabs() {
        let text = "\tfoo\n\t\tbar\tbaz";
        let mut foo = 1..4;
        let mut baz = 11..14;
        let expanded = expand_tabs(text, 4, [&mut foo, &mut baz]);
        assert_eq!(expanded, "    foo\n        bar baz");
        assert_eq!(&expanded[foo], "foo");
        assert_eq!(&expanded[baz], "baz");
    }
}
