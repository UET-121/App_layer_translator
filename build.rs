use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/app.rc");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let is_release = std::env::var("PROFILE").as_deref() == Ok("release");

    if target_os == "windows" {
        if target_env == "msvc" {
            let manifest_path = PathBuf::from("assets/app.manifest")
                .canonicalize()
                .expect("assets/app.manifest must exist");
            println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
                manifest_path.display()
            );
            // Use Windows GUI subsystem in release builds so no console window flashes.
            if is_release {
                println!("cargo:rustc-link-arg=/SUBSYSTEM:WINDOWS");
                println!("cargo:rustc-link-arg=/ENTRY:mainCRTStartup");
            }
        } else if target_env == "gnu" {
            embed_gnu_manifest();
            if is_release {
                println!("cargo:rustc-link-arg=-mwindows");
            }
        }
    }
}

fn embed_gnu_manifest() {
    let out_dir = match std::env::var("OUT_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => return,
    };
    let obj_path = out_dir.join("app_manifest.o");

    for tool in ["x86_64-w64-mingw32-windres", "windres"] {
        let status = Command::new(tool)
            .args(["assets/app.rc", "-I", "assets", "-O", "coff", "-o"])
            .arg(&obj_path)
            .status();

        match status {
            Ok(s) if s.success() => {
                println!("cargo:rustc-link-arg={}", obj_path.display());
                return;
            }
            Ok(s) => {
                println!(
                    "cargo:warning={tool} exited with status {s}; skipping manifest embedding"
                );
                return;
            }
            Err(_) => continue,
        }
    }

    println!(
        "cargo:warning=mingw windres not found; skipping Windows manifest resource embedding"
    );
}
