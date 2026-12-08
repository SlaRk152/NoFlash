fn main() {
    println!("cargo:rerun-if-changed=assets/icon/noflash.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon/noflash.ico");
        res.set("ProductName", "NoFlash");
        res.set("FileDescription", "NoFlash");
        res.compile().expect("failed to embed Windows resources");
    }
}
