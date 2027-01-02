//! Downloads Rattle's compiler, library and logic, which this program needs, and puts them beside it.
//!
//! The digests here are of the one toolchain that this version was tested with. So it doesn't matter where the file
//! comes from, and whoever trusts this program needn't trust a second download.

use crate::steps::{Result, digest, make_folder, remove};
use crate::win::{GetProcAddress, LoadLibraryExW};
use crate::{tree, unpack};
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
    /// Whether it's a Linux system, which needs links and permissions.
    is_tree: bool,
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
    is_tree: false,
};

const ZIG: Package = Package {
    name: "Zig",
    room: "500 MB",
    source: "https://ziglang.org/download/0.17.1/zig-x86_64-windows-0.17.1.zip",
    archive: "b03f477a1943673e02aca0f570e8030dffd536ce1f45cbc4d3326ec31159562e",
    inside: "zig-x86_64-windows-0.17.1",
    sign: ("zig.exe", "8d6f248cdb0fc2ecd5e17c5282ef3f8a4b614beac12e6d27d12462cde59fe56b"),
    command: "rattle-win setup zig",
    is_tree: false,
};

/// Small Linux systems, for programs that need shared libraries.
const TREES: [Package; 2] = [
    Package {
        name: "ubuntu",
        room: "90 MB",
        source: "https://cdimage.ubuntu.com/ubuntu-base/releases/26.04.1/release/ubuntu-base-26.04.1-base-amd64.tar.gz",
        archive: "a496a960472ce474a59590b8987d3a1135d3cbef1991f3b1abe8cacfea8bf85a",
        inside: "tree",
        sign: ("usr/lib/os-release", ""),
        command: "rattle-win setup ubuntu",
        is_tree: true,
    },
    Package {
        name: "alpine",
        room: "10 MB",
        source: "https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-minirootfs-3.25.1-x86_64.tar.gz",
        archive: "b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53",
        inside: "tree",
        sign: ("usr/lib/os-release", ""),
        command: "rattle-win setup alpine",
        is_tree: true,
    },
];

/// Where a Linux system is, or will be, if there is one of this name.
pub fn tree_folder(name: &str) -> Option<PathBuf> { TREES.iter().find(|t| t.name == name).and_then(|t| Some(folder().ok()?.with_file_name(t.name))) }

/// Those that were set up.
pub fn trees() -> impl Iterator<Item = PathBuf> { TREES.iter().filter_map(|t| tree_folder(t.name)).filter(|folder| folder.join("etc").is_dir()) }

/// Where the toolchain is, or will be.
pub fn folder() -> Result<PathBuf> {
    match std::env::var_os("RATTLE_TOOLCHAIN").filter(|folder| !folder.is_empty()) {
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
        // Programs change a Linux system while they use it, so any version is right.
        if self.is_tree { return folder.join(self.sign.0).is_file(); }
        std::fs::read(folder.join(self.sign.0)).is_ok_and(|file| digest(&file).is_ok_and(|d| d == self.sign.1))
    }

    fn is_right(&self, archive: &Path) -> Result<bool> {
        Ok(digest(&std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?)? == self.archive)
    }
}

/// One of the programs that come with Windows, and not another of that name in the PATH.
pub fn windows_own(name: &str) -> Command {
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

/// The same for a Linux system.
pub fn setup_tree(name: &str, source: Option<&str>) -> Result<()> {
    let package = TREES.iter().find(|t| t.name == name).ok_or_else(|| format!("there is no {name} here"))?;
    install(package, &folder()?.with_file_name(name), source)?;
    println!("Ready. Now try:\n  rattle-win {name}");
    Ok(())
}

/// The name that Linux has for Windows' time zone, such as `Europe/Paris`.
fn time_zone() -> Option<String> {
    const ONLY_FROM_WINDOWS: u32 = 0x800;
    type Ask = unsafe extern "C" fn(*mut u16, i32, *mut i32) -> i32;
    let (mut name, mut error) = ([0u16; 64], 0);
    let size = unsafe {
        let library = LoadLibraryExW("icu.dll\0".encode_utf16().collect::<Vec<_>>().as_ptr(), 0, ONLY_FROM_WINDOWS);
        if library == 0 { return None; }
        let ask = GetProcAddress(library, c"ucal_getDefaultTimeZone".as_ptr().cast());
        if ask.is_null() { return None; }
        std::mem::transmute::<*const std::ffi::c_void, Ask>(ask)(name.as_mut_ptr(), name.len() as i32, &mut error)
    };
    let name = String::from_utf16(name.get(..usize::try_from(size).ok()?)?).ok()?;
    (error <= 0 && name.contains('/') && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"/_-+".contains(&c))).then_some(name)
}

fn install(package: &Package, folder: &Path, source: Option<&str>) -> Result<()> {
    let Package { name, room, inside, .. } = package;
    if package.is_in(folder) {
        println!("{} is already in {}", if package.is_tree { name.to_string() } else { format!("The {name} for this version") }, folder.display());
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
    let is_done = if package.is_tree {
        unpack::unpack(&archive, &new.join(inside))?;
        // Without it, the packages for time zones would ask for one.
        let place = new.join(inside).join("etc").join("localtime");
        if let Some(zone) = time_zone() && !place.exists() { let _ = tree::make_link(&format!("/usr/share/zoneinfo/{zone}"), &place.to_string_lossy()); }
        true
    } else {
        windows_own("tar.exe").arg("-xf").arg(&archive).arg("-C").arg(&new).status().map_err(|e| format!("tar.exe, which comes with Windows, can't run: {e}"))?.success()
    };
    if !is_done || !package.is_in(&new.join(inside)) {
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
