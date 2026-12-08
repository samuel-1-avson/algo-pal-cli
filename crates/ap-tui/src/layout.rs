//! Tiling layout: a split tree, deterministic geometry, and mouse hit-testing.
//!
//! The layout of one tab is a binary tree of splits. Every split carries an
//! axis and a ratio in per-mille units (`1000` means the first child would
//! take the whole area), so all geometry is integer arithmetic and produces
//! the same rectangles on every platform and every run.
//!
//! Two pure functions produce every rectangle the application uses:
//!
//! - [`frame_regions`] divides the viewport into status bar, optional tab bar,
//!   navigation rail, pane body, and footer.
//! - [`LayoutTree::geometry`] solves the split tree inside that body.
//!
//! [`crate::render`] draws into those rectangles and [`crate::state`]
//! hit-tests mouse positions against the same ones, so the picture and the hit
//! map can never disagree. Nothing here touches a terminal, a clock, or a
//! file.

// The module deliberately names several of its types after itself.
#![allow(clippy::module_name_repetitions)]

use ratatui::layout::{Position, Rect};

use crate::state::PaneId;

/// The axis a split distributes its two children along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Axis {
    /// Children sit side by side, separated by a vertical boundary.
    Horizontal,
    /// Children stack, separated by a horizontal boundary.
    Vertical,
}

impl Axis {
    /// The other axis.
    #[must_use]
    pub const fn flipped(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Horizontal,
        }
    }
}

/// A direction in screen space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Direction {
    /// Toward the left edge.
    Left,
    /// Toward the right edge.
    Right,
    /// Toward the top edge.
    Up,
    /// Toward the bottom edge.
    Down,
}

impl Direction {
    /// The axis this direction moves along.
    #[must_use]
    pub const fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Up | Self::Down => Axis::Vertical,
        }
    }

    /// Whether the direction increases the coordinate on its axis.
    #[must_use]
    pub const fn is_forward(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }

    /// The opposite direction.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }
}

/// A terminal size stored in application state for deterministic geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Viewport {
    /// Columns.
    pub width: u16,
    /// Rows.
    pub height: u16,
}

impl Viewport {
    /// The reference size used before the shell reports a real one.
    pub const DEFAULT_WIDTH: u16 = 80;
    /// The reference height used before the shell reports a real one.
    pub const DEFAULT_HEIGHT: u16 = 24;

    /// Builds a viewport.
    #[must_use]
    pub const fn new(width: u16, height: u16) -> Self {
        Self { width, height }
    }

    /// The whole viewport as a rectangle at the origin.
    #[must_use]
    pub const fn area(self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self::new(Self::DEFAULT_WIDTH, Self::DEFAULT_HEIGHT)
    }
}

/// Width of the compact workspace navigation rail.
pub const RAIL_WIDTH: u16 = 5;
/// Width of the expanded, labelled navigation rail.
pub const RAIL_EXPANDED_WIDTH: u16 = 20;
/// Rows of the optional block-clock header.
pub const HEADER_HEIGHT: u16 = 3;
/// Rows the body keeps before optional chrome rows are given away.
const MIN_BODY_ROWS: u16 = 6;
/// Columns the body keeps before an expanded rail falls back to compact.
const MIN_BODY_COLS: u16 = 40;

/// Smallest width a pane is solved to when the body has room for it.
///
/// Two border cells plus enough room for a short title and a value. Manual
/// resizes and loaded profiles can ask for less; the solver refuses (`B-15`,
/// `B-19`), so no pane degenerates into an empty box.
pub const MIN_PANE_COLS: u16 = 10;
/// Smallest height a pane is solved to when the body has room for it: two
/// border rows plus one content row.
pub const MIN_PANE_ROWS: u16 = 3;

/// The fixed regions of one frame.
///
/// Every rectangle is derived from the viewport by [`frame_regions_with`], so
/// a render pass and a mouse hit-test at the same viewport see identical
/// cells. Top to bottom: status bar, optional block-clock header, optional
/// telemetry strip, optional tab bar, rail beside the pane body, footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRegions {
    /// One-row status bar at the top.
    pub status: Rect,
    /// Three-row block-clock header, when requested and the viewport is large.
    pub header: Option<Rect>,
    /// One-row telemetry strip, when requested and the body keeps its rows.
    pub telemetry: Option<Rect>,
    /// One-row tab bar below the status bar, when the workspace has tabs.
    pub tabs: Option<Rect>,
    /// The workspace navigation rail.
    pub rail: Rect,
    /// The pane body to the right of the rail.
    pub body: Rect,
    /// One-row footer at the bottom.
    pub footer: Rect,
}

/// The optional chrome a frame asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameOptions {
    /// Draw the tab bar (the workspace has several tabs).
    pub show_tabs: bool,
    /// Draw the one-row telemetry strip.
    pub telemetry: bool,
    /// Draw the three-row block-clock header.
    pub header: bool,
    /// Requested rail width ([`RAIL_WIDTH`] or [`RAIL_EXPANDED_WIDTH`]).
    pub rail_width: u16,
}

impl Default for FrameOptions {
    fn default() -> Self {
        Self {
            show_tabs: false,
            telemetry: false,
            header: false,
            rail_width: RAIL_WIDTH,
        }
    }
}

/// Divides a viewport into the fixed chrome regions with only the tab bar
/// optional: no header, no telemetry strip, compact rail.
#[must_use]
pub fn frame_regions(viewport: Viewport, show_tabs: bool) -> FrameRegions {
    frame_regions_with(
        viewport,
        FrameOptions {
            show_tabs,
            ..FrameOptions::default()
        },
    )
}

/// Divides a viewport into the chrome regions.
///
/// Optional rows are granted top to bottom (header, telemetry, tabs) only
/// while the body keeps at least six rows; the tab bar keeps its historical
/// rule of needing two middle rows. An expanded rail falls back to the
/// compact width when the body would drop below 40 columns, so the chrome
/// never squeezes the panes into unreadable slivers.
#[must_use]
pub fn frame_regions_with(viewport: Viewport, options: FrameOptions) -> FrameRegions {
    let status_height = viewport.height.min(1);
    let footer_height = u16::from(viewport.height >= 2);
    let mut top = status_height;
    let mut middle = viewport
        .height
        .saturating_sub(status_height.saturating_add(footer_height));

    let mut take = |rows: u16, wanted: bool, keep: u16| -> Option<Rect> {
        if wanted && middle >= rows.saturating_add(keep) {
            let rect = Rect::new(0, top, viewport.width, rows);
            top = top.saturating_add(rows);
            middle -= rows;
            Some(rect)
        } else {
            None
        }
    };
    let header = take(HEADER_HEIGHT, options.header, MIN_BODY_ROWS);
    let telemetry = take(1, options.telemetry, MIN_BODY_ROWS);
    let tabs = take(1, options.show_tabs, 1);

    let requested = options.rail_width.max(1);
    let rail_width =
        if requested > RAIL_WIDTH && viewport.width.saturating_sub(requested) < MIN_BODY_COLS {
            RAIL_WIDTH
        } else {
            requested
        }
        .min(viewport.width);
    let body_width = viewport.width.saturating_sub(rail_width);

    FrameRegions {
        status: Rect::new(0, 0, viewport.width, status_height),
        header,
        telemetry,
        tabs,
        rail: Rect::new(0, top, rail_width, middle),
        body: Rect::new(rail_width, top, body_width, middle),
        footer: if footer_height == 1 {
            Rect::new(0, viewport.height.saturating_sub(1), viewport.width, 1)
        } else {
            Rect::new(0, 0, 0, 0)
        },
    }
}

/// Stable identity of one split node.
///
/// Ids are assigned when a tree is built and survive swaps and ratio changes,
/// which is what lets a mouse drag keep resizing the split it grabbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SplitId(u16);

impl SplitId {
    /// Wraps a tree-local split index.
    #[must_use]
    pub const fn new(index: u16) -> Self {
        Self(index)
    }

    /// The tree-local index.
    #[must_use]
    pub const fn index(self) -> u16 {
        self.0
    }
}

/// Minimum and maximum cell bounds on the first child of a split.
///
/// Bounds keep sidebars readable without over-expanding them on ultrawide
/// terminals, while preserving at least `min_second` cells for the opposite
/// child. User-driven resizes clear bounds so manual drags have the full range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SplitBounds {
    /// Minimum cells given to the first child when space permits.
    pub min_first: u16,
    /// Optional maximum cells given to the first child.
    pub max_first: Option<u16>,
    /// Minimum cells reserved for the second child when space permits.
    pub min_second: u16,
}

impl SplitBounds {
    /// No content bounds beyond keeping both children at least one cell wide.
    pub const UNCONSTRAINED: Self = Self {
        min_first: 1,
        max_first: None,
        min_second: 1,
    };
}

impl Default for SplitBounds {
    fn default() -> Self {
        Self::UNCONSTRAINED
    }
}

/// One split node: two children and the share the first child receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    /// Stable identity used by resize drags.
    pub id: SplitId,
    /// The axis the children are distributed along.
    pub axis: Axis,
    /// Share of the area given to `first`, in per-mille.
    pub ratio: u16,
    /// Content-sizing bounds applied during layout solving.
    pub bounds: SplitBounds,
    /// Left or top child.
    pub first: Box<LayoutNode>,
    /// Right or bottom child.
    pub second: Box<LayoutNode>,
}

impl Split {
    pub(crate) fn new(
        id: SplitId,
        axis: Axis,
        ratio: u16,
        first: LayoutNode,
        second: LayoutNode,
    ) -> Self {
        Self::with_bounds(id, axis, ratio, SplitBounds::UNCONSTRAINED, first, second)
    }

    pub(crate) fn with_bounds(
        id: SplitId,
        axis: Axis,
        ratio: u16,
        bounds: SplitBounds,
        first: LayoutNode,
        second: LayoutNode,
    ) -> Self {
        Self {
            id,
            axis,
            ratio,
            bounds,
            first: Box::new(first),
            second: Box::new(second),
        }
    }
}

/// A node of the tiling tree: either a pane or a split.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayoutNode {
    /// A leaf holding one pane.
    Pane(PaneId),
    /// An interior node dividing its area between two children.
    Split(Split),
}

impl LayoutNode {
    fn contains(&self, pane: PaneId) -> bool {
        match self {
            Self::Pane(id) => *id == pane,
            Self::Split(split) => split.first.contains(pane) || split.second.contains(pane),
        }
    }

    fn collect(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Pane(id) => out.push(*id),
            Self::Split(split) => {
                split.first.collect(out);
                split.second.collect(out);
            }
        }
    }

    fn replace(&mut self, from: PaneId, to: PaneId) -> bool {
        match self {
            Self::Pane(id) if *id == from => {
                *id = to;
                true
            }
            Self::Pane(_) => false,
            Self::Split(split) => split.first.replace(from, to) || split.second.replace(from, to),
        }
    }
}

/// Default share of the main pane in a three-pane layout.
pub const DEFAULT_RATIO: u16 = 620;
/// Default share of the top pane in the side column.
pub const DEFAULT_SIDE_RATIO: u16 = 500;
/// Smallest ratio a split may hold, so neither pane disappears.
pub const MIN_RATIO: u16 = 100;
/// Largest ratio a split may hold, so neither pane disappears.
pub const MAX_RATIO: u16 = 900;
/// Ratio change applied by one keyboard resize step (2.5%).
pub const RESIZE_STEP: u16 = 25;

/// A tiling tree with stable split ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutTree {
    root: LayoutNode,
    split_count: u16,
}

impl LayoutTree {
    /// The default three-pane layout shared by every workspace:
    ///
    /// ```text
    /// ┌────────────┬────────┐
    /// │            │ pane 1 │
    /// │   pane 0   ├────────┤
    /// │            │ pane 2 │
    /// └────────────┴────────┘
    /// ```
    #[must_use]
    pub fn three_pane_default() -> Self {
        let side = LayoutNode::Split(Split::new(
            SplitId::new(1),
            Axis::Vertical,
            DEFAULT_SIDE_RATIO,
            LayoutNode::Pane(PaneId::new(1)),
            LayoutNode::Pane(PaneId::new(2)),
        ));
        let root = LayoutNode::Split(Split::new(
            SplitId::new(0),
            Axis::Horizontal,
            DEFAULT_RATIO,
            LayoutNode::Pane(PaneId::new(0)),
            side,
        ));
        Self {
            root,
            split_count: 2,
        }
    }

    /// A tree holding one pane and no splits.
    #[must_use]
    pub fn single(pane: PaneId) -> Self {
        Self {
            root: LayoutNode::Pane(pane),
            split_count: 0,
        }
    }

    /// A hero-first three-pane layout for Research: Backtest and Strategy Lab
    /// stacked in a bounded left sidebar, with the Report filling the hero
    /// column on the right (`B-19`).
    ///
    /// ```text
    /// ┌──────────┬──────────────────────┐
    /// │  pane 0  │                      │
    /// ├──────────┤       pane 2         │
    /// │  pane 1  │      (Report)        │
    /// └──────────┴──────────────────────┘
    /// ```
    #[must_use]
    pub fn research_hero_default() -> Self {
        let sidebar = LayoutNode::Split(Split::with_bounds(
            SplitId::new(1),
            Axis::Vertical,
            460,
            SplitBounds {
                min_first: 9,
                max_first: None,
                min_second: 9,
            },
            LayoutNode::Pane(PaneId::new(0)),
            LayoutNode::Pane(PaneId::new(1)),
        ));
        let root = LayoutNode::Split(Split::with_bounds(
            SplitId::new(0),
            Axis::Horizontal,
            300,
            SplitBounds {
                min_first: 28,
                max_first: Some(58),
                min_second: 30,
            },
            sidebar,
            LayoutNode::Pane(PaneId::new(2)),
        ));
        Self {
            root,
            split_count: 2,
        }
    }

    /// A hero-first five-pane Markets layout: bounded Watchlist and Calendar
    /// on the left, primary Chart hero in the center-top flanked by Order Book,
    /// and a wide News strip below (`B-15`).
    ///
    /// ```text
    /// ┌──────────┬─────────────────┬────────┐
    /// │  pane 0  │     pane 1      │ pane 2 │
    /// ├──────────┤    (Chart)      │ (Book) │
    /// │  pane 4  ├─────────────────┴────────┤
    /// │ (Cal)    │         pane 3 (News)    │
    /// └──────────┴──────────────────────────┘
    /// ```
    #[must_use]
    pub fn markets_hero_default() -> Self {
        let left = LayoutNode::Split(Split::with_bounds(
            SplitId::new(1),
            Axis::Vertical,
            620,
            SplitBounds {
                min_first: 13,
                max_first: None,
                min_second: 6,
            },
            LayoutNode::Pane(PaneId::new(0)),
            LayoutNode::Pane(PaneId::new(4)),
        ));
        // 690‰ keeps the Order Book at ≥ 42 columns (its price-column tier)
        // at 200×60 with the labelled rail and telemetry strip on; at 80×24
        // the book's 20-cell minimum still decides the split (UI-M1, D-039).
        let top_hero = LayoutNode::Split(Split::with_bounds(
            SplitId::new(3),
            Axis::Horizontal,
            690,
            SplitBounds {
                min_first: 26,
                max_first: None,
                min_second: 20,
            },
            LayoutNode::Pane(PaneId::new(1)),
            LayoutNode::Pane(PaneId::new(2)),
        ));
        let right = LayoutNode::Split(Split::with_bounds(
            SplitId::new(2),
            Axis::Vertical,
            740,
            SplitBounds {
                min_first: 14,
                max_first: None,
                min_second: 6,
            },
            top_hero,
            LayoutNode::Pane(PaneId::new(3)),
        ));
        let root = LayoutNode::Split(Split::with_bounds(
            SplitId::new(0),
            Axis::Horizontal,
            240,
            SplitBounds {
                min_first: 22,
                max_first: Some(46),
                min_second: 40,
            },
            left,
            right,
        ));
        Self {
            root,
            split_count: 4,
        }
    }

    /// A five-pane Market layout (legacy wrapper over [`Self::markets_hero_default`]).
    #[must_use]
    pub fn five_pane_default() -> Self {
        Self::markets_hero_default()
    }

    /// The root node.
    #[must_use]
    pub const fn root(&self) -> &LayoutNode {
        &self.root
    }

    /// Reconstructs a validated tree from an arbitrary [`LayoutNode`] root,
    /// reassigning sequential split ids in pre-order traversal.
    ///
    /// # Errors
    ///
    /// Returns a static reason when any split ratio is outside
    /// `MIN_RATIO..=MAX_RATIO`, split count overflows `u16`, or any [`PaneId`]
    /// appears more than once.
    pub fn from_root(mut root: LayoutNode) -> Result<Self, &'static str> {
        let mut next_split: u16 = 0;
        let mut seen_panes = Vec::new();
        reindex_and_validate(&mut root, &mut next_split, &mut seen_panes)?;
        Ok(Self {
            root,
            split_count: next_split,
        })
    }

    /// Number of splits in the tree.
    #[must_use]
    pub const fn split_count(&self) -> u16 {
        self.split_count
    }

    /// Whether `pane` appears exactly once in the tree.
    #[must_use]
    pub fn contains(&self, pane: PaneId) -> bool {
        self.root.contains(pane)
    }

    /// Every pane in pre-order (left/top before right/bottom).
    #[must_use]
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::with_capacity(usize::from(self.split_count) + 1);
        self.root.collect(&mut ids);
        ids
    }

    /// Swaps the positions of two panes, keeping their identities.
    ///
    /// Returns `false` when either pane is absent or both are the same.
    pub fn swap(&mut self, first: PaneId, second: PaneId) -> bool {
        if first == second || !self.contains(first) || !self.contains(second) {
            return false;
        }
        // A sentinel id that no leaf can hold makes the three-way swap safe
        // without borrowing two leaves mutably at once.
        let sentinel = PaneId::new(usize::MAX);
        let moved = self.root.replace(first, sentinel)
            && self.root.replace(second, first)
            && self.root.replace(sentinel, second);
        debug_assert!(moved, "both panes were present");
        moved
    }

    /// The ratio of one split, or `None` when the id is unknown.
    #[must_use]
    pub fn ratio_of(&self, split: SplitId) -> Option<u16> {
        find_split(&self.root, split).map(|node| node.ratio)
    }

    /// Sets one split's ratio, clamped to [`MIN_RATIO`]..=[`MAX_RATIO`].
    ///
    /// Manual ratio updates clear content bounds so keyboard/mouse resizes
    /// keep the full `[MIN_RATIO, MAX_RATIO]` range.
    ///
    /// Returns `false` when the id is unknown.
    pub fn set_ratio(&mut self, split: SplitId, ratio: u16) -> bool {
        match find_split_mut(&mut self.root, split) {
            Some(node) => {
                node.ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
                node.bounds = SplitBounds::UNCONSTRAINED;
                true
            }
            None => false,
        }
    }

    /// The deepest split on `axis` that contains `pane`.
    #[must_use]
    pub fn deepest_split(&self, pane: PaneId, axis: Axis) -> Option<SplitId> {
        deepest_split(&self.root, pane, axis)
    }

    /// Moves the boundary of the nearest split containing the focused pane.
    ///
    /// Returns `true` when the ratio changed. A no-op at a clamp bound or when
    /// the tree has no split on the requested axis.
    pub fn resize_focused(&mut self, focus: PaneId, direction: Direction) -> bool {
        let Some(split) = self.deepest_split(focus, direction.axis()) else {
            return false;
        };
        let Some(current) = self.ratio_of(split) else {
            return false;
        };
        let next = if direction.is_forward() {
            current.saturating_add(RESIZE_STEP)
        } else {
            current.saturating_sub(RESIZE_STEP)
        }
        .clamp(MIN_RATIO, MAX_RATIO);
        if next == current {
            return false;
        }
        self.set_ratio(split, next)
    }

    /// Solves the tree into pane rectangles and divider hit zones.
    ///
    /// When `zoom` names a pane present in the tree, that pane covers the whole
    /// area and no dividers are produced.
    #[must_use]
    pub fn geometry(&self, area: Rect, zoom: Option<PaneId>) -> Geometry {
        if let Some(pane) = zoom
            && self.contains(pane)
        {
            return Geometry {
                panes: vec![PaneRect { pane, area }],
                dividers: Vec::new(),
            };
        }
        let mut geometry = Geometry::default();
        solve(&self.root, area, &mut geometry);
        geometry
    }
}

impl Default for LayoutTree {
    fn default() -> Self {
        Self::three_pane_default()
    }
}

/// One pane and the rectangle it occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneRect {
    /// The pane identity.
    pub pane: PaneId,
    /// The cells the pane owns.
    pub area: Rect,
}

/// A split boundary and the cells that drag it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Divider {
    /// The split this divider drags.
    pub split: SplitId,
    /// The split's axis.
    pub axis: Axis,
    /// Two-cell-wide (or tall) hit zone centred on the boundary.
    pub area: Rect,
    /// The first cell of the second child on the split axis.
    pub boundary: u16,
    /// The whole area of the split, used to turn a cursor position into a
    /// ratio without accumulating rounding error.
    pub outer: Rect,
}

/// A hit-test result inside the pane body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hit {
    /// A pane was hit; `row` is relative to the pane's top edge.
    Pane {
        /// The pane under the cursor.
        pane: PaneId,
        /// Row inside the pane, counting from zero at its top border.
        row: u16,
    },
    /// A split boundary was hit.
    Divider {
        /// The split to resize.
        split: SplitId,
        /// The axis the drag moves along.
        axis: Axis,
    },
}

/// The solved rectangles of one pane body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Geometry {
    /// Pane rectangles in pre-order.
    pub panes: Vec<PaneRect>,
    /// Divider hit zones in pre-order.
    pub dividers: Vec<Divider>,
}

impl Geometry {
    /// The rectangle of one pane, if it is visible.
    #[must_use]
    pub fn pane(&self, pane: PaneId) -> Option<&PaneRect> {
        self.panes.iter().find(|rect| rect.pane == pane)
    }

    /// Resolves a cell to the pane or divider under it.
    ///
    /// Dividers win over panes because their hit zone overlaps the borders of
    /// both neighbours.
    #[must_use]
    pub fn hit_test(&self, position: Position) -> Option<Hit> {
        if let Some(divider) = self
            .dividers
            .iter()
            .find(|divider| divider.area.contains(position))
        {
            return Some(Hit::Divider {
                split: divider.split,
                axis: divider.axis,
            });
        }
        self.panes
            .iter()
            .find(|rect| rect.area.contains(position))
            .map(|rect| Hit::Pane {
                pane: rect.pane,
                row: position.y.saturating_sub(rect.area.y),
            })
    }

    /// The nearest pane in `direction` from `from`, if any.
    ///
    /// Candidates must touch the correct side and overlap on the other axis.
    /// Ties prefer the largest overlap, then the smallest gap, then the lowest
    /// pane id, so navigation is deterministic even in ragged layouts.
    #[must_use]
    pub fn neighbor(&self, from: PaneId, direction: Direction) -> Option<PaneId> {
        let origin = self.pane(from)?.area;
        let mut best: Option<(u32, u32, PaneId)> = None;

        for candidate in &self.panes {
            if candidate.pane == from || candidate.area.is_empty() {
                continue;
            }
            let area = candidate.area;
            let (valid, overlap, gap) = match direction {
                Direction::Left => (
                    area.right() <= origin.left(),
                    overlap_y(origin, area),
                    u32::from(origin.left().saturating_sub(area.right())),
                ),
                Direction::Right => (
                    area.left() >= origin.right(),
                    overlap_y(origin, area),
                    u32::from(area.left().saturating_sub(origin.right())),
                ),
                Direction::Up => (
                    area.bottom() <= origin.top(),
                    overlap_x(origin, area),
                    u32::from(origin.top().saturating_sub(area.bottom())),
                ),
                Direction::Down => (
                    area.top() >= origin.bottom(),
                    overlap_x(origin, area),
                    u32::from(area.top().saturating_sub(origin.bottom())),
                ),
            };
            if !valid || overlap == 0 {
                continue;
            }
            let better = match best {
                None => true,
                Some((best_overlap, best_gap, best_pane)) => {
                    overlap > best_overlap
                        || (overlap == best_overlap
                            && (gap < best_gap || (gap == best_gap && candidate.pane < best_pane)))
                }
            };
            if better {
                best = Some((overlap, gap, candidate.pane));
            }
        }

        best.map(|(_, _, pane)| pane)
    }
}

fn reindex_and_validate(
    node: &mut LayoutNode,
    next_split: &mut u16,
    seen_panes: &mut Vec<PaneId>,
) -> Result<(), &'static str> {
    match node {
        LayoutNode::Pane(id) => {
            if seen_panes.contains(id) {
                return Err("layout tree contains duplicate pane id");
            }
            seen_panes.push(*id);
            Ok(())
        }
        LayoutNode::Split(split) => {
            if !(MIN_RATIO..=MAX_RATIO).contains(&split.ratio) {
                return Err("split ratio must be within 100..=900");
            }
            let id = *next_split;
            *next_split = next_split
                .checked_add(1)
                .ok_or("too many splits in layout tree")?;
            split.id = SplitId::new(id);
            reindex_and_validate(&mut split.first, next_split, seen_panes)?;
            reindex_and_validate(&mut split.second, next_split, seen_panes)
        }
    }
}

/// Lengths of the two children of one split, respecting optional content bounds.
///
/// Integer floor division keeps geometry reproducible. Both children get at
/// least one cell whenever the area holds at least two cells.
fn split_lengths_bounded(total: u16, ratio: u16, bounds: SplitBounds) -> (u16, u16) {
    match total {
        0 => (0, 0),
        1 => (1, 0),
        _ => {
            let raw = u32::from(total) * u32::from(ratio) / 1000;
            let base = u16::try_from(raw).unwrap_or(total - 1).clamp(1, total - 1);
            let low = bounds.min_first.clamp(1, total - 1);
            let high_from_second = total.saturating_sub(bounds.min_second).clamp(1, total - 1);
            let high = bounds
                .max_first
                .map_or(high_from_second, |max_first| {
                    max_first.min(high_from_second)
                })
                .max(low)
                .min(total - 1);
            let first = base.clamp(low, high);
            (first, total - first)
        }
    }
}

/// The smallest extent a subtree can be solved to along `axis` without any
/// pane dropping below [`MIN_PANE_COLS`] × [`MIN_PANE_ROWS`].
fn min_extent(node: &LayoutNode, axis: Axis) -> u16 {
    match node {
        LayoutNode::Pane(_) => match axis {
            Axis::Horizontal => MIN_PANE_COLS,
            Axis::Vertical => MIN_PANE_ROWS,
        },
        LayoutNode::Split(split) => {
            let first = min_extent(&split.first, axis);
            let second = min_extent(&split.second, axis);
            if split.axis == axis {
                first.saturating_add(second)
            } else {
                first.max(second)
            }
        }
    }
}

/// [`split_lengths_bounded`] plus the pane-size floors (`B-15`, `B-19`).
///
/// When the area can hold both subtrees' floors, the floors win over the
/// ratio and over content bounds, so a manual resize or a hand-edited
/// profile can never collapse a pane to its border. When it cannot, the area
/// is shared in proportion to the floors, so both sides shrink together and
/// neither becomes zero cells wide.
fn split_lengths_guarded(
    total: u16,
    ratio: u16,
    bounds: SplitBounds,
    floor_first: u16,
    floor_second: u16,
) -> (u16, u16) {
    let (first, _) = split_lengths_bounded(total, ratio, bounds);
    if total < 2 {
        return (first, total - first);
    }
    let floors = u32::from(floor_first) + u32::from(floor_second);
    let first = if u32::from(total) >= floors {
        first.clamp(floor_first, total - floor_second)
    } else {
        let share = u32::from(total) * u32::from(floor_first) / floors.max(1);
        u16::try_from(share).unwrap_or(1).clamp(1, total - 1)
    };
    (first, total - first)
}

#[cfg(test)]
fn split_lengths(total: u16, ratio: u16) -> (u16, u16) {
    split_lengths_bounded(total, ratio, SplitBounds::UNCONSTRAINED)
}

fn overlap_x(a: Rect, b: Rect) -> u32 {
    let start = a.left().max(b.left());
    let end = a.right().min(b.right());
    u32::from(end.saturating_sub(start))
}

fn overlap_y(a: Rect, b: Rect) -> u32 {
    let start = a.top().max(b.top());
    let end = a.bottom().min(b.bottom());
    u32::from(end.saturating_sub(start))
}

fn solve(node: &LayoutNode, area: Rect, geometry: &mut Geometry) {
    match node {
        LayoutNode::Pane(pane) => geometry.panes.push(PaneRect { pane: *pane, area }),
        LayoutNode::Split(split) => {
            let (first, second, divider) = split_areas(split, area);
            if let Some(divider) = divider {
                geometry.dividers.push(divider);
            }
            solve(&split.first, first, geometry);
            solve(&split.second, second, geometry);
        }
    }
}

fn split_areas(split: &Split, area: Rect) -> (Rect, Rect, Option<Divider>) {
    match split.axis {
        Axis::Horizontal => {
            let (first_width, second_width) = split_lengths_guarded(
                area.width,
                split.ratio,
                split.bounds,
                min_extent(&split.first, Axis::Horizontal),
                min_extent(&split.second, Axis::Horizontal),
            );
            let boundary = area.x.saturating_add(first_width);
            let first = Rect::new(area.x, area.y, first_width, area.height);
            let second = Rect::new(boundary, area.y, second_width, area.height);
            let divider =
                (area.width >= 2 && first_width > 0 && second_width > 0).then(|| Divider {
                    split: split.id,
                    axis: Axis::Horizontal,
                    area: Rect::new(boundary.saturating_sub(1), area.y, 2, area.height),
                    boundary,
                    outer: area,
                });
            (first, second, divider)
        }
        Axis::Vertical => {
            let (first_height, second_height) = split_lengths_guarded(
                area.height,
                split.ratio,
                split.bounds,
                min_extent(&split.first, Axis::Vertical),
                min_extent(&split.second, Axis::Vertical),
            );
            let boundary = area.y.saturating_add(first_height);
            let first = Rect::new(area.x, area.y, area.width, first_height);
            let second = Rect::new(area.x, boundary, area.width, second_height);
            let divider =
                (area.height >= 2 && first_height > 0 && second_height > 0).then(|| Divider {
                    split: split.id,
                    axis: Axis::Vertical,
                    area: Rect::new(area.x, boundary.saturating_sub(1), area.width, 2),
                    boundary,
                    outer: area,
                });
            (first, second, divider)
        }
    }
}

fn find_split(node: &LayoutNode, split: SplitId) -> Option<&Split> {
    match node {
        LayoutNode::Pane(_) => None,
        LayoutNode::Split(current) => {
            if current.id == split {
                Some(current)
            } else {
                find_split(&current.first, split).or_else(|| find_split(&current.second, split))
            }
        }
    }
}

fn find_split_mut(node: &mut LayoutNode, split: SplitId) -> Option<&mut Split> {
    match node {
        LayoutNode::Pane(_) => None,
        LayoutNode::Split(current) => {
            if current.id == split {
                return Some(current);
            }
            if let Some(found) = find_split_mut(&mut current.first, split) {
                return Some(found);
            }
            find_split_mut(&mut current.second, split)
        }
    }
}

fn deepest_split(node: &LayoutNode, pane: PaneId, axis: Axis) -> Option<SplitId> {
    match node {
        LayoutNode::Pane(_) => None,
        LayoutNode::Split(split) => {
            let child = if split.first.contains(pane) {
                &split.first
            } else if split.second.contains(pane) {
                &split.second
            } else {
                return None;
            };
            deepest_split(child, pane, axis).or_else(|| (split.axis == axis).then_some(split.id))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn split_lengths_are_integer_and_never_starve_a_child() {
        assert_eq!(split_lengths(0, 500), (0, 0));
        assert_eq!(split_lengths(1, 500), (1, 0));
        assert_eq!(split_lengths(75, 620), (46, 29));
        assert_eq!(split_lengths(195, 620), (120, 75));
        assert_eq!(split_lengths(22, 500), (11, 11));
        assert_eq!(split_lengths(58, 500), (29, 29));
        // Extreme ratios still leave the second child one cell.
        assert_eq!(split_lengths(10, 1000), (9, 1));
        assert_eq!(split_lengths(10, 0), (1, 9));
    }

    #[test]
    fn frame_regions_are_exact_at_the_reference_sizes() {
        let small = frame_regions(Viewport::new(80, 24), false);
        assert_eq!(small.status, Rect::new(0, 0, 80, 1));
        assert_eq!(small.rail, Rect::new(0, 1, 5, 22));
        assert_eq!(small.body, Rect::new(5, 1, 75, 22));
        assert_eq!(small.footer, Rect::new(0, 23, 80, 1));
        assert!(small.tabs.is_none());

        let large = frame_regions(Viewport::new(200, 60), false);
        assert_eq!(large.body, Rect::new(5, 1, 195, 58));
        assert_eq!(large.footer, Rect::new(0, 59, 200, 1));

        let with_tabs = frame_regions(Viewport::new(80, 24), true);
        assert_eq!(with_tabs.tabs, Some(Rect::new(0, 1, 80, 1)));
        assert_eq!(with_tabs.body, Rect::new(5, 2, 75, 21));
        assert!(with_tabs.header.is_none() && with_tabs.telemetry.is_none());
    }

    #[test]
    fn optional_chrome_rows_stack_in_order_and_never_starve_the_body() {
        let all = FrameOptions {
            show_tabs: true,
            telemetry: true,
            header: true,
            rail_width: RAIL_EXPANDED_WIDTH,
        };
        let large = frame_regions_with(Viewport::new(200, 60), all);
        assert_eq!(large.header, Some(Rect::new(0, 1, 200, 3)));
        assert_eq!(large.telemetry, Some(Rect::new(0, 4, 200, 1)));
        assert_eq!(large.tabs, Some(Rect::new(0, 5, 200, 1)));
        assert_eq!(large.rail, Rect::new(0, 6, 20, 53));
        assert_eq!(large.body, Rect::new(20, 6, 180, 53));

        // Eight rows (6 middle): neither header nor telemetry can keep 6 body
        // rows; only the tab bar fits (keeping 5 body rows).
        let short = frame_regions_with(Viewport::new(200, 8), all);
        assert!(short.header.is_none());
        assert!(short.telemetry.is_none());
        assert_eq!(short.tabs, Some(Rect::new(0, 1, 200, 1)));
        assert_eq!(short.body.height, 5);

        // Ten rows (8 middle): header (3+6=9) drops, telemetry (1+6=7) fits,
        // and tabs fit leaving 6 body rows.
        let medium = frame_regions_with(Viewport::new(200, 10), all);
        assert!(medium.header.is_none());
        assert_eq!(medium.telemetry, Some(Rect::new(0, 1, 200, 1)));
        assert_eq!(medium.tabs, Some(Rect::new(0, 2, 200, 1)));
        assert_eq!(medium.body.height, 6);

        // A narrow viewport keeps the compact rail.
        let narrow = frame_regions_with(Viewport::new(50, 24), all);
        assert_eq!(narrow.rail.width, RAIL_WIDTH);

        for width in [0_u16, 1, 2, 5, 20, 80, 240] {
            for height in [0_u16, 1, 2, 3, 7, 24, 70] {
                let regions = frame_regions_with(Viewport::new(width, height), all);
                assert!(regions.body.right() <= width && regions.body.bottom() <= height);
                assert_eq!(regions.rail.width + regions.body.width, width);
            }
        }
    }

    #[test]
    fn pane_floors_hold_against_extreme_ratios() {
        let mut tree = LayoutTree::three_pane_default();
        let root = SplitId::new(0);
        assert!(tree.set_ratio(root, MIN_RATIO));
        let geometry = tree.geometry(Rect::new(0, 0, 75, 22), None);
        for pane in &geometry.panes {
            assert!(pane.area.width >= MIN_PANE_COLS, "{pane:?}");
            assert!(pane.area.height >= MIN_PANE_ROWS, "{pane:?}");
        }
        // Too small for the floors: both sides shrink, neither vanishes.
        let tiny = tree.geometry(Rect::new(0, 0, 12, 4), None);
        for pane in &tiny.panes {
            assert!(pane.area.width >= 1 && pane.area.height >= 1, "{pane:?}");
        }
        assert_eq!(
            split_lengths_guarded(30, 100, SplitBounds::UNCONSTRAINED, 10, 10),
            (10, 20)
        );
        assert_eq!(
            split_lengths_guarded(30, 900, SplitBounds::UNCONSTRAINED, 10, 10),
            (20, 10)
        );
        assert_eq!(
            split_lengths_guarded(10, 500, SplitBounds::UNCONSTRAINED, 10, 20),
            (3, 7)
        );
    }

    #[test]
    fn default_tree_solves_to_known_rectangles() {
        let tree = LayoutTree::three_pane_default();
        let geometry = tree.geometry(Rect::new(5, 1, 75, 22), None);

        assert_eq!(geometry.panes.len(), 3);
        assert_eq!(
            geometry.pane(PaneId::new(0)).map(|rect| rect.area),
            Some(Rect::new(5, 1, 46, 22))
        );
        assert_eq!(
            geometry.pane(PaneId::new(1)).map(|rect| rect.area),
            Some(Rect::new(51, 1, 29, 11))
        );
        assert_eq!(
            geometry.pane(PaneId::new(2)).map(|rect| rect.area),
            Some(Rect::new(51, 12, 29, 11))
        );

        assert_eq!(geometry.dividers.len(), 2);
        assert_eq!(geometry.dividers[0].boundary, 51);
        assert_eq!(geometry.dividers[0].axis, Axis::Horizontal);
        assert_eq!(geometry.dividers[1].boundary, 12);
        assert_eq!(geometry.dividers[1].axis, Axis::Vertical);
    }

    #[test]
    fn five_pane_market_tree_solves_to_three_columns() {
        let tree = LayoutTree::five_pane_default();
        let geometry = tree.geometry(Rect::new(5, 1, 75, 22), None);

        assert_eq!(geometry.panes.len(), 5);
        assert_eq!(
            geometry.pane(PaneId::new(0)).map(|rect| rect.area),
            Some(Rect::new(5, 1, 22, 13))
        );
        assert_eq!(
            geometry.pane(PaneId::new(4)).map(|rect| rect.area),
            Some(Rect::new(5, 14, 22, 9))
        );
        assert_eq!(
            geometry.pane(PaneId::new(1)).map(|rect| rect.area),
            Some(Rect::new(27, 1, 33, 16))
        );
        assert_eq!(
            geometry.pane(PaneId::new(2)).map(|rect| rect.area),
            Some(Rect::new(60, 1, 20, 16))
        );
        assert_eq!(
            geometry.pane(PaneId::new(3)).map(|rect| rect.area),
            Some(Rect::new(27, 17, 53, 6))
        );
        assert_eq!(geometry.dividers.len(), 4);
    }

    #[test]
    fn geometry_is_deterministic_at_two_hundred_by_sixty() {
        let tree = LayoutTree::three_pane_default();
        let area = Rect::new(5, 1, 195, 58);
        assert_eq!(tree.geometry(area, None), tree.geometry(area, None));

        let geometry = tree.geometry(area, None);
        assert_eq!(
            geometry.pane(PaneId::new(0)).map(|rect| rect.area),
            Some(Rect::new(5, 1, 120, 58))
        );
        assert_eq!(
            geometry.pane(PaneId::new(1)).map(|rect| rect.area),
            Some(Rect::new(125, 1, 75, 29))
        );
        assert_eq!(
            geometry.pane(PaneId::new(2)).map(|rect| rect.area),
            Some(Rect::new(125, 30, 75, 29))
        );
    }

    #[test]
    fn zoom_covers_the_body_and_disables_dividers() {
        let tree = LayoutTree::three_pane_default();
        let area = Rect::new(5, 1, 75, 22);
        let geometry = tree.geometry(area, Some(PaneId::new(2)));

        assert_eq!(geometry.panes.len(), 1);
        assert_eq!(geometry.panes[0].pane, PaneId::new(2));
        assert_eq!(geometry.panes[0].area, area);
        assert!(geometry.dividers.is_empty());
    }

    #[test]
    fn hit_testing_prefers_dividers_and_reports_relative_rows() {
        let tree = LayoutTree::three_pane_default();
        let geometry = tree.geometry(Rect::new(5, 1, 75, 22), None);

        assert_eq!(
            geometry.hit_test(Position::new(20, 5)),
            Some(Hit::Pane {
                pane: PaneId::new(0),
                row: 4
            })
        );
        assert_eq!(
            geometry.hit_test(Position::new(60, 5)),
            Some(Hit::Pane {
                pane: PaneId::new(1),
                row: 4
            })
        );
        assert_eq!(
            geometry.hit_test(Position::new(60, 15)),
            Some(Hit::Pane {
                pane: PaneId::new(2),
                row: 3
            })
        );
        assert_eq!(
            geometry.hit_test(Position::new(50, 5)),
            Some(Hit::Divider {
                split: SplitId::new(0),
                axis: Axis::Horizontal
            })
        );
        assert_eq!(
            geometry.hit_test(Position::new(60, 11)),
            Some(Hit::Divider {
                split: SplitId::new(1),
                axis: Axis::Vertical
            })
        );
        assert_eq!(geometry.hit_test(Position::new(4, 5)), None);
    }

    #[test]
    fn neighbours_follow_the_screen_and_tie_break_deterministically() {
        let tree = LayoutTree::three_pane_default();
        let geometry = tree.geometry(Rect::new(5, 1, 75, 22), None);
        let zero = PaneId::new(0);
        let one = PaneId::new(1);
        let two = PaneId::new(2);

        assert_eq!(geometry.neighbor(zero, Direction::Right), Some(one));
        assert_eq!(geometry.neighbor(one, Direction::Left), Some(zero));
        assert_eq!(geometry.neighbor(one, Direction::Down), Some(two));
        assert_eq!(geometry.neighbor(two, Direction::Up), Some(one));
        assert_eq!(geometry.neighbor(zero, Direction::Down), None);
        assert_eq!(geometry.neighbor(zero, Direction::Right), Some(one));
        assert_eq!(geometry.neighbor(two, Direction::Left), Some(zero));
        assert_eq!(geometry.neighbor(two, Direction::Down), None);
    }

    #[test]
    fn swapping_panes_preserves_every_identity() {
        let mut tree = LayoutTree::three_pane_default();
        let before = tree.pane_ids();
        assert!(tree.swap(PaneId::new(0), PaneId::new(2)));

        let after = tree.pane_ids();
        assert_eq!(after.len(), 3);
        for pane in &before {
            assert!(after.contains(pane));
        }
        assert_eq!(after[0], PaneId::new(2), "pane 2 moved to the main slot");
        assert!(!tree.swap(PaneId::new(0), PaneId::new(0)));
        assert!(!tree.swap(PaneId::new(0), PaneId::new(9)));
    }

    #[test]
    fn resize_walks_to_the_deepest_split_on_the_matching_axis() {
        let tree = LayoutTree::three_pane_default();
        assert_eq!(
            tree.deepest_split(PaneId::new(1), Axis::Vertical),
            Some(SplitId::new(1))
        );
        assert_eq!(
            tree.deepest_split(PaneId::new(1), Axis::Horizontal),
            Some(SplitId::new(0))
        );
        assert_eq!(tree.deepest_split(PaneId::new(0), Axis::Vertical), None);
    }

    #[test]
    fn resize_clamps_at_the_minimum_and_maximum_ratio() {
        let mut tree = LayoutTree::three_pane_default();
        let split = SplitId::new(0);

        assert!(tree.resize_focused(PaneId::new(0), Direction::Right));
        assert_eq!(tree.ratio_of(split), Some(DEFAULT_RATIO + RESIZE_STEP));

        for _ in 0..100 {
            let _ = tree.resize_focused(PaneId::new(0), Direction::Right);
        }
        assert_eq!(tree.ratio_of(split), Some(MAX_RATIO));

        for _ in 0..100 {
            let _ = tree.resize_focused(PaneId::new(0), Direction::Left);
        }
        assert_eq!(tree.ratio_of(split), Some(MIN_RATIO));
        assert!(!tree.resize_focused(PaneId::new(0), Direction::Left));
    }
}
