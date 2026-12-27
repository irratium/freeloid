use super::*;

impl FreeloidApp {
    pub fn part(&self) -> Option<&VoicePart> {
        self.project
            .tracks
            .get(self.selected_track)?
            .voice_parts
            .get(self.selected_part)
    }
    pub fn part_mut(&mut self) -> Option<&mut VoicePart> {
        self.project
            .tracks
            .get_mut(self.selected_track)?
            .voice_parts
            .get_mut(self.selected_part)
    }
    pub fn select_notes(&mut self, ids: Vec<Uuid>) {
        self.selected_note = ids.last().copied();
        self.selected_notes = ids;
        self.editor.anchor = self.selected_notes.first().copied();
        if !self.selected_notes.is_empty() {
            self.editor.curve_selection = None;
        }
    }
    pub fn open_part(&mut self, t: usize, p: usize) {
        self.selected_track = t;
        self.selected_part = p;
        self.selected_audio = None;
        self.select_notes(vec![]);
        self.editor.drag = None;
        self.editor.preview = None;
        self.editor.field = None;
        self.editor.context_point = None;
        self.editor.curve_selection = None;
        self.editor.curve_drag = None;
        if let Some(part) = self.part() {
            self.piano_scroll = part.position.max(0) as f32;
        }
    }
    pub fn copy_notes(&mut self) {
        if let Some(p) = self.part()
            && !self.selected_notes.is_empty()
        {
            self.editor.clipboard = p
                .notes
                .iter()
                .filter(|n| self.selected_notes.contains(&n.id) || Some(n.id) == self.selected_note)
                .cloned()
                .collect();
        }
    }
    pub fn paste_notes(&mut self, at: i32) {
        self.paste_note_data(at, false);
    }
    pub(super) fn snap_unit(&self) -> i32 {
        if self.snap_ticks > 1 {
            self.snap_ticks
        } else if self.editor.saved_snap > 1 {
            self.editor.saved_snap
        } else {
            120
        }
    }
    pub(super) fn paste_note_data(&mut self, at: i32, plain: bool) {
        let unit = self.snap_unit();
        let at = at.div_euclid(unit) * unit;
        let mut notes = self.editor.clipboard.clone();
        let Some(start) = notes.iter().map(|n| n.position).min() else {
            return;
        };
        if let Some(p) = self.part_mut() {
            if at < p.position {
                return;
            }
            let offset = at.saturating_sub(p.position);
            for n in &mut notes {
                n.position = n.position.saturating_sub(start).saturating_add(offset);
                if plain {
                    *n = Note::new(n.position, n.duration, n.tone, std::mem::take(&mut n.lyric));
                } else {
                    n.id = new_id();
                }
            }
            let ids = notes.iter().map(|n| n.id).collect();
            p.notes.extend(notes);
            p.notes.sort_by_key(|n| n.position);
            self.select_notes(ids);
            self.reveal_note(false);
        }
    }
    pub fn note_keys(&mut self, ctx: &egui::Context) {
        use egui::Key;
        let m = ctx.input(|i| i.modifiers);
        let key = |k| ctx.input(|i| i.key_pressed(k));
        let plain = !m.command && !m.alt && !m.shift;
        let unit = self.snap_unit();
        let step = self.snap_ticks.max(15);
        let width = self.editor.viewport.x / self.piano_tick_width;
        if key(Key::Escape) {
            if let Some(drag) = self.editor.curve_drag.take() {
                self.editor.curve_cancelled = true;
                if let Some(part) = self.part_mut() {
                    if drag.existed {
                        part.curves.insert(drag.name, drag.original);
                    } else {
                        part.curves.remove(&drag.name);
                    }
                }
            } else if self.editor.preview.is_some() {
                self.editor.preview = None;
                self.editor.consume_preview_click = true;
            } else {
                self.select_notes(vec![]);
                self.editor.drag = None;
            }
            self.editor.curve_selection = None;
            return;
        }
        if key(Key::P) && plain {
            self.editor.saved_snap = unit;
            self.snap_ticks = if self.snap_ticks == 1 { unit } else { 1 };
        }
        if plain {
            let dx = i32::from(key(Key::D)) - i32::from(key(Key::A));
            self.piano_scroll = (self.piano_scroll + (dx * unit) as f32).max(0.);
            if key(Key::F) {
                self.reveal_note(true);
            }
            if key(Key::E) || key(Key::Q) {
                let anchor = self
                    .part()
                    .and_then(|p| {
                        p.notes
                            .iter()
                            .find(|n| Some(n.id) == self.selected_note)
                            .map(|n| p.position.saturating_add(n.position) as f32)
                    })
                    .unwrap_or(if self.piano_scroll == 0. {
                        0.
                    } else {
                        self.piano_scroll + width * 0.5
                    });
                let x = (anchor - self.piano_scroll) * self.piano_tick_width;
                self.piano_tick_width = (self.piano_tick_width
                    * if key(Key::E) { 1.1 } else { 0.9 })
                .clamp(4. / 480., 640. / 480.);
                self.piano_scroll = (anchor - x / self.piano_tick_width).max(0.);
            }
            if key(Key::PageUp) || key(Key::PageDown) {
                self.cycle_part(key(Key::PageDown));
                return;
            }
        } else if m.shift && !m.alt && !m.command {
            let mut changed = false;
            if key(Key::S)
                && let Some(track) = self.project.tracks.get(self.selected_track)
            {
                let solo = !track.solo;
                self.project
                    .set_track_solo(self.selected_track, solo, false);
                changed = true;
            }
            if key(Key::M)
                && let Some(track) = self.project.tracks.get_mut(self.selected_track)
            {
                track.mute = !track.mute;
                changed = true;
            }
            if changed {
                self.audio.update_track_mix(&self.project);
            }
        } else if m.alt && !m.shift && !m.command {
            if key(Key::W) {
                self.pitch_scroll += 2.;
            }
            if key(Key::S) {
                self.pitch_scroll -= 2.;
            }
            if let Some(i) = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
                Key::Num0,
            ]
            .into_iter()
            .position(key)
            {
                self.editor.parameter = i;
                self.show_expressions = true;
            }
        }
        if key(Key::OpenBracket) || key(Key::CloseBracket) || (m.alt && key(Key::F)) {
            let right = key(Key::CloseBracket);
            let target = if m.command || m.alt && key(Key::F) {
                self.part().and_then(|p| {
                    let mut notes = p
                        .notes
                        .iter()
                        .filter(|n| self.selected_notes.contains(&n.id));
                    let tick = if right {
                        notes.next_back()?.end()
                    } else {
                        notes.next()?.position
                    };
                    Some(p.position.saturating_add(tick) as f32)
                })
            } else if m.shift {
                Some(self.piano_scroll + if right { width } else { 0. })
            } else if plain {
                Some(self.playhead + if right { unit as f32 } else { -(unit as f32) })
            } else {
                None
            };
            if let Some(tick) = target {
                self.seek(tick.max(0.));
            }
            return;
        }
        for (k, slot) in [
            (Key::U, &mut self.show_vibrato),
            (Key::I, &mut self.show_pitch),
            (Key::O, &mut self.show_phonemes),
            (Key::L, &mut self.show_expressions),
            (Key::R, &mut self.show_final_pitch),
        ] {
            if key(k) && plain {
                *slot = !*slot;
            }
        }
        if m.command && !m.alt {
            if key(Key::D) {
                self.select_notes(vec![]);
            }
            if key(Key::A) {
                if let Some(p) = self.part() {
                    self.select_notes(p.notes.iter().map(|n| n.id).collect());
                }
            }
            let (copy, cut, paste) = ctx.input(|i| {
                (
                    i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                    i.events.iter().any(|e| matches!(e, egui::Event::Cut)),
                    i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))),
                )
            });
            if copy || key(Key::C) {
                self.copy_notes();
            }
            if cut || key(Key::X) {
                self.copy_notes();
                self.delete_selected_note();
            }
            if paste || key(Key::V) {
                self.paste_note_data(self.playhead as i32, m.shift);
            }
            if key(Key::U) && !m.shift {
                self.merge_selected_notes();
            }
        }
        if key(Key::Enter)
            && !m.command
            && !m.alt
            && !m.shift
            && let Some(id) = self.selected_note
        {
            self.begin_field(id, false);
            return;
        }
        if m.shift
            && (key(Key::Home) || key(Key::End))
            && let Some(p) = self.part()
        {
            if let Some(n) = if key(Key::Home) {
                p.notes.first()
            } else {
                p.notes.last()
            } {
                self.select_to(n.id);
                self.reveal_note(false);
            }
            return;
        }
        if key(Key::Home) && plain {
            self.seek(self.part().map_or(0., |p| p.position as f32));
            self.piano_scroll = self.playhead;
            return;
        }
        if key(Key::End) && plain {
            self.seek(self.part().map_or(0., |p| {
                p.position
                    .saturating_add(p.length(self.project.axis().meter(p.position).length()))
                    as f32
            }));
            self.piano_scroll = (self.playhead - width).max(0.);
            return;
        }
        let horizontal = key(Key::ArrowRight) as i32 - key(Key::ArrowLeft) as i32;
        let vertical = key(Key::ArrowUp) as i32 - key(Key::ArrowDown) as i32;
        if horizontal != 0 || vertical != 0 {
            if [m.command, m.alt, m.shift]
                .into_iter()
                .filter(|v| *v)
                .count()
                > 1
            {
                return;
            }
            if m.command {
                if horizontal != 0 {
                    self.move_selected(horizontal * step);
                }
                if vertical != 0 {
                    self.transpose_selected(vertical * 12);
                }
            } else if m.alt {
                if horizontal != 0 {
                    self.resize_selected(horizontal * step);
                }
            } else if m.shift {
                if horizontal != 0 {
                    self.extend_selection(horizontal);
                }
            } else {
                if vertical != 0 {
                    self.transpose_selected(vertical);
                }
                if horizontal != 0 {
                    self.move_cursor(horizontal);
                }
            }
            self.reveal_note(false);
        }
        if !plain {
            return;
        }
        if key(Key::Delete) || key(Key::Backspace) {
            self.delete_selected_note();
            return;
        }
        if key(Key::Insert) {
            self.insert_note();
            self.reveal_note(false);
            return;
        }
        if key(Key::Equals) || key(Key::Plus) {
            self.resize_selected(step);
            return;
        }
        if key(Key::Minus) {
            self.resize_selected(-step);
        }
    }
    pub(super) fn move_selected(&mut self, delta: i32) {
        let ids = self.selected_notes.clone();
        if let Some(p) = self.part_mut() {
            if let Some(first) = p
                .notes
                .iter()
                .filter(|n| ids.contains(&n.id))
                .map(|n| n.position)
                .min()
            {
                let delta = delta.max(-first);
                for n in &mut p.notes {
                    if ids.contains(&n.id) {
                        n.position = n.position.saturating_add(delta);
                    }
                }
                p.notes.sort_by_key(|n| n.position);
            }
        }
    }
    pub(super) fn transpose_selected(&mut self, delta: i32) {
        let ids = self.selected_notes.clone();
        if let Some(p) = self.part_mut() {
            if p.notes
                .iter()
                .filter(|n| ids.contains(&n.id))
                .all(|n| (1..132).contains(&(n.tone + delta)))
            {
                for n in &mut p.notes {
                    if ids.contains(&n.id) {
                        n.tone += delta;
                    }
                }
            }
        }
    }
    pub(super) fn resize_selected(&mut self, delta: i32) {
        let ids = self.selected_notes.clone();
        let min = if self.snap_ticks == 1 {
            15
        } else {
            self.snap_ticks
        };
        if let Some(p) = self.part_mut() {
            if p.notes
                .iter()
                .filter(|n| ids.contains(&n.id))
                .all(|n| delta >= 0 || n.duration.saturating_add(delta) >= min)
            {
                for n in &mut p.notes {
                    if ids.contains(&n.id) {
                        n.duration = n.duration.saturating_add(delta);
                    }
                }
            }
        }
    }
    pub(super) fn move_cursor(&mut self, delta: i32) {
        let Some(p) = self.part() else { return };
        if p.notes.is_empty() {
            return;
        }
        let mut selected = p
            .notes
            .iter()
            .enumerate()
            .filter(|(_, n)| self.selected_notes.contains(&n.id))
            .map(|(i, _)| i);
        let j = if let Some(first) = selected.next() {
            if let Some(last) = selected.next_back() {
                if delta < 0 { first } else { last }
            } else {
                first
                    .saturating_add_signed(delta as isize)
                    .min(p.notes.len() - 1)
            }
        } else {
            let left = self.piano_scroll - p.position as f32;
            let center = left + self.editor.viewport.x * 0.5 / self.piano_tick_width;
            p.notes
                .partition_point(|n| (n.position as f32) < center)
                .saturating_sub(1)
                .max(p.notes.partition_point(|n| (n.position as f32) < left))
                .min(p.notes.len() - 1)
        };
        let id = p.notes[j].id;
        self.select_notes(vec![id]);
    }
    pub(super) fn extend_selection(&mut self, delta: i32) {
        let Some(p) = self.part() else { return };
        if let Some(i) = p
            .notes
            .iter()
            .position(|n| Some(n.id) == self.selected_note)
            && let Some(next) = i
                .checked_add_signed(delta as isize)
                .and_then(|i| p.notes.get(i))
        {
            self.select_to(next.id);
        }
    }
    pub(super) fn select_to(&mut self, id: Uuid) {
        let Some(p) = self.part() else { return };
        let Some(end) = p.notes.iter().position(|n| n.id == id) else {
            return;
        };
        let start = p
            .notes
            .iter()
            .position(|n| Some(n.id) == self.editor.anchor)
            .unwrap_or(end);
        let ids = p.notes[start.min(end)..=start.max(end)]
            .iter()
            .map(|n| n.id)
            .collect();
        self.editor.anchor = Some(p.notes[start].id);
        self.selected_note = Some(id);
        self.selected_notes = ids;
    }
    pub(super) fn reveal_note(&mut self, center: bool) {
        let Some(p) = self.part() else { return };
        let Some(n) = p.notes.iter().find(|n| Some(n.id) == self.selected_note) else {
            return;
        };
        let width = self.editor.viewport.x / self.piano_tick_width;
        let rows = self.editor.viewport.y / self.row_height;
        if width <= 0. || rows <= 0. {
            return;
        }
        let x = p.position.saturating_add(n.position) as f32;
        let end = x + n.duration as f32;
        let tone = n.tone as f32;
        if center || x < self.piano_scroll || end > self.piano_scroll + width {
            self.piano_scroll = (x + (end - x).min(width) * 0.5 - width * 0.5).max(0.);
        }
        if center || tone > self.pitch_scroll || tone < self.pitch_scroll - rows + 1. {
            self.pitch_scroll = (tone + rows * 0.5).min(131.);
        }
    }
    pub(super) fn cycle_part(&mut self, next: bool) {
        let tick =
            (self.piano_scroll + self.editor.viewport.x * 0.5 / self.piano_tick_width) as i32;
        let axis = self.project.axis();
        let mut parts = vec![];
        for (t, track) in self.project.tracks.iter().enumerate() {
            for (i, p) in track.voice_parts.iter().enumerate() {
                if p.position <= tick
                    && tick
                        <= p.position
                            .saturating_add(p.length(axis.meter(p.position).length()))
                {
                    parts.push((t, p.position, i));
                }
            }
        }
        if parts.is_empty() {
            return;
        }
        parts.sort_unstable();
        let index = parts
            .iter()
            .position(|&(t, _, i)| (t, i) == (self.selected_track, self.selected_part));
        let j = if next {
            index.map_or(0, |i| (i + 1) % parts.len())
        } else {
            index.unwrap_or(0).checked_sub(1).unwrap_or(parts.len() - 1)
        };
        let (t, _, i) = parts[j];
        let scroll = self.piano_scroll;
        self.open_part(t, i);
        self.piano_scroll = scroll;
    }
    pub(super) fn merge_selected_notes(&mut self) {
        let ids = self.selected_notes.clone();
        if ids.len() < 2 {
            return;
        }
        let Some(p) = self.part_mut() else { return };
        let indices: Vec<_> = p
            .notes
            .iter()
            .enumerate()
            .filter(|(_, n)| ids.contains(&n.id))
            .map(|(i, _)| i)
            .collect();
        if indices.len() < 2 {
            return;
        }
        let first = indices[0];
        let last = *indices.last().unwrap();
        let mut lyric = String::new();
        for i in &indices {
            let t = &p.notes[*i].lyric;
            if !t.starts_with('+') {
                lyric.push_str(t);
            }
        }
        if lyric.is_empty() {
            lyric = p.notes[first].lyric.clone();
        }
        let end = p.notes[last].end();
        p.notes[first].lyric = lyric;
        p.notes[first].duration = end - p.notes[first].position;
        let keep = p.notes[first].id;
        p.notes.retain(|n| !ids.contains(&n.id) || n.id == keep);
        self.select_notes(vec![keep]);
    }
    pub(super) fn insert_note(&mut self) {
        let default_duration = self.snap_unit();
        let (tone, position, duration) = {
            let Some(p) = self.part() else { return };
            let source = p
                .notes
                .iter()
                .rev()
                .find(|n| self.selected_notes.contains(&n.id));
            (
                source.map_or(60, |n| n.tone),
                source.map_or(
                    (self.piano_scroll as i32).saturating_sub(p.position).max(0),
                    Note::end,
                ),
                source.map_or(default_duration, |n| n.duration),
            )
        };
        let note = Note::new(position, duration, tone, default_lyric());
        let id = note.id;
        let Some(p) = self.part_mut() else { return };
        p.notes.push(note);
        p.notes.sort_by_key(|n| n.position);
        self.select_notes(vec![id]);
    }
    pub(super) fn begin_field(&mut self, id: Uuid, phoneme: bool) {
        let phoneme_index = self.editor.phoneme_index;
        if let Some(n) = self
            .part()
            .and_then(|p| p.notes.iter().find(|n| n.id == id))
        {
            let value = if phoneme {
                n.phoneme_overrides
                    .get(&phoneme_index)
                    .and_then(|override_| override_.phoneme.clone())
                    .or_else(|| (phoneme_index == 0).then(|| n.phoneme.clone()).flatten())
                    .unwrap_or_default()
            } else {
                n.lyric.clone()
            };
            self.editor.field = Some((id, phoneme, phoneme_index, value, true));
        }
    }
    pub(super) fn field_ui(&mut self, ui: &mut egui::Ui, g: Grid, phoneme_y: f32) {
        let Some((id, phoneme, phoneme_index, mut text, first)) = self.editor.field.take() else {
            return;
        };
        let Some(part) = self.part() else { return };
        let Some(i) = part.notes.iter().position(|n| n.id == id) else {
            return;
        };
        let r = g.note(&part.notes[i]);
        let y = if phoneme { phoneme_y } else { r.top() };
        let rect = Rect::from_min_size(
            pos2(r.left().max(g.rect.left()).min(g.rect.right() - 120.), y),
            vec2(r.width().clamp(120., 240.), 24.),
        );
        let edit = ui.put(
            rect,
            egui::TextEdit::singleline(&mut text).id_salt(("lyric", id)),
        );
        if first {
            edit.request_focus();
        }
        let (cancel, tab, prev, enter) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Tab),
                i.modifiers.shift,
                i.key_pressed(egui::Key::Enter),
            )
        });
        if cancel {
            edit.surrender_focus();
            return;
        }
        if tab || enter || (!first && edit.lost_focus()) {
            let part = self.part_mut().unwrap();
            let n = &mut part.notes[i];
            if phoneme {
                let value = (!text.trim().is_empty()).then_some(text);
                if phoneme_index == 0 {
                    n.phoneme = value.clone();
                }
                n.phoneme_overrides
                    .entry(phoneme_index)
                    .or_default()
                    .phoneme = value;
            } else if !text.is_empty() {
                n.lyric = text;
            }
            edit.surrender_focus();
            if tab
                && let Some(next) = part
                    .notes
                    .get(if prev { i.saturating_sub(1) } else { i + 1 })
            {
                let next = next.id;
                self.select_notes(vec![next]);
                self.editor.phoneme_index = phoneme_index;
                self.begin_field(next, phoneme);
            }
        } else {
            self.editor.field = Some((id, phoneme, phoneme_index, text, false));
        }
    }

    pub(super) fn begin_gesture(
        &mut self,
        g: Grid,
        pos: Pos2,
        m: egui::Modifiers,
        right: bool,
        double: bool,
    ) {
        let Some(part) = self.part() else { return };
        let tool = self.piano_tool;
        let hit = part.notes.iter().rev().find(|n| g.note(n).contains(pos));
        if matches!(
            tool,
            DrawPitch | PitchLine | PitchSCurve | PitchSineWave | PitchSmoothen
        ) {
            self.editor.drag = Some(Gesture::Pitch {
                tool,
                from: g.pitch(pos),
                erase: right,
            });
            return;
        }
        if tool == PitchPoint || self.show_pitch && matches!(tool, Select | Draw) {
            let handle = part.notes.iter().find_map(|n| {
                n.pitch_curve
                    .iter()
                    .position(|q| g.point(n, q).distance(pos) <= 5.)
                    .map(|i| (n.id, i))
            });
            if let Some((id, i)) = handle {
                if right {
                    self.editor.context_point = Some((id, i));
                } else {
                    self.editor.drag = Some(Gesture::Point(id, i));
                }
                return;
            }
            if tool == PitchPoint
                && !right
                && let Some(n) = part.notes.iter().min_by(|a, b| {
                    g.note(a)
                        .distance_to_pos(pos)
                        .total_cmp(&g.note(b).distance_to_pos(pos))
                })
            {
                let id = n.id;
                let x = (g.ms(g.tick(pos.x)) - g.ms(n.position as f32)) as f32;
                let y = (g.tone(pos.y) - n.tone as f32) * 10. - n.tuning as f32 / 10.;
                let n = self
                    .part_mut()
                    .unwrap()
                    .notes
                    .iter_mut()
                    .find(|n| n.id == id)
                    .unwrap();
                let index = n.pitch_curve.partition_point(|pt| pt.x < x);
                n.pitch_curve.insert(
                    index,
                    model::PitchPoint {
                        x,
                        y,
                        shape: PitchPointShape::InOut,
                    },
                );
                self.editor.drag = Some(Gesture::Point(id, index));
                return;
            }
        }
        if self.show_vibrato
            && !right
            && let Some(drag) = VibDrag::hit(part, g, pos)
        {
            if drag.control == VibControl::Toggle {
                let n = &mut self.part_mut().unwrap().notes[drag.index];
                n.vibrato.length = if n.vibrato.length > 0. { 0. } else { 75. };
            } else {
                self.editor.drag = Some(Gesture::Vibrato(drag));
            }
            return;
        }
        if right {
            let id = hit.map(|n| n.id);
            self.editor.context_point = None;
            if let Some(id) = id
                && !self.selected_notes.contains(&id)
            {
                self.select_notes(vec![id]);
            }
            return;
        }
        if tool == Erase {
            self.editor.drag = Some(Gesture::Erase);
            return;
        }
        let snap = self.snap_ticks;
        let tick = (g.tick(pos.x) / snap as f32).floor() as i32 * snap;
        if let Some(note) = hit {
            let id = note.id;
            let r = g.note(note);
            if double && matches!(tool, Draw | DrawPlus | Select) {
                self.begin_field(id, false);
                return;
            }
            if m.command {
                let mut ids = self.selected_notes.clone();
                if ids.contains(&id) {
                    ids.retain(|v| *v != id);
                } else {
                    ids.push(id);
                }
                self.select_notes(ids);
                return;
            }
            if m.shift {
                self.select_to(id);
                return;
            }
            if tool == Knife {
                let cut = (g.tick(pos.x) / snap as f32).round() as i32 * snap;
                if cut - note.position >= 15 && note.end() - cut >= 15 {
                    let mut tail = note.clone();
                    tail.id = new_id();
                    tail.duration = note.end() - cut;
                    tail.position = cut;
                    tail.lyric = "+".into();
                    tail.pitch_curve = Note::default_pitch();
                    tail.phoneme = None;
                    let p = self.part_mut().unwrap();
                    let head = p.notes.iter_mut().find(|n| n.id == id).unwrap();
                    head.duration = cut - head.position;
                    p.notes.push(tail);
                    p.notes.sort_by_key(|n| n.position);
                    self.select_notes(vec![]);
                }
                return;
            }
            let edge = if pos.x > r.right() - 5f32.min(r.width() / 3.) {
                1
            } else if pos.x < r.left() + 5f32.min(r.width() / 3.) {
                -1
            } else {
                0
            };
            let selected = if self.selected_notes.contains(&id) {
                self.selected_notes.clone()
            } else {
                vec![id]
            };
            let mut notes: Vec<_> = part
                .notes
                .iter()
                .filter(|n| selected.contains(&n.id))
                .cloned()
                .collect();
            let neighbor = if notes.len() == 1 {
                part.notes
                    .iter()
                    .position(|n| n.id == id)
                    .filter(|_| edge != 0)
                    .and_then(|i| i.checked_add_signed(edge as isize))
                    .and_then(|i| part.notes.get(i))
                    .cloned()
            } else {
                None
            };
            if !self.selected_notes.contains(&id) {
                self.select_notes(vec![id]);
            }
            if m.alt && edge == 0 {
                for n in &mut notes {
                    n.id = new_id();
                }
                self.part_mut().unwrap().notes.extend(notes.clone());
                self.select_notes(notes.iter().map(|n| n.id).collect());
            }
            self.editor.drag = Some(Gesture::Notes {
                origin: pos,
                notes,
                edge,
                neighbor,
            });
        } else if matches!(tool, Draw | DrawPlus) && !m.command && double {
            let tone = (g.tone(pos.y).round() as i32).clamp(0, 131);
            let duration = if self.editor.last_duration > 0 {
                self.editor.last_duration
            } else {
                480
            };
            let note = Note::new(
                tick.max(0),
                duration.max(snap),
                tone,
                if tool == DrawPlus {
                    "+".into()
                } else {
                    default_lyric()
                },
            );
            self.select_notes(vec![note.id]);
            let p = self.part_mut().unwrap();
            p.notes.push(note.clone());
            p.notes.sort_by_key(|n| n.position);
            self.editor.drag = Some(Gesture::Notes {
                origin: pos,
                notes: vec![note],
                edge: 2,
                neighbor: None,
            });
        } else if matches!(tool, Draw | DrawPlus) && !m.command {
            self.editor.drag = None;
            return;
        } else {
            self.editor.drag = Some(Gesture::Select(
                pos,
                if m.command || m.shift {
                    self.selected_notes.clone()
                } else {
                    vec![]
                },
            ));
        }
    }

    pub(super) fn update_gesture(
        &mut self,
        g: Grid,
        pos: Pos2,
        m: egui::Modifiers,
        painter: &egui::Painter,
    ) {
        let Some(mut drag) = self.editor.drag.take() else {
            return;
        };
        let snap = self.snap_ticks;
        let overwrite = self.pitch_overwrite;
        let Some(part) = self.part_mut() else { return };
        match &mut drag {
            Gesture::Notes {
                origin,
                notes,
                edge,
                neighbor,
            } => {
                let mut dx = ((pos.x - origin.x) / g.w / snap as f32).round() as i32 * snap;
                let mut dy = ((origin.y - pos.y) / g.h).round() as i32;
                if *edge == 2 && pos.distance(*origin) < 3. {
                    self.editor.drag = Some(drag);
                    return;
                }
                for n in notes.iter() {
                    if *edge <= 0 {
                        dx = dx.max(-n.position);
                    }
                    if *edge == 1 {
                        dx = dx.max(snap.max(15).min(n.duration) - n.duration);
                    }
                    if *edge == -1 {
                        dx = dx.min(n.duration - snap.max(15).min(n.duration));
                    }
                    dy = dy.clamp(-n.tone, 131 - n.tone);
                }
                if let Some(other) = neighbor
                    && let Some(current) = part.notes.iter_mut().find(|n| n.id == other.id)
                {
                    let note = &notes[0];
                    let gap = if *edge == 1 {
                        other.position - note.end()
                    } else {
                        note.position - other.end()
                    };
                    let sign = *edge as i32;
                    let limit = (other.duration - snap.max(15)).max(0);
                    let extension = (dx * sign).min(gap.max(0) + limit);
                    dx = extension * sign;
                    let cut = if gap == 0 && m.alt {
                        extension
                    } else {
                        (extension - gap.max(0)).max(0)
                    };
                    current.duration = other.duration - cut;
                    if *edge == 1 {
                        current.position = other.position + cut;
                    }
                }
                let mut len = 0;
                for orig in notes.iter() {
                    if let Some(n) = part.notes.iter_mut().find(|n| n.id == orig.id) {
                        match *edge {
                            2 => {
                                n.duration = (((g.tick(pos.x) / snap as f32).floor() as i32 + 1)
                                    * snap
                                    - n.position)
                                    .max(snap.max(15));
                                n.tone = orig.tone + dy;
                            }
                            1 => n.duration = orig.duration + dx,
                            -1 => {
                                n.position = orig.position + dx;
                                n.duration = orig.duration - dx;
                            }
                            _ => {
                                n.position = orig.position + dx;
                                n.tone = orig.tone + dy;
                            }
                        }
                        len = n.duration;
                    }
                }
                part.notes.sort_by_key(|n| n.position);
                if *edge != 0 {
                    self.editor.last_duration = len;
                }
            }
            Gesture::Select(start, ids) => {
                let r = Rect::from_two_pos(*start, pos);
                let mut sel = ids.clone();
                for n in &part.notes {
                    if r.intersects(g.note(n)) && !sel.contains(&n.id) {
                        sel.push(n.id);
                    }
                }
                painter.rect_filled(r, 0., accent_primary().linear_multiply(0.18));
                painter.rect_stroke(
                    r,
                    0.,
                    Stroke::new(1., accent_hover()),
                    egui::StrokeKind::Inside,
                );
                self.select_notes(sel);
            }
            Gesture::Erase => {
                part.notes.retain(|n| !g.note(n).contains(pos));
                self.select_notes(vec![]);
            }
            Gesture::Point(id, index) => {
                if let Some(n) = part.notes.iter_mut().find(|n| n.id == *id) {
                    let i = *index;
                    let x = (g.ms(g.tick(pos.x)) - g.ms(n.position as f32)) as f32;
                    let mut y = (g.tone(pos.y) - n.tone as f32) * 10. - n.tuning as f32 / 10.;
                    if i >= n.pitch_curve.len() {
                        return;
                    }
                    let lo = if i > 0 {
                        n.pitch_curve[i - 1].x
                    } else {
                        f32::NEG_INFINITY
                    };
                    let hi = n.pitch_curve.get(i + 1).map_or(f32::INFINITY, |q| q.x);
                    if i + 1 == n.pitch_curve.len() {
                        y = 0.;
                    } else if m.command {
                        y = (y / 10.).round() * 10.;
                    } else if m.shift && i > 0 {
                        y = if m.alt {
                            n.pitch_curve[i + 1].y
                        } else {
                            n.pitch_curve[i - 1].y
                        };
                    }
                    n.pitch_curve[i].x = x.max(lo).min(hi);
                    n.pitch_curve[i].y = y;
                }
            }
            Gesture::Pitch { tool, from, erase } => {
                let end = g.pitch(pos);
                draw_pitch(
                    part,
                    PitchShape::new(*tool),
                    *from,
                    end,
                    g.axis,
                    *erase,
                    overwrite,
                );
                *from = end;
            }
            Gesture::Vibrato(drag) => drag.update(part, g, pos, painter),
        }
        self.editor.drag = Some(drag);
    }
}
