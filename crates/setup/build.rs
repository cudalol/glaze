//! Gives the installer its icon, through MinGW's windres.

use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=../../assets/glaze.ico");
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let icon = root.join("../../assets/glaze.ico").display().to_string();
    let (script, object) = (out.join("setup.rc"), out.join("setup-icon.o"));
    let text = format!("1 ICON \"{}\"\n", icon.replace('\\', "/"));
    fs::write(&script, text).expect("write the icon script");
    let made = Command::new("windres")
        .arg(&script)
        .arg("-o")
        .arg(&object)
        .status();
    if made.is_ok_and(|s| s.success()) {
        println!("cargo::rustc-link-arg-bins={}", object.display());
    } else {
        println!("cargo::warning=windres is missing, the installer gets no icon");
    }
}
