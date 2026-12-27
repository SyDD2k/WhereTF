fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/logo.ico");
        res.set("ProductName", "WhereTF");
        res.set("FileDescription", "WhereTF Launcher");
        res.set("CompanyName", "Sid (@DyS)");
        res.set("LegalCopyright", "© 2026 Sid (@DyS)");
        res.compile().expect("Failed to compile Windows resources");
    }
}
