use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=assets/muse.ico");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_file = manifest_dir.join("icon.rc");
    let res_file = out_dir.join("muse-proxy-launcher.res");

    // Target toolchain is x86_64-pc-windows-gnu, so windres from MinGW is used.
    let windres = env::var("WINDRES").unwrap_or_else(|_| "windres".to_string());
    let status = Command::new(&windres)
        .arg("-i")
        .arg(&rc_file)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&res_file)
        .status()
        .unwrap_or_else(|e| panic!("failed to run {windres}: {e}"));

    if !status.success() {
        panic!("{windres} failed with status {status}");
    }

    println!("cargo:rustc-link-arg-bins={}", res_file.display());
}
