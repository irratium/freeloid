# Интеграция движка VOCALOID4 (DSE4) в Freeloid

Дата: 2026-12-29

## Правила
- Работать в `/home/irring/projects/freeloid/freeloid`.
- Бэкап до изменений: `backups/freeloid-before-v4-engine-20261229.tar.gz`.
- Не трогать существующие пользовательские изменения в `engines/synthv`,
  `src/updates.rs`, локалях.
- Временные файлы — только внутри проекта (`target/v4_smoke`), удалить после проверки.

## Что сделано
- [x] Создан крейт `engines/v4` (`freeloid-engine-v4`) с копией чистого
  Rust-ядра DSE4 (`dse`, `formats`, `render`, `score`, `synth`, `config`) и
  ассетами; `Rc` заменён на `Arc` для потокобезопасного кэша.
- [x] Реализован адаптер Freeloid:
  - `VoiceBank` + `scan_voice_banks` / `scan_voice_choices` /
    `voice_settings` / `voice_name_matches` / `voice_path_matches`;
  - импорт ZIP от конвертера (`voicebank.json` формата
    `vocaloid4-voicebank`, `.ddb`, `.ddi`, `.vvd`, иконка/портрет),
    `archive_is_v4`, установка в `voicebanks/v4-*` с проверкой дублей по ID;
  - `V4Engine` с загрузкой DDI/DDB, кэшем движка и фраз, рендером в PCM
    44.1 кГц, `prepare_phrase_with_language`, `render_phrase_cached`,
    `render_live_phrase`, `render_keyboard_preview`;
  - японский фронтенд (кана/ромадзи), английский G2P (CMU/ONNX → V4
    X-SAMPA), ручные фонемы (`k a` / `k+a`), настройка `v4.language`;
  - перенос tuning, vibrato и note pitch curve (с формами InOut/Linear/In/Out/Spline)
    в итоговую кривую высоты.
- [x] Подключено в Freeloid:
  - `Backend::V4`, `V4_ENGINE_ID`, `EngineSettings.v4_language`, `render_hash`;
  - реестр движков, настройки трека, голосовые метаданные (`voice_settings`),
    клавиатурное превью, `--engine v4` в CLI, `--list-voices`;
  - фразовый рендер: `prepare_voices_with_selection`, `native_render_barriers`,
    `render_native_phrases`/`render_v4`, live-очередь и offline WAV-экспорт;
  - UI: логотип VOCALOID4 (`assets/v4.png`), плитка выбора движка, список
    банков, импорт ZIP, drag-and-drop ZIP, прогресс установки, портреты/иконки,
    локализации ru/ja/zh-CN, каталог (подпись/иконка движка).
- [x] Добавлены тесты адаптера (манифест/установка/дубли, `phrase_ranges`,
  фронтенд лирики) и тест реестра `v4`.

## Проверка
- [x] `cargo check --offline --workspace`.
- [x] `cargo test --offline --release --workspace`.
- [x] `./build.sh` (`cargo build --workspace --release --locked`).
- [x] Проверен импорт настоящего ZIP конвертера (PIAPRO `CV_MIKU`).
- [x] Проверены рендеры через `freeloid --render --engine v4`:
  Bruno V4X (японский), Miku V4 English (hello), установленный CV_MIKU.

## Паритет с standalone `render_midi` (2026-12-29)
- [x] VSQX-импорт сохраняет V4-данные: `<p>`-фонемы (включая tie `-` между
  партами), velocity, `<nStyle>`/`<pStyle>`, `<seq>`/`<seqAttr>` вибрато,
  `<cc>`-кривые, `<resolution>` и `iGin` из микшера.
- [x] `engine::select` больше не стирает V4-поля заметок и resolution при
  назначении голоса V4.
- [x] Рендер адаптера повторяет CLI движка:
  - блочная сетка от t=0, `total_blocks = max_eb + 8`, `session_len = max_eb + 220`;
  - чанкование 2048 блоков с pre-roll 512 (и `V4_SINGLE_CHUNK`);
  - глобальные step-кривые D/G/C/R/T и V4-вибрато-кривая;
  - timings через `V4TickMap` (resolution + темпы, формула `tick_to_sec` CLI);
  - env-переключатели `V4_SB_MODE`, `V4_SB_THR_C`, `V4_END_BLK`,
    `V4_LEN_ROUND`, `V4_WIN_BASE`, `V4_SCHED_W/PRE`, `V4_DISABLE_T`,
    `V4_DISABLE_CG`, `V4_SINGLE_CHUNK`.
- [x] Все `voice_parts` одного V4-трека объединяются в одну фразу (как
  standalone объединяет все `vsPart` одного `vsTrack`), включая CC пустых
  партов и слияние `pStyle` с `nStyle`.
- [x] Для проектов только из V4-треков экспорт пишет mono 16-bit 44.1 кГц:
  сумма треков с учётом `iGin`, нормализация пика > 0.98 до 0.98, как в CLI.
- [x] Live-барьеры V4 — один барьер на трек (соответствует одной общей фразе).
- [x] Добавлен unit-тест `vsqx_import_preserves_v4_metadata`.

### Проверено побайтово (sha256 WAV Freeloid == standalone main WAV)
- `Character T`: все 5 треков по отдельности + полный микс (5 треков).
- `Clone Clone_Vocal`: все 9 треков по отдельности + полный микс (9 треков,
  многопартовость, CC, `<seq>`-вибрато, нормализация пика 1.2084).
- `GochaGochaUrusee`: трек 1 (781 нота, 37156 CC).
- `neon_no_saki_de_vocals`: 2 трека; `sync_loop_vocals`: 3 трека.
- `MIKU - Kate` (английский, Miku V4 English): трек 1 и полный микс (3 трека,
  `iGin=6`, пропущенные `<p>`).
- Синтетические VSQX: `resolution=960` с дробными тиками/сменой темпа/CC;
  `iGin=+40` (проверка нормализации пика); env-переключатели (11 вариантов).
- Регрессия после всех правок: `cargo test --offline --release --workspace`
  проходит; временные каталоги `target/v4_compare`, `target/v4_smoke`,
  `target/v4_*` удалены; `./build.sh` пересобран.
