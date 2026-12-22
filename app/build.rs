fn main() {
    // Drawing nested views recurses deeply; Windows gives the main thread only 1 MB by default.
    println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    // Icon and file details only: GPUI already embeds the manifest.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Load Windows' DLLs from System32 only, never from the folder charon.exe sits in.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/charon.ico")
            .set("ProductName", "Charon")
            .set("FileDescription", "Charon - move programs off your C: drive");
        res.compile().expect("failed to embed the icon");
    }
}
