use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/jm-tokendesk.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR no definido"));
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let rc_path = manifest_dir.join("assets").join("app.rc");

    if !rc_path.is_file() {
        return;
    }

    if target_env == "gnu" {
        let obj_path = out_dir.join("app_resource.o");
        let status = Command::new("windres")
            .arg(&rc_path)
            .arg("-O")
            .arg("coff")
            .arg("-o")
            .arg(&obj_path)
            .status();

        match status {
            Ok(s) if s.success() => {
                println!("cargo:rustc-link-arg={}", obj_path.display());
            }
            _ => {
                println!("cargo:warning=windres no disponible; compilando sin recurso .ico embebido");
            }
        }
    } else if target_env == "msvc" {
        let res_path = out_dir.join("app_resource.res");
        let status = Command::new("rc.exe")
            .arg("/fo")
            .arg(&res_path)
            .arg(&rc_path)
            .status();

        match status {
            Ok(s) if s.success() => {
                println!("cargo:rustc-link-arg={}", res_path.display());
            }
            _ => {
                println!("cargo:warning=rc.exe no disponible; compilando sin recurso .ico embebido");
            }
        }
    }
}
