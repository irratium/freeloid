use super::*;

impl FreeloidApp {
    pub(super) fn total_voicebank_count(&self) -> usize {
        self.voicebanks.len() + self.synthv_banks.len() + self.v6_banks.len()
    }

    pub(super) fn update_voicebank_summary_status(&mut self) {
        if !self.voicebanks_scanned || !self.synthv_banks_scanned || !self.v6_banks_scanned {
            return;
        }
        self.status = self
            .voicebank_scan_warnings
            .first()
            .cloned()
            .unwrap_or_else(|| format!("{} voicebanks available", self.total_voicebank_count()));
    }

    pub(super) fn scan_synthv_banks(&mut self) {
        if self.synthv_banks_scanned || self.synthv_bank_scan.is_some() {
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel::<Vec<SynthVBank>>();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let scan = engine::scan_voice_choices(model::SYNTHV_ENGINE_ID, &root, &mut |_| {});
            let banks = scan
                .map(|scan| {
                    scan.voices
                        .into_iter()
                        .filter_map(|choice| SynthVBank::from_voice_path(choice.voice_path))
                        .collect()
                })
                .unwrap_or_default();
            let _ = sender.send(banks);
        });
        self.synthv_bank_scan = Some(receiver);
    }

    pub(super) fn poll_synthv_banks(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.synthv_bank_scan.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(banks) => {
                self.synthv_bank_scan = None;
                self.synthv_banks = banks;
                self.synthv_banks_scanned = true;
                self.resolve_project_synthv();
                self.update_voicebank_summary_status();
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {
                self.synthv_bank_scan = None;
                self.synthv_banks_scanned = true;
                self.status = "SynthV voice scan stopped unexpectedly".into();
            }
        }
    }

    pub(super) fn scan_v6_banks(&mut self) {
        if self.v6_banks_scanned || self.v6_bank_scan.is_some() {
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel::<Vec<V6Bank>>();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let scan = engine::scan_voice_choices(model::V6_ENGINE_ID, &root, &mut |_| {});
            let banks = scan
                .map(|scan| {
                    scan.voices
                        .into_iter()
                        .filter_map(|choice| V6Bank::from_voice_path(choice.voice_path))
                        .collect()
                })
                .unwrap_or_default();
            let _ = sender.send(banks);
        });
        self.v6_bank_scan = Some(receiver);
    }

    pub(super) fn poll_v6_banks(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.v6_bank_scan.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(banks) => {
                self.v6_bank_scan = None;
                self.v6_banks = banks;
                self.v6_banks_scanned = true;
                self.resolve_project_v6();
                self.update_voicebank_summary_status();
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {
                self.v6_bank_scan = None;
                self.v6_banks_scanned = true;
                self.status = "VOCALOID6 voice scan stopped unexpectedly".into();
            }
        }
    }

    pub(super) fn resolve_project_v6(&mut self) {
        for track in &mut self.project.tracks {
            if engine::backend(&track.engine_id) != Ok(engine::Backend::V6) {
                continue;
            }
            let resolved = track
                .voicebank_name
                .as_deref()
                .or(track.singer_name.as_deref())
                .or(track.singer_id.as_deref())
                .and_then(|name| {
                    self.v6_banks.iter().find(|bank| {
                        freeloid_engine_v6::voice_name_matches(&bank.name, &bank.root, name)
                    })
                })
                .or_else(|| {
                    track.singer_id.as_deref().and_then(|id| {
                        self.v6_banks.iter().find(|bank| {
                            freeloid_engine_v6::voice_path_matches(&bank.root, &bank.voice_path, id)
                        })
                    })
                })
                .or_else(|| {
                    track.voicebank_path.as_deref().and_then(|path| {
                        self.v6_banks.iter().find(|bank| {
                            freeloid_engine_v6::voice_path_matches(
                                &bank.root,
                                &bank.voice_path,
                                path,
                            )
                        })
                    })
                });
            if let Some(bank) = resolved {
                track.voicebank_path = Some(bank.voice_path.to_string_lossy().into_owned());
                track.singer_id = Some(bank.name.clone());
                track.singer_name = Some(bank.name.clone());
                track.voicebank_name = Some(bank.name.clone());
            }
        }
    }

    pub(super) fn import_v6_voice(&mut self) {
        if self.v6_import.is_some() {
            self.status = "Wait for the current VOCALOID6 import to finish".into();
            return;
        }
        let Some(archive) = rfd::FileDialog::new()
            .add_filter("VOCALOID6 voicebank ZIP", &["zip"])
            .pick_file()
        else {
            return;
        };
        self.install_v6_voice(archive);
    }

    pub(super) fn install_v6_voice(&mut self, archive: PathBuf) {
        if self.v6_import.is_some() {
            self.status = "Wait for the current VOCALOID6 import to finish".into();
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result =
                engine::install_voice_choice(model::V6_ENGINE_ID, &archive, &root, &mut |_| {})
                    .and_then(|installed| {
                        let path = installed.voice.voice_path;
                        let bank = V6Bank::from_voice_path(path.clone()).ok_or_else(|| {
                            "Installed VOCALOID6 voice model is missing".to_owned()
                        })?;
                        save_cropped_bank_portrait(
                            &bank.root,
                            bank.portrait.as_deref().or(bank.profile.as_deref()),
                        )?;
                        Ok(path)
                    });
            let _ = sender.send(V6ImportMessage::Finished(result));
        });
        self.v6_import = Some(receiver);
        self.v6_import_started = Some(Instant::now());
        self.v6_import_result = None;
        self.v6_import_progress = 0.;
        self.status = "Unpacking and checking VOCALOID6 voice…".into();
    }

    pub(super) fn poll_v6_import(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.v6_import.as_ref() else {
            return;
        };
        if let Ok(V6ImportMessage::Finished(result)) = receiver.try_recv() {
            self.v6_import_result = Some(result);
        }
        let elapsed = self
            .v6_import_started
            .map_or(Duration::ZERO, |started| started.elapsed());
        self.v6_import_progress = (elapsed.as_secs_f32() / 1.0).min(0.9);
        if elapsed < Duration::from_secs(1) || self.v6_import_result.is_none() {
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        self.v6_import_progress = 1.;
        self.v6_import = None;
        self.v6_import_started = None;
        let Some(result) = self.v6_import_result.take() else {
            return;
        };
        match result {
            Ok(path) => {
                let bank = V6Bank::from_voice_path(path.clone());
                let name = bank
                    .as_ref()
                    .map_or_else(|| "VOCALOID6 voice".into(), |bank| bank.name.clone());
                if let Some(bank) = bank {
                    self.v6_banks
                        .retain(|item| item.voice_path != bank.voice_path);
                    self.v6_banks.push(bank);
                    let scanned = freeloid_engine_v6::scan_voice_banks(&self.voicebank_dir());
                    if !scanned.is_empty() {
                        self.v6_banks = scanned;
                    }
                    sort_v6_banks(&mut self.v6_banks);
                    self.v6_banks_scanned = true;
                }
                self.show_or_defer_singer_picker(model::V6_ENGINE_ID);
                self.status =
                    format!("VOCALOID6 voice installed: {name}. Select it in the voice list.");
            }
            Err(error) => self.status = format!("Could not import VOCALOID6 voice: {error}"),
        }
    }

    pub(super) fn resolve_project_synthv(&mut self) {
        for track in &mut self.project.tracks {
            if engine::backend(&track.engine_id) != Ok(engine::Backend::SynthV) {
                continue;
            }
            let resolved = track
                .voicebank_name
                .as_deref()
                .or(track.singer_name.as_deref())
                .or(track.singer_id.as_deref())
                .and_then(|name| {
                    self.synthv_banks.iter().find(|bank| {
                        freeloid_engine_synthv::voice_name_matches(&bank.name, &bank.root, name)
                    })
                })
                .or_else(|| {
                    track.singer_id.as_deref().and_then(|id| {
                        self.synthv_banks.iter().find(|bank| {
                            freeloid_engine_synthv::voice_path_matches(
                                &bank.root,
                                &bank.voice_path,
                                id,
                            )
                        })
                    })
                })
                .or_else(|| {
                    track.voicebank_path.as_deref().and_then(|path| {
                        self.synthv_banks.iter().find(|bank| {
                            freeloid_engine_synthv::voice_path_matches(
                                &bank.root,
                                &bank.voice_path,
                                path,
                            )
                        })
                    })
                });
            if let Some(bank) = resolved {
                track.voicebank_path = Some(bank.voice_path.to_string_lossy().into_owned());
                track.singer_id = Some(bank.name.clone());
                track.singer_name = Some(bank.name.clone());
                track.voicebank_name = Some(bank.name.clone());
            }
        }
    }

    pub(super) fn import_synthv_voice(&mut self) {
        if self.synthv_import.is_some() {
            self.status = "Wait for the current SynthV import to finish".into();
            return;
        }
        let Some(archive) = rfd::FileDialog::new()
            .add_filter("SynthV voice", &["svpk"])
            .pick_file()
        else {
            return;
        };
        self.install_synthv_voice(archive);
    }

    pub(super) fn install_synthv_voice(&mut self, archive: PathBuf) {
        if self.synthv_import.is_some() {
            self.status = "Wait for the current SynthV import to finish".into();
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result =
                engine::install_voice_choice(model::SYNTHV_ENGINE_ID, &archive, &root, &mut |_| {})
                    .and_then(|installed| {
                        let path = installed.voice.voice_path;
                        let bank = SynthVBank::from_voice_path(path.clone())
                            .ok_or_else(|| "Installed SynthV voice model is missing".to_owned())?;
                        save_cropped_bank_portrait(
                            &bank.root,
                            bank.portrait.as_deref().or(bank.profile.as_deref()),
                        )?;
                        Ok(path)
                    });
            let _ = sender.send(SynthVImportMessage::Finished(result));
        });
        self.synthv_import = Some(receiver);
        self.synthv_import_started = Some(Instant::now());
        self.synthv_import_result = None;
        self.synthv_import_progress = 0.;
        self.status = "Unpacking and checking SynthV voice…".into();
    }

    pub(super) fn poll_synthv_import(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.synthv_import.as_ref() else {
            return;
        };
        if let Ok(SynthVImportMessage::Finished(result)) = receiver.try_recv() {
            self.synthv_import_result = Some(result);
        }
        let elapsed = self
            .synthv_import_started
            .map_or(Duration::ZERO, |started| started.elapsed());
        self.synthv_import_progress = (elapsed.as_secs_f32() / 1.0).min(0.9);
        if elapsed < Duration::from_secs(1) || self.synthv_import_result.is_none() {
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        self.synthv_import_progress = 1.;
        self.synthv_import = None;
        self.synthv_import_started = None;
        let Some(result) = self.synthv_import_result.take() else {
            return;
        };
        match result {
            Ok(path) => {
                let bank = SynthVBank::from_voice_path(path.clone());
                let name = bank
                    .as_ref()
                    .map_or_else(|| "SynthV voice".into(), |bank| bank.name.clone());
                if let Some(bank) = bank {
                    self.synthv_banks
                        .retain(|item| item.voice_path != bank.voice_path);
                    self.synthv_banks.push(bank);
                    sort_synthv_banks(&mut self.synthv_banks);
                    self.synthv_banks_scanned = true;
                }
                self.show_or_defer_singer_picker(model::SYNTHV_ENGINE_ID);
                self.status =
                    format!("SynthV voice installed: {name}. Select it in the voice list.");
            }
            Err(error) => self.status = format!("Could not import SynthV voice: {error}"),
        }
    }

    pub(super) fn open_singer_picker_for_engine(&mut self, engine_id: &str) {
        self.new_track_engine_id = engine_id.to_owned();
        self.last_selected_engine_id = engine_id.to_owned();
        self.singer_target_track = Some(self.selected_track);
        self.creating_track_from_singer_picker = false;
        self.engine_picker_notice = None;
        self.show_singer_picker = true;
    }

    pub(super) fn poll_synthv_render(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.synthv_render.take() else {
            return;
        };
        for _ in 0..8 {
            match receiver.try_recv() {
                Ok(SynthVRenderMessage::Update(update)) => {
                    let audio::SynthVRenderUpdate::Phrase(phrase) = update;
                    if accept_synthv_phrase(
                        self.pending_synthv_playback,
                        self.playing && self.audio.is_playing(),
                    ) {
                        self.audio.queue_synthv_phrase(phrase);
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                }
                Ok(SynthVRenderMessage::Finished(result, _signature)) => {
                    self.pending_synthv_playback = false;
                    self.synthv_render_cancel = None;
                    match result {
                        Ok(()) => {
                            self.synthv_render = None;
                            self.audio.release_render_barriers();
                            if !self.playing {
                                self.status = "Voice rendering complete".into();
                            }
                        }
                        Err(error) => {
                            self.audio.stop();
                            self.playing = false;
                            self.synthv_render = None;
                            self.status = format!("Voice render failed: {error}");
                        }
                    }
                    return;
                }
                Err(TryRecvError::Empty) => {
                    self.synthv_render = Some(receiver);
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.pending_synthv_playback = false;
                    self.synthv_render_cancel = None;
                    self.audio.stop();
                    self.playing = false;
                    self.status = "Voice render worker stopped unexpectedly".into();
                    return;
                }
            }
        }
        self.synthv_render = Some(receiver);
        ctx.request_repaint_after(std::time::Duration::from_millis(8));
    }

    pub(super) fn poll_voice_settings(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.voice_settings_scan.take() else {
            return;
        };
        match receiver.try_recv() {
            Ok((path, Ok(settings))) => {
                self.voice_settings.insert(path, settings);
                ctx.request_repaint();
            }
            Ok((path, Err(error))) => {
                self.voice_settings
                    .insert(path, freeloid_engine_api::EngineVoiceSettings::default());
                self.status = format!("Could not inspect voice settings: {error}");
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                self.voice_settings_scan = Some(receiver);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(TryRecvError::Disconnected) => {
                self.status = "Voice settings scan stopped unexpectedly".into();
            }
        }
    }

    pub(super) fn scan_voice_settings(&mut self, engine_id: String, path: String) {
        if self.voice_settings.contains_key(&path) || self.voice_settings_scan.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let worker_path = PathBuf::from(path.clone());
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result = engine::voice_settings(&engine_id, &worker_path);
            let _ = sender.send((path, result));
        });
        self.voice_settings_scan = Some(receiver);
    }

    pub(super) fn poll_bounce_export(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.bounce_export.take() else {
            return;
        };
        match receiver.try_recv() {
            Ok(BounceUpdate::Progress(progress)) => {
                self.bounce_progress = progress.clamp(0., 1.);
                self.bounce_export = Some(receiver);
                ctx.request_repaint_after(std::time::Duration::from_millis(35));
            }
            Ok(BounceUpdate::Finished(Ok(path))) => {
                self.bounce_progress = 1.;
                self.status = format!("WAV exported to {}", path.display());
            }
            Ok(BounceUpdate::Finished(Err(error))) => {
                self.status = format!("WAV export failed: {error}");
            }
            Err(TryRecvError::Empty) => {
                self.bounce_export = Some(receiver);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(TryRecvError::Disconnected) => {
                self.status = "Bounce worker stopped unexpectedly".into();
            }
        }
    }

    pub(super) fn refresh_voicebanks(&mut self) {
        if self.voicebanks_scanned {
            return;
        }
        if self.voicebank_import.is_some() {
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let progress_sender = sender.clone();
            let scan = engine::scan_voice_choices(UTAU_ENGINE_ID, &root, &mut move |progress| {
                let _ = progress_sender.send(VoicebankImportMessage::Progress(
                    progress.completed,
                    progress.total,
                    progress.stage,
                ));
            });
            let (banks, warnings) = scan.map_or_else(
                |error| (Vec::new(), vec![error]),
                |scan| {
                    let banks = scan
                        .voices
                        .into_iter()
                        .filter_map(|choice| {
                            freeloid_engine_utau::load_installed_voicebank(&choice.root_path).ok()
                        })
                        .collect();
                    (banks, scan.warnings)
                },
            );
            let _ = sender.send(VoicebankImportMessage::Scanned(banks, warnings));
        });
        self.voicebank_import = Some(receiver);
        self.voicebank_import_progress = (0., "Scanning voicebanks".into());
    }

    pub(super) fn resolve_project_singers(&mut self) {
        let root = self.voicebank_dir();
        self.voicebanks
            .sort_by_key(|bank| bank_install_time(&bank.root));
        for track in &mut self.project.tracks {
            if engine::backend(&track.engine_id) != Ok(engine::Backend::Utau) {
                continue;
            }
            let Some(singer_name) = track
                .voicebank_name
                .as_deref()
                .or(track.singer_name.as_deref())
                .or(track.singer_id.as_deref())
            else {
                continue;
            };
            if let Some(bank) = self.voicebanks.iter().find(|bank| {
                let relative_path = bank
                    .root
                    .strip_prefix(&root)
                    .ok()
                    .map(|path| path.to_string_lossy().replace('\\', "/"));
                bank.matches_identity(singer_name, relative_path.as_deref())
            }) {
                track.voicebank_path = bank.root.to_str().map(str::to_owned);
                track.voicebank_name = Some(bank.info.name.clone());
                track.singer_name = Some(bank.info.name.clone());
                track.singer_id = Some(bank.info.name.clone());
                let fallback = engine::default_phonemizer_id(UTAU_ENGINE_ID).unwrap_or_default();
                if (track.phonemizer.trim().is_empty() || track.phonemizer == fallback)
                    && let Some(default_phonemizer) = bank.info.default_phonemizer.as_deref()
                    && engine::supports_phonemizer(UTAU_ENGINE_ID, default_phonemizer)
                {
                    track.phonemizer = default_phonemizer.to_owned();
                }
            }
        }
        self.selected_voicebank = self
            .selected_voicebank
            .filter(|index| *index < self.voicebanks.len());
    }

    pub(super) fn import_voicebank_zip(&mut self) {
        let Some(archive) = rfd::FileDialog::new()
            .add_filter("Voicebank ZIP", &["zip"])
            .pick_file()
        else {
            return;
        };
        self.install_voicebank_zip(&archive);
    }

    pub(super) fn install_voicebank_zip(&mut self, archive: &Path) {
        if self.voicebank_import.is_some() {
            return;
        }
        let banks_directory = self.voicebank_dir();
        let archive = archive.to_path_buf();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let progress_sender = sender.clone();
            let result = engine::install_voice_choice(
                UTAU_ENGINE_ID,
                &archive,
                &banks_directory,
                &mut move |progress| {
                    let _ = progress_sender.send(VoicebankImportMessage::Progress(
                        progress.completed,
                        progress.total,
                        progress.stage,
                    ));
                },
            )
            .and_then(|installed| {
                let bank =
                    freeloid_engine_utau::load_installed_voicebank(&installed.voice.root_path)
                        .map_err(|error| error.to_string())?;
                let source = bank
                    .info
                    .portrait
                    .as_deref()
                    .or(bank.info.image.as_deref())
                    .map(|path| {
                        if path.is_absolute() {
                            path.to_path_buf()
                        } else {
                            bank.root.join(path)
                        }
                    });
                save_cropped_bank_portrait(&bank.root, source.as_deref())?;
                Ok((bank, installed.already_installed))
            });
            let _ = sender.send(VoicebankImportMessage::Finished(result));
        });
        self.voicebank_import = Some(receiver);
        self.voicebank_install_started = Some(Instant::now());
        self.voicebank_install_result = None;
        self.voicebank_import_progress = (0., "Starting voicebank import".into());
        self.status = "Importing voicebank…".into();
    }

    pub(super) fn poll_voicebank_import(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.voicebank_install_result.take() {
            let elapsed = self
                .voicebank_install_started
                .map_or(Duration::from_secs(1), |started| started.elapsed());
            if elapsed < Duration::from_secs(1) {
                self.voicebank_install_result = Some(result);
                self.voicebank_import_progress = (
                    (elapsed.as_secs_f32()).min(0.95),
                    "Finishing installation".into(),
                );
                ctx.request_repaint_after(Duration::from_millis(25));
                return;
            }
            self.voicebank_install_started = None;
            self.voicebank_import = None;
            self.voicebank_import_progress = (0., String::new());
            self.complete_voicebank_install(result);
            return;
        }
        let Some(receiver) = self.voicebank_import.as_ref() else {
            return;
        };
        for _ in 0..32 {
            match receiver.try_recv() {
                Ok(VoicebankImportMessage::Progress(completed, total, stage)) => {
                    self.voicebank_import_progress = (
                        if total == 0 {
                            0.
                        } else {
                            completed as f32 / total as f32
                        },
                        if total == 0 {
                            stage.to_owned()
                        } else {
                            format!("{stage}: {completed}/{total}")
                        },
                    );
                }
                Ok(VoicebankImportMessage::Finished(result)) => {
                    if self.voicebank_install_started.is_some() {
                        self.voicebank_install_result = Some(result);
                        let elapsed = self
                            .voicebank_install_started
                            .map_or(Duration::ZERO, |started| started.elapsed());
                        if elapsed < Duration::from_secs(1) {
                            self.voicebank_import_progress = (
                                elapsed.as_secs_f32().min(0.95),
                                "Finishing installation".into(),
                            );
                            ctx.request_repaint_after(Duration::from_millis(25));
                            return;
                        }
                        let result = self.voicebank_install_result.take().unwrap();
                        self.voicebank_install_started = None;
                        self.voicebank_import = None;
                        self.voicebank_import_progress = (0., String::new());
                        self.complete_voicebank_install(result);
                    } else {
                        self.voicebank_import = None;
                    }
                    return;
                }
                Ok(VoicebankImportMessage::Scanned(banks, warnings)) => {
                    self.voicebank_import = None;
                    self.voicebanks_scanned = true;
                    self.voicebank_import_progress = (0., String::new());
                    self.voicebanks = banks;
                    self.resolve_project_singers();
                    self.voicebank_scan_warnings = warnings;
                    self.update_voicebank_summary_status();
                    return;
                }
                Ok(VoicebankImportMessage::Loaded(result, project, target)) => {
                    self.voicebank_import = None;
                    self.voicebank_import_progress = (0., String::new());
                    match result {
                        Ok(bank) => {
                            let bank_root = bank.root.clone();
                            if self
                                .voicebanks
                                .iter()
                                .position(|existing| existing.root == bank.root)
                                .is_none()
                            {
                                self.voicebanks.push(bank);
                            }
                            self.voicebanks
                                .sort_by_key(|bank| bank_install_time(&bank.root));
                            let index = self
                                .voicebanks
                                .iter()
                                .position(|bank| bank.root == bank_root)
                                .unwrap_or(0);
                            self.status = format!(
                                "Loaded {} • {} usable aliases. Select it in the voice list",
                                self.voicebanks[index].info.display_name(),
                                self.voicebanks[index].info.sample_count
                            );
                            if self.project.id == project {
                                if let Some(track_index) = target.and_then(|target| {
                                    self.project
                                        .tracks
                                        .iter()
                                        .position(|track| track == &target)
                                }) {
                                    self.selected_track = track_index;
                                }
                                self.show_or_defer_singer_picker(UTAU_ENGINE_ID);
                            }
                        }
                        Err(error) => {
                            self.status = format!("Could not load voicebank folder: {error}")
                        }
                    }
                    return;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(24));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.voicebank_import = None;
                    self.status = "Voicebank import worker stopped unexpectedly".into();
                    return;
                }
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(8));
    }

    pub(super) fn complete_voicebank_install(
        &mut self,
        result: Result<(freeloid_engine_utau::Voicebank, bool), String>,
    ) {
        match result {
            Ok((bank, already_installed)) => {
                let bank_root = bank.root.clone();
                let name = bank.info.display_name().to_owned();
                let sample_count = bank.info.sample_count;
                if let Some(existing) = self
                    .voicebanks
                    .iter_mut()
                    .find(|existing| existing.root == bank_root)
                {
                    *existing = bank;
                } else {
                    self.voicebanks.push(bank);
                }
                self.voicebanks
                    .sort_by_key(|bank| bank_install_time(&bank.root));
                self.show_or_defer_singer_picker(UTAU_ENGINE_ID);
                self.status = if sample_count == 0 {
                    format!("Imported {name}, but no usable oto.ini aliases were found")
                } else if already_installed {
                    format!("{name} is installed. Select it in the voice list")
                } else {
                    format!("Imported {name} • {sample_count} usable voice samples")
                };
            }
            Err(error) => self.status = format!("Voicebank import failed: {error}"),
        }
    }

    pub(super) fn utau_bank_storage_root(&self, bank_root: &Path) -> PathBuf {
        let banks_directory = self.voicebank_dir();
        bank_root
            .strip_prefix(&banks_directory)
            .ok()
            .and_then(|relative| relative.components().next())
            .map_or_else(
                || bank_root.to_path_buf(),
                |first| banks_directory.join(first.as_os_str()),
            )
    }

    pub(super) fn delete_voicebank_folder(&mut self, folder: PathBuf) {
        if self.voicebank_delete.is_some() {
            self.status = "Wait for the current voicebank deletion to finish".into();
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let worker_folder = folder.clone();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result = fs::remove_dir_all(&worker_folder).map_err(|error| error.to_string());
            let _ = sender.send((worker_folder, result));
        });
        self.voicebank_delete = Some(receiver);
        self.status = format!("Deleting voicebank folder {}…", folder.display());
    }

    pub(super) fn poll_voicebank_delete(&mut self) {
        let Some(receiver) = self.voicebank_delete.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok((folder, Ok(()))) => {
                self.voicebank_delete = None;
                let banks_directory = self.voicebank_dir();
                self.voicebanks.retain(|bank| {
                    let storage = bank
                        .root
                        .strip_prefix(&banks_directory)
                        .ok()
                        .and_then(|relative| relative.components().next())
                        .map(|first| banks_directory.join(first.as_os_str()));
                    storage.as_deref() != Some(folder.as_path())
                });
                self.synthv_banks.retain(|bank| bank.root != folder);
                self.v6_banks.retain(|bank| bank.root != folder);
                for track in &mut self.project.tracks {
                    let Some(path) = track.voicebank_path.as_deref() else {
                        continue;
                    };
                    if Path::new(path).starts_with(&folder) {
                        engine::clear_voice(track);
                    }
                }
                self.selected_voicebank = None;
                self.voice_catalog.refresh_installed_state();
                self.status = format!("Deleted voicebank folder {}", folder.display());
            }
            Ok((folder, Err(error))) => {
                self.voicebank_delete = None;
                self.status = format!("Could not delete {}: {error}", folder.display());
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.voicebank_delete = None;
                self.status = "Voicebank deletion worker stopped unexpectedly".into();
            }
        }
    }

    pub(super) fn load_voicebank_folder(&mut self, folder: &std::path::Path) {
        if self.voicebank_import.is_some() {
            self.status = "Wait for the current voicebank task to finish".into();
            return;
        }
        let folder = folder.to_path_buf();
        let project = self.project.id;
        let target = self
            .project
            .tracks
            .get(self.singer_target_track.unwrap_or(self.selected_track))
            .cloned();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result = freeloid_engine_utau::load_installed_voicebank(&folder)
                .map_err(|error| error.to_string());
            let _ = sender.send(VoicebankImportMessage::Loaded(result, project, target));
        });
        self.voicebank_import = Some(receiver);
        self.voicebank_import_progress = (0., "Indexing voicebank folder".into());
    }
}
