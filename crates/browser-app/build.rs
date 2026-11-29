use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=../../assets/icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => return,
    };

    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };

    let out_path = PathBuf::from(&out_dir);

    // Embed Windows application icon into browser-app.exe via rc.exe when available.
    if let Some(rc_exe) = find_windows_rc(arch) {
        let res_path = out_path.join("app.res");
        let status = Command::new(&rc_exe)
            .args(["/nologo", "/fo"])
            .arg(&res_path)
            .arg("app.rc")
            .status();
        if matches!(status, Ok(s) if s.success()) && res_path.is_file() {
            println!("cargo:rustc-link-arg={}", res_path.display());
        }
    }

    // OUT_DIR is `<target>/<profile>/build/<pkg>-<hash>/out`.
    // Walking up 3 ancestors lands in `<target>/<profile>`.
    let Some(profile_dir) = out_path.ancestors().nth(3) else {
        return;
    };

    let build_dir = profile_dir.join("build");
    if let Some(dll_src) = find_webview2_loader(&build_dir, arch) {
        let dll_dest = profile_dir.join("WebView2Loader.dll");
        let _ = fs::copy(&dll_src, &dll_dest);
    }
}

fn find_windows_rc(arch: &str) -> Option<PathBuf> {
    if let Ok(path) = env::var("RC") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(kits_bin)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for ver_dir in versions.into_iter().rev() {
        let candidate = ver_dir.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_webview2_loader(build_dir: &Path, arch: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(build_dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("webview2-com-sys-") {
            let candidate = entry.path().join("out").join(arch).join("WebView2Loader.dll");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
