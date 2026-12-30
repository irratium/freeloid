use super::*;
use crate::tr;

pub(super) const IMAGE_TEXTURE_OPTIONS: egui::TextureOptions =
    egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));

pub(super) fn image_theme_color(image: &image::RgbaImage) -> Color32 {
    let step = (image.width().max(image.height()) / 64).max(1) as usize;
    let mut red = 0.0f64;
    let mut green = 0.0f64;
    let mut blue = 0.0f64;
    let mut total = 0.0f64;
    for y in (0..image.height()).step_by(step) {
        for x in (0..image.width()).step_by(step) {
            let pixel = image.get_pixel(x, y).0;
            if pixel[3] < 128 {
                continue;
            }
            let r = f64::from(pixel[0]);
            let g = f64::from(pixel[1]);
            let b = f64::from(pixel[2]);
            let low = r.min(g).min(b);
            let high = r.max(g).max(b);
            if high < 28.0 || low > 246.0 {
                continue;
            }
            let saturation = (high - low) / high.max(1.0);
            let weight = (0.2 + saturation * 1.8) * (1.0 - (high - 150.0).abs() / 300.0);
            red += r * weight;
            green += g * weight;
            blue += b * weight;
            total += weight;
        }
    }
    if total == 0.0 {
        return Color32::from_rgb(116, 124, 150);
    }
    Color32::from_rgb(
        (red / total).round() as u8,
        (green / total).round() as u8,
        (blue / total).round() as u8,
    )
}

pub(super) fn save_cropped_bank_portrait(root: &Path, source: Option<&Path>) -> Result<(), String> {
    let destination = root.join("freeloid-portrait.png");
    if destination.is_file() {
        return Ok(());
    }
    let Some(source) = source.filter(|path| path.is_file()) else {
        return Ok(());
    };
    let Some(image) = decode_image(source) else {
        return Ok(());
    };
    let image = image.to_rgba8();
    let (width, height) = image.dimensions();
    let mut left = width;
    let mut top = height;
    let mut right = 0;
    let mut bottom = 0;
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel.0[3] != 0 {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
        }
    }
    if left == width || top == height {
        return Ok(());
    }
    let cropped = image::imageops::crop_imm(&image, left, top, right - left, bottom - top);
    cropped
        .to_image()
        .save_with_format(&destination, image::ImageFormat::Png)
        .map_err(|error| {
            tr!(
                "assets.save_portrait_failed",
                "Could not save singer portrait {path}: {error}",
                path = destination.display(),
                error = error
            )
        })
}

pub(super) fn save_cropped_bank_icon(root: &Path, source: Option<&Path>) -> Result<(), String> {
    let destination = root.join("freeloid-icon.png");
    if destination.is_file() {
        return Ok(());
    }
    let Some(source) = source.filter(|path| path.is_file()) else {
        return Ok(());
    };
    let Some(image) = decode_image(source) else {
        return Ok(());
    };
    let image = image.to_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Ok(());
    }
    let side = width.min(height);
    let x = (width - side) / 2;
    let y = (height - side) / 2;
    let cropped = image::imageops::crop_imm(&image, x, y, side, side).to_image();
    let resized =
        image::imageops::resize(&cropped, 256, 256, image::imageops::FilterType::Lanczos3);
    resized
        .save_with_format(&destination, image::ImageFormat::Png)
        .map_err(|error| {
            tr!(
                "assets.save_portrait_failed",
                "Could not save singer portrait {path}: {error}",
                path = destination.display(),
                error = error
            )
        })
}

pub(super) fn decode_image(path: &Path) -> Option<image::DynamicImage> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()
}

impl FreeloidApp {
    pub(super) fn voicebank_dir(&self) -> PathBuf {
        default_voicebank_dir()
    }

    pub(super) fn voicebank_texture(
        &mut self,
        ctx: &egui::Context,
        bank_index: usize,
    ) -> Option<egui::TextureHandle> {
        let bank = self.voicebanks.get(bank_index)?;
        let image = bank.info.image.as_ref()?;
        let path = if image.is_absolute() {
            image.clone()
        } else {
            bank.root.join(image)
        };
        self.texture_for_path(ctx, &path)
    }

    pub(super) fn voicebank_portrait_texture(
        &mut self,
        ctx: &egui::Context,
        bank_index: usize,
    ) -> Option<egui::TextureHandle> {
        let (portrait_paths, profile) = {
            let bank = self.voicebanks.get(bank_index)?;
            let normalize = |image: &PathBuf| {
                if image.is_absolute() {
                    image.clone()
                } else {
                    bank.root.join(image)
                }
            };
            let mut portrait_paths = vec![bank.root.join("freeloid-portrait.png")];
            if let Some(portrait) = bank.info.portrait.as_ref() {
                portrait_paths.push(normalize(portrait));
            }
            let profile = bank.info.image.as_ref().map(normalize);
            (portrait_paths, profile)
        };
        self.portrait_texture_with_fallback(ctx, &portrait_paths, profile.as_deref())
    }

    pub(super) fn texture_for_path(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
    ) -> Option<egui::TextureHandle> {
        let path = path.to_path_buf();
        if let Some(texture) = self.voicebank_images.get(&path) {
            return Some(texture.clone());
        }
        if self.voicebank_image_failures.contains(&path) {
            return None;
        }
        if let Some(receiver) = self.voicebank_image_requests.get(&path) {
            match receiver.try_recv() {
                Ok(Some((color, theme))) => {
                    self.voicebank_image_requests.remove(&path);
                    self.voicebank_theme_colors.insert(path.clone(), theme);
                    let texture = ctx.load_texture(
                        format!("voicebank:{}", path.display()),
                        color,
                        IMAGE_TEXTURE_OPTIONS,
                    );
                    self.voicebank_images.insert(path, texture.clone());
                    return Some(texture);
                }
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    self.voicebank_image_requests.remove(&path);
                    self.voicebank_image_failures.insert(path);
                    return None;
                }
                Err(TryRecvError::Empty) => return None,
            }
        }
        if self.voicebank_image_requests.len() >= 4 {
            return None;
        }
        let (sender, receiver) = mpsc::channel();
        let worker_path = path.clone();
        let ctx = ctx.clone();
        crate::platform::spawn_worker("voicebank-image", move || {
            let decoded = decode_image(&worker_path).map(|image| image.to_rgba8());
            let result = decoded.map(|decoded| {
                let theme = image_theme_color(&decoded);
                let size = [decoded.width() as usize, decoded.height() as usize];
                let color = egui::ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
                (color, theme)
            });
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.voicebank_image_requests.insert(path, receiver);
        None
    }

    pub(super) fn load_texture_immediately(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
    ) -> Option<egui::TextureHandle> {
        if let Some(texture) = self.voicebank_images.get(path) {
            return Some(texture.clone());
        }
        let decoded = decode_image(path)?.to_rgba8();
        let theme = image_theme_color(&decoded);
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [decoded.width() as usize, decoded.height() as usize],
            decoded.as_raw(),
        );
        let texture = ctx.load_texture(
            format!("voicebank:{}", path.display()),
            color,
            IMAGE_TEXTURE_OPTIONS,
        );
        self.voicebank_image_requests.remove(path);
        self.voicebank_image_failures.remove(path);
        self.voicebank_theme_colors
            .insert(path.to_path_buf(), theme);
        self.voicebank_images
            .insert(path.to_path_buf(), texture.clone());
        Some(texture)
    }

    pub(super) fn preload_voicebank_portrait(&mut self, ctx: &egui::Context, index: usize) {
        let Some(paths) = self.voicebanks.get(index).map(|bank| {
            [
                Some(bank.root.join("freeloid-portrait.png")),
                bank.info.portrait.as_ref().map(|path| {
                    if path.is_absolute() {
                        path.clone()
                    } else {
                        bank.root.join(path)
                    }
                }),
                bank.info.image.as_ref().map(|path| {
                    if path.is_absolute() {
                        path.clone()
                    } else {
                        bank.root.join(path)
                    }
                }),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
        }) else {
            return;
        };
        for path in paths {
            if self.load_texture_immediately(ctx, &path).is_some() {
                break;
            }
        }
    }

    pub(super) fn preload_synthv_portrait(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(paths) = self
            .synthv_banks
            .iter()
            .find(|bank| bank.voice_path == path || bank.root == path)
            .map(|bank| {
                [
                    Some(bank.root.join("freeloid-portrait.png")),
                    bank.portrait.clone(),
                    bank.profile.clone(),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
            })
        else {
            return;
        };
        for image in paths {
            if self.load_texture_immediately(ctx, &image).is_some() {
                break;
            }
        }
    }

    pub(super) fn preload_v4_portrait(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(paths) = self
            .v4_banks
            .iter()
            .find(|bank| bank.voice_path == path || bank.root == path)
            .map(|bank| {
                [
                    Some(bank.root.join("freeloid-portrait.png")),
                    bank.portrait.clone(),
                    bank.profile.clone(),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
            })
        else {
            return;
        };
        for image in paths {
            if self.load_texture_immediately(ctx, &image).is_some() {
                break;
            }
        }
    }

    pub(super) fn preload_v6_portrait(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(paths) = self
            .v6_banks
            .iter()
            .find(|bank| bank.voice_path == path || bank.root == path)
            .map(|bank| {
                [
                    Some(bank.root.join("freeloid-portrait.png")),
                    bank.portrait.clone(),
                    bank.profile.clone(),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
            })
        else {
            return;
        };
        for image in paths {
            if self.load_texture_immediately(ctx, &image).is_some() {
                break;
            }
        }
    }

    pub(super) fn preload_v7_portrait(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(paths) = self
            .v7_banks
            .iter()
            .find(|bank| bank.voice_path == path || bank.root == path)
            .map(|bank| {
                [
                    Some(bank.root.join("freeloid-portrait.png")),
                    bank.portrait.clone(),
                    bank.profile.clone(),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
            })
        else {
            return;
        };
        for image in paths {
            if self.load_texture_immediately(ctx, &image).is_some() {
                break;
            }
        }
    }

    pub(super) fn track_icon_theme_color(&self, track_index: usize) -> Option<Color32> {
        let voice_path = self
            .project
            .tracks
            .get(track_index)?
            .voicebank_path
            .as_deref()?;
        if let Some(bank) = self
            .voicebanks
            .iter()
            .find(|bank| bank.root.to_str() == Some(voice_path))
        {
            let image = bank.info.image.as_ref()?;
            let path = if image.is_absolute() {
                image.clone()
            } else {
                bank.root.join(image)
            };
            return self.voicebank_theme_colors.get(&path).copied();
        }
        let profile = self
            .synthv_banks
            .iter()
            .find(|bank| {
                bank.voice_path.to_string_lossy() == voice_path
                    || bank.root.to_string_lossy() == voice_path
            })
            .and_then(|bank| bank.profile.clone())
            .or_else(|| {
                self.v4_banks
                    .iter()
                    .find(|bank| {
                        bank.voice_path.to_string_lossy() == voice_path
                            || bank.root.to_string_lossy() == voice_path
                    })
                    .and_then(|bank| bank.profile.clone())
            })
            .or_else(|| {
                self.v6_banks
                    .iter()
                    .find(|bank| {
                        bank.voice_path.to_string_lossy() == voice_path
                            || bank.root.to_string_lossy() == voice_path
                    })
                    .and_then(|bank| bank.profile.clone())
            })
            .or_else(|| {
                self.v7_banks
                    .iter()
                    .find(|bank| {
                        bank.voice_path.to_string_lossy() == voice_path
                            || bank.root.to_string_lossy() == voice_path
                    })
                    .and_then(|bank| bank.profile.clone())
            })?;
        self.voicebank_theme_colors.get(&profile).copied()
    }

    fn load_cached_image_texture(
        slot: &mut Option<egui::TextureHandle>,
        ctx: &egui::Context,
        name: &str,
        bytes: &[u8],
    ) -> Option<egui::TextureHandle> {
        if let Some(texture) = slot {
            return Some(texture.clone());
        }
        let decoded = image::load_from_memory(bytes).ok()?.to_rgba8();
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [decoded.width() as usize, decoded.height() as usize],
            decoded.as_raw(),
        );
        let texture = ctx.load_texture(name, color, IMAGE_TEXTURE_OPTIONS);
        *slot = Some(texture.clone());
        Some(texture)
    }

    pub(super) fn engine_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        Self::load_cached_image_texture(
            &mut self.utau_logo,
            ctx,
            "engine:utau",
            include_bytes!("../assets/utau.png"),
        )
    }

    pub(super) fn synthv_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        Self::load_cached_image_texture(
            &mut self.synthv_logo,
            ctx,
            "engine:synthv",
            include_bytes!("../assets/synthv.png"),
        )
    }

    pub(super) fn vocaloid4_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        Self::load_cached_image_texture(
            &mut self.vocaloid4_logo,
            ctx,
            "engine:vocaloid4",
            include_bytes!("../assets/v4.png"),
        )
    }

    pub(super) fn vocaloid6_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        Self::load_cached_image_texture(
            &mut self.vocaloid6_logo,
            ctx,
            "engine:vocaloid6",
            include_bytes!("../assets/v6.png"),
        )
    }

    pub(super) fn vocaloid7_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        Self::load_cached_image_texture(
            &mut self.vocaloid7_logo,
            ctx,
            "engine:vocaloid7",
            include_bytes!("../assets/v7.png"),
        )
    }

    pub(super) fn fallback_logo_texture(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<egui::TextureHandle> {
        Self::load_cached_image_texture(
            &mut self.fallback_logo,
            ctx,
            "brand:fallback-logo",
            include_bytes!("../assets/freeloid-logo-cropped.png"),
        )
    }

    pub(super) fn synthv_bank_texture(
        &mut self,
        ctx: &egui::Context,
        bank_index: usize,
    ) -> Option<egui::TextureHandle> {
        let path = self.synthv_banks.get(bank_index)?.profile.clone()?;
        self.texture_for_path(ctx, &path)
    }

    pub(super) fn v4_bank_texture(
        &mut self,
        ctx: &egui::Context,
        bank_index: usize,
    ) -> Option<egui::TextureHandle> {
        let bank = self.v4_banks.get(bank_index)?;
        let icon = bank.root.join("freeloid-icon.png");
        let path = if icon.is_file() {
            icon
        } else {
            bank.profile.clone()?
        };
        self.load_texture_immediately(ctx, &path)
            .or_else(|| self.texture_for_path(ctx, &path))
    }

    fn portrait_texture_with_fallback(
        &mut self,
        ctx: &egui::Context,
        portrait_paths: &[PathBuf],
        profile: Option<&Path>,
    ) -> Option<egui::TextureHandle> {
        let existing = portrait_paths
            .iter()
            .filter(|path| path.is_file())
            .cloned()
            .collect::<Vec<_>>();
        if !existing.is_empty() {
            for path in existing {
                if self.voicebank_image_failures.contains(&path) {
                    continue;
                }
                return self.texture_for_path(ctx, &path);
            }
            return None;
        }
        let profile = profile.filter(|path| path.is_file())?;
        self.texture_for_path(ctx, profile)
    }

    pub(super) fn v4_portrait_texture(
        &mut self,
        ctx: &egui::Context,
        path: &str,
    ) -> Option<egui::TextureHandle> {
        let bank = self.v4_banks.iter().find(|bank| {
            bank.voice_path.to_string_lossy() == path || bank.root.to_string_lossy() == path
        })?;
        let portrait_paths = [
            Some(bank.root.join("freeloid-portrait.png")),
            bank.portrait.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let profile = bank.profile.clone();
        self.portrait_texture_with_fallback(ctx, &portrait_paths, profile.as_deref())
    }

    pub(super) fn v6_bank_texture(
        &mut self,
        ctx: &egui::Context,
        bank_index: usize,
    ) -> Option<egui::TextureHandle> {
        let path = self.v6_banks.get(bank_index)?.profile.clone()?;
        self.texture_for_path(ctx, &path)
    }

    pub(super) fn v6_portrait_texture(
        &mut self,
        ctx: &egui::Context,
        path: &str,
    ) -> Option<egui::TextureHandle> {
        let bank = self.v6_banks.iter().find(|bank| {
            bank.voice_path.to_string_lossy() == path || bank.root.to_string_lossy() == path
        })?;
        let portrait_paths = [
            Some(bank.root.join("freeloid-portrait.png")),
            bank.portrait.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let profile = bank.profile.clone();
        self.portrait_texture_with_fallback(ctx, &portrait_paths, profile.as_deref())
    }

    pub(super) fn v7_bank_texture(
        &mut self,
        ctx: &egui::Context,
        bank_index: usize,
    ) -> Option<egui::TextureHandle> {
        let path = self.v7_banks.get(bank_index)?.profile.clone()?;
        self.texture_for_path(ctx, &path)
    }

    pub(super) fn v7_portrait_texture(
        &mut self,
        ctx: &egui::Context,
        path: &str,
    ) -> Option<egui::TextureHandle> {
        let bank = self.v7_banks.iter().find(|bank| {
            bank.voice_path.to_string_lossy() == path || bank.root.to_string_lossy() == path
        })?;
        let portrait_paths = [
            Some(bank.root.join("freeloid-portrait.png")),
            bank.portrait.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let profile = bank.profile.clone();
        self.portrait_texture_with_fallback(ctx, &portrait_paths, profile.as_deref())
    }

    pub(super) fn synthv_portrait_texture(
        &mut self,
        ctx: &egui::Context,
        path: &str,
    ) -> Option<egui::TextureHandle> {
        let bank = self.synthv_banks.iter().find(|bank| {
            bank.voice_path.to_string_lossy() == path || bank.root.to_string_lossy() == path
        })?;
        let portrait_paths = [
            Some(bank.root.join("freeloid-portrait.png")),
            bank.portrait.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let profile = bank.profile.clone();
        self.portrait_texture_with_fallback(ctx, &portrait_paths, profile.as_deref())
    }
}

pub(crate) fn default_voicebank_dir() -> PathBuf {
    freeloid_data_dir().join("voicebanks")
}

pub(crate) fn freeloid_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))
        {
            return PathBuf::from(root).join("Freeloid");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Freeloid");
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("freeloid");
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("freeloid-data")
}
