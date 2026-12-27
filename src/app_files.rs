use super::*;

impl FreeloidApp {
    pub(super) fn open(&mut self) {
        let project_extensions = crate::file_formats::FORMAT_REGISTRY
            .iter()
            .flat_map(|format| format.extensions.iter().copied())
            .collect::<Vec<_>>();
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Supported project formats", &project_extensions)
            .add_filter("Audio and video", AUDIO_VIDEO_EXTENSIONS)
            .add_filter("All files", &["*"])
            .pick_file()
        {
            self.open_or_import_path(&path);
        }
    }

    pub(super) fn open_or_import_path(&mut self, path: &Path) {
        if self.file_load.is_some() {
            self.status = "Wait for the current file to finish loading".into();
            return;
        }
        let path = path.to_path_buf();
        let worker_path = path.clone();
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("file-load", move || {
            let result = load_file(&worker_path);
            let _ = sender.send((worker_path, result));
        });
        self.file_load = Some(receiver);
        self.status = format!(
            "Loading {}…",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
    }

    pub(super) fn enqueue_dropped_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.dropped_file_queue.extend(paths);
        self.drop_queue_active = true;
        self.status = format!("Queued {} dropped file(s)", self.dropped_file_queue.len());
    }

    pub(super) fn advance_drop_queue(&mut self) {
        if !self.drop_queue_active
            || self.pending_project_import.is_some()
            || self.file_load.is_some()
            || self.voicebank_import.is_some()
            || self.synthv_import.is_some()
            || self.v6_import.is_some()
        {
            return;
        }
        loop {
            let Some(path) = self.dropped_file_queue.pop_front() else {
                self.drop_queue_active = false;
                if let Some(engine_id) = self.pending_picker_engine.take() {
                    self.open_singer_picker_for_engine(&engine_id);
                }
                return;
            };
            self.process_dropped_path(path);
            if self.pending_project_import.is_some()
                || self.file_load.is_some()
                || self.voicebank_import.is_some()
                || self.synthv_import.is_some()
                || self.v6_import.is_some()
            {
                return;
            }
        }
    }

    pub(super) fn process_dropped_path(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.load_voicebank_folder(&path);
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("svpk"))
        {
            self.install_synthv_voice(path);
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
        {
            if freeloid_engine_v6::archive_is_v6(&path) {
                self.install_v6_voice(path);
            } else {
                self.install_voicebank_zip(&path);
            }
        } else if path.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case("character.txt")
                || name.eq_ignore_ascii_case("character.yaml")
                || name.eq_ignore_ascii_case("character.yml")
        }) {
            if let Some(folder) = path.parent() {
                self.load_voicebank_folder(folder);
            }
        } else {
            self.open_or_import_path(&path);
        }
    }

    pub(super) fn show_or_defer_singer_picker(&mut self, engine_id: &str) {
        if self.drop_queue_active {
            self.pending_picker_engine = Some(engine_id.to_owned());
        } else {
            self.open_singer_picker_for_engine(engine_id);
        }
    }

    pub(super) fn poll_file_load(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.file_load.take() else {
            return;
        };
        match receiver.try_recv() {
            Ok((path, Ok(LoadedFile::Project(project)))) => {
                self.pending_project_import = Some((path, project));
            }
            Ok((
                path,
                Ok(LoadedFile::Audio {
                    duration_ms,
                    waveform,
                }),
            )) => {
                self.add_audio_file_loaded(path, duration_ms, waveform);
            }
            Ok((path, Err(error))) => {
                self.status = format!("Could not load {}: {error}", path.display());
            }
            Err(TryRecvError::Empty) => {
                self.file_load = Some(receiver);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(TryRecvError::Disconnected) => {
                self.status = "File loading worker stopped unexpectedly".into();
            }
        }
    }

    pub(super) fn save(&mut self) {
        let path = self.file_path.clone().or_else(|| {
            rfd::FileDialog::new()
                .set_file_name("Untitled.loid")
                .add_filter("Freeloid project", &["loid"])
                .save_file()
        });
        if let Some(mut path) = path {
            path.set_extension("loid");
            let result = export_for_extension("loid", &self.project)
                .and_then(|bytes| fs::write(&path, bytes).map_err(|error| error.to_string()));
            match result {
                Ok(()) => {
                    self.file_path = Some(path.clone());
                    self.window_file_name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| DEFAULT_DOCUMENT_FILE_NAME.into());
                    self.status = "Project saved".into();
                }
                Err(error) => self.status = format!("Could not save project: {error}"),
            }
        }
    }

    pub(super) fn export_format(&mut self, extension: &str) {
        let Some(format) = crate::file_formats::format_for_extension(extension) else {
            self.status = format!("No exporter is registered for .{extension}");
            return;
        };
        let export_extension = format.extensions[0];
        let default_name = self
            .file_path
            .as_ref()
            .and_then(|path| path.file_stem())
            .and_then(|name| name.to_str())
            .map(|name| format!("{name}.{export_extension}"))
            .unwrap_or_else(|| format!("Freeloid.{export_extension}"));
        let Some(mut path) = rfd::FileDialog::new()
            .set_file_name(default_name)
            .add_filter(format.name, format.extensions)
            .save_file()
        else {
            return;
        };
        path.set_extension(export_extension);
        match crate::file_formats::export_for_extension(export_extension, &self.project)
            .and_then(|bytes| fs::write(&path, bytes).map_err(|error| error.to_string()))
        {
            Ok(()) => self.status = format!("{} exported to {}", format.name, path.display()),
            Err(error) => self.status = format!("Could not export {}: {error}", format.name),
        }
    }

    pub(super) fn choose_bounce_path(&mut self) {
        let default_name = self
            .file_path
            .as_ref()
            .and_then(|path| path.file_stem())
            .and_then(|name| name.to_str())
            .map(|name| format!("{name}-bounce.wav"))
            .unwrap_or_else(|| "Freeloid-bounce.wav".into());
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(default_name)
            .add_filter("WAV audio", &["wav"])
            .save_file()
        {
            let mut path = path;
            path.set_extension("wav");
            self.bounce_path_text = path.display().to_string();
        }
    }

    pub(super) fn start_bounce_export(&mut self) {
        if self.bounce_export.is_some() {
            return;
        }
        let path = PathBuf::from(self.bounce_path_text.trim());
        if self.bounce_path_text.trim().is_empty() {
            self.status = "Choose a WAV output path first".into();
            return;
        }
        let mut path = path;
        path.set_extension("wav");
        let selected_tracks = self
            .bounce_track_selection
            .iter()
            .enumerate()
            .filter_map(|(index, selected)| selected.then_some(index))
            .collect::<HashSet<_>>();
        if selected_tracks.is_empty() {
            self.status = "Select at least one track to bounce".into();
            return;
        }
        let mut project = self.project.clone();
        project.tracks = project
            .tracks
            .into_iter()
            .enumerate()
            .filter_map(|(index, track)| selected_tracks.contains(&index).then_some(track))
            .collect();
        self.audio.stop();
        self.playing = false;
        self.bounce_progress = 0.;
        let (sender, receiver) = mpsc::channel();
        crate::platform::spawn_worker("bounce-export", move || {
            let result = audio::export_wav_with_progress(&project, &path, |progress| {
                let _ = sender.send(BounceUpdate::Progress(progress));
            })
            .map(|()| path);
            let _ = sender.send(BounceUpdate::Finished(result));
        });
        self.bounce_export = Some(receiver);
        self.status = "Bouncing selected tracks…".into();
    }

    pub(super) fn show_bounce_panel(&mut self, ui: &mut egui::Ui) {
        self.bounce_track_selection
            .resize(self.project.tracks.len(), true);
        let mut close_bounce = false;
        egui::Panel::right("bounce_export_panel")
            .default_size(RIGHT_PANEL_WIDTH)
            .min_size(RIGHT_PANEL_WIDTH)
            .resizable(false)
            .show(ui, |ui| {
                ui.set_width(RIGHT_PANEL_WIDTH);
                ui.horizontal(|ui| {
                    ui.heading("Bounce to files");
                    if ui.small_button("×").on_hover_text("Close panel").clicked() {
                        close_bounce = true;
                    }
                });
                ui.separator();
                ui.heading("Output file");
                ui.horizontal(|ui| {
                    let picker_width = 38.;
                    let field_width =
                        (ui.available_width() - picker_width - ui.spacing().item_spacing.x)
                            .max(80.);
                    ui.add_sized(
                        [field_width, 36.],
                        egui::TextEdit::singleline(&mut self.bounce_path_text)
                            .hint_text("WAV output path")
                            .background_color(Color32::from_rgb(9, 10, 12)),
                    );
                    if controls::folder_icon_button(
                        ui,
                        Vec2::new(picker_width, 36.),
                        "Choose output file",
                    )
                    .clicked()
                    {
                        self.choose_bounce_path();
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.heading("Tracks in mix");
                    if ui.small_button("All").clicked() {
                        self.bounce_track_selection.fill(true);
                    }
                    if ui.small_button("None").clicked() {
                        self.bounce_track_selection.fill(false);
                    }
                });
                egui::ScrollArea::vertical()
                    .max_height(300.)
                    .show(ui, |ui| {
                        for (index, track) in self.project.tracks.iter().enumerate() {
                            let name = if track.name.trim().is_empty() {
                                format!("Track {}", index + 1)
                            } else {
                                track.name.clone()
                            };
                            ui.checkbox(&mut self.bounce_track_selection[index], name);
                        }
                    });
                ui.separator();
                if self.bounce_export.is_some() {
                    ui.add(
                        egui::ProgressBar::new(self.bounce_progress)
                            .show_percentage()
                            .animate(true),
                    );
                    ui.small("Rendering phrases and writing the WAV mix…");
                    ui.small("Cached phrases advance as soon as they are reused.");
                }
                let selected_count = self
                    .bounce_track_selection
                    .iter()
                    .filter(|item| **item)
                    .count();
                ui.add_enabled_ui(self.bounce_export.is_none(), |ui| {
                    if ui
                        .add_sized(
                            [ui.available_width(), 40.],
                            egui::Button::new(format!("Export one WAV · {selected_count} tracks")),
                        )
                        .clicked()
                    {
                        self.start_bounce_export();
                    }
                });
            });
        if close_bounce {
            self.show_bounce = false;
        }
    }

    pub(super) fn apply_pending_project_import(&mut self, open_as_new_project: bool) {
        let Some((path, mut imported)) = self.pending_project_import.take() else {
            return;
        };
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
        let label =
            if extension.eq_ignore_ascii_case("mid") || extension.eq_ignore_ascii_case("midi") {
                "MIDI"
            } else {
                "project"
            };
        let imported_count = imported.tracks.len();
        self.audio.stop();
        self.playing = false;
        self.runtime_engine_states.clear();
        if open_as_new_project {
            self.project = imported;
            self.file_path = extension.eq_ignore_ascii_case("loid").then(|| path.clone());
            self.window_file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| DEFAULT_DOCUMENT_FILE_NAME.into());
            self.reset_document();
            self.refresh_voicebanks();
            self.scan_synthv_banks();
            self.scan_v6_banks();
            self.selected_track = 0;
            self.selected_part = 0;
            self.selected_note = None;
            self.playhead = 0.0;
        } else {
            self.snapshot();
            self.project.tracks.append(&mut imported.tracks);
            self.project.validate();
            self.selected_track = self.project.tracks.len().saturating_sub(imported_count);
            self.selected_part = 0;
            self.selected_note = None;
            self.selected_notes.clear();
            self.open_part(self.selected_track, 0);
        }
        self.status = format!(
            "{} {} {} tracks",
            if open_as_new_project {
                "Opened"
            } else {
                "Added"
            },
            imported_count,
            if label == "MIDI" { "MIDI" } else { "imported" }
        );
        if open_as_new_project && let Some(name) = path.file_stem() {
            self.project.name = name.to_string_lossy().into_owned();
        }
        if self.voicebanks_scanned {
            self.resolve_project_singers();
        }
        if self.synthv_banks_scanned {
            self.resolve_project_synthv();
        }
        if self.v6_banks_scanned {
            self.resolve_project_v6();
        }
    }

    pub(super) fn import_audio(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Audio and video", AUDIO_VIDEO_EXTENSIONS)
            .add_filter("All files", &["*"])
            .pick_file()
        else {
            return;
        };
        self.open_or_import_path(&path);
    }

    pub(super) fn add_audio_file_loaded(
        &mut self,
        path: PathBuf,
        duration_ms: f64,
        waveform: Vec<[f32; 2]>,
    ) {
        let axis = self.project.axis();
        let start = self.playhead.round() as i32;
        let end = axis.tick(axis.ms(start as f64) + duration_ms).round() as i32;
        self.snapshot();
        let track_number = self.project.tracks.len() + 1;
        let mut track = Track::new(format!("Track {track_number}"), Vec::new());
        track.audio_parts.push(model::AudioPart {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Audio".into()),
            path: path.to_string_lossy().into_owned(),
            position: start,
            duration: (end - start).max(1),
            source_duration_ms: duration_ms,
            source_offset_ms: 0.,
            trim_end_ms: 0.,
            fade_in: 0,
            fade_out: 0,
            peaks: Vec::new(),
            waveform,
        });
        self.project.tracks.push(track);
        self.selected_track = track_number - 1;
        self.selected_audio = Some(0);
        self.arrangement_view.focused = true;
        self.status = format!("Imported audio part {}", 1);
    }
}
