use std::{env, fs, io::Write, path::PathBuf};

fn compress_assets(manifest_dir: &PathBuf, out_dir: &PathBuf, folder: &str) {
    let source = manifest_dir.join("assets").join(folder);
    println!("cargo:rerun-if-changed={}", source.display());
    let mut entries = fs::read_dir(&source)
        .unwrap_or_else(|error| panic!("read {}: {error}", source.display()))
        .map(|entry| entry.expect("asset entry").path())
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        let name = path.file_name().expect("asset file name");
        let mut output = out_dir.join("embedded").join(folder).join(name);
        let compressed_name = format!("{}.xz", name.to_string_lossy());
        output.set_file_name(compressed_name);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).expect("create compressed asset directory");
        }
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let file = fs::File::create(&output)
            .unwrap_or_else(|error| panic!("create {}: {error}", output.display()));
        let mut writer = lzma_rust2::XzWriter::new(
            std::io::BufWriter::new(file),
            lzma_rust2::XzOptions::with_preset(6),
        )
        .expect("create xz writer");
        writer.write_all(&bytes).expect("write compressed asset");
        let mut buffered = writer.finish().expect("finish xz asset");
        buffered.flush().expect("flush compressed asset");
    }
}

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    compress_assets(&manifest_dir, &out_dir, "clf-data");
    compress_assets(&manifest_dir, &out_dir, "duration");
}
