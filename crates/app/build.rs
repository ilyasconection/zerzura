//! Gives the program its icon, its version and its manifest. See `zerzura.manifest`.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=zerzura.manifest");
    println!("cargo::rerun-if-changed=zerzura.ico");
    // Asked about the target, because this also builds on other systems.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("zerzura.ico")
        .set_manifest_file("zerzura.manifest")
        .set("ProductName", "Zerzura")
        .set("FileDescription", "Zerzura")
        .set("OriginalFilename", "zerzura.exe")
        .set("InternalName", "zerzura")
        .set("LegalCopyright", "Copyright 2026 ilyasconection, Apache License 2.0");
    if let Err(e) = resource.compile() {
        panic!("The icon and the manifest could not be added: {e}. This needs windres or rc.exe.");
    }
}
