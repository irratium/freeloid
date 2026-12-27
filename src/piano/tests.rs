use super::*;
use egui::Modifiers;

#[test]
fn piano_keyboard_matches_white_key_spacing_and_left_black_key_hit_area() {
    let project = Project::default();
    let axis = project.axis();
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(100., 2400.));
    let keyboard = Rect::from_min_size(Pos2::ZERO, vec2(56., 2400.));
    let grid = Grid {
        rect,
        origin: 0.,
        top: 71.,
        w: 1.,
        h: 30.,
        axis: &axis,
        part_start: 0,
    };
    for tone in 52..=71 {
        let y = grid.y(tone as f32);
        let x = if is_black_key(tone) { 10. } else { 40. };
        assert_eq!(piano_keyboard_tone(grid, keyboard, pos2(x, y)), tone);
    }
}

#[test]
fn piano_keyboard_labels_only_c_keys_with_midi_octaves() {
    assert_eq!(piano_key_label(0).as_deref(), Some("C-1"));
    assert_eq!(piano_key_label(24).as_deref(), Some("C1"));
    assert_eq!(piano_key_label(36).as_deref(), Some("C2"));
    assert_eq!(piano_key_label(60).as_deref(), Some("C4"));
    assert_eq!(piano_key_label(120).as_deref(), Some("C9"));
    for tone in 0i32..132 {
        if tone.rem_euclid(12) == 0 {
            assert!(piano_key_label(tone).is_some(), "C tone {tone}");
        } else {
            assert_eq!(piano_key_label(tone), None, "non-C tone {tone}");
        }
    }
}

#[test]
fn piano_keyboard_hitboxes_match_drawn_black_key_rects() {
    let project = Project::default();
    let axis = project.axis();
    let rect = Rect::from_min_size(pos2(60., 40.), vec2(300., 1000.));
    let keyboard = Rect::from_min_size(pos2(0., 40.), vec2(60., 1000.));
    let grid = Grid {
        rect,
        origin: 0.,
        top: 71.3,
        w: 1.,
        h: 22.,
        axis: &axis,
        part_start: 0,
    };
    for tone in 0..132 {
        if !is_black_key(tone) {
            continue;
        }
        let key = black_key_rect(grid, keyboard, tone);
        if !key.intersects(keyboard) {
            continue;
        }
        assert_eq!(
            piano_keyboard_tone(grid, keyboard, key.center()),
            tone,
            "center of black key {tone}"
        );
        assert_eq!(
            piano_keyboard_tone(grid, keyboard, pos2(key.left() + 0.5, key.center().y)),
            tone,
            "left edge of black key {tone}"
        );
        assert_eq!(
            piano_keyboard_tone(grid, keyboard, pos2(key.right() - 0.5, key.center().y)),
            tone,
            "right edge of black key {tone}"
        );
        assert_eq!(
            piano_keyboard_tone(grid, keyboard, pos2(key.center().x, key.top() + 0.5)),
            tone,
            "top edge of black key {tone}"
        );
        assert_eq!(
            piano_keyboard_tone(grid, keyboard, pos2(key.center().x, key.bottom() - 0.5)),
            tone,
            "bottom edge of black key {tone}"
        );
        for outside in [
            pos2(key.right() + 0.5, key.center().y),
            pos2(key.center().x, key.top() - 0.5),
            pos2(key.center().x, key.bottom() + 0.5),
        ] {
            if keyboard.contains(outside) {
                assert_ne!(
                    piano_keyboard_tone(grid, keyboard, outside),
                    tone,
                    "black key {tone} leaked into {outside:?}"
                );
            }
        }
    }
    let white = white_key_rect(grid, keyboard, 35);
    assert_eq!(piano_keyboard_tone(grid, keyboard, white.center()), 60);
}

fn curve_drag(tool: CurveTool) -> CurveDrag {
    CurveDrag {
        name: "pitd".into(),
        tool,
        origin: Pos2::ZERO,
        last: Pos2::ZERO,
        ticks: (100, 200),
        values: (-1200, 1200),
        existed: true,
        original: model::Curve(
            [(0, 0), (150, 100), (300, 0), (400, 200), (500, 0), (800, 0)].into(),
        ),
    }
}

#[test]
fn curve_move_preserves_gap_and_interpolated_selection_edges() {
    let drag = curve_drag(CurveTool::HorizontalShift);
    let moved = transform_curve(&drag, 500, 0);
    assert_eq!(moved.sample(600), drag.original.sample(100));
    assert_eq!(moved.sample(650), 100.);
    assert_eq!(moved.sample(700), drag.original.sample(200));
    for tick in 205..=595 {
        assert!(
            (moved.sample(tick) - drag.original.sample(tick)).abs() <= 1.,
            "tick {tick}"
        );
    }
    assert_eq!(transform_curve(&drag, 0, 0), drag.original);
}

#[test]
fn curve_vertical_edits_and_horizontal_stretch_respect_limits() {
    let mut drag = curve_drag(CurveTool::VerticalShift);
    let moved = transform_curve(&drag, 0, 1200);
    assert_eq!(moved.sample(100), 1200.);
    assert_eq!(moved.sample(150), 1200.);
    for tick in (0..=95).chain(205..=800) {
        assert!(
            (moved.sample(tick) - drag.original.sample(tick)).abs() <= 1.,
            "tick {tick}"
        );
    }
    drag.tool = CurveTool::VerticalStretch;
    let stretched = transform_curve(&drag, 0, 1200);
    assert_eq!(stretched.sample(150), 108.);
    drag.tool = CurveTool::HorizontalStretch;
    let stretched = transform_curve(&drag, 100, 0);
    assert_eq!(stretched.sample(50), drag.original.sample(100));
    assert_eq!(stretched.sample(150), 100.);
    assert_eq!(stretched.sample(250), drag.original.sample(200));
    drag.tool = CurveTool::HorizontalShift;
    assert!(transform_curve(&drag, -500, 0).0.keys().all(|&x| x >= -5));
}

fn expression_frame(app: &mut FreeloidApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 500.))),
            events,
            ..Default::default()
        },
        |ui| {
            app.note_keys(ui.ctx());
            let axis = app.project.axis();
            let grid = Grid {
                rect: Rect::from_min_size(pos2(60., 0.), vec2(800., 300.)),
                origin: 0.,
                top: 72.,
                w: 1.,
                h: 22.,
                axis: &axis,
                part_start: 0,
            };
            app.expression_lane(
                ui,
                Rect::from_min_max(pos2(60., 0.), pos2(860., 300.)),
                grid,
                &[],
            );
        },
    )
    .textures_delta
    .clear();
}

#[test]
fn expression_pen_keeps_bends_line_restores_preview_and_escape_cancels() {
    use egui::Event;
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: Primary,
        modifiers: Modifiers::NONE,
    };
    for tool in [CurveTool::Pen, CurveTool::Line] {
        let mut app = FreeloidApp::default();
        app.editor.parameter = 8;
        app.editor.curve_tool = tool;
        let ctx = egui::Context::default();
        let a = pos2(160., 162.);
        let b = pos2(260., 80.);
        let c = pos2(360., 162.);
        let d = pos2(210., 162.);
        for events in [
            vec![],
            vec![Event::PointerMoved(a), button(a, true)],
            vec![Event::PointerMoved(b)],
            vec![Event::PointerMoved(c)],
        ] {
            expression_frame(&mut app, &ctx, events);
        }
        let part = app.part().unwrap();
        if tool == CurveTool::Pen {
            assert!(part.curve("pitd", 200) > 600.);
        } else {
            assert_eq!(part.curve("pitd", 200), 0.);
        }
        expression_frame(&mut app, &ctx, vec![Event::PointerMoved(d)]);
        if tool == CurveTool::Line {
            assert_eq!(app.part().unwrap().curve("pitd", 250), 0.);
        }
        expression_frame(
            &mut app,
            &ctx,
            vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        expression_frame(&mut app, &ctx, vec![button(d, false)]);
        assert!(app.part().unwrap().curves.is_empty());
    }
}

#[test]
fn resizing_note_edge_restores_neighbor_when_drag_returns() {
    let mut app = FreeloidApp::default();
    let original = app.part().unwrap().notes[..2].to_vec();
    let left = original[0].clone();
    let right = original[1].clone();
    app.select_notes(vec![left.id]);
    app.editor.drag = Some(Gesture::Notes {
        origin: pos2(200., 100.),
        notes: vec![left.clone()],
        edge: 1,
        neighbor: Some(right.clone()),
    });
    let axis = app.project.axis();
    let grid = Grid {
        rect: Rect::from_min_size(Pos2::ZERO, vec2(800., 400.)),
        origin: 0.,
        top: 72.,
        w: 0.25,
        h: 22.,
        axis: &axis,
        part_start: 0,
    };
    let ctx = egui::Context::default();
    let painter = egui::Painter::new(ctx, egui::LayerId::background(), Rect::EVERYTHING);
    app.update_gesture(grid, pos2(230., 100.), Modifiers::NONE, &painter);
    let part = app.part().unwrap();
    assert_eq!(
        part.notes
            .iter()
            .find(|n| n.id == left.id)
            .unwrap()
            .duration,
        600
    );
    let moved = part.notes.iter().find(|n| n.id == right.id).unwrap();
    assert_eq!((moved.position, moved.duration), (600, 360));

    app.update_gesture(grid, pos2(200., 100.), Modifiers::NONE, &painter);
    let restored = app
        .part()
        .unwrap()
        .notes
        .iter()
        .find(|n| n.id == right.id)
        .unwrap();
    assert_eq!(
        (restored.position, restored.duration),
        (right.position, right.duration)
    );
}
