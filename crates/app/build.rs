//! Copies the FFmpeg DLLs next to the built executable and the test binaries.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo::rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo::rerun-if-changed=build.rs");
    let bin = PathBuf::from(env::var("FFMPEG_DIR").expect("FFMPEG_DIR, see docs/BUILDING.md"))
        .join("bin");
    // OUT_DIR is target/<profile>/build/<crate>/out.
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let profile = out.ancestors().nth(3).expect("cargo's target layout");
    // The encode crate needs only these; swresample is a dependency of avcodec.
    for name in ["avcodec-63", "avformat-63", "avutil-61", "swresample-7"] {
        let name = format!("{name}.dll");
        for dir in [profile.to_path_buf(), profile.join("deps")] {
            let target = dir.join(&name);
            if !target.exists() {
                fs::copy(bin.join(&name), &target)
                    .unwrap_or_else(|e| panic!("copy {name} from {}: {e}", bin.display()));
            }
        }
    }

    // The icon, through MinGW's windres. Without it the app still builds, just without an icon.
    println!("cargo::rerun-if-changed=../../assets/glaze.ico");
    let (script, object) = (out.join("glaze.rc"), out.join("glaze-icon.o"));
    let icon = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"))
        .join("../../assets/glaze.ico");
    let icon = icon.display().to_string().replace('\\', "/");
    fs::write(&script, format!("1 ICON \"{icon}\"\n")).expect("write the icon script");
    let made = std::process::Command::new("windres")
        .arg(&script)
        .arg("-o")
        .arg(&object)
        .status();
    if made.is_ok_and(|s| s.success()) {
        println!("cargo::rustc-link-arg-bins={}", object.display());
    } else {
        println!("cargo::warning=windres is missing, glaze.exe gets no icon");
    }
}
