//! Downloads Rattle's compiler, library and logic, which this program needs, and puts them beside it.
//!
//! The digests here are of the one toolchain that this version was tested with. So it doesn't matter where the file
//! comes from, and whoever trusts this program needn't trust a second download.

use crate::steps::{Result, digest, make_folder, remove};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// A folder that comes in one archive.
struct Package {
    /// What it's called in messages, and how much room it takes.
    name: &'static str,
    room: &'static str,
    source: &'static str,
    /// The SHA-256 of the archive.
    archive: &'static str,
    /// The folder in the archive, and a file in it whose SHA-256 tells whether it's this version.
    inside: &'static str,
    sign: (&'static str, &'static str),
    command: &'static str,
}

const TOOLCHAIN: Package = Package {
    name: "toolchain",
    room: "3 GB",
    source: "https://github.com/kyzh99610/rattle-on-windows/releases/download/v0.2.0/rattle-toolchain-windows.tar.zst",
    archive: "20e1217a7995292e8773389ed4fdb34b76841e827f9a6027a045a7784a2832f2",
    inside: "toolchain",
    // This list has the SHA-256 of every other file.
    sign: ("SHA256SUMS", "1795afe68a212b2dce102921fa3e8fcd3d18185126f797a8b03631fe45f2460b"),
    command: "rattle-win setup",
};

const ZIG: Package = Package {
    name: "Zig",
    room: "500 MB",
    source: "https://ziglang.org/download/0.17.1/zig-x86_64-windows-0.17.1.zip",
    archive: "b03f477a1943673e02aca0f570e8030dffd536ce1f45cbc4d3326ec31159562e",
    inside: "zig-x86_64-windows-0.17.1",
    sign: ("zig.exe", "8d6f248cdb0fc2ecd5e17c5282ef3f8a4b614beac12e6d27d12462cde59fe56b"),
    command: "rattle-win setup zig",
};

/// Where the toolchain is, or will be.
pub fn folder() -> Result<PathBuf> {
    match std::env::var_os("RATTLE_TOOLCHAIN") {
        Some(folder) => std::path::absolute(PathBuf::from(folder)).map_err(|e| e.to_string()),
        None => Ok(std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("toolchain")),
    }
}

/// The C compiler: the one that `setup zig` got, or else one that the PATH has.
pub fn zig() -> Result<PathBuf> {
    let own = folder()?.with_file_name("zig").join("zig.exe");
    if own.is_file() { return Ok(own); }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).map(|folder| folder.join("zig.exe")).find(|file| file.is_file())
        .ok_or_else(|| "this needs a C compiler. `rattle-win setup zig` downloads Zig, which has one: about 100 MB.".to_string())
}

impl Package {
    fn is_in(&self, folder: &Path) -> bool {
        std::fs::read(folder.join(self.sign.0)).is_ok_and(|file| digest(&file).is_ok_and(|d| d == self.sign.1))
    }

    fn is_right(&self, archive: &Path) -> Result<bool> {
        Ok(digest(&std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?)? == self.archive)
    }
}

/// One of the programs that come with Windows, and not another of that name in the PATH.
fn windows_own(name: &str) -> Command {
    Command::new(Path::new(&std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join(name))
}

fn download(from: &str, to: &Path, command: &str) -> Result<()> {
    println!("Downloading {from}");
    // It goes on where an earlier try stopped.
    let done = windows_own("curl.exe").args(["--fail", "--location", "--retry", "3", "--ssl-revoke-best-effort", "--continue-at", "-", "--output"])
        .arg(to).arg(from).status().map_err(|e| format!("curl.exe, which comes with Windows, can't run: {e}"))?;
    if done.success() { return Ok(()); }
    Err(format!("the download stopped. Run this again to go on with it, or download the file another way and run: {command} FILE\nIt's at {from}"))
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
    install(&TOOLCHAIN, &folder()?, source)?;
    println!("Ready. Now try:\n  rattle-win new hello\n  rattle-win run hello");
    Ok(())
}

/// The same for the C compiler, which comes from its own project.
pub fn setup_zig(source: Option<&str>) -> Result<()> {
    install(&ZIG, &folder()?.with_file_name("zig"), source)?;
    println!("Ready. Crates can have C code now, in a folder `c`.");
    Ok(())
}

fn install(package: &Package, folder: &Path, source: Option<&str>) -> Result<()> {
    let Package { name, room, inside, .. } = package;
    if package.is_in(folder) {
        println!("The {name} for this version is already in {}", folder.display());
        return Ok(());
    }
    let named = |ending: &str| folder.with_file_name(format!("{}{ending}", folder.file_name().unwrap_or_default().to_string_lossy()));
    let (old, new, part) = (named("-old"), named("-new"), named(".part"));
    if folder.exists() && old.exists() {
        return Err(format!("{} holds another {name}, and so does {}. Delete one of them first.", folder.display(), old.display()));
    }
    make_folder(folder.parent().unwrap_or(folder))?;

    let given = source.filter(|s| !s.starts_with("https://"));
    let archive = given.map_or(part.clone(), PathBuf::from);
    if given.is_none() && !(part.exists() && package.is_right(&part)?) { download(source.unwrap_or(package.source), &part, package.command)?; }
    println!("Checking it");
    if !package.is_right(&archive)? {
        if given.is_none() { remove(&part)?; }
        return Err(format!("{} isn't the {name} that this version needs, or it's damaged: its SHA-256 should be {}", archive.display(), package.archive));
    }

    println!("Unpacking it, which takes {room}");
    remove(&new)?;
    make_folder(&new)?;
    let done = windows_own("tar.exe").arg("-xf").arg(&archive).arg("-C").arg(&new).status().map_err(|e| format!("tar.exe, which comes with Windows, can't run: {e}"))?;
    if !done.success() || !package.is_in(&new.join(inside)) {
        remove(&new)?;
        return Err(format!("Windows' tar.exe couldn't unpack it. Is there room for {room}, and is Windows 11 up to date?"));
    }
    if folder.exists() {
        rename(folder, &old)?;
        println!("The {name} that was there is now in {}. You can delete it.", old.display());
    }
    rename(&new.join(inside), folder)?;
    remove(&new)?;
    if given.is_none() { remove(&part)?; }
    Ok(())
}
