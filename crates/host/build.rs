fn main() {
    stage_packed_client();
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let rc_source = manifest.join("host.rc");
    let icon = manifest.join("../../assets/icon.ico");
    println!("cargo:rerun-if-changed={}", rc_source.display());
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed=build.rs");

    let rc = find_rc().unwrap_or_else(|| {
        panic!("rc.exe not found under the Windows 10 SDK");
    });
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("host.res");
    let output = std::process::Command::new(&rc)
        .current_dir(&manifest)
        .arg("/nologo")
        .arg(format!("/fo{}", out.display()))
        .arg("host.rc")
        .output()
        .unwrap_or_else(|err| panic!("failed to run {}: {err}", rc.display()));
    if !output.status.success() {
        panic!(
            "rc.exe failed\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// The ARM64 client packed into this host, or an empty file when this build
/// has no client beside it. `cargo xtask dist` passes the client path.
fn stage_packed_client() {
    let dest = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("packed-client.bin");
    println!("cargo:rerun-if-env-changed=FRAME_DESKTOP_CLIENT_BIN");
    let mut bytes = Vec::new();
    if let Some(path) = std::env::var_os("FRAME_DESKTOP_CLIENT_BIN") {
        let path = std::path::PathBuf::from(path);
        if path.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            if let Ok(read) = std::fs::read(&path) {
                bytes = read;
            }
        }
    }
    if bytes.is_empty() {
        let drop_in = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("packed")
            .join("framedesktop-client");
        println!("cargo:rerun-if-changed={}", drop_in.display());
        if let Ok(read) = std::fs::read(&drop_in) {
            bytes = read;
        }
    }
    std::fs::write(&dest, bytes).unwrap_or_else(|err| panic!("write {}: {err}", dest.display()));
}

fn find_rc() -> Option<std::path::PathBuf> {
    let mut found = Vec::new();
    for root in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ] {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let rc = entry.path().join("x64").join("rc.exe");
            if rc.is_file() {
                found.push(rc);
            }
        }
    }
    found.sort();
    found.pop()
}
