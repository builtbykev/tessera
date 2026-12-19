fn main() {
    println!("cargo:rerun-if-changed=../../assets/tessera.ico");

    // Embed `assets/tessera.ico` as Resource ID 1 and set Windows executable metadata
    // when building natively on Windows (skipped on non-Windows cross-check hosts).
    #[cfg(windows)]
    {
        if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon_with_id("../../assets/tessera.ico", "1");
            res.set("ProductName", "Tessera");
            res.set(
                "FileDescription",
                "Tessera - Security-first Master-Stack Tiling Window Manager",
            );
            res.set("OriginalFilename", "tessera.exe");
            res.set("LegalCopyright", "Copyright (c) 2026 Tessera Contributors");
            if let Err(err) = res.compile() {
                eprintln!("failed to embed Windows icon resource: {err}");
                std::process::exit(1);
            }
        }
    }
}
