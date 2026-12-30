use super::*;
use crate::tr;

pub fn icon(ui: &mut egui::Ui, index: usize, active: bool, tip: &str) -> egui::Response {
    let (r, response) = ui.allocate_exact_size(Vec2::splat(22.), Sense::click());
    if active || response.hovered() {
        ui.painter().rect_filled(
            r,
            2.,
            if active {
                accent_primary()
            } else {
                Color32::from_gray(72)
            },
        );
    }
    paint_editor_icon(
        ui.painter(),
        r.shrink(3.),
        index,
        if active {
            Color32::WHITE
        } else {
            Color32::from_gray(211)
        },
    );
    response.on_hover_text(tip)
}

#[derive(Clone, Copy)]
pub enum RailGlyph {
    Settings,
    Bounce,
}

pub fn rail_icon(
    ui: &mut egui::Ui,
    glyph: RailGlyph,
    active: bool,
    enabled: bool,
    tip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(32., 36.), Sense::click());
    if active {
        ui.painter().rect_filled(rect, 8., accent_primary());
    }
    let color = if !enabled {
        Color32::from_gray(90)
    } else if active {
        Color32::WHITE
    } else if response.hovered() {
        accent_hover()
    } else {
        Color32::from_gray(210)
    };
    paint_rail_glyph(ui.painter(), rect.shrink(8.), glyph, color);
    response.on_hover_text(tip)
}

pub fn folder_icon_button(ui: &mut egui::Ui, size: Vec2, tip: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 5., Color32::from_gray(58));
    }
    paint_folder_glyph(
        ui.painter(),
        rect.shrink(8.),
        if response.hovered() {
            Color32::WHITE
        } else {
            Color32::from_gray(211)
        },
    );
    response.on_hover_text(tip)
}

fn paint_rail_glyph(painter: &egui::Painter, rect: Rect, glyph: RailGlyph, color: Color32) {
    let stroke = Stroke::new(1.7, color);
    let center = rect.center();
    let radius = rect.width().min(rect.height()) * 0.36;
    match glyph {
        RailGlyph::Settings => {
            painter.circle_stroke(center, radius * 0.68, stroke);
            painter.circle_stroke(center, radius * 0.26, stroke);
            for index in 0..8 {
                let angle = std::f32::consts::TAU * index as f32 / 8.;
                let direction = egui::vec2(angle.cos(), angle.sin());
                painter.line_segment(
                    [
                        center + direction * (radius * 0.82),
                        center + direction * radius,
                    ],
                    stroke,
                );
            }
        }
        RailGlyph::Bounce => {
            let x = rect.left();
            let y = rect.top();
            let w = rect.width();
            let h = rect.height();
            let point = |u: f32, v: f32| Pos2::new(x + u * w, y + v * h);
            painter.add(egui::Shape::line(
                vec![point(0.5, 0.08), point(0.5, 0.64)],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![point(0.27, 0.43), point(0.5, 0.67), point(0.73, 0.43)],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    point(0.16, 0.65),
                    point(0.16, 0.88),
                    point(0.84, 0.88),
                    point(0.84, 0.65),
                ],
                stroke,
            ));
        }
    }
}

fn paint_folder_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
    let x = rect.left();
    let y = rect.top();
    let w = rect.width();
    let h = rect.height();
    let point = |u: f32, v: f32| Pos2::new(x + u * w, y + v * h);
    painter.add(egui::Shape::closed_line(
        vec![
            point(0.08, 0.27),
            point(0.42, 0.27),
            point(0.53, 0.42),
            point(0.92, 0.42),
            point(0.86, 0.84),
            point(0.12, 0.84),
        ],
        Stroke::new(1.6, color),
    ));
    painter.add(egui::Shape::line(
        vec![
            point(0.08, 0.27),
            point(0.08, 0.18),
            point(0.37, 0.18),
            point(0.46, 0.3),
        ],
        Stroke::new(1.6, color),
    ));
}

fn paint_editor_icon(painter: &egui::Painter, rect: Rect, index: usize, color: Color32) {
    let stroke = Stroke::new(1.7, color);
    let x = rect.left();
    let y = rect.top();
    let w = rect.width();
    let h = rect.height();
    let point = |u: f32, v: f32| Pos2::new(x + u * w, y + v * h);
    let line = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(
            points.iter().map(|(u, v)| point(*u, *v)).collect(),
            stroke,
        ));
    };
    match index {
        0 => line(&[
            (0.18, 0.08),
            (0.2, 0.88),
            (0.43, 0.62),
            (0.58, 0.91),
            (0.72, 0.84),
            (0.58, 0.55),
            (0.9, 0.53),
        ]),
        1 | 10 => {
            line(&[(0.2, 0.78), (0.72, 0.26)]);
            line(&[(0.14, 0.88), (0.2, 0.78), (0.32, 0.84)]);
            if index == 10 {
                line(&[(0.72, 0.08), (0.72, 0.42)]);
                line(&[(0.55, 0.25), (0.89, 0.25)]);
            }
        }
        2 => {
            painter.add(egui::Shape::closed_line(
                [
                    point(0.18, 0.62),
                    point(0.62, 0.18),
                    point(0.88, 0.44),
                    point(0.44, 0.88),
                ]
                .to_vec(),
                stroke,
            ));
            line(&[(0.36, 0.8), (0.75, 0.41)]);
        }
        3 => {
            line(&[(0.18, 0.82), (0.76, 0.24)]);
            line(&[(0.68, 0.16), (0.88, 0.36), (0.76, 0.24)]);
            line(&[(0.18, 0.82), (0.34, 0.77)]);
        }
        4 => {
            line(&[(0.12, 0.78), (0.88, 0.78)]);
            painter.circle_filled(point(0.52, 0.42), 2.7, color);
            line(&[(0.52, 0.42), (0.82, 0.2)]);
        }
        5 | 6 | 7 | 8 | 9 | 18 | 19 | 20 => {
            line(&[(0.1, 0.85), (0.9, 0.85)]);
            line(&[(0.1, 0.12), (0.1, 0.85)]);
            let graph: Vec<(f32, f32)> = (0..=16)
                .map(|step| {
                    let u = step as f32 / 16.;
                    let v = match index {
                        5 => 0.78 - 0.58 * u,
                        6 => 0.78 - 0.58 * u,
                        7 => 0.8 - 0.6 * (u * u * (3. - 2. * u)),
                        8 | 18 => 0.5 - 0.28 * (u * std::f32::consts::TAU * 1.5).sin(),
                        9 => 0.5 - 0.25 * (u * std::f32::consts::TAU).sin(),
                        19 => 0.5 + if step % 4 == 0 { -0.28 } else { 0.22 },
                        _ => 0.5 - 0.3 * u,
                    };
                    (0.12 + 0.76 * u, v)
                })
                .collect();
            line(&graph);
            if matches!(index, 4 | 19) {
                for (u, v) in graph.iter().step_by(4) {
                    painter.circle_filled(point(*u, *v), 1.8, color);
                }
            }
        }
        11 => {
            line(&[(0.24, 0.18), (0.24, 0.82)]);
            painter.add(egui::Shape::convex_polygon(
                [point(0.34, 0.5), point(0.82, 0.18), point(0.82, 0.82)].to_vec(),
                color,
                Stroke::NONE,
            ));
        }
        12 => {
            painter.add(egui::Shape::convex_polygon(
                [point(0.24, 0.12), point(0.82, 0.5), point(0.24, 0.88)].to_vec(),
                color,
                Stroke::NONE,
            ));
        }
        13 => {
            painter.rect_filled(
                Rect::from_min_max(point(0.23, 0.17), point(0.43, 0.83)),
                1.,
                color,
            );
            painter.rect_filled(
                Rect::from_min_max(point(0.58, 0.17), point(0.78, 0.83)),
                1.,
                color,
            );
        }
        14 => {
            line(&[(0.76, 0.18), (0.76, 0.82)]);
            painter.add(egui::Shape::convex_polygon(
                [point(0.66, 0.5), point(0.18, 0.18), point(0.18, 0.82)].to_vec(),
                color,
                Stroke::NONE,
            ));
        }
        15 => {
            painter.circle_stroke(point(0.5, 0.5), w * 0.31, stroke);
            line(&[(0.62, 0.16), (0.88, 0.18), (0.82, 0.43)]);
            line(&[(0.38, 0.84), (0.12, 0.82), (0.18, 0.57)]);
        }
        16 => {
            painter.add(egui::Shape::closed_line(
                [
                    point(0.18, 0.84),
                    point(0.38, 0.16),
                    point(0.64, 0.84),
                    point(0.18, 0.84),
                ]
                .to_vec(),
                stroke,
            ));
            line(&[(0.5, 0.68), (0.78, 0.3)]);
            painter.circle_filled(point(0.78, 0.3), 1.8, color);
        }
        17 => {
            line(&[(0.12, 0.75), (0.32, 0.58), (0.48, 0.66), (0.86, 0.25)]);
            line(&[(0.65, 0.25), (0.86, 0.25), (0.86, 0.46)]);
        }
        22 => {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Ph",
                egui::FontId::proportional(10.),
                color,
            );
        }
        23 => {
            for (i, u) in [0.25, 0.5, 0.75].into_iter().enumerate() {
                line(&[(u, 0.15), (u, 0.85)]);
                let v = [0.35, 0.68, 0.45][i];
                painter.circle_filled(point(u, v), 2.1, color);
            }
        }
        _ => {
            painter.circle_stroke(rect.center(), w * 0.28, stroke);
        }
    }
}

impl FreeloidApp {
    pub fn piano_toolbar(&mut self, ui: &mut egui::Ui) {
        use PianoTool::*;
        egui::ScrollArea::horizontal()
            .id_salt("piano_toolbar_scroll")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    let tools = [
                        (Select, tr!("controls.select_tool", "Select · 1")),
                        (
                            if self.piano_tool == DrawPlus {
                                DrawPlus
                            } else {
                                Draw
                            },
                            tr!("controls.pen_tool", "Pen · 2"),
                        ),
                        (Erase, tr!("controls.eraser_tool", "Eraser · 3")),
                        (Knife, tr!("controls.knife_tool", "Knife · 4")),
                        (
                            PitchPoint,
                            tr!("controls.pitch_point_tool", "Pitch point · 5"),
                        ),
                        (
                            DrawPitch,
                            tr!("controls.draw_pitch_tool", "Draw pitch · Shift+1"),
                        ),
                        (
                            PitchLine,
                            tr!("controls.pitch_line_tool", "Pitch line · Shift+2"),
                        ),
                        (
                            PitchSCurve,
                            tr!("controls.pitch_scurve_tool", "S curve · Shift+3"),
                        ),
                        (
                            PitchSineWave,
                            tr!("controls.pitch_sine_tool", "Sine wave · Shift+4"),
                        ),
                        (
                            PitchSmoothen,
                            tr!("controls.pitch_smooth_tool", "Smooth pitch · Shift+5"),
                        ),
                    ];
                    for (tool, label) in tools {
                        if icon(ui, tool as usize, self.piano_tool == tool, &label).clicked() {
                            self.piano_tool = tool;
                        }
                        if matches!(tool, Draw | DrawPlus) {
                            ui.menu_button("▾", |ui| {
                                for (mode, title) in [
                                    (Draw, tr!("controls.pen", "Pen")),
                                    (DrawPlus, tr!("controls.pen_plus", "Pen plus")),
                                ] {
                                    if ui
                                        .selectable_value(&mut self.piano_tool, mode, title)
                                        .clicked()
                                    {
                                        ui.close();
                                    }
                                }
                            });
                        }
                    }
                    ui.separator();
                    for (i, value, label) in [
                        (
                            17,
                            &mut self.pitch_overwrite,
                            tr!("controls.overwrite_pitch", "Overwrite pitch"),
                        ),
                        (
                            18,
                            &mut self.show_vibrato,
                            tr!("controls.show_vibrato", "Show vibrato"),
                        ),
                        (
                            19,
                            &mut self.show_pitch,
                            tr!("controls.show_pitch_points", "Show pitch points"),
                        ),
                        (
                            20,
                            &mut self.show_final_pitch,
                            tr!("controls.show_final_pitch", "Show final pitch"),
                        ),
                        (
                            22,
                            &mut self.show_phonemes,
                            tr!("controls.show_phonemes", "Phonemes"),
                        ),
                        (
                            23,
                            &mut self.show_expressions,
                            tr!("controls.show_expressions", "Expressions"),
                        ),
                    ] {
                        if icon(ui, i, *value, &label).clicked() {
                            *value = !*value;
                        }
                    }
                    ui.separator();
                    ui.toggle_value(
                        &mut self.show_ghost_notes,
                        tr!("controls.ghost_notes", "Ghost notes"),
                    );
                    if self.snap_ticks > 1 {
                        self.editor.saved_snap = self.snap_ticks;
                    }
                    egui::ComboBox::from_id_salt("grid")
                        .width(65.)
                        .selected_text(if self.snap_ticks == 1 {
                            tr!("controls.snap_off", "Off")
                        } else {
                            format!("1/{}", 1920 / self.snap_ticks)
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.snap_ticks,
                                1,
                                tr!("controls.snap_off", "Off"),
                            );
                            for d in [1, 2, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128] {
                                ui.selectable_value(
                                    &mut self.snap_ticks,
                                    1920 / d,
                                    format!("1/{d}"),
                                );
                            }
                        });
                    if let Some(part) = self.part() {
                        ui.label(&part.name);
                    }
                });
            });
    }
    pub fn zoom_time(&mut self, piano: bool, _x: f32, viewport: f32, factor: f32) {
        if factor == 1. || !factor.is_finite() || factor <= 0. {
            return;
        }
        let zoom = |scroll: &mut f32, scale: &mut f32, viewport: f32, max: f32| {
            let at_left_edge = *scroll <= f32::EPSILON;
            let center_tick = *scroll + viewport * 0.5 / *scale;
            *scale = (*scale * factor).clamp(4. / 480., max / 480.);
            *scroll = if at_left_edge {
                0.
            } else {
                (center_tick - viewport * 0.5 / *scale).max(0.)
            };
        };
        let (scroll, scale, max) = if piano {
            (&mut self.piano_scroll, &mut self.piano_tick_width, 640.)
        } else {
            (
                &mut self.arrangement_scroll,
                &mut self.arrangement_tick_width,
                256.,
            )
        };
        zoom(scroll, scale, viewport, max);
    }

    pub fn timeline(&mut self, ui: &mut egui::Ui, r: Rect, piano: bool) {
        let response = ui.interact(
            r,
            ui.scope_id().with(("timeline", piano)),
            Sense::click_and_drag(),
        );
        let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
        p.rect_filled(r, 0., Color32::from_gray(39));
        if let Some(pos) = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
        {
            let dx = pos.x - r.left();
            let tick = if piano {
                self.piano_scroll + dx / self.piano_tick_width
            } else {
                self.arrangement_scroll + dx / self.arrangement_tick_width
            };
            let (zoom, wheel, modifiers) =
                ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta, i.modifiers));
            let factor = if modifiers.ctrl || modifiers.command {
                zoom * (wheel.y * 0.004).exp()
            } else {
                zoom
            };
            self.zoom_time(piano, dx, r.width(), factor);
            if !piano
                && self.playing
                && !self.arrangement_view.playhead_drag
                && response.hovered()
                && ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary))
            {
                self.arrangement_view.playhead_drag = true;
                self.arrangement_view.resume_after_playhead_drag = true;
                self.toggle_playback();
            }
            if !piano && (response.clicked() || response.dragged_by(egui::PointerButton::Primary)) {
                let tick = tick.max(0.);
                self.seek(tick);
                self.piano_scroll = tick;
            }
        }
        let (scroll, scale) = if piano {
            (self.piano_scroll, self.piano_tick_width)
        } else {
            (self.arrangement_scroll, self.arrangement_tick_width)
        };
        let axis = self.project.axis();
        grid(&p, r, scroll, scale, &axis, 0, true);
        let id = response.id.with("marker");
        if response.secondary_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let raw = (scroll + (pos.x - r.left()) / scale).round().max(0.) as i32;
            let m = axis.meter(raw);
            let unit = if piano { self.snap_ticks } else { m.beat() };
            let snapped = m.tick + ((raw - m.tick) / unit) * unit;
            let meter_ticks = axis.meters.iter().skip(1).map(|m| m.tick);
            let tick = self
                .project
                .tempos
                .keys()
                .copied()
                .chain(meter_ticks)
                .min_by_key(|t| (*t - raw).abs())
                .filter(|t| (*t - raw).abs() as f32 * scale < 6.)
                .unwrap_or(snapped);
            ui.data_mut(|d| d.insert_temp(id, tick));
        }
        response.context_menu(|ui| {
            let tick = ui.data(|d| d.get_temp::<i32>(id)).unwrap_or_default();
            let m = axis.meter(tick);
            let bar = m.at(tick).0;
            ui.label(tr!(
                "controls.bar_tick",
                "Bar {bar} · tick {tick}",
                bar = bar + 1,
                tick = tick
            ));
            if tick == 0 || self.project.tempos.contains_key(&tick) {
                ui.add(
                    egui::DragValue::new(self.project.bpm_mut(tick))
                        .speed(0.25)
                        .range(30.0..=300.0)
                        .suffix(tr!("unit.bpm", " BPM")),
                );
                if tick > 0
                    && ui
                        .button(tr!("controls.remove_tempo_change", "Remove tempo change"))
                        .clicked()
                {
                    self.project.tempos.remove(&tick);
                    ui.close();
                }
            } else if ui
                .button(tr!("controls.add_tempo_change", "Add tempo change"))
                .clicked()
            {
                self.project.set_tempo(tick, self.project.bpm_at(tick));
            }
            ui.separator();
            let explicit_meter = self.project.meters.contains_key(&bar);
            let (mut num, mut den) = explicit_meter
                .then(|| self.project.meters[&bar])
                .unwrap_or((m.numerator, m.denominator));
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut num).range(1..=32));
                ui.label("/");
                egui::ComboBox::from_id_salt("div")
                    .selected_text(den.to_string())
                    .width(50.)
                    .show_ui(ui, |ui| {
                        for d in [1, 2, 4, 8, 16, 32] {
                            ui.selectable_value(&mut den, d, d.to_string());
                        }
                    });
            });
            if (num, den) != (m.numerator, m.denominator) {
                self.project.set_meter(bar, num, den);
            }
            if explicit_meter
                && ui
                    .button(tr!(
                        "controls.remove_time_signature",
                        "Remove time signature"
                    ))
                    .clicked()
            {
                self.project.meters.remove(&bar);
                ui.close();
            }
        });
        let mut markers = std::collections::BTreeMap::<i32, String>::new();
        for m in axis.meters.iter().skip(1) {
            markers.insert(m.tick, format!("{}/{} ", m.numerator, m.denominator));
        }
        for (&tick, &bpm) in &self.project.tempos {
            markers.entry(tick).or_default().push_str(&tr!(
                "controls.bpm_marker",
                "{bpm} BPM",
                bpm = bpm
            ));
        }
        for (tick, text) in markers {
            let x = r.left() + (tick as f32 - scroll) * scale;
            p.vline(x, r.y_range(), Stroke::new(2., accent_hover()));
            let label = p.layout_no_wrap(text, egui::FontId::proportional(11.), Color32::WHITE);
            let box_rect =
                Rect::from_min_size(Pos2::new(x, r.top() + 2.), label.size() + Vec2::new(8., 4.));
            p.rect_filled(box_rect, 2., accent_primary());
            p.galley(box_rect.min + Vec2::new(4., 2.), label, Color32::WHITE);
        }
        if !piano {
            let x = r.left() + (self.playhead - scroll) * scale;
            p.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(x - 5., r.top()),
                    Pos2::new(x + 5., r.top()),
                    Pos2::new(x, r.top() + 8.),
                ],
                accent_hover(),
                Stroke::new(0.7, Color32::from_gray(20)),
            ));
            p.vline(
                x,
                (r.top() + 8.)..=(r.bottom() + 1.),
                Stroke::new(1.5, accent_hover()),
            );
        }
    }
}

pub fn grid(
    p: &egui::Painter,
    r: Rect,
    scroll: f32,
    scale: f32,
    axis: &model::TimeAxis,
    snap: i32,
    ruler: bool,
) {
    let right = scroll + r.width() / scale;
    for (i, &m) in axis.meters.iter().enumerate() {
        let end = axis
            .meters
            .get(i + 1)
            .map_or(right, |m| right.min(m.tick as f32));
        if end <= scroll || m.tick as f32 > right {
            continue;
        }
        let first = m.at((scroll as i32).max(m.tick)).0;
        let last = m.at(end as i32).0;
        let stride = (32. / (m.length() as f32 * scale)).ceil().max(1.) as i32;
        for bar in first..=last {
            let tick = m.bar_tick(bar);
            if tick as f32 >= end {
                break;
            }
            let x = r.left() + (tick as f32 - scroll) * scale;
            if ruler && (bar - m.bar) % stride != 0 {
                continue;
            }
            if !ruler && (bar - m.bar) % 2 == 0 {
                let next_tick = m.bar_tick(bar + 1).min(end as i32);
                let bar_right = r.left() + (next_tick as f32 - scroll) * scale;
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(x, r.top()), Pos2::new(bar_right, r.bottom())),
                    0.,
                    Color32::from_white_alpha(4),
                );
            }
            p.vline(
                x,
                r.y_range(),
                Stroke::new(if ruler { 1. } else { 1.25 }, Color32::from_gray(105)),
            );
            if ruler {
                p.text(
                    Pos2::new(x + 4., r.center().y),
                    egui::Align2::LEFT_CENTER,
                    (bar + 1).to_string(),
                    egui::FontId::proportional(12.),
                    Color32::LIGHT_GRAY,
                );
                continue;
            }
            let mut step = if snap > 1 { snap } else { m.beat() };
            while snap <= 1 && step % 2 == 0 && step as f32 * scale >= 32. {
                step /= 2;
            }
            while step as f32 * scale < 6. {
                step *= 2;
            }
            for (unit, shade) in [(step, 47), (m.beat(), 76)] {
                if unit as f32 * scale < 5. {
                    continue;
                }
                for offset in (unit..m.length()).step_by(unit as usize) {
                    p.vline(
                        x + offset as f32 * scale,
                        r.y_range(),
                        Stroke::new(1., Color32::from_gray(shade)),
                    );
                }
            }
        }
    }
}

pub struct ScrollBarState {
    pub changed: bool,
    pub dragging: bool,
}

pub fn scroll_bar(
    ui: &mut egui::Ui,
    r: Rect,
    id: &str,
    offset: &mut f32,
    visible: f32,
    extent: f32,
) -> ScrollBarState {
    let old_offset = *offset;
    let widget_id = ui.scope_id().with(id);
    let response = ui.interact(r, widget_id, Sense::click_and_drag());
    let limit = (extent - visible).max(0.);
    let width = (r.width() * visible / extent.max(1.))
        .max(25.)
        .min(r.width());
    let travel = (r.width() - width).max(1.);
    let thumb = Rect::from_min_size(
        r.min + Vec2::new(*offset / limit.max(1.) * travel, 0.),
        Vec2::new(width, r.height()),
    );
    let drag_id = widget_id.with("drag_origin");
    if response.drag_started() {
        let press = ui
            .input(|input| input.pointer.press_origin())
            .or_else(|| response.interact_pointer_pos());
        if let Some(pointer) = press
            && thumb.contains(pointer)
        {
            ui.data_mut(|data| data.insert_temp(drag_id, (pointer.x, *offset)));
        }
    }
    let mut dragging = false;
    if response.dragged() {
        if let (Some(pointer), Some((origin_x, origin_offset))) = (
            response.interact_pointer_pos(),
            ui.data(|data| data.get_temp::<(f32, f32)>(drag_id)),
        ) {
            *offset = origin_offset + (pointer.x - origin_x) * limit / travel;
            dragging = true;
        }
    }
    if response.drag_stopped() {
        ui.data_mut(|data| data.remove::<(f32, f32)>(drag_id));
    }
    if !response.dragged()
        && !response.drag_stopped()
        && response.clicked()
        && let Some(pos) = response.interact_pointer_pos()
        && !thumb.contains(pos)
    {
        *offset = (pos.x - r.left() - width * 0.5) * limit / travel;
    }
    *offset = offset.clamp(0., limit);
    ui.painter().rect_filled(r, 1., Color32::from_gray(28));
    let thumb = Rect::from_min_size(
        r.min + Vec2::new(*offset / limit.max(1.) * travel, 0.),
        Vec2::new(width, r.height()),
    );
    ui.painter().rect_filled(
        thumb.shrink(2.),
        3.,
        if response.hovered() || response.dragged() {
            accent_hover()
        } else {
            Color32::from_gray(90)
        },
    );
    ScrollBarState {
        changed: (*offset - old_offset).abs() > f32::EPSILON,
        dragging,
    }
}
