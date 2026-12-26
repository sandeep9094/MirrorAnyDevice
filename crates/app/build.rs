fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    #[cfg(windows)]
    embed_windows_metadata();
}

#[cfg(windows)]
fn embed_windows_metadata() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico");
        res.set("ProductName", "Mirror Any Device");
        res.set("FileDescription", "Android screen mirroring desktop app");
        res.set("CompanyName", "DevelopIdea");
        res.set("LegalCopyright", "Apache-2.0");
        res.set("InternalName", "mirror-app");
        res.set("OriginalFilename", "Mirror Any Device.exe");
        if let Err(err) = res.compile() {
            panic!("failed to compile Windows resources: {err}");
        }
    }
}
