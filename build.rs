use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/jm-tokendesk.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR no definido"));
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("assets").join("jm-tokendesk.ico");

    if !ico_path.is_file() {
        return;
    }

    let major = env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "0".to_string());
    let minor = env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "1".to_string());
    let patch = env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "0".to_string());
    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let ico_escaped = ico_path.to_string_lossy().replace('\\', "/");

    let rc_content = format!(
        r#"1 ICON "{ico_escaped}"

1 VERSIONINFO
FILEVERSION     {major},{minor},{patch},0
PRODUCTVERSION  {major},{minor},{patch},0
FILEOS          0x40004
FILETYPE        0x1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName",      "JMCODE\0"
            VALUE "FileDescription",  "jm-tokendesk - Monitor flotante de tokens de IA\0"
            VALUE "FileVersion",      "{major}.{minor}.{patch}.0\0"
            VALUE "InternalName",     "jm-tokendesk\0"
            VALUE "OriginalFilename", "jm-tokendesk.exe\0"
            VALUE "ProductName",      "jm-tokendesk\0"
            VALUE "ProductVersion",   "{pkg_version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_path = out_dir.join("app.rc");
    if let Err(err) = fs::write(&rc_path, rc_content) {
        println!("cargo:warning=No se pudo escribir app.rc generado: {err}");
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
