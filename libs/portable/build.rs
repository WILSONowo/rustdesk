fn main() {
    #[cfg(windows)]
    {
        use std::io::Write;
        let mut res = winres::WindowsResource::new();
        // Support a versioned SDK selected by the build environment without
        // requiring a system-wide SDK installation or modifying the registry.
        if let Some(root) = std::env::var_os("WindowsSdkVerBinPath") {
            let arch = if cfg!(target_arch = "x86_64") {
                "x64"
            } else {
                "x86"
            };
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
        #[cfg(feature = "rev-installer")]
        {
            let manifest = include_str!("../../res/manifest.xml");
            if !manifest.contains("requestedExecutionLevel") {
                let xml=manifest.replace("</assembly>", r#"<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo></assembly>"#);
                let file = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
                    .join("rev.manifest");
                std::fs::write(&file, xml).unwrap();
                res.set_manifest_file(file.to_str().unwrap());
            }
            let v = include_str!("../../PRODUCT_VERSION").trim();
            let n = v
                .split('.')
                .map(|x| x.parse::<u16>().unwrap() as u64)
                .collect::<Vec<_>>();
            assert_eq!(n.len(), 3);
            let id = (n[0] << 48) | (n[1] << 32) | (n[2] << 16);
            res.set_version_info(winres::VersionInfo::PRODUCTVERSION, id)
                .set_version_info(winres::VersionInfo::FILEVERSION, id)
                .set("ProductVersion", v)
                .set("FileVersion", v)
                .set("OriginalFilename", "RustDeskRev-Setup.exe");
        }
        match res.compile() {
            Err(e) => {
                write!(std::io::stderr(), "{}", e).unwrap();
                std::process::exit(1);
            }
            Ok(_) => {}
        }
    }
}
