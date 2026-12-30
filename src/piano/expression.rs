use super::*;
use crate::tr;

pub(super) const PARAMS: [(&str, i32, i32, i32); 10] = [
    ("vel", 0, 200, 100),
    ("vol", 0, 200, 100),
    ("atk", 0, 200, 100),
    ("dec", 0, 100, 0),
    ("mod", 0, 100, 0),
    ("alt", 0, 16, 0),
    ("shft", -36, 36, 0),
    ("dyn", -240, 120, 0),
    ("pitd", -1200, 1200, 0),
    ("vibrato", 0, 100, 0),
];

pub(super) fn value_for(y: f32, r: Rect, lo: i32, hi: i32) -> i32 {
    (lo as f32 + (r.bottom() - 4. - y) / (r.height() - 8.) * (hi - lo) as f32)
        .round()
        .clamp(lo as f32, hi as f32) as i32
}

pub(super) fn transform_curve(drag: &CurveDrag, dt: i32, dv: i32) -> model::Curve {
    if dt == 0 && dv == 0 {
        return drag.original.clone();
    }
    let (a, b) = (
        drag.ticks.0.min(drag.ticks.1),
        drag.ticks.0.max(drag.ticks.1),
    );
    let points = drag.original.selected_points(a, b);
    let (min_y, max_y) = points
        .iter()
        .fold((i32::MAX, i32::MIN), |(lo, hi), (_, y)| {
            (lo.min(*y), hi.max(*y))
        });
    let center = (min_y.saturating_add(max_y)) / 2;
    let dest = (
        transform_curve_tick(drag, a, dt),
        transform_curve_tick(drag, b, dt),
    );
    let points = points
        .into_iter()
        .map(|(x, y)| {
            let nx = transform_curve_tick(drag, x, dt);
            let ny = match drag.tool {
                CurveTool::VerticalShift => {
                    y.saturating_add(dv).clamp(drag.values.0, drag.values.1)
                }
                CurveTool::VerticalStretch => {
                    let scale = 1. + dv as f64 / (drag.values.1 - drag.values.0).max(1) as f64;
                    (center as f64 + (y - center) as f64 * scale).round_ties_even() as i32
                }
                .clamp(drag.values.0, drag.values.1),
                _ => y,
            };
            (nx, ny)
        })
        .collect::<Vec<_>>();
    if dest.1 < a || b < dest.0 {
        drag.original
            .replace_range(a, b, [], drag.values)
            .replace_range(dest.0, dest.1, points, drag.values)
    } else {
        drag.original
            .replace_range(a.min(dest.0), b.max(dest.1), points, drag.values)
    }
}

pub(super) fn transform_curve_tick(drag: &CurveDrag, x: i32, dt: i32) -> i32 {
    match drag.tool {
        CurveTool::HorizontalShift => x.saturating_add(dt),
        CurveTool::HorizontalStretch => {
            let (a, b) = drag.ticks;
            let center = (a as f64 + b as f64) / 2.;
            let scale = (1. + dt as f64 / (b - a).max(1) as f64).max(0.01);
            (center + (x as f64 - center) * scale).round_ties_even() as i32
        }
        _ => x,
    }
    .max(0)
}

impl FreeloidApp {
    pub(super) fn selected_phonemes(&mut self) -> Vec<model::PhonemeGroup> {
        let Some(track) = self.project.tracks.get(self.selected_track) else {
            return Vec::new();
        };
        let Some(part) = track.voice_parts.get(self.selected_part) else {
            return Vec::new();
        };
        let bank = self
            .voicebanks
            .iter()
            .find(|bank| track.voicebank_path.as_deref() == bank.root.to_str());
        let bank_path = bank.map(|bank| bank.root.as_path());
        let axis = self.project.axis();
        if self.phoneme_cache.as_ref().is_some_and(|cache| {
            cache.matches(
                self.selected_track,
                self.selected_part,
                track,
                part,
                &axis,
                &self.project.expression_descriptors,
                bank_path,
            )
        }) {
            return self
                .phoneme_cache
                .as_ref()
                .map_or_else(Vec::new, |cache| cache.groups.clone());
        }
        let groups = track.phonemes(part, bank, &axis, &self.project.expression_descriptors);
        self.phoneme_cache = Some(PhonemeCache {
            track_index: self.selected_track,
            part_index: self.selected_part,
            engine_id: track.engine_id.clone(),
            phonemizer: track.phonemizer.clone(),
            voice_color: track.voice_color.clone(),
            voicebank_path: track.voicebank_path.clone(),
            track_descriptors: track.expression_descriptors.clone(),
            part_position: part.position,
            notes: part.notes.clone(),
            axis,
            project_descriptors: self.project.expression_descriptors.clone(),
            bank_path: bank_path.map(std::path::Path::to_path_buf),
            groups: groups.clone(),
        });
        groups
    }

    pub(super) fn expression_lane(
        &mut self,
        ui: &mut egui::Ui,
        r: Rect,
        g: Grid,
        phones: &[model::PhonemeGroup],
    ) {
        let (generated_indexes, display_phones) = self
            .project
            .tracks
            .get(self.selected_track)
            .and_then(|track| {
                let part = track.voice_parts.get(self.selected_part)?;
                let mut indexes =
                    std::collections::HashMap::<Uuid, std::collections::BTreeSet<usize>>::new();
                let mut display = Vec::new();
                for phone in phones {
                    let Some(note) = part.notes.get(phone.notes.start) else {
                        continue;
                    };
                    indexes
                        .entry(note.id)
                        .or_default()
                        .insert(phone.phoneme_index);
                    let start = note.position.saturating_add(phone.offset);
                    let end = part
                        .notes
                        .get(phone.notes.end.saturating_sub(1))
                        .map_or(note.end(), |last| last.end());
                    display.push((
                        note.id,
                        phone.phoneme_index,
                        start,
                        end.max(start + 1),
                        phone.phonemizer_expressions.clone(),
                    ));
                }
                let mut starts_by_note = std::collections::HashMap::<Uuid, Vec<i32>>::new();
                for (id, _, start, _, _) in &display {
                    starts_by_note.entry(*id).or_default().push(*start);
                }
                for starts in starts_by_note.values_mut() {
                    starts.sort_unstable();
                    starts.dedup();
                }
                for (id, _, start, end, _) in &mut display {
                    let Some(next_start) = starts_by_note.get(id).and_then(|starts| {
                        let next = starts.partition_point(|candidate| candidate <= start);
                        starts.get(next).copied()
                    }) else {
                        continue;
                    };
                    *end = (*end).min(next_start).max(start.saturating_add(1));
                }
                Some((indexes, display))
            })
            .unwrap_or_default();
        let left = Rect::from_min_max(pos2(r.left() - 60., r.top()), r.left_bottom());
        let split = Rect::from_min_size(left.min - vec2(0., 4.), vec2(r.width() + 60., 5.));
        let bar = ui
            .interact(split, ui.scope_id().with("exp size"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeVertical);
        if bar.drag_started() {
            self.editor.expression_resize_origin =
                ui.input(|input| input.pointer.press_origin().map(|pos| (pos.y, r.height())));
        }
        if bar.dragged()
            && let (Some((start_y, start_height)), Some(pos)) = (
                self.editor.expression_resize_origin,
                ui.input(|input| input.pointer.interact_pos()),
            )
        {
            let max_height = (self.editor.viewport.y + r.height() - 115.).clamp(132., 600.);
            self.editor.expression_height =
                (start_height - (pos.y - start_y)).clamp(132., max_height);
        }
        if bar.drag_stopped() {
            self.editor.expression_resize_origin = None;
        }
        ui.painter().rect_filled(split, 0., Color32::from_gray(62));
        let columns = 2usize;
        let rows = PARAMS.len().div_ceil(columns);
        let inner = left.shrink2(vec2(1., 2.));
        let cell_width = inner.width() / columns as f32;
        let cell_height = (inner.height() / rows as f32).min(20.);
        let tab_painter = ui.painter().with_clip_rect(left.intersect(ui.clip_rect()));
        for (i, (name, _, _, _)) in PARAMS.iter().enumerate() {
            let column = i / rows;
            let row = i % rows;
            let rect = Rect::from_min_size(
                inner.min + vec2(column as f32 * cell_width, row as f32 * cell_height),
                vec2((cell_width - 1.).max(1.), (cell_height - 1.).max(1.)),
            );
            let resp = ui.interact(rect, ui.scope_id().with(("parameter", i)), Sense::click());
            if resp.clicked() {
                self.editor.parameter = i;
            }
            tab_painter.rect_filled(
                rect,
                2.,
                if self.editor.parameter == i {
                    accent_primary()
                } else if resp.hovered() {
                    Color32::from_gray(55)
                } else {
                    Color32::from_gray(34)
                },
            );
            tab_painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                if *name == "vibrato" {
                    tr!("expression.vibrato_abbr", "VIB")
                } else {
                    name.to_uppercase()
                },
                FontId::proportional(10.),
                Color32::WHITE,
            );
        }
        let (name, lo, hi, default) = PARAMS[self.editor.parameter];
        let continuous = matches!(name, "pitd" | "dyn");
        let r = if !continuous {
            let maximum_index = generated_indexes
                .values()
                .flat_map(|indexes| indexes.iter().copied())
                .max()
                .unwrap_or(0);
            self.editor.phoneme_index = self.editor.phoneme_index.min(maximum_index);
            let selector =
                Rect::from_min_max(r.min, pos2(r.right(), (r.top() + 22.).min(r.bottom())));
            let response = ui.put(
                selector.shrink2(vec2(4., 1.)),
                egui::DragValue::new(&mut self.editor.phoneme_index)
                    .range(0..=maximum_index)
                    .prefix(tr!("expression.phoneme_prefix", "Phoneme "))
                    .suffix(tr!("expression.phoneme_suffix", " index")),
            );
            response.on_hover_text(tr!(
                "expression.choose_indexed",
                "Choose the indexed phoneme expression to edit"
            ));
            Rect::from_min_max(pos2(r.left(), selector.bottom()), r.max)
        } else {
            r
        };
        if continuous {
            for (i, tool) in [
                CurveTool::Select,
                CurveTool::Pen,
                CurveTool::Line,
                CurveTool::Eraser,
                CurveTool::VerticalStretch,
                CurveTool::HorizontalStretch,
                CurveTool::VerticalShift,
                CurveTool::HorizontalShift,
            ]
            .into_iter()
            .enumerate()
            {
                let rect = Rect::from_min_size(r.min + vec2(i as f32 * 28., 1.), vec2(26., 19.));
                let response =
                    ui.interact(rect, ui.scope_id().with(("curve tool", i)), Sense::click());
                if response.clicked() {
                    self.editor.curve_tool = tool;
                }
                if self.editor.curve_tool == tool {
                    ui.painter().rect_filled(rect, 2., accent_primary());
                }
                let label = ["↖", "✎", "╱", "⌫", "↕↔", "↔↔", "↕+", "↔+"][i];
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(12.),
                    Color32::WHITE,
                );
                response.on_hover_text(
                    [
                        tr!("expression.curve_select_range", "Select curve range"),
                        tr!("expression.curve_draw_curve", "Draw curve"),
                        tr!("expression.curve_draw_line", "Draw line"),
                        tr!("expression.curve_reset_curve", "Reset curve"),
                        tr!("expression.curve_stretch_v", "Stretch vertically"),
                        tr!("expression.curve_stretch_h", "Stretch horizontally"),
                        tr!("expression.curve_shift_v", "Shift vertically"),
                        tr!("expression.curve_shift_h", "Shift horizontally"),
                    ][i]
                        .clone(),
                );
            }
        }
        let r = if continuous {
            Rect::from_min_max(r.min + vec2(0., 24.), r.max)
        } else {
            r
        };
        let y = |v: f32| r.bottom() - 4. - (v - lo as f32) / (hi - lo) as f32 * (r.height() - 8.);
        let resp = ui.interact(r, ui.scope_id().with("expression"), Sense::click_and_drag());
        let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
        p.rect_filled(r, 0., Color32::from_gray(32));
        controls::grid(
            &p,
            r,
            self.piano_scroll,
            g.w,
            g.axis,
            self.snap_ticks,
            false,
        );
        p.hline(
            r.x_range(),
            y(default as f32),
            Stroke::new(1., Color32::GRAY),
        );
        let pointer = resp.interact_pointer_pos();
        let cancelled = self.editor.curve_cancelled;
        if !ui.input(|i| i.pointer.any_down()) {
            self.editor.curve_cancelled = false;
        }
        if !cancelled
            && (resp.drag_started() || resp.clicked() || resp.secondary_clicked())
            && let Some(pos) = pointer
        {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
            let tick = |x| {
                (g.tick(x).floor() as i32).div_euclid(self.snap_ticks.max(1))
                    * self.snap_ticks.max(1)
            };
            let ticks = tick(origin.x).max(0);
            let selected = self
                .editor
                .curve_selection
                .as_ref()
                .filter(|(n, a, b)| n == name && a != b)
                .map(|(_, a, b)| (*a, *b));
            let transform = matches!(
                self.editor.curve_tool,
                CurveTool::VerticalStretch
                    | CurveTool::HorizontalStretch
                    | CurveTool::VerticalShift
                    | CurveTool::HorizontalShift
            );
            let secondary = resp.drag_started_by(Secondary) || resp.secondary_clicked();
            if (!transform || selected.is_some())
                && let Some(part) = self.part()
            {
                self.editor.curve_drag = Some(CurveDrag {
                    name: name.into(),
                    tool: if secondary {
                        CurveTool::Eraser
                    } else {
                        self.editor.curve_tool
                    },
                    origin,
                    last: origin,
                    ticks: selected.unwrap_or((ticks, ticks)),
                    values: (lo, hi),
                    original: part.curves.get(name).cloned().unwrap_or_default(),
                    existed: part.curves.contains_key(name),
                });
            }
            if continuous && !secondary && self.editor.curve_tool == CurveTool::Select {
                self.select_notes(vec![]);
                self.editor.curve_selection = Some((name.into(), ticks, ticks));
            }
        }
        if !cancelled
            && continuous
            && resp.dragged_by(Primary)
            && let Some(pos) = pointer
        {
            let start = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
            let snap = self.snap_ticks.max(1);
            let a = (g.tick(start.x).floor() as i32).div_euclid(snap) * snap;
            let b = (g.tick(pos.x).floor() as i32).div_euclid(snap) * snap;
            if self.editor.curve_tool == CurveTool::Select {
                let end = self
                    .part()
                    .map_or(0, |p| p.length(g.axis.meter(p.position).length()));
                let (a, b) = (a.min(b).max(0), a.max(b).min(end));
                self.editor.curve_selection = (a < b).then(|| (name.into(), a, b));
            }
            if let Some(drag) = self.editor.curve_drag.as_ref().filter(|d| {
                d.name == name
                    && matches!(
                        d.tool,
                        CurveTool::VerticalStretch
                            | CurveTool::HorizontalStretch
                            | CurveTool::VerticalShift
                            | CurveTool::HorizontalShift
                    )
            }) {
                let drag = CurveDrag {
                    name: drag.name.clone(),
                    tool: drag.tool,
                    origin: drag.origin,
                    last: drag.last,
                    ticks: drag.ticks,
                    values: drag.values,
                    original: drag.original.clone(),
                    existed: drag.existed,
                };
                let dt = (g.tick(pos.x).floor() as i32).div_euclid(snap) * snap
                    - (g.tick(drag.origin.x).floor() as i32).div_euclid(snap) * snap;
                let dv = value_for(pos.y, r, lo, hi) - value_for(drag.origin.y, r, lo, hi);
                if let Some(part) = self.part_mut() {
                    let curve = part.curves.entry(name.into()).or_default();
                    *curve = transform_curve(&drag, dt, dv);
                }
                let (a, b) = drag.ticks;
                self.editor.curve_selection = Some((
                    name.into(),
                    transform_curve_tick(&drag, a, dt),
                    transform_curve_tick(&drag, b, dt),
                ));
            }
        }
        let tool = self
            .editor
            .curve_drag
            .as_ref()
            .map_or(self.editor.curve_tool, |d| d.tool);
        let prev = self.editor.curve_drag.as_ref().map(|d| {
            if tool == CurveTool::Line {
                d.origin
            } else {
                d.last
            }
        });
        let original = self
            .editor
            .curve_drag
            .as_ref()
            .filter(|_| tool == CurveTool::Line)
            .map(|d| d.original.clone());
        if let Some(drag) = self.editor.curve_drag.as_mut()
            && let Some(pos) = pointer
        {
            drag.last = pos;
        }
        if resp.drag_stopped() || resp.clicked() || resp.secondary_clicked() {
            self.editor.curve_drag = None;
        }
        let selection = self
            .editor
            .curve_selection
            .as_ref()
            .filter(|(n, _, _)| n == name)
            .map(|(_, a, b)| (*a, *b));
        let phoneme_index = self.editor.phoneme_index;
        let Some(part) = self.part_mut() else { return };
        if !cancelled
            && (resp.dragged() || resp.clicked() || resp.secondary_clicked() || resp.drag_stopped())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let value = |y: f32| {
                if resp.dragged_by(Secondary)
                    || resp.secondary_clicked()
                    || resp.drag_stopped_by(Secondary)
                {
                    default
                } else {
                    (lo as f32 + (r.bottom() - 4. - y) / (r.height() - 8.) * (hi - lo) as f32)
                        .round()
                        .clamp(lo as f32, hi as f32) as i32
                }
            };
            let prev = prev.unwrap_or(pos);
            let end = part.length(g.axis.meter(part.position).length());
            let a = g.pitch(prev).0.clamp(0, end);
            let b = g.pitch(pos).0.clamp(0, end);
            if continuous && matches!(tool, CurveTool::Pen | CurveTool::Line | CurveTool::Eraser) {
                let curve = part.curves.entry(name.into()).or_default();
                if let Some(original) = original {
                    *curve = original;
                }
                curve.write(a, b, |x| {
                    if tool == CurveTool::Eraser {
                        return default;
                    }
                    value(if a == b {
                        pos.y
                    } else {
                        prev.y + (pos.y - prev.y) * (x - a) as f32 / (b - a) as f32
                    })
                });
            } else if !continuous {
                for n in &mut part.notes {
                    if n.end() > a.min(b) && n.position <= a.max(b) {
                        if !generated_indexes
                            .get(&n.id)
                            .is_some_and(|indexes| indexes.contains(&phoneme_index))
                        {
                            continue;
                        }
                        let v = value(pos.y);
                        if name == "vibrato" {
                            n.vibrato.length = v as f32;
                        } else if matches!(
                            name,
                            "vel" | "vol" | "atk" | "dec" | "mod" | "alt" | "shft"
                        ) {
                            n.set_phoneme_expression(
                                phoneme_index,
                                name,
                                (v != default).then_some(v),
                            );
                        } else if v == default {
                            n.expressions.remove(name);
                        } else {
                            n.expressions.insert(name.into(), v);
                        }
                    }
                }
            }
        }
        if continuous {
            let pts = (0..=r.width() as usize)
                .map(|dx| {
                    let x = r.left() + dx as f32;
                    pos2(x, y(part.curve(name, g.tick(x).round() as i32)))
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(1.6, accent_hover())));
            if let Some((a, b)) = selection {
                let x1 = g.x(a as f32);
                let x2 = g.x(b as f32);
                p.rect_filled(
                    Rect::from_min_max(pos2(x1.min(x2), r.top()), pos2(x1.max(x2), r.bottom())),
                    0.,
                    Color32::from_rgba_unmultiplied(226, 47, 76, 45),
                );
                p.vline(x1.min(x2), r.y_range(), Stroke::new(1., accent_hover()));
                p.vline(x1.max(x2), r.y_range(), Stroke::new(1., accent_hover()));
            }
        } else {
            for (note_id, index, start, end, suggestions) in &display_phones {
                let Some(note) = part.notes.iter().find(|note| note.id == *note_id) else {
                    continue;
                };
                let x1 = g.x(*start as f32);
                let x2 = g.x(*end as f32).max(x1 + 1.);
                let overridden =
                    name != "vibrato" && note.phoneme_expression_overridden(*index, name);
                let v = if name == "vibrato" {
                    note.vibrato.length
                } else if matches!(name, "vel" | "vol" | "atk" | "dec" | "mod" | "alt" | "shft") {
                    note.phoneme_expression_with_suggestion(*index, name, suggestions.get(name))
                        .unwrap_or(default as f32)
                } else {
                    *note.expressions.get(name).unwrap_or(&default) as f32
                };
                let top = pos2(x1 + 2., y(v));
                let alpha = if overridden { 72 } else { 36 };
                p.rect_filled(
                    Rect::from_min_max(pos2(x1, top.y), pos2(x2, y(default as f32))),
                    0.,
                    accent_primary().linear_multiply(alpha as f32 / 255.),
                );
                p.line_segment(
                    [pos2(top.x, y(default as f32)), top],
                    Stroke::new(2., accent_primary()),
                );
                p.hline(x1..=x2, top.y, Stroke::new(1., accent_hover()));
                p.circle_filled(top, 3., accent_hover());
            }
        }
    }
}
