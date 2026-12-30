use std::{env, fs, io::Write, path::PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let source = manifest_dir.join("assets");
    println!("cargo:rerun-if-changed={}", source.display());
    let destination = out_dir.join("embedded");
    fs::create_dir_all(&destination).expect("create compressed g2p asset directory");
    for name in ["english-cmudict.txt", "english-g2p.onnx"] {
        let path = source.join(name);
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let output = destination.join(format!("{name}.xz"));
        let file = fs::File::create(&output)
            .unwrap_or_else(|error| panic!("create {}: {error}", output.display()));
        let mut writer = lzma_rust2::XzWriter::new(
            std::io::BufWriter::new(file),
            lzma_rust2::XzOptions::with_preset(6),
        )
        .expect("create xz writer");
        writer.write_all(&bytes).expect("write compressed g2p asset");
        let mut buffered = writer.finish().expect("finish xz g2p asset");
        buffered.flush().expect("flush compressed g2p asset");
    }
}
