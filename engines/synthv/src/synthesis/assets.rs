//! Bundled dictionaries and shared duration models for the embedded engine.
//!
//! A development checkout can point at its `assets` directory directly. A
//! portable release binary extracts the embedded files once into Freeloid's
//! user data directory.

use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
    sync::OnceLock,
};

const ASSET_VERSION: &str = "rynthv-assets-v1";

macro_rules! compressed_asset {
    ($folder:literal, $name:literal) => {
        include_bytes!(concat!(
            env!("OUT_DIR"),
            "/embedded/",
            $folder,
            "/",
            $name,
            ".xz"
        ))
    };
}

const DICTIONARIES: &[(&str, &[u8])] = &[
    (
        "cantonese-xsampa-dict.txt",
        compressed_asset!("clf-data", "cantonese-xsampa-dict.txt"),
    ),
    (
        "cantonese-xsampa-phones.txt",
        compressed_asset!("clf-data", "cantonese-xsampa-phones.txt"),
    ),
    (
        "cedict-canto.txt",
        compressed_asset!("clf-data", "cedict-canto.txt"),
    ),
    ("cedict.txt", compressed_asset!("clf-data", "cedict.txt")),
    (
        "cmudict-07b.txt",
        compressed_asset!("clf-data", "cmudict-07b.txt"),
    ),
    ("edict.txt", compressed_asset!("clf-data", "edict.txt")),
    (
        "english-arpabet-phones.txt",
        compressed_asset!("clf-data", "english-arpabet-phones.txt"),
    ),
    (
        "japanese-hira2romaji-dict.txt",
        compressed_asset!("clf-data", "japanese-hira2romaji-dict.txt"),
    ),
    (
        "japanese-kata2romaji-dict.txt",
        compressed_asset!("clf-data", "japanese-kata2romaji-dict.txt"),
    ),
    (
        "japanese-romaji-dict.txt",
        compressed_asset!("clf-data", "japanese-romaji-dict.txt"),
    ),
    (
        "japanese-romaji-phones.txt",
        compressed_asset!("clf-data", "japanese-romaji-phones.txt"),
    ),
    (
        "japanese-sute2romaji-dict.txt",
        compressed_asset!("clf-data", "japanese-sute2romaji-dict.txt"),
    ),
    (
        "mandarin-xsampa-dict.txt",
        compressed_asset!("clf-data", "mandarin-xsampa-dict.txt"),
    ),
    (
        "mandarin-xsampa-phones.txt",
        compressed_asset!("clf-data", "mandarin-xsampa-phones.txt"),
    ),
    (
        "spanish-xsampa-dict.txt",
        compressed_asset!("clf-data", "spanish-xsampa-dict.txt"),
    ),
    (
        "spanish-xsampa-phones.txt",
        compressed_asset!("clf-data", "spanish-xsampa-phones.txt"),
    ),
];

const DURATION_MODELS: &[(&str, &[u8])] = &[
    (
        "duration_ai.dnni",
        compressed_asset!("duration", "duration_ai.dnni"),
    ),
    (
        "duration_ai2.dnni",
        compressed_asset!("duration", "duration_ai2.dnni"),
    ),
    (
        "duration_ai2_205.dnni",
        compressed_asset!("duration", "duration_ai2_205.dnni"),
    ),
    (
        "duration_choir.dnni",
        compressed_asset!("duration", "duration_choir.dnni"),
    ),
    (
        "duration_choir_205.dnni",
        compressed_asset!("duration", "duration_choir_205.dnni"),
    ),
];

pub fn root() -> &'static std::path::Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(resolve_root).as_path()
}

pub fn dictionaries() -> PathBuf {
    root().join("clf-data")
}

pub fn duration_models() -> PathBuf {
    root().join("duration")
}

fn resolve_root() -> PathBuf {
    if let Some(path) = std::env::var_os("FREELOID_SYNTHV_ASSETS_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.join("clf-data").is_dir() && path.join("duration").is_dir())
    {
        return path;
    }
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    if repository.join("clf-data").is_dir() && repository.join("duration").is_dir() {
        return repository;
    }
    extract_embedded()
}

fn decompress_asset(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut reader = lzma_rust2::XzReader::new(io::Cursor::new(bytes), false);
    let mut output = Vec::new();
    reader.read_to_end(&mut output)?;
    Ok(output)
}

fn extract_embedded() -> PathBuf {
    let destination = crate::platform::config_directory()
        .unwrap_or_else(|_| PathBuf::from("freeloid-synthv-data"))
        .join(ASSET_VERSION);
    let marker = destination.join(".complete");
    if marker.is_file() {
        return destination;
    }
    let dictionaries = destination.join("clf-data");
    let duration = destination.join("duration");
    for (folder, files) in [(&dictionaries, DICTIONARIES), (&duration, DURATION_MODELS)] {
        if let Err(error) = fs::create_dir_all(folder) {
            eprintln!(
                "Freeloid SynthV: could not create asset directory {}: {error}",
                folder.display()
            );
            return destination;
        }
        for (name, bytes) in files {
            let path = folder.join(name);
            let data = match decompress_asset(bytes) {
                Ok(data) => data,
                Err(error) => {
                    eprintln!(
                        "Freeloid SynthV: could not decompress asset {name}: {error}"
                    );
                    continue;
                }
            };
            if path.is_file()
                && fs::metadata(&path).is_ok_and(|meta| meta.len() == data.len() as u64)
            {
                continue;
            }
            if let Err(error) = fs::write(&path, &data) {
                eprintln!(
                    "Freeloid SynthV: could not extract asset {}: {error}",
                    path.display()
                );
            }
        }
    }
    let _ = fs::write(marker, ASSET_VERSION);
    destination
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_assets_decompress() {
        for (name, bytes) in DICTIONARIES {
            let data = decompress_asset(bytes)
                .unwrap_or_else(|error| panic!("decompress {name}: {error}"));
            assert!(!data.is_empty(), "{name} decompressed empty");
        }
        let cmudict = DICTIONARIES
            .iter()
            .find(|(name, _)| *name == "cmudict-07b.txt")
            .expect("cmudict asset");
        assert!(decompress_asset(cmudict.1).unwrap().starts_with(b";;;"));
        let duration = DURATION_MODELS
            .iter()
            .find(|(name, _)| *name == "duration_ai.dnni")
            .expect("duration asset");
        assert!(!decompress_asset(duration.1).unwrap().is_empty());
    }
}
