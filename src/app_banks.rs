use super::*;
use crate::{tr, trn};

impl FreeloidApp {
    pub(super) fn total_voicebank_count(&self) -> usize {
        self.voicebanks.len()
            + self.synthv_banks.len()
            + self.v4_banks.len()
            + self.v6_banks.len()
            + self.v7_banks.len()
    }

    pub(super) fn update_voicebank_summary_status(&mut self) {
        if !self.voicebanks_scanned
            || !self.synthv_banks_scanned
            || !self.v4_banks_scanned
            || !self.v6_banks_scanned
            || !self.v7_banks_scanned
        {
            return;
        }
        self.status = self
            .voicebank_scan_warnings
            .first()
            .cloned()
            .unwrap_or_else(|| {
                trn!(
                    "banks.available",
                    self.total_voicebank_count(),
                    "{count} voicebank available",
                    "{count} voicebanks available"
                )
            });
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
                self.status = tr!(
                    "banks.synthv_scan_stopped",
                    "SynthV voice scan stopped unexpectedly"
                );
            }
        }
    }

    pub(super) fn scan_v4_banks(&mut self) {
        if self.v4_banks_scanned || self.v4_bank_scan.is_some() {
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel::<Vec<V4Bank>>();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let scan = engine::scan_voice_choices(model::V4_ENGINE_ID, &root, &mut |_| {});
            let banks: Vec<V4Bank> = scan
                .map(|scan| {
                    scan.voices
                        .into_iter()
                        .filter_map(|choice| V4Bank::from_voice_path(choice.voice_path))
                        .collect()
                })
                .unwrap_or_default();
            for bank in &banks {
                let _ = save_cropped_bank_portrait(
                    &bank.root,
                    bank.portrait.as_deref().or(bank.profile.as_deref()),
                );
                let _ = save_cropped_bank_icon(
                    &bank.root,
                    bank.profile.as_deref().or(bank.portrait.as_deref()),
                );
            }
            let _ = sender.send(banks);
        });
        self.v4_bank_scan = Some(receiver);
    }

    pub(super) fn poll_v4_banks(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.v4_bank_scan.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(banks) => {
                self.v4_bank_scan = None;
                self.v4_banks = banks;
                self.v4_banks_scanned = true;
                self.resolve_project_v4();
                self.update_voicebank_summary_status();
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {
                self.v4_bank_scan = None;
                self.v4_banks_scanned = true;
                self.status = tr!(
                    "banks.v4_scan_stopped",
                    "VOCALOID4 voice scan stopped unexpectedly"
                );
            }
        }
    }

    pub(super) fn resolve_project_v4(&mut self) {
        for track in &mut self.project.tracks {
            if engine::backend(&track.engine_id) != Ok(engine::Backend::V4) {
                continue;
            }
            let resolved = track
                .voicebank_name
                .as_deref()
                .or(track.singer_name.as_deref())
                .or(track.singer_id.as_deref())
                .and_then(|name| {
                    self.v4_banks.iter().find(|bank| {
                        freeloid_engine_v4::voice_name_matches(&bank.name, &bank.root, name)
                    })
                })
                .or_else(|| {
                    track.singer_id.as_deref().and_then(|id| {
                        self.v4_banks.iter().find(|bank| {
                            freeloid_engine_v4::voice_path_matches(&bank.root, &bank.voice_path, id)
                        })
                    })
                })
                .or_else(|| {
                    track.voicebank_path.as_deref().and_then(|path| {
                        self.v4_banks.iter().find(|bank| {
                            freeloid_engine_v4::voice_path_matches(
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

    pub(super) fn import_v4_voice(&mut self) {
        if self.v4_import.is_some() {
            self.status = tr!(
                "banks.wait_v4_import",
                "Wait for the current VOCALOID4 import to finish"
            );
            return;
        }
        let Some(archive) = rfd::FileDialog::new()
            .add_filter(
                tr!(
                    "dialog.v4_voicebank_zip",
                    "VOCALOID4 voicebank archive (.tar.xz, .zip)"
                ),
                &["tar.xz", "zip"],
            )
            .pick_file()
        else {
            return;
        };
        self.install_v4_voice(archive);
    }

    pub(super) fn install_v4_voice(&mut self, archive: PathBuf) {
        if self.v4_import.is_some() {
            self.status = tr!(
                "banks.wait_v4_import",
                "Wait for the current VOCALOID4 import to finish"
            );
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let progress_sender = sender.clone();
            let mut report_progress = move |update: freeloid_engine_api::VoiceProviderProgress| {
                let _ = progress_sender.send(V4ImportMessage::Progress {
                    completed: update.completed as u64,
                    total: update.total as u64,
                });
            };
            let result = engine::install_voice_choice(
                model::V4_ENGINE_ID,
                &archive,
                &root,
                &mut report_progress,
            )
            .and_then(|installed| {
                let path = installed.voice.voice_path;
                let bank = V4Bank::from_voice_path(path.clone()).ok_or_else(|| {
                    tr!(
                        "banks.v4_installed_missing",
                        "Installed VOCALOID4 voice model is missing"
                    )
                })?;
                save_cropped_bank_portrait(
                    &bank.root,
                    bank.portrait.as_deref().or(bank.profile.as_deref()),
                )?;
                save_cropped_bank_icon(
                    &bank.root,
                    bank.profile.as_deref().or(bank.portrait.as_deref()),
                )?;
                Ok(path)
            });
            let _ = sender.send(V4ImportMessage::Finished(result));
        });
        self.v4_import = Some(receiver);
        self.v4_import_result = None;
        self.v4_import_progress = 0.;
        self.v4_import_bytes = None;
        self.v4_import_eta = None;
        self.v4_import_eta_tracker = ProgressEta::default();
        self.status = tr!(
            "banks.unpacking_v4",
            "Unpacking and checking VOCALOID4 voice…"
        );
    }

    pub(super) fn poll_v4_import(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.v4_import.take() else {
            return;
        };
        let mut finished = None;
        loop {
            match receiver.try_recv() {
                Ok(V4ImportMessage::Progress { completed, total }) => {
                    if total > 0 {
                        let fraction =
                            (completed.min(total) as f64 / total as f64).clamp(0.0, 1.0) as f32;
                        self.v4_import_progress = fraction.min(0.995);
                        self.v4_import_bytes = Some((completed, total));
                        self.v4_import_eta = self
                            .v4_import_eta_tracker
                            .update(fraction, Instant::now());
                    }
                }
                Ok(V4ImportMessage::Finished(result)) => {
                    finished = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => {
                    self.v4_import = Some(receiver);
                    ctx.request_repaint_after(Duration::from_millis(30));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    finished = Some(Err(
                        "VOCALOID4 voice import worker stopped unexpectedly".into()
                    ));
                    break;
                }
            }
        }
        self.v4_import_progress = 1.0;
        self.v4_import_bytes = None;
        self.v4_import_eta = None;
        let Some(result) = finished else {
            return;
        };
        match result {
            Ok(path) => {
                let bank = V4Bank::from_voice_path(path.clone());
                let name = bank.as_ref().map_or_else(
                    || tr!("banks.v4_voice_fallback", "VOCALOID4 voice"),
                    |bank| bank.name.clone(),
                );
                if let Some(bank) = bank {
                    self.v4_banks
                        .retain(|item| item.voice_path != bank.voice_path);
                    self.v4_banks.push(bank);
                    let scanned = freeloid_engine_v4::scan_voice_banks(&self.voicebank_dir());
                    if !scanned.is_empty() {
                        self.v4_banks = scanned;
                    }
                    sort_v4_banks(&mut self.v4_banks);
                    self.v4_banks_scanned = true;
                }
                self.show_or_defer_singer_picker(model::V4_ENGINE_ID);
                self.status = tr!(
                    "banks.v4_voice_installed",
                    "VOCALOID4 voice installed: {name}. Select it in the voice list.",
                    name = name
                );
            }
            Err(error) => {
                self.status = tr!(
                    "banks.v4_import_failed",
                    "Could not import VOCALOID4 voice: {error}",
                    error = error
                )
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
                self.status = tr!(
                    "banks.v6_scan_stopped",
                    "VOCALOID6 voice scan stopped unexpectedly"
                );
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
            self.status = tr!(
                "banks.wait_v6_import",
                "Wait for the current VOCALOID6 import to finish"
            );
            return;
        }
        let Some(archive) = rfd::FileDialog::new()
            .add_filter(
                tr!("dialog.v6_voicebank_zip", "VOCALOID6 voicebank ZIP"),
                &["zip"],
            )
            .pick_file()
        else {
            return;
        };
        self.install_v6_voice(archive);
    }

    pub(super) fn install_v6_voice(&mut self, archive: PathBuf) {
        if self.v6_import.is_some() {
            self.status = tr!(
                "banks.wait_v6_import",
                "Wait for the current VOCALOID6 import to finish"
            );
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
                            tr!(
                                "banks.v6_installed_missing",
                                "Installed VOCALOID6 voice model is missing"
                            )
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
        self.status = tr!(
            "banks.unpacking_v6",
            "Unpacking and checking VOCALOID6 voice…"
        );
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
                let name = bank.as_ref().map_or_else(
                    || tr!("banks.v6_voice_fallback", "VOCALOID6 voice"),
                    |bank| bank.name.clone(),
                );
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
                self.status = tr!(
                    "banks.v6_voice_installed",
                    "VOCALOID6 voice installed: {name}. Select it in the voice list.",
                    name = name
                );
            }
            Err(error) => {
                self.status = tr!(
                    "banks.v6_import_failed",
                    "Could not import VOCALOID6 voice: {error}",
                    error = error
                )
            }
        }
    }

    pub(super) fn scan_v7_banks(&mut self) {
        if self.v7_banks_scanned || self.v7_bank_scan.is_some() {
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel::<Vec<V7Bank>>();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let scan = engine::scan_voice_choices(model::V7_ENGINE_ID, &root, &mut |_| {});
            let banks = scan
                .map(|scan| {
                    scan.voices
                        .into_iter()
                        .filter_map(|choice| V7Bank::from_voice_path(choice.voice_path))
                        .collect()
                })
                .unwrap_or_default();
            let _ = sender.send(banks);
        });
        self.v7_bank_scan = Some(receiver);
    }

    pub(super) fn poll_v7_banks(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.v7_bank_scan.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(banks) => {
                self.v7_bank_scan = None;
                self.v7_banks = banks;
                self.v7_banks_scanned = true;
                self.resolve_project_v7();
                self.update_voicebank_summary_status();
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {
                self.v7_bank_scan = None;
                self.v7_banks_scanned = true;
                self.status = tr!(
                    "banks.v7_scan_stopped",
                    "VOCALOID7 voice scan stopped unexpectedly"
                );
            }
        }
    }

    pub(super) fn resolve_project_v7(&mut self) {
        for track in &mut self.project.tracks {
            if engine::backend(&track.engine_id) != Ok(engine::Backend::V7) {
                continue;
            }
            let resolved = track
                .voicebank_name
                .as_deref()
                .or(track.singer_name.as_deref())
                .or(track.singer_id.as_deref())
                .and_then(|name| {
                    self.v7_banks.iter().find(|bank| {
                        freeloid_engine_v7::voice_name_matches(&bank.name, &bank.root, name)
                    })
                })
                .or_else(|| {
                    track.singer_id.as_deref().and_then(|id| {
                        self.v7_banks.iter().find(|bank| {
                            freeloid_engine_v7::voice_path_matches(&bank.root, &bank.voice_path, id)
                        })
                    })
                })
                .or_else(|| {
                    track.voicebank_path.as_deref().and_then(|path| {
                        self.v7_banks.iter().find(|bank| {
                            freeloid_engine_v7::voice_path_matches(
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

    pub(super) fn import_v7_voice(&mut self) {
        if self.v7_import.is_some() {
            self.status = tr!(
                "banks.wait_v7_import",
                "Wait for the current VOCALOID7 import to finish"
            );
            return;
        }
        let Some(archive) = rfd::FileDialog::new()
            .add_filter(
                tr!("dialog.v7_voicebank_zip", "VOCALOID7 voicebank ZIP"),
                &["zip"],
            )
            .pick_file()
        else {
            return;
        };
        self.install_v7_voice(archive);
    }

    pub(super) fn install_v7_voice(&mut self, archive: PathBuf) {
        if self.v7_import.is_some() {
            self.status = tr!(
                "banks.wait_v7_import",
                "Wait for the current VOCALOID7 import to finish"
            );
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result =
                engine::install_voice_choice(model::V7_ENGINE_ID, &archive, &root, &mut |_| {})
                    .and_then(|installed| {
                        let path = installed.voice.voice_path;
                        let bank = V7Bank::from_voice_path(path.clone()).ok_or_else(|| {
                            tr!(
                                "banks.v7_installed_missing",
                                "Installed VOCALOID7 voice model is missing"
                            )
                        })?;
                        save_cropped_bank_portrait(
                            &bank.root,
                            bank.portrait.as_deref().or(bank.profile.as_deref()),
                        )?;
                        Ok(path)
                    });
            let _ = sender.send(V7ImportMessage::Finished(result));
        });
        self.v7_import = Some(receiver);
        self.v7_import_started = Some(Instant::now());
        self.v7_import_result = None;
        self.v7_import_progress = 0.;
        self.status = tr!(
            "banks.unpacking_v7",
            "Unpacking and checking VOCALOID7 voice…"
        );
    }

    pub(super) fn poll_v7_import(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.v7_import.as_ref() else {
            return;
        };
        if let Ok(V7ImportMessage::Finished(result)) = receiver.try_recv() {
            self.v7_import_result = Some(result);
        }
        let elapsed = self
            .v7_import_started
            .map_or(Duration::ZERO, |started| started.elapsed());
        self.v7_import_progress = (elapsed.as_secs_f32() / 1.0).min(0.9);
        if elapsed < Duration::from_secs(1) || self.v7_import_result.is_none() {
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        self.v7_import_progress = 1.;
        self.v7_import = None;
        self.v7_import_started = None;
        let Some(result) = self.v7_import_result.take() else {
            return;
        };
        match result {
            Ok(path) => {
                let bank = V7Bank::from_voice_path(path.clone());
                let name = bank.as_ref().map_or_else(
                    || tr!("banks.v7_voice_fallback", "VOCALOID7 voice"),
                    |bank| bank.name.clone(),
                );
                if let Some(bank) = bank {
                    self.v7_banks
                        .retain(|item| item.voice_path != bank.voice_path);
                    self.v7_banks.push(bank);
                    let scanned = freeloid_engine_v7::scan_voice_banks(&self.voicebank_dir());
                    if !scanned.is_empty() {
                        self.v7_banks = scanned;
                    }
                    sort_v7_banks(&mut self.v7_banks);
                    self.v7_banks_scanned = true;
                }
                self.show_or_defer_singer_picker(model::V7_ENGINE_ID);
                self.status = tr!(
                    "banks.v7_voice_installed",
                    "VOCALOID7 voice installed: {name}. Select it in the voice list.",
                    name = name
                );
            }
            Err(error) => {
                self.status = tr!(
                    "banks.v7_import_failed",
                    "Could not import VOCALOID7 voice: {error}",
                    error = error
                )
            }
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
            self.status = tr!(
                "banks.wait_synthv_import",
                "Wait for the current SynthV import to finish"
            );
            return;
        }
        let Some(archive) = rfd::FileDialog::new()
            .add_filter(tr!("dialog.synthv_voice", "SynthV voice"), &["svpk"])
            .pick_file()
        else {
            return;
        };
        self.install_synthv_voice(archive);
    }

    pub(super) fn install_synthv_voice(&mut self, archive: PathBuf) {
        if self.synthv_import.is_some() {
            self.status = tr!(
                "banks.wait_synthv_import",
                "Wait for the current SynthV import to finish"
            );
            return;
        }
        let root = self.voicebank_dir();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result =
                engine::install_voice_choice(model::SYNTHV_ENGINE_ID, &archive, &root, &mut |_| {})
                    .and_then(|installed| {
                        let path = installed.voice.voice_path;
                        let bank = SynthVBank::from_voice_path(path.clone()).ok_or_else(|| {
                            tr!(
                                "banks.synthv_installed_missing",
                                "Installed SynthV voice model is missing"
                            )
                        })?;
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
        self.status = tr!(
            "banks.unpacking_synthv",
            "Unpacking and checking SynthV voice…"
        );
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
                let name = bank.as_ref().map_or_else(
                    || tr!("banks.synthv_voice_fallback", "SynthV voice"),
                    |bank| bank.name.clone(),
                );
                if let Some(bank) = bank {
                    self.synthv_banks
                        .retain(|item| item.voice_path != bank.voice_path);
                    self.synthv_banks.push(bank);
                    sort_synthv_banks(&mut self.synthv_banks);
                    self.synthv_banks_scanned = true;
                }
                self.show_or_defer_singer_picker(model::SYNTHV_ENGINE_ID);
                self.status = tr!(
                    "banks.synthv_voice_installed",
                    "SynthV voice installed: {name}. Select it in the voice list.",
                    name = name
                );
            }
            Err(error) => {
                self.status = tr!(
                    "banks.synthv_import_failed",
                    "Could not import SynthV voice: {error}",
                    error = error
                )
            }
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
                                self.status = tr!("render.complete", "Voice rendering complete");
                            }
                        }
                        Err(error) => {
                            self.audio.stop();
                            self.playing = false;
                            self.synthv_render = None;
                            self.status = tr!(
                                "render.failed",
                                "Voice render failed: {error}",
                                error = error
                            );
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
                    self.status = tr!(
                        "render.worker_stopped",
                        "Voice render worker stopped unexpectedly"
                    );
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
                self.status = tr!(
                    "voice_settings.inspect_failed",
                    "Could not inspect voice settings: {error}",
                    error = error
                );
                ctx.request_repaint();
            }
            Err(TryRecvError::Empty) => {
                self.voice_settings_scan = Some(receiver);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(TryRecvError::Disconnected) => {
                self.status = tr!(
                    "voice_settings.scan_stopped",
                    "Voice settings scan stopped unexpectedly"
                );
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
                self.status = tr!(
                    "bounce.wav_exported",
                    "WAV exported to {path}",
                    path = path.display()
                );
            }
            Ok(BounceUpdate::Finished(Err(error))) => {
                self.status = tr!(
                    "bounce.wav_failed",
                    "WAV export failed: {error}",
                    error = error
                );
            }
            Err(TryRecvError::Empty) => {
                self.bounce_export = Some(receiver);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(TryRecvError::Disconnected) => {
                self.status = tr!(
                    "bounce.worker_stopped",
                    "Bounce worker stopped unexpectedly"
                );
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
        self.voicebank_import_progress = (0., tr!("banks.scanning", "Scanning voicebanks"));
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
            .add_filter(tr!("dialog.voicebank_zip", "Voicebank ZIP"), &["zip"])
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
        self.voicebank_import_progress = (
            0.,
            tr!("banks.starting_import", "Starting voicebank import"),
        );
        self.status = tr!("banks.importing", "Importing voicebank…");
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
                    tr!("banks.finishing_install", "Finishing installation"),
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
                            tr!(
                                "banks.progress_stage",
                                "{stage}: {completed}/{total}",
                                stage = stage,
                                completed = completed,
                                total = total
                            )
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
                                tr!("banks.finishing_install", "Finishing installation"),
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
                            self.status = tr!(
                                "banks.loaded_summary",
                                "Loaded {name} • {aliases} usable aliases. Select it in the voice list",
                                name = self.voicebanks[index].info.display_name(),
                                aliases = self.voicebanks[index].info.sample_count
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
                            self.status = tr!(
                                "banks.load_folder_failed",
                                "Could not load voicebank folder: {error}",
                                error = error
                            )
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
                    self.status = tr!(
                        "banks.import_worker_stopped",
                        "Voicebank import worker stopped unexpectedly"
                    );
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
                    tr!(
                        "banks.imported_no_aliases",
                        "Imported {name}, but no usable oto.ini aliases were found",
                        name = name
                    )
                } else if already_installed {
                    tr!(
                        "banks.installed_select",
                        "{name} is installed. Select it in the voice list",
                        name = name
                    )
                } else {
                    tr!(
                        "banks.imported_samples",
                        "Imported {name} • {count} usable voice samples",
                        name = name,
                        count = sample_count
                    )
                };
            }
            Err(error) => {
                self.status = tr!(
                    "banks.import_failed",
                    "Voicebank import failed: {error}",
                    error = error
                )
            }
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
            self.status = tr!(
                "banks.wait_delete",
                "Wait for the current voicebank deletion to finish"
            );
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let worker_folder = folder.clone();
        crate::platform::spawn_worker("voicebank-worker", move || {
            let result = fs::remove_dir_all(&worker_folder).map_err(|error| error.to_string());
            let _ = sender.send((worker_folder, result));
        });
        self.voicebank_delete = Some(receiver);
        self.status = tr!(
            "banks.deleting_folder",
            "Deleting voicebank folder {folder}…",
            folder = folder.display()
        );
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
                self.v4_banks.retain(|bank| bank.root != folder);
                self.v6_banks.retain(|bank| bank.root != folder);
                self.v7_banks.retain(|bank| bank.root != folder);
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
                self.status = tr!(
                    "banks.deleted_folder",
                    "Deleted voicebank folder {folder}",
                    folder = folder.display()
                );
            }
            Ok((folder, Err(error))) => {
                self.voicebank_delete = None;
                self.status = tr!(
                    "banks.delete_failed",
                    "Could not delete {folder}: {error}",
                    folder = folder.display(),
                    error = error
                );
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.voicebank_delete = None;
                self.status = tr!(
                    "banks.delete_worker_stopped",
                    "Voicebank deletion worker stopped unexpectedly"
                );
            }
        }
    }

    pub(super) fn load_voicebank_folder(&mut self, folder: &std::path::Path) {
        if self.voicebank_import.is_some() {
            self.status = tr!(
                "banks.wait_task",
                "Wait for the current voicebank task to finish"
            );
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
        self.voicebank_import_progress = (
            0.,
            tr!("banks.indexing_folder", "Indexing voicebank folder"),
        );
    }
}
