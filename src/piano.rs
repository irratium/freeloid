use super::*;
use crate::tr;
use PianoTool::*;
use egui::{
    Align2, FontId,
    PointerButton::{Middle, Primary, Secondary},
    pos2, vec2,
};
mod editing;
mod expression;
#[cfg(test)]
use expression::transform_curve;
mod pitch;
mod vibrato;
use pitch::{PitchShape, Preview};
use vibrato::{VibControl, VibDrag};

pub(crate) struct PhonemeCache {
    track_index: usize,
    part_index: usize,
    engine_id: String,
    phonemizer: String,
    voice_color: Option<String>,
    voicebank_path: Option<String>,
    track_descriptors: Vec<model::ExpressionDescriptor>,
    part_position: i32,
    notes: Vec<Note>,
    axis: model::TimeAxis,
    project_descriptors: std::collections::BTreeMap<String, model::ExpressionDescriptor>,
    bank_path: Option<std::path::PathBuf>,
    groups: Vec<model::PhonemeGroup>,
}

impl PhonemeCache {
    fn matches(
        &self,
        track_index: usize,
        part_index: usize,
        track: &Track,
        part: &VoicePart,
        axis: &model::TimeAxis,
        project_descriptors: &std::collections::BTreeMap<String, model::ExpressionDescriptor>,
        bank_path: Option<&std::path::Path>,
    ) -> bool {
        self.track_index == track_index
            && self.part_index == part_index
            && self.engine_id == track.engine_id
            && self.phonemizer == track.phonemizer
            && self.voice_color == track.voice_color
            && self.voicebank_path == track.voicebank_path
            && self.track_descriptors == track.expression_descriptors
            && self.part_position == part.position
            && self.notes == part.notes
            && self.axis == *axis
            && self.project_descriptors == *project_descriptors
            && self.bank_path.as_deref() == bank_path
    }
}

fn report_slow_piano_sections(
    enabled: bool,
    paint_notes: std::time::Duration,
    phoneme_generation: std::time::Duration,
    expression_lane: std::time::Duration,
) {
    let total = paint_notes + phoneme_generation + expression_lane;
    if !enabled || total < std::time::Duration::from_millis(18) {
        return;
    }
    static LAST_REPORT: std::sync::OnceLock<std::sync::Mutex<std::time::Instant>> =
        std::sync::OnceLock::new();
    let last_report = LAST_REPORT.get_or_init(|| std::sync::Mutex::new(std::time::Instant::now()));
    let Ok(mut last_report) = last_report.lock() else {
        return;
    };
    if last_report.elapsed() < std::time::Duration::from_secs(1) {
        return;
    }
    *last_report = std::time::Instant::now();
    eprintln!(
        "Freeloid piano sections: paint_notes={:.1}ms phoneme_generation={:.1}ms expression_lane={:.1}ms",
        paint_notes.as_secs_f64() * 1000.,
        phoneme_generation.as_secs_f64() * 1000.,
        expression_lane.as_secs_f64() * 1000.,
    );
}

fn value_tip(p: &egui::Painter, pos: Pos2, text: &str) {
    let galley = p.layout_no_wrap(text.to_owned(), FontId::proportional(12.), Color32::WHITE);
    let rect = Rect::from_min_size(Pos2::ZERO, galley.size() + vec2(12., 6.));
    let at = pos2(
        (pos.x + 12.).min(p.clip_rect().right() - rect.width()),
        (pos.y - 32.).max(p.clip_rect().top()),
    );
    p.rect_filled(
        Rect::from_min_size(at, rect.size()),
        3.,
        Color32::from_gray(15),
    );
    p.galley(at + vec2(6., 3.), galley, Color32::WHITE);
}

#[derive(Default)]
pub struct Editor {
    drag: Option<Gesture>,
    clipboard: Vec<Note>,
    field: Option<(Uuid, bool, usize, String, bool)>,
    parameter: usize,
    phoneme_index: usize,
    expression_height: f32,
    expression_resize_origin: Option<(f32, f32)>,
    last_duration: i32,
    context_point: Option<(Uuid, usize)>,
    preview: Option<Preview>,
    consume_preview_click: bool,
    anchor: Option<Uuid>,
    pub(super) viewport: Vec2,
    pub(crate) saved_snap: i32,
    curve_tool: CurveTool,
    curve_selection: Option<(String, i32, i32)>,
    curve_drag: Option<CurveDrag>,
    curve_cancelled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CurveTool {
    Select,
    #[default]
    Pen,
    Line,
    Eraser,
    VerticalStretch,
    HorizontalStretch,
    VerticalShift,
    HorizontalShift,
}
struct CurveDrag {
    name: String,
    tool: CurveTool,
    origin: Pos2,
    last: Pos2,
    ticks: (i32, i32),
    values: (i32, i32),
    original: model::Curve,
    existed: bool,
}

enum Gesture {
    Notes {
        origin: Pos2,
        notes: Vec<Note>,
        edge: i8,
        neighbor: Option<Note>,
    },
    Select(Pos2, Vec<Uuid>),
    Point(Uuid, usize),
    Pitch {
        tool: PianoTool,
        from: (i32, f32),
        erase: bool,
    },
    Erase,
    Vibrato(VibDrag),
}

#[derive(Clone, Copy)]
struct Grid<'a> {
    rect: Rect,
    origin: f32,
    top: f32,
    w: f32,
    h: f32,
    axis: &'a model::TimeAxis,
    part_start: i32,
}
impl Grid<'_> {
    fn ms(self, local: f32) -> f64 {
        self.axis.ms(self.part_start as f64 + local as f64)
    }
    fn after_ms(self, local: f32, ms: f32) -> f32 {
        (self.axis.tick(self.ms(local) + ms as f64) - self.part_start as f64) as f32
    }
    fn x(self, tick: f32) -> f32 {
        self.rect.left() + (tick - self.origin) * self.w
    }
    fn tick(self, x: f32) -> f32 {
        self.origin + (x - self.rect.left()) / self.w
    }
    fn y(self, tone: f32) -> f32 {
        self.rect.top() + (self.top - tone + 0.5) * self.h
    }
    fn tone(self, y: f32) -> f32 {
        self.top + 0.5 - (y - self.rect.top()) / self.h
    }
    fn note(self, n: &Note) -> Rect {
        Rect::from_min_size(
            pos2(
                self.x(n.position as f32),
                self.y(n.tone as f32) - self.h * 0.5 + 1.,
            ),
            vec2((n.duration as f32 * self.w - 1.).max(1.), self.h - 2.),
        )
    }
    fn point(self, n: &Note, q: &model::PitchPoint) -> Pos2 {
        pos2(
            self.x(self.after_ms(n.position as f32, q.x)),
            self.y(n.tone as f32 + n.tuning as f32 / 100. + q.y / 10.),
        )
    }
    fn pitch(self, pos: Pos2) -> (i32, f32) {
        (
            (self.tick(pos.x) / 5.).round() as i32 * 5,
            self.tone(pos.y) * 100.,
        )
    }
}

const WHITE_TONES: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
const PIANO_WHITE_KEY_COUNT: i32 = 77;
const BLACK_KEY_WIDTH_NUMERATOR: f32 = 27.;
const BLACK_KEY_WIDTH_DENOMINATOR: f32 = 56.;

fn is_black_key(tone: i32) -> bool {
    matches!(tone.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

fn white_key_tone(key_index: i32) -> i32 {
    (key_index.div_euclid(7) * 12 + WHITE_TONES[key_index.rem_euclid(7) as usize]).clamp(0, 131)
}

fn piano_key_label(tone: i32) -> Option<String> {
    (tone.rem_euclid(12) == 0).then(|| format!("C{}", tone.div_euclid(12) - 1))
}

fn white_key_rect(g: Grid<'_>, keyboard: Rect, key_index: i32) -> Rect {
    let white_height = g.h * 12. / 7.;
    let base = g.rect.top() + (g.top + 1.) * g.h;
    let key_width_scale = keyboard.width() / 56.;
    Rect::from_min_size(
        pos2(
            keyboard.left() + 0.5 * key_width_scale,
            base - (key_index as f32 + 1.) * white_height,
        ),
        vec2(keyboard.width() - key_width_scale, white_height),
    )
}

fn black_key_width(keyboard: Rect) -> f32 {
    keyboard.width() * BLACK_KEY_WIDTH_NUMERATOR / BLACK_KEY_WIDTH_DENOMINATOR
}

fn black_key_rect(g: Grid<'_>, keyboard: Rect, tone: i32) -> Rect {
    let center_y = g.y(tone as f32);
    Rect::from_min_size(
        pos2(keyboard.left(), center_y - g.h * 0.5 + g.h * 2. / 30.),
        vec2(black_key_width(keyboard), g.h * 26. / 30.),
    )
}

fn paint_key_gradient(painter: &egui::Painter, rect: Rect, stops: &[(f32, Color32)]) {
    if rect.width() <= 0. || rect.height() <= 0. || stops.len() < 2 {
        return;
    }
    let mut mesh = egui::epaint::Mesh::default();
    let base = mesh.vertices.len() as u32;
    for &(position, color) in stops {
        let x = rect.left() + rect.width() * position.clamp(0., 1.);
        mesh.colored_vertex(pos2(x, rect.top()), color);
        mesh.colored_vertex(pos2(x, rect.bottom()), color);
    }
    for index in 0..stops.len() as u32 - 1 {
        let start = base + index * 2;
        mesh.add_triangle(start, start + 1, start + 2);
        mesh.add_triangle(start + 2, start + 1, start + 3);
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn piano_keyboard_tone(g: Grid<'_>, keyboard: Rect, pos: Pos2) -> i32 {
    for tone in 0..132 {
        if is_black_key(tone) && black_key_rect(g, keyboard, tone).contains(pos) {
            return tone;
        }
    }
    let white_height = g.h * 12. / 7.;
    let base = g.rect.top() + (g.top + 1.) * g.h;
    let key = ((base - pos.y) / white_height).floor() as i32;
    white_key_tone(key.clamp(0, PIANO_WHITE_KEY_COUNT - 1))
}

fn draw_pitch(
    part: &mut VoicePart,
    shape: PitchShape,
    mut a: (i32, f32),
    mut b: (i32, f32),
    axis: &model::TimeAxis,
    erase: bool,
    overwrite: bool,
) {
    if a.0 > b.0 {
        std::mem::swap(&mut a, &mut b);
    }

    let mut edits = Vec::new();
    for n in &part.notes {
        if n.end() < a.0 || n.position > b.0 {
            continue;
        }
        let left = a.0.max(n.position.saturating_add(4).div_euclid(5) * 5);
        let right = b.0.min(n.end().saturating_sub(1).div_euclid(5) * 5);
        if left > right {
            continue;
        }
        let mut values = Vec::new();
        for x in (left..=right).step_by(5) {
            let tone = shape.sample(a, b, x as f32);
            let base = n.tone as f32 * 100. + part.cents(n, x, axis) - part.curve("pitd", x);
            let value = if erase {
                0.
            } else if shape.tool == PitchSmoothen {
                (-4..=4)
                    .map(|i| part.curve("pitd", x + i * 5) * (5 - i.abs()) as f32)
                    .sum::<f32>()
                    / 25.
            } else if overwrite {
                tone - n.tone as f32 * 100.
                    - n.tuning as f32
                    - n.pitch_cents(axis.elapsed(
                        part.position.saturating_add(n.position),
                        part.position.saturating_add(x),
                    ))
            } else {
                tone - base
            };
            values.push(value.round().clamp(-1200., 1200.) as i32);
        }
        edits.push((left, right, values));
    }
    for (left, right, values) in edits {
        part.curves
            .entry("pitd".into())
            .or_default()
            .write(left, right, |x| values[((x - left) / 5) as usize]);
    }
}

#[cfg(test)]
mod tests;

impl FreeloidApp {
    pub(crate) fn piano_viewport_width(&self) -> f32 {
        self.editor.viewport.x
    }

    pub(crate) fn piano_visible_rows(&self) -> f32 {
        (self.editor.viewport.y / self.row_height).max(1.)
    }

    fn paint_notes(&self, p: &egui::Painter, g: Grid) {
        let Some(part) = self.part() else { return };
        if self.show_ghost_notes {
            for other in self.project.tracks.iter().flat_map(|t| &t.voice_parts) {
                if !std::ptr::eq(other, part) {
                    for n in &other.notes {
                        p.rect_filled(
                            g.note(n).shrink2(vec2(0., g.h * 0.23)).translate(vec2(
                                (other.position as f32 - part.position as f32) * g.w,
                                0.,
                            )),
                            2.,
                            Color32::from_white_alpha(38),
                        );
                    }
                }
            }
        }
        for n in &part.notes {
            let r = g.note(n);
            if r.right() < g.rect.left() - 50. || r.left() > g.rect.right() + 100. {
                continue;
            }
            let selected = self.selected_notes.contains(&n.id) || self.selected_note == Some(n.id);
            p.rect_filled(
                r,
                3.,
                if selected {
                    accent_hover()
                } else {
                    accent_primary()
                },
            );
            if r.width() > 10. && r.height() >= 12. {
                let display_lyric = if n.lyric.is_empty() {
                    let track = self.project.tracks.get(self.selected_track);
                    let english = track.is_some_and(|track| {
                        let lyrics = part
                            .notes
                            .iter()
                            .map(|note| note.lyric.as_str())
                            .collect::<Vec<_>>();
                        crate::engine::preview_lyric_is_english(
                            &track.engine_id,
                            track.engine_settings.synthv_language.as_deref(),
                            &lyrics,
                        )
                    });
                    if english { "la" } else { "a" }
                } else {
                    n.lyric.as_str()
                };
                let mut pad = 5.;
                if self.show_pitch || self.piano_tool == PitchPoint {
                    for point in &n.pitch_curve {
                        let marker = g.point(n, point);
                        if (marker.y - r.center().y).abs() < 9.
                            && marker.x >= r.left()
                            && marker.x < r.left() + pad + 8.
                        {
                            pad = marker.x - r.left() + 6.;
                        }
                    }
                }
                let font = FontId::proportional(if r.height() > 20. {
                    r.height() * 0.75
                } else {
                    12.
                });
                let mut lyric = display_lyric.to_owned();
                if p.layout_no_wrap(lyric.clone(), font.clone(), Color32::WHITE)
                    .size()
                    .x
                    > r.width() - pad
                {
                    lyric = format!("{}..", display_lyric.chars().next().unwrap());
                }
                if p.layout_no_wrap(lyric.clone(), font.clone(), Color32::WHITE)
                    .size()
                    .x
                    <= r.width() - pad
                {
                    p.with_clip_rect(r.intersect(p.clip_rect())).text(
                        r.left_center() + vec2(pad, 0.),
                        Align2::LEFT_CENTER,
                        lyric,
                        font,
                        Color32::WHITE,
                    );
                }
            }
            let drawing = matches!(
                self.piano_tool,
                DrawPitch | PitchLine | PitchSCurve | PitchSineWave | PitchSmoothen
            );
            if self.show_pitch || self.piano_tool == PitchPoint {
                let mut pts = Vec::new();
                for pair in n.pitch_curve.windows(2) {
                    let a = g.point(n, &pair[0]);
                    let b = g.point(n, &pair[1]);
                    let count = ((b.x - a.x) / 2.).ceil().clamp(1., 1024.) as i32;
                    for i in 0..=count {
                        let t = i as f32 / count as f32;
                        let ms = pair[0].x + (pair[1].x - pair[0].x) * t;
                        pts.push(pos2(
                            g.x(g.after_ms(n.position as f32, ms)),
                            g.y(n.tone as f32 + (n.pitch_cents(ms) + n.tuning as f32) / 100.),
                        ));
                    }
                }
                if pts.len() > 1 {
                    p.add(egui::Shape::line(
                        pts,
                        Stroke::new(1.4, Color32::from_rgb(255, 195, 128)),
                    ));
                }
                for q in &n.pitch_curve {
                    p.circle(
                        g.point(n, q),
                        3.,
                        Color32::from_gray(41),
                        Stroke::new(1.3, Color32::WHITE),
                    );
                }
            }
            if self.show_vibrato && !drawing {
                vibrato::paint(p, g, n);
            }
            if self.show_final_pitch
                || drawing
                || part.curves.contains_key("pitd") && self.show_pitch
                || self.show_vibrato && n.vibrato.length > 0.
            {
                let left = r.left().max(g.rect.left());
                let right = r.right().min(g.rect.right());
                if right > left {
                    let points = (0..=(right - left).ceil() as i32)
                        .map(|dx| {
                            let x = left + dx as f32;
                            let tick = g.tick(x).round() as i32;
                            pos2(x, g.y(n.tone as f32 + part.cents(n, tick, g.axis) / 100.))
                        })
                        .collect();
                    p.add(egui::Shape::line(
                        points,
                        Stroke::new(1.4, Color32::from_gray(218)),
                    ));
                }
            }
        }
    }
    pub fn piano_roll(&mut self, ui: &mut egui::Ui) {
        let profile_sections = std::env::var_os("FREELOID_PROFILE_UI").is_some();
        let mut phoneme_generation_elapsed = std::time::Duration::ZERO;
        let mut expression_lane_elapsed = std::time::Duration::ZERO;
        let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let left = area.left() + 60.;
        let right = area.right() - 18.;
        let top = area.top() + 40.;
        let phon = if self.show_phonemes { 26. } else { 0. };
        let exp = if self.show_expressions {
            (if self.editor.expression_height > 0. {
                self.editor.expression_height
            } else {
                150.
            })
            .clamp(132., 600.)
            .min((area.height() - phon - 68.).max(0.))
        } else {
            0.
        };
        let r = Rect::from_min_max(
            pos2(left, top),
            pos2(right, (area.bottom() - exp - phon - 4.).max(top + 24.)),
        );
        let keyboard = Rect::from_min_max(pos2(area.left(), top), r.left_bottom());
        self.editor.viewport = r.size();
        let timeline = Rect::from_min_max(pos2(left, top - 24.), r.right_top());
        let length =
            self.project.end().max(self.project.bar() * 32) as f32 + self.project.bar() as f32 * 4.;
        let visible = r.width() / self.piano_tick_width;
        let scroll_changed = controls::scroll_bar(
            ui,
            Rect::from_min_size(pos2(left, area.top()), vec2(r.width(), 16.)),
            "piano scroll",
            &mut self.piano_scroll,
            visible,
            length.max(visible * 1.1),
        )
        .changed;
        if scroll_changed {
            self.seek(self.piano_scroll);
        }
        self.timeline(ui, timeline, true);
        let keys = ui
            .interact(
                keyboard,
                ui.scope_id().with("keys"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let resp = ui.interact(
            r,
            ui.scope_id().with("piano notes"),
            Sense::click_and_drag(),
        );
        let (wheel, m, origin, down) = ui.input(|i| {
            (
                i.smooth_scroll_delta,
                i.modifiers,
                i.pointer.press_origin(),
                i.pointer.any_down(),
            )
        });
        let zoom = ui.input(|i| i.zoom_delta());
        if (zoom != 1. || m.ctrl || m.command)
            && ui.rect_contains_pointer(area)
            && let Some(pos) = ui.input(|i| i.pointer.hover_pos()).filter(|p| p.y >= top)
        {
            let factor = if zoom != 1. {
                zoom
            } else {
                (wheel.y * 0.004).exp()
            };
            self.zoom_time(true, (pos.x - left).clamp(0., r.width()), r.width(), factor);
        } else if let Some(pos) = resp.hover_pos().or_else(|| keys.hover_pos()) {
            if m.alt || keys.hovered() {
                let anchor = (pos.y - top) / self.row_height;
                self.row_height = (self.row_height * (wheel.y * 0.004).exp()).clamp(8., 128.);
                self.pitch_scroll += (pos.y - top) / self.row_height - anchor;
            } else {
                self.piano_scroll = (self.piano_scroll
                    - (wheel.x + if m.shift { wheel.y } else { 0. }) / self.piano_tick_width)
                    .max(0.);
                if !m.shift {
                    self.pitch_scroll += wheel.y / self.row_height;
                }
            }
        }
        if resp.dragged_by(Middle) {
            self.piano_scroll =
                (self.piano_scroll - resp.drag_delta().x / self.piano_tick_width).max(0.);
            self.pitch_scroll += resp.drag_delta().y / self.row_height;
        }
        let rows = (r.height() / self.row_height).min(132.);
        self.pitch_scroll = self.pitch_scroll.clamp(rows - 1., 131.);
        let vertical = Rect::from_min_size(r.right_top(), vec2(18., r.height()));
        let v = ui.interact(
            vertical,
            ui.scope_id().with("tones"),
            Sense::click_and_drag(),
        );
        if (v.clicked() || v.dragged())
            && let Some(pos) = v.interact_pointer_pos()
        {
            self.pitch_scroll =
                (131. + rows / 2. - (pos.y - top) * 132. / r.height()).clamp(rows - 1., 131.);
        }
        ui.painter().rect_filled(
            Rect::from_min_size(
                pos2(
                    right + 3.,
                    top + (131. - self.pitch_scroll) * r.height() / 132.,
                ),
                vec2(12., rows * r.height() / 132.),
            ),
            3.,
            Color32::from_gray(89),
        );
        let axis = self.project.axis();
        let g = Grid {
            rect: r,
            origin: self.piano_scroll - self.part().map_or(0., |p| p.position as f32),
            top: self.pitch_scroll,
            w: self.piano_tick_width,
            h: self.row_height,
            axis: &axis,
            part_start: self.part().map_or(0, |p| p.position),
        };
        let p = ui.painter().with_clip_rect(ui.clip_rect().intersect(r));
        let k = ui
            .painter()
            .with_clip_rect(ui.clip_rect().intersect(keyboard));
        let phones = if self.show_phonemes || exp > 0. {
            let started = std::time::Instant::now();
            let phones = self.selected_phonemes();
            phoneme_generation_elapsed = started.elapsed();
            phones
        } else {
            Vec::new()
        };
        let selected_voice_path = self
            .project
            .tracks
            .get(self.selected_track)
            .and_then(|track| track.voicebank_path.clone());
        let portrait_index = self
            .project
            .tracks
            .get(self.selected_track)
            .and_then(|track| {
                track.voicebank_path.as_deref().and_then(|path| {
                    self.voicebanks
                        .iter()
                        .position(|bank| bank.root.to_str() == Some(path))
                })
            });
        let mut portrait = portrait_index.and_then(|index| {
            let opacity = self.voicebanks[index].info.portrait_opacity;
            self.voicebank_portrait_texture(ui.ctx(), index)
                .map(|texture| (texture, opacity))
        });
        if portrait.is_none()
            && let Some(track) = self.project.tracks.get(self.selected_track)
            && matches!(
                engine::backend(&track.engine_id),
                Ok(engine::Backend::SynthV
                    | engine::Backend::V4
                    | engine::Backend::V6
                    | engine::Backend::V7)
            )
            && let Some(path) = selected_voice_path.as_deref()
        {
            let texture = match engine::backend(&track.engine_id) {
                Ok(engine::Backend::SynthV) => self.synthv_portrait_texture(ui.ctx(), path),
                Ok(engine::Backend::V4) => self.v4_portrait_texture(ui.ctx(), path),
                Ok(engine::Backend::V6) => self.v6_portrait_texture(ui.ctx(), path),
                Ok(engine::Backend::V7) => self.v7_portrait_texture(ui.ctx(), path),
                _ => None,
            };
            if let Some(texture) = texture {
                portrait = Some((texture, 0.72));
            }
        }
        let key_width_scale = keyboard.width() / 56.;
        let key_height_scale = g.h / 30.;
        let key_shape_scale = key_width_scale.min(key_height_scale);
        let press_offset = (3.0 * key_height_scale).max(1.2);
        let pointer_tone = ui
            .input(|input| input.pointer.button_down(Primary))
            .then(|| keys.interact_pointer_pos())
            .flatten()
            .filter(|position| keyboard.contains(*position))
            .map(|position| piano_keyboard_tone(g, keyboard, position));
        let hovered_tone = keys
            .hover_pos()
            .filter(|position| keyboard.contains(*position))
            .map(|position| piano_keyboard_tone(g, keyboard, position));
        let mut playing_tones = std::collections::HashSet::new();
        if self.playing && self.audio.is_playing() {
            let has_solo = self.project.tracks.iter().any(|track| track.solo);
            if let Some(track) = self.project.tracks.get(self.selected_track)
                && !track.mute
                && (!has_solo || track.solo)
            {
                for part in &track.voice_parts {
                    for note in &part.notes {
                        let start = part.position.saturating_add(note.position);
                        if self.playhead >= start as f32
                            && self.playhead < start.saturating_add(note.duration) as f32
                        {
                            playing_tones.insert(note.tone);
                        }
                    }
                }
            }
        }
        k.rect_filled(keyboard, 0., Color32::from_rgb(24, 24, 24));
        for key_index in 0..PIANO_WHITE_KEY_COUNT {
            let key = white_key_rect(g, keyboard, key_index);
            if !key.intersects(keyboard) {
                continue;
            }
            let tone = white_key_tone(key_index);
            let active = pointer_tone == Some(tone) || playing_tones.contains(&tone);
            let hovered = !active && hovered_tone == Some(tone);
            let pressed_key = key.translate(vec2(0., if active { press_offset } else { 0. }));
            let radius = (2.6 * key_shape_scale).clamp(1.4, 4.0);
            if active {
                k.rect_filled(key, radius, Color32::from_rgb(14, 14, 14));
            }
            let white_stops: [(f32, Color32); 4] = if active {
                [
                    (0.0, Color32::from_rgb(202, 197, 194)),
                    (0.07, Color32::from_rgb(221, 214, 214)),
                    (0.68, Color32::from_rgb(238, 220, 224)),
                    (1.0, Color32::from_rgb(247, 194, 206)),
                ]
            } else if hovered {
                [
                    (0.0, Color32::from_rgb(230, 227, 222)),
                    (0.06, Color32::from_rgb(241, 238, 233)),
                    (0.78, Color32::from_rgb(226, 223, 217)),
                    (1.0, Color32::from_rgb(215, 212, 206)),
                ]
            } else {
                [
                    (0.0, Color32::from_rgb(221, 218, 213)),
                    (0.06, Color32::from_rgb(232, 229, 224)),
                    (0.78, Color32::from_rgb(218, 215, 209)),
                    (1.0, Color32::from_rgb(207, 204, 198)),
                ]
            };
            paint_key_gradient(&k, pressed_key, &white_stops);
            if active {
                paint_key_gradient(
                    &k,
                    pressed_key,
                    &[
                        (0.0, Color32::from_black_alpha(105)),
                        (0.06, Color32::from_black_alpha(58)),
                        (0.34, Color32::TRANSPARENT),
                    ],
                );
            }
            let inset = (1.3 * key_shape_scale).clamp(0.8, 2.0);
            let bevel = if active {
                Color32::from_black_alpha(42)
            } else {
                Color32::from_black_alpha(20)
            };
            k.line_segment(
                [
                    pos2(pressed_key.left() + inset, pressed_key.top() + inset),
                    pos2(pressed_key.right() - inset, pressed_key.top() + inset),
                ],
                Stroke::new(0.7, bevel),
            );
            k.line_segment(
                [
                    pos2(pressed_key.left() + inset, pressed_key.bottom() - inset),
                    pos2(pressed_key.right() - inset, pressed_key.bottom() - inset),
                ],
                Stroke::new(0.7, bevel),
            );
            if active {
                k.line_segment(
                    [
                        pos2(pressed_key.right() - inset, pressed_key.top() + inset),
                        pos2(pressed_key.right() - inset, pressed_key.bottom() - inset),
                    ],
                    Stroke::new(1.3, accent_hover()),
                );
            }
            k.rect_stroke(
                pressed_key,
                radius,
                Stroke::new(
                    if active { 1.1 } else { 0.8 },
                    if active {
                        accent_hover()
                    } else if hovered {
                        Color32::from_rgb(132, 124, 124)
                    } else {
                        Color32::from_rgb(148, 145, 139)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            if let Some(label) = piano_key_label(tone) {
                let font_size = (key.height() * 0.42).clamp(8., 11.);
                k.text(
                    pos2(
                        key.right() - (4. * key_width_scale).clamp(2.5, 6.),
                        key.center().y,
                    ),
                    Align2::RIGHT_CENTER,
                    label,
                    FontId::proportional(font_size),
                    Color32::from_rgb(92, 88, 86),
                );
            }
        }
        for tone in 0..132 {
            if !is_black_key(tone) {
                continue;
            }
            let black_key = black_key_rect(g, keyboard, tone);
            if !black_key.intersects(keyboard) {
                continue;
            }
            let active = pointer_tone == Some(tone) || playing_tones.contains(&tone);
            let hovered = !active && hovered_tone == Some(tone);
            let radius = (3.1 * key_shape_scale).clamp(1.6, 4.5);
            let pressed_key =
                black_key.translate(vec2(0., if active { press_offset * 0.75 } else { 0. }));
            if active {
                k.rect_filled(black_key, radius, Color32::from_rgb(9, 9, 11));
            }
            if !active {
                let shadow = black_key.translate(vec2(1.5 * key_width_scale, 0.7));
                k.add(
                    egui::epaint::RectShape::filled(
                        shadow,
                        radius + 1.,
                        Color32::from_black_alpha(58),
                    )
                    .with_blur_width(2.5),
                );
            }
            k.rect_filled(pressed_key, radius, Color32::from_rgb(18, 18, 22));
            let inner = Rect::from_min_max(
                pos2(pressed_key.left() + 0.4, pressed_key.top() + radius * 0.45),
                pos2(
                    pressed_key.right() - 0.4,
                    pressed_key.bottom() - radius * 0.45,
                ),
            );
            let black_stops: [(f32, Color32); 5] = if active {
                [
                    (0.0, Color32::from_rgb(58, 42, 48)),
                    (0.06, Color32::from_rgb(38, 28, 32)),
                    (0.2, Color32::from_rgb(24, 18, 20)),
                    (0.55, Color32::from_rgb(14, 11, 13)),
                    (1.0, Color32::from_rgb(8, 7, 9)),
                ]
            } else if hovered {
                [
                    (0.0, Color32::from_rgb(76, 76, 82)),
                    (0.05, Color32::from_rgb(54, 54, 60)),
                    (0.16, Color32::from_rgb(40, 40, 45)),
                    (0.5, Color32::from_rgb(28, 28, 32)),
                    (1.0, Color32::from_rgb(17, 17, 20)),
                ]
            } else {
                [
                    (0.0, Color32::from_rgb(58, 58, 58)),
                    (0.05, Color32::from_rgb(38, 38, 38)),
                    (0.16, Color32::from_rgb(25, 25, 25)),
                    (0.5, Color32::from_rgb(17, 17, 17)),
                    (1.0, Color32::from_rgb(12, 12, 12)),
                ]
            };
            paint_key_gradient(&k, inner, &black_stops);
            if active {
                paint_key_gradient(
                    &k,
                    inner,
                    &[
                        (0.0, Color32::TRANSPARENT),
                        (0.55, Color32::TRANSPARENT),
                        (1.0, Color32::from_rgba_unmultiplied(226, 47, 76, 72)),
                    ],
                );
            } else {
                let lip_width = (pressed_key.width() * 0.17).clamp(2.4, 7.5);
                let lip = Rect::from_min_max(
                    pos2(
                        pressed_key.right() - lip_width,
                        pressed_key.top() + radius * 0.72,
                    ),
                    pos2(
                        pressed_key.right() - 0.6,
                        pressed_key.bottom() - radius * 0.72,
                    ),
                );
                let lip_stops: [(f32, Color32); 3] = if hovered {
                    [
                        (0.0, Color32::from_rgb(27, 27, 29)),
                        (0.4, Color32::from_rgb(61, 60, 62)),
                        (1.0, Color32::from_rgb(66, 65, 67)),
                    ]
                } else {
                    [
                        (0.0, Color32::from_rgb(22, 22, 24)),
                        (0.4, Color32::from_rgb(49, 48, 48)),
                        (1.0, Color32::from_rgb(53, 52, 52)),
                    ]
                };
                paint_key_gradient(&k, lip, &lip_stops);
                k.line_segment(
                    [
                        pos2(lip.left() - 0.6, lip.top()),
                        pos2(lip.left() - 0.6, lip.bottom()),
                    ],
                    Stroke::new(0.6, Color32::from_white_alpha(52)),
                );
            }
            k.rect_stroke(
                pressed_key,
                radius,
                Stroke::new(
                    if active { 1.0 } else { 0.7 },
                    if active {
                        accent_hover()
                    } else if hovered {
                        Color32::from_rgb(88, 88, 104)
                    } else {
                        Color32::from_rgb(48, 49, 60)
                    },
                ),
                egui::StrokeKind::Inside,
            );
        }
        controls::grid(
            &p,
            r,
            self.piano_scroll,
            g.w,
            g.axis,
            self.snap_ticks,
            false,
        );
        if let Some((texture, opacity)) = portrait {
            let source = texture.size_vec2();
            let size = source * (r.height() / source.y.max(1.));
            let x = r.right() - size.x - 100.;
            p.image(
                texture.id(),
                Rect::from_min_size(pos2(x, r.top()), size),
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::from_white_alpha((opacity * 255.).round() as u8),
            );
        }
        let (key_pressed, key_down, key_released) = ui.input(|input| {
            (
                input.pointer.button_pressed(Primary),
                input.pointer.button_down(Primary),
                input.pointer.button_released(Primary),
            )
        });
        if key_released {
            self.keyboard_preview_tone = None;
        }
        let keyboard_pointer = keys
            .interact_pointer_pos()
            .filter(|position| keyboard.contains(*position));
        if key_down
            && keys.dragged()
            && self.keyboard_preview_tone.is_some()
            && keyboard_pointer.is_none()
        {
            self.keyboard_preview_tone = None;
        }
        if !self.playing
            && keys.hovered()
            && let Some(pos) = keyboard_pointer
            && (key_pressed || key_down && keys.dragged())
        {
            let tone = piano_keyboard_tone(g, keyboard, pos);
            if key_pressed || self.keyboard_preview_tone != Some(tone) {
                self.keyboard_preview_tone = Some(tone);
                let sample = self.keyboard_voice_sample(tone);
                if sample.is_none() && self.keyboard_sample_key().is_some() {
                    self.status = tr!(
                        "piano.preparing_preview",
                        "Preparing keyboard voice preview…"
                    );
                } else if let Err(error) = self.audio.play_keyboard_tone(tone, sample) {
                    self.status = error;
                }
            }
        }
        let started = std::time::Instant::now();
        self.paint_notes(&p, g);
        let paint_notes_elapsed = started.elapsed();
        if let Some(pos) = resp.hover_pos()
            && let Some(part) = self.part()
        {
            let cursor = if m.ctrl || m.command {
                egui::CursorIcon::Default
            } else if matches!(
                self.piano_tool,
                DrawPitch | PitchLine | PitchSCurve | PitchSineWave | PitchSmoothen | Knife
            ) {
                egui::CursorIcon::Crosshair
            } else if self.show_vibrato
                && let Some(hit) = VibDrag::hit(part, g, pos)
            {
                hit.cursor()
            } else if self.show_pitch
                && part.notes.iter().any(|n| {
                    n.pitch_curve
                        .iter()
                        .any(|q| g.point(n, q).distance(pos) <= 5.)
                })
            {
                egui::CursorIcon::PointingHand
            } else if let Some(r) = part
                .notes
                .iter()
                .map(|n| g.note(n))
                .find(|r| r.contains(pos))
            {
                if (r.right() - pos.x).min(pos.x - r.left()) < 5f32.min(r.width() / 3.) {
                    egui::CursorIcon::ResizeHorizontal
                } else {
                    egui::CursorIcon::Grab
                }
            } else if self.piano_tool == Select {
                egui::CursorIcon::Crosshair
            } else {
                egui::CursorIcon::Default
            };
            ui.ctx().set_cursor_icon(cursor);
        }
        let preview = self.pitch_preview(ui, &resp, &p, g, origin);
        let right_click = resp.secondary_clicked() || resp.drag_started_by(Secondary);
        if !preview
            && (resp.clicked_by(Primary) || resp.drag_started_by(Primary) || right_click)
            && let Some(pos) = origin.or_else(|| resp.interact_pointer_pos())
        {
            self.begin_gesture(g, pos, m, right_click, resp.double_clicked());
        }
        if self.editor.drag.is_some()
            && let Some(pos) = resp
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.latest_pos()))
        {
            if !matches!(self.editor.drag, Some(Gesture::Point(..)))
                || resp.dragged()
                || resp.drag_stopped()
            {
                self.update_gesture(g, pos, m, &p);
            }
            ui.ctx().request_repaint();
        }
        if !down {
            self.editor.drag = None;
        }
        if !matches!(
            self.piano_tool,
            DrawPitch | PitchLine | PitchSCurve | PitchSineWave | PitchSmoothen
        ) {
            resp.context_menu(|ui| self.note_menu(ui));
        }
        if self.show_phonemes {
            let lane = Rect::from_min_size(r.left_bottom(), vec2(r.width(), phon));
            let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
            painter.rect_filled(lane, 0., Color32::from_gray(29));
            let mut edit = None;
            if let Some(part) = self.part() {
                for group in &phones {
                    let notes = &part.notes[group.notes.clone()];
                    let n = &notes[0];
                    let mut nr = g.note(n);
                    nr.max.x = g.note(notes.last().unwrap()).right();
                    let block =
                        Rect::from_min_size(pos2(nr.left(), lane.top()), vec2(nr.width(), phon))
                            .intersect(lane);
                    if !block.is_positive() {
                        continue;
                    }
                    let phoneme_x = g.x(n.position.saturating_add(group.offset) as f32);
                    if lane.x_range().contains(phoneme_x) {
                        painter.vline(phoneme_x, lane.y_range(), Stroke::new(1., accent_hover()));
                    }
                    painter
                        .with_clip_rect(block.intersect(painter.clip_rect()))
                        .text(
                            pos2(phoneme_x + 4., block.center().y),
                            Align2::LEFT_CENTER,
                            &group.alias,
                            FontId::proportional(12.),
                            Color32::LIGHT_GRAY,
                        );
                    if ui
                        .interact(block, ui.scope_id().with(("phoneme", n.id)), Sense::click())
                        .double_clicked()
                    {
                        edit = Some(n.id);
                    }
                }
            }
            if let Some(id) = edit {
                self.begin_field(id, true);
            }
        }
        if exp > 0. {
            let started = std::time::Instant::now();
            self.expression_lane(
                ui,
                Rect::from_min_max(pos2(left, area.bottom() - exp), pos2(right, area.bottom())),
                g,
                &phones,
            );
            expression_lane_elapsed = started.elapsed();
        }
        self.field_ui(ui, g, r.bottom());
        report_slow_piano_sections(
            profile_sections,
            paint_notes_elapsed,
            phoneme_generation_elapsed,
            expression_lane_elapsed,
        );
    }
    fn note_menu(&mut self, ui: &mut egui::Ui) {
        if let Some((id, index)) = self.editor.context_point
            && let Some(n) = self
                .part_mut()
                .and_then(|p| p.notes.iter_mut().find(|n| n.id == id))
            && index < n.pitch_curve.len()
        {
            use PitchPointShape::*;
            if index == 0 {
                let snap_label = tr!("piano.snap_previous_note", "Snap to previous note");
                super::accent_checkbox(ui, &mut n.snap_first, &snap_label);
            }
            for (shape, label) in [
                (InOut, tr!("piano.shape_sine_inout", "Sine in/out")),
                (Linear, tr!("piano.shape_linear", "Linear")),
                (In, tr!("piano.shape_sine_in", "Sine in")),
                (Out, tr!("piano.shape_sine_out", "Sine out")),
                (Spline, tr!("piano.shape_spline", "Spline")),
            ] {
                if ui
                    .selectable_value(&mut n.pitch_curve[index].shape, shape, label)
                    .clicked()
                {
                    ui.close();
                }
            }
            if ui
                .add_enabled(
                    index > 0 && index + 1 < n.pitch_curve.len(),
                    egui::Button::new(tr!("piano.delete_point", "Delete point")),
                )
                .clicked()
            {
                n.pitch_curve.remove(index);
                ui.close();
            }
            return;
        }
        if ui.button(tr!("common.copy", "Copy")).clicked() {
            self.copy_notes();
            ui.close();
        }
        if ui.button(tr!("common.cut", "Cut")).clicked() {
            self.copy_notes();
            self.delete_selected_note();
            ui.close();
        }
        if ui
            .button(tr!("piano.paste_playhead", "Paste at playhead"))
            .clicked()
        {
            self.paste_notes(self.playhead as i32);
            ui.close();
        }
        if ui
            .button(tr!("menu.delete_notes", "Delete notes"))
            .clicked()
        {
            self.delete_selected_note();
            ui.close();
        }
        if ui.button(tr!("piano.add_note", "Add note")).clicked() {
            self.add_note();
            ui.close();
        }
        if let Some(id) = self.selected_note
            && let Some(n) = self
                .part_mut()
                .and_then(|p| p.notes.iter_mut().find(|n| n.id == id))
        {
            if ui
                .button(tr!("piano.reset_pitch_points", "Reset pitch points"))
                .clicked()
            {
                n.pitch_curve = Note::default_pitch();
                n.snap_first = true;
                ui.close();
            }
            ui.menu_button(tr!("piano.vibrato", "Vibrato"), |ui| {
                let v = &mut n.vibrato;
                if ui
                    .button(tr!("piano.vibrato_standard", "Standard"))
                    .clicked()
                {
                    *v = model::Vibrato {
                        length: 75.,
                        ..Default::default()
                    };
                }
                for (value, min, max, text) in [
                    (
                        &mut v.length,
                        0.,
                        100.,
                        tr!("piano.vibrato_length", "Length %"),
                    ),
                    (
                        &mut v.period,
                        5.,
                        500.,
                        tr!("piano.vibrato_period", "Period ms"),
                    ),
                    (
                        &mut v.depth,
                        5.,
                        200.,
                        tr!("piano.vibrato_depth", "Depth ct"),
                    ),
                    (&mut v.fade_in, 0., 100., tr!("piano.vibrato_in", "In %")),
                    (&mut v.fade_out, 0., 100., tr!("piano.vibrato_out", "Out %")),
                    (
                        &mut v.shift,
                        0.,
                        100.,
                        tr!("piano.vibrato_shift", "Shift %"),
                    ),
                    (
                        &mut v.drift,
                        -100.,
                        100.,
                        tr!("piano.vibrato_drift", "Drift %"),
                    ),
                    (
                        &mut v.vol_link,
                        -100.,
                        100.,
                        tr!("piano.vibrato_volume_link", "Volume link %"),
                    ),
                ] {
                    ui.add(egui::Slider::new(value, min..=max).text(text));
                }
            });
        }
    }
}
