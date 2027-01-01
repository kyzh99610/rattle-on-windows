//! Files, folders and the numbers that Linux programs know them by.

use crate::calls::{get, put};
use crate::{net, system, win::*};
use std::collections::HashMap;
use std::ffi::CStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Copy)]
pub enum Open { File { handle: Handle, appends: bool }, Socket(usize) }

static TABLE: LazyLock<Mutex<Vec<Option<Open>>>> = LazyLock::new(|| {
    Mutex::new((0..3).map(|i| Some(Open::File { handle: unsafe { GetStdHandle((-10i32 - i) as u32) }, appends: false })).collect())
});

const EBADF: i64 = -9;
const ESPIPE: i64 = -29;

pub fn find(number: u64) -> Option<Open> { *TABLE.lock().unwrap().get(number as u32 as usize)? }

pub fn add(open: Open) -> i64 {
    let mut table = TABLE.lock().unwrap();
    let free = table.iter().position(Option::is_none).unwrap_or(table.len());
    if free == table.len() { table.push(None); }
    table[free] = Some(open);
    free as i64
}

fn file(number: u64) -> Result<(Handle, bool), i64> {
    match find(number) { Some(Open::File { handle, appends }) => Ok((handle, appends)), Some(_) => Err(-22), None => Err(EBADF) }
}

macro_rules! handle { ($number:expr) => { match file($number) { Ok((handle, _)) => handle, Err(error) => return error } } }

fn error() -> i64 {
    match unsafe { GetLastError() } {
        2 | 3 | 53 | 123 | 161 => -2,
        5 | 19 | 32 | 33 => -13,
        6 => EBADF,
        8 | 14 => -12,
        80 | 183 => -17,
        87 | 131 => -22,
        109 | 232 | 233 => -32,
        112 => -28,
        145 => -39,
        267 => -20,
        _ => -5,
    }
}

fn result(ok: i32) -> i64 { if ok != 0 { 0 } else { error() } }

fn most(size: u64) -> u32 { size.min(0x7fff_f000) as u32 }

pub unsafe fn read(number: u64, to: u64, size: u64) -> i64 {
    let handle = match find(number) {
        Some(Open::File { handle, .. }) => handle,
        Some(Open::Socket(_)) => return unsafe { net::receive_from(number, to, size, 0, 0, 0) },
        None => return EBADF,
    };
    let mut done = 0;
    if unsafe { ReadFile(handle, to as *mut u8, most(size), &mut done, std::ptr::null_mut()) } != 0 { return done as i64; }
    match error() { -32 => 0, error => error } // The other end of a pipe closed.
}

pub unsafe fn write(number: u64, from: u64, size: u64) -> i64 {
    let (handle, appends) = match find(number) {
        Some(Open::File { handle, appends }) => (handle, appends),
        Some(Open::Socket(_)) => return unsafe { net::send_to(number, from, size, 0, 0, 0) },
        None => return EBADF,
    };
    let (mut done, mut end) = (0, Overlapped { offset: u64::MAX, ..Default::default() });
    let at = if appends { &mut end as *mut _ } else { std::ptr::null_mut() };
    if unsafe { WriteFile(handle, from as *const u8, most(size), &mut done, at) } != 0 { done as i64 } else { error() }
}

/// Windows moves the file's position even for these, so it is put back.
unsafe fn in_place(number: u64, run: impl FnOnce(Handle) -> i64) -> i64 {
    let handle = handle!(number);
    let mut before = 0;
    unsafe {
        if GetFileType(handle) != 1 || SetFilePointerEx(handle, 0, &mut before, 1) == 0 { return ESPIPE; }
        let result = run(handle);
        SetFilePointerEx(handle, before, std::ptr::null_mut(), 0);
        result
    }
}

pub unsafe fn read_at(number: u64, to: u64, size: u64, offset: u64) -> i64 {
    let (mut done, mut at) = (0, Overlapped { offset, ..Default::default() });
    unsafe {
        in_place(number, |handle| {
            if ReadFile(handle, to as *mut u8, most(size), &mut done, &mut at) != 0 { return done as i64; }
            if GetLastError() == 38 { 0 } else { error() }
        })
    }
}

pub unsafe fn write_at(number: u64, from: u64, size: u64, offset: u64) -> i64 {
    let (mut done, mut at) = (0, Overlapped { offset, ..Default::default() });
    unsafe { in_place(number, |handle| if WriteFile(handle, from as *const u8, most(size), &mut done, &mut at) != 0 { done as i64 } else { error() }) }
}

pub unsafe fn vectored(list: u64, count: u64, mut each: impl FnMut(u64, u64) -> i64) -> i64 {
    unsafe { vectored_at(list, count, 0, |at, size, _| each(at, size)) }
}

pub unsafe fn vectored_at(list: u64, count: u64, offset: u64, mut each: impl FnMut(u64, u64, u64) -> i64) -> i64 {
    if count > 1024 { return -22; }
    let mut total = 0;
    for index in 0..count {
        let [at, size] = unsafe { get::<[u64; 2]>(list + 16 * index) };
        if size == 0 { continue; }
        let done = each(at, size, offset.wrapping_add(total as u64));
        if done < 0 { return if total > 0 { total } else { done }; }
        total += done;
        if (done as u64) < size { break; }
    }
    total
}

/// `/c/Users` is `C:\Users`, and `/tmp` is the user's folder for temporary files. Windows paths and relative ones
/// work as they are.
unsafe fn path(at: u64) -> Result<Vec<u16>, i64> {
    let text = unsafe { CStr::from_ptr(at as *const _) }.to_str().map_err(|_| -2i64)?;
    if text.is_empty() { return Err(-2); }
    let bytes = text.as_bytes();
    let text = match bytes {
        b"/dev/null" => "NUL".to_string(),
        b"/proc/self/exe" => system::program(),
        [b'/', drive, rest @ ..] if drive.is_ascii_alphabetic() && matches!(rest.first(), None | Some(b'/')) => {
            format!("{}:{}", *drive as char, if rest.is_empty() { "/" } else { &text[2..] })
        }
        [b'/', b't', b'm', b'p', rest @ ..] if matches!(rest.first(), None | Some(b'/')) => {
            format!("{}{}", std::env::temp_dir().to_string_lossy().trim_end_matches('\\'), &text[4..])
        }
        _ => text.to_string(),
    };
    let name: Vec<u16> = text.replace('/', "\\").encode_utf16().chain([0]).collect();
    let length = name.len() + std::env::current_dir().map_or(0, |d| d.as_os_str().len());
    Ok(if length < 240 || text.starts_with("\\\\") || text == "NUL" { name } else { long_path(&name).unwrap_or(name) })
}

/// Windows only takes paths over 260 characters in this form.
fn long_path(name: &[u16]) -> Option<Vec<u16>> {
    let mut full = vec![0; 32768];
    let length = unsafe { GetFullPathNameW(name.as_ptr(), full.len() as u32, full.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    if length == 0 || length >= full.len() { return None; }
    Some("\\\\?\\".encode_utf16().chain(full[..length].iter().copied()).chain([0]).collect())
}

macro_rules! path { ($at:expr) => { match path($at) { Ok(path) => path, Err(error) => return error } } }

pub unsafe fn open(name: u64, flags: u64) -> i64 {
    const SHARE_ALL: u32 = 7;
    const ALLOW_FOLDERS: u32 = 0x0200_0000;
    unsafe {
        if let Some(text) = CStr::from_ptr(name as *const _).to_str().ok().and_then(system::text) { return passing(&text); }
        let name = path!(name);
        let access = match flags & 3 { 0 => 0x8000_0000, 1 => 0x4000_0000, _ => 0xc000_0000 };
        let (creates, fresh, empties) = (flags & 0o100 != 0, flags & 0o200 != 0, flags & 0o1000 != 0);
        let how = match (creates, fresh, empties) { (true, true, _) => 1, (true, _, true) => 2, (true, ..) => 4, (_, _, true) => 5, _ => 3 };
        let handle = CreateFileW(name.as_ptr(), access, SHARE_ALL, std::ptr::null(), how, ALLOW_FOLDERS, 0);
        if handle == INVALID { return error(); }
        if flags & 0o20_0000 != 0 {
            let mut info = FileInfo::default();
            if GetFileInformationByHandle(handle, &mut info) == 0 || info.attributes & 0x10 == 0 {
                CloseHandle(handle);
                return -20;
            }
        }
        add(Open::File { handle, appends: flags & 0o2000 != 0 })
    }
}

/// Opens a file with this text that is gone once it's closed.
fn passing(text: &str) -> i64 {
    let folder: Vec<u16> = std::env::temp_dir().into_os_string().encode_wide().chain([0]).collect();
    let mut name = [0u16; 300];
    unsafe {
        if GetTempFileNameW(folder.as_ptr(), [b'r' as u16, b'w' as u16, 0].as_ptr(), 0, name.as_mut_ptr()) == 0 { return error(); }
        // For a short time only, and deleted on closing.
        let handle = CreateFileW(name.as_ptr(), 0xc000_0000, 7, std::ptr::null(), 2, 0x0400_0100, 0);
        if handle == INVALID { return error(); }
        let (mut done, mut now) = (0, 0);
        if WriteFile(handle, text.as_ptr(), text.len() as u32, &mut done, std::ptr::null_mut()) == 0 || SetFilePointerEx(handle, 0, &mut now, 0) == 0 {
            CloseHandle(handle);
            return -5;
        }
        add(Open::File { handle, appends: false })
    }
}

pub unsafe fn close(number: u64) -> i64 {
    LISTS.lock().unwrap().remove(&(number as u32));
    let taken = TABLE.lock().unwrap().get_mut(number as u32 as usize).and_then(Option::take);
    match taken {
        Some(Open::File { handle, .. }) => unsafe { CloseHandle(handle) },
        Some(Open::Socket(socket)) => unsafe { closesocket(socket) },
        None => return EBADF,
    };
    0
}

pub unsafe fn seek(number: u64, offset: i64, origin: u32) -> i64 {
    let handle = handle!(number);
    if offset == 0 && origin == 0 { LISTS.lock().unwrap().remove(&(number as u32)); }
    let mut now = 0;
    unsafe {
        if GetFileType(handle) != 1 { return ESPIPE; }
        if SetFilePointerEx(handle, offset, &mut now, origin) != 0 { now } else { error() }
    }
}

pub unsafe fn fstat(number: u64, to: u64) -> i64 {
    match find(number) {
        Some(Open::File { handle, .. }) => unsafe { describe(handle, to) },
        Some(Open::Socket(_)) => { unsafe { put(to, [0u8; 144]); put(to + 24, 0o140777u32) }; 0 }
        None => EBADF,
    }
}

pub unsafe fn stat(name: u64, to: u64) -> i64 {
    unsafe {
        let name = path!(name);
        let handle = CreateFileW(name.as_ptr(), 0, 7, std::ptr::null(), 3, 0x0200_0000, 0);
        if handle == INVALID { return error(); }
        let result = describe(handle, to);
        CloseHandle(handle);
        result
    }
}

unsafe fn describe(handle: Handle, to: u64) -> i64 {
    unsafe {
        put(to, [0u8; 144]);
        put(to + 56, 4096u64);
        let kind = GetFileType(handle);
        if kind != 1 {
            put(to + 24, if kind == 2 { 0o020666u32 } else { 0o010666 });
            return 0;
        }
        let mut info = FileInfo::default();
        if GetFileInformationByHandle(handle, &mut info) == 0 { return error(); }
        let size = (info.size_high as u64) << 32 | info.size_low as u64;
        put(to, info.volume as u64);
        put(to + 8, (info.index_high as u64) << 32 | info.index_low as u64);
        put(to + 16, info.links as u64);
        put(to + 24, if info.attributes & 0x10 != 0 { 0o040755u32 } else { 0o100644 });
        put(to + 48, size);
        put(to + 64, size.div_ceil(512));
        for (at, [low, high]) in [(72, info.accessed), (88, info.written), (104, info.written)] {
            let ticks = ((high as u64) << 32 | low as u64).saturating_sub(116_444_736_000_000_000);
            put(to + at, [ticks / 10_000_000, ticks % 10_000_000 * 100]);
        }
        0
    }
}

/// Linux's newer `stat`. An empty name with the right flag means the open file itself.
pub unsafe fn statx(folder: u64, name: u64, flags: u64, to: u64) -> i64 {
    unsafe {
        let mut old = [0u8; 144];
        let at = old.as_mut_ptr() as u64;
        let result = if flags & 0x1000 != 0 && (name == 0 || get::<u8>(name) == 0) { fstat(folder, at) } else { stat(name, at) };
        if result < 0 { return result; }
        put(to, [0u8; 256]);
        put(to, 0x7ffu32);
        put(to + 4, 4096u32);
        put(to + 16, get::<u64>(at + 16) as u32);
        put(to + 28, get::<u32>(at + 24) as u16);
        put(to + 32, get::<u64>(at + 8));
        put(to + 40, get::<u64>(at + 48));
        put(to + 48, get::<u64>(at + 64));
        for (new, old) in [(64, 72), (80, 88), (96, 104), (112, 88)] {
            let [seconds, nanoseconds] = get::<[u64; 2]>(at + old);
            put(to + new, seconds);
            put(to + new + 8, nanoseconds as u32);
        }
        put(to + 140, get::<u64>(at) as u32);
        0
    }
}

/// What is left to tell of each folder that is being listed.
static LISTS: LazyLock<Mutex<HashMap<u32, Vec<Entry>>>> = LazyLock::new(Default::default);

struct Entry { name: String, kind: u8, index: u64 }

fn list(handle: Handle) -> Option<Vec<Entry>> {
    let mut name = vec![0u16; 32768];
    let length = unsafe { GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), name.len() as u32, 0) } as usize;
    if length == 0 || length >= name.len() { return None; }
    let mut entries: Vec<Entry> = [".", ".."].map(|n| Entry { name: n.into(), kind: 4, index: 1 }).into();
    for (index, entry) in std::fs::read_dir(String::from_utf16(&name[..length]).ok()?).ok()?.enumerate() {
        let entry = entry.ok()?;
        let kind = entry.file_type().map_or(0, |t| if t.is_dir() { 4 } else if t.is_symlink() { 10 } else { 8 });
        entries.push(Entry { name: entry.file_name().into_string().ok()?, kind, index: index as u64 + 2 });
    }
    entries.reverse();
    Some(entries)
}

pub unsafe fn read_folder(number: u64, to: u64, size: u64) -> i64 {
    let handle = handle!(number);
    let mut lists = LISTS.lock().unwrap();
    let left = match lists.entry(number as u32) {
        std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
        std::collections::hash_map::Entry::Vacant(v) => match list(handle) { Some(l) => v.insert(l), None => return -20 },
    };
    let mut used = 0;
    while let Some(entry) = left.last() {
        let length = (19 + entry.name.len() as u64 + 1).next_multiple_of(8);
        if used + length > size { return if used == 0 { -22 } else { used as i64 }; }
        let at = to + used;
        unsafe {
            put(at, [entry.index, entry.index]);
            put(at + 16, length as u16);
            put(at + 18, entry.kind);
            std::ptr::write_bytes((at + 19) as *mut u8, 0, length as usize - 19);
            std::ptr::copy_nonoverlapping(entry.name.as_ptr(), (at + 19) as *mut u8, entry.name.len());
        }
        used += length;
        left.pop();
    }
    used as i64
}

/// Nothing here is a symbolic link, as far as the program can tell.
pub unsafe fn read_link(name: u64) -> i64 {
    unsafe { if GetFileAttributesW(path!(name).as_ptr()) == u32::MAX { error() } else { -22 } }
}

pub unsafe fn control(number: u64, command: u64, value: u64) -> i64 {
    const NONBLOCKING: u64 = 0o4000;
    let open = match find(number) { Some(open) => open, None => return EBADF };
    match (command, open) {
        (0 | 1030, Open::File { handle, appends }) => {
            let (own, mut new) = (unsafe { GetCurrentProcess() }, 0);
            if unsafe { DuplicateHandle(own, handle, own, &mut new, 0, 0, 2) } == 0 { return error(); }
            add(Open::File { handle: new, appends })
        }
        (1, _) => 1,
        (2, _) => 0,
        (3, Open::File { appends, .. }) => 2 | if appends { 0o2000 } else { 0 },
        (3, _) => 2,
        (4, Open::Socket(_)) => unsafe {
            let wanted = (value & NONBLOCKING != 0) as u32;
            net::set_blocking(number, &wanted as *const u32 as u64)
        },
        (4, _) if value & NONBLOCKING == 0 => 0,
        _ => -22,
    }
}

pub unsafe fn terminal(number: u64, request: u64) -> i64 {
    let mut mode = 0;
    match file(number) {
        Ok((handle, _)) if request == 0x5401 && unsafe { GetConsoleMode(handle, &mut mode) } != 0 => 0,
        Err(EBADF) => EBADF,
        _ => -25,
    }
}

pub unsafe fn sync(number: u64) -> i64 { result(unsafe { FlushFileBuffers(handle!(number)) }) }

pub unsafe fn truncate(number: u64, size: u64) -> i64 {
    unsafe { in_place(number, |handle| result((SetFilePointerEx(handle, size as i64, std::ptr::null_mut(), 0) != 0 && SetEndOfFile(handle) != 0) as i32)) }
}

pub unsafe fn current_folder(to: u64, size: u64) -> i64 {
    let Ok(folder) = std::env::current_dir() else { return -2 };
    let mut text = folder.to_string_lossy().replace('\\', "/");
    if text.as_bytes().get(1) == Some(&b':') { text = format!("/{}{}", text[..1].to_lowercase(), &text[2..]); }
    text.push('\0');
    if text.len() as u64 > size { return -34; }
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), to as *mut u8, text.len()) };
    text.len() as i64
}

pub unsafe fn make_folder(name: u64) -> i64 { unsafe { result(CreateDirectoryW(path!(name).as_ptr(), std::ptr::null())) } }

pub unsafe fn remove(name: u64, is_folder: bool) -> i64 {
    unsafe {
        let name = path!(name);
        result(if is_folder { RemoveDirectoryW(name.as_ptr()) } else { DeleteFileW(name.as_ptr()) })
    }
}

pub unsafe fn rename(from: u64, to: u64, keeps: bool) -> i64 {
    unsafe {
        let (from, to) = (path!(from), path!(to));
        if keeps { return result(MoveFileExW(from.as_ptr(), to.as_ptr(), 0)); }
        // As on Linux, this replaces a file that somebody still reads.
        let name = |n: &[u16]| std::ffi::OsString::from_wide(&n[..n.len() - 1]);
        match std::fs::rename(name(&from), name(&to)) { Ok(()) => 0, Err(_) => error() }
    }
}
