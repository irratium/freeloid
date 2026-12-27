use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=VERSION");
    println!("cargo:rerun-if-changed=assets/freeloid.rc");
    println!("cargo:rerun-if-changed=assets/freeloid.ico");

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"));
    let version = std::fs::read_to_string(manifest_dir.join("VERSION"))
        .expect("VERSION file should be readable")
        .trim()
        .parse::<u32>()
        .expect("VERSION must be a positive integer");
    assert!(version > 0, "VERSION must be a positive integer");
    println!("cargo:rustc-env=FREELOID_VERSION={version}");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let resource_object =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("freeloid-icon.o");
    let windres = env::var_os("WINDRES").unwrap_or_else(|| "x86_64-w64-mingw32-windres".into());

    let status = Command::new(windres)
        .current_dir(manifest_dir)
        .args(["-i", "assets/freeloid.rc", "-O", "coff", "-o"])
        .arg(&resource_object)
        .status()
        .expect("could not run MinGW windres to compile the Freeloid icon");
    assert!(
        status.success(),
        "MinGW windres failed to compile the Freeloid icon"
    );

    println!("cargo:rustc-link-arg={}", resource_object.display());
}
