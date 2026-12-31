fn main() {
    slint_build::compile("ui/app.slint").expect("the UI compiles");
    // The program's icon and name in Windows (Explorer, the taskbar, the
    // shortcuts the installer makes).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set("ProductName", "Ostrich")
            .set("FileDescription", "Ostrich")
            .set("CompanyName", "Ostrich");
        res.compile().expect("the Windows resources compile");
    }
}
