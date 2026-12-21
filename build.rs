use std::env;
use std::path::PathBuf;

#[path = "src/win/command.rs"]
mod win;

fn main() {
    println!("cargo:rerun-if-changed=src/win/command.rs");
    println!("cargo:rerun-if-changed=assets/tergo.ico");
    println!("cargo:rerun-if-changed=assets/tergo.rc");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // Con Cargo fuori dal prompt di Visual Studio rc.exe può mancare nel PATH.
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("ProgramFiles(x86)").expect("Program Files x86"))
                .join("Windows Kits/10")
        });
    let rc = std::fs::read_dir(sdk.join("bin"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("x64/rc.exe"))
        .filter(|path| path.is_file())
        .max()
        .unwrap_or_else(|| "rc.exe".into());
    let res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("tergo.res");
    let status = win::command(rc)
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg("assets/tergo.rc")
        .status()
        .expect("Compilatore rc.exe non disponibile. Installare Windows SDK.");
    assert!(status.success(), "Compilazione dell'icona fallita");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
