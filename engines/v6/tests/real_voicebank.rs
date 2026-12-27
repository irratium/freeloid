//! Real-archive integration check.
//!
//! Run with a local VOCALOID6 voicebank archive:
//! `V6_VOICEBANK_ARCHIVE=/path/to/bank.zip cargo test -p freeloid-engine-v6 --test real_voicebank -- --ignored --nocapture`
//! Optionally set `V6_MIN_BANKS=20` for a multi-bank collection.

use std::fs;
use std::path::PathBuf;

use freeloid_engine_v6::{
    PhraseNoteInput, VoiceBank, install_voice_archive_with_status, load_cached, scan_voice_banks,
};

#[test]
#[ignore = "requires a local VOCALOID6 voicebank archive via V6_VOICEBANK_ARCHIVE"]
fn imports_and_renders_a_real_voicebank_archive() {
    let archive = PathBuf::from(
        std::env::var_os("V6_VOICEBANK_ARCHIVE")
            .expect("set V6_VOICEBANK_ARCHIVE to a VOCALOID6 voicebank ZIP"),
    );
    assert!(archive.is_file(), "archive not found: {}", archive.display());
    assert!(freeloid_engine_v6::archive_is_v6(&archive));
    let min_banks: usize = std::env::var("V6_MIN_BANKS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/work")
        .join(format!("v6-real-bank-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let banks_dir = root.join("voicebanks");
    let (banks, already_installed) =
        install_voice_archive_with_status(&archive, &banks_dir).unwrap();
    assert!(!already_installed);
    assert!(
        banks.len() >= min_banks,
        "expected at least {min_banks} banks, installed {}",
        banks.len()
    );
    let scanned = scan_voice_banks(&banks_dir);
    assert_eq!(scanned.len(), banks.len());
    assert!(scanned.iter().all(|bank| VoiceBank::from_voice_path(bank.voice_path.clone()).is_some()));

    let bank = &scanned[0];
    println!(
        "bank: {} ({}) language={} root={}",
        bank.name,
        bank.bank_id,
        bank.language,
        bank.root.display()
    );
    let settings = freeloid_engine_v6::voice_settings(&bank.voice_path).unwrap();
    println!(
        "settings: languages={:?}, voices={}",
        settings.languages,
        settings.voices.len()
    );
    assert!(!settings.languages.is_empty());
    let engine = load_cached(&bank.voice_path).expect("load real VOCALOID6 voice");
    if settings
        .languages
        .iter()
        .any(|language| language == "english")
    {
        let auto = engine
            .prepare_phrase_with_language(
                &[PhraseNoteInput {
                    lyric: "hello".into(),
                    manual_phones: None,
                    start_seconds: 0.0,
                    end_seconds: 1.0,
                    silence_before_seconds: 0.0,
                    pitch: 60,
                }],
                &[],
                None,
            )
            .unwrap();
        assert_eq!(auto.language, "english");
        assert_eq!(auto.notes[0].language_id, 1);
        let english_samples = engine
            .render_phrase(&auto.notes)
            .expect("render auto-detected English phrase");
        let english_peak = english_samples
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0f32, f32::max);
        assert!(english_peak > 0.001, "English phrase rendered silence");
    }
    if !settings.voices.is_empty() {
        let selected = freeloid_engine_v6::load_cached_with_speaker(&bank.voice_path, Some(0))
            .expect("load real VOCALOID6 voice with selected speaker");
        assert_eq!(selected.sample_rate(), 44_100);
    }
    let lyric = if bank.language == "english" { "hello" } else { "あ" };
    let phrase = engine
        .prepare_phrase(&[PhraseNoteInput {
            lyric: lyric.into(),
            manual_phones: None,
            start_seconds: 0.0,
            end_seconds: 1.0,
            silence_before_seconds: 0.0,
            pitch: 60,
        }])
        .unwrap();
    let samples = engine.render_phrase(&phrase.notes).unwrap();
    assert!(
        samples.len() > 30_000,
        "render too short: {} samples",
        samples.len()
    );
    let peak = samples
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0f32, f32::max);
    assert!(peak > 0.001, "rendered silence");
    println!(
        "rendered {} samples ({:.2}s), peak {:.4}",
        samples.len(),
        samples.len() as f64 / 44_100.0,
        peak
    );
    let second = engine.render_phrase(&phrase.notes).unwrap();
    assert_eq!(samples, second, "VOCALOID6 render must be deterministic");
    let cached = engine.render_phrase_cached(&phrase.notes).unwrap();
    assert!(cached.generated);
    let cached_again = engine.render_phrase_cached(&phrase.notes).unwrap();
    assert!(!cached_again.generated);
    assert_eq!(cached.samples, cached_again.samples);

    let _ = fs::remove_dir_all(&root);
}
