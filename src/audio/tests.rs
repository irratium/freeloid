use super::*;

#[test]
fn keyboard_reference_dispatch_rejects_unknown_engine() {
    let mut track = crate::model::Track::new("Singer".into(), Vec::new());
    track.engine_id = "missing-engine".into();

    let error = render_keyboard_reference(&track, 60).unwrap_err();

    assert!(error.contains("Voice engine is not installed: missing-engine"));
}

fn japanese_test_set() -> freeloid_engine_synthv::phones::PhoneSet {
    freeloid_engine_synthv::phones::PhoneSet {
        name: "japanese".into(),
        symbols: vec!["k".into(), "a".into()],
        categories: vec!["consonant".into(), "vowel".into()],
        unified: vec!["k".into(), "a".into()],
        classes: Vec::new(),
    }
}

#[test]
fn synthv_extenders_sustain_previous_phone_without_dictionary_lookup() {
    let notes = [
        Note::new(0, 480, 60, "か".into()),
        Note::new(480, 240, 64, "+~".into()),
        Note::new(720, 240, 67, "+".into()),
        Note::new(960, 480, 62, "か".into()),
    ];
    let request = synthv_prepare_phrase(
        &notes,
        &[],
        0,
        &Project::default().axis(),
        &[japanese_test_set()],
        Some("japanese"),
        None,
    )
    .unwrap()
    .notes;
    assert_eq!(request[0].phones, ["k", "a"]);
    assert!(!request[0].sustain);
    assert_eq!(request[0].natural_pitch_onset_frame, Some(20));
    for index in [1, 2] {
        assert_eq!(request[index].phones, ["a"]);
        assert!(request[index].sustain);
        assert_eq!(request[index].pitch, notes[index].tone);
    }
    assert_eq!(request[1].natural_pitch_onset_frame, None);
    assert_eq!(request[2].natural_pitch_onset_frame, Some(170));
    assert_eq!(request[3].phones, ["k", "a"]);
    assert!(!request[3].sustain);
}

#[test]
fn synthv_orphan_extender_does_not_reuse_a_syllable_across_a_rest() {
    let axis = Project::default().axis();
    let set = japanese_test_set();
    let orphan = Note::new(0, 480, 60, "+~".into());
    assert!(
        synthv_prepare_phrase(
            &[orphan],
            &[],
            0,
            &axis,
            std::slice::from_ref(&set),
            Some("japanese"),
            None,
        )
        .unwrap_err()
        .contains("no contiguous preceding syllable")
    );
    let notes = [
        Note::new(0, 480, 60, "か".into()),
        Note::new(960, 480, 64, "+~".into()),
    ];
    assert!(
        synthv_prepare_phrase(&notes, &[], 0, &axis, &[set], Some("japanese"), None)
            .unwrap_err()
            .contains("no contiguous preceding syllable")
    );
}

#[test]
fn synthv_request_duration_uses_absolute_part_position_and_tempo_changes() {
    let mut project = Project::default();
    project.bpm = 120.;
    project.set_tempo(1920, 60.);
    let notes = [
        Note::new(0, 480, 60, "か".into()),
        Note::new(480, 480, 64, "+~".into()),
    ];
    let request = synthv_prepare_phrase(
        &notes,
        &[],
        1680,
        &project.axis(),
        &[japanese_test_set()],
        Some("japanese"),
        None,
    )
    .unwrap()
    .notes;
    assert!((request[0].seconds - 0.75).abs() < 1e-6);
    assert!((request[1].seconds - 1.0).abs() < 1e-6);
}

#[test]
fn synthv_phrase_split_keeps_continuations_with_their_source_syllable() {
    let mut notes: Vec<_> = (0..59)
        .map(|index| Note::new(index * 480, 480, 60, "か".into()))
        .collect();
    notes.push(Note::new(28_320, 480, 62, "+~".into()));
    notes.push(Note::new(28_800, 480, 64, "どん".into()));
    let ranges = synthv_phrase_ranges(&notes, 0, &Project::default().axis());
    assert_eq!(ranges, [0..59, 59..61]);
}

#[test]
fn synthv_phrase_limit_uses_tempo_at_absolute_part_position() {
    let mut project = Project::default();
    project.bpm = 120.;
    project.set_tempo(1920, 60.);
    let notes: Vec<_> = (0..61)
        .map(|index| Note::new(index * 480, 480, 60, "か".into()))
        .collect();
    let early = synthv_phrase_ranges(&notes, 0, &project.axis());
    let late = synthv_phrase_ranges(&notes, 1920, &project.axis());
    assert!(early[0].end > late[0].end);
}

#[test]
fn synthv_render_signature_ignores_live_mute_and_solo_changes() {
    let mut project = Project::default();
    let original = project_render_signature(&project);
    project.tracks[0].mute = true;
    project.tracks[0].solo = true;
    assert_eq!(project_render_signature(&project), original);
    project.bpm += 1.0;
    assert_ne!(project_render_signature(&project), original);
}

#[test]
fn live_synthv_phrase_publication_is_idempotent_per_source_note() {
    let mut accepted = HashSet::new();
    let phrase_id = Uuid::new_v4();
    assert!(accept_synthv_phrase_id(&mut accepted, phrase_id));
    assert!(!accept_synthv_phrase_id(&mut accepted, phrase_id));
}

#[test]
fn live_synthv_mute_seek_and_repeated_publication_keep_one_ready_voice() {
    let phrase_id = Uuid::new_v4();
    let audible = Arc::new(TrackMix {
        audible: AtomicBool::new(true),
        volume: AtomicU32::new(1.0_f32.to_bits()),
        pan: AtomicU32::new(0.0_f32.to_bits()),
    });
    let ready = Arc::new(AtomicBool::new(false));
    let live = Arc::new(Mutex::new(Vec::new()));
    let mut engine = AudioEngine::default();
    engine.rate = 1000;
    engine.live_voices = Some(Arc::clone(&live));
    engine.live_phrase_ids = Some(Arc::new(Mutex::new(HashSet::new())));
    engine.track_mix = vec![Arc::clone(&audible)];
    engine.render_barriers = vec![RenderBarrier {
        phrase_id,
        track_index: 0,
        start_tick: 480,
        start_frame: 400,
        end_frame: 1400,
        ready: Arc::clone(&ready),
        track_mix: Some(Arc::clone(&audible)),
    }];
    let samples: Arc<[[f32; 2]]> = (0..1000)
        .map(|index| [index as f32 / 2000.0; 2])
        .collect::<Vec<_>>()
        .into();
    let phrase = SynthVRenderedPhrase {
        phrase_id,
        track_index: 0,
        start_tick: 480,
        sample_rate: 1000,
        samples: samples.clone(),
        volume: 1.0,
        pan: 0.0,
    };
    engine.queue_synthv_phrase(phrase.clone());
    engine.queue_synthv_phrase(phrase);
    assert_eq!(live.lock().unwrap().len(), 1);
    let mut voices = Vec::new();
    let mut cursor = 0;
    merge_live_voices(&mut voices, &live, &mut cursor, 0);
    assert!(ready.load(Ordering::Acquire));
    let playing = AtomicBool::new(true);
    for frame in 0..1000 {
        next_frame(&mut voices, &mut cursor, frame, 1400, 1000, &playing);
    }
    let mut frame = 1000;
    let seek = AtomicU64::new(600);
    apply_seek_request(&mut voices, &mut cursor, &mut frame, &seek, 1000);
    assert_eq!(frame, 600);
    assert_eq!(voices.len(), 1);
    assert!(render_frame_ready(&engine.render_barriers, frame));
    assert_eq!(
        next_frame(&mut voices, &mut cursor, frame, 1400, 1000, &playing),
        samples[200]
    );
    audible.audible.store(false, Ordering::Relaxed);
    assert_eq!(
        next_frame(&mut voices, &mut cursor, 601, 1400, 1000, &playing),
        [0.0; 2]
    );
    audible.audible.store(true, Ordering::Relaxed);
    assert_eq!(
        next_frame(&mut voices, &mut cursor, 602, 1400, 1000, &playing),
        samples[202]
    );
    assert!(playing.load(Ordering::Relaxed));
}

#[test]
fn muted_synthv_track_does_not_block_playback_waiting_for_render() {
    let audible = Arc::new(TrackMix {
        audible: AtomicBool::new(false),
        volume: AtomicU32::new(1.0_f32.to_bits()),
        pan: AtomicU32::new(0.0_f32.to_bits()),
    });
    let barriers = [RenderBarrier {
        phrase_id: Uuid::new_v4(),
        track_index: 0,
        start_tick: 0,
        start_frame: 0,
        end_frame: 1000,
        ready: Arc::new(AtomicBool::new(false)),
        track_mix: Some(Arc::clone(&audible)),
    }];
    assert!(render_frame_ready(&barriers, 500));
    audible.audible.store(true, Ordering::Relaxed);
    assert!(!render_frame_ready(&barriers, 500));
}

#[test]
fn live_synthv_readiness_holds_only_inside_unrendered_phrase() {
    let ready = Arc::new(AtomicBool::new(false));
    let barriers = [RenderBarrier {
        phrase_id: Uuid::new_v4(),
        track_index: 0,
        start_tick: 480,
        start_frame: 100,
        end_frame: 200,
        ready: Arc::clone(&ready),
        track_mix: None,
    }];
    assert!(render_frame_ready(&barriers, 99));
    assert!(!render_frame_ready(&barriers, 100));
    assert!(!render_frame_ready(&barriers, 199));
    ready.store(true, Ordering::Release);
    assert!(render_frame_ready(&barriers, 100));
    assert!(render_frame_ready(&barriers, 200));
}

#[test]
fn synthv_prepare_phrase_uses_per_note_language_overrides() {
    let japanese = freeloid_engine_synthv::phones::PhoneSet {
        name: "japanese-romaji-phones".into(),
        symbols: ["a", "i", "u", "e", "o", "d", "m"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        categories: vec![String::new(); 7],
        unified: ["a", "i", "u", "e", "o", "d", "m"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        classes: Vec::new(),
    };
    let english_symbols: Vec<String> = [
        "AA", "AE", "AH", "AO", "AW", "AY", "B", "CH", "D", "DH", "EH", "ER", "EY", "F", "G", "HH",
        "IH", "IY", "JH", "K", "L", "M", "N", "NG", "OW", "OY", "P", "R", "S", "SH", "T", "TH",
        "UH", "UW", "V", "W", "Y", "Z", "ZH",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let english = freeloid_engine_synthv::phones::PhoneSet {
        name: "english-arpabet-phones".into(),
        categories: vec![String::new(); english_symbols.len()],
        unified: english_symbols.clone(),
        symbols: english_symbols,
        classes: Vec::new(),
    };
    let mut dream = Note::new(480, 480, 62, "dream".into());
    dream.engine_settings.synthv_language_override = Some("english".into());
    dream.engine_settings.synthv_phoneset_override = Some("arpabet".into());
    let notes = [
        Note::new(0, 480, 60, "de".into()),
        dream,
        Note::new(960, 480, 64, "+~".into()),
        Note::new(1440, 480, 67, "mo".into()),
    ];

    let phrase = synthv_prepare_phrase(
        &notes,
        &[],
        0,
        &Project::default().axis(),
        &[japanese, english],
        None,
        None,
    )
    .unwrap();

    assert_eq!(phrase.language, "japanese-romaji-phones");
    assert_eq!(phrase.notes[0].language, "japanese-romaji-phones");
    assert_eq!(phrase.notes[0].phones, ["d", "e"]);
    assert_eq!(phrase.notes[1].language, "english-arpabet-phones");
    assert!(!phrase.notes[1].phones.is_empty());
    assert_eq!(phrase.notes[2].language, "english-arpabet-phones");
    assert!(phrase.notes[2].sustain);
    assert_eq!(phrase.notes[3].language, "japanese-romaji-phones");
    assert_eq!(phrase.notes[3].phones, ["m", "o"]);
}

#[test]
fn synthv_japanese_mora_resolves_to_the_voice_phone_inventory() {
    let set = freeloid_engine_synthv::phones::PhoneSet {
        name: "japanese".into(),
        symbols: vec!["k".into(), "a".into(), "N".into()],
        categories: vec!["consonant".into(), "vowel".into(), "consonant".into()],
        unified: vec!["k".into(), "a".into(), "N".into()],
        classes: Vec::new(),
    };
    assert_eq!(
        synthv_lyric_phones("か", &[set.clone()]).unwrap(),
        ["k", "a"]
    );
    assert_eq!(synthv_lyric_phones("k a", &[set]).unwrap(), ["k", "a"]);
}

#[test]
fn synthv_japanese_lyrics_use_synthv_dictionary_data() {
    let symbols: Vec<String> = [
        "a", "i", "u", "e", "o", "N", "cl", "f", "sh", "ch", "j", "t", "d", "ts", "w", "v", "k",
        "ky", "gy", "by", "py", "hy", "r", "s", "z", "h", "b", "p", "m", "n", "y", "g", "kw", "gw",
        "ty", "dy", "ny", "my", "ry",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let set = freeloid_engine_synthv::phones::PhoneSet {
        name: "japanese".into(),
        unified: symbols.clone(),
        categories: vec![String::new(); symbols.len()],
        symbols,
        classes: Vec::new(),
    };
    for (lyric, expected) in [
        ("ふぁ", vec!["f", "a"]),
        ("ファ", vec!["f", "a"]),
        ("ふぃ", vec!["f", "i"]),
        ("ふぇ", vec!["f", "e"]),
        ("ふぉ", vec!["f", "o"]),
        ("しぇ", vec!["sh", "e"]),
        ("ちぇ", vec!["ch", "e"]),
        ("じぇ", vec!["j", "e"]),
        ("ティ", vec!["t", "i"]),
        ("でぃ", vec!["d", "i"]),
        ("ぎゃ", vec!["gy", "a"]),
    ] {
        assert_eq!(
            synthv_lyric_phones(lyric, std::slice::from_ref(&set)).unwrap(),
            expected,
            "{lyric}"
        );
    }
}

#[test]
fn mute_and_solo_mix_only_the_selected_solo_tracks() {
    assert!(track_audible(false, false, false));
    assert!(!track_audible(true, false, false));
    assert!(track_audible(false, true, true));
    assert!(!track_audible(false, false, true));
    assert!(!track_audible(true, false, true));
}

#[test]
fn fallback_keyboard_timbre_is_a_non_silent_formant_synth() {
    let table = formant_table(440., "o", 44_100);
    assert_eq!(table.len(), TABLE_SIZE);
    assert!(table.iter().any(|sample| sample.abs() > 0.1));
    let sine_error = table
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            let phase = index as f64 / TABLE_SIZE as f64 * 2.0 * std::f64::consts::PI;
            (*sample as f64 - phase.sin()).abs()
        })
        .sum::<f64>()
        / TABLE_SIZE as f64;
    assert!(sine_error > 0.05);
}

#[test]
fn adjacent_phonemes_limit_preutter_and_build_the_previous_tail() {
    let mut previous = freeloid_engine_utau::PhoneOverlapTiming {
        start_ms: 0.,
        duration_ms: 100.,
        preutter_ms: 20.,
        ..Default::default()
    };
    let mut current = freeloid_engine_utau::PhoneOverlapTiming {
        start_ms: 100.,
        duration_ms: 200.,
        preutter_ms: 120.,
        overlap_ms: 60.,
        ..Default::default()
    };
    freeloid_engine_utau::apply_phone_overlap(&mut previous, &mut current, 0., 0.);
    assert_eq!(current.preutter_ms, 100.);
    assert_eq!(current.overlap_ms, 50.);
    assert!(current.overlapped);
    assert_eq!(previous.tail_intrude_ms, 100.);
    assert_eq!(previous.tail_overlap_ms, 50.);
}

#[test]
fn stale_indexed_phoneme_override_does_not_create_a_phoneme_or_voice() {
    let mut project = Project::default();
    project.tracks[0].voice_parts[0].notes = vec![Note::new(0, 480, 60, "a".into())];
    let note = &mut project.tracks[0].voice_parts[0].notes[0];
    note.phoneme_overrides.entry(1).or_default().phoneme = Some("i".into());
    note.phoneme_overrides.get_mut(&1).unwrap().offset = Some(120);
    note.set_phoneme_expression(1, "vol", Some(50));
    note.set_phoneme_expression(1, "shft", Some(12));

    let track = &project.tracks[0];
    let part = &track.voice_parts[0];
    assert_eq!(
        track
            .phonemes(part, None, &project.axis(), &project.expression_descriptors)
            .len(),
        1
    );
    let (voices, _, _) = prepare_voices(&project, 48_000).unwrap();
    assert_eq!(voices.len(), 1);
    assert_eq!(voices[0].start_frame, 0);
    assert_eq!(voices[0].volume, 1.);
    assert_eq!(voices[0].modulation(0, 48_000).0, 1.);
}

#[test]
fn extender_has_one_voice_and_preserves_each_notes_tempo_pitch_and_vibrato() {
    let mut project = Project::default();
    project.set_tempo(480, 60.);
    let part = &mut project.tracks[0].voice_parts[0];
    part.notes = vec![
        Note::new(0, 480, 60, "a".into()),
        Note::new(480, 480, 72, "+2".into()),
    ];
    part.notes[1].tuning = 25;
    part.notes[1].vibrato = Vibrato {
        length: 100.,
        period: 100.,
        depth: 40.,
        fade_in: 0.,
        fade_out: 0.,
        ..Default::default()
    };
    let (voices, end, _) = prepare_voices(&project, 48000).unwrap();
    assert_eq!(voices.len(), 1);
    assert_eq!(end, 72000);
    let voice = &voices[0];
    assert_eq!(voice.note_modulations.len(), 2);
    assert_eq!(voice.modulation(12000, 48000), (1., 1.));
    assert!((voice.modulation(25200, 48000).0 - 2f64.powf(1265. / 1200.)).abs() < 1e-5);
    let mut project = project.clone();
    project.tracks[0].voice_parts[0].notes[1].position += 1;
    assert_eq!(prepare_voices(&project, 48000).unwrap().0.len(), 2);
}

#[test]
fn phoneme_tone_shift_changes_render_pitch() {
    let mut project = Project::default();
    project.tracks[0].voice_parts[0].notes = vec![Note::new(0, 480, 69, "a".into())];
    let note = &mut project.tracks[0].voice_parts[0].notes[0];
    note.phoneme_expressions
        .entry(0)
        .or_default()
        .insert("shft".into(), 12);
    let (voices, _, _) = prepare_voices(&project, 48_000).unwrap();
    assert_eq!(voices.len(), 1);
    assert!((voices[0].frequency - 440.).abs() < 1e-9);
    assert_eq!(voices[0].modulation(0, 48_000).0, 2.);
}

#[test]
fn phoneme_attack_and_decay_build_utau_envelope_points() {
    let mut project = Project::default();
    let note = Note::new(0, 480, 60, "a".into());
    let mut note = note;
    note.expressions.insert("atk".into(), 50);
    note.expressions.insert("dec".into(), 40);
    project.tracks[0].voice_parts[0].notes = vec![note];

    let (voices, _, _) = prepare_voices(&project, 1000).unwrap();
    let envelope = &voices[0].envelope;
    assert_eq!(envelope.first(), Some(&(0, 0.)));
    assert_eq!(envelope[1], (5, 0.5));
    assert_eq!(envelope[2], (5, 1.));
    assert_eq!(envelope[3], (465, 0.6));
    assert_eq!(envelope[4], (500, 0.));
    assert!((pitch_at(envelope, 4) - 0.4).abs() < 1e-6);
    assert_eq!(pitch_at(envelope, 5), 0.5);
    assert!((pitch_at(envelope, 465) - 0.6).abs() < 1e-6);
}

#[test]
fn extender_does_not_restart_the_voicebank_sample() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(crate::model::new_id().to_string());
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("character.txt"), "name=extender-fixture\n").unwrap();
    std::fs::write(root.join("oto.ini"), "a.wav=a,0,0,0,0,0\n").unwrap();
    let mut wav = hound::WavWriter::create(
        root.join("a.wav"),
        hound::WavSpec {
            channels: 1,
            sample_rate: 1000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for frame in 0..2000 {
        wav.write_sample((frame * 10) as i16).unwrap();
    }
    wav.finalize().unwrap();
    let mut project = Project::default();
    let setup_track = |track: &mut crate::model::Track, notes| {
        track.voicebank_path = Some(root.to_string_lossy().into_owned());
        track.voice_parts[0].notes = notes;
        track.voice_parts[0].notes[0].phoneme_overrides.insert(
            0,
            crate::model::PhonemeOverride {
                offset: Some(120),
                attack_time_delta: Some(4.),
                release_time_delta: Some(6.),
                ..Default::default()
            },
        );
    };
    setup_track(
        &mut project.tracks[0],
        vec![
            Note::new(0, 480, 60, "a".into()),
            Note::new(480, 480, 60, "+".into()),
        ],
    );
    let (mut voices, end, report) = prepare_voices(&project, 1000).unwrap();
    assert_eq!(report.bank_samples, 1);
    assert_eq!(report.unresolved_aliases, 0);
    assert_eq!(voices.len(), 1);
    assert_eq!(voices[0].start_frame, 125);
    let extender_pcm = voices[0].audio.as_ref().unwrap().samples.clone();

    let mut continuous_project = Project::default();
    setup_track(
        &mut continuous_project.tracks[0],
        vec![Note::new(0, 960, 60, "a".into())],
    );
    let (continuous_voices, _, continuous_report) =
        prepare_voices(&continuous_project, 1000).unwrap();
    assert_eq!(continuous_report.bank_samples, 1);
    assert_eq!(continuous_voices.len(), 1);
    assert_eq!(continuous_voices[0].start_frame, 125);
    let continuous_pcm = &continuous_voices[0].audio.as_ref().unwrap().samples;
    assert_eq!(extender_pcm, *continuous_pcm);

    let mut cursor = 0;
    let playing = AtomicBool::new(true);
    for frame in 0..501 {
        next_frame(&mut voices, &mut cursor, frame, end, 1000, &playing);
    }
    assert!((voices[0].phase - 376. * 44.1).abs() < 1e-6);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn audio_part_import_render_trim_fade_and_project_duration() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(crate::model::new_id().to_string());
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("clip.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 1000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..100 {
        wav.write_sample(16000i16).unwrap();
        wav.write_sample(-8000i16).unwrap();
    }
    wav.finalize().unwrap();
    let (duration_ms, waveform) = inspect_audio(&path).unwrap();
    assert_eq!(duration_ms, 100.);
    assert_eq!(waveform.len(), 2048);
    let mut project = Project::default();
    project.tracks[0].voice_parts.clear();
    let clip = AudioPart {
        name: "clip.wav".into(),
        path: path.to_string_lossy().into_owned(),
        position: 0,
        duration: 96,
        source_duration_ms: 100.,
        source_offset_ms: 10.,
        trim_end_ms: 10.,
        fade_in: 24,
        fade_out: 24,
        peaks: Vec::new(),
        waveform,
    };
    project.tracks[0].audio_parts.push(clip.clone());
    assert_eq!(project.end(), 96);
    let serialized = serde_yaml::to_string(&project).unwrap();
    assert_eq!(
        Project::from_loid(&serialized).unwrap().tracks[0].audio_parts[0],
        clip
    );
    let (mut voices, end, _) = prepare_voices(&project, 1000).unwrap();
    assert_eq!(voices.len(), 1);
    assert_eq!(end, 100);
    assert_eq!(voices[0].audio.as_ref().unwrap().samples.len(), 80);
    let playing = AtomicBool::new(true);
    let mut cursor = 0;
    let start = next_frame(&mut voices, &mut cursor, 0, end, 1000, &playing);
    assert_eq!(start, [0., 0.]);
    let middle = next_frame(&mut voices, &mut cursor, 40, end, 1000, &playing);
    assert!(middle[0] > 0.15 && middle[1] < -0.08);
    assert_eq!(
        next_frame(&mut voices, &mut cursor, end, end, 1000, &playing),
        [0., 0.]
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn releasing_render_barriers_unblocks_waiting_playback() {
    let ready = Arc::new(AtomicBool::new(false));
    let audible = Arc::new(TrackMix {
        audible: AtomicBool::new(true),
        volume: AtomicU32::new(1.0_f32.to_bits()),
        pan: AtomicU32::new(0.0_f32.to_bits()),
    });
    let mut engine = AudioEngine::default();
    engine.render_barriers = vec![RenderBarrier {
        phrase_id: Uuid::new_v4(),
        track_index: 0,
        start_tick: 0,
        start_frame: 0,
        end_frame: 1000,
        ready: Arc::clone(&ready),
        track_mix: Some(audible),
    }];
    assert!(!render_frame_ready(&engine.render_barriers, 500));
    engine.release_render_barriers();
    assert!(ready.load(Ordering::Acquire));
    assert!(render_frame_ready(&engine.render_barriers, 500));
}
