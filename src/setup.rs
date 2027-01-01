//! Downloads Rattle's compiler, library and logic, which this program needs, and puts them beside it.
//!
//! The digests here are of the one toolchain that this version was tested with. So it doesn't matter where the file
//! comes from, and whoever trusts this program needn't trust a second download.

use crate::steps::{Result, digest, make_folder, remove};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const SOURCE: &str = "https://github.com/kyzh99610/rattle-on-windows/releases/download/v0.2.0/rattle-toolchain-windows.tar.zst";
/// The SHA-256 of that file, and of the list `SHA256SUMS` in it, which has the SHA-256 of every other file.
const ARCHIVE: &str = "20e1217a7995292e8773389ed4fdb34b76841e827f9a6027a045a7784a2832f2";
const CONTENTS: &str = "1795afe68a212b2dce102921fa3e8fcd3d18185126f797a8b03631fe45f2460b";

/// Where the toolchain is, or will be.
pub fn folder() -> Result<PathBuf> {
    match std::env::var_os("RATTLE_TOOLCHAIN") {
        Some(folder) => std::path::absolute(PathBuf::from(folder)).map_err(|e| e.to_string()),
        None => Ok(std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("toolchain")),
    }
}

fn is_current(folder: &Path) -> bool {
    std::fs::read(folder.join("SHA256SUMS")).is_ok_and(|list| digest(&list).is_ok_and(|d| d == CONTENTS))
}

/// One of the programs that come with Windows, and not another of that name in the PATH.
fn windows_own(name: &str) -> Command {
    Command::new(Path::new(&std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join(name))
}

fn is_right(archive: &Path) -> Result<bool> {
    Ok(digest(&std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?)? == ARCHIVE)
}

fn download(from: &str, to: &Path) -> Result<()> {
    println!("Downloading {from}");
    // It goes on where an earlier try stopped.
    let done = windows_own("curl.exe").args(["--fail", "--location", "--retry", "3", "--ssl-revoke-best-effort", "--continue-at", "-", "--output"])
        .arg(to).arg(from).status().map_err(|e| format!("curl.exe, which comes with Windows, can't run: {e}"))?;
    if done.success() { return Ok(()); }
    Err(format!("the download stopped. Run this again to go on with it, or download the file another way and run: rattle-win setup FILE\nIt's at {from}"))
}

/// Windows refuses to rename a folder while another program, such as a virus scanner, has a file of it open.
fn rename(from: &Path, to: &Path) -> Result<()> {
    for _ in 0..20 {
        if std::fs::rename(from, to).is_ok() { return Ok(()); }
        std::thread::sleep(Duration::from_millis(500));
    }
    std::fs::rename(from, to).map_err(|e| format!("can't rename {} to {}: {e}", from.display(), to.display()))
}

/// Gets the toolchain from `source`, which is a file or an address, and by default from this project's releases.
pub fn setup(source: Option<&str>) -> Result<()> {
    let folder = folder()?;
    if is_current(&folder) {
        println!("The toolchain for this version is already in {}", folder.display());
        return Ok(());
    }
    let named = |ending: &str| folder.with_file_name(format!("{}{ending}", folder.file_name().unwrap_or_default().to_string_lossy()));
    let (old, new, part) = (named("-old"), named("-new"), named(".tar.zst.part"));
    if folder.exists() && old.exists() {
        return Err(format!("{} holds another toolchain, and so does {}. Delete one of them first.", folder.display(), old.display()));
    }
    make_folder(folder.parent().unwrap_or(&folder))?;

    let given = source.filter(|s| !s.starts_with("https://"));
    let archive = given.map_or(part.clone(), PathBuf::from);
    if given.is_none() && !(part.exists() && is_right(&part)?) { download(source.unwrap_or(SOURCE), &part)?; }
    println!("Checking it");
    if !is_right(&archive)? {
        if given.is_none() { remove(&part)?; }
        return Err(format!("{} isn't the toolchain that this version needs, or it's damaged: its SHA-256 should be {ARCHIVE}", archive.display()));
    }

    println!("Unpacking it, which takes 3 GB");
    remove(&new)?;
    make_folder(&new)?;
    let done = windows_own("tar.exe").arg("-xf").arg(&archive).arg("-C").arg(&new).status().map_err(|e| format!("tar.exe, which comes with Windows, can't run: {e}"))?;
    if !done.success() || !is_current(&new.join("toolchain")) {
        remove(&new)?;
        return Err("Windows' tar.exe couldn't unpack it. Is there room for 3 GB, and is Windows 11 up to date?".into());
    }
    if folder.exists() {
        rename(&folder, &old)?;
        println!("The toolchain that was there is now in {}. You can delete it.", old.display());
    }
    rename(&new.join("toolchain"), &folder)?;
    remove(&new)?;
    if given.is_none() { remove(&part)?; }
    println!("Ready. Now try:\n  rattle-win new hello\n  rattle-win run hello");
    Ok(())
}
