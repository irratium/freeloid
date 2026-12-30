use super::*;

#[cfg(test)]
pub(super) fn prepare_voices(
    project: &Project,
    sample_rate: u32,
) -> Result<(Vec<Voice>, u64, PreviewReport), String> {
    let has_solo = project.tracks.iter().any(|track| track.solo);
    let track_mix = project
        .tracks
        .iter()
        .map(|track| TrackMix::new(track, has_solo))
        .collect::<Vec<_>>();
    prepare_voices_with_mix(project, sample_rate, &track_mix, true, true, &mut || {})
}

pub(super) fn track_audible(muted: bool, solo: bool, has_solo: bool) -> bool {
    solo || (!muted && !has_solo)
}

pub(super) fn resampler_flags(
    project: &Project,
    track: &crate::model::Track,
    note: &Note,
    group: &PhonemeGroup,
) -> Vec<(String, Option<i32>)> {
    let adapt = |descriptor: &crate::model::ExpressionDescriptor| {
        freeloid_engine_utau::resampler::ExpressionFlagInput {
            abbr: descriptor.abbr.clone(),
            type_code: descriptor.type_code,
            default_value: f64::from(descriptor.default_value),
            options: descriptor.options.clone(),
            flag: descriptor.flag.clone(),
            skip_output_if_default: descriptor.skip_output_if_default,
            is_flag: descriptor.is_flag,
            value: Some(f64::from(
                group
                    .expression(note, &descriptor.abbr)
                    .unwrap_or(descriptor.default_value),
            )),
        }
    };
    let project = project
        .expression_descriptors
        .values()
        .map(adapt)
        .collect::<Vec<_>>();
    let track = track
        .expression_descriptors
        .iter()
        .map(adapt)
        .collect::<Vec<_>>();
    freeloid_engine_utau::resampler::expression_flags(&project, &track)
        .into_iter()
        .map(|flag| (flag.name, flag.value))
        .collect()
}

pub(super) fn prepare_voices_with_mix(
    project: &Project,
    sample_rate: u32,
    track_mix: &[Arc<TrackMix>],
    render_synthv: bool,
    render_utau: bool,
    on_phrase: &mut dyn FnMut(),
) -> Result<(Vec<Voice>, u64, PreviewReport), String> {
    prepare_voices_with_selection(
        project,
        sample_rate,
        track_mix,
        render_synthv,
        render_utau,
        None,
        None,
        on_phrase,
    )
}

#[derive(Clone)]
pub(super) struct UtauPhraseSelection {
    pub track_index: usize,
    pub part_index: usize,
    pub note_range: std::ops::Range<usize>,
}

pub(super) fn prepare_utau_phrase_voices(
    project: &Project,
    track_index: usize,
    part_index: usize,
    note_range: std::ops::Range<usize>,
    sample_rate: u32,
    voicebank_cache: &freeloid_engine_utau::VoicebankCache,
) -> Result<Vec<Voice>, String> {
    let (voices, _, _) = prepare_voices_with_selection(
        project,
        sample_rate,
        &[],
        false,
        true,
        Some(voicebank_cache),
        Some(UtauPhraseSelection {
            track_index,
            part_index,
            note_range,
        }),
        &mut || {},
    )?;
    Ok(voices)
}

struct SynthVPrefetch {
    samples: Arc<[f32]>,
    start_seconds: f64,
    sample_rate: u32,
}

struct SynthVTask<'a> {
    track_index: usize,
    part_index: usize,
    project: &'a Project,
    track: &'a crate::model::Track,
    part: &'a crate::model::VoicePart,
    engine: Result<Arc<freeloid_engine_synthv::SynthEngine>, String>,
    options: freeloid_engine_synthv::RenderOptions,
}

fn prefetch_synthv_parts(
    project: &Project,
) -> Result<HashMap<(usize, usize), Result<SynthVPrefetch, String>>, String> {
    let mut engines: HashMap<&str, Result<Arc<freeloid_engine_synthv::SynthEngine>, String>> =
        HashMap::new();
    let mut tasks = Vec::new();
    for (track_index, track) in project.tracks.iter().enumerate() {
        if crate::engine::backend(&track.engine_id)? != crate::engine::Backend::SynthV {
            continue;
        }
        let Some(path) = track.voicebank_path.as_deref() else {
            continue;
        };
        let non_empty_parts: Vec<(usize, &crate::model::VoicePart)> = track
            .voice_parts
            .iter()
            .enumerate()
            .filter(|(_, part)| !part.notes.is_empty())
            .collect();
        if non_empty_parts.is_empty() {
            continue;
        }
        let engine = engines
            .entry(path)
            .or_insert_with(|| load_synthv_engine(Path::new(path)))
            .clone();
        let options = synthv_render_options(track);
        for (part_index, part) in non_empty_parts {
            tasks.push(SynthVTask {
                track_index,
                part_index,
                project,
                track,
                part,
                engine: engine.clone(),
                options: options.clone(),
            });
        }
    }
    if tasks.is_empty() {
        return Ok(HashMap::new());
    }
    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .clamp(1, 8)
        .min(tasks.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let merged = std::thread::scope(
        |scope| -> Result<Vec<(usize, Result<SynthVPrefetch, String>)>, String> {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let tasks = &tasks;
                    let next = &next;
                    scope.spawn(move || {
                        let mut output = Vec::new();
                        loop {
                            let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(task) = tasks.get(index) else {
                                break;
                            };
                            let result = (|| -> Result<SynthVPrefetch, String> {
                                let engine = task.engine.as_ref().map_err(Clone::clone)?;
                                let prepared = synthv_prepare_part(
                                    engine,
                                    task.project,
                                    task.track,
                                    task.part,
                                )?;
                                let rendered = engine
                                    .render_prepared(&prepared, &task.options)
                                    .map_err(|error| format!("{error:#}"))?;
                                Ok(SynthVPrefetch {
                                    samples: rendered.samples,
                                    start_seconds: rendered.start_seconds,
                                    sample_rate: rendered.sample_rate,
                                })
                            })();
                            output.push((index, result));
                        }
                        output
                    })
                })
                .collect();
            let mut merged = Vec::new();
            for handle in handles {
                merged.extend(
                    handle
                        .join()
                        .map_err(|_| "SynthV track renderer panicked".to_owned())?,
                );
            }
            Ok(merged)
        },
    )?;
    let mut results = HashMap::new();
    for (index, result) in merged {
        let task = &tasks[index];
        results.insert((task.track_index, task.part_index), result);
    }
    Ok(results)
}

fn prepare_voices_with_selection(
    project: &Project,
    sample_rate: u32,
    track_mix: &[Arc<TrackMix>],
    render_synthv: bool,
    render_utau: bool,
    utau_cache: Option<&freeloid_engine_utau::VoicebankCache>,
    selection: Option<UtauPhraseSelection>,
    on_phrase: &mut dyn FnMut(),
) -> Result<(Vec<Voice>, u64, PreviewReport), String> {
    let axis = project.axis();
    let mut voices = Vec::new();
    let mut voicebanks: HashMap<PathBuf, Result<Arc<freeloid_engine_utau::Voicebank>, String>> =
        HashMap::new();
    let mut frq_cache: HashMap<
        PathBuf,
        Option<freeloid_engine_utau::worldline::SourcePitchAnalysis>,
    > = HashMap::new();
    let mut end_frame = 0_u64;
    if selection.is_none() && (!render_synthv || !render_utau) {
        end_frame = native_render_barriers(project, sample_rate)
            .into_iter()
            .chain(utau_render_barriers(project, sample_rate))
            .map(|barrier| barrier.end_frame)
            .max()
            .unwrap_or(0);
    }
    let mut report = PreviewReport::default();
    let mut prefetched_synthv = if render_synthv && selection.is_none() {
        prefetch_synthv_parts(project)?
    } else {
        HashMap::new()
    };
    for (track_index, track) in project.tracks.iter().enumerate() {
        if selection
            .as_ref()
            .is_some_and(|selection| selection.track_index != track_index)
        {
            continue;
        }
        let track_mix = track_mix.get(track_index).cloned();
        let audio_parts: &[AudioPart] = if selection.is_some() {
            &[]
        } else {
            &track.audio_parts
        };
        for clip in audio_parts {
            let Some(audio) = load_audio_clip(clip, sample_rate, &axis)? else {
                continue;
            };
            let start_frame = axis.frame(clip.position, sample_rate);
            let clip_end_frame = axis.frame(clip.end(), sample_rate);
            if clip_end_frame <= start_frame {
                continue;
            }
            end_frame = end_frame.max(clip_end_frame);
            let pan = track.pan.clamp(-1., 1.);
            let (left_gain, right_gain) = pan_gains(pan);
            voices.push(Voice {
                synthv_phrase_id: None,
                start_frame,
                end_frame: clip_end_frame,
                frequency: 0.,
                phase: 0.,
                table: None,
                sample: None,
                sample_rate_ratio: audio.sample_rate as f64 / sample_rate as f64,
                audio: Some(audio),
                fade_in_frames: 0,
                fade_out_frames: 0,
                envelope: Vec::new(),
                volume: track.volume.max(0.),
                left_gain,
                right_gain,
                pitch_curve: Vec::new(),
                dynamics: Vec::new(),
                region: 0..0,
                note_modulations: Vec::new(),
                note_start_offset: 0,
                track_mix: track_mix.clone(),
            });
        }
        if !track.voice_parts.iter().any(|part| !part.notes.is_empty()) {
            continue;
        }
        match crate::engine::backend(&track.engine_id)? {
            crate::engine::Backend::Utau => {
                if !render_utau {
                    continue;
                }
            }
            crate::engine::Backend::SynthV => {
                if selection.is_some() {
                    continue;
                }
                let Some(path) = track.voicebank_path.as_deref() else {
                    continue;
                };
                let model_path = PathBuf::from(path);
                let engine = if render_synthv {
                    None
                } else {
                    Some(load_synthv_engine(&model_path)?)
                };
                let options = synthv_render_options(track);
                for (part_index, part) in track.voice_parts.iter().enumerate() {
                    if part.notes.is_empty() {
                        continue;
                    }
                    let (samples, start_seconds, rendered_sample_rate) = if render_synthv {
                        let rendered = prefetched_synthv
                            .remove(&(track_index, part_index))
                            .ok_or_else(|| "missing prefetched SynthV part".to_owned())??;
                        (
                            rendered.samples,
                            rendered.start_seconds,
                            rendered.sample_rate,
                        )
                    } else {
                        let engine = engine
                            .as_ref()
                            .ok_or_else(|| "missing SynthV engine".to_owned())?;
                        let prepared = synthv_prepare_part(engine, project, track, part)?;
                        let Some(rendered) = engine
                            .cached_prepared(&prepared, &options)
                            .map_err(|error| format!("{error:#}"))?
                        else {
                            continue;
                        };
                        (
                            rendered.samples,
                            rendered.start_seconds,
                            rendered.sample_rate,
                        )
                    };
                    let slices = synthv_phrase_slices(
                        part,
                        &axis,
                        start_seconds,
                        rendered_sample_rate,
                        samples.len(),
                    );
                    let ratio = rendered_sample_rate as f64 / sample_rate as f64;
                    for slice in slices {
                        let samples = samples[slice.range.clone()].to_vec();
                        let start_frame =
                            (slice.start_seconds * sample_rate as f64).round().max(0.0) as u64;
                        let duration_frames = (samples.len() as f64 / ratio).round() as u64;
                        let voice_end_frame = start_frame.saturating_add(duration_frames);
                        if voice_end_frame > start_frame {
                            end_frame = end_frame.max(voice_end_frame);
                            let audio = AudioClip {
                                samples: samples
                                    .iter()
                                    .copied()
                                    .map(|sample| [sample, sample])
                                    .collect::<Vec<_>>()
                                    .into(),
                                sample_rate: rendered_sample_rate,
                                fade_in_frames: 0,
                                fade_out_frames: 0,
                            };
                            let pan = track.pan.clamp(-1., 1.);
                            voices.push(Voice {
                                synthv_phrase_id: Some(slice.phrase_id),
                                start_frame,
                                end_frame: voice_end_frame,
                                frequency: 0.,
                                phase: 0.,
                                table: None,
                                sample: None,
                                audio: Some(audio),
                                fade_in_frames: 0,
                                fade_out_frames: 0,
                                envelope: Vec::new(),
                                sample_rate_ratio: ratio,
                                volume: track.volume.max(0.),
                                left_gain: (1. - pan).min(1.),
                                right_gain: (1. + pan).min(1.),
                                pitch_curve: Vec::new(),
                                dynamics: Vec::new(),
                                region: 0..0,
                                note_modulations: Vec::new(),
                                note_start_offset: 0,
                                track_mix: track_mix.clone(),
                            });
                        }
                        on_phrase();
                    }
                }
                continue;
            }
            crate::engine::Backend::V4 => {
                if selection.is_some() {
                    continue;
                }
                let Some(path) = track.voicebank_path.as_deref() else {
                    continue;
                };
                let model_path = PathBuf::from(path);
                let engine = load_v4_engine(&model_path)?;
                let language = track.engine_settings.v4_language.as_deref();
                let tick_map =
                    v4_tick_map(project, track.engine_settings.v4_resolution.unwrap_or(480));
                let part = v4_merged_part(track);
                if part.notes.is_empty() {
                    continue;
                }
                let prepared =
                    v4_prepare_phrase(&engine, &tick_map, &part, &part.notes, &[], language)?;
                let samples = if render_synthv {
                    engine
                        .render_prepared_phrase_cached(&prepared)
                        .map_err(|error| format!("{error:#}"))?
                        .samples
                } else if let Some(samples) = engine
                    .cached_prepared_phrase(&prepared)
                    .map_err(|error| format!("{error:#}"))?
                {
                    samples
                } else {
                    continue;
                };
                let engine_rate = engine.sample_rate();
                let ratio = engine_rate as f64 / sample_rate as f64;
                let full_duration_frames = (samples.len() as f64 / ratio).round() as u64;
                let boundaries = v4_phrase_boundaries(&part, &tick_map, engine_rate);
                let slices = v4_slice_pcm(
                    &samples,
                    &boundaries,
                    engine_rate,
                    sample_rate,
                    full_duration_frames,
                );
                let pan = track.pan.clamp(-1., 1.);
                for slice in slices {
                    if slice.end_frame > slice.start_frame {
                        end_frame = end_frame.max(slice.end_frame);
                        let audio = AudioClip {
                            samples: slice.samples,
                            sample_rate,
                            fade_in_frames: 0,
                            fade_out_frames: 0,
                        };
                        voices.push(Voice {
                            synthv_phrase_id: Some(slice.phrase_id),
                            start_frame: slice.start_frame,
                            end_frame: slice.end_frame,
                            frequency: 0.,
                            phase: 0.,
                            table: None,
                            sample: None,
                            audio: Some(audio),
                            fade_in_frames: 0,
                            fade_out_frames: 0,
                            envelope: Vec::new(),
                            sample_rate_ratio: 1.0,
                            volume: track.volume.max(0.),
                            left_gain: (1. - pan).min(1.),
                            right_gain: (1. + pan).min(1.),
                            pitch_curve: Vec::new(),
                            dynamics: Vec::new(),
                            region: 0..0,
                            note_modulations: Vec::new(),
                            note_start_offset: 0,
                            track_mix: track_mix.clone(),
                        });
                    }
                    on_phrase();
                }
                continue;
            }
            crate::engine::Backend::V6 => {
                if selection.is_some() {
                    continue;
                }
                let Some(path) = track.voicebank_path.as_deref() else {
                    continue;
                };
                let model_path = PathBuf::from(path);
                let engine = load_v6_engine(&model_path, v6_track_speaker(track))?;
                let language = track.engine_settings.v6_language.as_deref();
                for part in &track.voice_parts {
                    for range in v6_phrase_ranges(&part.notes, part.position, &axis) {
                        let phrase_notes = &part.notes[range.clone()];
                        let prepared = v6_prepare_phrase(
                            &engine,
                            phrase_notes,
                            &part.notes[..range.start],
                            part.position,
                            &axis,
                            language,
                        )?;
                        let request = prepared.notes;
                        let samples = if render_synthv {
                            engine
                                .render_phrase_cached(&request)
                                .map_err(|error| format!("{error:#}"))?
                                .samples
                        } else if let Some(samples) = engine
                            .cached_phrase(&request)
                            .map_err(|error| format!("{error:#}"))?
                        {
                            samples
                        } else {
                            continue;
                        };
                        let ratio = engine.sample_rate() as f64 / sample_rate as f64;
                        let start_tick = part.position.saturating_add(phrase_notes[0].position);
                        let origin = freeloid_engine_v6::phrase_audio_origin(
                            axis.ms(start_tick as f64),
                            sample_rate,
                            engine.sample_rate(),
                        );
                        let start_frame = origin.output_start_frame;
                        let sample_offset = origin.source_offset_frames;
                        let samples = &samples[sample_offset.min(samples.len())..];
                        let duration_frames = (samples.len() as f64 / ratio).round() as u64;
                        let voice_end_frame = start_frame.saturating_add(duration_frames);
                        if voice_end_frame > start_frame {
                            end_frame = end_frame.max(voice_end_frame);
                            let audio = AudioClip {
                                samples: samples
                                    .iter()
                                    .copied()
                                    .map(|sample| [sample, sample])
                                    .collect::<Vec<_>>()
                                    .into(),
                                sample_rate: engine.sample_rate(),
                                fade_in_frames: 0,
                                fade_out_frames: 0,
                            };
                            let pan = track.pan.clamp(-1., 1.);
                            voices.push(Voice {
                                synthv_phrase_id: Some(phrase_notes[0].id),
                                start_frame,
                                end_frame: voice_end_frame,
                                frequency: 0.,
                                phase: 0.,
                                table: None,
                                sample: None,
                                audio: Some(audio),
                                fade_in_frames: 0,
                                fade_out_frames: 0,
                                envelope: Vec::new(),
                                sample_rate_ratio: ratio,
                                volume: track.volume.max(0.),
                                left_gain: (1. - pan).min(1.),
                                right_gain: (1. + pan).min(1.),
                                pitch_curve: Vec::new(),
                                dynamics: Vec::new(),
                                region: 0..0,
                                note_modulations: Vec::new(),
                                note_start_offset: 0,
                                track_mix: track_mix.clone(),
                            });
                        }
                        on_phrase();
                    }
                }
                continue;
            }
            crate::engine::Backend::V7 => {
                if selection.is_some() {
                    continue;
                }
                let Some(path) = track.voicebank_path.as_deref() else {
                    continue;
                };
                let model_path = PathBuf::from(path);
                let engine = load_v7_engine(
                    &model_path,
                    v7_track_speaker(track),
                    v7_track_voice_type(track),
                )?;
                let language = track.engine_settings.v7_language.as_deref();
                for part in &track.voice_parts {
                    for range in v7_phrase_ranges(&part.notes, part.position, &axis) {
                        let phrase_notes = &part.notes[range.clone()];
                        let prepared = v7_prepare_phrase(
                            &engine,
                            phrase_notes,
                            &part.notes[..range.start],
                            part.position,
                            &axis,
                            language,
                        )?;
                        let request = prepared.notes;
                        let samples = if render_synthv {
                            engine
                                .render_phrase_cached(&request)
                                .map_err(|error| format!("{error:#}"))?
                                .samples
                        } else if let Some(samples) = engine
                            .cached_phrase(&request)
                            .map_err(|error| format!("{error:#}"))?
                        {
                            samples
                        } else {
                            continue;
                        };
                        let ratio = engine.sample_rate() as f64 / sample_rate as f64;
                        let start_tick = part.position.saturating_add(phrase_notes[0].position);
                        let origin = freeloid_engine_v7::phrase_audio_origin(
                            axis.ms(start_tick as f64),
                            sample_rate,
                            engine.sample_rate(),
                        );
                        let start_frame = origin.output_start_frame;
                        let sample_offset = origin.source_offset_frames;
                        let samples = &samples[sample_offset.min(samples.len())..];
                        let duration_frames = (samples.len() as f64 / ratio).round() as u64;
                        let voice_end_frame = start_frame.saturating_add(duration_frames);
                        if voice_end_frame > start_frame {
                            end_frame = end_frame.max(voice_end_frame);
                            let audio = AudioClip {
                                samples: samples
                                    .iter()
                                    .copied()
                                    .map(|sample| [sample, sample])
                                    .collect::<Vec<_>>()
                                    .into(),
                                sample_rate: engine.sample_rate(),
                                fade_in_frames: 0,
                                fade_out_frames: 0,
                            };
                            let pan = track.pan.clamp(-1., 1.);
                            voices.push(Voice {
                                synthv_phrase_id: Some(phrase_notes[0].id),
                                start_frame,
                                end_frame: voice_end_frame,
                                frequency: 0.,
                                phase: 0.,
                                table: None,
                                sample: None,
                                audio: Some(audio),
                                fade_in_frames: 0,
                                fade_out_frames: 0,
                                envelope: Vec::new(),
                                sample_rate_ratio: ratio,
                                volume: track.volume.max(0.),
                                left_gain: (1. - pan).min(1.),
                                right_gain: (1. + pan).min(1.),
                                pitch_curve: Vec::new(),
                                dynamics: Vec::new(),
                                region: 0..0,
                                note_modulations: Vec::new(),
                                note_start_offset: 0,
                                track_mix: track_mix.clone(),
                            });
                        }
                        on_phrase();
                    }
                }
                continue;
            }
        }
        let bank_result = track.voicebank_path.as_ref().map(|root| {
            let root = PathBuf::from(root);
            voicebanks.entry(root.clone()).or_insert_with(|| {
                if let Some(cache) = utau_cache {
                    cache.load(&root)
                } else {
                    freeloid_engine_utau::load_installed_voicebank_cached(&root)
                }
            })
        });
        let bank = bank_result
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map(Arc::as_ref);
        for (part_index, part) in track.voice_parts.iter().enumerate() {
            let part_notes: &[Note] = match &selection {
                Some(selection) if selection.part_index == part_index => part
                    .notes
                    .get(selection.note_range.clone())
                    .ok_or_else(|| "UTAU phrase note range is out of bounds".to_owned())?,
                Some(_) => continue,
                None => part.notes.as_slice(),
            };
            let mut groups = track.phonemes_for_notes(
                part,
                part_notes,
                bank,
                &axis,
                &project.expression_descriptors,
            );
            let timings = phone_timings_for_notes(
                part,
                part_notes,
                &groups,
                bank,
                track.voice_color.as_deref(),
                &axis,
            );
            apply_expression_graph_phonemes(
                project,
                track,
                part,
                part_notes,
                &axis,
                &timings,
                &mut groups,
            );
            let phone_phrase_batches = freeloid_engine_utau::worldline::phone_phrase_batches(
                &timings
                    .iter()
                    .map(|timing| freeloid_engine_utau::worldline::PhraseTiming {
                        start_ms: timing.start_ms,
                        end_ms: timing.start_ms + timing.duration_ms,
                    })
                    .collect::<Vec<_>>(),
                0.001,
            );
            let mut phase_pitch_start_tick = 0;
            let mut phase_pitches = Vec::new();
            let mut phase_graph_curves = BTreeMap::<String, Vec<f32>>::new();
            let mut next_phrase_range = 0;
            let mut phrase_origin_ms = 0.;
            let mut pitch_runs = Vec::<(i32, Vec<f32>)>::new();
            let mut worldline_segments = Vec::new();
            let mut phrase_batches = Vec::new();
            for (group_index, (group, timing)) in groups.iter().zip(&timings).enumerate() {
                if phone_phrase_batches
                    .get(next_phrase_range)
                    .is_some_and(|batch| batch.start == group_index)
                {
                    if next_phrase_range > 0 {
                        if !phase_pitches.is_empty() {
                            pitch_runs
                                .push((phase_pitch_start_tick, std::mem::take(&mut phase_pitches)));
                        }
                        phrase_batches.push((
                            std::mem::take(&mut worldline_segments),
                            std::mem::take(&mut pitch_runs),
                            std::mem::take(&mut phase_graph_curves),
                            phrase_origin_ms,
                            phase_pitch_start_tick,
                        ));
                    }
                    phrase_origin_ms = timing.start_ms - timing.preutter_ms;
                    let phrase_position_tick = part.position.saturating_add(timing.start_tick);
                    let phrase_position_ms = axis.ms(phrase_position_tick as f64);
                    let leading_tick = axis
                        .tick(phrase_position_ms - timing.preutter_ms)
                        .round_ties_even() as i32;
                    let leading_ticks = phrase_position_tick.saturating_sub(leading_tick).max(0);
                    phase_pitch_start_tick = phrase_position_tick.saturating_sub(leading_ticks);
                    let phrase_last_group =
                        phone_phrase_batches[next_phrase_range].lookahead_end - 1;
                    next_phrase_range += 1;
                    let graph_phrase_notes =
                        groups[group_index].notes.start..groups[phrase_last_group].notes.end;
                    let mut phrase_notes = graph_phrase_notes.clone();
                    if phrase_notes.start > 0
                        && part_notes[phrase_notes.start - 1].end()
                            == part_notes[phrase_notes.start].position
                    {
                        phrase_notes.start -= 1;
                    }
                    if phrase_notes.end < part_notes.len()
                        && part_notes[phrase_notes.end - 1].end()
                            == part_notes[phrase_notes.end].position
                    {
                        phrase_notes.end += 1;
                    }
                    let mut phase_curve = part_phase_pitch_curve(
                        part,
                        part_notes,
                        &axis,
                        phase_pitch_start_tick,
                        phrase_notes,
                    );
                    // Build the complete phrase pitch array, including every phone's MOD+
                    // contribution, before sampling any segment phases from it.
                    for modp_index in group_index..=phrase_last_group {
                        let modp_group = &groups[modp_index];
                        let modp_timing = &timings[modp_index];
                        let modp_note = &part_notes[modp_group.notes.start];
                        let modp = modp_group.expression(modp_note, "modp").unwrap_or(0.);
                        if modp == 0. {
                            continue;
                        }
                        if track.voicebank_path.is_none() {
                            continue;
                        }
                        let color = modp_group
                            .expression(modp_note, "clr")
                            .and_then(|index| {
                                bank_result
                                    .as_ref()?
                                    .as_ref()
                                    .ok()?
                                    .info
                                    .voice_colors
                                    .get(index as usize)
                                    .cloned()
                            })
                            .or_else(|| track.voice_color.clone())
                            .unwrap_or_default();
                        let bank =
                            match bank_result.as_ref().and_then(|result| result.as_ref().ok()) {
                                Some(bank) => bank,
                                None => continue,
                            };
                        let sample = freeloid_engine_utau::cached_voice_sample(
                            bank,
                            &modp_group.alias,
                            modp_note.tone.saturating_add(
                                modp_group.expression(modp_note, "shft").unwrap_or(0.) as i32,
                            ),
                            &color,
                        )
                        .ok()
                        .flatten();
                        let Some(sample) = sample.as_deref() else {
                            continue;
                        };
                        let adjacent_position = |timing: &PhoneTiming| {
                            freeloid_engine_utau::worldline::ModpPhonePosition {
                                start_ms: timing.start_ms,
                                duration_ms: timing.duration_ms,
                            }
                        };
                        let modp_context = freeloid_engine_utau::worldline::modp_phone_context(
                            freeloid_engine_utau::worldline::ModpPhoneTimingInput {
                                start_ms: modp_timing.start_ms,
                                duration_ms: modp_timing.duration_ms,
                                preutter_ms: modp_timing.preutter_ms,
                                tail_intrude_ms: modp_timing.tail_intrude_ms,
                                tail_overlap_ms: modp_timing.tail_overlap_ms,
                                overlapped: modp_timing.overlapped,
                                overlap_ms: modp_timing.overlap_ms,
                                attack_delta_ms: modp_group.attack_time_delta.unwrap_or(0.) as f64,
                                release_delta_ms: modp_group.release_time_delta.unwrap_or(0.)
                                    as f64,
                            },
                            modp_index
                                .checked_sub(1)
                                .map(|index| adjacent_position(&timings[index])),
                            timings.get(modp_index + 1).map(adjacent_position),
                        );
                        let frq =
                            frq_cache
                                .entry(sample.source_path.clone())
                                .or_insert_with(|| {
                                    freeloid_engine_utau::worldline::load_source_pitch_analysis(
                                        sample,
                                    )
                                });
                        if let Some(frq) = frq {
                            freeloid_engine_utau::worldline::apply_modp_pitch(
                                &mut phase_curve.values,
                                sample,
                                frq,
                                freeloid_engine_utau::worldline::ModpPitchTiming {
                                    pitch_start_tick: phase_pitch_start_tick
                                        .saturating_sub(part.position),
                                    phone_position_tick: modp_timing.start_tick,
                                    phone_end_tick: axis
                                        .tick(modp_timing.start_ms + modp_timing.duration_ms)
                                        .round_ties_even()
                                        as i32
                                        - part.position,
                                    tempo_bpm: project.bpm_at(
                                        part.position.saturating_add(modp_timing.start_tick),
                                    ),
                                    velocity: modp_group
                                        .expression(modp_note, "vel")
                                        .unwrap_or(100.)
                                        as i32,
                                    modp,
                                    preutter_ms: modp_timing.preutter_ms,
                                    tail_intrude_ms: modp_timing.tail_intrude_ms,
                                    tail_overlap_ms: modp_timing.tail_overlap_ms,
                                    previous_adjacent: modp_context.previous_adjacent,
                                    next_adjacent: modp_context.next_adjacent,
                                    envelope_start: modp_context.envelope_start,
                                    envelope_end: modp_context.envelope_end,
                                },
                            );
                        }
                    }
                    apply_expression_graph_pitch(
                        project,
                        track,
                        part,
                        part_notes,
                        &groups,
                        &timings,
                        graph_phrase_notes,
                        &axis,
                        &mut phase_curve,
                    );
                    phase_pitches = phase_curve.values;
                    phase_graph_curves = phase_curve.driven_curves;
                }
                if !render_utau {
                    continue;
                }
                let notes = &part_notes[group.notes.clone()];
                let note = &notes[0];
                let tone_shift = group.expression(note, "shft").unwrap_or(0.) as i32;
                let note_tick = part.position.saturating_add(note.position);
                let start_tick = timing.start_tick;
                let note_frame = axis.frame(note_tick, sample_rate);
                let phoneme_frame =
                    axis.frame(part.position.saturating_add(start_tick), sample_rate);
                let output_end_ms = timing.start_ms + timing.duration_ms - timing.tail_intrude_ms
                    + timing.tail_overlap_ms;
                let note_end_frame =
                    (output_end_ms * sample_rate as f64 / 1000.).round().max(0.) as u64;
                if note_end_frame <= phoneme_frame {
                    continue;
                }
                let frequency = 440.0
                    * 2.0_f64.powf((note.tone as f64 - 69.0 + note.tuning as f64 / 100.0) / 12.0);
                let alias = &group.alias;
                let sample_result = track.voicebank_path.as_ref().map(|_| {
                    let color = group
                        .expression(note, "clr")
                        .and_then(|index| {
                            bank_result
                                .as_ref()?
                                .as_ref()
                                .ok()?
                                .info
                                .voice_colors
                                .get(index as usize)
                                .cloned()
                        })
                        .or_else(|| track.voice_color.clone())
                        .unwrap_or_default();
                    match bank_result.as_ref().unwrap().as_ref() {
                        Err(error) => Err(error.clone()),
                        Ok(bank) => freeloid_engine_utau::cached_voice_sample(
                            bank,
                            alias,
                            note.tone.saturating_add(tone_shift),
                            &color,
                        ),
                    }
                });
                let sample = sample_result
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .and_then(|sample| sample.clone());
                if let Some(sample) = &sample {
                    let velocity = group.expression(note, "vel").unwrap_or(100.) as i32;
                    freeloid_engine_utau::worldline::validate_phrase_sample(
                        sample,
                        velocity,
                        timing.preutter_ms,
                    )
                    .map_err(|error| format!("{error}: {alias}"))?;
                }
                if track.voicebank_path.is_some() {
                    if sample.is_some() {
                        report.bank_samples += 1;
                    } else {
                        report.unresolved_aliases += 1;
                        if let Some(Err(error)) = sample_result.as_ref() {
                            report.failed_samples += 1;
                            if report.sample_errors.len() < 3
                                && !report.sample_errors.contains(error)
                            {
                                report.sample_errors.push(error.clone());
                            }
                        } else if report.unresolved_lyrics.len() < 5
                            && !report.unresolved_lyrics.contains(&note.lyric)
                        {
                            report.unresolved_lyrics.push(note.lyric.clone());
                        }
                    }
                }
                // Voice parts only render recorded voicebank samples. Missing
                // aliases remain silent instead of becoming a synthesized voice.
                let table = None;
                let velocity = group.expression(note, "vel").unwrap_or(100.) as i32;
                let fade = freeloid_engine_utau::worldline::phone_fade_timing(
                    timing.overlapped,
                    timing.overlap_ms,
                    timing.tail_overlap_ms,
                    group.attack_time_delta.unwrap_or(0.) as f64,
                    group.release_time_delta.unwrap_or(0.) as f64,
                );
                let fade_in_ms = fade.fade_in_ms;
                let fade_in_frames = (fade_in_ms * sample_rate as f64 / 1000.0).round() as u64;
                let fade_out_ms = fade.fade_out_ms;
                let fade_out_frames = (fade_out_ms * sample_rate as f64 / 1000.).round() as u64;
                let p0_ms = -timing.preutter_ms;
                let p1_ms = p0_ms + fade_in_ms;
                let p2_ms = 0.0_f64.max(p1_ms);
                let p4_ms = output_end_ms - timing.start_ms;
                let p3_ms = p2_ms.max(p4_ms - fade_out_ms);
                let prepared_utau_segment = sample.as_ref().map(|sample| {
                    freeloid_engine_utau::worldline::prepare_phrase_segment(
                        freeloid_engine_utau::worldline::PhraseSegmentInput {
                            sample: Arc::clone(sample),
                            velocity,
                            volume: group.expression(note, "vol").unwrap_or(100.) as f64,
                            direct: group.expression(note, "dir").unwrap_or(0.) == 1.,
                            flags: resampler_flags(project, track, note, group),
                            start_ms: timing.start_ms,
                            phrase_origin_ms: phrase_origin_ms,
                            duration_ms: timing.duration_ms,
                            preutter_ms: timing.preutter_ms,
                            tail_intrude_ms: timing.tail_intrude_ms,
                            tail_overlap_ms: timing.tail_overlap_ms,
                            output_end_ms,
                            fade_in_ms: p1_ms - p0_ms,
                            fade_out_ms: p4_ms - p3_ms,
                        },
                    )
                });
                let skip_over_ms = prepared_utau_segment
                    .as_ref()
                    .map_or(0., |prepared| prepared.skip_over_ms);
                let segment_start_ms = timing.start_ms - timing.preutter_ms - skip_over_ms.min(0.);
                let voice_start_frame = (segment_start_ms * sample_rate as f64 / 1000.)
                    .round()
                    .max(0.) as u64;
                let phoneme_start_ms = timing.start_ms;
                let envelope_frame = |ms: f64| {
                    let absolute_frame =
                        ((phoneme_start_ms + ms) * sample_rate as f64 / 1000.).round() as u64;
                    absolute_frame.saturating_sub(voice_start_frame)
                };
                let attack = group.expression(note, "atk").unwrap_or(100.) / 100.;
                let decay = group.expression(note, "dec").unwrap_or(0.) / 100.;
                let envelope_volume = group.expression(note, "vol").unwrap_or(100.) / 100.;
                let envelope = vec![
                    (0, 0.),
                    (envelope_frame(p1_ms), attack * envelope_volume),
                    (envelope_frame(p2_ms), envelope_volume),
                    (envelope_frame(p3_ms), envelope_volume * (1. - decay)),
                    (envelope_frame(p4_ms), 0.),
                ];
                let pan = track.pan.clamp(-1., 1.);
                let mut pitch_curve = Vec::new();
                let mut dynamics = Vec::new();
                let mut note_modulations = Vec::new();
                for current in notes {
                    let current_start = part.position.saturating_add(current.position);
                    note_modulations.push(NoteModulation {
                        start: axis
                            .frame(current_start, sample_rate)
                            .saturating_sub(note_frame),
                        end: axis
                            .frame(part.position.saturating_add(current.end()), sample_rate)
                            .saturating_sub(note_frame),
                        vibrato: current.vibrato,
                    });
                    for tick in (0..current.duration)
                        .step_by(5)
                        .chain(std::iter::once(current.duration))
                    {
                        let absolute = current_start.saturating_add(tick);
                        let local = current.position.saturating_add(tick);
                        let offset = axis.frame(absolute, sample_rate).saturating_sub(note_frame);
                        pitch_curve.push((
                            offset,
                            (current.tone - note.tone) as f32 * 100.
                                + tone_shift as f32 * 100.
                                + (current.tuning - note.tuning) as f32
                                + current.pitch_cents(axis.elapsed(current_start, absolute))
                                + part.curve("pitd", local),
                        ));
                        if part.curves.contains_key("dyn") || phase_graph_curves.contains_key("dyn")
                        {
                            let dyn_gain = if let Some(driven) = phase_graph_curves.get("dyn") {
                                sample_phase_graph_curve(
                                    driven,
                                    phase_pitch_start_tick.saturating_sub(part.position),
                                    local,
                                )
                            } else {
                                let d = part.curve("dyn", local).clamp(-240., 120.);
                                if d <= -240. { 0. } else { 10f32.powf(d / 200.) }
                            };
                            dynamics.push((offset, dyn_gain));
                        }
                    }
                }
                if let Some(prepared) = prepared_utau_segment {
                    worldline_segments.push(prepared.segment);
                    continue;
                }
                let (left_gain, right_gain) = pan_gains(pan);
                voices.push(Voice {
                    synthv_phrase_id: None,
                    start_frame: voice_start_frame,
                    end_frame: note_end_frame,
                    region: 0..0,
                    dynamics,
                    frequency,
                    phase: 0.,
                    table,
                    sample_rate_ratio: 1.,
                    volume: track.volume.max(0.0),
                    left_gain,
                    right_gain,
                    pitch_curve,
                    note_modulations,
                    note_start_offset: note_frame.saturating_sub(voice_start_frame),
                    track_mix: track_mix.clone(),
                    sample,
                    audio: None,
                    fade_in_frames,
                    fade_out_frames,
                    envelope,
                });
                end_frame = end_frame.max(note_end_frame);
            }

            if !phase_pitches.is_empty() {
                pitch_runs.push((phase_pitch_start_tick, phase_pitches.clone()));
            }
            phrase_batches.push((
                worldline_segments,
                pitch_runs,
                phase_graph_curves,
                phrase_origin_ms,
                phase_pitch_start_tick,
            ));
            for (
                worldline_segments,
                pitch_runs,
                phase_graph_curves,
                utau_phrase_origin_ms,
                phase_pitch_start_tick,
            ) in phrase_batches
            {
                if !worldline_segments.is_empty() && !pitch_runs.is_empty() {
                    let phrase_frame_ms = freeloid_engine_utau::worldline::phrase_hop_duration_ms();
                    let phrase_duration_ms = worldline_segments
                        .iter()
                        .map(|segment| segment.position_ms + segment.length_ms)
                        .fold(0., f64::max);
                    let phrase_frames =
                        freeloid_engine_utau::worldline::phrase_frame_count(phrase_duration_ms);
                    let curve = |abbr: &str, default: f32| {
                        (0..phrase_frames)
                            .map(|frame| {
                                let sample_ms =
                                    utau_phrase_origin_ms + frame as f64 * phrase_frame_ms;
                                let tick = axis.tick(sample_ms).round_ties_even() as i32;
                                if let Some(values) = phase_graph_curves.get(abbr) {
                                    sample_phase_graph_curve(
                                        values,
                                        phase_pitch_start_tick.saturating_sub(part.position),
                                        tick.saturating_sub(part.position),
                                    )
                                } else if part.curves.contains_key(abbr) {
                                    part.curve(abbr, tick.saturating_sub(part.position))
                                } else {
                                    default
                                }
                            })
                            .collect::<Vec<_>>()
                    };
                    let pitch_runs = pitch_runs
                        .iter()
                        .map(|(start_tick, values)| {
                            freeloid_engine_utau::worldline::PhrasePitchRun {
                                start_tick: *start_tick,
                                values,
                            }
                        })
                        .collect::<Vec<_>>();
                    let pitch_cents = (0..phrase_frames)
                        .map(|frame| {
                            let sample_ms = utau_phrase_origin_ms + frame as f64 * phrase_frame_ms;
                            // WorldlineRenderer.SampleCurve first converts the
                            // millisecond position to UTAU's rounded integer
                            // tick position, then selects the five tick sample.
                            let sample_tick = axis.tick(sample_ms).round_ties_even();
                            freeloid_engine_utau::worldline::sample_phrase_pitch(
                                &pitch_runs,
                                sample_tick,
                            )
                            .expect("UTAU phrase pitch run must contain sampled values")
                        })
                        .collect::<Vec<_>>();
                    let gender = curve("genc", 0.);
                    let tension = curve("tenc", 0.);
                    let breathiness = curve("brec", 0.);
                    let voicing = curve("voic", 100.);
                    let prepared_curves = freeloid_engine_utau::worldline::prepare_phrase_curves(
                        freeloid_engine_utau::worldline::PhraseCurveInput {
                            pitch_cents: &pitch_cents,
                            gender: &gender,
                            tension: &tension,
                            breathiness: &breathiness,
                            voicing: &voicing,
                        },
                    );
                    let phrase_audio = freeloid_engine_utau::worldline::render_phrase_pcm(
                        &worldline_segments,
                        freeloid_engine_utau::worldline::PhraseCurves {
                            f0: &prepared_curves.f0,
                            gender: &prepared_curves.gender,
                            tension: &prepared_curves.tension,
                            breathiness: &prepared_curves.breathiness,
                            voicing: &prepared_curves.voicing,
                        },
                        phrase_duration_ms,
                        utau_phrase_origin_ms,
                    )
                    .map_err(|error| format!("Worldline phrase: {error}"))?;
                    let start_frame = (utau_phrase_origin_ms * sample_rate as f64 / 1000.)
                        .trunc()
                        .max(0.) as u64;
                    let end_frame_phrase = start_frame.saturating_add(
                        (phrase_audio.samples.len() as f64 * sample_rate as f64
                            / phrase_audio.sample_rate as f64)
                            .round() as u64,
                    );
                    let audio = AudioClip {
                        samples: phrase_audio
                            .samples
                            .into_iter()
                            .map(|value| [value, value])
                            .collect::<Vec<_>>()
                            .into(),
                        sample_rate: phrase_audio.sample_rate,
                        fade_in_frames: 0,
                        fade_out_frames: 0,
                    };
                    let (left_gain, right_gain) = pan_gains(track.pan.clamp(-1., 1.));
                    voices.push(Voice {
                        synthv_phrase_id: None,
                        start_frame,
                        end_frame: end_frame_phrase,
                        region: 0..0,
                        dynamics: Vec::new(),
                        frequency: 0.,
                        phase: 0.,
                        table: None,
                        sample_rate_ratio: phrase_audio.sample_rate as f64 / sample_rate as f64,
                        volume: track.volume.max(0.),
                        left_gain,
                        right_gain,
                        pitch_curve: Vec::new(),
                        note_modulations: Vec::new(),
                        note_start_offset: 0,
                        track_mix: track_mix.clone(),
                        sample: None,
                        audio: Some(audio),
                        fade_in_frames: 0,
                        fade_out_frames: 0,
                        envelope: Vec::new(),
                    });
                    end_frame = end_frame.max(end_frame_phrase);
                }
            }
        }
    }
    if selection.is_none() && project.metronome && end_frame > 0 {
        let end_tick = axis
            .tick(end_frame as f64 * 1000. / sample_rate as f64)
            .round() as i32;
        let mut tick = 0;
        while tick < end_tick {
            let meter = axis.meter(tick);
            let start_frame = axis.frame(tick, sample_rate);
            let duration_frames = (0.045 * sample_rate as f64) as u64;
            end_frame = end_frame.max(start_frame.saturating_add(duration_frames));
            let frequency = if meter.at(tick).1 == 0 {
                2400.0
            } else {
                1800.0
            };
            let table = Arc::from(formant_table(frequency, "i", sample_rate));
            voices.push(Voice {
                synthv_phrase_id: None,
                start_frame,
                end_frame: start_frame.saturating_add(duration_frames),
                frequency,
                phase: 0.0,
                table: Some(table),
                sample: None,
                audio: None,
                fade_in_frames: (0.005 * sample_rate as f64).round() as u64,
                fade_out_frames: (0.035 * sample_rate as f64).round() as u64,
                envelope: Vec::new(),
                sample_rate_ratio: 1.0,
                volume: 0.22,
                left_gain: 0.5,
                right_gain: 0.5,
                pitch_curve: Vec::new(),
                dynamics: vec![],
                region: 0..0,
                note_modulations: vec![],
                note_start_offset: 0,
                track_mix: None,
            });
            tick = tick.saturating_add(meter.beat());
        }
    }
    let has_score_notes = project
        .tracks
        .iter()
        .any(|track| track.voice_parts.iter().any(|part| !part.notes.is_empty()));
    if selection.is_none() && voices.is_empty() && !has_score_notes {
        return Err("There are no audible notes in the arrangement".into());
    }
    if selection.is_none() && voices.is_empty() {
        let end_tick = project
            .tracks
            .iter()
            .flat_map(|track| &track.voice_parts)
            .flat_map(|part| {
                part.notes
                    .iter()
                    .map(move |note| part.position.saturating_add(note.end()))
            })
            .max()
            .unwrap_or_default();
        end_frame = end_frame.max(axis.frame(end_tick, sample_rate));
    }
    voices.sort_by_key(|voice| voice.start_frame);
    Ok((voices, end_frame, report))
}
