use super::*;
use crate::tr;
use egui::{Align2, FontId, PointerButton, pos2, vec2};

#[derive(Default)]
pub struct View {
    offset: f32,
    height: f32,
    pub(super) timeline_width: f32,
    drag: Option<PartDrag>,
    audio_drag: Option<AudioDrag>,
    pub(super) playhead_drag: bool,
    pub(super) resume_after_playhead_drag: bool,
    pub(super) follow_suspended: bool,
    pub focused: bool,
}

struct AudioDrag {
    start: Pos2,
    source: usize,
    index: usize,
    edge: i8,
    original: model::AudioPart,
}
struct PartDrag {
    start: Pos2,
    source: usize,
    edge: i8,
    original: VoicePart,
}

fn overlaps(position: i32, duration: i32, other_position: i32, other_duration: i32) -> bool {
    position < other_position.saturating_add(other_duration)
        && other_position < position.saturating_add(duration)
}

fn contain_rect(source: Vec2, bounds: Rect) -> Rect {
    let size =
        source * (bounds.width() / source.x.max(1.0)).min(bounds.height() / source.y.max(1.0));
    Rect::from_center_size(bounds.center(), size)
}

fn track_has_overlap(
    track: &Track,
    position: i32,
    duration: i32,
    bar: i32,
    except_voice: Option<usize>,
    except_audio: Option<usize>,
) -> bool {
    track.voice_parts.iter().enumerate().any(|(index, part)| {
        Some(index) != except_voice && overlaps(position, duration, part.position, part.length(bar))
    }) || track.audio_parts.iter().enumerate().any(|(index, part)| {
        Some(index) != except_audio && overlaps(position, duration, part.position, part.duration)
    })
}

impl FreeloidApp {
    fn audio_part_drag(&mut self, pos: Pos2) {
        let Some(drag) = self.arrangement_view.audio_drag.as_ref() else {
            return;
        };
        let original = drag.original.clone();
        let source = drag.source;
        let index = drag.index;
        let destination = (source as isize
            + ((pos.y - drag.start.y) / self.arrangement_view.height).round() as isize)
            .clamp(0, self.project.tracks.len().saturating_sub(1) as isize)
            as usize;
        let edge = drag.edge;
        let unit = self.project.beat().max(1);
        let delta = ((pos.x - drag.start.x) / self.arrangement_tick_width / unit as f32).round()
            as i32
            * unit;
        let axis = self.project.axis();
        let minimum = 480;
        let mut part = original.clone();
        match edge {
            -1 => {
                let limit = (part.position
                    - axis
                        .tick(axis.ms(part.position as f64) - part.source_offset_ms)
                        .round() as i32)
                    .max(0);
                let dx = delta
                    .min(limit)
                    .clamp(-part.position, part.duration - minimum);
                let dt_ms = axis.elapsed(part.position, part.position.saturating_add(dx));
                part.position += dx;
                part.duration = (part.duration - dx).max(1);
                part.source_offset_ms = (part.source_offset_ms + dt_ms as f64).max(0.);
            }
            1 => {
                let extension = axis
                    .tick(axis.ms(part.end() as f64) + part.trim_end_ms)
                    .round() as i32
                    - part.end();
                let new_duration = part
                    .duration
                    .saturating_add(delta.clamp(-part.duration + minimum, extension.max(0)));
                let old_end = part.position.saturating_add(part.duration);
                let new_end = part.position.saturating_add(new_duration);
                part.trim_end_ms =
                    (part.trim_end_ms - axis.elapsed(old_end, new_end) as f64).max(0.);
                part.duration = new_duration;
            }
            2 => {
                part.fade_in = part
                    .fade_in
                    .saturating_add(delta)
                    .clamp(0, (part.duration - part.fade_out - 120).max(0));
            }
            3 => {
                part.fade_out = part
                    .fade_out
                    .saturating_sub(delta)
                    .clamp(0, (part.duration - part.fade_in - 120).max(0));
            }
            _ => part.position = part.position.saturating_add(delta).max(0),
        }
        let current_track = self.selected_track;
        let current_index = self.selected_audio.unwrap_or(index);
        if self.project.tracks.get(destination).is_some_and(|track| {
            track_has_overlap(
                track,
                part.position,
                part.duration,
                self.project.bar(),
                None,
                (destination == current_track).then_some(current_index),
            )
        }) {
            return;
        }
        if destination != current_track {
            if let Some(track) = self.project.tracks.get_mut(current_track)
                && current_index < track.audio_parts.len()
            {
                track.audio_parts.remove(current_index);
            }
            if let Some(track) = self.project.tracks.get_mut(destination) {
                let new_index = track.audio_parts.len();
                track.audio_parts.push(part);
                self.selected_track = destination;
                self.selected_audio = Some(new_index);
            }
        } else if let Some(track) = self.project.tracks.get_mut(current_track)
            && let Some(target) = track.audio_parts.get_mut(current_index)
        {
            *target = part;
        }
    }

    pub fn delete_audio_part(&mut self) {
        let Some(index) = self.selected_audio.take() else {
            return;
        };
        if let Some(track) = self.project.tracks.get_mut(self.selected_track)
            && index < track.audio_parts.len()
        {
            track.audio_parts.remove(index);
        }
    }

    pub fn delete_part(&mut self) {
        let (t, i) = (self.selected_track, self.selected_part);
        if self.part().is_some() {
            let parts = &mut self.project.tracks[t].voice_parts;
            parts.remove(i);
            let j = i.min(parts.len().saturating_sub(1));
            self.open_part(t, j);
        }
    }
    fn duplicate_part(&mut self) {
        if let Some(mut part) = self.part().cloned() {
            part.position = part
                .position
                .saturating_add(part.length(self.project.bar()));
            for n in &mut part.notes {
                n.id = new_id();
            }
            let track = &mut self.project.tracks[self.selected_track];
            let i = track.voice_parts.len();
            track.voice_parts.push(part);
            self.open_part(self.selected_track, i);
        }
    }
    fn part_drag(&mut self, pos: Pos2, bar: i32) {
        let Some(d) = self.arrangement_view.drag.as_ref() else {
            return;
        };
        let unit = self.project.beat().max(1);
        let delta =
            ((pos.x - d.start.x) / self.arrangement_tick_width / unit as f32).round() as i32 * unit;
        let mut part = d.original.clone();
        let length = part.length(bar);
        let mut dest = d.source;
        match d.edge {
            -1 => {
                let limit = part
                    .notes
                    .iter()
                    .map(|n| n.position)
                    .min()
                    .unwrap_or(length - 15)
                    .min(length - 15);
                let dx = delta.min(limit).max(-part.position);
                part.position += dx;
                part.duration = length - dx;
                for n in &mut part.notes {
                    n.position -= dx;
                }
                for curve in part.curves.values_mut() {
                    curve.0 = curve
                        .0
                        .iter()
                        .map(|(x, y)| (x.saturating_sub(dx), *y))
                        .collect();
                }
            }
            1 => part.duration = length.saturating_add(delta).max(part.min_length()),
            _ => {
                part.position = part.position.saturating_add(delta).max(0);
                dest = (d.source as isize
                    + ((pos.y - d.start.y) / self.arrangement_view.height).round() as isize)
                    .clamp(0, self.project.tracks.len().saturating_sub(1) as isize)
                    as usize;
            }
        }
        if self.project.tracks.get(dest).is_some_and(|track| {
            track_has_overlap(
                track,
                part.position,
                part.length(bar),
                bar,
                (dest == d.source).then_some(self.selected_part),
                None,
            )
        }) {
            return;
        }
        if dest != self.selected_track && self.part().is_some() {
            self.project.tracks[self.selected_track]
                .voice_parts
                .remove(self.selected_part);
            self.selected_track = dest;
            self.selected_part = self.project.tracks[dest].voice_parts.len();
            self.project.tracks[dest].voice_parts.push(part);
        } else if let Some(p) = self.part_mut() {
            *p = part;
        }
    }
    pub fn arrangement(&mut self, ui: &mut egui::Ui) {
        let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let left = area.left() + 300.;
        let top = area.top() + 48.;
        let right = area.right() - 24.;
        let body = Rect::from_min_max(pos2(left, top), pos2(right, area.bottom()));
        self.arrangement_view.timeline_width = body.width();
        let header = Rect::from_min_max(pos2(area.left(), top), body.left_bottom());
        let axis = self.project.axis();
        let meter = axis.meter(self.playhead as i32);
        let pos = meter.at(self.playhead as i32);
        let (beat, bar) = (meter.beat(), meter.length());
        let visible = body.width() / self.arrangement_tick_width;
        let extent = (self.project.end() as f32 + bar as f32 * 4.)
            .max(bar as f32 * 32.)
            .max(visible * 1.1);
        let scrollbar = controls::scroll_bar(
            ui,
            Rect::from_min_size(pos2(left, area.top()), vec2(body.width(), 22.)),
            "arrange scroll",
            &mut self.arrangement_scroll,
            visible,
            extent,
        );
        if scrollbar.changed || scrollbar.dragging {
            self.arrangement_view.follow_suspended = true;
        }
        self.timeline(
            ui,
            Rect::from_min_size(pos2(left, area.top() + 24.), vec2(body.width(), 24.)),
            false,
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(Rect::from_min_size(area.min, vec2(298., 46.))),
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(&self.project.name);
                });
                ui.horizontal(|ui| {
                    let (mut num, mut den) = (meter.numerator, meter.denominator);
                    egui::ComboBox::from_id_salt("meter")
                        .width(53.)
                        .selected_text(format!("{num}/{den}"))
                        .show_ui(ui, |ui| {
                            ui.add(egui::DragValue::new(&mut num).range(1..=32));
                            for d in [1, 2, 4, 8, 16, 32] {
                                ui.selectable_value(&mut den, d, format!("/ {d}"));
                            }
                        });
                    if (num, den) != (meter.numerator, meter.denominator) {
                        self.project.set_meter(meter.bar, num, den);
                    }
                    ui.add(
                        egui::DragValue::new(self.project.bpm_mut(self.playhead as i32))
                            .range(30.0..=300.0)
                            .fixed_decimals(2)
                            .speed(0.5),
                    );
                    ui.monospace(format!("{:03}:{:02}:{:03}", pos.0 + 1, pos.1 + 1, pos.2));
                });
            },
        );
        let resp = ui.interact(body, ui.scope_id().with("parts"), Sense::click_and_drag());
        let (pointer, mods, wheel) =
            ui.input(|i| (i.pointer.hover_pos(), i.modifiers, i.smooth_scroll_delta));
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .or_else(|| resp.interact_pointer_pos())
            .or(pointer);
        let zoom = ui.input(|i| i.zoom_delta());
        if let Some(pos) = resp.hover_pos() {
            let factor = if zoom != 1. {
                zoom
            } else if mods.ctrl || mods.command {
                (wheel.y * 0.004).exp()
            } else {
                1.
            };
            self.zoom_time(false, pos.x - left, body.width(), factor);
        }
        let view = &mut self.arrangement_view;
        if view.height == 0. {
            view.height = 104.;
        }
        if !mods.ctrl && !mods.command && ui.rect_contains_pointer(header.union(body)) {
            if mods.alt {
                view.height = (view.height + wheel.y * 0.25).clamp(44., 144.);
            } else {
                self.arrangement_scroll = (self.arrangement_scroll
                    - (wheel.x + if mods.shift { wheel.y } else { 0. })
                        / self.arrangement_tick_width)
                    .max(0.);
                if !mods.shift {
                    view.offset -= wheel.y;
                }
            }
        }
        if resp.dragged_by(PointerButton::Middle) {
            view.offset -= resp.drag_delta().y;
            self.arrangement_scroll = (self.arrangement_scroll
                - resp.drag_delta().x / self.arrangement_tick_width)
                .max(0.);
        }
        let h = view.height;
        let full = ((self.project.tracks.len() + 1) as f32 * h).max(body.height());
        let limit = (full - body.height()).max(0.);
        let vr = Rect::from_min_size(body.right_top(), vec2(22., body.height()));
        let v = ui.interact(
            vr,
            ui.scope_id().with("track scroll"),
            Sense::click_and_drag(),
        );
        if (v.clicked() || v.dragged())
            && let Some(pos) = v.interact_pointer_pos()
        {
            view.offset = (pos.y - top) * full / body.height() - body.height() / 2.;
        }
        view.offset = view.offset.clamp(0., limit);
        let offset = view.offset;
        ui.painter().rect_filled(
            Rect::from_min_size(
                pos2(right + 4., top + offset * body.height() / full),
                vec2(14., body.height().powi(2) / full),
            ),
            3.,
            Color32::from_gray(85),
        );
        let p = ui.painter().with_clip_rect(body.intersect(ui.clip_rect()));
        p.rect_filled(body, 0., Color32::from_gray(35));
        controls::grid(
            &p,
            body,
            self.arrangement_scroll,
            self.arrangement_tick_width,
            &axis,
            0,
            false,
        );
        let scale = self.arrangement_tick_width;
        let scroll = self.arrangement_scroll;
        let x = |tick: i32| left + (tick as f32 - scroll) * scale;
        let playhead_x = left + (self.playhead - scroll) * scale;
        let primary_pressed =
            ui.input(|input| input.pointer.button_pressed(PointerButton::Primary));
        if !self.arrangement_view.playhead_drag
            && resp.hovered()
            && (primary_pressed || resp.drag_started_by(PointerButton::Primary))
            && origin.is_some_and(|pos| {
                pos.y >= body.top() && pos.y <= body.bottom() && (pos.x - playhead_x).abs() <= 7.
            })
        {
            self.arrangement_view.playhead_drag = true;
            self.arrangement_view.resume_after_playhead_drag = self.playing;
            if self.playing {
                self.toggle_playback();
            }
        }
        let dragging_playhead = self.arrangement_view.playhead_drag;
        let mut select = None;
        let mut singer_track = None;
        let mut hit = None;
        let mut audio_hit = None;
        let mut mute_change = None;
        let mut solo_change = None;
        let mut request_new_track = false;
        let track_icons: Vec<_> = (0..self.project.tracks.len())
            .map(|track_index| {
                let bank_index = self.project.tracks[track_index]
                    .voicebank_path
                    .as_deref()
                    .and_then(|path| {
                        self.voicebanks
                            .iter()
                            .position(|bank| bank.root.to_str() == Some(path))
                    });
                let texture = bank_index
                    .and_then(|index| self.voicebank_texture(ui.ctx(), index))
                    .or_else(|| {
                        let path = self
                            .project
                            .tracks
                            .get(track_index)?
                            .voicebank_path
                            .as_deref()?;
                        if let Some(index) = self.synthv_banks.iter().position(|bank| {
                            bank.voice_path.to_string_lossy() == path
                                || bank.root.to_string_lossy() == path
                        }) {
                            return self.synthv_bank_texture(ui.ctx(), index);
                        }
                        if let Some(index) = self.v4_banks.iter().position(|bank| {
                            bank.voice_path.to_string_lossy() == path
                                || bank.root.to_string_lossy() == path
                        }) {
                            return self.v4_bank_texture(ui.ctx(), index);
                        }
                        if let Some(index) = self.v6_banks.iter().position(|bank| {
                            bank.voice_path.to_string_lossy() == path
                                || bank.root.to_string_lossy() == path
                        }) {
                            return self.v6_bank_texture(ui.ctx(), index);
                        }
                        let index = self.v7_banks.iter().position(|bank| {
                            bank.voice_path.to_string_lossy() == path
                                || bank.root.to_string_lossy() == path
                        })?;
                        self.v7_bank_texture(ui.ctx(), index)
                    });
                texture.map(|texture| {
                    let theme = self
                        .track_icon_theme_color(track_index)
                        .unwrap_or_else(|| track_color(track_index));
                    (texture, theme)
                })
            })
            .collect();
        let engine_logos = [
            self.engine_texture(ui.ctx()),
            self.synthv_texture(ui.ctx()),
            self.vocaloid4_texture(ui.ctx()),
            self.vocaloid6_texture(ui.ctx()),
            self.vocaloid7_texture(ui.ctx()),
        ];
        for (t, track) in self.project.tracks.iter_mut().enumerate() {
            let y = top + t as f32 * h - offset;
            if y + h <= top || y >= body.bottom() {
                continue;
            }
            let r = Rect::from_min_size(pos2(area.left(), y), vec2(299., h)).shrink(1.);
            let icon_side = r.height().min(r.width());
            let icon_rect = Rect::from_min_size(r.min, vec2(icon_side, icon_side));
            let icon_response = ui.interact(
                icon_rect,
                ui.scope_id().with(("track_icon", t)),
                Sense::click(),
            );
            let can_pick_singer = track.audio_parts.is_empty();
            if icon_response.hovered() && can_pick_singer {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if icon_response.clicked() && can_pick_singer {
                select = Some((t, 0));
                singer_track = Some(t);
            }
            let color = track_color(t);
            let hp = ui
                .painter()
                .with_clip_rect(header.intersect(ui.clip_rect()));
            hp.rect_filled(r, 2., Color32::from_gray(41));
            let engine_logo = if track.engine_is_selected() {
                match engine::backend(&track.engine_id) {
                    Ok(engine::Backend::Utau) => engine_logos[0].as_ref(),
                    Ok(engine::Backend::SynthV) => engine_logos[1].as_ref(),
                    Ok(engine::Backend::V4) => engine_logos[2].as_ref(),
                    Ok(engine::Backend::V6) => engine_logos[3].as_ref(),
                    Ok(engine::Backend::V7) => engine_logos[4].as_ref(),
                    Err(_) => None,
                }
            } else {
                None
            };
            let logo_bounds = Rect::from_min_max(r.min + vec2(108., 0.), r.right_bottom());
            if let Some(texture) = engine_logo {
                let size = texture.size_vec2() * (r.height() / texture.size_vec2().y.max(1.));
                hp.with_clip_rect(hp.clip_rect().intersect(logo_bounds))
                    .image(
                        texture.id(),
                        Rect::from_center_size(logo_bounds.center() + vec2(8., 0.), size),
                        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                        Color32::from_white_alpha(40),
                    );
            }
            hp.rect_stroke(
                r,
                2.,
                Stroke::new(
                    1.,
                    if self.selected_track == t {
                        color
                    } else {
                        Color32::from_gray(69)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            let theme = track_icons
                .get(t)
                .and_then(Option::as_ref)
                .map_or(Color32::from_gray(132), |(_, theme)| *theme);
            let icon_image_rect = track_icons
                .get(t)
                .and_then(Option::as_ref)
                .map(|(texture, _)| contain_rect(texture.size_vec2(), icon_rect));
            if let Some((texture, _)) = track_icons.get(t).and_then(Option::as_ref) {
                hp.image(
                    texture.id(),
                    icon_image_rect.unwrap_or(icon_rect),
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    Color32::WHITE,
                );
            }
            let badge = Rect::from_min_size(r.min, vec2(24., 17.));
            hp.rect_filled(
                badge.translate(vec2(0., 1.)),
                1.,
                Color32::from_black_alpha(86),
            );
            hp.rect_filled(
                badge,
                1.,
                Color32::from_rgba_unmultiplied(theme.r(), theme.g(), theme.b(), 158),
            );
            hp.rect_stroke(
                badge,
                1.,
                Stroke::new(1., Color32::from_white_alpha(145)),
                egui::StrokeKind::Inside,
            );
            hp.line_segment(
                [
                    badge.left_top() + vec2(2., 1.),
                    badge.right_top() + vec2(-2., 1.),
                ],
                Stroke::new(1., Color32::from_white_alpha(65)),
            );
            hp.text(
                badge.center(),
                Align2::CENTER_CENTER,
                (t + 1).to_string(),
                FontId::proportional(12.),
                Color32::WHITE,
            );
            if icon_response.hovered() && can_pick_singer {
                hp.rect_stroke(
                    icon_image_rect.unwrap_or(icon_rect).shrink(0.5),
                    2.,
                    Stroke::new(1.5, accent_hover()),
                    egui::StrokeKind::Inside,
                );
            }
            hp.rect_stroke(
                r,
                2.,
                Stroke::new(
                    1.,
                    if self.selected_track == t {
                        color
                    } else {
                        Color32::from_gray(69)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt(("header", t))
                    .max_rect(Rect::from_min_max(
                        r.min + vec2(108., 2.),
                        r.max - vec2(3., 2.),
                    )),
                |ui| {
                    ui.set_clip_rect(r.intersect(header).intersect(ui.clip_rect()));
                    ui.spacing_mut().item_spacing = vec2(3., 1.);
                    ui.spacing_mut().slider_width = 56.;
                    ui.horizontal(|ui| {
                        if ui
                            .add_sized(
                                [118., 18.],
                                egui::Button::new(&track.name).frame(false).truncate(),
                            )
                            .clicked()
                        {
                            select = Some((t, 0));
                        }
                        if ui
                            .selectable_label(track.mute, tr!("arrangement.mute_short", "M"))
                            .clicked()
                        {
                            mute_change = Some((t, !track.mute));
                        }
                        if ui
                            .selectable_label(track.solo, tr!("arrangement.solo_short", "S"))
                            .clicked()
                        {
                            solo_change = Some((t, !track.solo, mods.ctrl || mods.command));
                        }
                    });
                    if track.audio_parts.is_empty() {
                        if ui
                            .add_sized(
                                [210., 22.],
                                egui::Button::new(
                                    track
                                        .singer_name
                                        .as_deref()
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| {
                                            tr!("arrangement.select_singer", "Select singer")
                                        }),
                                )
                                .frame(false)
                                .truncate(),
                            )
                            .clicked()
                        {
                            select = Some((t, 0));
                            singer_track = Some(t);
                        }
                    } else {
                        ui.add_sized(
                            [210., 22.],
                            egui::Label::new(tr!("arrangement.audio_track", "Audio track"))
                                .truncate(),
                        );
                    }
                    if h > 83. && track.audio_parts.is_empty() && track.engine_is_selected() {
                        ui.horizontal(|ui| {
                            ui.small(tr!("arrangement.default_engine", "Default"));
                            ui.separator();
                            let engine_name = engine::find(&track.engine_id)
                                .map_or(track.engine_id.as_str(), |item| item.name);
                            ui.small(engine_name);
                        });
                    }
                    if h >= 64. {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [24., 20.],
                                egui::Label::new(tr!("arrangement.vol", "VOL")),
                            );
                            ui.add(
                                egui::Slider::new(&mut track.volume, 0.0..=2.0)
                                    .show_value(false)
                                    .trailing_fill(false),
                            );
                            ui.add_sized(
                                [24., 20.],
                                egui::Label::new(tr!("arrangement.pan", "PAN")),
                            );
                            ui.add(
                                egui::Slider::new(&mut track.pan, -1.0..=1.0)
                                    .show_value(false)
                                    .trailing_fill(false),
                            );
                        });
                    }
                },
            );
            p.hline(body.x_range(), y, Stroke::new(1., Color32::from_gray(70)));
            for (i, part) in track.voice_parts.iter().enumerate() {
                let block = Rect::from_min_size(
                    pos2(x(part.position) + 1., y + 2.),
                    vec2((part.length(bar) as f32 * scale - 1.).max(2.), h - 4.),
                );
                if !block.intersects(body) {
                    continue;
                }
                if let Some(pos) = origin.filter(|pos| block.contains(*pos)) {
                    let edge = if pos.x < block.left() + 5. {
                        -1
                    } else if pos.x > block.right() - 5. {
                        1
                    } else {
                        0
                    };
                    hit = Some((t, i, edge));
                }
                let active = (t, i) == (self.selected_track, self.selected_part);
                let paint = p.with_clip_rect(p.clip_rect().intersect(block));
                let part_color = accent_primary();
                paint.rect_filled(
                    block,
                    4.,
                    if active {
                        Color32::from_rgba_unmultiplied(
                            part_color.r(),
                            part_color.g(),
                            part_color.b(),
                            176,
                        )
                    } else {
                        part_color
                    },
                );
                paint.text(
                    block.min + vec2(5., 3.),
                    Align2::LEFT_TOP,
                    &part.name,
                    FontId::proportional(12.),
                    Color32::WHITE,
                );
                let low = part.notes.iter().map(|n| n.tone).min().unwrap_or(60);
                let high = part.notes.iter().map(|n| n.tone).max().unwrap_or(60);
                for n in &part.notes {
                    let y = block.bottom()
                        - 6.
                        - (n.tone - low + 1) as f32 / (high - low + 2) as f32
                            * (block.height() - 26.);
                    let a = x(part.position.saturating_add(n.position));
                    paint.hline(
                        a..=a + (n.duration as f32 * scale).max(1.),
                        y,
                        Stroke::new(3., Color32::from_white_alpha(208)),
                    );
                }
                if active {
                    let viewport_scroll = if self.playing && self.playback_follow_notes {
                        self.playhead
                    } else {
                        self.piano_scroll
                    };
                    let vp = Rect::from_min_size(
                        pos2(left + (viewport_scroll - scroll) * scale, block.top()),
                        vec2(
                            (area.width() - 78.) / self.piano_tick_width * scale,
                            block.height(),
                        ),
                    );
                    let vp = vp.intersect(block);
                    if vp.is_positive() {
                        paint.rect_stroke(
                            vp,
                            3.,
                            Stroke::new(2., Color32::WHITE),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
            }
            for (i, part) in track.audio_parts.iter().enumerate() {
                let block = Rect::from_min_size(
                    pos2(x(part.position) + 1., y + 2.),
                    vec2((part.duration as f32 * scale - 1.).max(2.), h - 4.),
                );
                if !block.intersects(body) {
                    continue;
                }
                if let Some(pos) = origin.filter(|pos| block.contains(*pos)) {
                    let fade_in_x = x(part.position.saturating_add(part.fade_in));
                    let fade_out_x = x(part.end().saturating_sub(part.fade_out));
                    let edge = if pos.y < block.top() + 8. && (pos.x - fade_in_x).abs() < 6. {
                        2
                    } else if pos.y < block.top() + 8. && (pos.x - fade_out_x).abs() < 6. {
                        3
                    } else if pos.x < block.left() + 6. {
                        -1
                    } else if pos.x > block.right() - 6. {
                        1
                    } else {
                        0
                    };
                    audio_hit = Some((t, i, edge));
                }
                let paint = p.with_clip_rect(p.clip_rect().intersect(block));
                let active = self.selected_audio == Some(i) && self.selected_track == t;
                paint.rect_filled(
                    block,
                    3.,
                    if active {
                        accent_hover()
                    } else {
                        Color32::from_rgb(48, 107, 116)
                    },
                );
                let label = if std::path::Path::new(&part.path).is_file() {
                    part.name.clone()
                } else {
                    tr!("arrangement.audio_missing", "[Missing]")
                };
                paint.text(
                    block.min + vec2(5., 3.),
                    Align2::LEFT_TOP,
                    label,
                    FontId::proportional(11.),
                    Color32::WHITE,
                );
                let fade_in_x = x(part.position.saturating_add(part.fade_in));
                let fade_out_x = x(part.end().saturating_sub(part.fade_out));
                if part.fade_in > 0 {
                    paint.line_segment(
                        [
                            pos2(block.left() + 2., block.bottom() - 2.),
                            pos2(fade_in_x, block.top() + 2.),
                        ],
                        Stroke::new(1., Color32::WHITE),
                    );
                    paint.circle_filled(pos2(fade_in_x, block.top() + 2.), 3., Color32::WHITE);
                }
                if part.fade_out > 0 {
                    paint.line_segment(
                        [
                            pos2(fade_out_x, block.top() + 2.),
                            pos2(block.right() - 2., block.bottom() - 2.),
                        ],
                        Stroke::new(1., Color32::WHITE),
                    );
                    paint.circle_filled(pos2(fade_out_x, block.top() + 2.), 3., Color32::WHITE);
                }
                let waveform_len = part.waveform.len().max(part.peaks.len());
                if waveform_len > 1 {
                    let center = block.center().y;
                    let half = (block.height() * 0.42).max(2.);
                    let count = (block.width().ceil() as usize).max(1);
                    let source_duration = part.source_duration_ms.max(0.);
                    let visible_start = if source_duration > 0. {
                        (part.source_offset_ms / source_duration).clamp(0., 1.)
                    } else {
                        0.
                    };
                    let visible_end = if source_duration > 0. {
                        (1. - part.trim_end_ms / source_duration).clamp(visible_start, 1.)
                    } else {
                        1.
                    };
                    let sample_at = |index: usize| {
                        if part.waveform.is_empty() {
                            let peak = part.peaks[index.min(part.peaks.len() - 1)];
                            [-peak, peak]
                        } else {
                            part.waveform[index.min(part.waveform.len() - 1)]
                        }
                    };
                    let wave: Vec<_> = (0..count)
                        .map(|pixel| {
                            let t0 = visible_start
                                + (visible_end - visible_start) * pixel as f64 / count as f64;
                            let t1 = visible_start
                                + (visible_end - visible_start) * (pixel + 1) as f64 / count as f64;
                            let (min, max) = if (t1 - t0) * waveform_len as f64 >= 1. {
                                let first = (t0 * waveform_len as f64).floor() as usize;
                                let last = ((t1 * waveform_len as f64).ceil() as usize)
                                    .clamp(first + 1, waveform_len);
                                (first..last).fold((1f32, -1f32), |(min, max), index| {
                                    let sample = sample_at(index);
                                    (min.min(sample[0]), max.max(sample[1]))
                                })
                            } else {
                                let position = (((t0 + t1) * 0.5 * waveform_len as f64) - 0.5)
                                    .clamp(0., (waveform_len - 1) as f64);
                                let first = position.floor() as usize;
                                let second = (first + 1).min(waveform_len - 1);
                                let blend = (position - first as f64) as f32;
                                let a = sample_at(first);
                                let b = sample_at(second);
                                (a[0] + (b[0] - a[0]) * blend, a[1] + (b[1] - a[1]) * blend)
                            };
                            let xx = block.left()
                                + 1.
                                + (block.width() - 2.) * pixel as f32 / count as f32;
                            (
                                xx,
                                (center - max * half).min(center - min * half),
                                (center - min * half).max(center - max * half),
                            )
                        })
                        .collect();
                    for (xx, top, bottom) in wave {
                        paint.vline(
                            xx,
                            top..=bottom,
                            Stroke::new(1., Color32::from_white_alpha(170)),
                        );
                    }
                }
            }
        }
        let add_y = top + self.project.tracks.len() as f32 * h - offset;
        if add_y + h > top && add_y < body.bottom() {
            let card = Rect::from_min_size(pos2(area.left(), add_y), vec2(299., h)).shrink(1.);
            let response = ui.interact(card, ui.scope_id().with("add-track-card"), Sense::click());
            let painter = ui
                .painter()
                .with_clip_rect(header.intersect(ui.clip_rect()));
            painter.rect_filled(
                card,
                5.,
                if response.hovered() {
                    Color32::from_gray(57)
                } else {
                    Color32::from_gray(41)
                },
            );
            painter.text(
                pos2(card.center().x, card.center().y - 12.),
                Align2::CENTER_CENTER,
                "＋",
                FontId::proportional(32.),
                Color32::from_gray(105),
            );
            painter.text(
                pos2(card.center().x, card.center().y + 17.),
                Align2::CENTER_CENTER,
                &tr!("arrangement.new_track", "New track"),
                FontId::proportional(14.),
                Color32::from_gray(180),
            );
            if response.clicked() {
                request_new_track = true;
            }
        }
        if mute_change.is_some() || solo_change.is_some() {
            self.snapshot();
            if let Some((track, muted)) = mute_change
                && let Some(track) = self.project.tracks.get_mut(track)
            {
                track.mute = muted;
            }
            if let Some((selected, solo, additionally)) = solo_change {
                self.project.set_track_solo(selected, solo, additionally);
            }
            self.audio.update_track_mix(&self.project);
        }
        p.vline(
            left + (self.playhead - scroll) * scale,
            body.y_range(),
            Stroke::new(1.5, Color32::WHITE),
        );
        if let Some((t, i)) = select {
            self.open_part(t, i);
            self.piano_scroll = self.playhead.max(0.);
            if let Some(track) = singer_track {
                if self
                    .project
                    .tracks
                    .get(track)
                    .is_some_and(|track| track.audio_parts.is_empty())
                {
                    self.singer_target_track = Some(track);
                    self.selected_track = track;
                    self.creating_track_from_singer_picker = false;
                    if let Some(track) = self.project.tracks.get(track) {
                        self.new_track_engine_id = track.engine_id.clone();
                    }
                    self.show_singer_picker = true;
                }
            }
        }
        if resp.hovered()
            && let Some((_, _, edge)) = hit.or(audio_hit)
        {
            ui.ctx().set_cursor_icon(if edge == 0 {
                egui::CursorIcon::Grab
            } else {
                egui::CursorIcon::ResizeHorizontal
            });
        }
        if !dragging_playhead
            && (resp.clicked()
                || resp.secondary_clicked()
                || resp.drag_started_by(PointerButton::Primary))
            && let Some(pos) = origin
        {
            self.arrangement_view.focused = true;
            let mut edge = 0;
            if let Some((t, i, e)) = hit {
                self.open_part(t, i);
                self.piano_scroll = self.playhead.max(0.);
                edge = e;
            } else if let Some((t, i, e)) = audio_hit {
                self.selected_track = t;
                self.selected_audio = Some(i);
                self.select_notes(Vec::new());
                self.piano_scroll = self.playhead.max(0.);
                edge = e;
                if resp.drag_started_by(PointerButton::Primary) {
                    self.arrangement_view.audio_drag = Some(AudioDrag {
                        start: pos,
                        source: t,
                        index: i,
                        edge,
                        original: self.project.tracks[t].audio_parts[i].clone(),
                    });
                }
            } else if resp.secondary_clicked() {
                self.selected_audio = None;
            } else if resp.double_clicked() {
                let t = ((pos.y - top + offset) / h) as usize;
                let tick = ((pos.x - left) / scale + scroll).max(0.) as i32 / beat * beat;
                let duration = bar * 4;
                let can_create = self.project.tracks.get(t).is_some_and(|track| {
                    !track_has_overlap(track, tick, duration, bar, None, None)
                });
                if can_create {
                    self.snapshot();
                    let track = &mut self.project.tracks[t];
                    let i = track.voice_parts.len();
                    track.voice_parts.push(VoicePart {
                        name: tr!("arrangement.part_name", "Part {number}", number = i + 1),
                        position: tick,
                        duration,
                        ..Default::default()
                    });
                    self.open_part(t, i);
                } else if t == self.project.tracks.len() {
                    self.selected_audio = None;
                    request_new_track = true;
                }
            }
            if resp.drag_started_by(PointerButton::Primary)
                && audio_hit.is_none()
                && let Some(part) = self.part()
            {
                self.arrangement_view.drag = Some(PartDrag {
                    start: pos,
                    source: self.selected_track,
                    edge,
                    original: part.clone(),
                });
            }
        }
        if request_new_track {
            self.start_new_track_flow();
        }
        if (resp.dragged_by(PointerButton::Primary) || resp.drag_stopped_by(PointerButton::Primary))
            && let Some(pos) = resp.interact_pointer_pos()
        {
            if dragging_playhead {
                let tick = ((pos.x - left) / scale + scroll).max(0.);
                self.seek(tick);
                self.piano_scroll = tick;
            } else {
                self.part_drag(pos, bar);
                self.audio_part_drag(pos);
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.arrangement_view.drag = None;
            self.arrangement_view.audio_drag = None;
            let resume_playback = self.arrangement_view.resume_after_playhead_drag;
            self.arrangement_view.playhead_drag = false;
            self.arrangement_view.resume_after_playhead_drag = false;
            if resume_playback {
                self.toggle_playback();
            }
        }
        let context_has_target = hit.is_some() || audio_hit.is_some();
        if context_has_target {
            resp.context_menu(|ui| {
                if let Some(index) = self.selected_audio {
                    if let Some(part) = self
                        .project
                        .tracks
                        .get_mut(self.selected_track)
                        .and_then(|t| t.audio_parts.get_mut(index))
                    {
                        ui.text_edit_singleline(&mut part.name);
                    }
                    if ui
                        .button(tr!("arrangement.delete_audio_part", "Delete audio part"))
                        .clicked()
                    {
                        self.delete_audio_part();
                        ui.close();
                    }
                } else if let Some(p) = self.part_mut() {
                    ui.text_edit_singleline(&mut p.name);
                    if ui
                        .button(tr!("arrangement.duplicate_part", "Duplicate part"))
                        .clicked()
                    {
                        self.duplicate_part();
                        ui.close();
                    }
                    if ui
                        .button(tr!("arrangement.delete_part", "Delete part"))
                        .clicked()
                    {
                        self.delete_part();
                        ui.close();
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_cannot_overlap_across_voice_and_audio_types() {
        let mut track = Track::new(
            "Track 1".into(),
            vec![VoicePart {
                name: "Voice Part".into(),
                position: 480,
                duration: 960,
                ..Default::default()
            }],
        );
        assert!(track_has_overlap(&track, 960, 480, 1920, None, None));
        assert!(!track_has_overlap(&track, 1440, 480, 1920, None, None));
        assert!(!track_has_overlap(&track, 480, 960, 1920, Some(0), None));

        track.audio_parts.push(model::AudioPart {
            name: "bed.wav".into(),
            path: "bed.wav".into(),
            position: 2400,
            duration: 480,
            source_duration_ms: 1000.,
            source_offset_ms: 0.,
            trim_end_ms: 0.,
            fade_in: 0,
            fade_out: 0,
            peaks: Vec::new(),
            waveform: Vec::new(),
        });
        assert!(track_has_overlap(&track, 2400, 240, 1920, None, None));
        assert!(!track_has_overlap(&track, 2400, 240, 1920, None, Some(0)));
    }
}
