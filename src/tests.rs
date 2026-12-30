use super::*;

#[test]
fn format_registry_covers_import_extensions_and_routes_exports() {
    let expected = [
        "loid", "ustx", "ust", "vsqx", "svp", "vpr", "s5p", "musicxml", "xml", "ccs", "tlp",
        "ppsf", "vsq", "mid", "midi", "ufdata", "dv", "tssln", "vspx",
    ];
    let mut registered = std::collections::BTreeSet::new();
    for format in file_formats::FORMAT_REGISTRY {
        assert!(!format.container.is_empty());
        for extension in format.extensions {
            assert!(
                registered.insert(*extension),
                "duplicate extension: {extension}"
            );
            assert_eq!(
                file_formats::format_for_extension(extension).map(|entry| entry.kind),
                Some(format.kind),
                "extension dispatch mismatch: {extension}"
            );
        }
    }
    assert_eq!(registered, expected.into_iter().collect());
    assert_eq!(
        file_formats::format_for_extension("XML").map(|format| format.kind),
        Some(file_formats::FormatKind::MusicXml)
    );

    let project = Project {
        name: "Registry loid check".into(),
        ..Project::default()
    };
    let loid = file_formats::export_for_extension("loid", &project).unwrap();
    let restored = Project::from_loid(std::str::from_utf8(&loid).unwrap()).unwrap();
    assert_eq!(project, restored);
}

#[test]
fn registered_formats_round_trip_after_edit_through_loader() {
    struct TestFiles(std::path::PathBuf);
    impl Drop for TestFiles {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(format!(
            "format-registry-roundtrip-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
    std::fs::create_dir_all(&root).unwrap();
    let _files = TestFiles(root.clone());

    let project = Project {
        name: "Registry source".into(),
        tracks: vec![Track::new(
            "Lead".into(),
            vec![VoicePart {
                name: "Part".into(),
                notes: vec![Note::new(480, 480, 60, "la".into())],
                ..Default::default()
            }],
        )],
        ..Project::default()
    };
    let loid_path = root.join("edited.loid");
    let mut loid_bytes = file_formats::export_for_extension("loid", &project).unwrap();
    let mut edited = Project::from_loid(std::str::from_utf8(&loid_bytes).unwrap()).unwrap();
    let note = &mut edited.tracks[0].voice_parts[0].notes[0];
    note.position = 960;
    note.tone = 65;
    note.lyric = "mi".into();
    loid_bytes = file_formats::export_for_extension("loid", &edited).unwrap();
    std::fs::write(&loid_path, loid_bytes).unwrap();
    let edited = match file_formats::load_file(&loid_path).unwrap() {
        file_formats::LoadedFile::Project(project) => project,
        file_formats::LoadedFile::Audio { .. } => panic!(".loid loaded as audio"),
    };

    for format in file_formats::FORMAT_REGISTRY {
        let extension = format.extensions[0];
        let path = root.join(format!("edited.{extension}"));
        let bytes = file_formats::export_for_extension(extension, &edited)
            .unwrap_or_else(|error| panic!("export .{extension}: {error}"));
        std::fs::write(&path, bytes).unwrap();
        let imported = match file_formats::load_file(&path)
            .unwrap_or_else(|error| panic!("import .{extension}: {error}"))
        {
            file_formats::LoadedFile::Project(project) => project,
            file_formats::LoadedFile::Audio { .. } => panic!(".{extension} loaded as audio"),
        };
        let note = imported
            .tracks
            .first()
            .and_then(|track| track.voice_parts.first())
            .and_then(|part| part.notes.first())
            .unwrap_or_else(|| panic!(".{} imported without notes", extension));
        assert_eq!(note.tone, 65, ".{extension} lost the edited pitch");
        assert_eq!(note.lyric, "mi", ".{extension} lost the edited lyric");
        assert_eq!(note.duration, 480, ".{extension} lost the edited duration");
    }
}

#[test]
fn vocaloader_samples_round_trip_through_loid_and_after_edit() {
    struct TestFiles(std::path::PathBuf);
    impl Drop for TestFiles {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let samples =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/work/vocaloader-imports");
    if !samples.is_dir() {
        return;
    }
    let work = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(format!(
            "vocaloader-roundtrip-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
    std::fs::create_dir_all(&work).unwrap();
    let _files = TestFiles(work.clone());

    fn note_signature(project: &Project) -> Vec<(i32, i32, i32, String)> {
        let mut notes = project
            .tracks
            .iter()
            .flat_map(|track| &track.voice_parts)
            .flat_map(|part| {
                part.notes.iter().map(move |note| {
                    (
                        part.position.saturating_add(note.position),
                        note.duration,
                        note.tone,
                        note.lyric.clone(),
                    )
                })
            })
            .collect::<Vec<_>>();
        notes.sort();
        notes
    }

    let mut sample_count = 0;
    let mut report_rows = Vec::new();
    for entry in std::fs::read_dir(samples).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
            continue;
        };
        let Some(format) = file_formats::format_for_extension(extension) else {
            continue;
        };
        if format.kind == file_formats::FormatKind::Loid {
            continue;
        }
        let source_bytes = std::fs::read(&path).unwrap();
        let source = match file_formats::load_file(&path)
            .unwrap_or_else(|error| panic!("import sample .{extension}: {error}"))
        {
            file_formats::LoadedFile::Project(project) => project,
            file_formats::LoadedFile::Audio { .. } => {
                panic!("sample .{extension} loaded as audio")
            }
        };
        let loid = file_formats::export_for_extension("loid", &source).unwrap();
        let loid_path = work.join(format!("sample-{sample_count}.loid"));
        std::fs::write(&loid_path, loid).unwrap();
        let restored = match file_formats::load_file(&loid_path).unwrap() {
            file_formats::LoadedFile::Project(project) => project,
            file_formats::LoadedFile::Audio { .. } => panic!(".loid loaded as audio"),
        };
        assert_eq!(
            source, restored,
            "sample .{extension} changed through .loid"
        );
        sample_count += 1;

        let (byte_status, source_semantics) =
            match file_formats::export_for_extension(extension, &restored) {
                Ok(bytes) => {
                    let byte_status = if source_bytes == bytes {
                        "identical"
                    } else {
                        "different"
                    };
                    let output_path = work.join(format!("source-{sample_count}.{extension}"));
                    std::fs::write(&output_path, bytes).unwrap();
                    let output = match file_formats::load_file(&output_path)
                        .unwrap_or_else(|error| panic!("reimport source .{extension}: {error}"))
                    {
                        file_formats::LoadedFile::Project(project) => project,
                        file_formats::LoadedFile::Audio { .. } => {
                            panic!("round-tripped .{extension} loaded as audio")
                        }
                    };
                    assert_eq!(
                        note_signature(&output),
                        note_signature(&restored),
                        "sample .{extension} changed note semantics"
                    );
                    (byte_status, "notes match".to_owned())
                }
                Err(error) => {
                    let reason = error.replace('|', "\\|").replace('\n', " ");
                    ("n/a", format!("export unavailable: {reason}"))
                }
            };

        let mut edited = restored.clone();
        let Some(note) = edited
            .tracks
            .iter_mut()
            .flat_map(|track| &mut track.voice_parts)
            .flat_map(|part| &mut part.notes)
            .next()
        else {
            panic!("sample .{extension} contains no notes to edit")
        };
        note.tone = if note.tone < 127 {
            note.tone + 1
        } else {
            note.tone - 1
        };
        let edited_signature = note_signature(&edited);
        let edited_loid = file_formats::export_for_extension("loid", &edited).unwrap();
        std::fs::write(&loid_path, edited_loid).unwrap();
        let edited = match file_formats::load_file(&loid_path).unwrap() {
            file_formats::LoadedFile::Project(project) => project,
            file_formats::LoadedFile::Audio { .. } => panic!("edited .loid loaded as audio"),
        };
        assert_eq!(
            edited_signature,
            note_signature(&edited),
            "sample .{extension} edit changed through .loid"
        );

        let edited_export = match file_formats::export_for_extension(extension, &edited) {
            Ok(bytes) => {
                let output_path = work.join(format!("sample-{sample_count}.{extension}"));
                std::fs::write(&output_path, bytes).unwrap();
                let output = match file_formats::load_file(&output_path)
                    .unwrap_or_else(|error| panic!("reimport exported .{extension}: {error}"))
                {
                    file_formats::LoadedFile::Project(project) => project,
                    file_formats::LoadedFile::Audio { .. } => {
                        panic!("exported .{extension} loaded as audio")
                    }
                };
                let note_count = output
                    .tracks
                    .iter()
                    .flat_map(|track| &track.voice_parts)
                    .map(|part| part.notes.len())
                    .sum::<usize>();
                assert!(note_count > 0, "exported sample .{extension} has no notes");
                assert_eq!(
                    note_signature(&output),
                    edited_signature,
                    "edited sample .{extension} changed note semantics"
                );
                "valid; edited notes match".to_owned()
            }
            Err(error) => {
                assert!(
                    !error.trim().is_empty(),
                    "export rejection for .{extension} must explain the limitation"
                );
                let reason = error.replace('|', "\\|").replace('\n', " ");
                format!("export rejected: {reason}")
            }
        };
        report_rows.push(format!(
            "| {} | .{} | {} | {} | {} |",
            path.file_name().unwrap().to_string_lossy(),
            extension,
            byte_status,
            source_semantics,
            edited_export,
        ));
    }
    assert!(
        sample_count > 0,
        "Vocaloader fixture directory has no supported files"
    );
    report_rows.sort();
    let mut report = String::from(
        "# Vocaloader round-trip report\n\nByte comparison is against the downloaded source before editing. Semantic checks compare absolute note positions, durations, pitches, and lyrics. The final column records whether an edited `.loid` project exported and reimported successfully.\n\n| Sample | Extension | Bytes identical | Original semantics | Edited export |\n|---|---|---:|---|---|\n",
    );
    report.push_str(&report_rows.join("\n"));
    report.push('\n');
    std::fs::write(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/work/vocaloader-roundtrip-report.md"),
        report,
    )
    .unwrap();
}

#[test]
fn midi_export_round_trips_notes_and_tempo_from_project_model() {
    let mut project = Project::default();
    project.name = "MIDI round trip".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![VoicePart {
            name: "Verse".into(),
            position: 240,
            notes: vec![Note::new(120, 360, 64, "la".into())],
            ..Default::default()
        }],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("mid", &restored).unwrap();
    let imported = file_formats::import_midi_bytes(&bytes).unwrap();

    assert_eq!(imported.tracks[0].name, "Lead");
    let note = &imported.tracks[0].voice_parts[0].notes[0];
    assert_eq!(
        (note.position, note.duration, note.tone, note.lyric.as_str()),
        (360, 360, 64, "la")
    );
    assert!((imported.bpm - 123.0).abs() < 0.0002);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0002);
}

#[test]
fn vsq_export_round_trips_vocal_data_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "VSQ export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "歌声".into(),
        vec![
            VoicePart {
                name: "Verse".into(),
                position: 120,
                notes: vec![
                    Note::new(135, 359, 64, "ら".into()),
                    Note::new(720, 480, 67, "mi".into()),
                ],
                ..Default::default()
            },
            VoicePart {
                name: "Chorus".into(),
                position: 1920,
                notes: vec![Note::new(0, 240, 69, "do".into())],
                ..Default::default()
            },
        ],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("vsq", &restored).unwrap();
    let imported = file_formats::import_vsq_bytes(&bytes).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0002);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0002);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "歌声");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 64)
    );
    assert_eq!(notes[0].lyric, "ら");
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 69)
    );
}

#[test]
fn ust_export_round_trips_notes_and_tempo_through_loid() {
    let mut project = Project::default();
    project.name = "UST round trip".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![VoicePart {
            name: "Verse".into(),
            position: 240,
            notes: vec![
                Note::new(120, 360, 64, "la".into()),
                Note::new(1440, 240, 67, "[a]".into()),
            ],
            ..Default::default()
        }],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("ust", &restored).unwrap();
    let imported = file_formats::parse_ust_bytes(&bytes).unwrap();

    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 2);
    assert_eq!(
        (
            notes[0].position,
            notes[0].duration,
            notes[0].tone,
            notes[0].lyric.as_str()
        ),
        (360, 360, 64, "la")
    );
    assert_eq!(
        (
            notes[1].position,
            notes[1].duration,
            notes[1].tone,
            notes[1].lyric.as_str()
        ),
        (1680, 240, 67, "[a]")
    );
    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
}

#[test]
fn late_synthv_phrase_never_restarts_finished_playback() {
    assert!(accept_synthv_phrase(true, true));
    assert!(!accept_synthv_phrase(true, false));
    assert!(!accept_synthv_phrase(false, true));
}

#[test]
fn solo_events_only_clear_other_tracks_when_enabling_exclusive_solo() {
    let mut project = Project::default();
    project.tracks.push(Track::new("Track 2".into(), vec![]));
    project.tracks.push(Track::new("Track 3".into(), vec![]));
    project.tracks[0].solo = true;
    project.tracks[1].solo = true;

    project.set_track_solo(0, false, false);
    assert!(!project.tracks[0].solo);
    assert!(project.tracks[1].solo);

    project.set_track_solo(2, true, false);
    assert!(!project.tracks[0].solo);
    assert!(!project.tracks[1].solo);
    assert!(project.tracks[2].solo);

    project.set_track_solo(1, true, true);
    assert!(project.tracks[1].solo);
    assert!(project.tracks[2].solo);

    project.set_track_solo(2, false, true);
    assert!(project.tracks[1].solo);
    assert!(!project.tracks[2].solo);
}

#[test]
fn switching_between_many_tracks_preserves_piano_pitch_scroll() {
    let mut app = FreeloidApp::default();
    app.project.tracks.truncate(1);
    for (index, tone) in [36, 48, 60, 72, 84].into_iter().enumerate() {
        app.project.tracks.push(Track::new(
            format!("Track {}", index + 2),
            vec![VoicePart {
                name: "Part".into(),
                notes: vec![Note::new(0, 480, tone, "a".into())],
                ..Default::default()
            }],
        ));
    }
    app.pitch_scroll = 78.;
    for track in 0..app.project.tracks.len() {
        app.open_part(track, 0);
        assert_eq!(app.pitch_scroll, 78.);
    }
}

#[test]
fn midi_lyrics_are_attached_to_note_onsets_and_dash_becomes_extender() {
    let midi = [
        b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 1, 0xe0, b'M', b'T', b'r', b'k', 0, 0, 0,
        34, 0, 0xff, 0x05, 3, 0xe3, 0x81, 0x82, 0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 64, 0,
        0xff, 0x05, 1, b'-', 0, 0x90, 62, 100, 0x83, 0x60, 0x80, 62, 64, 0, 0xff, 0x2f, 0,
    ];
    let project = import_midi_bytes(&midi).unwrap();
    let notes = &project.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].lyric, "あ");
    assert_eq!(notes[1].lyric, "+~");
}

#[test]
fn synthv_package_product_name_wins_over_package_uuid() {
    let package: serde_json::Value = serde_json::from_str(
        r#"{"productName":"Kasane Teto","packageId":"123e4567-e89b-12d3-a456-426614174000"}"#,
    )
    .unwrap();
    assert_eq!(
        freeloid_engine_synthv::voice_name_from_package_config(&package).as_deref(),
        Some("Kasane Teto")
    );
}

#[test]
fn piano_roll_starts_at_reference_html_pitch_range() {
    let app = FreeloidApp::default();
    assert_eq!(app.pitch_scroll, 71.);
}

#[test]
fn creating_track_for_arrangement_double_click_keeps_clicked_position() {
    let mut app = FreeloidApp::default();
    let old_count = app.project.tracks.len();
    app.create_track_with_part(Some((960, 3840)));
    assert_eq!(app.project.tracks.len(), old_count + 1);
    assert_eq!(app.selected_track, old_count);
    assert_eq!(app.part().unwrap().position, 960);
    assert_eq!(app.part().unwrap().duration, 3840);
}

#[test]
fn ust_import_reads_tempo_notes_and_rest_positions() {
    let project = parse_ust(
        "[#SETTING]\nTempo=132.5\nTracks=1\n\
         [#0000]\nLength=240\nLyric=ka\nNoteNum=62\n\
         [#0001]\nLength=120\nLyric=R\nNoteNum=60\n\
         [#0002]\nLength=480\nLyric=mi\nNoteNum=65\n\
         [#TRACKEND]\n",
    )
    .unwrap();
    assert!((project.bpm_at(0) - 132.5).abs() < 0.001);
    let notes = &project.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 2);
    assert_eq!(
        (notes[0].position, notes[0].tone, notes[0].lyric.as_str()),
        (0, 62, "ka")
    );
    assert_eq!(
        (notes[1].position, notes[1].tone, notes[1].lyric.as_str()),
        (360, 65, "mi")
    );
}

#[test]
fn ust_import_honors_v2_delta_duration_aliases_and_note_tempo() {
    let project = parse_ust(
        "[#SETTING]\nTempo=120\nProjectName=Legacy Song\n\
         [#0000]\nLength=480\nLyric=?ka\nNoteNum=60\n\
         [#0001]\nLength=240\nDelta=120\nDuration=60\nLyric=!mapped\nNoteNum=64\nTempo=150\n\
         [#0002]\nLength=120\nLyric=R\n\
         [#0003]\nLength=240\nLyric=mi\nNoteNum=67\n",
    )
    .unwrap();
    assert_eq!(project.name, "Legacy Song");
    assert_eq!(project.bpm_at(120), 150.);
    let notes = &project.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (
            notes[0].position,
            notes[0].duration,
            notes[0].lyric.as_str()
        ),
        (0, 480, "ka")
    );
    assert_eq!(
        (
            notes[1].position,
            notes[1].duration,
            notes[1].lyric.as_str()
        ),
        (120, 60, "[mapped]")
    );
    assert_eq!((notes[2].position, notes[2].duration), (300, 240));
}

#[test]
fn ust_import_defaults_to_shift_jis_and_respects_charset_field() {
    let (encoded, _, errors) = encoding_rs::SHIFT_JIS
        .encode("[#SETTING]\nCharset=Shift_JIS\n[#0000]\nLength=120\nLyric=あ\nNoteNum=60\n");
    assert!(!errors);
    let project = parse_ust_bytes(&encoded).unwrap();
    assert_eq!(project.tracks[0].voice_parts[0].notes[0].lyric, "あ");
}

#[test]
fn vsqx_import_reads_namespaced_parts_notes_and_tempo() {
    let project = parse_vsqx(
        r#"<?xml version="1.0"?>
<vsq3 xmlns="urn:vsq">
  <masterTrack><tempo><posTick>0</posTick><bpm>12800</bpm></tempo></masterTrack>
  <vsTrack><name>Lead &amp; Vox</name><musicalPart>
    <posTick>480</posTick><notes>
      <note><posTick>120</posTick><durTick>240</durTick><noteNum>67</noteNum><lyric>la</lyric></note>
    </notes></musicalPart></vsTrack>
</vsq3>"#,
    )
    .unwrap();
    assert!((project.bpm_at(0) - 128.).abs() < 0.001);
    assert_eq!(project.tracks[0].name, "Lead & Vox");
    let note = &project.tracks[0].voice_parts[0].notes[0];
    assert_eq!(
        (note.position, note.duration, note.tone, note.lyric.as_str()),
        (120, 240, 67, "la")
    );
}

#[test]
fn vsqx_import_preserves_v4_metadata() {
    let project = parse_vsqx(
        r#"<?xml version="1.0"?>
<vsq4>
  <masterTrack><resolution>960</resolution><preMeasure>1</preMeasure>
    <tempo><t>0</t><v>12800</v></tempo>
  </masterTrack>
  <mixer><vsUnit><tNo>0</tNo><iGin>6</iGin></vsUnit></mixer>
  <vsTrack><tNo>0</tNo><name>Lead</name>
    <vsPart><t>1920</t>
      <pStyle><v id="accent">40</v></pStyle>
      <cc><t>120</t><v id="D">64</v></cc>
      <note><t>480</t><dur>960</dur><n>60</n><v>90</v><y>mi</y><p>m i:</p>
        <nStyle><v id="accent">70</v>
          <seq id="vibDep"><cc><p>0</p><v>32</v></cc><cc><p>30000</p><v>64</v></cc></seq>
        </nStyle>
      </note>
    </vsPart>
    <vsPart><t>3840</t>
      <note><t>0</t><dur>480</dur><n>62</n><v>64</v><y>i</y><p>-</p></note>
      <note><t>480</t><dur>480</dur><n>64</n><v>64</v><y>a</y></note>
    </vsPart>
  </vsTrack>
</vsq4>"#,
    )
    .unwrap();
    let track = &project.tracks[0];
    assert_eq!(track.engine_settings.v4_resolution, Some(960));
    assert!((track.volume - (10.0_f64.powf(6.0 / 20.0) as f32)).abs() < 1e-6);
    assert_eq!(track.voice_parts.len(), 2);
    let first_part = &track.voice_parts[0];
    assert!(
        first_part
            .engine_settings
            .v4_style
            .contains(&("accent".to_string(), "40".to_string()))
    );
    assert_eq!(
        first_part.engine_settings.v4_cc,
        vec![(120, "D".to_string(), 64)]
    );
    let first_note = &first_part.notes[0];
    assert_eq!(
        first_note.engine_settings.v4_phonemes.as_deref(),
        Some("m i:")
    );
    assert_eq!(first_note.engine_settings.v4_velocity, Some(90));
    assert!(
        first_note
            .engine_settings
            .v4_style
            .contains(&("accent".to_string(), "70".to_string()))
    );
    assert_eq!(
        first_note.engine_settings.v4_vib_dep,
        vec![(0, 32), (30000, 64)]
    );
    let second_part = &track.voice_parts[1];
    assert_eq!(
        second_part.notes[0].engine_settings.v4_phonemes.as_deref(),
        Some("i:")
    );
    assert_eq!(
        second_part.notes[1].engine_settings.v4_phonemes.as_deref(),
        Some("")
    );
}

#[test]
fn vsqx_import_closes_micro_gaps_and_assigns_v4_singer() {
    let project = parse_vsqx(
        r#"<?xml version="1.0"?>
<vsq4>
  <masterTrack><resolution>480</resolution><preMeasure>0</preMeasure>
    <tempo><t>0</t><v>12000</v></tempo>
  </masterTrack>
  <vVoiceTable>
    <vVoice><pc>2</pc><id>BKCDC6ZZLHZHZKC2</id><name>Megpoid_V4_Sweet</name></vVoice>
  </vVoiceTable>
  <vsTrack><tNo>0</tNo><name>Lead</name>
    <vsPart><t>0</t>
      <singer><t>0</t><pc>2</pc></singer>
      <note><t>0</t><dur>221</dur><n>60</n><v>64</v><y>a</y></note>
      <note><t>240</t><dur>221</dur><n>60</n><v>64</v><y>i</y></note>
      <note><t>480</t><dur>152</dur><n>60</n><v>64</v><y>u</y></note>
      <note><t>640</t><dur>221</dur><n>60</n><v>64</v><y>e</y></note>
      <note><t>900</t><dur>100</dur><n>60</n><v>64</v><y>o</y></note>
    </vsPart>
  </vsTrack>
</vsq4>"#,
    )
    .unwrap();
    let track = &project.tracks[0];
    assert_eq!(track.engine_id, crate::model::V4_ENGINE_ID);
    assert!(track.engine_selected);
    assert_eq!(track.phonemizer, "v4-lyrics");
    assert_eq!(track.singer_name.as_deref(), Some("Megpoid_V4_Sweet"));
    assert_eq!(track.singer_id.as_deref(), Some("BKCDC6ZZLHZHZKC2"));
    let notes = &track.voice_parts[0].notes;
    let spans: Vec<(i32, i32)> = notes
        .iter()
        .map(|note| (note.position, note.duration))
        .collect();
    assert_eq!(
        spans,
        vec![(0, 240), (240, 240), (480, 160), (640, 221), (900, 100)]
    );
}

#[test]
fn tempo_meter_and_dynamics_survive_export() {
    let p=parse_ustx(r#"
tempos: [{position: 0, bpm: 120}, {position: 480, bpm: 60}]
time_signatures: [{bar_position: 0, numerator: 4, denominator: 4}, {bar_position: 1, numerator: 3, denominator: 8}]
voice_parts:
  - position: 240
    notes: [{position: 0, duration: 720, tone: 60, lyric: a}]
    curves: [{abbr: dyn, xs: [0, 240, 245, 720], ys: [0, 0, -240, -240]}]
"#).unwrap();
    let p = Project::from_loid(&serde_yaml::to_string(&p).unwrap()).unwrap();
    let axis = p.axis();
    assert_eq!(axis.meter(2640).at(2640), (2, 0, 0));
    assert_eq!(axis.meter(1920).at(2415), (1, 2, 15));
    assert_eq!(axis.elapsed(240, 960), 1250.);
    assert_eq!(axis.tick(1000.), 720.);
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("target/work/{}.wav", new_id()));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    audio::export_wav(&p, &path).unwrap();
    let mut wav = hound::WavReader::open(&path).unwrap();
    let length = wav.duration();
    let samples = wav.samples::<i16>().collect::<Result<Vec<_>, _>>().unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(length, 66150);
    assert!(samples[..22050].iter().all(|&x| x == 0));
    assert!(samples[22050..44100].iter().all(|&x| x == 0));
    assert!(samples[46000..].iter().all(|&x| x == 0));
}

#[test]
fn negative_volume_link_reverses_gain_only() {
    let mut v = model::Vibrato {
        length: 100.,
        depth: 40.,
        period: 100.,
        vol_link: 100.,
        ..Default::default()
    };
    let up = v.evaluate(0.25, 100.);
    v.vol_link = -100.;
    let down = v.evaluate(0.25, 100.);
    assert_eq!(up.0, 40.);
    assert_eq!(up.0, down.0);
    assert!((up.1 - 1.2).abs() < 0.001 && (down.1 - 0.2).abs() < 0.001);
}

fn piano_input(app: &mut FreeloidApp, ctx: &egui::Context, events: Vec<Event>) {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1024., 640.))),
        events,
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        app.note_keys(ui.ctx());
        app.piano_roll(ui);
    })
    .textures_delta
    .clear();
}
fn click_at(pos: Pos2, pressed: bool, button: PointerButton) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn press_key(app: &mut FreeloidApp, ctx: &egui::Context, key: egui::Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        ctx.run_ui(
            egui::RawInput {
                events: vec![
                    Event::ModifiersChanged(modifiers),
                    Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            },
            |ui| app.note_keys(ui.ctx()),
        )
        .textures_delta
        .clear();
    }
}

#[test]
fn keyboard_selection_navigation_and_editing() {
    use egui::Key;
    let mut app = FreeloidApp::default();
    let notes = app.part().unwrap().notes.clone();
    let ctx = egui::Context::default();
    press_key(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(app.selected_notes, [notes[0].id]);
    press_key(&mut app, &ctx, Key::ArrowRight, Modifiers::SHIFT);
    press_key(&mut app, &ctx, Key::ArrowRight, Modifiers::SHIFT);
    assert_eq!(
        app.selected_notes,
        notes[..3].iter().map(|n| n.id).collect::<Vec<_>>()
    );
    press_key(&mut app, &ctx, Key::ArrowLeft, Modifiers::SHIFT);
    assert_eq!(app.selected_notes, [notes[0].id, notes[1].id]);
    press_key(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(app.selected_notes, [notes[1].id]);
    press_key(&mut app, &ctx, Key::ArrowUp, Modifiers::COMMAND);
    assert_eq!(app.part().unwrap().notes[1].tone, notes[1].tone + 12);
    press_key(&mut app, &ctx, Key::ArrowRight, Modifiers::COMMAND);
    assert_eq!(
        app.part().unwrap().notes[1].position,
        notes[1].position + 120
    );
    press_key(&mut app, &ctx, Key::ArrowLeft, Modifiers::ALT);
    assert_eq!(
        app.part().unwrap().notes[1].duration,
        notes[1].duration - 120
    );
    let before = app.part().unwrap().notes[1].clone();
    press_key(&mut app, &ctx, Key::Insert, Modifiers::NONE);
    let inserted = app
        .part()
        .unwrap()
        .notes
        .iter()
        .find(|n| Some(n.id) == app.selected_note)
        .unwrap();
    assert_eq!(
        (inserted.position, inserted.duration, inserted.tone),
        (before.end(), before.duration, before.tone)
    );
    press_key(&mut app, &ctx, Key::Escape, Modifiers::NONE);
    assert!(app.selected_notes.is_empty());
}

#[test]
fn plain_paste_and_merge_keep_note_positions_and_lyrics() {
    use egui::Key;
    let mut app = FreeloidApp::default();
    let ctx = egui::Context::default();
    let n = &mut app.part_mut().unwrap().notes[0];
    n.tuning = 35;
    n.vibrato.length = 80.;
    n.phoneme = Some("ka".into());
    n.expressions.insert("vol".into(), 50);
    let source = n.clone();
    app.select_notes(vec![source.id]);
    press_key(&mut app, &ctx, Key::C, Modifiers::COMMAND);
    app.playhead = 6000.;
    press_key(
        &mut app,
        &ctx,
        Key::V,
        Modifiers::COMMAND | Modifiers::SHIFT,
    );
    let pasted = app.part().unwrap().notes.last().unwrap();
    assert_eq!(
        (pasted.position, pasted.duration, pasted.tone),
        (6000, source.duration, source.tone)
    );
    assert_ne!(pasted.id, source.id);
    assert_eq!(pasted.tuning, 0);
    assert_eq!(pasted.vibrato.length, 0.);
    assert_eq!(pasted.phoneme, None);
    assert!(pasted.expressions.is_empty());
    let p = app.part_mut().unwrap();
    p.notes[0].lyric = "ka".into();
    p.notes[1].lyric = "+".into();
    p.notes[2].lyric = "na".into();
    let ids = p.notes[..3].iter().map(|n| n.id).collect();
    app.select_notes(ids);
    press_key(&mut app, &ctx, Key::U, Modifiers::COMMAND);
    assert_eq!(app.part().unwrap().notes[0].lyric, "kana");
    assert_eq!(app.part().unwrap().notes[0].duration, 1440);
    assert_eq!(app.selected_notes, [source.id]);
}

#[test]
fn curve_replacement_preserves_default_outside_single_point() {
    for point in [(0, 30), (2000, 30)] {
        let original = model::Curve([point].into());
        let edited = original.replace_range(800, 1200, [(800, 50), (1200, 50)], (0, 100));
        for tick in (0..=795).chain(1205..=2100) {
            assert_eq!(edited.sample(tick), original.sample(tick), "tick {tick}");
        }
    }
}

#[test]
fn piano_and_arrangement_zoom_are_independent_and_clamp_at_start() {
    let mut app = FreeloidApp::default();
    app.piano_scroll = 2400.;
    app.arrangement_scroll = 3600.;
    let piano_width = 1200.;
    let arrangement_width = piano_width - 246.;
    let piano_center = app.piano_scroll + piano_width * 0.5 / app.piano_tick_width;

    app.zoom_time(true, 100., piano_width, 1.5);
    assert!(
        (app.piano_scroll + piano_width * 0.5 / app.piano_tick_width - piano_center).abs() < 0.1
    );
    assert_eq!(app.arrangement_scroll, 3600.);
    assert_eq!(app.arrangement_tick_width, 24. / 480.);

    app.piano_scroll = 0.;
    let arrangement_scale = app.arrangement_tick_width;
    app.zoom_time(true, 100., piano_width, 0.5);
    assert_eq!(app.piano_scroll, 0.);
    assert_eq!(app.arrangement_tick_width, arrangement_scale);

    app.arrangement_scroll = 0.;
    let piano_scale = app.piano_tick_width;
    app.zoom_time(false, 100., arrangement_width, 1.8);
    assert_eq!(app.piano_tick_width, piano_scale);
    assert_eq!(app.piano_scroll, 0.);
    assert_eq!(app.arrangement_scroll, 0.);
}

#[test]
fn playback_pitch_follow_uses_notes_in_the_nearest_time_quarter() {
    let mut app = FreeloidApp::default();
    app.project.tracks = vec![Track::new(
        "Singer".into(),
        vec![VoicePart {
            name: "Part".into(),
            notes: vec![
                Note::new(1000, 120, 60, "a".into()),
                Note::new(1120, 120, 62, "a".into()),
                Note::new(1240, 120, 64, "a".into()),
                Note::new(1360, 120, 66, "a".into()),
                Note::new(1480, 120, 68, "a".into()),
                Note::new(1500, 120, 24, "a".into()),
                Note::new(1800, 120, 36, "a".into()),
                Note::new(2200, 120, 108, "a".into()),
            ],
            ..Default::default()
        }],
    )];
    app.playhead = 1000.;
    let rows = 24.;
    let target = app.playback_pitch_target(1000., rows).unwrap();
    assert!((target - rows * 0.5 - 62.).abs() < 0.01);
}

#[test]
fn phonemizer_import_round_trip_and_extender_context() {
    use freeloid_engine_utau::phonemizer::Phonemizer;
    let source = r#"
tracks: [{track_name: Singer, singer: test-voicebank-id, phonemizer: OpenUtau.Plugin.Builtin.JapaneseVCVPhonemizer}]
voice_parts:
  - notes:
      - {position: 0, duration: 480, tone: 60, lyric: あ}
      - {position: 480, duration: 480, tone: 64, lyric: +}
      - {position: 960, duration: 480, tone: 67, lyric: な}
"#;
    let p = parse_ustx(source).unwrap();
    assert_eq!(p.tracks[0].phonemizer, Phonemizer::JapaneseVcv.id());
    assert_eq!(p.tracks[0].singer_id.as_deref(), Some("test-voicebank-id"));
    let p = Project::from_loid(&serde_yaml::to_string(&p).unwrap()).unwrap();
    let track = &p.tracks[0];
    let groups = track.phonemes(
        &track.voice_parts[0],
        None,
        &p.axis(),
        &p.expression_descriptors,
    );
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].notes, 0..2);
    assert_eq!(groups[0].alias, "あ");
    let mut yaml = serde_yaml::to_value(&p).unwrap();
    yaml["tracks"][0]
        .as_mapping_mut()
        .unwrap()
        .remove(serde_yaml::Value::String("phonemizer".into()));
    let legacy = Project::from_loid(&serde_yaml::to_string(&yaml).unwrap()).unwrap();
    assert_eq!(legacy.tracks[0].phonemizer, Phonemizer::Default.id());
}

#[test]
fn project_singer_resolution_adopts_voicebank_default_phonemizer() {
    use freeloid_engine_utau::phonemizer::Phonemizer;

    let fixture_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(format!("app-vcv-fixture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fixture_root);
    std::fs::create_dir_all(&fixture_root).unwrap();
    std::fs::write(fixture_root.join("character.txt"), "name=VCV Fixture\n").unwrap();
    let mut bank = freeloid_engine_utau::load_installed_voicebank(&fixture_root).unwrap();
    let mut app = FreeloidApp::default();
    let root = app.voicebank_dir().join("utau-vcv-fixture");
    bank.root = root.clone();
    bank.info.default_phonemizer = Some(Phonemizer::JapaneseVcv.id().into());
    app.voicebanks.push(bank);
    let _ = std::fs::remove_dir_all(&fixture_root);
    let track = &mut app.project.tracks[0];
    track.engine_id = model::UTAU_ENGINE_ID.into();
    track.voicebank_name = Some("VCV Fixture".into());
    track.singer_name = Some("VCV Fixture".into());
    track.singer_id = Some("VCV Fixture".into());
    track.phonemizer = Phonemizer::Default.id().into();

    app.resolve_project_singers();

    let track = &app.project.tracks[0];
    assert_eq!(track.voicebank_path.as_deref(), root.to_str());
    assert_eq!(track.phonemizer, Phonemizer::JapaneseVcv.id());

    let track = &mut app.project.tracks[0];
    track.phonemizer = Phonemizer::Default.id().into();
    app.voicebanks[0].info.default_phonemizer = None;
    app.resolve_project_singers();
    assert_eq!(app.project.tracks[0].phonemizer, Phonemizer::Default.id());
}

#[test]
fn per_note_phonemizer_override_selects_its_voicebank_alias() {
    use freeloid_engine_utau::phonemizer::Phonemizer;

    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(model::new_id().to_string());
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("character.txt"), "name=phonemizer-fixture\n").unwrap();
    std::fs::write(
        root.join("oto.ini"),
        "- あ.wav=- あ,0,0,0,0,0\na な.wav=a な,0,0,0,0,0\n",
    )
    .unwrap();
    std::fs::write(root.join("- あ.wav"), []).unwrap();
    std::fs::write(root.join("a な.wav"), []).unwrap();
    let bank = freeloid_engine_utau::load_installed_voicebank(&root).unwrap();
    let mut project = Project::default();
    let part = &mut project.tracks[0].voice_parts[0];
    part.notes = vec![
        Note::new(0, 480, 60, "あ".into()),
        Note::new(480, 480, 62, "な".into()),
    ];
    part.notes[1].phonemizer = Some(Phonemizer::JapaneseVcv.id().into());
    let aliases = project.tracks[0].phonemes(
        &project.tracks[0].voice_parts[0],
        Some(&bank),
        &project.axis(),
        &project.expression_descriptors,
    );
    assert_eq!(aliases[1].alias, "a な");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn japanese_cvvc_generates_and_maps_the_indexed_vc_phone() {
    use freeloid_engine_utau::phonemizer::Phonemizer;

    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(model::new_id().to_string());
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("character.txt"), "name=cvvc-fixture\n").unwrap();
    std::fs::write(
        root.join("oto.ini"),
        "- あ.wav=- あ,0,0,0,0,0\na k2.wav=a k2,0,0,0,0,0\nか.wav=か,0,0,0,120,0\n",
    )
    .unwrap();
    for name in ["- あ.wav", "a k2.wav", "か.wav"] {
        std::fs::write(root.join(name), []).unwrap();
    }
    let bank = freeloid_engine_utau::load_installed_voicebank(&root).unwrap();
    let mut project = Project::default();
    let axis = project.axis();
    let track = &mut project.tracks[0];
    track.phonemizer = Phonemizer::JapaneseCvvc.id().into();
    track.voicebank_path = Some(root.to_string_lossy().into_owned());
    track.voice_parts[0].notes = vec![
        Note::new(0, 240, 60, "あ".into()),
        Note::new(240, 240, 60, "+".into()),
        Note::new(480, 480, 60, "か".into()),
    ];
    track.voice_parts[0].notes[0].set_phoneme_expression(1, "alt", Some(2));
    let track = &project.tracks[0];
    let phones = track.phonemes(
        &track.voice_parts[0],
        Some(&bank),
        &project.axis(),
        &project.expression_descriptors,
    );
    let vc = phones
        .iter()
        .find(|phone| phone.phoneme_index == 1)
        .unwrap();
    assert_eq!(vc.alias, "a k2");
    assert_eq!(vc.notes, 0..2);
    assert_eq!(vc.offset, 365);

    let track = &mut project.tracks[0];
    track.voice_parts[0].notes[2].position = 481;
    assert!(
        track
            .phonemes(
                &track.voice_parts[0],
                Some(&bank),
                &axis,
                &project.expression_descriptors
            )
            .iter()
            .all(|phone| phone.phoneme_index != 1)
    );
    track.voice_parts[0].notes[2].position = 470;
    assert!(
        track
            .phonemes(
                &track.voice_parts[0],
                Some(&bank),
                &axis,
                &project.expression_descriptors
            )
            .iter()
            .all(|phone| phone.phoneme_index != 1)
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn ustx_wave_parts_import_with_relative_paths_and_skip_trim() {
    let project = parse_ustx_at(r#"
wave_parts:
  - {track_no: 0, position: 480, relative_path: audio/guide.wav, file_duration_ms: 1000, skip: 120, trim: 120, fadein: 60, fadeout: 60}
"#, Some(std::path::Path::new("song"))).unwrap();
    let audio = &project.tracks[0].audio_parts[0];
    assert_eq!(audio.position, 480);
    assert!((audio.source_offset_ms - 125.).abs() < 1e-9);
    assert_eq!(
        std::path::Path::new(&audio.path),
        std::path::Path::new("song").join("audio").join("guide.wav")
    );
    assert_eq!(audio.fade_in, 60);
    assert_eq!(audio.fade_out, 60);
    assert_eq!(audio.duration, 720);
    assert_eq!(project.end(), 1200);
}

#[test]
fn ustx_expression_descriptors_import_project_defaults_and_track_overrides() {
    let project = parse_ustx(
        r#"
expressions:
  userexp: {name: project-range, abbr: userexp, type: 0, min: -5, max: 5, defaultValue: 1}
tracks:
  - name: Vocal
    TrackExpressions:
      - {name: track-curve, abbr: userexp, type: 2, min: -20, max: 20}
voice_parts:
  - track_no: 0
    notes: [{position: 0, duration: 480, tone: 60, lyric: a}]
"#,
    )
    .unwrap();
    let project_descriptor = &project.expression_descriptors["userexp"];
    assert_eq!(project_descriptor.name, "project-range");
    assert_eq!((project_descriptor.min, project_descriptor.max), (-5., 5.));
    let track_descriptor = &project.tracks[0].expression_descriptors[0];
    assert_eq!(track_descriptor.abbr, "userexp");
    assert_eq!(track_descriptor.type_code, 2);
    assert_eq!((track_descriptor.min, track_descriptor.max), (-20., 20.));
    let round_trip = Project::from_loid(&serde_yaml::to_string(&project).unwrap()).unwrap();
    assert_eq!(
        round_trip.expression_descriptors["userexp"],
        *project_descriptor
    );
    assert_eq!(
        round_trip.tracks[0].expression_descriptors,
        project.tracks[0].expression_descriptors
    );
}

#[test]
fn ustx_wave_part_duration_and_trim_follow_tempo_map() {
    let project = parse_ustx_at(
        r#"
tempos:
  - {position: 0, bpm: 120}
  - {position: 960, bpm: 60}
wave_parts:
  - {track_no: 0, position: 1000, relative_path: guide.wav, file_duration_ms: 1000, skip: 120, trim: 240}
"#,
        Some(std::path::Path::new("song")),
    )
    .unwrap();
    let axis = project.axis();
    let wave = &project.tracks[0].audio_parts[0];
    let start_ms = axis.ms(880.);
    let file_end = axis.tick(start_ms + 1000.).round() as i32;
    let expected_end = file_end - 240;
    assert_eq!(wave.duration, expected_end - 1000);
    assert!((wave.trim_end_ms - axis.elapsed(expected_end, file_end) as f64).abs() < 1e-8);
}

#[test]
fn two_phase_pitch_is_cancelable_and_commits_on_confirmation() {
    for (button, commit) in [
        (PointerButton::Secondary, false),
        (PointerButton::Primary, true),
    ] {
        let mut app = FreeloidApp::default();
        app.piano_tool = PianoTool::PitchSineWave;
        let ctx = egui::Context::default();
        let a = pos2(92., 316.);
        let b = pos2(156., 316.);
        let c = b - vec2(0., 25.);
        for events in [
            vec![],
            vec![
                Event::PointerMoved(a),
                click_at(a, true, PointerButton::Primary),
            ],
            vec![Event::PointerMoved(b)],
            vec![click_at(b, false, PointerButton::Primary)],
            vec![Event::PointerMoved(c)],
        ] {
            piano_input(&mut app, &ctx, events);
            assert!(app.part().unwrap().curves.is_empty());
        }
        for pressed in [true, false] {
            piano_input(&mut app, &ctx, vec![click_at(c, pressed, button)]);
        }
        let part = app.part().unwrap();
        if commit {
            assert_eq!(part.curve("pitd", 150), 150.);
        } else {
            assert!(part.curves.is_empty());
        }
    }
}
use egui::{Event, Modifiers, PointerButton, pos2, vec2};

#[test]
fn ustx_round_trip_preserves_timing_pitch_and_curves() {
    let mut p = parse_ustx(
        r#"
tempos: [{position: 0, bpm: 60}]
time_signatures: [{bar_position: 0, numerator: 6, denominator: 8}]
voice_parts:
  - position: 1440
    track_no: 0
    duration: 1440
    notes:
      - position: 120
        duration: 240
        tone: 60
        pitch:
          snap_first: false
          data: [{x: -50, y: -10, shape: l}, {x: 50, y: 10}]
        vibrato: {length: 25, period: 120, depth: 50}
        phoneme_expressions: [{index: 0, abbr: vol, value: 75}, {index: 0, abbr: atk, value: 250}, {index: 1, abbr: vel, value: 255}]
        phoneme_overrides: [{index: 0, phoneme: ka, offset: 30, preutterDelta: 12, attackTimeDelta: 4, releaseTimeDelta: 6}, {index: 1, phoneme: ki, offset: 20, preutterDelta: 2.5, overlapDelta: -1.5, attackTimeDelta: 4, releaseTimeDelta: 6}]
        phonemizer: OpenUtau.Plugin.Builtin.JapaneseVCVPhonemizer
    curves: [{abbr: pitd, xs: [120, 140], ys: [10, 50]}]
"#,
    )
    .unwrap();
    assert_eq!(p.bar(), 1440);
    assert_eq!(p.end(), 2880);
    let part = &p.tracks[0].voice_parts[0];
    let n = &part.notes[0];
    assert_eq!(part.position + n.position, 1560);
    assert_eq!(n.pitch_curve[0].x, -50.);
    assert_eq!(n.pitch_cents(-25.), -50.);
    assert_eq!(n.expressions["vol"], 75);
    assert_eq!(n.phoneme.as_deref(), Some("ka"));
    let groups = p.tracks[0].phonemes(part, None, &p.axis(), &p.expression_descriptors);
    let first = groups
        .iter()
        .find(|group| group.phoneme_index == 0)
        .unwrap();
    assert_eq!(first.offset, 30);
    assert_eq!(first.preutter_delta, Some(12.));
    assert_eq!(first.attack_time_delta, Some(4.));
    assert_eq!(first.release_time_delta, Some(6.));
    assert_eq!(groups.len(), 1);
    assert_eq!(n.expressions["atk"], 200);
    assert_eq!(n.phoneme_expressions[&1]["vel"], 200);
    assert_eq!(n.phoneme_overrides[&1].phoneme.as_deref(), Some("ki"));
    assert_eq!(n.phoneme_overrides[&1].offset, Some(20));
    assert_eq!(n.phoneme_overrides[&1].preutter_delta, Some(2.5));
    assert_eq!(n.phoneme_overrides[&1].overlap_delta, Some(-1.5));
    assert_eq!(n.phoneme_overrides[&1].attack_time_delta, Some(4.));
    assert_eq!(n.phoneme_overrides[&1].release_time_delta, Some(6.));
    assert_eq!(
        n.phonemizer.as_deref(),
        Some("OpenUtau.Plugin.Builtin.JapaneseVCVPhonemizer")
    );
    assert_eq!(n.vibrato.depth, 50.);
    assert!((part.cents(n, 130, &p.axis()) - 71.66667).abs() < 0.01);
    p.bpm = 120.;
    assert!((part.cents(n, 130, &p.axis()) - 50.83333).abs() < 0.01);
    assert_eq!(
        Project::from_loid(&serde_yaml::to_string(&p).unwrap()).unwrap(),
        p
    );
}

#[test]
fn ustx_export_round_trips_project_model_through_loid() {
    let mut project = parse_ustx(
        r#"
name: USTX export check
tempos: [{position: 0, bpm: 123}, {position: 960, bpm: 98}]
time_signatures: [{bar_position: 0, beat_per_bar: 6, beat_unit: 8}]
tracks:
  - track_name: Lead
    phonemizer: OpenUtau.Plugin.Builtin.JapaneseVCVPhonemizer
voice_parts:
  - track_no: 0
    name: Verse
    position: 240
    duration: 720
    notes:
      - position: 120
        duration: 360
        tone: 64
        lyric: la
        pitch: {snap_first: false, data: [{x: -50, y: -10}, {x: 50, y: 10}]}
        vibrato: {length: 25, period: 120, depth: 50}
        phoneme_expressions: [{index: 0, abbr: vol, value: 75}]
        phoneme_overrides: [{index: 0, phoneme: la, offset: 12}]
    curves: [{abbr: pitd, xs: [120, 140], ys: [10, 50]}]
"#,
    )
    .unwrap();
    project.name = "USTX export check".into();

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("ustx", &restored).unwrap();
    let exported_yaml = std::str::from_utf8(&bytes).unwrap();
    let exported: serde_yaml::Value = serde_yaml::from_str(exported_yaml).unwrap();
    assert_eq!(
        exported["time_signatures"][0]["beat_per_bar"].as_i64(),
        Some(6)
    );
    assert_eq!(
        exported["time_signatures"][0]["beat_unit"].as_i64(),
        Some(8)
    );

    let imported = parse_ustx(exported_yaml).unwrap();
    assert_eq!(imported.name, restored.name);
    assert_eq!(imported.bpm, restored.bpm);
    assert_eq!(imported.tempos, restored.tempos);
    assert_eq!(imported.time_signature_numerator, 6);
    assert_eq!(imported.time_signature_denominator, 8);
    assert_eq!(imported.tracks[0].name, "Lead");
    assert_eq!(imported.tracks[0].phonemizer, restored.tracks[0].phonemizer);
    let part = &imported.tracks[0].voice_parts[0];
    let note = &part.notes[0];
    assert_eq!(
        (part.position, note.position, note.duration, note.tone),
        (240, 120, 360, 64)
    );
    assert_eq!(note.lyric, "la");
    assert_eq!(
        note.pitch_curve,
        restored.tracks[0].voice_parts[0].notes[0].pitch_curve
    );
    assert_eq!(
        note.vibrato,
        restored.tracks[0].voice_parts[0].notes[0].vibrato
    );
    assert_eq!(part.curves, restored.tracks[0].voice_parts[0].curves);
    assert_eq!(note.phoneme, Some("la".into()));
    assert_eq!(note.phoneme_overrides[&0].offset, Some(12));
}

#[test]
fn ufdata_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "UFData export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![VoicePart {
            name: "Verse".into(),
            position: 240,
            notes: vec![Note::new(120, 360, 64, "la".into())],
            ..Default::default()
        }],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("ufdata", &restored).unwrap();
    let imported = file_formats::import_ufdata_bytes(&bytes).unwrap();

    assert_eq!(imported.name, "UFData export check");
    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks.len(), 1);
    assert_eq!(imported.tracks[0].name, "Lead");
    let note = &imported.tracks[0].voice_parts[0].notes[0];
    assert_eq!((note.position, note.duration, note.tone), (360, 360, 64));
    assert_eq!(note.lyric, "la");
}

#[test]
fn vsqx_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "VSQX export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead & Choir".into(),
        vec![VoicePart {
            name: "Verse <1>".into(),
            position: 240,
            notes: vec![Note::new(120, 360, 64, "la & mi".into())],
            ..Default::default()
        }],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("vsqx", &restored).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains("Lead &amp; Choir"));
    let imported = file_formats::parse_vsqx(text).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead & Choir");
    let part = &imported.tracks[0].voice_parts[0];
    assert_eq!(part.name, "Part 1");
    let note = &part.notes[0];
    assert_eq!(
        (part.position, note.position, note.duration, note.tone),
        (240, 120, 360, 64)
    );
    assert_eq!(note.lyric, "la & mi");
}

#[test]
fn musicxml_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "Score & Song".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 4;
    project.time_signature_denominator = 4;
    project.meters.insert(1, (3, 4));
    project.tracks = vec![Track::new(
        "Lead <Voice>".into(),
        vec![VoicePart {
            name: "Verse".into(),
            position: 0,
            notes: vec![
                Note::new(120, 360, 61, "la & mi".into()),
                Note::new(600, 240, 64, "do".into()),
                Note::new(2040, 240, 67, "sol".into()),
            ],
            ..Default::default()
        }],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("musicxml", &restored).unwrap();
    let xml = std::str::from_utf8(&bytes).unwrap();
    assert!(xml.contains("Lead &lt;Voice&gt;"));
    let imported = file_formats::parse_musicxml_for_test(xml).unwrap();

    assert_eq!(imported.name, "Score & Song");
    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(imported.meters[&1], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead <Voice>");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (120, 360, 61)
    );
    assert_eq!(notes[0].lyric, "la & mi");
    assert_eq!(
        (notes[1].position, notes[1].duration, notes[1].tone),
        (600, 240, 64)
    );
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (2040, 240, 67)
    );
}

#[test]
fn s5p_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "S5P export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![VoicePart {
            name: "Verse".into(),
            position: 135,
            notes: vec![
                Note::new(137, 359, 64, "la".into()),
                Note::new(720, 480, 67, "mi".into()),
            ],
            ..Default::default()
        }],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("s5p", &restored).unwrap();
    let imported = file_formats::import_s5p_bytes(&bytes).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 2);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (272, 359, 64)
    );
    assert_eq!(
        (notes[1].position, notes[1].duration, notes[1].tone),
        (855, 480, 67)
    );
    assert_eq!(notes[0].lyric, "la");
}

#[test]
fn synthv_import_uses_quarter_note_blicks() {
    let svp = br#"{
        "version": 153,
        "time": {
            "tempo": [
                { "position": 0, "bpm": 120 },
                { "position": 2822400000, "bpm": 90 }
            ],
            "meter": [{ "index": 0, "numerator": 4, "denominator": 4 }]
        },
        "library": [{
            "uuid": "g",
            "notes": [{ "onset": 1411200000, "duration": 705600000, "pitch": 62, "lyrics": "re" }]
        }],
        "tracks": [{
            "name": "Lead",
            "mainGroup": {
                "uuid": "main",
                "notes": [{ "onset": 705600000, "duration": 1411200000, "pitch": 60, "lyrics": "a" }]
            },
            "mainRef": { "groupID": "main", "blickOffset": 0, "pitchOffset": 0 },
            "groups": [{ "groupID": "g", "blickOffset": 705600000, "pitchOffset": 0 }]
        }]
    }"#;
    let imported = file_formats::import_svp_bytes(svp).unwrap();
    assert_eq!(imported.bpm, 120.0);
    assert!((imported.tempos[&1920] - 90.0).abs() < 0.0001);
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 2);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (480, 960, 60)
    );
    assert_eq!(
        (notes[1].position, notes[1].duration, notes[1].tone),
        (1440, 480, 62)
    );

    let s5p = br#"{
        "tempo": [
            { "position": 0, "beatPerMinute": 120 },
            { "position": 2822400000, "beatPerMinute": 90 }
        ],
        "meter": [{ "measure": 0, "beatPerMeasure": 4, "beatGranularity": 4 }],
        "tracks": [{
            "name": "Lead",
            "notes": [{ "onset": 705600000, "duration": 1411200000, "pitch": 60, "lyric": "a" }]
        }]
    }"#;
    let imported = file_formats::import_s5p_bytes(s5p).unwrap();
    assert!((imported.tempos[&1920] - 90.0).abs() < 0.0001);
    let note = &imported.tracks[0].voice_parts[0].notes[0];
    assert_eq!((note.position, note.duration, note.tone), (480, 960, 60));
}

#[test]
fn svp_import_and_export_preserve_overrides_and_lyric_markers() {
    let svp = br#"{
        "version": 153,
        "time": {
            "tempo": [{ "position": 0, "bpm": 120 }],
            "meter": [{ "index": 0, "numerator": 4, "denominator": 4 }]
        },
        "tracks": [{
            "name": "Mixed",
            "mainGroup": {
                "uuid": "main",
                "notes": [
                    { "onset": 0, "duration": 352800000, "pitch": 60, "lyrics": "de", "musicalType": "singing" },
                    { "onset": 705600000, "duration": 352800000, "pitch": 62, "lyrics": "dream", "musicalType": "singing", "attributes": { "languageOverride": "english", "phonesetOverride": "arpabet" } },
                    { "onset": 1411200000, "duration": 352800000, "pitch": 64, "lyrics": "magic", "musicalType": "rap", "systemAttributes": { "languageOverride": "english", "phonesetOverride": "arpabet" } },
                    { "onset": 2116800000, "duration": 352800000, "pitch": 65, "lyrics": "-", "musicalType": "singing" },
                    { "onset": 2822400000, "duration": 352800000, "pitch": 67, "lyrics": ".a", "musicalType": "singing" },
                    { "onset": 3528000000, "duration": 352800000, "pitch": 69, "lyrics": "inst", "musicalType": "instrumental" }
                ]
            },
            "mainRef": { "groupID": "main", "blickOffset": 0, "pitchOffset": 0 },
            "groups": []
        }]
    }"#;
    let imported = file_formats::import_svp_bytes(svp).unwrap();
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 5);
    assert_eq!(notes[0].lyric, "de");
    assert_eq!(notes[0].engine_settings.synthv_language_override, None);
    assert_eq!(notes[0].engine_settings.synthv_phoneset_override, None);
    assert_eq!(
        notes[1].engine_settings.synthv_language_override.as_deref(),
        Some("english")
    );
    assert_eq!(
        notes[1].engine_settings.synthv_phoneset_override.as_deref(),
        Some("arpabet")
    );
    assert_eq!(
        notes[2].engine_settings.synthv_language_override.as_deref(),
        Some("english")
    );
    assert_eq!(
        notes[2].engine_settings.synthv_phoneset_override.as_deref(),
        Some("arpabet")
    );
    assert_eq!(notes[3].lyric, "+~");
    assert_eq!(notes[4].lyric, "[a]");

    let bytes = file_formats::export_for_extension("svp", &imported).unwrap();
    let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let exported_notes = document["tracks"][0]["mainGroup"]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(exported_notes.len(), 5);
    assert_eq!(
        exported_notes[1]["attributes"]["languageOverride"],
        "english"
    );
    assert_eq!(
        exported_notes[1]["systemAttributes"]["phonesetOverride"],
        "arpabet"
    );
    let round_tripped = file_formats::import_svp_bytes(&bytes).unwrap();
    let notes = &round_tripped.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 5);
    assert_eq!(
        notes[1].engine_settings.synthv_language_override.as_deref(),
        Some("english")
    );
    assert_eq!(
        notes[2].engine_settings.synthv_phoneset_override.as_deref(),
        Some("arpabet")
    );
    assert_eq!(notes[3].lyric, "+~");
    assert_eq!(notes[4].lyric, "[a]");
}

#[test]
fn svp_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "SVP export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![VoicePart {
            name: "Verse".into(),
            position: 135,
            notes: vec![
                Note::new(137, 359, 64, "la".into()),
                Note::new(720, 480, 67, "mi".into()),
            ],
            ..Default::default()
        }],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("svp", &restored).unwrap();
    let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let source_track = &document["tracks"][0];
    assert!(source_track["mainRef"]["groupID"].as_str().is_some());
    assert!(source_track["mainGroup"]["uuid"].as_str().is_some());
    assert_eq!(
        source_track["mainGroup"]["notes"][0]["musicalType"],
        "singing"
    );
    let imported = file_formats::import_svp_bytes(&bytes).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 2);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (272, 359, 64)
    );
    assert_eq!(
        (notes[1].position, notes[1].duration, notes[1].tone),
        (855, 480, 67)
    );
    assert_eq!(notes[0].lyric, "la");
}

#[test]
fn tlp_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "TLP export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![
            VoicePart {
                name: "Verse".into(),
                position: 120,
                notes: vec![
                    Note::new(135, 359, 64, "la".into()),
                    Note::new(720, 480, 67, "mi".into()),
                ],
                ..Default::default()
            },
            VoicePart {
                name: "Chorus".into(),
                position: 1920,
                notes: vec![Note::new(0, 240, 69, "do".into())],
                ..Default::default()
            },
        ],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("tlp", &restored).unwrap();
    let imported = file_formats::import_tlp_bytes(&bytes).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 64)
    );
    assert_eq!(
        (notes[1].position, notes[1].duration, notes[1].tone),
        (840, 480, 67)
    );
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 69)
    );
    assert_eq!(notes[0].lyric, "la");
}

#[test]
fn ccs_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "CCS export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead & Choir".into(),
        vec![
            VoicePart {
                name: "Verse".into(),
                position: 120,
                notes: vec![
                    Note::new(135, 359, 64, "la & mi".into()),
                    Note::new(720, 480, 67, "mi".into()),
                ],
                ..Default::default()
            },
            VoicePart {
                name: "Chorus".into(),
                position: 1920,
                notes: vec![Note::new(0, 240, 69, "do".into())],
                ..Default::default()
            },
        ],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("ccs", &restored).unwrap();
    let xml = std::str::from_utf8(&bytes).unwrap();
    assert!(xml.contains("Name=\"Lead &amp; Choir\""));
    assert!(xml.contains("Lyric=\"la &amp; mi\""));
    let imported = file_formats::parse_ccs_for_test(xml).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead & Choir");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 64)
    );
    assert_eq!(notes[0].lyric, "la & mi");
    assert_eq!(notes[1].lyric, "mi");
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 69)
    );
}

#[test]
fn vpr_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "VPR export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![
            VoicePart {
                name: "Verse".into(),
                position: 120,
                notes: vec![
                    Note::new(135, 359, 64, "la".into()),
                    Note::new(720, 480, 67, "mi".into()),
                ],
                ..Default::default()
            },
            VoicePart {
                name: "Chorus".into(),
                position: 1920,
                notes: vec![Note::new(0, 240, 69, "do".into())],
                ..Default::default()
            },
        ],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("vpr", &restored).unwrap();
    let imported = file_formats::import_vpr_bytes(&bytes).unwrap();

    assert_eq!(imported.name, "VPR export check");
    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 64)
    );
    assert_eq!(
        (notes[1].position, notes[1].duration, notes[1].tone),
        (840, 480, 67)
    );
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 69)
    );
    assert_eq!(notes[0].lyric, "la");
}

#[test]
fn ppsf_export_round_trips_notes_and_timing_through_loid() {
    let mut project = Project::default();
    project.name = "PPSF export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![
            VoicePart {
                name: "Verse".into(),
                position: 120,
                notes: vec![
                    Note::new(135, 359, 64, "la".into()),
                    Note::new(720, 480, 67, "mi".into()),
                ],
                ..Default::default()
            },
            VoicePart {
                name: "Chorus".into(),
                position: 1920,
                notes: vec![Note::new(0, 240, 69, "do".into())],
                ..Default::default()
            },
        ],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("ppsf", &restored).unwrap();
    let imported = file_formats::import_ppsf_bytes(&bytes).unwrap();

    assert_eq!(imported.name, "PPSF export check");
    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 64)
    );
    assert_eq!(
        (notes[1].position, notes[1].duration, notes[1].tone),
        (840, 480, 67)
    );
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 69)
    );
}

#[test]
fn vspx_export_round_trips_notes_and_tempo_through_loid() {
    let mut project = Project::default();
    project.name = "VSPX export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.tracks = vec![Track::new(
        "Lead & Choir".into(),
        vec![
            VoicePart {
                name: "Verse".into(),
                position: 120,
                notes: vec![
                    Note::new(135, 359, 61, "la <one>".into()),
                    Note::new(720, 480, 67, "mi".into()),
                ],
                ..Default::default()
            },
            VoicePart {
                name: "Chorus".into(),
                position: 1920,
                notes: vec![Note::new(0, 240, 69, "do".into())],
                ..Default::default()
            },
        ],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("vspx", &restored).unwrap();
    let xml = std::str::from_utf8(&bytes).unwrap();
    assert!(xml.contains("Lead &amp; Choir"));
    assert!(xml.contains("la &lt;one&gt;"));
    let imported = file_formats::parse_vspx_for_test(xml).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(imported.tracks[0].name, "Lead & Choir");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 61)
    );
    assert_eq!(notes[0].lyric, "la <one>");
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 69)
    );
}

#[test]
fn tssln_export_round_trips_notes_and_tempo_through_loid() {
    let mut project = Project::default();
    project.name = "TSSln export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.tracks = vec![
        Track::new(
            "主旋律".into(),
            vec![
                VoicePart {
                    name: "Verse".into(),
                    position: 120,
                    notes: vec![
                        Note::new(135, 359, 64, "ら".into()),
                        Note::new(720, 480, 67, "mi".into()),
                    ],
                    ..Default::default()
                },
                VoicePart {
                    name: "Chorus".into(),
                    position: 1920,
                    notes: vec![Note::new(0, 240, 61, "la".into())],
                    ..Default::default()
                },
            ],
        ),
        Track::new(
            "Second".into(),
            vec![VoicePart {
                notes: vec![Note::new(480, 240, 72, "do".into())],
                ..Default::default()
            }],
        ),
    ];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("tssln", &restored).unwrap();
    let imported = file_formats::import_tssln_bytes(&bytes).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(imported.tracks.len(), 2);
    assert_eq!(imported.tracks[0].name, "主旋律");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 64)
    );
    assert_eq!(notes[0].lyric, "ら");
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 61)
    );
    assert_eq!(imported.tracks[1].name, "Second");
    let second_note = &imported.tracks[1].voice_parts[0].notes[0];
    assert_eq!(
        (second_note.position, second_note.duration, second_note.tone),
        (480, 240, 72)
    );
}

#[test]
fn dv_export_round_trips_notes_tempo_and_meter_through_loid() {
    let mut project = Project::default();
    project.name = "DV export check".into();
    project.bpm = 123.0;
    project.tempos.insert(960, 98.0);
    project.time_signature_numerator = 6;
    project.time_signature_denominator = 8;
    project.meters.insert(2, (3, 4));
    project.tracks = vec![Track::new(
        "Lead".into(),
        vec![
            VoicePart {
                name: "Verse".into(),
                position: 120,
                notes: vec![
                    Note::new(135, 359, 64, "la".into()),
                    Note::new(720, 480, 67, "mi".into()),
                ],
                ..Default::default()
            },
            VoicePart {
                name: "Chorus".into(),
                position: 1920,
                notes: vec![Note::new(0, 240, 69, "do".into())],
                ..Default::default()
            },
        ],
    )];

    let loid = serde_yaml::to_string(&project).unwrap();
    let restored = Project::from_loid(&loid).unwrap();
    assert_eq!(project, restored);
    let bytes = file_formats::export_for_extension("dv", &restored).unwrap();
    let imported = file_formats::import_dv_bytes(&bytes).unwrap();

    assert!((imported.bpm - 123.0).abs() < 0.0001);
    assert!((imported.tempos[&960] - 98.0).abs() < 0.0001);
    assert_eq!(
        (
            imported.time_signature_numerator,
            imported.time_signature_denominator
        ),
        (6, 8)
    );
    assert_eq!(imported.meters[&2], (3, 4));
    assert_eq!(imported.tracks[0].name, "Lead");
    let notes = &imported.tracks[0].voice_parts[0].notes;
    assert_eq!(notes.len(), 3);
    assert_eq!(
        (notes[0].position, notes[0].duration, notes[0].tone),
        (255, 359, 64)
    );
    assert_eq!(notes[0].lyric, "la");
    assert_eq!(
        (notes[2].position, notes[2].duration, notes[2].tone),
        (1920, 240, 69)
    );
}

#[test]
fn indexed_phoneme_expression_edits_preserve_other_indices() {
    let mut note = Note::new(0, 120, 60, "ka".into());
    note.set_phoneme_expression(0, "vel", Some(80));
    note.set_phoneme_expression(1, "vel", Some(120));
    note.set_phoneme_expression(1, "vel", Some(140));
    assert_eq!(note.phoneme_expression(0, "vel"), Some(80));
    assert_eq!(note.phoneme_expression(1, "vel"), Some(140));
    note.set_phoneme_expression(1, "vel", None);
    assert_eq!(note.phoneme_expression(1, "vel"), None);
    assert_eq!(note.phoneme_expression(0, "vel"), Some(80));
}

#[test]
fn phonemizer_expression_is_sparse_and_user_override_wins_without_serializing_suggestion() {
    let mut note = Note::new(0, 480, 60, "あ".into());
    note.phonemizer_expressions
        .entry(1)
        .or_default()
        .insert("vel".into(), 80);
    assert_eq!(note.phoneme_expression(0, "vel"), None);
    assert_eq!(note.phoneme_expression(1, "vel"), Some(80));
    assert!(!note.phoneme_expression_overridden(1, "vel"));

    note.set_phoneme_expression(1, "vel", Some(120));
    assert_eq!(note.phoneme_expression(1, "vel"), Some(120));
    assert!(note.phoneme_expression_overridden(1, "vel"));
    note.set_phoneme_expression(1, "vel", None);
    assert_eq!(note.phoneme_expression(1, "vel"), Some(80));

    let serialized = serde_yaml::to_string(&note).unwrap();
    assert!(!serialized.contains("phonemizer_expressions"));
}

#[test]
fn generated_phoneme_expression_flows_to_effective_value_but_not_override_state() {
    let note = Note::new(0, 480, 60, "あ".into());
    let group = model::PhonemeGroup {
        notes: 0..1,
        phoneme_index: 1,
        alias: "a".into(),
        offset: 0,
        preutter_delta: None,
        overlap_delta: None,
        attack_time_delta: None,
        release_time_delta: None,
        phonemizer_expressions: [("vel".to_owned(), 82.5)].into_iter().collect(),
        driven_expressions: Default::default(),
    };
    assert_eq!(group.expression(&note, "vel"), Some(82.5));
    assert!(!note.phoneme_expression_overridden(1, "vel"));
    let mut edited = note;
    edited.set_phoneme_expression(1, "vel", Some(120));
    assert_eq!(group.expression(&edited, "vel"), Some(120.));
}

#[test]
fn legacy_point_and_contiguous_notes() {
    let mut p = Project::demo();
    let mut doc = serde_yaml::to_value(&p).unwrap();
    doc["tracks"][0]["voice_parts"][0]["notes"][0]["pitch_curve"] =
        serde_yaml::from_str("[{position: 120, deviation: -5}]").unwrap();
    p = Project::from_loid(&serde_yaml::to_string(&doc).unwrap()).unwrap();
    let part = &mut p.tracks[0].voice_parts[0];
    assert!((part.notes[0].pitch_curve[0].x - 125.).abs() < 0.001);
    assert_eq!(part.notes[0].pitch_cents(125.), -50.);
    assert_eq!(part.notes[1].pitch_curve[0].y, -20.);
    part.notes[0].duration -= 1;
    part.validate_pitch();
    assert_eq!(part.notes[1].pitch_curve[0].y, 0.);
}

#[test]
fn pitch_drag_across_two_notes_keeps_point_data() {
    let mut app = FreeloidApp::default();
    app.piano_tool = PianoTool::PitchLine;
    app.show_expressions = false;
    app.show_phonemes = false;
    let before = app.part().unwrap().clone();
    let ctx = egui::Context::default();
    let start = pos2(124., 316.);
    let end = pos2(252., 268.);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for events in [
        vec![],
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(pos2(360., 289.))],
        vec![Event::PointerMoved(end)],
        vec![button(end, false)],
    ] {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1024., 640.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.piano_roll(ui))
            .textures_delta
            .clear();
    }
    let part = app.part().unwrap();
    assert_eq!(part.notes, before.notes);
    assert!(part.curves.contains_key("pitd"));
    assert!((part.curve("pitd", 360) - 50.).abs() < 2.);
    assert!((part.curve("pitd", 600) + 50.).abs() < 2.);
    assert_eq!(part.curve("pitd", 800), 0.);
}

#[test]
fn extending_note_edge_moves_adjacent_note_boundary() {
    let mut app = FreeloidApp::default();
    app.show_expressions = false;
    app.show_phonemes = false;
    let start = pos2(185., 316.);
    let end = pos2(218., 316.);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let ctx = egui::Context::default();
    for events in [
        vec![],
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(end)],
        vec![button(end, false)],
    ] {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1024., 640.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.piano_roll(ui))
            .textures_delta
            .clear();
    }
    let notes = &app.part().unwrap().notes;
    assert_eq!(notes[0].duration, 600);
    assert_eq!(notes[1].position, 600);
    assert_eq!(notes[1].duration, 360);
}
#[test]
#[ignore = "requires SYNTHV_BENCHMARK_DIR and SYNTHV_REFERENCE_VOICE; renders the complete reference MIDI"]
fn synthv_matches_synthv_benchmark() {
    use std::path::PathBuf;
    let benchmark = PathBuf::from(std::env::var("SYNTHV_BENCHMARK_DIR").unwrap());
    let voice = std::env::var("SYNTHV_REFERENCE_VOICE").unwrap();
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("results/synthv-reference");
    std::fs::create_dir_all(&output).unwrap();
    let source = std::fs::read(benchmark.join("source.mid")).unwrap();
    let mut project = import_midi_bytes(&source).unwrap();
    let engine = freeloid_engine_synthv::SynthEngine::load(std::path::Path::new(&voice)).unwrap();
    let score: serde_json::Value =
        serde_json::from_slice(&std::fs::read(benchmark.join("score.svp")).unwrap()).unwrap();
    let mut mismatches = Vec::new();
    for (ti, track) in project.tracks.iter_mut().enumerate() {
        track.engine_id = model::SYNTHV_ENGINE_ID.into();
        track.voicebank_path = Some(voice.clone());
        let reference = score["tracks"][ti]["mainGroup"]["notes"]
            .as_array()
            .unwrap();
        assert_eq!(track.voice_parts[0].notes.len(), reference.len());
        for (ni, (note, expected)) in track.voice_parts[0].notes.iter().zip(reference).enumerate() {
            assert_eq!(
                note.position as i64 * 1_470_000,
                expected["onset"].as_i64().unwrap()
            );
            assert_eq!(
                note.duration as i64 * 1_470_000,
                expected["duration"].as_i64().unwrap()
            );
            assert_eq!(note.tone as i64, expected["pitch"].as_i64().unwrap());
            if let Some(phones) = expected["phonemes"].as_str() {
                let actual =
                    audio::synthv_lyric_phones(&note.lyric, engine.phoneme_sets()).unwrap();
                if actual.join(" ") != phones {
                    mismatches.push(serde_json::json!({
                        "track": ti, "note": ni, "lyric": note.lyric,
                        "expected": phones, "actual": actual,
                    }));
                }
            }
        }
    }
    std::fs::write(
        output.join("pronunciation-differences.json"),
        serde_json::to_vec_pretty(&mismatches).unwrap(),
    )
    .unwrap();
    assert!(
        mismatches.is_empty(),
        "{} pronunciation differences; see results/synthv-reference",
        mismatches.len()
    );
    std::fs::write(
        output.join("benchmark.loid"),
        serde_json::to_vec_pretty(&project).unwrap(),
    )
    .unwrap();
    drop(engine);
    eprintln!(
        "All MIDI notes match benchmark positions, pitches and phonemes; rendering Freeloid export"
    );
    audio::export_wav(&project, &output.join("freeloid.wav")).unwrap();
    let mut reference = hound::WavReader::open(benchmark.join("render.wav")).unwrap();
    let mut actual = hound::WavReader::open(output.join("freeloid.wav")).unwrap();
    assert_eq!(reference.spec().sample_rate, actual.spec().sample_rate);
    let reference: Vec<f32> = reference.samples::<f32>().map(Result::unwrap).collect();
    let actual: Vec<f32> = actual.samples::<f32>().map(Result::unwrap).collect();
    let channels = 2;
    let frames = (actual.len() / channels).min(reference.len());
    let mut squared_error = 0.0;
    let mut max_error = 0.0f64;
    for (expected, frame) in reference[..frames]
        .iter()
        .zip(actual.chunks_exact(channels))
    {
        assert_eq!(frame[0], frame[1]);
        let error = *expected as f64 - frame[0] as f64;
        squared_error += error * error;
        max_error = max_error.max(error.abs());
    }
    let metrics = serde_json::json!({
        "reference_frames": reference.len(), "freeloid_frames": actual.len() / channels,
        "max_sample_error": max_error, "rms_error": (squared_error / frames as f64).sqrt(),
    });
    std::fs::write(
        output.join("comparison.json"),
        serde_json::to_vec_pretty(&metrics).unwrap(),
    )
    .unwrap();
    eprintln!("{metrics}");
    assert_eq!(reference.len(), actual.len() / channels);
    let cached_expected = actual
        .chunks_exact(channels)
        .map(|frame| frame[0])
        .collect::<Vec<_>>();
    audio::verify_cached_synthv_playback(&project, &cached_expected, 48_000);
    if max_error >= 1e-5 {
        let mut summed_stems = vec![0.0f32; reference.len()];
        for track_index in 0..project.tracks.len() {
            let mut solo_project = project.clone();
            for (index, track) in solo_project.tracks.iter_mut().enumerate() {
                track.mute = index != track_index;
                track.solo = index == track_index;
            }
            let stem_path = output.join(format!("track-{track_index}.wav"));
            audio::export_wav(&solo_project, &stem_path).unwrap();
            let mut stem = hound::WavReader::open(stem_path).unwrap();
            let stem: Vec<f32> = stem
                .samples::<f32>()
                .step_by(2)
                .map(Result::unwrap)
                .collect();
            assert_eq!(stem.len(), summed_stems.len());
            let mut stem_energy = 0.0f64;
            for (sum, rendered) in summed_stems.iter_mut().zip(stem) {
                *sum += rendered;
                stem_energy += f64::from(rendered).powi(2);
            }
            eprintln!(
                "track {track_index} cached stem RMS: {}",
                (stem_energy / reference.len() as f64).sqrt()
            );
        }
        let mut stem_sum_error = 0.0f64;
        let mut stem_sum_max = 0.0f32;
        for (sum, frame) in summed_stems.iter().zip(actual.chunks_exact(2)) {
            let difference = (*sum - frame[0]).abs();
            stem_sum_error += f64::from(difference).powi(2);
            stem_sum_max = stem_sum_max.max(difference);
        }
        eprintln!(
            "recombined cached stems: rms error {}, max error {stem_sum_max}",
            (stem_sum_error / reference.len() as f64).sqrt()
        );
        assert!(stem_sum_max < 1e-5, "cached SynthV stems did not recombine");
    }
    assert!(max_error < 1e-5, "Freeloid differs from SynthV: {metrics}");
}

#[test]
#[ignore = "requires V6_TEST_ARCHIVE pointing to a VOCALOID6 voicebank ZIP"]
fn v6_zip_import_and_export_wav_end_to_end() {
    let archive = PathBuf::from(std::env::var("V6_TEST_ARCHIVE").unwrap());
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(format!("v6-editor-export-{}", new_id()));
    let banks_dir = root.join("voicebanks");
    fs::create_dir_all(&banks_dir).unwrap();

    let installed =
        engine::install_voice_choice(model::V6_ENGINE_ID, &archive, &banks_dir, &mut |_| {})
            .unwrap();
    assert!(installed.voice.voice_path.join("v6.yaml").is_file());
    let scan = engine::scan_voice_choices(model::V6_ENGINE_ID, &banks_dir, &mut |_| {}).unwrap();
    assert!(!scan.voices.is_empty());
    assert!(
        scan.voices
            .iter()
            .all(|choice| choice.engine_id == model::V6_ENGINE_ID)
    );

    let mut track = model::Track::new(
        "VOCALOID6".into(),
        vec![model::VoicePart {
            name: "Voice Part".into(),
            notes: vec![Note::new(480, 960, 60, "あ".into())],
            ..Default::default()
        }],
    );
    engine::select(&mut track, model::V6_ENGINE_ID).unwrap();
    engine::assign_voice(
        &mut track,
        engine::VoiceAssignment {
            path: &installed.voice.voice_path.to_string_lossy(),
            name: &installed.voice.name,
            default_phonemizer: None,
        },
    )
    .unwrap();
    let project = Project {
        tracks: vec![track],
        ..Project::default()
    };
    let path = root.join("v6.wav");
    audio::export_wav(&project, &path).unwrap();

    let mut wav = hound::WavReader::open(&path).unwrap();
    assert_eq!(wav.spec().sample_rate, 44_100);
    assert_eq!(wav.spec().channels, 2);
    assert_eq!(wav.spec().sample_format, hound::SampleFormat::Float);
    let samples = wav.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
    assert!(!samples.is_empty());
    for frame in samples.chunks_exact(2) {
        assert_eq!(frame[0], frame[1], "VOCALOID6 is mono-compatible");
    }
    let peak = samples
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0, f32::max);
    assert!(peak > 0.001, "exported VOCALOID6 audio is silent");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn singer_picker_window_height_is_fixed() {
    let mut heights = Vec::new();
    for bank_count in [0usize, 4] {
        let mut app = FreeloidApp::default();
        app.voicebanks_scanned = true;
        app.synthv_banks_scanned = true;
        app.v6_banks_scanned = true;
        app.v7_banks_scanned = true;
        app.new_track_engine_id = model::SYNTHV_ENGINE_ID.into();
        app.synthv_banks = (0..bank_count)
            .map(|i| freeloid_engine_synthv::VoiceBank {
                root: PathBuf::from(format!("fake-{i}")),
                voice_path: PathBuf::from(format!("fake-{i}/voice.nofs")),
                name: format!("Voice {i}"),
                profile: None,
                portrait: None,
            })
            .collect();
        app.show_singer_picker = true;
        let ctx = egui::Context::default();
        crate::install_fonts(&ctx);
        let mut frame = eframe::Frame::_new_kittest();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 800.));
        let mut rect = None;
        for frame_index in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame_index as f64 / 60.),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                eframe::App::ui(&mut app, ui, &mut frame);
            });
            output.textures_delta.clear();
            rect = ctx.memory(|m| m.area_rect(egui::Id::unique("select_singer_modal")));
        }
        heights.push(
            rect.expect("singer picker window should be visible")
                .height(),
        );
    }
    for height in &heights {
        assert!(
            (height - 684.).abs() < 0.5,
            "singer picker height should be fixed at 684, got {heights:?}"
        );
    }
}

#[test]
fn v4_bank_icon_and_portrait_are_cropped() {
    use crate::app_assets::{save_cropped_bank_icon, save_cropped_bank_portrait};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/work")
        .join(format!("v4-art-{}", new_id()));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("wizard_image.png");
    let image = image::RgbaImage::from_pixel(164, 314, image::Rgba([200, 100, 50, 255]));
    image
        .save_with_format(&source, image::ImageFormat::Png)
        .unwrap();
    save_cropped_bank_portrait(&root, Some(&source)).unwrap();
    save_cropped_bank_icon(&root, Some(&source)).unwrap();
    let portrait = image::open(root.join("freeloid-portrait.png")).unwrap();
    assert_eq!((portrait.width(), portrait.height()), (164, 314));
    let icon = image::open(root.join("freeloid-icon.png")).unwrap();
    assert_eq!((icon.width(), icon.height()), (256, 256));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn eta_is_formatted_in_minutes_and_seconds() {
    assert_eq!(format_eta(Duration::ZERO), "0:00");
    assert_eq!(format_eta(Duration::from_millis(400)), "0:01");
    assert_eq!(format_eta(Duration::from_secs(59)), "0:59");
    assert_eq!(format_eta(Duration::from_secs(60)), "1:00");
    assert_eq!(format_eta(Duration::from_millis(61_200)), "1:02");
    assert_eq!(format_eta(Duration::from_secs(3_600)), "60:00");
}

#[test]
fn progress_eta_tracks_rate_and_handles_restarts() {
    let start = Instant::now();
    let mut eta = ProgressEta::default();
    assert_eq!(eta.update(0.25, start), None);
    assert_eq!(
        eta.update(0.5, start + Duration::from_secs(1)),
        Some(Duration::from_secs(2))
    );
    assert_eq!(eta.update(1.0, start + Duration::from_secs(2)), Some(Duration::ZERO));
    assert_eq!(eta.update(0.1, start + Duration::from_secs(3)), None);
}

#[test]
fn install_progress_window_keeps_fixed_size_for_different_labels() {
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(1200., 900.));
    let mut time = 0.0;
    let mut render = |label: &str, progress: f32| -> egui::Rect {
        let mut rect = None;
        for _ in 0..2 {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                rect = crate::app_ui::show_install_progress_window(
                    ui.ctx(),
                    "test_install_progress",
                    "Installing".into(),
                    label.to_owned(),
                    progress,
                );
            });
            output.textures_delta.clear();
        }
        rect.expect("progress window rect")
    };
    let short = render("Unpacked 1% · ~2:00 left", 0.01);
    let long = render(
        "Unpacked 100% · very long label repeated repeated repeated repeated repeated repeated repeated repeated repeated repeated",
        0.99,
    );
    assert!(
        (short.width() - long.width()).abs() < 0.5
            && (short.height() - long.height()).abs() < 0.5,
        "progress window resized with label: short={short:?} long={long:?}"
    );
    let expected = crate::app_ui::INSTALL_PROGRESS_WINDOW_SIZE;
    assert!(
        (short.width() - expected.x).abs() < 1.0 && (short.height() - expected.y).abs() < 1.0,
        "progress window should keep its fixed size: rect={short:?} expected={expected:?}"
    );
}

