fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        if std::path::Path::new("assets/icon.ico").exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.set("FileDescription", "AI Downloader");
            res.set("ProductName", "AI Downloader");
            res.compile().expect("embed icon");
        }
    }
}
