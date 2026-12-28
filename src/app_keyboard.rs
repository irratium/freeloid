use super::*;
use crate::tr;

const KEYBOARD_PREVIEW_PREFETCH_RADIUS: i32 = 6;
const KEYBOARD_PREVIEW_CACHE_LIMIT: usize = 64;

impl FreeloidApp {
    pub(super) fn keyboard_sample_key(&self) -> Option<String> {
        let track = self.project.tracks.get(self.selected_track)?;
        let path = track.voicebank_path.as_deref()?;
        Some(format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            track.engine_id,
            path,
            track.voice_color.as_deref().unwrap_or(""),
            track
                .engine_settings
                .synthv_language
                .as_deref()
                .unwrap_or(""),
            track
                .engine_settings
                .v6_language
                .as_deref()
                .unwrap_or(""),
            track.engine_settings.v6_speaker.as_deref().unwrap_or(""),
            track.engine_settings.v7_language.as_deref().unwrap_or(""),
            track.engine_settings.v7_speaker.as_deref().unwrap_or(""),
            track.engine_settings.v7_voice_type.as_deref().unwrap_or(""),
            track.engine_settings.synthv_seed,
            track.engine_settings.synthv_pitch_seed,
        ))
    }

    fn keyboard_preview_track(&self) -> Option<Track> {
        let track = self.project.tracks.get(self.selected_track)?;
        let path = track.voicebank_path.as_deref()?;
        let descriptor = engine::find(&track.engine_id)?;
        if descriptor.keyboard_preview.is_none() {
            return None;
        }
        let voice_path = PathBuf::from(path);
        if descriptor
            .capabilities
            .keyboard_preview_requires_scanned_voicebank
            && !self.voicebanks.iter().any(|bank| bank.root == voice_path)
        {
            return None;
        }
        Some(track.clone())
    }

    fn keyboard_prefetch_tone(&self, key: &str, preferred: i32) -> Option<i32> {
        let cached = |tone: i32| {
            self.keyboard_voice_samples
                .get(key)
                .is_some_and(|samples| samples.contains_key(&tone))
        };
        let failed = |tone: i32| {
            self.keyboard_sample_failures
                .contains(&(key.to_owned(), tone))
        };
        let mut offsets = Vec::with_capacity(KEYBOARD_PREVIEW_PREFETCH_RADIUS as usize * 2 + 1);
        offsets.push(0);
        for distance in 1..=KEYBOARD_PREVIEW_PREFETCH_RADIUS {
            offsets.push(distance);
            offsets.push(-distance);
        }
        offsets.into_iter().find_map(|offset| {
            let tone = preferred.saturating_add(offset);
            (0..=127)
                .contains(&tone)
                .then_some(tone)
                .filter(|tone| !cached(*tone) && !failed(*tone))
        })
    }

    fn cache_keyboard_sample(
        &mut self,
        key: String,
        tone: i32,
        sample: Arc<audio::KeyboardReference>,
    ) {
        let is_new = !self
            .keyboard_voice_samples
            .get(&key)
            .is_some_and(|samples| samples.contains_key(&tone));
        self.keyboard_voice_samples
            .entry(key.clone())
            .or_default()
            .insert(tone, sample);
        if is_new {
            self.keyboard_sample_order.push_back((key, tone));
        }
        while self.keyboard_sample_order.len() > KEYBOARD_PREVIEW_CACHE_LIMIT {
            let Some((old_key, old_tone)) = self.keyboard_sample_order.pop_front() else {
                break;
            };
            if let Some(samples) = self.keyboard_voice_samples.get_mut(&old_key) {
                samples.remove(&old_tone);
                if samples.is_empty() {
                    self.keyboard_voice_samples.remove(&old_key);
                }
            }
        }
    }

    pub(super) fn ensure_keyboard_sample(&mut self) {
        if self.keyboard_sample_request.is_some() {
            return;
        }
        let Some(key) = self.keyboard_sample_key() else {
            return;
        };
        let Some(preview_track) = self.keyboard_preview_track() else {
            return;
        };
        let preferred = self
            .keyboard_requested_tone
            .unwrap_or_else(|| (self.pitch_scroll - 6.).round() as i32)
            .clamp(0, 127);
        let requested = self.keyboard_requested_tone.map(|tone| tone.clamp(0, 127));
        let cached = |tone: i32| {
            self.keyboard_voice_samples
                .get(&key)
                .is_some_and(|samples| samples.contains_key(&tone))
        };
        let failed = |tone: i32| self.keyboard_sample_failures.contains(&(key.clone(), tone));
        let tone = requested
            .filter(|tone| !cached(*tone) && !failed(*tone))
            .or_else(|| {
                if self.keyboard_preview_tone.is_some() {
                    None
                } else {
                    self.keyboard_prefetch_tone(&key, preferred)
                }
            });
        let Some(tone) = tone else {
            return;
        };
        if failed(tone) {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let request_key = key.clone();
        crate::platform::spawn_worker("keyboard-preview", move || {
            let result = audio::render_keyboard_reference(&preview_track, tone).map(Arc::new);
            let _ = sender.send(result);
        });
        self.keyboard_sample_request = Some((request_key, tone, receiver));
    }

    pub(super) fn poll_keyboard_sample(&mut self, ctx: &egui::Context) {
        let Some((key, tone, receiver)) = self.keyboard_sample_request.take() else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(sample)) => {
                self.cache_keyboard_sample(key, tone, Arc::clone(&sample));
                if self.keyboard_preview_tone == Some(tone)
                    && ctx.input(|input| input.pointer.primary_down())
                    && let Err(error) = self.audio.play_keyboard_tone(tone, Some((tone, sample)))
                {
                    self.status = error;
                }
                ctx.request_repaint();
            }
            Ok(Err(error)) => {
                self.keyboard_sample_failures.insert((key, tone));
                self.status = tr!(
                    "keyboard.preview_status",
                    "Keyboard voice preview: {error}",
                    error = error
                );
            }
            Err(TryRecvError::Empty) => {
                self.keyboard_sample_request = Some((key, tone, receiver));
                ctx.request_repaint_after(std::time::Duration::from_millis(20));
            }
            Err(TryRecvError::Disconnected) => {
                self.keyboard_sample_failures.insert((key, tone));
                self.status = tr!(
                    "keyboard.preview_worker_stopped",
                    "Keyboard voice preview worker stopped unexpectedly"
                );
            }
        }
    }

    pub(super) fn keyboard_voice_sample(
        &mut self,
        tone: i32,
    ) -> Option<(i32, Arc<audio::KeyboardReference>)> {
        self.keyboard_requested_tone = Some(tone);
        let tone = tone.clamp(0, 131);
        let key = self.keyboard_sample_key()?;
        self.keyboard_voice_samples
            .get(&key)?
            .get(&tone)
            .cloned()
            .map(|sample| (tone, sample))
    }
}
