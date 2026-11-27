//! This holds the resize logic for picker windows.
//!
//! # Resizing basics:
//! We render a resize handle (`render_resize`) for each side and corner that
//! can be dragged. The `Side` trait implementations (`Left`, `Right`,
//! `Bottom`, `LeftCorner`, `RightCorner`, ...) determine where each handle is
//! placed and how a drag changes the picker's shape.
//!
//! If there is a preview to the right or below there is an additional resize
//! handle on the divider between the results and the preview.
//!
//! The resize's are div's aka rectangles that are "placed" by specifying the
//! position of their sides. When hovering over these the cursor is changed
//! so it is clear you can resize.
//!
//! We set up two callbacks in each
//!  - on_drag: fires when the user starts dragging
//!  - on_drag_move: runs every frame while the user is dragging
//!
//! The actual shape of the resize is updated in `on_drag_move`. When a preview
//! is active dragging the outside edge modifies the
//!
//! # Resizing persistence
//! Each picker has a 'fixed' size and tracks it's last resize. When manually
//! resized the window size is stored as a percentage of the viewport
//! width/height. The size is serialized as soon as the use lets go of the drag.
//!
//! # Diagrams & Details
//! ```txt
//! ================ CHANGING WIDTH ======================================
//! The picker position stays constant during the drag but it is centered
//! directly after. (when the user lets go) A picker its owner positions
//! (`Picker::positioned_by_owner`) stays where the drag left it instead.
//! ================ DRAGGING RIGHT ======================================
//!
//! ------------
//! |    |     |  <- dragging this edge right
//! |    |     |
//! ------------
//! leads to:
//! --------------------
//! |    |             |  <- dragged on this edge
//! |    |  preview    |
//! --------------------
//!
//! self.w_preview = w_preview + drag
//! ================ DRAGGING LEFT =======================================
//!
//!                       ------------
//! dragging this left -> |   |      |
//!                       |   |      |
//!                       ------------
//! leads to:
//! -------------------
//! | list     |      |
//! |          |      |
//! -------------------
//! ```

use std::{any::type_name, cell::Cell, marker::PhantomData, rc::Rc};

use gpui::{
    Bounds, ClickEvent, Context, CursorStyle, DragMoveEvent, Edges, MouseButton, Point, Stateful,
    Styled, Window, point,
};
use ui::prelude::*;

use crate::shape::{Centered, PositionAndShape, Shape, SizeBounds};
use crate::{Picker, PickerDelegate, preview::Layout};

pub struct DragPreview;

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

struct ResizeDrag<S> {
    shape_before: PositionAndShape,
    phantom_data: PhantomData<S>,
    /// Where the pointer was pressed on the handle.
    pressed_at: Rc<Cell<Point<Pixels>>>,
    /// How far each edge of the picker can move out before it leaves the
    /// window.
    room: Edges<Pixels>,
}

/// How close to the window's edges resizing can take a picker.
const WINDOW_MARGIN: Pixels = px(8.);

/// How far each edge of a picker drawn at `bounds` can move out before it
/// leaves the window. Beyond that, a picker its owner keeps in the window
/// would be pushed back in, moving the edges the user isn't dragging.
fn room_in_window(bounds: Option<Bounds<Pixels>>, window: &Window) -> Edges<Pixels> {
    let Some(bounds) = bounds else {
        return Edges::all(Pixels::MAX);
    };
    let viewport = window.viewport_size();
    Edges {
        top: (bounds.top() - WINDOW_MARGIN).max(Pixels::ZERO),
        right: (viewport.width - WINDOW_MARGIN - bounds.right()).max(Pixels::ZERO),
        bottom: (viewport.height - WINDOW_MARGIN - bounds.bottom()).max(Pixels::ZERO),
        left: (bounds.left() - WINDOW_MARGIN).max(Pixels::ZERO),
    }
}

pub(crate) trait Side: Copy + 'static {
    fn id() -> &'static str {
        type_name::<Self>()
    }
    /// The thickness of the grab strip along the picker's edge.
    ///
    /// Expressed in rems so it scales with the user's UI font size.
    fn handle_width(window: &Window) -> Pixels {
        rems(0.375).to_pixels(window.rem_size())
    }
    fn handle_offset(window: &Window) -> Pixels {
        Self::handle_width(window) / 2.0
    }
    /// How far the grab strip is inset from the top and bottom corners so it doesn't overlap the
    /// corner resize handles.
    fn corner_clearance(window: &Window) -> Pixels {
        rems(1.125).to_pixels(window.rem_size())
    }
    /// The resize cursor for this side's handle.
    fn cursor(&self) -> CursorStyle;
    /// Places and sizes the grab strip along this side's edge.
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        shape: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div>;
    /// The shape a drag of this side starts from.
    fn drag_start(&self, shape: PositionAndShape) -> PositionAndShape {
        shape
    }
    /// Limits a drag by `movement` to what keeps the edges this side moves
    /// out in the window, which leaves them `room`.
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels>;
    fn current_position_and_shape(
        &self,
        shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape;
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    );
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, window: &Window);
}

/// Places a side handle along the left or right edge, clear of the corner
/// handles, which sit at the bottom, or at the top for a picker pinned to its
/// bottom edge.
fn position_along_side<S: Side>(
    div: gpui::Stateful<Div>,
    pinned_to_bottom: bool,
    window: &Window,
) -> gpui::Stateful<Div> {
    let clearance = S::corner_clearance(window);
    if pinned_to_bottom {
        div.top(clearance).bottom_0()
    } else {
        div.top_0().bottom(clearance)
    }
}

/// An edge or corner whose vertical drag resizes the whole picker.
#[derive(Clone, Copy)]
pub(crate) struct Edge {
    pub(crate) layout: Layout,
    /// The results fit their content (see `Picker::fit_results_to_content`),
    /// so resizing the picker's height resizes the preview below them.
    pub(crate) fit: bool,
}

impl Edge {
    /// Moves the bottom edge by `movement`, with the preview below growing
    /// with it.
    fn move_bottom(&self, shape: &mut PositionAndShape, movement: Pixels) {
        if let Layout::Below = self.layout {
            shape.preview += movement;
        }
        shape.bottom += movement;
    }

    fn reset_height(&self, shape: &mut Shape, default: &Centered) {
        shape.reset_height(default);
        if self.fit {
            shape.reset_preview(default);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Left {
    pub(crate) pinned_to_bottom: bool,
}
impl Side for Left {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x.max(-room.left), movement.y)
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeColumn
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        position_along_side::<Self>(div, self.pinned_to_bottom, window)
            .w(Self::handle_width(window))
            .left(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        shape_before.left += mouse_movement.x;
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_left_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        shape.reset_width(default);
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Right {
    pub(crate) layout: Layout,
    pub(crate) pinned_to_bottom: bool,
}
impl Side for Right {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x.min(room.right), movement.y)
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeColumn
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        position_along_side::<Self>(div, self.pinned_to_bottom, window)
            .w(Self::handle_width(window))
            .right(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        if let Layout::Right = self.layout {
            shape_before.preview += mouse_movement.x;
        }
        shape_before.right += mouse_movement.x;
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_right_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        shape.reset_width(default);
    }
}

/// The results' height as last drawn, for a divider above a preview when the
/// results fit their content.
#[derive(Clone, Copy)]
pub(crate) struct FitContent {
    pub(crate) results_height: Pixels,
    /// The picker's owner anchors it by its bottom edge.
    pub(crate) pinned_to_bottom: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Middle(pub(crate) Layout, pub(crate) Option<FitContent>);
impl Middle {
    /// Whether dragging the divider caps the results' height and leaves the
    /// preview's alone. A picker pinned to its bottom edge keeps its height
    /// instead, so the divider stays under the pointer.
    fn caps_results(&self) -> bool {
        self.1.is_some_and(|fit| !fit.pinned_to_bottom)
    }
}
impl Side for Middle {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        // Only capping the results moves an outer edge, the bottom one.
        if self.caps_results() {
            point(movement.x, movement.y.min(room.bottom))
        } else {
            movement
        }
    }
    fn cursor(&self) -> CursorStyle {
        match self.0 {
            Layout::Hidden => {
                unreachable!("This resize handle is not drawn when the preview is hidden")
            }
            Layout::Below => CursorStyle::ResizeRow,
            Layout::Right => CursorStyle::ResizeColumn,
        }
    }

    fn position(
        &self,
        div: gpui::Stateful<Div>,
        shape: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        match self.0 {
            Layout::Hidden => {
                unreachable!("This resize handle is not drawn when the preview is hidden")
            }
            Layout::Below => div
                .left(Self::corner_clearance(window))
                .right(Self::corner_clearance(window))
                .h(Self::handle_width(window))
                .bottom(shape.preview - Self::handle_offset(window)),
            Layout::Right => div
                .top_0()
                .bottom(Self::corner_clearance(window))
                .w(Self::handle_width(window))
                .right(shape.preview - Self::handle_offset(window)),
        }
    }

    fn drag_start(&self, mut shape: PositionAndShape) -> PositionAndShape {
        // Start from the results as drawn, which can be shorter than the
        // shape allows, so the divider follows the pointer right away.
        if let (Layout::Below, Some(fit)) = (self.0, self.1) {
            shape.bottom = shape.top + fit.results_height + shape.preview;
        }
        shape
    }

    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        match self.0 {
            Layout::Hidden => {
                unreachable!("This resize handle is not drawn when the preview is hidden")
            }
            Layout::Below if self.caps_results() => shape_before.bottom += mouse_movement.y,
            Layout::Below => shape_before.preview -= mouse_movement.y,
            Layout::Right => shape_before.preview -= mouse_movement.x,
        }
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        if self.caps_results() {
            bounds.clamp_results_height(working, window);
        } else {
            // The divider only moves the preview; the outer edges are unchanged.
            bounds.clamp_divider(working, layout, window);
        }
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, window: &Window) {
        if self.1.is_some() {
            shape.reset_height(default);
            shape.reset_preview(default);
        } else {
            shape.center_divider(self.0, window);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Bottom(pub(crate) Edge);
impl Side for Bottom {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x, movement.y.min(room.bottom))
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeRow
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        div.left(Self::corner_clearance(window))
            .right(Self::corner_clearance(window))
            .h(Self::handle_width(window))
            .bottom(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        self.0.move_bottom(&mut shape_before, mouse_movement.y);
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_bottom_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        self.0.reset_height(shape, default);
    }
}

/// The top edge of a picker its owner anchors by the bottom edge, so a taller
/// picker grows upwards.
#[derive(Clone, Copy)]
pub(crate) struct Top(pub(crate) Edge);
impl Side for Top {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x, movement.y.max(-room.top))
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeRow
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        div.left(Self::corner_clearance(window))
            .right(Self::corner_clearance(window))
            .h(Self::handle_width(window))
            .top(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        self.0.move_bottom(&mut shape_before, -mouse_movement.y);
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_bottom_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        self.0.reset_height(shape, default);
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LeftCorner(pub(crate) Edge);
impl Side for LeftCorner {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x.max(-room.left), movement.y.min(room.bottom))
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeUpRightDownLeft
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        div.w(Self::handle_width(window))
            .h(Self::handle_width(window))
            .left(-Self::handle_offset(window))
            .bottom(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        match self.0.layout {
            Layout::Hidden => (),
            Layout::Below => shape_before.preview += mouse_movement.y,
            Layout::Right => shape_before.preview += mouse_movement.x,
        }
        shape_before.left += mouse_movement.x;
        shape_before.bottom += mouse_movement.y;
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_left_edge(working, layout, window);
        bounds.clamp_bottom_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        shape.reset_width(default);
        self.0.reset_height(shape, default);
    }
}
#[derive(Clone, Copy)]
pub(crate) struct RightCorner(pub(crate) Edge);
impl Side for RightCorner {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x.min(room.right), movement.y.min(room.bottom))
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeUpLeftDownRight
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        div.w(Self::handle_width(window))
            .h(Self::handle_width(window))
            .right(-Self::handle_offset(window))
            .bottom(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        match self.0.layout {
            Layout::Hidden => (),
            Layout::Below => shape_before.preview += mouse_movement.y,
            Layout::Right => shape_before.preview += mouse_movement.x,
        }
        shape_before.right += mouse_movement.x;
        shape_before.bottom += mouse_movement.y;
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_right_edge(working, layout, window);
        bounds.clamp_bottom_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        shape.reset_width(default);
        self.0.reset_height(shape, default);
    }
}

/// The top left corner of a picker pinned to its bottom edge, see [`Top`].
#[derive(Clone, Copy)]
pub(crate) struct TopLeftCorner(pub(crate) Edge);
impl Side for TopLeftCorner {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x.max(-room.left), movement.y.max(-room.top))
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeUpLeftDownRight
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        div.w(Self::handle_width(window))
            .h(Self::handle_width(window))
            .left(-Self::handle_offset(window))
            .top(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        self.0.move_bottom(&mut shape_before, -mouse_movement.y);
        shape_before.left += mouse_movement.x;
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_left_edge(working, layout, window);
        bounds.clamp_bottom_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        shape.reset_width(default);
        self.0.reset_height(shape, default);
    }
}

/// The top right corner of a picker pinned to its bottom edge, see [`Top`].
#[derive(Clone, Copy)]
pub(crate) struct TopRightCorner(pub(crate) Edge);
impl Side for TopRightCorner {
    fn keep_in_window(&self, movement: Point<Pixels>, room: Edges<Pixels>) -> Point<Pixels> {
        point(movement.x.min(room.right), movement.y.max(-room.top))
    }
    fn cursor(&self) -> CursorStyle {
        CursorStyle::ResizeUpRightDownLeft
    }
    fn position(
        &self,
        div: gpui::Stateful<Div>,
        _: PositionAndShape,
        window: &Window,
    ) -> gpui::Stateful<Div> {
        div.w(Self::handle_width(window))
            .h(Self::handle_width(window))
            .right(-Self::handle_offset(window))
            .top(-Self::handle_offset(window))
    }
    fn current_position_and_shape(
        &self,
        mut shape_before: PositionAndShape,
        mouse_movement: Point<Pixels>,
    ) -> PositionAndShape {
        self.0.move_bottom(&mut shape_before, -mouse_movement.y);
        if let Layout::Right = self.0.layout {
            shape_before.preview += mouse_movement.x;
        }
        shape_before.right += mouse_movement.x;
        shape_before
    }
    fn clamp(
        &self,
        working: &mut PositionAndShape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        window: &Window,
    ) {
        bounds.clamp_right_edge(working, layout, window);
        bounds.clamp_bottom_edge(working, layout, window);
        bounds.clamp_divider(working, layout, window);
    }
    fn revert_to_default_size(&self, shape: &mut Shape, default: &Centered, _window: &Window) {
        shape.reset_width(default);
        self.0.reset_height(shape, default);
    }
}

impl<S: Side> ResizeDrag<S> {
    fn start_new(
        side: &S,
        shape: Shape,
        bounds: &SizeBounds,
        layout: Option<Layout>,
        pressed_at: Rc<Cell<Point<Pixels>>>,
        room: Edges<Pixels>,
        window: &mut Window,
    ) -> Self {
        Self {
            pressed_at,
            room,
            // Before rendering we always clamp so the current shape may not be
            // within SizeBounds so use a clamped one
            shape_before: side.drag_start(shape.clamped_position_and_size(layout, bounds, window)),
            phantom_data: PhantomData,
        }
    }
}

impl<D: PickerDelegate> Picker<D> {
    /// Resizes the picker modal by dragging the handle on the given side or corner
    pub(crate) fn render_resize<S: Side>(
        &self,
        side: S,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        render_resize_handle(
            side,
            self.shape,
            &self.size_bounds,
            self.preview_layout_rendered(window),
            room_in_window(self.drawn_bounds.get(), window),
            self.resize_pressed_at.clone(),
            window,
        )
        .on_drag_move::<ResizeDrag<S>>(cx.listener(
            move |picker, event: &DragMoveEvent<ResizeDrag<S>>, window, cx| {
                let drag = event.drag(cx);
                let delta =
                    side.keep_in_window(event.event.position - drag.pressed_at.get(), drag.room);
                let mut working = side.current_position_and_shape(drag.shape_before, delta);
                side.clamp(
                    &mut working,
                    &picker.size_bounds,
                    picker.preview_layout_rendered(window),
                    window,
                );
                picker.shape = Shape::Resizing(working);
                cx.notify();
            },
        ))
        .on_click(cx.listener(move |picker, event: &ClickEvent, window, cx| {
            picker.reset_size_to_default_on_double_click(side, event, window, cx)
        }))
    }

    fn reset_size_to_default_on_double_click<S: Side>(
        &mut self,
        side: S,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Picker<D>>,
    ) {
        if event.click_count() < 2 {
            return;
        }
        side.revert_to_default_size(&mut self.shape, &self.default_shape, window);
        let pos = self.shape.clamped_position_and_size(
            self.preview_layout_rendered(window),
            &self.size_bounds,
            window,
        );
        self.shape = Shape::Resizing(pos);
        cx.notify();
    }
}

#[inline(never)]
#[track_caller]
fn render_resize_handle<S: Side>(
    side: S,
    shape: Shape,
    bounds: &SizeBounds,
    layout: Option<Layout>,
    room: Edges<Pixels>,
    pressed_at: Rc<Cell<Point<Pixels>>>,
    window: &mut Window,
) -> Stateful<Div> {
    div()
        .id(S::id())
        .debug_selector(|| S::id().to_string())
        .absolute()
        .cursor(side.cursor())
        .map(|handle| {
            side.position(
                handle,
                shape.clamped_position_and_size(layout, bounds, window),
                window,
            )
        })
        .block_mouse_except_scroll()
        .on_mouse_down(MouseButton::Left, {
            let pressed_at = pressed_at.clone();
            move |event, window, cx| {
                pressed_at.set(event.position);
                window.prevent_default();
                cx.stop_propagation();
            }
        })
        .on_drag(
            ResizeDrag::<S>::start_new(&side, shape, bounds, layout, pressed_at, room, window),
            |_, _, _, cx| cx.new(|_| DragPreview),
        )
}
