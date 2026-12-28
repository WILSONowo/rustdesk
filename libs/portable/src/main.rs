#![windows_subsystem = "windows"]

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use bin_reader::BinaryReader;

pub mod bin_reader;
#[cfg(all(windows,feature="rev-installer"))]
mod installer;
#[cfg(windows)]
mod ui;

#[cfg(all(windows,feature="rev-installer"))]
const APP_METADATA: &[u8] = include_bytes!("../../../PRODUCT_VERSION");
#[cfg(all(windows,not(feature="rev-installer")))]
const APP_METADATA: &[u8] = include_bytes!("../app_metadata.toml");
#[cfg(not(windows))]
const APP_METADATA: &[u8] = &[];
const APP_PREFIX: &str = "rustdeskrev";
#[cfg(windows)]
const VERIFIED_UPDATE_FILE_PREFIX: &str = "rustdesk-verified-";
const APPNAME_RUNTIME_ENV_KEY: &str = "RUSTDESK_APPNAME";
#[cfg(windows)]
const SET_FOREGROUND_WINDOW_ENV_KEY: &str = "SET_FOREGROUND_WINDOW";

// Cache identity only. Authenticity must be checked before launching the installer.
fn cache_name(reader: &BinaryReader) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut cache = DefaultHasher::new();
    APP_METADATA.hash(&mut cache);
    #[cfg(windows)]
    if let Ok(meta) = std::fs::metadata(win::RUNTIME_BROKER_EXE) {
        meta.len().hash(&mut cache);
        meta.modified().ok().hash(&mut cache);
    }
    reader.exe.hash(&mut cache);
    for file in &reader.files {
        file.path.hash(&mut cache);
        file.md5_code.hash(&mut cache);
    }
    format!("{APP_PREFIX}-portable-{:016x}", cache.finish())
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn ensure_directory(path: &Path) -> std::io::Result<()> {
    use std::{fs, io};
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let meta = path.symlink_metadata()?;
            if is_link(&meta) || !meta.is_dir() {
                return Err(io::Error::other("Not a regular cache directory"));
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn resolve_within(dir: &Path, relative: &str) -> Option<PathBuf> {
    use std::path::Component;
    let mut path = dir.to_path_buf();
    let mut any = false;
    for component in Path::new(&relative.replace('\\', "/")).components() {
        match component {
            Component::Normal(part) => {
                // A drive-relative name like "C:x" parses as Normal, and only a
                // Windows host would classify "C:/..." as a Prefix, so the colon is
                // rejected outright rather than relying on the host's parser.
                let name = part.to_string_lossy();
                if name.contains(':') || name.ends_with([' ', '.']) {
                    return None;
                }
                path.push(part);
                any = true;
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    if any {
        Some(path)
    } else {
        None
    }
}

// A new build gets a fresh cache. Never recursively clean an existing user
// directory or act on deletion instructions from its writable metadata.
fn extract(reader: &BinaryReader, base: &Path) -> std::io::Result<PathBuf> {
    use std::io::Error;
    let dir = base.join(cache_name(reader));
    let exe = resolve_within(&dir, &reader.exe)
        .ok_or_else(|| Error::other("Invalid application path"))?;
    let targets = reader.files.iter().map(|file| {
        resolve_within(&dir, &file.path).ok_or_else(|| Error::other("Invalid package path"))
    }).collect::<std::io::Result<Vec<_>>>()?;
    if !targets.contains(&exe) {
        return Err(Error::other("Application missing from package"));
    }
    ensure_directory(&dir)?;
    for (file, path) in reader.files.iter().zip(targets) {
        let mut parent = dir.clone();
        let relative = path.strip_prefix(&dir).map_err(Error::other)?;
        if let Some(parts) = relative.parent() {
            for part in parts {
                parent.push(part);
                ensure_directory(&parent)?;
            }
        }
        file.write_to_file(&path)?;
    }
    #[cfg(windows)]
    win::copy_runtime_broker(&dir)?;
    #[cfg(linux)]
    reader.configure_permission(&dir);
    Ok(exe)
}

fn use_null_stdio() -> bool {
    #[cfg(windows)]
    {
        // When running in CMD on Windows 7, using Stdio::inherit() with spawn returns an "invalid handle" error.
        // Since using Stdio::null() didn’t cause any issues, and determining whether the program is launched from CMD or by double-clicking would require calling more APIs during startup, we also use Stdio::null() when launched by double-clicking on Windows 7.
        let is_windows_7 = is_windows_7();
        println!("is windows7: {}", is_windows_7);
        return is_windows_7;
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn is_windows_7() -> bool {
    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;

    unsafe {
        let mut version_info = OSVERSIONINFOW::default();
        version_info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;

        if RtlGetVersion(&mut version_info).is_ok() {
            // Windows 7 is version 6.1
            println!(
                "Windows version: {}.{}",
                version_info.dwMajorVersion, version_info.dwMinorVersion
            );
            return version_info.dwMajorVersion == 6 && version_info.dwMinorVersion == 1;
        }
    }
    false
}

fn execute(path: PathBuf, args: Vec<String>, _ui: bool) {
    println!("executing {}", path.display());
    // setup env
    let exe = std::env::current_exe().unwrap_or_default();
    let exe_name = exe.file_name().unwrap_or_default();
    // run executable
    let mut cmd = Command::new(path);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(winapi::um::winbase::CREATE_NO_WINDOW);
        if _ui {
            cmd.env(SET_FOREGROUND_WINDOW_ENV_KEY, "1");
        }
    }

    cmd.env(APPNAME_RUNTIME_ENV_KEY, exe_name);
    if use_null_stdio() {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    } else {
        cmd.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
    }
    let _child = cmd.spawn();

    #[cfg(windows)]
    if _ui {
        match _child {
            Ok(child) => unsafe {
                winapi::um::winuser::AllowSetForegroundWindow(child.id() as u32);
            },
            Err(e) => {
                eprintln!("{:?}", e);
            }
        }
    }
}

#[cfg(all(windows,feature="rev-installer"))]
fn main() {
    if let Err(e)=installer::run() {
        eprintln!("Installer: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(all(windows,feature="rev-installer")))]
fn main() -> Result<(), String> {
    let mut args = Vec::new();
    let mut arg_exe = Default::default();
    let mut i = 0;
    for arg in std::env::args() {
        if i == 0 {
            arg_exe = arg.clone();
        } else {
            args.push(arg);
        }
        i += 1;
    }
    let click_setup = args.is_empty() && arg_exe.to_lowercase().ends_with("install.exe");
    #[cfg(windows)]
    let quick_support = args.is_empty() && win::is_quick_support_exe(&arg_exe);
    #[cfg(not(windows))]
    let quick_support = false;

    #[cfg(windows)]
    if args.first().is_some_and(|arg| arg == "--update") {
        if let Err(err) = win::schedule_verified_update_cleanup() {
            eprintln!("Failed to schedule verified update file cleanup: {}", err);
        }
    }

    let mut ui = false;
    let reader = BinaryReader::new()?;
    let base = dirs::data_local_dir().ok_or("No local application directory")?;
    #[cfg(windows)]
    if args.is_empty() && !base.join(cache_name(&reader)).exists() {
        ui = true;
        ui::setup();
    }
    let exe = extract(&reader, &base).map_err(|e| format!("Portable extraction failed: {e}"))?;
    if click_setup {
        args = vec!["--install".to_owned()];
    } else if quick_support {
        args = vec!["--quick_support".to_owned()];
    }
    execute(exe, args, ui);
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::{fs, path::Path};

    // Used for privacy mode(magnifier impl).
    pub const RUNTIME_BROKER_EXE: &'static str = "C:\\Windows\\System32\\RuntimeBroker.exe";
    pub const WIN_TOPMOST_INJECTED_PROCESS_EXE: &'static str = "RuntimeBroker_rustdeskrev.exe";

    pub(super) fn schedule_verified_update_cleanup() -> std::io::Result<()> {
        use windows::{
            core::{HSTRING, PCWSTR},
            Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT},
        };

        let current_exe = std::env::current_exe()?;
        let is_verified_update = current_exe
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with(super::VERIFIED_UPDATE_FILE_PREFIX) && name.ends_with(".exe")
            });
        if !is_verified_update {
            return Ok(());
        }

        unsafe {
            MoveFileExW(
                &HSTRING::from(current_exe.as_path()),
                PCWSTR::null(),
                MOVEFILE_DELAY_UNTIL_REBOOT,
            )
        }
        .map_err(std::io::Error::other)
    }

    pub(super) fn copy_runtime_broker(dir: &Path) -> std::io::Result<()> {
        let target = dir.join(WIN_TOPMOST_INJECTED_PROCESS_EXE);
        // A missing optional system helper must not prevent startup. Never
        // accept a substituted helper from a pre-existing cache directory.
        match fs::read(RUNTIME_BROKER_EXE) {
            Ok(data) => super::bin_reader::store(&target, &data),
            Err(_) if !target.try_exists()? => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Check if the executable is a Quick Support version.
    /// Note: This function must be kept in sync with `src/core_main.rs`.
    #[inline]
    pub(super) fn is_quick_support_exe(exe: &str) -> bool {
        let exe = exe.to_lowercase();
        exe.contains("-qs-") || exe.contains("-qs.exe") || exe.contains("_qs.exe")
    }
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn packaged_extraction_preserves_old_data_and_stops_on_cache_mismatch() {
        use std::fs;
        let reader = BinaryReader::new().unwrap();
        let base = std::env::temp_dir().join(format!(
            "rev-unpack-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&base).unwrap();
        let old = base.join(APP_PREFIX);
        fs::create_dir(&old).unwrap();
        let marker = old.join("untouched");
        fs::write(&marker, b"old data").unwrap();
        let exe = extract(&reader, &base).unwrap();
        assert!(exe.is_file());
        assert_eq!(extract(&reader, &base).unwrap(), exe);
        fs::write(&exe, b"unexpected").unwrap();
        assert!(extract(&reader, &base).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"unexpected");
        assert_eq!(fs::read(marker).unwrap(), b"old data");
        assert!(base.starts_with(std::env::temp_dir()));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn resolve_within_rejects_paths_that_escape() {
        let base = Path::new("/base");
        assert_eq!(
            resolve_within(base, "./data/logo.png"),
            Some(base.join("data").join("logo.png"))
        );
        assert_eq!(
            resolve_within(base, ".\\data\\logo.png"),
            Some(base.join("data").join("logo.png"))
        );
        // All entries, including the selected executable, must stay in the cache.
        assert_eq!(resolve_within(base, "../../etc/passwd"), None);
        assert_eq!(resolve_within(base, "/etc/passwd"), None);
        assert_eq!(resolve_within(base, "C:\\Windows\\System32\\x.dll"), None);
        assert_eq!(resolve_within(base, "."), None);
        assert_eq!(resolve_within(base, ""), None);
        assert_eq!(resolve_within(base, "bad./file"), None);
        assert_eq!(resolve_within(base, "file:stream"), None);
    }
}
