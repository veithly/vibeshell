use std::{env, path::PathBuf, process::Command};

fn main() {
    // The Windows material stays in the native compositor. No desktop pixels
    // cross IPC or enter the WebView; other targets do not build this shim.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=src/platform/windows_backdrop.cpp");
        cc::Build::new()
            .cpp(true)
            .file("src/platform/windows_backdrop.cpp")
            .flag_if_supported("/std:c++17")
            .flag_if_supported("/EHs-c-")
            // The shim uses Win32 allocation and no C++ exceptions. Do not
            // switch the host's existing CRT selection to MSVCP/VCRUNTIME DLLs.
            .flag_if_supported("/Zl")
            .flag_if_supported("-std=c++17")
            .compile("vibeshell_windows_backdrop");
        for library in ["d3d11", "dxgi", "dcomp", "dwmapi", "comctl32", "advapi32"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("Missing CARGO_MANIFEST_DIR"));
    let project_root = manifest_dir.parent().expect("Missing workspace root");
    let dist_index = project_root.join("dist").join("index.html");

    if !dist_index.exists() {
        println!(
            "cargo:warning=Frontend dist not found at {}. Building frontend...",
            dist_index.display()
        );

        // On Windows, npm is invoked as npm.cmd
        let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };

        let status = Command::new(npm)
            .args(["run", "build"])
            .current_dir(project_root)
            .status();

        match status {
            Ok(s) if s.success() => {}
            Ok(s) => panic!("Frontend build failed with exit code: {:?}", s.code()),
            Err(e) => {
                // In CI or check-only builds, the frontend may already be built
                // by a previous step, or we're just running cargo check.
                // Don't panic, just warn.
                println!(
                    "cargo:warning=Could not run '{}': {}. \
                     If running cargo check, this is OK — frontend is built separately.",
                    npm, e
                );
            }
        }
    }

    tauri_build::build()
}
