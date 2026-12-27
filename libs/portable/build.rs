fn main() {
    #[cfg(windows)]
    {
        use std::io::Write;
        let mut res = winres::WindowsResource::new();
        // Support a versioned SDK selected by the build environment without
        // requiring a system-wide SDK installation or modifying the registry.
        if let Some(root) = std::env::var_os("WindowsSdkVerBinPath") {
            let arch = if cfg!(target_arch = "x86_64") { "x64" } else { "x86" };
            let bin = std::path::PathBuf::from(root).join(arch);
            if bin.join("rc.exe").is_file() {
                if let Some(bin) = bin.to_str() {
                    res.set_toolkit_path(bin);
                }
            }
        }
        res.set_icon("../../res/icon.ico")
            .set_language(winapi::um::winnt::MAKELANGID(
                winapi::um::winnt::LANG_ENGLISH,
                winapi::um::winnt::SUBLANG_ENGLISH_US,
            ))
            .set_manifest_file("../../res/manifest.xml");
        match res.compile() {
            Err(e) => {
                write!(std::io::stderr(), "{}", e).unwrap();
                std::process::exit(1);
            }
            Ok(_) => {}
        }
    }
}
