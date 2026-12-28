//! Rev release mode of the upstream portable packer. Build via tools/release/package.py.
//! Never reuse a portable cache or accept an external payload.
use super::{extract, is_link, BinaryReader};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Error},
    mem,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    ptr,
};
use winapi::shared::bcrypt::*;
use winapi::shared::sddl::ConvertStringSecurityDescriptorToSecurityDescriptorW;
#[link(name = "shell32")]
extern "system" {
    fn IsUserAnAdmin() -> i32;
}
use winapi::um::{
    fileapi::CreateDirectoryW, handleapi::CloseHandle, minwinbase::SECURITY_ATTRIBUTES,
    processthreadsapi::GetExitCodeProcess, shellapi::*, shlobj::*, synchapi::WaitForSingleObject,
    winbase::LocalFree, wincrypt::CryptHashCertificate2,
};
const HELPER: &[u8] = include_bytes!(concat!(env!("REV_NATIVE_DIR"), "/recovery.exe"));
const FILES: &str = include_str!(concat!(env!("REV_NATIVE_DIR"), "/inventory"));
const VERSION: &str = include_str!("../../../PRODUCT_VERSION");

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}
fn check(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error::other("Invalid installer state"))
    }
}
fn role(args: &[String]) -> io::Result<Vec<String>> {
    if args.is_empty() {
        return Ok(vec!["--install".into()]);
    }
    match args[0].as_str() {
        "--install" | "--update" | "--rollback" if args.len() == 1 => Ok(args.to_vec()),
        "--silent-install"
            if args.len() <= 3
                && args[1..].iter().all(|s| {
                    matches!(
                        s.as_str(),
                        "printer=0" | "printer=1" | "firewall=0" | "firewall=1"
                    )
                }) =>
        {
            Ok(args.to_vec())
        }
        _ => Err(Error::other("Invalid installer arguments")),
    }
}
fn hash(bytes: &[u8]) -> io::Result<String> {
    let mut out = [0u8; 32];
    let mut n = 32;
    check(
        unsafe {
            CryptHashCertificate2(
                wide("SHA256").as_ptr(),
                0,
                ptr::null_mut(),
                bytes.as_ptr(),
                bytes.len() as u32,
                out.as_mut_ptr(),
                &mut n,
            )
        } != 0
            && n == 32,
    )?;
    Ok(out.iter().map(|v| format!("{v:02x}")).collect())
}
fn verify(dir: &Path) -> io::Result<()> {
    let mut expected = BTreeMap::new();
    for row in FILES.lines() {
        let (digest, name) = row
            .split_once("  ")
            .ok_or_else(|| Error::other("bad inventory"))?;
        check(expected.insert(name, digest).is_none())?;
    }
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(p) = dirs.pop() {
        for e in fs::read_dir(p)? {
            let path = e?.path();
            let meta = path.symlink_metadata()?;
            check(!is_link(&meta))?;
            let name = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if meta.is_dir() {
                check(
                    expected
                        .keys()
                        .any(|k| k.starts_with(&(name.clone() + "/")))
                        || FILES
                            .lines()
                            .any(|s| s[66..].starts_with(&(name.clone() + "/"))),
                )?;
                dirs.push(path);
                continue;
            }
            check(meta.is_file() && meta.len() <= 128 * 1024 * 1024)?;
            if name == super::win::WIN_TOPMOST_INJECTED_PROCESS_EXE {
                check(fs::read(path)? == fs::read(super::win::RUNTIME_BROKER_EXE)?)?;
            } else {
                check(expected.remove(name.as_str()) == Some(hash(&fs::read(path)?)?.as_str()))?;
            }
        }
    }
    check(expected.is_empty())
}
fn elevated() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}
fn elevate(args: &[String]) -> io::Result<()> {
    // Verified updates are already elevated. No UAC prompt from a background session.
    check(args[0] != "--update")?;
    let file = wide(std::env::current_exe()?);
    let verb = wide("runas");
    let params = wide(args.join(" "));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = mem::zeroed();
        info.cbSize = mem::size_of_val(&info) as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = 1;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return Err(Error::last_os_error());
        }
        let mut code = 1;
        let ok = WaitForSingleObject(info.hProcess, u32::MAX) == 0
            && GetExitCodeProcess(info.hProcess, &mut code) != 0;
        CloseHandle(info.hProcess);
        check(ok && code == 0)
    }
}
struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn stage(base: &Path, admin: bool) -> io::Result<Stage> {
    let mut n = [0u8; 16];
    check(
        unsafe {
            BCryptGenRandom(
                ptr::null_mut(),
                n.as_mut_ptr(),
                16,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        } == 0,
    )?;
    let dir = base.join(format!("RustDeskRev-stage-{:032x}", u128::from_le_bytes(n)));
    if !admin {
        fs::create_dir(&dir)?;
        return Ok(Stage(dir));
    }
    let mut sd = ptr::null_mut();
    unsafe {
        check(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide("O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)").as_ptr(),
                1,
                &mut sd,
                ptr::null_mut(),
            ) != 0,
        )?;
        let mut sa = SECURITY_ATTRIBUTES {
            nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let ok = CreateDirectoryW(wide(&dir).as_ptr(), &mut sa) != 0;
        LocalFree(sd.cast());
        check(ok)?;
    }
    Ok(Stage(dir))
}
fn child(path: &Path, args: &[String]) -> io::Result<i32> {
    let mut cmd = Command::new(path);
    cmd.current_dir(path.parent().unwrap())
        .args(args)
        .creation_flags(0x08000000);
    cmd.env(super::APPNAME_RUNTIME_ENV_KEY, "RustDeskRev-Setup.exe");
    if args[0] == "--install" {
        cmd.env(super::SET_FOREGROUND_WINDOW_ENV_KEY, "1");
    }
    cmd.status()?
        .code()
        .ok_or_else(|| Error::other("Child terminated"))
}
pub(super) fn run() -> io::Result<()> {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let probe = args.first().is_some_and(|s| s == "--verify");
    if probe {
        args.remove(0);
    }
    let args = role(&args)?;
    if !probe && !elevated() {
        return elevate(&args);
    }
    let admin = elevated();
    let base = if admin {
        let mut pf = [0u16; 260];
        check(
            unsafe {
                SHGetFolderPathW(
                    ptr::null_mut(),
                    CSIDL_PROGRAM_FILES,
                    ptr::null_mut(),
                    0,
                    pf.as_mut_ptr(),
                )
            } == 0,
        )?;
        PathBuf::from(String::from_utf16_lossy(
            &pf[..pf.iter().position(|n| *n == 0).unwrap()],
        ))
    } else {
        std::env::temp_dir()
    };
    let _lock = if !probe {
        Some(
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .custom_flags(0x04000000)
                .open(base.join("RustDeskRev-native.lock"))?,
        )
    } else {
        None
    };
    let root = stage(&base, admin)?;
    let reader = BinaryReader::new().map_err(Error::other)?;
    let app = extract(&reader, &root.0)?;
    check(app.file_name().unwrap() == "RustDeskRev.exe")?;
    verify(app.parent().unwrap())?;
    let helper = root.0.join("recovery.exe");
    super::bin_reader::store(&helper, HELPER)?;
    check(fs::read(&helper)? == HELPER)?;
    if probe {
        return check(child(&app, &["--rev-native-probe".into()])? == 73);
    }
    if args[0] == "--rollback" {
        return check(child(&helper, &["rollback".into(), "registered".into()])? == 0);
    }
    let result = child(&app, &args);
    let completed = fs::read_to_string(root.0.join("done")).is_ok_and(|s| s == VERSION);
    if !completed {
        // Recovery accepts only a pending transaction belonging to this exact stage.
        let _ = child(&helper, &["interrupted".into(), "registered".into()]);
    }
    check(result? == 0 && (args[0] != "--update" || completed))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dispatch() {
        assert_eq!(role(&[]).unwrap(), ["--install"]);
        for mode in ["--update", "--install", "--silent-install", "--rollback"] {
            assert_eq!(role(&[mode.into()]).unwrap(), [mode]);
        }
        for invalid in [
            vec!["--update".into(), "--install".into()],
            vec!["--apply".into()],
            vec!["--update".into(), "x".into()],
        ] {
            assert!(role(&invalid).is_err());
        }
    }
    #[test]
    fn altered_files_block_execution() {
        let dir = stage(&std::env::temp_dir(), false).unwrap();
        let app = extract(&BinaryReader::new().unwrap(), &dir.0).unwrap();
        let p = app.parent().unwrap();
        verify(p).unwrap();
        let extra = p.join("outside.dll");
        fs::write(&extra, b"x").unwrap();
        assert!(verify(p).is_err());
        fs::remove_file(extra).unwrap();
        fs::write(&app, b"x").unwrap();
        assert!(verify(p).is_err());
    }
}
