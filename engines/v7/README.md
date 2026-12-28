# v7 — VOCALOID7 engine for Freeloid

Embedded Rust runtime for synthesizing singing with VOCALOID7 voicebanks.
The engine identifier is `v7`; user-visible texts call the engine **VOCALOID7**.

The synthesis core is a Rust port of the C++ OpenV7 renderer (acoustic model,
normalising flows, neural vocoder, harmonic split, style pitch and timing),
adapted to Freeloid's engine contract (`freeloid-engine-api`) and reusing the
shared `freeloid-g2p` English model.

Main pieces:

- `manifest.rs` — reads `.vmanifest` voice types, model names and parameters;
- `score.rs` — parses and validates OpenV7 scores, builds synthesis notes
  (`take`, vibrato with `beginRate`, AI parameters cel-less vibrato rules);
- `timing.rs` — VTMG timing networks with per-language take tables and snap;
- `style_pitch.rs` + `vsm_pitch.rs` — pitch style curves, vibrato and AI note
  expression;
- `acoustic_model.rs`, `vocoder.rs`, `harmonic_split.rs`, `frame_synth.rs` —
  the VOCALOID7 synthesis stack;
- `voice.rs` — full render pipeline (sections, gains, breath spans, resampler);
- `lib.rs` — Freeloid voice catalog / ZIP import, phrase API, caches and
  keyboard preview.

Clean voicebank format (produced by `freev7/converter`):

```
AI_Megpoid_V7.0/
  AI_Megpoid.vtb2
  AI_Megpoid.vpit
  BEAF64G3DYXLRECA.vmanifest
  VOCALOID7.vtmg          (optional: shared timing model, local path)
  icon.png, overlay.png
  StylePreset/...
  character.txt, character.yaml
```

The `TModelName` in the manifest is rewritten to `VOCALOID7`, so a local
`VOCALOID7.vtmg` inside the voicebank makes it self-contained. If the file is
missing, the engine also accepts `$VOCALOID7_VTMG` pointing at an installed
copy of the shared timing model.
