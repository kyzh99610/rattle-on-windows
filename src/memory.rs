//! Linux's `mmap` family, in whole 4 KiB pages.
//!
//! Windows hands out address space in 64 KiB steps and frees only what it handed out, so this reserves
//! one large range and manages its pages itself. Every page gets real memory at once. A later fault
//! would make Windows write below `rsp`, where optimized Rattle code keeps data.
//!
//! A program can also ask for one address or none. That memory lies outside the range, and each piece of it is a
//! reservation of its own. Windows frees, protects and commits only within one reservation, so such calls are split.
//!
//! On Linux a program may reserve far more than it uses. Here each reservation counts, so programs are told of a
//! limit (Linux's `ulimit -v`) and held to it. Otherwise one program could leave nothing for the others.
//!
//! Rattle's compiler is an exception. For each thread, its optimizer reserves 7 GiB in a few large pieces, and writes to
//! little of it. Once such pieces fill half of the limit, further ones are views of empty files, which take room only where
//! something is written. Windows itself fills in their pages, so nothing is written below `rsp`. Other programs don't get
//! them, as one that never stops taking memory would fill the disk.

use crate::files::{self, Giving, Open};
use crate::shared::pass;
use crate::win::*;
use std::collections::{BTreeMap, BTreeSet};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

const PAGE: u64 = 4096;
const SPACE: u64 = 1 << 42;
const ENOMEM: i64 = -12;
const EEXIST: i64 = -17;
const EINVAL: i64 = -22;
/// Where Windows lets a reservation begin.
const STEP: u64 = 1 << 16;

/// Reservations from this size on can be views of files, in a program that is started with this variable.
const LARGE: u64 = 1 << 28;
pub const MAY_VIEW: &str = "RATTLE_WIN_VIEWS";

/// Half of what Windows could still promise when the program started, or as many GB as RATTLE_WIN_MEMORY says.
pub static LIMIT: LazyLock<u64> = LazyLock::new(|| {
    if let Some(wanted) = std::env::var("RATTLE_WIN_MEMORY").ok().and_then(|m| m.parse::<u64>().ok()) { return wanted.min(4096) << 30; }
    let mut status = MemoryStatus { length: size_of::<MemoryStatus>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut status) };
    status.free_promises / 2 & !(PAGE - 1)
});

pub fn taken() -> u64 { ARENA.lock().unwrap().taken }

/// `used` has every piece of memory in use, and `placed` the reservations outside the range, both by where they start.
/// `views` says which of those are views of files. They don't count as `taken`.
struct Arena { start: u64, next: u64, taken: u64, used: BTreeMap<u64, u64>, placed: BTreeMap<u64, u64>, views: BTreeSet<u64>, may_view: bool, files: Vec<FileView> }

/// A part of a file in memory. Only the first `there` bytes are in the file, and `left` has what the program didn't
/// give back yet. What Windows put into memory starts at `base`. The file stays open as long, and keeps its locks.
///
/// Memory that a program shares with those that it starts is the same, but has a section of Windows and no file.
struct FileView { base: u64, at: u64, size: u64, there: u64, left: Vec<(u64, u64)>, is_private: bool, open: Option<Open>, section: Handle, offset: u64, shown: u64 }

impl FileView {
    fn can_write(&self) -> bool { self.open.as_ref().is_none_or(|open| open.writes()) }
    fn kind(&self) -> u32 { if self.is_private { PAGE_WRITECOPY } else if self.can_write() { PAGE_READWRITE } else { PAGE_READONLY } }
}

impl Drop for FileView { fn drop(&mut self) { if self.section != 0 { unsafe { CloseHandle(self.section) }; } } }

/// A copy of a program gets its memory from that one.
static RECEIVED: Mutex<Option<Arena>> = Mutex::new(None);

static ARENA: LazyLock<Mutex<Arena>> = LazyLock::new(|| {
    if let Some(arena) = RECEIVED.lock().unwrap().take() { return Mutex::new(arena); }
    // Nothing of Windows ever is here, so that a copy of the program can have the same range in its own process.
    const USUAL_PLACE: u64 = 0x1234_0000_0000;
    let start = somewhere(USUAL_PLACE, SPACE, MEM_RESERVE);
    assert!(start != 0, "Windows refused the address space");
    Mutex::new(Arena { start, next: start, taken: 0, used: BTreeMap::new(), placed: BTreeMap::new(), views: BTreeSet::new(), may_view: std::env::var_os(MAY_VIEW).is_some(), files: vec![] })
});

/// New memory at this address, or at another one if that is taken.
pub fn somewhere(wanted: u64, size: u64, kind: u32) -> u64 {
    [wanted, 0].into_iter().map(|at| unsafe { VirtualAlloc(at as *mut _, size as usize, kind, PAGE_READWRITE) } as u64).find(|&at| at != 0).unwrap_or(0)
}

pub fn reserve_at(at: u64, size: u64) -> bool { unsafe { VirtualAlloc(at as *mut _, size as usize, MEM_RESERVE, PAGE_READWRITE) as u64 == at } }

/// Goes through another process's memory, piece by piece.
fn pieces(process: Handle, low: u64, high: u64, mut each: impl FnMut(u64, u64, &MemoryInfo) -> bool) -> bool {
    let mut at = low;
    while at < high {
        let mut info = MemoryInfo::default();
        if unsafe { VirtualQueryEx(process, at as *const _, &mut info, size_of::<MemoryInfo>()) } == 0 { return false; }
        let end = (info.at + info.size).min(high);
        if !each(at, end - at, &info) { return false; }
        at = end;
    }
    true
}

unsafe fn read_from(process: Handle, at: u64, size: u64, rights: u32) -> bool {
    const GUARDED: u32 = 0x100;
    let (is_closed, mut old) = (rights == PAGE_NOACCESS || rights & GUARDED != 0, 0);
    unsafe {
        if is_closed { VirtualProtectEx(process, at as *mut _, size as usize, PAGE_READONLY, &mut old); }
        let is_read = ReadProcessMemory(process, at as *const _, at as *mut _, size as usize, &mut 0) != 0;
        if is_closed { VirtualProtectEx(process, at as *mut _, size as usize, old, &mut 0); }
        is_read
    }
}

/// Makes reserved memory here the same as in another process, at the same address. What lies below `from` stays empty.
pub fn copy_from(process: Handle, low: u64, high: u64, from: u64) -> bool {
    pieces(process, low, high, |at, size, info| {
        if info.state != MEM_COMMIT { return true; }
        let start = from.clamp(at, at + size);
        commit(at, size) && (start == at + size || unsafe { read_from(process, start, at + size - start, info.rights) })
            && (info.rights == PAGE_READWRITE || unsafe { VirtualProtect(at as *mut _, size as usize, info.rights, &mut 0) } != 0)
    })
}

/// What a copy of this program needs to have the same memory.
pub struct Given { start: u64, next: u64, taken: u64, used: BTreeMap<u64, u64>, placed: BTreeMap<u64, u64>, files: Vec<GivenView> }
pass!(Given { start, next, taken, used, placed, files });
struct GivenView { numbers: [u64; 7], left: Vec<(u64, u64)>, is_private: bool, open: Option<u32> }
pass!(GivenView { numbers, left, is_private, open });

/// Keeps the program's memory as it is while another process copies it.
pub struct Held(std::sync::MutexGuard<'static, Arena>);
pub fn hold() -> Held { Held(ARENA.lock().unwrap()) }

pub fn give(held: &Held, to: &mut Giving) -> Result<Given, i64> {
    let arena = &*held.0;
    // Only Rattle's own compiler has these, and it starts nothing.
    if !arena.views.is_empty() { return Err(ENOMEM); }
    let mut all = vec![];
    for file in &arena.files {
        let section = if file.section != 0 { to.handle(file.section) } else { 0 };
        let open = file.open.as_ref().map(|open| to.index(open)).transpose()?;
        all.push(GivenView { numbers: [file.base, file.at, file.size, file.there, section as u64, file.offset, file.shown], left: file.left.clone(), is_private: file.is_private, open });
    }
    Ok(Given { start: arena.start, next: arena.next, taken: arena.taken, used: arena.used.clone(), placed: arena.placed.clone(), files: all })
}

pub fn receive(given: Given, opens: &[Open], from: Handle) -> bool {
    let Given { start, next, taken, used, placed, files: views } = given;
    if !reserve_at(start, SPACE) || !copy_from(from, start, start + SPACE, 0) { return false; }
    for (&at, &size) in &placed { if !reserve_at(at, size) || !copy_from(from, at, at + size, 0) { return false; } }
    let mut files = vec![];
    for GivenView { numbers: [base, at, size, there, section, offset, shown], left, is_private, open } in views {
        let file = FileView { base, at, size, there, left, is_private, open: open.map(|i| opens[i as usize].clone()), section: section as Handle, offset, shown };
        if show(base, &file).is_none() { return false; }
        // What the program wrote into a file's private memory has other rights than the rest.
        let is_same = pieces(from, base, at + there, |at, size, info| {
            let is_changed = is_private && matches!(info.rights, PAGE_READWRITE | PAGE_EXECUTE_READWRITE);
            if is_changed { return unsafe { read_from(from, at, size, info.rights) }; }
            info.state != MEM_COMMIT || info.rights == file.kind() || unsafe { VirtualProtect(at as *mut _, size as usize, info.rights, &mut 0) } != 0
        });
        if !is_same { return false; }
        if !is_private { ANY_SHARED.store(true, Ordering::Relaxed); }
        files.push(file);
    }
    *RECEIVED.lock().unwrap() = Some(Arena { start, next, taken, used, placed, views: BTreeSet::new(), may_view: false, files });
    true
}

static ANY_SHARED: AtomicBool = AtomicBool::new(false);

/// Whether other processes can see what a program writes there.
pub fn is_shared(at: u64) -> bool { ANY_SHARED.load(Ordering::Relaxed) && ARENA.lock().unwrap().file_at(at).is_some_and(|f| !f.is_private) }

fn pages(size: u64) -> Option<u64> { Some(size.checked_add(PAGE - 1)? & !(PAGE - 1)).filter(|&s| s != 0 && s <= SPACE) }

pub fn commit(at: u64, size: u64) -> bool {
    !unsafe { VirtualAlloc(at as *mut _, size as usize, MEM_COMMIT, PAGE_READWRITE) }.is_null()
}

fn decommit(at: u64, size: u64) { unsafe { VirtualFree(at as *mut _, size as usize, MEM_DECOMMIT) }; }

/// A file of this size that has no content yet. Windows deletes it once nothing uses it, even if this program is killed.
fn empty_file(size: u64) -> Option<Handle> {
    const READ_WRITE_DELETE: u32 = 0xc001_0000;
    const NEW: u32 = 1;
    const TEMPORARY_AND_DELETED: u32 = 0x100 | 0x0400_0000;
    const SET_SPARSE: u32 = 0x900c4;
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let name = format!("rattle-win-{}-{}.tmp", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let name: Vec<u16> = std::env::temp_dir().join(name).as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let file = CreateFileW(name.as_ptr(), READ_WRITE_DELETE, 0, std::ptr::null(), NEW, TEMPORARY_AND_DELETED, 0);
        if file == INVALID { return None; }
        let mut done = 0;
        let is_sparse = DeviceIoControl(file, SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut done, std::ptr::null_mut()) != 0;
        let section = if is_sparse { CreateFileMappingW(file, std::ptr::null(), PAGE_READWRITE, (size >> 32) as u32, size as u32, std::ptr::null()) } else { 0 };
        CloseHandle(file);
        (section != 0).then_some(section)
    }
}

/// Puts such a file at an address that is kept for it.
fn fill(at: u64, size: u64) -> bool {
    let Some(section) = empty_file(size) else { return false };
    unsafe {
        let view = MapViewOfFile3(section, GetCurrentProcess(), at as *mut _, 0, size as usize, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, std::ptr::null(), 0);
        CloseHandle(section);
        !view.is_null()
    }
}

impl Arena {
    /// Memory that takes room only where it's written. None, if the folder for temporary files doesn't allow that.
    fn view(&mut self, size: u64) -> Option<u64> {
        let at = unsafe { VirtualAlloc2(GetCurrentProcess(), std::ptr::null_mut(), size as usize, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null(), 0) } as u64;
        if at == 0 { return None; }
        if !fill(at, size) {
            unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
            return None;
        }
        self.placed.insert(at, size);
        self.views.insert(at);
        self.add(at, size);
        self.taken -= size;
        Some(at)
    }

    /// The view that this address lies in, and its size.
    fn view_at(&self, at: u64) -> Option<(u64, u64)> {
        self.placed.range(..=at).next_back().map(|(&s, &n)| (s, n)).filter(|(s, n)| self.views.contains(s) && at < s + n)
    }

    /// Empties memory that stays in use.
    fn clear(&self, at: u64, size: u64) -> bool {
        match self.view_at(at) {
            None => { decommit(at, size); commit(at, size) }
            Some(whole) if whole == (at, size) => unsafe { UnmapViewOfFile2(GetCurrentProcess(), at as *const _, MEM_PRESERVE_PLACEHOLDER) != 0 && fill(at, size) },
            Some(_) => { unsafe { std::ptr::write_bytes(at as *mut u8, 0, size as usize) }; true }
        }
    }

    fn end(&self) -> u64 { self.start + SPACE }

    fn has_room(&self, size: u64) -> bool { self.taken + size <= *LIMIT }

    /// The first free byte at or after `at`, and where that gap ends.
    fn gap(&self, at: u64) -> (u64, u64) {
        let mut at = at;
        if let Some((&start, &size)) = self.used.range(..=at).next_back() { at = at.max(start + size); }
        loop {
            match self.used.range(at..).next() {
                Some((&start, &size)) if start == at => at = start + size,
                Some((&start, _)) => return (at, start.min(self.end())),
                None => return (at, self.end()),
            }
        }
    }

    fn find(&self, size: u64) -> Option<u64> {
        for from in [self.next, self.start] {
            let mut at = from;
            while at < self.end() {
                let (start, end) = self.gap(at);
                if end - start >= size { return Some(start); }
                at = end;
            }
        }
        None
    }

    /// New memory anywhere.
    fn take(&mut self, size: u64) -> Option<u64> {
        // The other half stays free for small pieces, which are never views.
        if self.may_view && size >= LARGE && self.taken + size > *LIMIT / 2 && let Some(at) = self.view(size) { return Some(at); }
        if !self.has_room(size) { return None; }
        let at = self.find(size)?;
        if !commit(at, size) { return None; }
        self.add(at, size);
        self.next = at + size;
        Some(at)
    }

    fn add(&mut self, at: u64, size: u64) {
        self.taken += size;
        let (mut at, mut size) = (at, size);
        if let Some((&start, &before)) = self.used.range(..at).next_back() && start + before == at {
            at = start;
            size += before;
        }
        if let Some(after) = self.used.remove(&(at + size)) { size += after; }
        self.used.insert(at, size);
    }

    /// Returns how much of this was in use.
    fn remove(&mut self, at: u64, size: u64) -> u64 {
        let (end, mut removed) = (at + size, 0);
        let hit: Vec<_> = self.used.range(..end).rev().take_while(|&(&s, &n)| s + n > at).map(|(&s, &n)| (s, n)).collect();
        for (start, length) in hit {
            self.used.remove(&start);
            removed += (start + length).min(end) - start.max(at);
            if start < at { self.used.insert(start, at - start); }
            if start + length > end { self.used.insert(end, start + length - end); }
        }
        removed
    }

    fn in_range(&self, at: u64, size: u64) -> bool { at >= self.start && at.checked_add(size).is_some_and(|end| end <= self.end()) }

    /// The reservations that a piece of memory lies in, and which part of each. Nothing, if some of it lies in none.
    fn parts(&self, at: u64, size: u64) -> Option<Vec<(u64, u64)>> {
        if at % PAGE != 0 { return None; }
        if self.in_range(at, size) { return Some(vec![(at, size)]); }
        let (mut from, end, mut out) = (at, at.checked_add(size)?, vec![]);
        while from < end {
            let (&start, &length) = self.placed.range(..=from).next_back()?;
            let to = end.min(start + length);
            if to <= from { return None; }
            out.push((from, to - from));
            from = to;
        }
        Some(out)
    }

    /// Gives memory back, and the reservations outside the range that nothing is left of.
    fn free(&mut self, parts: &[(u64, u64)]) {
        for &(at, size) in parts {
            let is_view = self.view_at(at).is_some();
            let removed = self.remove(at, size);
            // Views don't count as taken.
            if !is_view {
                decommit(at, size);
                self.taken -= removed;
            }
            if self.in_range(at, size) { continue; }
            let Some((&start, &length)) = self.placed.range(..=at).next_back() else { continue };
            let before = self.used.range(..=start).next_back().is_some_and(|(&s, &n)| s + n > start);
            if !before && self.used.range(start..start + length).next().is_none() {
                if is_view { unsafe { UnmapViewOfFile(start as *const _) }; } else { unsafe { VirtualFree(start as *mut _, 0, MEM_RELEASE) }; }
                self.placed.remove(&start);
                self.views.remove(&start);
            }
        }
    }

    fn file_at(&self, at: u64) -> Option<&FileView> { self.files.iter().find(|f| (f.at..f.at + f.size).contains(&at)) }

    /// Gives parts of files back that lie in here, if there are any.
    fn unmap_files(&mut self, at: u64, size: u64) -> bool {
        let end = at.saturating_add(size);
        let mut found = false;
        self.files.retain_mut(|file| {
            if at >= file.at + file.size || end <= file.at { return true; }
            found = true;
            file.left = file.left.iter().flat_map(|&(s, e)| [(s, e.min(at)), (s.max(end), e)]).filter(|(s, e)| s < e).collect();
            if file.left.is_empty() {
                unsafe {
                    if file.there != 0 { UnmapViewOfFile(file.base as *const _); }
                    if file.there < file.size { VirtualFree((file.at + file.there) as *mut _, 0, MEM_RELEASE); }
                }
                return false;
            }
            let (from, to) = (at.max(file.at), end.min(file.at + file.there));
            if from < to { unsafe { VirtualProtect(from as *mut _, (to - from) as usize, PAGE_NOACCESS, &mut 0) }; }
            true
        });
        found
    }

    fn is_used(&self, at: u64, size: u64) -> bool {
        self.used.range(..=at).next_back().is_some_and(|(&start, &length)| start + length >= at + size)
    }
}

/// The rights of Linux's `PROT_…` bits. Windows has no memory that can be written but not read.
fn rights(protection: u64) -> u32 {
    match (protection & 4 != 0, protection & 2 != 0, protection & 1 != 0) {
        (true, true, _) => PAGE_EXECUTE_READWRITE,
        (true, ..) => PAGE_EXECUTE_READ,
        (_, true, _) => PAGE_READWRITE,
        (_, _, true) => PAGE_READONLY,
        _ => PAGE_NOACCESS,
    }
}

/// `mprotect`, for memory from `map` and for the program itself.
pub fn protect(at: u64, size: u64, protection: u64) -> i64 {
    let Some(size) = pages(size) else { return if size == 0 { 0 } else { ENOMEM } };
    if at % PAGE != 0 { return EINVAL; }
    let arena = ARENA.lock().unwrap();
    if let Some(file) = arena.file_at(at) {
        let wanted = match rights(protection) { PAGE_READWRITE if file.is_private => PAGE_WRITECOPY, PAGE_READWRITE if !file.can_write() => return -13, other => other };
        if !file.left.iter().any(|&(start, end)| start <= at && at + size <= end) { return ENOMEM; }
        let there = (file.at + file.there).saturating_sub(at).min(size);
        return if there != 0 && unsafe { VirtualProtect(at as *mut _, there as usize, wanted, &mut 0) } == 0 { ENOMEM } else { 0 };
    }
    let parts = arena.parts(at, size);
    if parts.is_some() && !arena.is_used(at, size) { return ENOMEM; }
    for (at, size) in parts.unwrap_or(vec![(at, size)]) {
        let mut old = 0;
        if unsafe { VirtualProtect(at as *mut _, size as usize, rights(protection), &mut old) } == 0 { return ENOMEM; }
    }
    0
}

pub fn map(size: u64, protection: u64) -> i64 {
    let at = map_writable(size);
    if at > 0 && protection & 3 != 3 { protect(at as u64, size, protection); }
    at
}

fn map_writable(size: u64) -> i64 {
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    ARENA.lock().unwrap().take(size).map_or(ENOMEM, |at| at as i64)
}

/// `mmap` of a file. What others write to it shows up here too, and what this writes to a shared one reaches the file.
pub fn map_file(size: u64, protection: u64, flags: u64, number: u64, offset: u64) -> i64 {
    const SHARED: u64 = 1;
    const FIXED: u64 = 0x10;
    let is_private = flags & SHARED == 0;
    let (open, length) = match files::for_mapping(number, !is_private && protection & 2 != 0) { Ok(found) => found, Err(error) => return error };
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    if offset % PAGE != 0 || flags & 3 == 0 || flags & FIXED != 0 { return EINVAL; }
    // The program may map more than the file has, and then can't touch the rest. Linux shows what the file grows by.
    let there = ((length as u64).saturating_sub(offset).div_ceil(PAGE) * PAGE).min(size);
    // Windows wants to start at a whole step of the file.
    let before = if there == 0 { 0 } else { offset % STEP };
    let part = before + there;
    // The size mustn't pass the file's end. Windows fills the last page up by itself.
    let shown = if there == 0 { 0 } else { part.min(length as u64 - (offset - before)) };
    add_view(FileView { base: 0, at: before, size, there, left: vec![], is_private, open: Some(open), section: 0, offset: offset - before, shown }, protection)
}

/// Memory that stays the same for this program and for those that it starts with `fork`.
pub fn map_shared(size: u64, protection: u64) -> i64 {
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    if !ARENA.lock().unwrap().has_room(size) { return ENOMEM; }
    let section = unsafe { CreateFileMappingW(INVALID, std::ptr::null(), PAGE_READWRITE, (size >> 32) as u32, size as u32, std::ptr::null()) };
    if section == 0 { return ENOMEM; }
    add_view(FileView { base: 0, at: 0, size, there: size, left: vec![], is_private: false, open: None, section, offset: 0, shown: size }, protection)
}

/// `at` says at first how far into it the program's part begins.
fn add_view(mut file: FileView, protection: u64) -> i64 {
    let Some(base) = show(0, &file) else { return ENOMEM };
    let (at, size) = (base + file.at, file.size);
    if !file.is_private { ANY_SHARED.store(true, Ordering::Relaxed); }
    (file.base, file.at, file.left) = (base, at, vec![(at, at + size)]);
    ARENA.lock().unwrap().files.push(file);
    if protection & 3 != 3 || protection & 4 != 0 { protect(at, size, protection); }
    at as i64
}

/// Puts a part of a file into memory, at this address or anywhere. Returns where it starts.
fn show(wanted: u64, file: &FileView) -> Option<u64> {
    let before = if wanted == 0 { file.at } else { file.at - wanted };
    let (all, part, kind, process) = (before + file.size, before + file.there, file.kind(), unsafe { GetCurrentProcess() });
    unsafe {
        let base = VirtualAlloc2(process, wanted as *mut _, all as usize, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null(), 0);
        if base.is_null() { return None; }
        if file.there != 0 {
            if part < all { VirtualFree(base, part as usize, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER); }
            let own = match &file.open { Some(open) => CreateFileMappingW(files::handle_of(open), std::ptr::null(), kind, 0, 0, std::ptr::null()), None => 0 };
            let section = if own != 0 { own } else { file.section };
            let view = if section == 0 { std::ptr::null_mut() } else { MapViewOfFile3(section, process, base, file.offset, file.shown as usize, MEM_REPLACE_PLACEHOLDER, kind, std::ptr::null(), 0) };
            if own != 0 { CloseHandle(own); }
            if view.is_null() {
                VirtualFree(base, 0, MEM_RELEASE);
                if part < all { VirtualFree(base.byte_add(part as usize), 0, MEM_RELEASE); }
                return None;
            }
        }
        Some(base as u64)
    }
}

/// `msync`.
pub fn sync(at: u64, size: u64) -> i64 {
    if at % PAGE != 0 { return EINVAL; }
    let arena = ARENA.lock().unwrap();
    if arena.file_at(at).is_some() { unsafe { FlushViewOfFile(at as *const _, size as usize) }; return 0; }
    if arena.parts(at, size).is_some_and(|_| arena.is_used(at, size)) { 0 } else { ENOMEM }
}

/// `MAP_FIXED`: new memory in place of what the program has there.
pub fn map_over(at: u64, size: u64, protection: u64) -> i64 {
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    let mut arena = ARENA.lock().unwrap();
    if at % PAGE != 0 { return EINVAL; }
    if !arena.in_range(at, size) { return ENOMEM; }
    arena.free(&[(at, size)]);
    if !arena.has_room(size) || !commit(at, size) { return ENOMEM; }
    arena.add(at, size);
    drop(arena);
    if protection & 3 != 3 { protect(at, size, protection); }
    at as i64
}

/// `MAP_FIXED_NOREPLACE`: memory at this address, or none. Rattle's proof checker grows its tables like this when memory
/// is short. Without it, it takes as much at once as they could ever need.
pub fn map_at(at: u64, size: u64, protection: u64) -> i64 {
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    if at % PAGE != 0 { return EINVAL; }
    let mut arena = ARENA.lock().unwrap();
    // Windows can't reserve this, and a program has to be ready for an address that is taken.
    if at % STEP != 0 || size % STEP != 0 || at.checked_add(size).is_none() { return EEXIST; }
    if !arena.has_room(size) { return ENOMEM; }
    if unsafe { VirtualAlloc(at as *mut _, size as usize, MEM_RESERVE, PAGE_READWRITE) }.is_null() { return EEXIST; }
    if !commit(at, size) {
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
        return ENOMEM;
    }
    arena.placed.insert(at, size);
    arena.add(at, size);
    drop(arena);
    if protection & 3 != 3 { protect(at, size, protection); }
    at as i64
}

pub fn unmap(at: u64, size: u64) -> i64 {
    let Some(size) = pages(size) else { return EINVAL };
    let mut arena = ARENA.lock().unwrap();
    if arena.unmap_files(at, size) { return 0; }
    let Some(parts) = arena.parts(at, size) else { return EINVAL };
    arena.free(&parts);
    0
}

pub fn remap(at: u64, old: u64, new: u64, may_move: bool) -> i64 {
    let (Some(old), Some(new)) = (pages(old), pages(new)) else { return EINVAL };
    let mut arena = ARENA.lock().unwrap();
    let Some(parts) = arena.parts(at, old) else { return EINVAL };
    if !arena.is_used(at, old) { return -14; }
    if new <= old {
        if new < old {
            let rest = arena.parts(at + new, old - new).unwrap_or_default();
            arena.free(&rest);
        }
        return at as i64;
    }
    if arena.in_range(at, old) && arena.has_room(new - old) {
        let (start, end) = arena.gap(at + old);
        if start == at + old && end - start >= new - old && commit(start, new - old) {
            arena.add(start, new - old);
            return at as i64;
        }
    }
    if !may_move { return ENOMEM; }
    let Some(to) = arena.take(new) else { return ENOMEM };
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, to as *mut u8, old as usize) };
    arena.free(&parts);
    to as i64
}

pub fn advise(at: u64, size: u64, advice: u64) -> i64 {
    const DONTNEED: u64 = 4;
    if advice != DONTNEED { return 0; }
    let Some(size) = pages(size) else { return 0 };
    let arena = ARENA.lock().unwrap();
    if arena.file_at(at).is_some() { return 0; }
    let Some(parts) = arena.parts(at, size) else { return EINVAL };
    if !arena.is_used(at, size) { return ENOMEM; }
    for (at, size) in parts {
        if !arena.clear(at, size) { return ENOMEM; }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both tests count all memory.
    static ALONE: Mutex<()> = Mutex::new(());

    #[test]
    fn reservations_count_and_are_limited() {
        let _alone = ALONE.lock().unwrap();
        let before = taken();
        let at = map(10 * PAGE, 3);
        assert!(at > 0 && taken() == before + 10 * PAGE);
        // Freeing the middle leaves the two ends.
        assert_eq!(unmap(at as u64 + 2 * PAGE, 3 * PAGE), 0);
        assert_eq!(taken(), before + 7 * PAGE);
        assert_eq!(unmap(at as u64, 10 * PAGE), 0);
        assert_eq!(taken(), before);
        assert_eq!(map(*LIMIT + PAGE, 3), ENOMEM);
        assert_eq!(taken(), before);
    }

    #[test]
    fn large_memory_takes_room_only_where_it_is_written() {
        let _alone = ALONE.lock().unwrap();
        let (before, size) = (taken(), (*LIMIT / 2).max(LARGE) / STEP * STEP + STEP);
        ARENA.lock().unwrap().may_view = true;
        let all: Vec<u64> = (0..8).map(|_| map(size, 3) as u64).collect();
        assert!(all.iter().all(|&at| (at as i64) > 0) && taken() == before);
        let words = |at: u64| [0, size / 2, size - 8].map(|n| (at + n) as *mut u64);
        for &at in &all {
            for word in words(at) { unsafe { assert_eq!(word.read(), 0); word.write(at); assert_eq!(word.read(), at); } }
        }
        // Emptying a part keeps the rest, and emptying all of it keeps the address.
        assert_eq!(advise(all[0] + size / 2, PAGE, 4), 0);
        assert_eq!(words(all[0]).map(|w| unsafe { w.read() }), [all[0], 0, all[0]]);
        assert_eq!(advise(all[0], size, 4), 0);
        assert_eq!(words(all[0]).map(|w| unsafe { w.read() }), [0; 3]);
        assert_eq!(words(all[1]).map(|w| unsafe { w.read() }), [all[1]; 3]);
        // It can be protected and freed in parts.
        assert_eq!(protect(all[1], PAGE, 1), 0);
        assert_eq!(unmap(all[1], size / 2), 0);
        assert_eq!(unsafe { words(all[1])[2].read() }, all[1]);
        for &at in &all { assert_eq!(unmap(at, size), 0); }
        // Parts can get their rights one by one, as in a reservation that a program fills later.
        let at = map(size, 0) as u64;
        assert_eq!(protect(at + PAGE, PAGE, 3), 0);
        unsafe { ((at + PAGE) as *mut u64).write(5) };
        assert_eq!(unmap(at, size), 0);
        let mut arena = ARENA.lock().unwrap();
        arena.may_view = false;
        assert!(arena.views.is_empty() && all.iter().all(|&at| arena.view_at(at).is_none()) && arena.taken == before);
    }

    #[test]
    fn memory_grows_at_an_address_of_the_programs_choice() {
        let _alone = ALONE.lock().unwrap();
        let before = taken();
        // Some of these addresses may be taken, as on Linux.
        let (at, size) = ((0u64..64).map(|k| (1 << 45) + (k << 35)).find(|&at| map_at(at, 4 * STEP, 3) == at as i64).unwrap(), 4 * STEP);
        assert_eq!(map_at(at, size, 3), EEXIST);
        assert_eq!(map_at(at + size, size, 3), (at + size) as i64);
        assert_eq!(map_at(at + 2 * size + PAGE, size, 3), EEXIST);
        assert_eq!(taken(), before + 2 * size);
        // What lies in two reservations can be used, emptied, protected and freed like one.
        let middle = (at + size - 8) as *mut [u64; 2];
        unsafe { middle.write_unaligned([1, 2]) };
        assert_eq!(advise(at + size - PAGE, 2 * PAGE, 4), 0);
        assert_eq!(unsafe { middle.read_unaligned() }, [0, 0]);
        assert_eq!(protect(at + size - PAGE, 2 * PAGE, 1), 0);
        assert_eq!(protect(at + size - PAGE, 2 * PAGE, 3), 0);
        unsafe { middle.write_unaligned([3, 4]) };
        let moved = remap(at, 2 * size, 3 * size, true);
        assert!(moved > 0 && moved as u64 != at);
        assert_eq!(unsafe { ((moved as u64 + size - 8) as *const [u64; 2]).read_unaligned() }, [3, 4]);
        assert_eq!(unmap(moved as u64, 3 * size), 0);
        assert_eq!(taken(), before);
        // Everything was given back, so the address is free again.
        assert_eq!(map_at(at, size, 3), at as i64);
        assert_eq!(unmap(at, PAGE), 0);
        assert_eq!(map_at(at, size, 3), EEXIST);
        assert_eq!(unmap(at + PAGE, size - PAGE), 0);
        assert_eq!(taken(), before);
    }
}
