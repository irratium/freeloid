# Интеграция движка RynthV в Freeloid

Дата начала: 2026-12-29

## Правила и ограничения

1. Работать только в проекте `/home/irring/projects/freeloid/freeloid`.
   Все временные файлы, тестовые рендеры, резервные копии и скрипты
   создавать только внутри проекта; не использовать `/tmp` и системные
   временные каталоги.
2. Перед изменениями сделана резервная копия текущего кода:
   - `backups/freeloid-before-rynthv-engine-2026-12-29.tar.gz`
   - `backups/rynthv-source-2026-12-29.tar.gz`
   Не удалять и не перезаписывать эти файлы.
3. Сохранять существующие пользовательские изменения в рабочем дереве:
   `engines/utau/src/lib.rs`, `locales/ja.lang`, `locales/ru.lang`,
   `locales/zh-CN.lang`, `src/updates.rs`. Не откатывать их.
4. Старый SynthV-движок (`engines/synthv` на основе OpenSV/старой
   архитектуры) удаляется и заменяется новым движком на основе
   `research/rynthv`.
5. Не делать коммиты, не делать push и не запускать релиз (`VERSION`,
   `tools/release.sh`, теги, бинарники Release) без отдельного требования.
6. Функции и данные движка переносить из RynthV максимально полно и
   аккуратно; не придумывать несовместимые упрощения там, где есть
   проверенная реализация RynthV.
7. Сохранить `freeloid-g2p` (CMUdict + ONNX G2P) для английских слов,
   которых нет в словаре RynthV / для незнакомых фонем. Не удалять
   `engines/g2p`.
8. Не переносить в Freeloid UI/проектный слой/плеер/микшер RynthV;
   интегрируется только движок синтеза и необходимые ему данные.
   Архитектура Freeloid (проект, треки, аранжировка, UI, live-плеер,
   фразовый кэш) остаётся.
9. Все возможности движка RynthV, влияющие на звук/голос, должны быть
   доступны из модели и UI Freeloid: языки, стили/вокальные режимы,
   голоса/спикеры хоров, model identity/context, сиды, параметры голоса,
   нотные контролы, фонемные атрибуты. Существующие поля модели
   использовать по назначению, недостающие — добавить.
10. После каждого этапа проект должен собираться (`cargo check`/`cargo build`).
    В конце — сборка release-бинарников без публикации, тесты и
    контрольные рендеры SV1/SV2/хора.

## Архитектура интеграции

- `engines/synthv` остаётся отдельным крейтом с именем пакета
  `freeloid-engine-synthv`, чтобы не ломать основные импорты Freeloid.
- Внутри `engines/synthv/src` переносится синтез-ядро RynthV:
  - `inference/**` — графовый рантайм и SIMD-ядра;
  - `stages/**` — duration, F0, timbre, vocoder (SV1, SV2Compatible, SV2);
  - `voice/**` — DNNI v3 / SV1 NOFS, `PreparedVoice`, инвентарь, каталог,
    speakers, session identity, shared duration;
  - `score/**` — `ExplicitScore`, `PreparedPhrase`, `prepare_owner`,
    `LyricFrontend`, словари, фонемы, performance/pitch/voice controls;
  - `engine/**` — оффлайн-рендер (acoustics, pitch, timbre, vocoder,
    ensemble; без лишних app-модулей progressive/incremental на первом
    этапе);
  - `plan/**`, `model/**` — минимально необходимые типы и построение
    `OwnerInput` для передачи полного контекста фразы;
  - `duration_models.rs`, `execution.rs`, минимальные `audio`-типы для PCM.
- RynthV-пути к user-config/ассетам заменяются адаптером Freeloid:
  словари и 5 общих duration-моделей RynthV кладутся в
  `engines/synthv/assets/` и встраиваются/извлекаются в данные Freeloid
  (с возможностью override через переменную окружения для тестов).
- Публичный API `freeloid-engine-synthv` адаптируется к Freeloid:
  `SynthEngine` (загрузка через `VoiceInventory`, метаданные, подготовка
  и рендер фразы), `TrackSettings`, `VoiceBank`, `VoiceProvider`,
  `voice_settings`, `scan/install`, `render_keyboard_preview`,
  совместимые вспомогательные функции для аудио-пайплайна.

## Этапы работ

### Этап 1. Подготовка и перенос ядра
- [x] Создать резервные копии Freeloid и RynthV.
- [x] Удалить старое содержимое `engines/synthv/src` (после бэкапа).
- [x] Перенести в `engines/synthv/src` модули синтез-ядра RynthV и
  минимальные типы модели.
- [x] Добавить необходимые зависимости в `engines/synthv/Cargo.toml`.
- [x] Заменить `platform`/`storage`/asset-поиск на адаптер Freeloid.
- [x] Добиться компиляции крейта `freeloid-engine-synthv`.

### Этап 2. Адаптер Freeloid API
- [x] Реализовать новый `SynthEngine`:
  - загрузка SV1 NOFS и SV2 DNNI v3 директорий;
  - кэширование подготовленных голосов;
  - метаданные: family/version, languages, styles, speakers, name;
  - подготовка фразы с полным контекстом (tempo map, ноты, контролы,
    стили, identity, спикер);
  - рендер PCM и корректная привязка/обрезка по времени фразы;
  - хоровой рендер и выбор отдельного спикера.
- [x] Сохранить/адаптировать экспорт вспомогательных функций
  (`phrase_ranges`, `phrase_audio_origin`, `phrase_barrier_end_frame`,
  `render_keyboard_preview`, `VoiceBank`, `VoiceProvider`, `TrackSettings`,
  `voice_settings`, `describe/apply_track_settings`).
- [x] Сохранить fallback на `freeloid-g2p` для незнакомых английских слов
  (передавать явные фонемы в движок).

### Этап 3. Подключение возможностей движка к модели/UI Freeloid
- [x] Прокинуть `style_weights` в реальные vocal modes RynthV.
- [x] Прокинуть `model_identity` в `duration_identity` (с парсингом
  decimal/hex); для SV1 не передавать.
- [x] Добавить выбор спикера/голоса для хоровых SV2-банков в настройки
  трека и UI.
- [x] Прокинуть сиды (`acoustic_seed`, `pitch_seed`) в retake/seeds RynthV.
- [x] Подключить нотные контролы: pitch curve, vibrato, expression X/Y,
  vibrato modulation, rap tone/intonation, language/phoneset override,
  phoneme overrides/атрибуты, tuning.
- [x] Подключить параметры голоса RynthV (Loudness, Tension, Breathiness,
  Gender, Tone shift, Pitch shift, Key shift) в настройки трека и
  `OwnerInput.voice.instance_options`.
- [x] Отображать model version и поддерживаемые стили/языки/спикеры в UI.
- [x] Обновить `render_hash` и ключи кэша всеми новыми параметрами.

### Этап 4. Каталог голосов и ассеты
- [x] Расширить сканирование/импорт SynthV на SV2-ревизии
  (`databases/<uuid>/<revision>`) и SV1 NOFS; корректно заполнять
  name/vendor/languages/artwork; не ломать существующий формат установки.
- [x] Встроить словари и shared duration-модели; предусмотреть override
  пути для разработки/тестов и распаковку в данные приложения в release.
- [x] Обновить NOTICE/ATTRIBUTION/лицензии (RynthV MIT, удаление старого
  OpenSV-производного кода).

### Этап 5. Проверка и стабилизация
- [x] `cargo check --workspace`, `cargo build --release --locked --bins`.
- [x] Прогнать тесты и обновить устаревшие тесты старого движка.
- [x] Проверить рендеры:
  - SV1 Teto AI 104 и другие DDS AI банки (Teto, GUMI, Una AI, Yi Xi;
    японский, английский + G2P fallback, мандарин, испанский, кантонский) — OK;
  - SV2 Teto AI 2 и Yi Xi 2 (установленные банки Synthesizer V Studio 2) на
    японском/английском/мандарине — runtime-сверка с реальной RynthV выполнена;
  - SV2 19-child (Aurielle) и хоровые банки — в рабочей области/системе нет
    установленных моделей; runtime-замер ожидает путь к банку;
  - стили, identity, параметры голоса, нотные контролы — bit-exact сверка с
    реальной библиотекой RynthV (`librynthv` из `research/rynthv`) на SV1/SV2;
  - полный многодорожечный рендер (SV1 Teto+GUMI, SV2 Teto AI 2+Yi Xi 2) —
    побитовая сверка полного WAV Freeloid с суммой эталонных стемов RynthV;
  - длинный SV1-проект (140 нот, несколько фраз/граница 30 с) и реалистичные
    SVP-кривые/связные ноты — побитовая сверка с реальной RynthV.
- [x] Проверить, что нет регрессии в UTAU/V6/V7 и существующих локализациях.
- [x] Убрать временные файлы проверки.

### Этап 6. Ускорение рендера (с сохранением бит-в-бит)
- [x] Перенести progressive-пайплайн RynthV (`engine/progressive*`) в
  `engines/synthv/src/synthesis/engine/progressive` без incremental-редактирования
  и подключить его в адаптере для одиночных owner'ов (хор/ансамбль оставлен на
  полном `synthesize` с публикацией готового PCM).
- [x] Увеличить размер батча progressive-рендера (4096 кадров), не меняя PCM.
- [x] Добавить потоковый live-рендер `render_live_phrase_streaming` с
  публикацией PCM-блоков и общим фразовым кэшем; проверить совпадение
  собранного из потока PCM с итоговым.
- [x] Параллелить подготовку/рендер независимых SynthV-партий в оффлайн-экспорте
  (`prefetch_synthv_parts` в `src/audio/render.rs`) с сохранением порядка
  сведения и детерминизмом.
- [x] Проверить бит-в-бит: progressive vs полный движок на SV1 и SV2
  (включая rich-сценарий со стилями/параметрами/контролами/identity),
  streaming vs итоговый PCM (SV1/SV2), WAV-экспорт Freeloid.
- [x] Замерить benchmark-трек 1 (515 нот, SV1, ~200 с):
  было `total=41206.6ms` (`timbre=14772.9`, `vocoder=24330.1`),
  стало `total=24569.7ms` (`duration=33.7`, `pitch=1437.8`,
  `timbre=8633.0`, `vocoder=22165.8`, `visuals=26.8`).

### Этап 7. Исправление артефактов тишины/дыхания
- [x] По требованию пользователя снять обязательность бит-в-бит совпадения.
- [x] Исправлена корневая ошибка в `sv1_timbre/silence.rs`: флаги тишины
  теперь покрывают полную длительность каждого silence-фона (ранее
  маскировались только края ведущей/хвостовой тишины, а внутренние паузы
  не маскировались вообще, из-за чего вокодер превращал хвост модели в
  слышимое дыхание).
- [x] Добавлена штатная обработка тишины в SV2-тембре (`stages/timbre/silence.rs`,
  флаги подготавливаются в `PreparedTimbreFrames` и применяются в обоих
  потоковых программах 16/19 при формировании акустики).
- [x] Проверено на короткой фразе с паузой (SV1/SV2) и на полном
  benchmark-треке: хвосты/дыхание в паузах и перед нотами исчезли, разрезы
  без кликов; активные вокальные кадры не изменяются.

## Журнал выполнения

- 2026-12-29: созданы бэкапы, план зафиксирован, начинается перенос ядра.
- 2026-12-29: старый `engines/synthv` удалён, перенесено ядро RynthV
  (`inference`, `stages`, `voice`, `score`, `plan`, `engine`, `rendered`,
  `model`, `duration_models`, `execution`), ассеты словарей и duration-моделей
  скопированы в `engines/synthv/assets`.
- 2026-12-29: реализован новый адаптер `freeloid-engine-synthv`:
  SV1 NOFS / SV2 DNNI v3 загрузка через `VoiceInventory`, кэши подготовленных
  голосов и фраз, метаданные языков/стилей/спикеров/версии модели,
  подготовка полного owner-контекста нот/темпа/контролов/стилей/сидов/
  параметров голоса/identity, рендер PCM и нарезка на фразовые слайсы без
  изменения samples, fallback на `freeloid-g2p`, выбор спикера и хоровой
  рендер, сканирование/установка SV1/SV2 банков, keyboard preview.
- 2026-12-29: Freeloid аудио-пайплайн переведён на новый адаптер; добавлены
  поля `EngineSettings` для speaker и голосовых параметров, UI трека/ноты/
  партии SynthV (язык, speaker, seeds, identity, стили, Loudness/Tension/
  Breathiness/Gender/Tone shift/Pitch shift/Key shift, expression X/Y,
  vibrato modulation, rap tone/intonation, language/phoneset override,
  phonemes, phoneme overrides, tuning, pitch offset, vibrato envelope,
  pitch controls), обновлён `render_hash`. Keyboard preview использует
  speaker SynthV. Устаревшие unit-тесты старого SynthV API обновлены.
- 2026-12-29: уведомления и лицензия SynthV-крейта переведены на RynthV MIT,
  OpenSV-файл убран.
- 2026-12-29: проверки: `cargo check --workspace --locked`,
  `cargo build --release --locked --bins`, `cargo test --release --locked
  --workspace` — успешно. Реальные рендеры SV1 (4 банка, 5 языков) прошли.
  Bit-exact проверки на реальном SV1-банке (`SYNTHV_TEST_VOICE=...`):
  - `adapter_render_matches_rynthv_project_render_bit_for_bit` — OK;
  - `adapter_rich_render_matches_rynthv_project_render_bit_for_bit` — OK;
  - `synthv_export_is_bit_exact_with_full_owner_engine_pcm` (экспорт WAV
    Freeloid + нарезка фраз) — OK.
  Временные файлы проверки удалены.

- 2026-12-29 (реальная сверка RynthV): собран отдельный эталонный harness,
  слинкованный с реальной `librynthv` из `research/rynthv/target/release`
  (не с копией ядра Freeloid). Сравнение полного PCM выполнялось побайтово.
  Найдены и устранены два реальных расхождения:
  1. `src/cli.rs`: при CLI-рендере `--voice` всегда вызывал `assign_voice`,
     сбрасывая сохранённые язык/стили/параметры SynthV. Теперь при совпадении
     голоса проекта настройки сохраняются; добавлен тест.
  2. `engines/synthv`: авто-точка `snap_first`, которую Freeloid создаёт для
     связных нот, ошибочно превращалась в абсолютный pitch-control RynthV.
     Теперь авто-точка/плоские SVP-кривые не создают pitch-control, а
     пользовательские кривые маппятся как раньше; добавлен юнит-тест.
  Итог сверки: бит-в-бит совпадение SV1 (простые, сложные, связные ноты,
  смена темпа, стили, сиды, параметры голоса, identity, pitch controls,
  vibrato envelope, language override, длинный 140-нотный проект),
  SV2 Teto AI 2/Una AI 2/Yi Xi 2 (японский, английский, мандарин, rap,
  expression, identity, стили/параметры) и полных многодорожечных миксов.
  Хоровой банк и Aurielle в системе не установлены — runtime-проверка хора
  остаётся заблокированной до предоставления пути к банку.

- 2026-12-29 (ускорение): перенесён progressive-пайплайн RynthV
  (`engine/progressive*`) с потоковым вокодером и progressive-подготовкой
  одиночных owner'ов; хоровые owner'ы по-прежнему идут через полный
  `synthesize` и публикуют готовый PCM. Добавлен потоковый
  `render_live_phrase_streaming` для live-пути (блоки PCM отдаются по мере
  готовности, отрицательный контекстный offset корректно обрезается,
  итоговый PCM и кэш не меняются). В `src/audio/render.rs` добавлен
  параллельный `prefetch_synthv_parts` для независимых SynthV-партий при
  оффлайн-экспорте с сохранением порядка микса.
  Проверки: `adapter_*` на SV1 и SV2 (исправлены тестовые фикстуры: identity
  для SV2 и все компоненты vocal mode для SV2) — bit-exact с полным
  `engine::synthesize` и проектной сборкой RynthV; streaming test SV1/SV2 —
  OK; `synthv_export_is_bit_exact_with_full_owner_engine_pcm` — OK;
  `cargo test --release --locked --workspace` — все тесты прошли;
  `./build.sh` — собран `build/Freeloid-2-linux-x64-portable`.
  Benchmark-трек 1: `total=24569.7ms` против `41206.6ms` до оптимизации.

- 2026-12-29 (артефакты тишины): по запросу пользователя убрано требование
  побитового совпадения. Причина «дыхания» в паузах — ошибка флагов
  `sv1_timbre/silence.rs`: маскировались только половины краевых участков
  тишины, внутренние `sil`-фоны не маскировались, и вокодер озвучивал
  хвост модели как шумный выдох. Флаги исправлены на полное покрытие
  silence-фонов; для SV2 эквивалентная обработка встроена в тембровую
  стадию (`PreparedTimbreFrames` + `Program16`/`Program19`). Добавлен
  unit-тест на полное покрытие паузы. Проверено на SV1/SV2 probe и
  benchmark-треке: RMS в паузах снизился с ~0.002–0.037 до ~1e-4 и ниже,
  кликов на границах нет.

- 2026-12-29 (высота тона нот): пользователь сообщил о неестественно звучащей
  ноте «а» в `Untitled1.loid`. Причина — адаптер отбрасывал кривую
  `pitch_curve`/`snap_first` (включая автоматический переход с предыдущей
  ноты), из-за чего SV1 F0-модель RynthV «плыла» по высоте: на выделенной
  ноте tone 67 F0 уходил примерно 360→405→392 Гц. Теперь `pitch_curve_for_note`
  переносит полную траекторию ноты Freeloid (включая `snap_first`-переход,
  `tuning` и продление до конца ноты) в абсолютные pitch-control RynthV.
  Удалён отдельный `pitchDelta`-костыль для tuning, чтобы не было двойного
  применения. Проверено: все 8 нот проекта попадают в целевую высоту
  (на выделенной ноте 393.4 Гц), тесты и `./build.sh` прошли.

- 2026-12-29 (ошибка `DDS pitch control grids differ`): при рендере
  английского голоса сумма кадров фонем после округления длительностей могла
  быть больше сетки нот на несколько кадров; F0-фичи расширяются до
  `max(note_frames, phone_frames)`, а проверка контролов требовала точного
  равенства `sum(note_frames) == predicted.len()`. Исправлено: проверка
  допускает хвостовые фонемные кадры, а контролы раскладываются по полной
  сетке предсказания с последующим штатным обрезанием питча до нотной сетки.
  Проверено на английской фразе (SV1 Teto English), тесты и `./build.sh`
  прошли.

- 2026-12-29 (английские слова в USTX): проект
  `ROT FOR CLOUT - Maddi` пел не те слова. Причина — при маппинге ARPAbet
  (CMU/ONNX G2P) в фонемы голоса были склеены пары вроде `T/TH`, `N/NG`,
  `D/DH`, `S/SH`, `Z/ZH`, из-за чего `T→th`, `N→ng`, `D→dh`, `S→sh`,
  `Z→zh` (`get → g eh th`, `can → k ae ng`, `good → g uh dh` и т.п.).
  Ручная таблица замен убрана: ARPAbet-символ теперь ищется напрямую в
  фонемной таблице голоса без учёта регистра через штатный
  `normalized_phone_symbol`, без хардкода соответствий. Добавлен регрессионный
  тест на `T/TH/N/NG/D/DH/S/SH/Z/ZH/Y/AH/AX`. Проверено на словах из проекта
  (`get → g eh t`, `can → k ae n`, `nice → n ay s`, `and → ah n d` и др.);
  тесты и `./build.sh` прошли.

- 2026-12-29 (`+`-ноты и английские слова): проект `ROT FOR CLOUT` пел
  `spilled`/`killed`/`real` как отдельные лишние слоги (`spde`, `kildee`,
  `really`). Причина — адаптер трактовал каждую `+`-ноту как новую гласную
  с атакой и не переносил разбиение многоложных слов по `+`-нотам.
  Добавлена предобработка нотации старого Freeloid: перед формированием owner-нот
  `+`-ноты группируются, многоложные слова раскладываются по слотам,
  оставшиеся `+`-ноты объединяются в один устойчивый слог с суммарной
  длительностью и общей pitch-траекторией (объединение
  `materialize_pitch_points` по всем исходным нотам). Проверено:
  `spilled`/`killed`/`real` дают один слог на всю длительность,
  `somebody`/`single` раскладываются по слогам на соответствующие ноты;
  тесты и `./build.sh` прошли.
