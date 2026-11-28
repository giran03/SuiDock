//! Compiles the HLSL shaders with fxc from the Windows SDK into OUT_DIR, so the app
//! never needs d3dcompiler at run time, and embeds the app icon with rc from the same SDK.
//! Set FXC to override the compiler path (rc.exe is expected beside it).

use std::path::{Path, PathBuf};
use std::process::Command;

const SHADERS: &[(&str, &str, &str)] = &[
    ("src/render/shaders/glass.hlsl", "vs_main", "vs_5_0"),
    ("src/render/shaders/glass.hlsl", "ps_main", "ps_5_0"),
];

fn main() {
    println!("cargo:rerun-if-changed=src/render/shaders");
    println!("cargo:rerun-if-changed=changelogs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=FXC");
    println!("cargo:rerun-if-changed=assets/suidock.ico");
    embed_changelog();
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let fxc = find_fxc().expect("fxc.exe not found: install the Windows 10/11 SDK or set FXC");
    for (src, entry, profile) in SHADERS {
        let dst = out.join(format!("{entry}.cso"));
        let status = Command::new(&fxc)
            .args(["/nologo", "/O3", "/Qstrip_reflect", "/Qstrip_debug", "/T", profile, "/E", entry, "/Fo"])
            .arg(&dst)
            .arg(src)
            .status()
            .expect("run fxc");
        assert!(status.success(), "fxc failed for {src}:{entry}");
    }
    embed_icon(&fxc.with_file_name("rc.exe"), &out);
}

/// Icon resource 1: what Explorer, shortcuts and Task Manager show, and what our windows load.
fn embed_icon(rc: &Path, out: &Path) {
    let ico = Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR")).join("assets").join("suidock.ico");
    let script = out.join("suidock.rc");
    // rc reads backslashes in a quoted path as escapes; forward slashes need none.
    let path = ico.display().to_string().replace(std::path::MAIN_SEPARATOR, "/");
    std::fs::write(&script, format!("1 ICON \"{path}\"\n")).expect("write suidock.rc");
    let res = out.join("suidock.res");
    let status = Command::new(rc).arg("/nologo").arg("/fo").arg(&res).arg(&script).status().expect("run rc");
    assert!(status.success(), "rc failed for {}", ico.display());
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

fn find_fxc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("FXC") {
        return Some(PathBuf::from(p));
    }
    let root = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    versions.sort();
    versions.into_iter().rev().map(|v| v.join("x64").join("fxc.exe")).find(|p| p.exists())
}

fn embed_changelog() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let source = format!("changelogs/v{version}.md");
    let written = |t: &String| t.lines().map(str::trim).any(|l| !l.is_empty() && !l.starts_with("# "));
    let text = std::fs::read_to_string(&source).ok().filter(written).unwrap_or_else(|| {
        println!("cargo:warning=no release notes at {source}");
        format!("# SuiDock {version}\n\n- No release notes for this version yet.\n")
    });
    let out = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("changelog.md");
    std::fs::write(out, text).expect("write changelog");
}
