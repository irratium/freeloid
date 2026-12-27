# v6 — VOCALOID6 engine for Freeloid

Embedded Rust runtime for synthesizing singing with VOCALOID6 voice packages.
The engine identifier is `v6`; user-visible texts call the engine **VOCALOID6**.

The synthesis core is a numerically faithful Rust port of the C++ OpenV6
renderer, adapted to Freeloid's engine contract (`freeloid-engine-api`):

- `scan_voice_banks` / `scan_voice_choices` find installed packages by
  `v6.yaml` + `bank.json`;
- `install_voice_archive_with_status` / `install_voice_choice` import
  VOCALOID6 voicebank ZIP archives (single-bank archives and multi-bank
  collections such as `V6_Silhouetteloids.zip` with a shared `V6_Base`
  directory). Only render-relevant files are extracted: `v6.yaml`,
  `bank.json`, `*.vtb2`, `*.vpit`, `*.vtmg`, character metadata and icons.
  Unused archive payloads (`AttackReleaseLib`, `Explib`, `StylePreset`,
  `*.vpn2`, etc.) are skipped;
- `V6Engine` loads a voice package once and renders Freeloid phrases
  (`prepare_phrase`, `render_phrase`, `render_phrase_cached`,
  `render_live_phrase`) to 44.1 kHz mono samples;
- `render_keyboard_preview` renders the single-vowel keyboard preview;
- phrase timing helpers (`phrase_ranges`, `phrase_audio_origin`,
  `phrase_barrier_end_frame`, `provisional_note_waveform`) mirror the editor's
  phrase contract.

Synthesis details:

- score language comes from the pack `v6.yaml` `language_id`
  (0 Japanese, 1 English, 4 Chinese), the supported voices listed by
  `bank.json`, and the track language selector (Auto or a fixed language);
- languages are selected and auto-detected with the same rules as SynthV;
- lyrics are phonemized inside the engine. English uses the shared neural G2P
  model and CMU dictionary from `freeloid-g2p` (the same model SynthV uses),
  converted to VOCALOID6 phoneme tokens; no external DLL or asset directory is
  required at runtime;
- breaths, vibrato, AI parameters and the VOCALOID6 timing/pitch/timbre models
  are handled by the engine itself (`.vtmg`, `.vpit`, `.vtb2`);
- AVX2/FMA are selected at runtime; CPUs without them use the bit-exact
  scalar fallback. Supported everywhere Rust runs (non-x86 uses the scalar
  kernels).

Selectable voice rows and pitch rows are discovered from the speaker
embedding dimensions of the loaded `.vtb2` and `.vpit` models; no static
speaker table is bundled. See `src/` for the module map.
