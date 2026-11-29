use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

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

    // OUT_DIR is `<target>/<profile>/build/<pkg>-<hash>/out`.
    // Walking up 3 ancestors lands in `<target>/<profile>`.
    let out_path = PathBuf::from(out_dir);
    let Some(profile_dir) = out_path.ancestors().nth(3) else {
        return;
    };

    let build_dir = profile_dir.join("build");
    if let Some(dll_src) = find_webview2_loader(&build_dir, arch) {
        let dll_dest = profile_dir.join("WebView2Loader.dll");
        let _ = fs::copy(&dll_src, &dll_dest);
    }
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
