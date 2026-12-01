fn main() {
    #[cfg(target_os = "windows")]
    {
        let ico = std::path::Path::new("../../app/static/img/app-icon.ico");
        println!("cargo:rerun-if-changed={}", ico.display());
        if ico.is_file() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(ico.to_str().unwrap_or("app-icon.ico"));
            let _ = res.compile();
        }
    }
}
