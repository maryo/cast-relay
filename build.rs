// WinSW (the service wrapper) goes inside cast-relay.exe, written out when
// the service is installed, so that the program is one file.
// build/build.sh fetches it and names it in CAST_RELAY_WINSW; without it
// (Linux, tests) the program has none and cannot install the service.

fn main() {
    println!("cargo:rerun-if-env-changed=CAST_RELAY_WINSW");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("winsw.exe");
    match std::env::var("CAST_RELAY_WINSW").ok().filter(|p| std::path::Path::new(p).exists()) {
        Some(p) => {
            println!("cargo:rerun-if-changed={p}");
            std::fs::copy(&p, &out).expect("cannot copy WinSW");
        }
        None => std::fs::write(&out, b"").unwrap(),
    }
    // the manifest: no console window when started from Explorer (see the file)
    println!("cargo:rerun-if-changed=package/cast-relay.exe.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("package/cast-relay.exe.manifest");
        println!("cargo:rustc-link-arg-bin=cast-relay=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=cast-relay=/MANIFESTINPUT:{}", manifest.display());
    }
}
