//! A folder with a Linux system in it, such as Alpine or Ubuntu, where programs find their shared libraries.
//!
//! While a program runs in such a tree, `/usr/lib` is that folder in there. Drives, as in `/c/Users`, and `/tmp` stay
//! where they always are.
//!
//! Linux's symbolic links are kept as WSL and Cygwin do it, because everybody may make those. Windows doesn't follow
//! them, so this does. It also keeps what Linux lets a file's name and its permissions be and Windows doesn't.

use crate::{files, setup, win::*};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The programs that this one starts find the same tree through this.
pub const VARIABLE: &str = "RATTLE_WIN_ROOT";
static ROOT: OnceLock<String> = OnceLock::new();

/// The tree's folder as Windows names it, if the program runs in one.
pub fn root() -> Option<&'static str> { ROOT.get().map(String::as_str) }

pub fn start() { if let Some(folder) = std::env::var_os(VARIABLE) { enter(Path::new(&folder)); } }

/// From now on, `/` is this folder. Nothing may have asked for a path yet.
pub fn enter(folder: &Path) -> bool {
    let Ok(full) = std::path::absolute(folder) else { return false };
    let Some(text) = full.to_str().map(|t| t.trim_start_matches(r"\\?\").trim_end_matches('\\').to_string()).filter(|t| t.len() > 2 && Path::new(t).is_dir()) else { return false };
    unsafe { std::env::set_var(VARIABLE, &text) };
    ROOT.set(text).is_ok()
}

/// The tree that a file is in.
pub fn around(file: &Path) -> Option<PathBuf> {
    let full = std::path::absolute(file).ok()?;
    let is_there = |folder: &Path, name: &str| folder.join(name).symlink_metadata().is_ok();
    full.ancestors().skip(1).find(|f| f.parent().is_some() && ["etc", "usr", "lib", "bin"].iter().all(|name| is_there(f, name))).map(Path::to_path_buf)
}

/// A file that a program names, such as its `ld.so`. Without a tree, it may be in one that `setup` got.
pub fn find(name: &str) -> Option<PathBuf> {
    if root().is_none() {
        let own = setup::trees().find(|folder| follow(inside(&folder.to_string_lossy(), name), true).is_ok_and(|p| Path::new(&p).is_file()))?;
        if !enter(&own) { return None; }
    }
    follow(inside(root()?, name), true).ok().map(PathBuf::from).filter(|p| p.is_file())
}

/// Whether this place is in the tree.
pub fn has(place: &str) -> bool { root().is_some_and(|root| split_root(place, root).is_some()) }

fn split_root<'a>(place: &'a str, root: &str) -> Option<&'a str> {
    let place = place.strip_prefix(r"\\?\").unwrap_or(place);
    let rest = place.get(root.len()..)?;
    (place.is_char_boundary(root.len()) && place[..root.len()].eq_ignore_ascii_case(root) && (rest.is_empty() || rest.starts_with('\\'))).then_some(rest)
}

/// What Linux calls a place in the tree.
pub fn name_of(place: &str) -> Option<String> {
    let rest = split_root(place, root()?)?;
    Some(if rest.is_empty() { "/".into() } else { decode(&rest.replace('\\', "/")) })
}

/// Linux's absolute name in a tree with this folder.
fn inside(root: &str, name: &str) -> String { let rest = encode_path(name); if rest.is_empty() { root.to_string() } else { format!("{root}\\{rest}") } }

/// Where an absolute name of Linux leads.
pub fn absolute(name: &str) -> String {
    match name.as_bytes() {
        [b'/', drive, rest @ ..] if drive.is_ascii_alphabetic() && matches!(rest.first(), None | Some(b'/')) => format!("{}:\\{}", *drive as char, if root().is_some() { encode_path(&name[2..]) } else { name[2..].trim_start_matches('/').replace('/', "\\") }),
        [b'/', b't', b'm', b'p', rest @ ..] if matches!(rest.first(), None | Some(b'/')) && root().is_none() => {
            let (temp, rest) = (std::env::temp_dir(), name[4..].replace('/', "\\"));
            let temp = temp.to_string_lossy();
            format!("{}\\{}", temp.trim_end_matches('\\'), rest.trim_start_matches('\\'))
        }
        _ => root().map_or_else(|| name.to_string(), |root| inside(root, name)),
    }
}

/// Windows doesn't allow some characters in names, and WSL and Cygwin write these instead.
const MOVED: u32 = 0xf000;

/// The parts of a Linux name as Windows can have them.
pub fn encode_path(name: &str) -> String { name.split('/').filter(|part| !part.is_empty() && *part != ".").map(encode).collect::<Vec<_>>().join("\\") }

fn encode(part: &str) -> String {
    if part == ".." || !(part.contains(['<', '>', ':', '"', '|', '?', '*', '\\']) || part.ends_with(['.', ' ']) || part.bytes().any(|b| b < 32)) { return part.to_string(); }
    let count = part.chars().count();
    let moves = |n: usize, c: char| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\') || (c as u32) < 32 || n + 1 == count && matches!(c, '.' | ' ');
    part.chars().enumerate().map(|(n, c)| if moves(n, c) { char::from_u32(MOVED + c as u32).unwrap_or(c) } else { c }).collect()
}

pub fn decode(name: &str) -> String {
    if name.is_ascii() { return name.to_string(); }
    name.chars().map(|c| if (MOVED + 1..MOVED + 128).contains(&(c as u32)) { char::from_u32(c as u32 - MOVED).unwrap_or(c) } else { c }).collect()
}

fn wide(place: &str) -> Vec<u16> {
    // Windows only takes long names in this form.
    let prefix = if place.len() > 240 && place.as_bytes().get(1) == Some(&b':') { r"\\?\" } else { "" };
    prefix.encode_utf16().chain(place.encode_utf16()).chain([0]).collect()
}

const IS_FOLDER: u32 = 0x10;
const IS_SPECIAL: u32 = 0x400;
const LINK: u32 = 0xa000_001d;
/// What stands for something else is opened itself.
const ITSELF: u32 = 0x0220_0000;

fn attributes(place: &str) -> Result<u32, u32> {
    match unsafe { GetFileAttributesW(wide(place).as_ptr()) } { u32::MAX => Err(unsafe { GetLastError() }), found => Ok(found) }
}

/// What one of Linux's links says.
pub fn link_of(place: &str) -> Option<String> {
    const GET: u32 = 0x9_00a8;
    unsafe {
        let handle = CreateFileW(wide(place).as_ptr(), 0, 7, std::ptr::null(), 3, ITSELF, 0);
        if handle == INVALID { return None; }
        let (mut data, mut size) = (vec![0u8; 16 << 10], 0);
        let is_read = DeviceIoControl(handle, GET, std::ptr::null(), 0, data.as_mut_ptr().cast(), data.len() as u32, &mut size, std::ptr::null_mut()) != 0;
        CloseHandle(handle);
        if !is_read || size < 12 || data[..4] != LINK.to_le_bytes() { return None; }
        let end = (8 + u16::from_le_bytes([data[4], data[5]]) as usize).min(size as usize);
        String::from_utf8(data.get(12..end)?.to_vec()).ok()
    }
}

/// What one of Windows' own links says, in Linux's form.
fn native_link(place: &str) -> Option<String> { std::fs::read_link(place).ok().map(|target| files::linux_name(&target.to_string_lossy())) }

/// Makes such a link. Returns Windows' error, if there is one.
pub fn make_link(target: &str, place: &str) -> Result<(), u32> {
    const SET: u32 = 0x9_00a4;
    const MAY_WRITE_AND_DELETE: u32 = 0x4001_0000;
    const NEW: u32 = 1;
    unsafe {
        let name = wide(place);
        let handle = CreateFileW(name.as_ptr(), MAY_WRITE_AND_DELETE, 7, std::ptr::null(), NEW, ITSELF, 0);
        if handle == INVALID { return Err(GetLastError()); }
        let mut data = LINK.to_le_bytes().to_vec();
        data.extend((target.len() as u16 + 4).to_le_bytes());
        data.extend([0, 0, 2, 0, 0, 0]);
        data.extend(target.as_bytes());
        let is_made = DeviceIoControl(handle, SET, data.as_ptr().cast(), data.len() as u32, std::ptr::null_mut(), 0, &mut 0, std::ptr::null_mut()) != 0;
        let error = GetLastError();
        CloseHandle(handle);
        if is_made { return Ok(()); }
        DeleteFileW(name.as_ptr());
        Err(error)
    }
}

/// Where a place leads once the links on the way there are followed, and if wanted, one that stands at the end.
pub fn follow(place: String, follows_last: bool) -> Result<String, i64> {
    const GOES_THROUGH_A_LINK: u32 = 1920;
    // Linux goes up from where a link leads to, and Windows from where it is.
    let goes_up = || place.contains("\\..") && place.split('\\').any(|part| part == "..");
    match attributes(&place) {
        Err(GOES_THROUGH_A_LINK) => walk(&place, follows_last),
        Ok(found) if follows_last && found & IS_SPECIAL != 0 && link_of(&place).is_some() => walk(&place, true),
        _ if goes_up() => walk(&place, follows_last),
        _ => Ok(place),
    }
}

/// Splits a place into where its way begins and the parts after that.
fn split(place: &str) -> Option<(String, Vec<String>)> {
    let place = place.strip_prefix(r"\\?\").unwrap_or(place);
    let (start, rest) = match root().and_then(|root| split_root(place, root).map(|rest| (root, rest))) {
        Some(found) => found,
        None if place.as_bytes().get(1) == Some(&b':') => place.split_at(2),
        None => return None,
    };
    Some((start.to_string(), rest.split('\\').filter(|part| !part.is_empty() && *part != ".").map(String::from).collect()))
}

fn walk(place: &str, follows_last: bool) -> Result<String, i64> {
    const MOST_LINKS: usize = 40;
    const ENOENT: i64 = -2;
    const ENOTDIR: i64 = -20;
    const ELOOP: i64 = -40;
    let is_whole = place.starts_with(r"\\") || place.as_bytes().get(1) == Some(&b':');
    let place = if is_whole { place.to_string() } else { format!("{}\\{place}", std::env::current_dir().map_or(String::new(), |d| d.to_string_lossy().into_owned())) };
    let Some((mut at, mut left)) = split(&place) else { return Ok(place) };
    let mut start = at.len();
    left.reverse();
    let mut links = 0;
    while let Some(part) = left.pop() {
        if part == ".." {
            if at.len() > start { at.truncate(at.rfind('\\').unwrap_or(start).max(start)); }
            continue;
        }
        let next = format!("{at}\\{part}");
        let found = attributes(&next);
        if (!left.is_empty() || follows_last) && found.is_ok_and(|a| a & IS_SPECIAL != 0) && let Some(target) = link_of(&next).or_else(|| native_link(&next)) {
            links += 1;
            if links > MOST_LINKS { return Err(ELOOP); }
            if target.starts_with('/') {
                let Some((from, parts)) = split(&absolute(&target)) else { return Err(ENOENT) };
                start = from.len();
                at = from;
                left.extend(parts.into_iter().rev());
            } else {
                left.extend(target.split('/').filter(|part| !part.is_empty() && *part != ".").map(encode).rev());
            }
            continue;
        }
        if left.iter().any(|part| part == "..") { match found { Ok(a) if a & IS_FOLDER == 0 => return Err(ENOTDIR), Err(_) => return Err(ENOENT), _ => {} } }
        at = next;
    }
    Ok(if at.ends_with(':') { at + "\\" } else { at })
}

// Permissions

/// What WSL keeps about a file beside what Windows does.
#[repr(C)]
#[derive(Default)]
struct About { times: [u64; 5], sizes: [u64; 2], attributes: u32, tag: u32, links: u32, rights: u32, flags: u32, user: u32, group: u32, mode: u32, device: [u32; 2] }

/// The permissions that somebody gave to an open file, its user and its group, each if anybody set it.
pub fn about(handle: Handle) -> (Option<u32>, [Option<u32>; 2]) {
    const ABOUT_LINUX: u32 = 70;
    let (mut about, mut status) = (About::default(), [0u64; 2]);
    let found = unsafe { NtQueryInformationFile(handle, &mut status, (&mut about as *mut About).cast(), size_of::<About>() as u32, ABOUT_LINUX) } >= 0;
    let has = |bit: u32, value: u32| (found && about.flags & bit != 0).then_some(value);
    (has(4, about.mode & 0o7777), [has(1, about.user), has(2, about.group)])
}

/// Keeps a number with a file, as WSL does. File systems other than NTFS can't do that.
fn keep(handle: Handle, name: &[u8; 6], value: u32) -> bool {
    let mut data = vec![0u8, 0, 0, 0, 0, 6, 4, 0];
    data.extend(name);
    data.push(0);
    data.extend(value.to_le_bytes());
    unsafe { NtSetEaFile(handle, &mut [0u64; 2], data.as_ptr().cast(), data.len() as u32) >= 0 }
}

/// Keeps a file's permissions. `kind` has the other bits of its mode.
pub fn set_mode(handle: Handle, kind: u32, mode: u32) -> bool { keep(handle, b"$LXMOD", kind | mode & 0o7777) }

/// Keeps who a file belongs to, where `u32::MAX` means no change.
pub fn set_owner(handle: Handle, [user, group]: [u32; 2]) -> bool { (user == u32::MAX || keep(handle, b"$LXUID", user)) && (group == u32::MAX || keep(handle, b"$LXGID", group)) }

/// `is_special` is for a file that stands for something else, such as a socket.
pub fn set_mode_of(place: &[u16], kind: u32, mode: u32, is_special: bool) -> bool { open_to_keep(place, is_special, |handle| set_mode(handle, kind, mode)) }
pub fn set_owner_of(place: &[u16], owner: [u32; 2], is_special: bool) -> bool { open_to_keep(place, is_special, |handle| set_owner(handle, owner)) }

fn open_to_keep(place: &[u16], is_special: bool, keeps: impl FnOnce(Handle) -> bool) -> bool {
    const MAY_SET: u32 = 0x10 | 0x80;
    unsafe {
        let handle = CreateFileW(place.as_ptr(), MAY_SET, 7, std::ptr::null(), 3, if is_special { ITSELF } else { 0x0200_0000 }, 0);
        if handle == INVALID { return false; }
        let is_kept = keeps(handle);
        CloseHandle(handle);
        is_kept
    }
}

/// Makes names in an empty folder, and in all that it will have, differ by upper and lower case as on Linux. Windows
/// only does that if WSL is on.
pub fn tell_cases_apart(folder: &Path) -> bool {
    const ABOUT_CASES: u32 = 71;
    const MAY_CHANGE: u32 = 0x1 | 0x2 | 0x4 | 0x40 | 0x80 | 0x100 | 0x10_0000;
    let name: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let handle = CreateFileW(name.as_ptr(), MAY_CHANGE, 7, std::ptr::null(), 3, 0x0200_0000, 0);
        if handle == INVALID { return false; }
        let is_done = NtSetInformationFile(handle, &mut [0u64; 2], (&1u32 as *const u32).cast(), 4, ABOUT_CASES) >= 0;
        CloseHandle(handle);
        is_done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_windows_refuses_come_back_the_same() {
        for name in ["libc6:amd64.list", "a?b*c", "end.", "end ", "a\\b", "plain.txt", "中文:名"] {
            let coded = encode(name);
            assert!(!coded.contains([':', '?', '*', '\\']) && !coded.ends_with(['.', ' ']), "{coded}");
            assert_eq!(decode(&coded), name);
        }
        assert_eq!(encode_path("/usr//lib/./x/../y"), r"usr\lib\x\..\y");
    }

    #[test]
    fn links_lead_where_they_would_on_linux() {
        let folder = std::env::temp_dir().join(format!("rattle-win-links-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("usr").join("bin")).unwrap();
        std::fs::write(folder.join("usr").join("bin").join("x"), "hello").unwrap();
        let at = |name: &str| folder.join(name).to_string_lossy().into_owned();
        make_link("usr/bin", &at("bin")).unwrap();
        make_link("loop", &at("loop")).unwrap();
        make_link("../usr/bin/x", &at("usr\\y")).unwrap();
        assert_eq!(make_link("again", &at("bin")), Err(80));
        assert_eq!(link_of(&at("bin")).as_deref(), Some("usr/bin"));
        assert_eq!(follow(at("bin\\x"), true), Ok(at("usr\\bin\\x")));
        assert_eq!(follow(at("bin"), false), Ok(at("bin")));
        assert_eq!(follow(at("bin"), true), Ok(at("usr\\bin")));
        assert_eq!(follow(at("usr\\y"), true), Ok(at("usr\\bin\\x")));
        assert_eq!(follow(at("bin\\none\\x"), true), Ok(at("usr\\bin\\none\\x")));
        assert_eq!(follow(at("loop"), true), Err(-40));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
