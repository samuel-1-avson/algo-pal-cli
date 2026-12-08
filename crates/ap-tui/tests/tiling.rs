//! Tiling layout, focus, zoom, swap, resize, tabs, mouse hit-testing, and the
//! tiling keymap. Every test drives the pure reducer; no terminal, clock,
//! filesystem, or network is involved.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::layout::{MAX_RATIO, MIN_RATIO};
use ap_tui::{
    Action, AppState, Direction, Hit, Keymap, KeymapError, PaneId, SplitId, Workspace,
    action_for_input_event, reduce,
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

/// Applies an action whose effects the test does not inspect.
fn apply(state: &mut AppState, action: Action) {
    let _ = reduce(state, action);
}

fn pane_area(state: &AppState, pane: usize) -> Option<Rect> {
    state
        .geometry()
        .pane(PaneId::new(pane))
        .map(|rect| rect.area)
}

fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

/// State using the generic `three_pane_default` tree (Execution workspace).
fn three_pane_state() -> AppState {
    let mut state = AppState::new();
    apply(&mut state, Action::SelectWorkspace(Workspace::Execution));
    state
}

#[test]
fn the_default_tree_is_exact_at_eighty_by_twenty_four() {
    let state = three_pane_state();

    assert_eq!(pane_area(&state, 0), Some(Rect::new(5, 1, 46, 22)));
    assert_eq!(pane_area(&state, 1), Some(Rect::new(51, 1, 29, 11)));
    assert_eq!(pane_area(&state, 2), Some(Rect::new(51, 12, 29, 11)));
    assert_eq!(state.geometry().dividers.len(), 2);
    assert_eq!(state.geometry().dividers[0].boundary, 51);
    assert_eq!(state.geometry().dividers[1].boundary, 12);
}

#[test]
fn resizing_the_terminal_resolves_geometry_deterministically() {
    let mut state = three_pane_state();
    apply(
        &mut state,
        Action::ResizeTo {
            width: 200,
            height: 60,
        },
    );

    assert_eq!(state.viewport().width, 200);
    assert_eq!(state.viewport().height, 60);
    // At 200×60 the labelled nav rail (20 cols) and telemetry strip (row 1)
    // leave a 180×57 body split 620‰ / 500‰.
    assert_eq!(pane_area(&state, 0), Some(Rect::new(20, 2, 111, 57)));
    assert_eq!(pane_area(&state, 1), Some(Rect::new(131, 2, 69, 28)));
    assert_eq!(pane_area(&state, 2), Some(Rect::new(131, 30, 69, 29)));

    let before = state.geometry();
    apply(&mut state, Action::Resize);
    assert_eq!(state.geometry(), before, "a bare resize only redraws");
}

#[test]
fn vim_keys_walk_the_layout_geometrically() {
    let mut state = three_pane_state();
    assert_eq!(state.focus(), PaneId::new(0));

    apply(&mut state, Action::FocusRight);
    assert_eq!(state.focus(), PaneId::new(1));
    apply(&mut state, Action::FocusDown);
    assert_eq!(state.focus(), PaneId::new(2));
    apply(&mut state, Action::FocusUp);
    assert_eq!(state.focus(), PaneId::new(1));
    apply(&mut state, Action::FocusLeft);
    assert_eq!(state.focus(), PaneId::new(0));

    // There is nothing left of the main pane or above the side column.
    state.mark_clean();
    apply(&mut state, Action::FocusLeft);
    apply(&mut state, Action::FocusUp);
    assert_eq!(state.focus(), PaneId::new(0));
    assert!(!state.is_dirty(), "a blocked move is a no-op");
}

#[test]
fn zoom_shows_only_the_focused_pane_and_keeps_focus_navigation() {
    let mut state = AppState::new();

    apply(&mut state, Action::ToggleZoom);
    assert!(state.zoomed());
    let geometry = state.geometry();
    assert_eq!(geometry.panes.len(), 1);
    assert_eq!(geometry.panes[0].pane, PaneId::new(0));
    assert_eq!(geometry.panes[0].area, state.frame_regions().body);
    assert!(geometry.dividers.is_empty());
    assert_eq!(
        state.hit_test(50, 5),
        Some(Hit::Pane {
            pane: PaneId::new(0),
            row: 4
        }),
        "dividers are not hit-testable while zoomed"
    );

    // Resizing is a no-op because no boundary is visible.
    let ratio = state.layout().ratio_of(SplitId::new(0));
    apply(&mut state, Action::ResizePane(Direction::Right));
    assert_eq!(state.layout().ratio_of(SplitId::new(0)), ratio);

    // Focus moves through the hero tree and the new pane is shown full-area.
    apply(&mut state, Action::FocusRight);
    assert_eq!(state.focus(), PaneId::new(2));
    assert!(state.zoomed());
    assert_eq!(state.geometry().panes[0].pane, PaneId::new(2));
    assert_eq!(state.geometry().panes[0].area, state.frame_regions().body);

    apply(&mut state, Action::ToggleZoom);
    assert_eq!(state.geometry().panes.len(), 3);
}

#[test]
fn zoom_is_per_tab_and_workspace() {
    let mut state = AppState::new();
    apply(&mut state, Action::ToggleZoom);

    apply(&mut state, Action::SelectWorkspace(Workspace::Markets));
    assert!(!state.zoomed(), "a new workspace starts unzoomed");

    apply(&mut state, Action::SelectWorkspace(Workspace::Research));
    assert!(state.zoomed(), "the Research tab kept its zoom");
}

#[test]
fn swap_moves_content_between_leaves_and_keeps_identity() {
    let mut state = three_pane_state();
    apply(&mut state, Action::SwapPaneNext);

    assert_eq!(state.layout().pane_ids()[0], PaneId::new(1));
    assert_eq!(pane_area(&state, 1), Some(Rect::new(5, 1, 46, 22)));
    assert_eq!(pane_area(&state, 0), Some(Rect::new(51, 1, 29, 11)));
    assert_eq!(state.focus(), PaneId::new(0), "focus follows the pane");
    assert_eq!(
        state.panes()[0].title,
        "Order Ticket",
        "titles stay with ids"
    );

    apply(&mut state, Action::SwapPaneNext);
    assert_eq!(state.layout().pane_ids()[0], PaneId::new(0));
}

#[test]
fn move_pane_swaps_with_the_geometric_neighbour() {
    let mut state = three_pane_state();
    apply(&mut state, Action::FocusRight);
    assert_eq!(state.focus(), PaneId::new(1));

    apply(&mut state, Action::MovePane(Direction::Left));
    assert_eq!(state.focus(), PaneId::new(1));
    assert_eq!(
        pane_area(&state, 1),
        Some(Rect::new(5, 1, 46, 22)),
        "the focused pane moved into the main slot"
    );
    assert_eq!(pane_area(&state, 0), Some(Rect::new(51, 1, 29, 11)));

    state.mark_clean();
    apply(&mut state, Action::MovePane(Direction::Left));
    assert!(!state.is_dirty(), "no neighbour left, so no change");
}

#[test]
fn keyboard_resize_moves_the_nearest_matching_split_and_clamps() {
    let mut state = three_pane_state();
    let horizontal = SplitId::new(0);

    apply(&mut state, Action::ResizePane(Direction::Right));
    assert_eq!(state.layout().ratio_of(horizontal), Some(645));
    assert_eq!(pane_area(&state, 0), Some(Rect::new(5, 1, 48, 22)));

    apply(&mut state, Action::ResizePane(Direction::Left));
    assert_eq!(state.layout().ratio_of(horizontal), Some(620));

    // Pane 1 has no vertical split below it? It does: split 1. Down grows it.
    apply(&mut state, Action::FocusPane(PaneId::new(1)));
    apply(&mut state, Action::ResizePane(Direction::Down));
    assert_eq!(state.layout().ratio_of(SplitId::new(1)), Some(525));

    for _ in 0..100 {
        apply(&mut state, Action::ResizePane(Direction::Down));
    }
    assert_eq!(state.layout().ratio_of(SplitId::new(1)), Some(MAX_RATIO));
    for _ in 0..100 {
        apply(&mut state, Action::ResizePane(Direction::Up));
    }
    assert_eq!(state.layout().ratio_of(SplitId::new(1)), Some(MIN_RATIO));

    // Pane 0 has no vertical ancestor, so vertical resize is a no-op.
    apply(&mut state, Action::FocusPane(PaneId::new(0)));
    state.mark_clean();
    apply(&mut state, Action::ResizePane(Direction::Up));
    assert!(!state.is_dirty());
}

#[test]
fn tabs_clone_the_layout_and_shift_the_body_down() {
    let mut state = three_pane_state();
    let one_tab_body = state.frame_regions().body;
    assert_eq!(one_tab_body, Rect::new(5, 1, 75, 22));

    apply(&mut state, Action::NewTab);
    assert_eq!(state.tab_count(), 2);
    assert_eq!(state.active_tab(), 1);
    assert_eq!(state.tab_name(), "2");
    assert_eq!(state.focus(), PaneId::new(0));
    assert!(!state.zoomed());

    let regions = state.frame_regions();
    assert_eq!(regions.tabs, Some(Rect::new(0, 1, 80, 1)));
    assert_eq!(regions.body, Rect::new(5, 2, 75, 21));
    assert_eq!(pane_area(&state, 0), Some(Rect::new(5, 2, 46, 21)));

    apply(&mut state, Action::NextTab);
    assert_eq!(state.active_tab(), 0);
    apply(&mut state, Action::PrevTab);
    assert_eq!(state.active_tab(), 1);
    apply(&mut state, Action::NextTab);
    assert_eq!(state.active_tab(), 0);
    apply(&mut state, Action::PrevTab);
    apply(&mut state, Action::PrevTab);
    assert_eq!(state.active_tab(), 0);
    apply(&mut state, Action::PrevTab);
    assert_eq!(state.active_tab(), 1, "previous wraps");

    // Tabs belong to one workspace.
    apply(&mut state, Action::SelectWorkspace(Workspace::Markets));
    assert_eq!(state.tab_count(), 1);
    apply(&mut state, Action::SelectWorkspace(Workspace::Execution));
    assert_eq!(state.tab_count(), 2);
    assert_eq!(state.active_tab(), 1);
}

#[test]
fn a_new_tab_clones_the_current_layout_ratios() {
    let mut state = three_pane_state();
    apply(&mut state, Action::ResizePane(Direction::Right));
    let ratio = state.layout().ratio_of(SplitId::new(0));

    apply(&mut state, Action::NewTab);
    assert_eq!(state.layout().ratio_of(SplitId::new(0)), ratio);

    // Changing the new tab does not touch the original.
    apply(&mut state, Action::ResizePane(Direction::Left));
    assert_ne!(state.layout().ratio_of(SplitId::new(0)), ratio);
    apply(&mut state, Action::PrevTab);
    assert_eq!(state.layout().ratio_of(SplitId::new(0)), ratio);
}

#[test]
fn clicking_a_pane_focuses_it_and_selects_the_clicked_row() {
    let mut state = three_pane_state();

    apply(&mut state, Action::MouseDown { column: 60, row: 5 });
    assert_eq!(state.focus(), PaneId::new(1));
    assert_eq!(state.panes()[1].selected_row, Some(4));
    apply(&mut state, Action::MouseUp);

    apply(&mut state, Action::MouseDown { column: 20, row: 6 });
    assert_eq!(state.focus(), PaneId::new(0));
    assert_eq!(state.panes()[0].selected_row, Some(5));

    // Clicking dead chrome (empty rail cells below the workspaces) changes
    // nothing; workspace rows (rows 2..=6) switch workspaces.
    state.mark_clean();
    apply(&mut state, Action::MouseDown { column: 2, row: 10 });
    assert!(!state.is_dirty());
}

#[test]
fn arrow_keys_select_rows_so_the_click_is_keyboard_reachable() {
    let mut state = three_pane_state();

    apply(&mut state, Action::SelectRow(1));
    apply(&mut state, Action::SelectRow(1));
    assert_eq!(state.panes()[0].selected_row, Some(2));
    apply(&mut state, Action::SelectRow(-1));
    assert_eq!(state.panes()[0].selected_row, Some(1));
    apply(&mut state, Action::SelectRow(-5));
    assert_eq!(state.panes()[0].selected_row, Some(0));
}

#[test]
fn the_wheel_scrolls_the_pane_under_the_cursor_without_moving_focus() {
    let mut state = three_pane_state();
    apply(&mut state, Action::FocusPane(PaneId::new(1)));

    apply(
        &mut state,
        Action::ScrollAt {
            column: 60,
            row: 15,
            delta: 3,
        },
    );
    assert_eq!(state.panes()[2].scroll, 3);
    assert_eq!(state.focus(), PaneId::new(1), "focus stays put");

    apply(
        &mut state,
        Action::ScrollAt {
            column: 60,
            row: 15,
            delta: -3,
        },
    );
    assert_eq!(state.panes()[2].scroll, 0);

    // Scrolling the rail does nothing.
    state.mark_clean();
    apply(
        &mut state,
        Action::ScrollAt {
            column: 1,
            row: 5,
            delta: 3,
        },
    );
    assert!(!state.is_dirty());
}

#[test]
fn page_keys_scroll_the_focused_pane() {
    let mut state = three_pane_state();
    apply(&mut state, Action::ScrollFocused(3));
    assert_eq!(state.panes()[0].scroll, 3);
    apply(&mut state, Action::ScrollFocused(-3));
    assert_eq!(state.panes()[0].scroll, 0);
}

#[test]
fn dragging_a_divider_resizes_the_split_and_clamps() {
    let mut state = three_pane_state();

    apply(&mut state, Action::MouseDown { column: 50, row: 5 });
    assert_eq!(state.drag(), Some(SplitId::new(0)));

    apply(&mut state, Action::MouseDrag { column: 60, row: 5 });
    assert_eq!(state.layout().ratio_of(SplitId::new(0)), Some(733));

    apply(&mut state, Action::MouseDrag { column: 0, row: 5 });
    assert_eq!(state.layout().ratio_of(SplitId::new(0)), Some(MIN_RATIO));

    apply(
        &mut state,
        Action::MouseDrag {
            column: 200,
            row: 5,
        },
    );
    assert_eq!(state.layout().ratio_of(SplitId::new(0)), Some(MAX_RATIO));

    apply(&mut state, Action::MouseUp);
    assert_eq!(state.drag(), None);

    state.mark_clean();
    apply(&mut state, Action::MouseDrag { column: 20, row: 5 });
    assert!(!state.is_dirty(), "drags without a grab are ignored");
}

#[test]
fn dragging_the_vertical_divider_resizes_the_side_column() {
    let mut state = three_pane_state();

    apply(
        &mut state,
        Action::MouseDown {
            column: 60,
            row: 11,
        },
    );
    assert_eq!(state.drag(), Some(SplitId::new(1)));
    // The vertical split spans rows 1..=22, so row 17 is 16/22 down.
    apply(
        &mut state,
        Action::MouseDrag {
            column: 60,
            row: 17,
        },
    );
    assert_eq!(state.layout().ratio_of(SplitId::new(1)), Some(727));
    apply(&mut state, Action::MouseUp);
}

#[test]
fn a_terminal_resize_cancels_an_in_flight_drag() {
    let mut state = three_pane_state();
    apply(&mut state, Action::MouseDown { column: 50, row: 5 });
    assert!(state.drag().is_some());

    apply(
        &mut state,
        Action::ResizeTo {
            width: 100,
            height: 30,
        },
    );
    assert_eq!(state.drag(), None);
}

#[test]
fn the_default_keymap_covers_every_tiling_action() {
    let keymap = Keymap::default();

    assert_eq!(
        keymap.action_for(press(KeyCode::Char('z'), KeyModifiers::NONE)),
        Some(Action::ToggleZoom)
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('s'), KeyModifiers::NONE)),
        Some(Action::SwapPaneNext)
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('h'), KeyModifiers::ALT)),
        Some(Action::MovePane(Direction::Left))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('j'), KeyModifiers::ALT)),
        Some(Action::MovePane(Direction::Down))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('k'), KeyModifiers::ALT)),
        Some(Action::MovePane(Direction::Up))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('l'), KeyModifiers::ALT)),
        Some(Action::MovePane(Direction::Right))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Right, KeyModifiers::CONTROL)),
        Some(Action::ResizePane(Direction::Right))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Left, KeyModifiers::CONTROL)),
        Some(Action::ResizePane(Direction::Left))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Down, KeyModifiers::CONTROL)),
        Some(Action::ResizePane(Direction::Down))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Up, KeyModifiers::CONTROL)),
        Some(Action::ResizePane(Direction::Up))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('t'), KeyModifiers::CONTROL)),
        Some(Action::NewTab)
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::PageDown, KeyModifiers::CONTROL)),
        Some(Action::NextTab)
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::PageUp, KeyModifiers::CONTROL)),
        Some(Action::PrevTab)
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::PageDown, KeyModifiers::NONE)),
        Some(Action::ScrollFocused(3))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Up, KeyModifiers::NONE)),
        Some(Action::SelectRow(-1))
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Right, KeyModifiers::NONE)),
        Some(Action::FocusRight)
    );
}

#[test]
fn an_overlay_override_is_deterministic_and_leaves_other_tiling_keys_alone() {
    let keymap = Keymap::from_toml(
        r#"
        [[binding]]
        key = "z"
        action = "dismiss"
        "#,
    )
    .expect("overlay parses");

    assert_eq!(
        keymap.action_for(press(KeyCode::Char('z'), KeyModifiers::NONE)),
        Some(Action::Dismiss),
        "the file wins over the default"
    );
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('s'), KeyModifiers::NONE)),
        Some(Action::SwapPaneNext),
        "untouched tiling defaults survive"
    );
}

#[test]
fn a_duplicate_tiling_chord_reports_both_actions() {
    let error = Keymap::from_toml(
        r#"
        [[binding]]
        key = "ctrl+t"
        action = "new_tab"

        [[binding]]
        key = "ctrl+T"
        action = "prev_tab"
        "#,
    )
    .expect_err("duplicate chord must fail");

    match error {
        KeymapError::Conflict {
            chord,
            first,
            second,
        } => {
            assert_eq!(chord, "ctrl+t");
            assert_eq!(first, "new_tab");
            assert_eq!(second, "prev_tab");
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn panes_tile_the_body_without_overlap_or_gap() {
    for (width, height) in [(80_u16, 24_u16), (200, 60)] {
        let mut state = AppState::new();
        apply(&mut state, Action::ResizeTo { width, height });

        let body = state.frame_regions().body;
        let geometry = state.geometry();
        assert_eq!(geometry.panes.len(), 3);

        let mut covered = 0_u32;
        for (index, rect) in geometry.panes.iter().enumerate() {
            assert!(
                rect.area.left() >= body.left()
                    && rect.area.right() <= body.right()
                    && rect.area.top() >= body.top()
                    && rect.area.bottom() <= body.bottom(),
                "pane {index} escaped the body at {width}x{height}: {:?}",
                rect.area
            );
            covered += u32::from(rect.area.width) * u32::from(rect.area.height);

            for other in &geometry.panes[index + 1..] {
                let overlap = rect.area.intersection(other.area);
                assert!(
                    overlap.is_empty(),
                    "panes overlap at {width}x{height}: {:?} and {:?}",
                    rect.area,
                    other.area
                );
            }
        }
        assert_eq!(
            covered,
            u32::from(body.width) * u32::from(body.height),
            "panes must cover the body exactly at {width}x{height}"
        );
    }
}

#[test]
fn mouse_events_translate_to_positioned_actions_and_reduce() {
    let keymap = Keymap::default();
    let mouse = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: 60,
            row: 5,
            modifiers: KeyModifiers::NONE,
        })
    };

    let down = action_for_input_event(&mouse(MouseEventKind::Down(MouseButton::Left)), &keymap);
    assert_eq!(down, Some(Action::MouseDown { column: 60, row: 5 }));
    assert_eq!(
        action_for_input_event(&mouse(MouseEventKind::Drag(MouseButton::Left)), &keymap),
        Some(Action::MouseDrag { column: 60, row: 5 })
    );
    assert_eq!(
        action_for_input_event(&mouse(MouseEventKind::Up(MouseButton::Left)), &keymap),
        Some(Action::MouseUp)
    );
    assert_eq!(
        action_for_input_event(
            &Event::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 60,
                row: 15,
                modifiers: KeyModifiers::NONE,
            }),
            &keymap
        ),
        Some(Action::ScrollAt {
            column: 60,
            row: 15,
            delta: -3
        })
    );
    assert_eq!(
        action_for_input_event(&Event::Resize(120, 40), &keymap),
        Some(Action::ResizeTo {
            width: 120,
            height: 40
        })
    );

    // The translated click drives the real reducer end to end.
    let mut state = three_pane_state();
    let action = action_for_input_event(&mouse(MouseEventKind::Down(MouseButton::Left)), &keymap)
        .expect("click translates");
    let _ = reduce(&mut state, action);
    assert_eq!(state.focus(), PaneId::new(1));
}

#[test]
fn hero_layouts_prioritize_chart_and_report_with_zero_gaps() {
    for (workspace, sizes) in [
        (Workspace::Research, [(80_u16, 24_u16), (200, 60)]),
        (Workspace::Markets, [(80_u16, 24_u16), (200, 60)]),
    ] {
        for (width, height) in sizes {
            let mut state = AppState::new();
            apply(&mut state, Action::SelectWorkspace(workspace));
            apply(&mut state, Action::ResizeTo { width, height });

            let body = state.frame_regions().body;
            let geometry = state.geometry();
            let mut covered = 0_u32;
            for (index, rect) in geometry.panes.iter().enumerate() {
                assert!(
                    rect.area.left() >= body.left()
                        && rect.area.right() <= body.right()
                        && rect.area.top() >= body.top()
                        && rect.area.bottom() <= body.bottom(),
                    "pane {index} escaped body in {workspace:?} at {width}x{height}: {:?}",
                    rect.area
                );
                covered += u32::from(rect.area.width) * u32::from(rect.area.height);
                for other in &geometry.panes[index + 1..] {
                    assert!(rect.area.intersection(other.area).is_empty());
                }
            }
            assert_eq!(
                covered,
                u32::from(body.width) * u32::from(body.height),
                "hero layout {workspace:?} must cover body at {width}x{height}"
            );
        }
    }

    let mut markets = AppState::new();
    apply(&mut markets, Action::SelectWorkspace(Workspace::Markets));
    apply(
        &mut markets,
        Action::ResizeTo {
            width: 200,
            height: 60,
        },
    );
    let chart = pane_area(&markets, 1).expect("chart area");
    let watchlist = pane_area(&markets, 0).expect("watchlist area");
    let book = pane_area(&markets, 2).expect("book area");
    let news = pane_area(&markets, 3).expect("news area");
    let calendar = pane_area(&markets, 4).expect("calendar area");
    let area_of = |r: Rect| u32::from(r.width) * u32::from(r.height);
    assert!(area_of(chart) > area_of(watchlist));
    assert!(area_of(chart) > area_of(book));
    assert!(area_of(chart) > area_of(news));
    assert!(area_of(chart) > area_of(calendar));

    let mut research = AppState::new();
    apply(
        &mut research,
        Action::ResizeTo {
            width: 200,
            height: 60,
        },
    );
    let report = pane_area(&research, 2).expect("report area");
    assert!(
        report.width >= 120 && report.height == research.frame_regions().body.height,
        "{report:?}"
    );
}
