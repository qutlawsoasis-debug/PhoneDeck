fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("icon.ico");
        res.set("ProductName", "PhoneDeck");
        res.set("FileDescription", "PhoneDeck — пульт с телефона");
        let ver = std::env::var("PD_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
        res.set("ProductVersion", &ver);
        res.set("FileVersion", &ver);
        res.compile().expect("Failed to compile Windows resources");
    }
}
