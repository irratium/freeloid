use super::*;
use crate::tr;

impl AudioEngine {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        self.playing.store(false, Ordering::Relaxed);
        if let Some(cancel) = self.utau_render_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.stream = None;
        self.live_voices = None;
        self.live_phrase_ids = None;
        self.render_barriers.clear();
        self.waiting_for_render.store(false, Ordering::Relaxed);
        self.preview_playing.store(false, Ordering::Relaxed);
        self.preview_stream = None;
        if let Some(state) = self.preview_state.take()
            && let Ok(mut state) = state.lock()
        {
            state.clear();
        }
    }

    pub fn position(&self) -> f32 {
        self.axis
            .tick(self.frame.load(Ordering::Relaxed) as f64 * 1000. / self.rate as f64)
            as f32
    }

    pub fn is_waiting_for_render(&self) -> bool {
        self.waiting_for_render.load(Ordering::Relaxed)
    }

    pub fn take_render_error(&self) -> Option<String> {
        self.render_error.lock().ok()?.take()
    }

    /// Releases playback barriers when the render worker is done or gone.
    pub fn release_render_barriers(&self) {
        for barrier in &self.render_barriers {
            barrier.ready.store(true, Ordering::Release);
        }
    }

    pub fn seek(&self, tick: f32) {
        let frame = (self.axis.ms(tick as f64) * self.rate as f64 / 1000.0)
            .round()
            .max(0.0) as u64;
        self.seek_request.store(frame, Ordering::Release);
    }

    pub fn queue_synthv_phrase(&self, phrase: SynthVRenderedPhrase) {
        let Some(queue) = &self.live_voices else {
            return;
        };
        let Some(phrase_ids) = &self.live_phrase_ids else {
            return;
        };
        let Some(barrier) = self.render_barriers.iter().find(|barrier| {
            barrier.phrase_id == phrase.phrase_id
                && barrier.track_index == phrase.track_index
                && barrier.start_tick == phrase.start_tick
        }) else {
            return;
        };
        let Ok(mut phrase_ids) = phrase_ids.lock() else {
            return;
        };
        if !accept_synthv_phrase_id(&mut phrase_ids, phrase.phrase_id) {
            return;
        }
        let ratio = phrase.sample_rate as f64 / self.rate as f64;
        let (start_frame, sample_offset) = if let Some(start_seconds) = phrase.start_seconds {
            (
                (start_seconds * self.rate as f64).round().max(0.0) as u64,
                0,
            )
        } else {
            let origin = freeloid_engine_synthv::phrase_audio_origin(
                self.axis.ms(phrase.start_tick as f64),
                self.rate,
                phrase.sample_rate,
            );
            (origin.output_start_frame, origin.source_offset_frames)
        };
        let sample_offset = sample_offset.min(phrase.samples.len());
        let samples: Arc<[[f32; 2]]> = Arc::from(&phrase.samples[sample_offset..]);
        let end_frame = start_frame.saturating_add((samples.len() as f64 / ratio).round() as u64);
        let audio = AudioClip {
            samples,
            sample_rate: phrase.sample_rate,
            fade_in_frames: 0,
            fade_out_frames: 0,
        };
        let track_mix = self.track_mix.get(phrase.track_index).cloned();
        let pan = phrase.pan.clamp(-1., 1.);
        let voice = Voice {
            synthv_phrase_id: Some(phrase.phrase_id),
            start_frame,
            end_frame,
            frequency: 0.,
            phase: 0.,
            table: None,
            sample: None,
            audio: Some(audio),
            fade_in_frames: 0,
            fade_out_frames: 0,
            envelope: Vec::new(),
            sample_rate_ratio: ratio,
            volume: phrase.volume.max(0.),
            left_gain: (1. - pan).min(1.),
            right_gain: (1. + pan).min(1.),
            pitch_curve: Vec::new(),
            dynamics: Vec::new(),
            region: 0..0,
            note_modulations: Vec::new(),
            note_start_offset: 0,
            track_mix,
        };
        let ready = Some(Arc::clone(&barrier.ready));
        if let Ok(mut queue) = queue.lock() {
            queue.push(QueuedVoice { voice, ready });
        }
    }

    pub fn update_track_mix(&self, project: &Project) {
        let has_solo = project.tracks.iter().any(|track| track.solo);
        for (track, mix) in project.tracks.iter().zip(&self.track_mix) {
            mix.audible.store(
                track_audible(track.mute, track.solo, has_solo),
                Ordering::Relaxed,
            );
            mix.volume
                .store(track.volume.max(0.).to_bits(), Ordering::Relaxed);
            mix.pan
                .store(track.pan.clamp(-1., 1.).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn play(&mut self, project: &Project, start: f32) -> Result<PreviewReport, String> {
        self.stop();
        // Each stream owns its playing flag so a callback from a stopped
        // stream can never stop the new playback or race with it.
        self.playing = Arc::new(AtomicBool::new(false));
        if let Ok(mut error) = self.render_error.lock() {
            *error = None;
        }
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| {
            tr!(
                "audio.no_output_device",
                "No audio output device is available"
            )
        })?;
        let supported = device
            .default_output_config()
            .map_err(|error| error.to_string())?;
        let sample_format = supported.sample_format();
        let config = supported.config();
        let channels = usize::from(config.channels).max(1);
        let sample_rate = config.sample_rate.0;
        let has_solo = project.tracks.iter().any(|track| track.solo);
        self.track_mix = project
            .tracks
            .iter()
            .map(|track| TrackMix::new(track, has_solo))
            .collect();
        let utau_barriers = utau_render_barriers(project, sample_rate);
        let (mut voices, mut end_frame, report) = prepare_voices_with_mix(
            project,
            sample_rate,
            &self.track_mix,
            false,
            false,
            &mut || {},
        )?;
        self.axis = project.axis();
        self.rate = sample_rate;
        self.render_barriers = native_render_barriers(project, sample_rate);
        self.render_barriers.extend(utau_barriers);
        self.render_barriers
            .sort_by_key(|barrier| barrier.start_frame);
        for barrier in &mut self.render_barriers {
            barrier.track_mix = self.track_mix.get(barrier.track_index).cloned();
            end_frame = end_frame.max(barrier.end_frame);
        }
        let cached_phrase_ids = voices
            .iter()
            .filter_map(|voice| voice.synthv_phrase_id)
            .collect::<HashSet<_>>();
        for barrier in &mut self.render_barriers {
            barrier.track_mix = self.track_mix.get(barrier.track_index).cloned();
            barrier.ready.store(
                cached_phrase_ids.contains(&barrier.phrase_id),
                Ordering::Release,
            );
        }
        self.waiting_for_render.store(false, Ordering::Relaxed);
        let first = (self.axis.ms(start as f64) * sample_rate as f64 / 1000.).round() as u64;
        if first >= end_frame {
            return Err(tr!("audio.no_audio_after", "No audio after this position"));
        }
        for voice in &mut voices {
            if first > voice.start_frame && first < voice.end_frame {
                voice.seek(first - voice.start_frame, sample_rate);
            }
        }
        self.frame = Arc::new(AtomicU64::new(first));
        self.seek_request = Arc::new(AtomicU64::new(u64::MAX));
        let live_voices = Arc::new(Mutex::new(Vec::new()));
        self.live_voices = Some(Arc::clone(&live_voices));
        self.live_phrase_ids = Some(Arc::new(Mutex::new(cached_phrase_ids)));
        let render_barriers = self.render_barriers.clone();
        let waiting_for_render = Arc::clone(&self.waiting_for_render);
        let frame = self.frame.clone();
        let seek_request = Arc::clone(&self.seek_request);
        let playing = Arc::clone(&self.playing);
        let error_state = Arc::clone(&self.playing);
        let stream_result = match sample_format {
            cpal::SampleFormat::F32 => {
                let mut voices = voices;
                let live_voices = Arc::clone(&live_voices);
                let render_barriers = render_barriers.clone();
                let waiting_for_render = Arc::clone(&waiting_for_render);
                let mut active_cursor = 0;
                let mut frame_cursor = first;
                device.build_output_stream(
                    &config,
                    move |output: &mut [f32], _| {
                        apply_seek_request(
                            &mut voices,
                            &mut active_cursor,
                            &mut frame_cursor,
                            &seek_request,
                            sample_rate,
                        );
                        merge_live_voices(
                            &mut voices,
                            &live_voices,
                            &mut active_cursor,
                            frame_cursor,
                        );
                        for output_frame in output.chunks_mut(channels) {
                            if !render_frame_ready(&render_barriers, frame_cursor) {
                                waiting_for_render.store(true, Ordering::Relaxed);
                                write_frame(output_frame, [0., 0.]);
                                continue;
                            }
                            waiting_for_render.store(false, Ordering::Relaxed);
                            let samples = next_frame(
                                &mut voices,
                                &mut active_cursor,
                                frame_cursor,
                                end_frame,
                                sample_rate,
                                &playing,
                            );
                            write_frame(output_frame, samples);
                            frame_cursor = frame_cursor.saturating_add(1);
                        }
                        frame.store(frame_cursor.min(end_frame), Ordering::Relaxed);
                    },
                    move |_| {
                        error_state.store(false, Ordering::Relaxed);
                    },
                    None,
                )
            }
            cpal::SampleFormat::I16 => {
                let mut voices = voices;
                let live_voices = Arc::clone(&live_voices);
                let render_barriers = render_barriers.clone();
                let waiting_for_render = Arc::clone(&waiting_for_render);
                let mut active_cursor = 0;
                let mut frame_cursor = first;
                device.build_output_stream(
                    &config,
                    move |output: &mut [i16], _| {
                        apply_seek_request(
                            &mut voices,
                            &mut active_cursor,
                            &mut frame_cursor,
                            &seek_request,
                            sample_rate,
                        );
                        merge_live_voices(
                            &mut voices,
                            &live_voices,
                            &mut active_cursor,
                            frame_cursor,
                        );
                        for output_frame in output.chunks_mut(channels) {
                            if !render_frame_ready(&render_barriers, frame_cursor) {
                                waiting_for_render.store(true, Ordering::Relaxed);
                                output_frame.fill(0);
                                continue;
                            }
                            waiting_for_render.store(false, Ordering::Relaxed);
                            let samples = next_frame(
                                &mut voices,
                                &mut active_cursor,
                                frame_cursor,
                                end_frame,
                                sample_rate,
                                &playing,
                            );
                            for (channel, destination) in output_frame.iter_mut().enumerate() {
                                let value = channel_sample(samples, channel).clamp(-1.0, 1.0);
                                *destination = (value * i16::MAX as f32) as i16;
                            }
                            frame_cursor = frame_cursor.saturating_add(1);
                        }
                        frame.store(frame_cursor.min(end_frame), Ordering::Relaxed);
                    },
                    move |_| {
                        error_state.store(false, Ordering::Relaxed);
                    },
                    None,
                )
            }
            cpal::SampleFormat::U16 => {
                let mut voices = voices;
                let live_voices = Arc::clone(&live_voices);
                let render_barriers = render_barriers.clone();
                let waiting_for_render = Arc::clone(&waiting_for_render);
                let mut active_cursor = 0;
                let mut frame_cursor = first;
                device.build_output_stream(
                    &config,
                    move |output: &mut [u16], _| {
                        apply_seek_request(
                            &mut voices,
                            &mut active_cursor,
                            &mut frame_cursor,
                            &seek_request,
                            sample_rate,
                        );
                        merge_live_voices(
                            &mut voices,
                            &live_voices,
                            &mut active_cursor,
                            frame_cursor,
                        );
                        for output_frame in output.chunks_mut(channels) {
                            if !render_frame_ready(&render_barriers, frame_cursor) {
                                waiting_for_render.store(true, Ordering::Relaxed);
                                output_frame.fill(u16::MAX / 2);
                                continue;
                            }
                            waiting_for_render.store(false, Ordering::Relaxed);
                            let samples = next_frame(
                                &mut voices,
                                &mut active_cursor,
                                frame_cursor,
                                end_frame,
                                sample_rate,
                                &playing,
                            );
                            for (channel, destination) in output_frame.iter_mut().enumerate() {
                                let value = channel_sample(samples, channel).clamp(-1.0, 1.0);
                                *destination = ((value * 0.5 + 0.5) * u16::MAX as f32) as u16;
                            }
                            frame_cursor = frame_cursor.saturating_add(1);
                        }
                        frame.store(frame_cursor.min(end_frame), Ordering::Relaxed);
                    },
                    move |_| {
                        error_state.store(false, Ordering::Relaxed);
                    },
                    None,
                )
            }
            other => {
                return Err(tr!(
                    "audio.unsupported_sample_format",
                    "Unsupported audio sample format: {sample_format}",
                    sample_format = format!("{other:?}")
                ));
            }
        };
        let stream = match stream_result {
            Ok(stream) => stream,
            Err(error) => {
                self.playing.store(false, Ordering::Relaxed);
                return Err(error.to_string());
            }
        };
        let utau_project = project.clone();
        let utau_mix = self.track_mix.clone();
        let utau_live = self.live_voices.as_ref().cloned();
        let utau_barriers = self
            .render_barriers
            .iter()
            .filter(|barrier| {
                utau_project
                    .tracks
                    .get(barrier.track_index)
                    .is_some_and(|track| {
                        crate::engine::backend(&track.engine_id) == Ok(crate::engine::Backend::Utau)
                    })
            })
            .cloned()
            .collect::<Vec<_>>();
        let render_error = Arc::clone(&self.render_error);
        let utau_cancel = Arc::new(AtomicBool::new(false));
        self.utau_render_cancel = Some(Arc::clone(&utau_cancel));
        let render_frame = self.frame.load(Ordering::Relaxed);
        crate::platform::spawn_worker("utau-live-render", move || {
            let Some(live) = utau_live else { return };
            render_utau_live(
                &utau_project,
                sample_rate,
                &utau_mix,
                &live,
                &utau_barriers,
                &utau_cancel,
                render_frame,
                &render_error,
            );
        });
        self.playing.store(true, Ordering::Relaxed);
        if let Err(error) = stream.play() {
            self.playing.store(false, Ordering::Relaxed);
            if let Some(cancel) = self.utau_render_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            return Err(error.to_string());
        }
        self.stream = Some(stream);
        Ok(report)
    }

    pub fn play_keyboard_tone(
        &mut self,
        tone: i32,
        reference: Option<(i32, Arc<KeyboardReference>)>,
    ) -> Result<(), String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| {
            tr!(
                "audio.no_output_device",
                "No audio output device is available"
            )
        })?;
        let supported = device
            .default_output_config()
            .map_err(|error| error.to_string())?;
        let sample_format = supported.sample_format();
        let config = supported.config();
        let channels = usize::from(config.channels).max(1);
        let sample_rate = config.sample_rate.0;
        let tone = tone.clamp(0, 131);
        let frequency = 440.0 * 2.0_f64.powf((tone as f64 - 69.0) / 12.0);
        let (reference_tone, sample) =
            reference.map_or((tone, None), |(base, sample)| (base, Some(sample)));
        let sample = sample.filter(|sample| !sample.samples.is_empty() && sample.sample_rate > 0);
        let region = sample
            .as_ref()
            .map_or(0..0, |sample| 0..sample.samples.len());
        let sample_rate_ratio = sample.as_ref().map_or(1.0, |sample| {
            sample.sample_rate as f64 / sample_rate as f64
                * 2.0_f64.powf((tone as f64 - reference_tone as f64) / 12.0)
        });
        let end_frame = (sample_rate as f64 * 0.72).round() as u64;
        let voice = Voice {
            synthv_phrase_id: None,
            start_frame: 0,
            end_frame,
            frequency,
            phase: 0.0,
            table: sample
                .is_none()
                .then(|| Arc::from(formant_table(frequency, "o", sample_rate))),
            sample: sample.map(|sample| {
                Arc::new(freeloid_engine_utau::VoiceSample {
                    samples: sample.samples.clone(),
                    sample_rate: sample.sample_rate,
                    source_path: PathBuf::new(),
                    offset_ms: 0.,
                    cutoff_ms: 0.,
                    consonant_ms: 0.,
                    preutter_ms: 0.,
                    overlap_ms: 0.,
                })
            }),
            audio: None,
            fade_in_frames: (sample_rate as f64 * 0.012).round() as u64,
            fade_out_frames: (sample_rate as f64 * 0.18).round() as u64,
            envelope: Vec::new(),
            sample_rate_ratio,
            volume: 0.72,
            left_gain: 0.5,
            right_gain: 0.5,
            pitch_curve: Vec::new(),
            dynamics: Vec::new(),
            region,
            note_modulations: Vec::new(),
            note_start_offset: 0,
            track_mix: None,
        };
        if self.preview_stream.is_none() {
            let state = Arc::new(Mutex::new(KeyboardPreviewState::new(Arc::clone(
                &self.preview_playing,
            ))));
            let error_state = Arc::clone(&self.preview_playing);
            let stream_result = match sample_format {
                cpal::SampleFormat::F32 => {
                    let state = Arc::clone(&state);
                    device.build_output_stream(
                        &config,
                        move |output: &mut [f32], _| {
                            let Ok(mut playback) = state.lock() else {
                                output.fill(0.0);
                                return;
                            };
                            for frame in output.chunks_mut(channels) {
                                let samples = playback.next(sample_rate);
                                write_frame(frame, samples);
                            }
                        },
                        move |_| error_state.store(false, Ordering::Relaxed),
                        None,
                    )
                }
                cpal::SampleFormat::I16 => {
                    let state = Arc::clone(&state);
                    device.build_output_stream(
                        &config,
                        move |output: &mut [i16], _| {
                            let Ok(mut playback) = state.lock() else {
                                output.fill(0);
                                return;
                            };
                            for frame in output.chunks_mut(channels) {
                                let samples = playback.next(sample_rate);
                                for (channel, destination) in frame.iter_mut().enumerate() {
                                    *destination = (channel_sample(samples, channel)
                                        .clamp(-1.0, 1.0)
                                        * i16::MAX as f32)
                                        as i16;
                                }
                            }
                        },
                        move |_| error_state.store(false, Ordering::Relaxed),
                        None,
                    )
                }
                cpal::SampleFormat::U16 => {
                    let state = Arc::clone(&state);
                    device.build_output_stream(
                        &config,
                        move |output: &mut [u16], _| {
                            let Ok(mut playback) = state.lock() else {
                                output.fill(u16::MAX / 2);
                                return;
                            };
                            for frame in output.chunks_mut(channels) {
                                let samples = playback.next(sample_rate);
                                for (channel, destination) in frame.iter_mut().enumerate() {
                                    let value = channel_sample(samples, channel).clamp(-1.0, 1.0);
                                    *destination = ((value * 0.5 + 0.5) * u16::MAX as f32) as u16;
                                }
                            }
                        },
                        move |_| error_state.store(false, Ordering::Relaxed),
                        None,
                    )
                }
                other => {
                    return Err(tr!(
                        "audio.unsupported_sample_format",
                        "Unsupported audio sample format: {sample_format}",
                        sample_format = format!("{other:?}")
                    ));
                }
            };
            let stream = stream_result.map_err(|error| error.to_string())?;
            if let Ok(mut playback) = state.lock() {
                playback.set_voice(voice, end_frame);
            }
            self.preview_playing.store(true, Ordering::Relaxed);
            stream.play().map_err(|error| error.to_string())?;
            self.preview_state = Some(state);
            self.preview_stream = Some(stream);
        } else {
            let state = self.preview_state.as_ref().ok_or_else(|| {
                tr!(
                    "audio.keyboard_state_unavailable",
                    "Keyboard preview state is unavailable"
                )
            })?;
            let mut playback = state.lock().map_err(|_| {
                tr!(
                    "audio.keyboard_state_unavailable",
                    "Keyboard preview state is unavailable"
                )
            })?;
            playback.set_voice(voice, end_frame);
            self.preview_playing.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
}
