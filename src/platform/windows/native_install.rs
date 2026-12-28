//! Only the self-extracting installer has a protected sibling recovery utility.
//! It is never installed alongside the program or searched for on PATH.
use super::{installer_shell, ResultType};
use hbb_common::{anyhow::anyhow,bail};
use std::{env, path::PathBuf, process::Command, os::windows::process::CommandExt};
use windows::Win32::UI::Shell::FOLDERID_ProgramFilesX64;

fn recovery() -> ResultType<PathBuf> {
    let exe = env::current_exe()?;
    let source = exe.parent().ok_or_else(|| anyhow!("No install source"))?;
    let root = source.parent().ok_or_else(|| anyhow!("No staging directory"))?;
    let folder = installer_shell::get_known_folder(&FOLDERID_ProgramFilesX64)?;
    let name = root.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let nonce = name.strip_prefix("RustDeskRev-stage-").unwrap_or_default();
    let tool = root.join("recovery.exe");
    if root.parent() != Some(folder.as_path()) || nonce.len()!=32
        || !nonce.bytes().all(|b| b.is_ascii_hexdigit())
        || !source.file_name().and_then(|s|s.to_str()).is_some_and(|s|s.starts_with("rustdeskrev-portable-"))
        || !tool.symlink_metadata()?.is_file() || !root.symlink_metadata()?.is_dir()
        || !source.symlink_metadata()?.is_dir()
    {bail!("Run the RustDeskRev self-extracting installer");}
    Ok(tool)
}
pub(super) fn guard(action:&str, path:&str)->ResultType<()> {
    let exe=recovery()?;
    let result=Command::new(&exe).current_dir(exe.parent().unwrap()).creation_flags(0x08000000)
        .args([action,path]).status()?;
    if !result.success(){bail!("Installation check {action} failed ({result})");}
    Ok(())
}
pub(super) fn update(path:&str, copy:impl FnOnce()->ResultType<()>)->ResultType<()> {
    guard("prepare",path)?;
    if let Err(e)=copy().and_then(|_|guard("check",path)){
        if let Err(recovery)=guard("abort",path){bail!("{e}. Recovery required: {recovery}");}
        return Err(e);
    }
    Ok(())
}
