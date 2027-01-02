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
use crate::{image, rules, win::*};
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

/// Huge pieces and libraries start at these places of the range, and everything else at its start. A library needs free
/// room near it for what its code is rewritten to.
const HUGE: u64 = 1 << 30;
const FOR_HUGE: u64 = 1 << 40;
const FOR_LIBRARIES: u64 = 1 << 41;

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

/// The start and the end of all that the program got.
pub fn in_use() -> Vec<(u64, u64)> { ARENA.lock().unwrap().used.clone() }

/// `used` has the start and end of every piece of memory in use, in order. `placed` has the reservations outside the range
/// by where they start.
/// `views` says which of those are views of files. They don't count as `taken`.
///
/// What is `asleep` is in use, and nothing can be read or written there yet. Many programs reserve more like that than the
/// computer has, so it doesn't count as `taken` either, and Windows only keeps the addresses.
struct Arena { start: u64, taken: u64, used: Vec<(u64, u64)>, asleep: Vec<(u64, u64)>, placed: BTreeMap<u64, u64>, views: BTreeSet<u64>, may_view: bool, files: Vec<FileView> }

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
    Mutex::new(Arena { start, taken: 0, used: vec![], asleep: vec![], placed: BTreeMap::new(), views: BTreeSet::new(), may_view: std::env::var_os(MAY_VIEW).is_some(), files: vec![] })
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
pub struct Given { start: u64, taken: u64, used: Vec<(u64, u64)>, asleep: Vec<(u64, u64)>, placed: BTreeMap<u64, u64>, files: Vec<GivenView> }
pass!(Given { start, taken, used, asleep, placed, files });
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
    Ok(Given { start: arena.start, taken: arena.taken, used: arena.used.clone(), asleep: arena.asleep.clone(), placed: arena.placed.clone(), files: all })
}

pub fn receive(given: Given, opens: &[Open], from: Handle) -> bool {
    let Given { start, taken, used, asleep, placed, files: views } = given;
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
    *RECEIVED.lock().unwrap() = Some(Arena { start, taken, used, asleep, placed, views: BTreeSet::new(), may_view: false, files });
    true
}

static ANY_SHARED: AtomicBool = AtomicBool::new(false);

/// Whether other processes can see what a program writes there.
pub fn is_shared(at: u64) -> bool { ANY_SHARED.load(Ordering::Relaxed) && ARENA.lock().unwrap().file_at(at).is_some_and(|f| !f.is_private) }

fn pages(size: u64) -> Option<u64> { rules::whole_pages(size).filter(|&s| s != 0 && s <= SPACE) }

pub fn commit(at: u64, size: u64) -> bool { commit_as(at, size, PAGE_READWRITE) }

fn commit_as(at: u64, size: u64, rights: u32) -> bool { !unsafe { VirtualAlloc(at as *mut _, size as usize, MEM_COMMIT, rights) }.is_null() }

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

    /// The piece of memory in use that has this byte.
    fn part_at(&self, at: u64) -> Option<(u64, u64)> {
        let after = self.used.partition_point(|part| part.0 <= at);
        self.used[..after].last().copied().filter(|part| at < part.1)
    }

    /// Rattle has proved that nothing there is in use.
    ///
    /// Everything goes into the first gap, as some allocators walk over all that lies between their pieces. What is so
    /// large that it would drive the others apart has a part of the range for itself.
    fn find(&self, size: u64, wanted: u64) -> Option<u64> {
        if wanted != 0 && wanted % PAGE == 0 && self.in_range(wanted, size) && rules::is_free(&self.used, (wanted, wanted + size)) { return Some(wanted); }
        self.find_from(if size < HUGE { 0 } else { FOR_HUGE }, size)
    }

    /// Programs that need a large piece at an even address ask for it again and again until they get one. So each starts
    /// at one, as it does on newer Linuxes.
    fn find_from(&self, part: u64, size: u64) -> Option<u64> {
        let even = match size { 0..0x10_0000 => PAGE, 0x10_0000..0x20_0000 => 0x10_0000, _ => 0x20_0000 };
        [part, 0].into_iter().find_map(|part| {
            let mut from = self.start + part;
            loop {
                let at = rules::place(&self.used, from, size, self.end())?;
                from = at.next_multiple_of(even);
                if from == at || self.in_range(from, size) && rules::is_free(&self.used, (from, from + size)) { return Some(from); }
            }
        })
    }

    /// New memory, at the wanted place if it's free.
    fn take(&mut self, size: u64, wanted: u64) -> Option<u64> { self.take_at(size, |arena| arena.find(size, wanted)) }

    fn take_at(&mut self, size: u64, find: impl FnOnce(&Arena) -> Option<u64>) -> Option<u64> {
        // The other half stays free for small pieces, which are never views.
        if self.may_view && size >= LARGE && self.taken + size > *LIMIT / 2 && let Some(at) = self.view(size) { return Some(at); }
        if !self.has_room(size) { return None; }
        let at = find(self)?;
        if !commit(at, size) { return None; }
        self.add(at, size);
        Some(at)
    }

    fn add(&mut self, at: u64, size: u64) {
        self.taken += size;
        self.used = rules::added(&self.used, (at, at + size));
    }

    /// Keeps addresses, and nothing else.
    fn add_asleep(&mut self, at: u64, size: u64) {
        self.used = rules::added(&self.used, (at, at + size));
        self.asleep = rules::added(&self.asleep, (at, at + size));
    }

    /// Returns how much of this was in use and awake.
    fn remove(&mut self, at: u64, size: u64) -> u64 {
        let bytes = |parts: &[(u64, u64)]| parts.iter().map(|part| part.1 - part.0).sum::<u64>();
        let lose = |list: &mut Vec<(u64, u64)>| {
            let before = std::mem::take(list);
            *list = rules::removed(&before, (at, at + size));
            bytes(&before) - bytes(list)
        };
        lose(&mut self.used) - lose(&mut self.asleep)
    }

    /// Where a piece of memory sleeps, and where it doesn't.
    fn sleeping(&self, at: u64, size: u64) -> [Vec<(u64, u64)>; 2] {
        let asleep: Vec<(u64, u64)> = self.asleep.iter().map(|part| (part.0.max(at), part.1.min(at + size))).filter(|part| part.0 < part.1).collect();
        let awake = asleep.iter().fold(vec![(at, at + size)], |left, &part| rules::removed(&left, part));
        [asleep, awake]
    }

    /// Gives memory in use these rights, which wakes it up if there are any.
    fn set_rights(&mut self, at: u64, size: u64, rights: u32) -> bool {
        let [asleep, awake] = self.sleeping(at, size);
        if rights != PAGE_NOACCESS && !asleep.is_empty() {
            let more = asleep.iter().map(|part| part.1 - part.0).sum();
            if !self.has_room(more) || !asleep.iter().all(|&(start, end)| commit_as(start, end - start, rights)) { return false; }
            self.asleep = rules::removed(&self.asleep, (at, at + size));
            self.taken += more;
        }
        awake.iter().all(|&(start, end)| unsafe { VirtualProtect(start as *mut _, (end - start) as usize, rights, &mut 0) } != 0)
    }

    /// New memory where something else may have been. Its addresses stay kept for the program.
    fn renew(&mut self, parts: &[(u64, u64)], rights: u32) -> bool {
        for &(at, size) in parts {
            self.forget_code(at, size);
            decommit(at, size);
            self.taken -= self.remove(at, size);
        }
        parts.iter().all(|&(at, size)| {
            if rights == PAGE_NOACCESS { self.add_asleep(at, size); return true; }
            let is_done = self.has_room(size) && commit_as(at, size, rights);
            if is_done { self.add(at, size); }
            is_done
        })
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

    /// Forgets what was known about code there, and frees what belonged to it.
    fn forget_code(&mut self, at: u64, size: u64) {
        for (start, end) in image::forget(at, at + size) {
            decommit(start, end - start);
            self.taken -= self.remove(start, end - start);
        }
    }

    /// Gives memory back, and the reservations outside the range that nothing is left of.
    fn free(&mut self, parts: &[(u64, u64)]) {
        for &(at, size) in parts { self.forget_code(at, size); }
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
            if rules::is_free(&self.used, (start, start + length)) {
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
            file.left = rules::removed(&file.left, (at, end));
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
        self.part_at(at).is_some_and(|(_, end)| at + size <= end)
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
    let mut arena = ARENA.lock().unwrap();
    if let Some(file) = arena.file_at(at) {
        let wanted = match rights(protection) { PAGE_READWRITE if file.is_private => PAGE_WRITECOPY, PAGE_READWRITE if !file.can_write() => return -13, other => other };
        if !file.left.iter().any(|&(start, end)| start <= at && at + size <= end) { return ENOMEM; }
        let there = (file.at + file.there).saturating_sub(at).min(size);
        return if there != 0 && unsafe { VirtualProtect(at as *mut _, there as usize, wanted, &mut 0) } == 0 { ENOMEM } else { 0 };
    }
    let parts = arena.parts(at, size);
    if parts.is_some() && !arena.is_used(at, size) { return ENOMEM; }
    let is_done = parts.unwrap_or(vec![(at, size)]).into_iter().all(|(at, size)| arena.set_rights(at, size, rights(protection)));
    if is_done { 0 } else { ENOMEM }
}

pub fn map(wanted: u64, size: u64, protection: u64) -> i64 {
    // CUDA needs addresses that a card can use as well. It only asks for them, and gives up if it gets others.
    if protection == 0 && size >= HUGE && wanted != 0 && !ARENA.lock().unwrap().in_range(wanted, size) && let at @ 1.. = map_at(wanted, size, 0) { return at; }
    if protection == 0 && let Some(size) = pages(size) {
        let mut arena = ARENA.lock().unwrap();
        let Some(at) = arena.find(size, wanted) else { return ENOMEM };
        arena.add_asleep(at, size);
        return at as i64;
    }
    let at = map_writable(wanted, size);
    if at > 0 && protection & 7 != 3 { protect(at as u64, size, protection); }
    at
}

fn map_writable(wanted: u64, size: u64) -> i64 {
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    ARENA.lock().unwrap().take(size, wanted).map_or(ENOMEM, |at| at as i64)
}

/// `mmap` of a file. What others write to it shows up here too, and what this writes to a shared one reaches the file.
pub fn map_file(at: u64, size: u64, protection: u64, flags: u64, number: u64, offset: u64) -> i64 {
    const SHARED: u64 = 1;
    const FIXED: u64 = 0x10;
    let is_private = flags & SHARED == 0;
    let (open, length) = match files::for_mapping(number, !is_private && protection & 2 != 0) { Ok(found) => found, Err(error) => return error };
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    if offset % PAGE != 0 || flags & 3 == 0 { return EINVAL; }
    // What goes over other memory, or what may be a library, is a copy that can be changed.
    if is_private && let Some(whole) = Whole::of(&open, length as u64) && (flags & FIXED != 0 || whole.starts_with(b"\x7fELF") || protection & 4 != 0) {
        return map_copy((flags & FIXED != 0).then_some(at), size, protection, &whole, offset, &open);
    }
    if flags & FIXED != 0 { return ENOMEM; }
    // The program may map more than the file has, and then can't touch the rest. Linux shows what the file grows by.
    let there = ((length as u64).saturating_sub(offset).div_ceil(PAGE) * PAGE).min(size);
    // Windows wants to start at a whole step of the file.
    let before = if there == 0 { 0 } else { offset % STEP };
    let part = before + there;
    // The size mustn't pass the file's end. Windows fills the last page up by itself.
    let shown = if there == 0 { 0 } else { part.min(length as u64 - (offset - before)) };
    add_view(FileView { base: 0, at: before, size, there, left: vec![], is_private, open: Some(open), section: 0, offset: offset - before, shown }, protection)
}

/// All of a file, to read from.
struct Whole { at: *const u8, size: usize }

impl Whole {
    fn of(open: &Open, size: u64) -> Option<Whole> {
        const MAY_READ: u32 = 4;
        if size == 0 { return Some(Whole { at: std::ptr::NonNull::dangling().as_ptr(), size: 0 }); }
        unsafe {
            let section = CreateFileMappingW(files::handle_of(open), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
            let at = if section == 0 { std::ptr::null_mut() } else { MapViewOfFile(section, MAY_READ, 0, 0, 0) };
            if section != 0 { CloseHandle(section); }
            (!at.is_null()).then_some(Whole { at: at.cast(), size: size as usize })
        }
    }
}

impl std::ops::Deref for Whole { type Target = [u8]; fn deref(&self) -> &[u8] { unsafe { std::slice::from_raw_parts(self.at, self.size) } } }
impl Drop for Whole { fn drop(&mut self) { if self.size != 0 { unsafe { UnmapViewOfFile(self.at.cast()) }; } } }

/// Copies a part of a file into memory, over what is at `at` or anywhere. `ld.so` puts libraries together from such
/// parts. If it's code, it is rewritten before it can run.
fn map_copy(at: Option<u64>, size: u64, protection: u64, file: &[u8], offset: u64, open: &Open) -> i64 {
    let to = {
        let mut arena = ARENA.lock().unwrap();
        match at {
            Some(at) if at % PAGE != 0 => return EINVAL,
            Some(at) => {
                let Some(parts) = arena.parts(at, size).filter(|parts| !parts.iter().any(|p| arena.view_at(p.0).is_some())) else { return ENOMEM };
                if arena.is_used(at, size) && arena.sleeping(at, size)[0].is_empty() {
                    for (at, size) in parts {
                        arena.forget_code(at, size);
                        if !arena.set_rights(at, size, PAGE_READWRITE) { return ENOMEM; }
                    }
                } else if !arena.renew(&parts, PAGE_READWRITE) { return ENOMEM; }
                at
            }
            None => match arena.take_at(size, |arena| arena.find_from(FOR_LIBRARIES, size)) { Some(at) => at, None => return ENOMEM },
        }
    };
    let from = file.get(usize::try_from(offset).unwrap_or(usize::MAX)..).unwrap_or_default();
    let from = &from[..from.len().min(size as usize)];
    unsafe {
        std::ptr::copy_nonoverlapping(from.as_ptr(), to as *mut u8, from.len());
        if at.is_some() { std::ptr::write_bytes((to as *mut u8).add(from.len()), 0, size as usize - from.len()); }
    }
    if protection & 4 != 0 && file.starts_with(b"\x7fELF") {
        let name = files::name_of(open);
        if let Err(problem) = image::rewrite_mapped(file, &name, to, size, offset) {
            eprintln!("rattle-win: {name} can't be used: {problem}");
            return ENOMEM;
        }
    }
    if protection & 7 != 3 { protect(to, size, protection); }
    to as i64
}

/// New memory that a jump from this code can reach.
pub fn beside(at: u64, size: u64, wanted: u64) -> Option<u64> {
    const REACH: u64 = (1 << 31) - (1 << 20);
    let mut arena = ARENA.lock().unwrap();
    let (low, high) = ((at + size).saturating_sub(REACH).max(arena.start), (at + REACH).min(arena.end()));
    let to = [at + size, low].into_iter().find_map(|from| rules::place(&arena.used, from, wanted, high))?;
    if !arena.has_room(wanted) || !commit(to, wanted) { return None; }
    arena.add(to, wanted);
    Some(to)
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
    if protection & 7 != 3 { protect(at, size, protection); }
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

/// Whether the program has a part of this file in memory where it may write to it.
pub fn may_be_written(open: &Open) -> bool {
    ARENA.lock().unwrap().files.iter().any(|file| !file.is_private && file.can_write() && file.open.as_ref().is_some_and(|other| files::is_same(open, other)))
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
    let Some(parts) = arena.parts(at, size) else {
        drop(arena);
        return match map_at(at, size, protection) { EEXIST => ENOMEM, done => done };
    };
    if parts.iter().any(|p| arena.view_at(p.0).is_some()) { return ENOMEM; }
    if arena.renew(&parts, rights(protection)) { at as i64 } else { ENOMEM }
}

/// `MAP_FIXED_NOREPLACE`: memory at this address, or none. Rattle's proof checker grows its tables like this when memory
/// is short. Without it, it takes as much at once as they could ever need.
pub fn map_at(at: u64, size: u64, protection: u64) -> i64 {
    let Some(size) = pages(size) else { return if size == 0 { EINVAL } else { ENOMEM } };
    if at % PAGE != 0 { return EINVAL; }
    let mut arena = ARENA.lock().unwrap();
    // Windows can't reserve this, and a program has to be ready for an address that is taken.
    if at % STEP != 0 || size % STEP != 0 || at.checked_add(size).is_none() { return EEXIST; }
    if protection != 0 && !arena.has_room(size) { return ENOMEM; }
    if unsafe { VirtualAlloc(at as *mut _, size as usize, MEM_RESERVE, PAGE_READWRITE) }.is_null() { return EEXIST; }
    arena.placed.insert(at, size);
    if !arena.renew(&[(at, size)], rights(protection)) {
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
        arena.placed.remove(&at);
        return ENOMEM;
    }
    at as i64
}

pub fn unmap(at: u64, size: u64) -> i64 {
    let Some(size) = pages(size) else { return EINVAL };
    if crate::image::holds(at, at + size, crate::graphics::is_called_late) { return 0; }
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
    if !arena.sleeping(at, old)[0].is_empty() { return ENOMEM; }
    if arena.in_range(at, old) && arena.has_room(new - old) {
        let (start, more) = (at + old, new - old);
        if arena.in_range(start, more) && rules::is_free(&arena.used, (start, start + more)) && commit(start, more) {
            arena.add(start, more);
            return at as i64;
        }
    }
    if !may_move { return ENOMEM; }
    let Some(to) = arena.take(new, 0) else { return ENOMEM };
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, to as *mut u8, old as usize) };
    arena.free(&parts);
    to as i64
}

/// `mincore`: programs ask it whether an address is good at all. Windows doesn't tell which memory is on the disk.
pub fn is_there(at: u64, size: u64, to: u64) -> i64 {
    if at % PAGE != 0 { return EINVAL; }
    let Some(size) = pages(size) else { return if size == 0 { 0 } else { ENOMEM } };
    let Some(end) = at.checked_add(size) else { return ENOMEM };
    let mut next = at;
    while next < end {
        let mut info = MemoryInfo::default();
        if unsafe { VirtualQuery(next as *const _, &mut info, size_of::<MemoryInfo>()) } == 0 || info.state == MEM_FREE { return ENOMEM; }
        let to = (info.at + info.size).min(end);
        // What is only reserved is free as far as the program knows, unless it took it without any rights.
        if info.state == MEM_RESERVE {
            let arena = ARENA.lock().unwrap();
            let Some(parts) = arena.parts(next, to - next) else { return ENOMEM };
            if !parts.into_iter().all(|(at, size)| arena.is_used(at, size)) { return ENOMEM; }
        }
        next = to;
    }
    unsafe { std::ptr::write_bytes(to as *mut u8, 1, (size / PAGE) as usize) };
    0
}

pub fn advise(at: u64, size: u64, advice: u64) -> i64 {
    const DONTNEED: u64 = 4;
    if advice != DONTNEED { return 0; }
    let Some(size) = pages(size) else { return 0 };
    let arena = ARENA.lock().unwrap();
    if arena.file_at(at).is_some() { return 0; }
    let Some(parts) = arena.parts(at, size) else { return EINVAL };
    if !arena.is_used(at, size) { return ENOMEM; }
    for (at, end) in parts.into_iter().flat_map(|(at, size)| arena.sleeping(at, size)[1].clone()) {
        let size = end - at;
        // The contents go, and the rights stay. Compilers inside of programs count on that.
        let (mut rights, mut next) = (vec![], at);
        while next < at + size {
            let mut info = MemoryInfo::default();
            if unsafe { VirtualQuery(next as *const _, &mut info, size_of::<MemoryInfo>()) } == 0 { break; }
            let end = (info.at + info.size).min(at + size);
            if info.state == MEM_COMMIT && info.rights != PAGE_READWRITE { rights.push((next, end - next, info.rights)); }
            next = end;
        }
        if !arena.clear(at, size) { return ENOMEM; }
        for (at, size, rights) in rights { unsafe { VirtualProtect(at as *mut _, size as usize, rights, &mut 0) }; }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both tests count all memory.
    static ALONE: Mutex<()> = Mutex::new(());

    #[test]
    fn large_pieces_start_at_even_addresses_and_wishes_are_granted() {
        let _alone = ALONE.lock().unwrap();
        for (size, even) in [(0x10_0000, 0x10_0000), (0x1f_f000, 0x10_0000), (0x20_0000, 0x20_0000), (0x70_1000, 0x20_0000)] {
            let (small, large) = (map(0, PAGE, 3) as u64, map(0, size, 3) as u64);
            assert_eq!(large % even, 0);
            // Right behind it there is room, and then there isn't any more.
            let behind = map(large + size, 3 * PAGE, 3) as u64;
            assert_eq!(behind, large + size);
            let other = map(large + size, 3 * PAGE, 3) as u64;
            assert!(other != behind);
            for (at, size) in [(small, PAGE), (large, size), (behind, 3 * PAGE), (other, 3 * PAGE)] { assert_eq!(unmap(at, size), 0); }
        }
    }

    #[test]
    fn what_sleeps_costs_nothing_until_it_gets_rights() {
        let _alone = ALONE.lock().unwrap();
        let (before, huge) = (taken(), 1 << 40);
        let at = map(0, huge, 0) as u64;
        assert!(at as i64 > 0 && taken() == before);
        // Some of it wakes up, in two ways, and the rest still sleeps.
        assert_eq!(protect(at + 16 * PAGE, 4 * PAGE, 3), 0);
        assert_eq!(map_over(at + 20 * PAGE, 2 * PAGE, 3) as u64, at + 20 * PAGE);
        unsafe { ((at + 19 * PAGE) as *mut u64).write(7) };
        assert_eq!(taken(), before + 6 * PAGE);
        // Its content stays when it loses its rights for a while, and goes when it's mapped anew.
        assert_eq!((protect(at, 64 * PAGE, 0), protect(at + 19 * PAGE, PAGE, 1)), (0, 0));
        assert_eq!(unsafe { ((at + 19 * PAGE) as *const u64).read() }, 7);
        assert_eq!(map_over(at + 19 * PAGE, PAGE, 0) as u64, at + 19 * PAGE);
        assert_eq!(taken(), before + 5 * PAGE);
        assert_eq!((unmap(at, huge), taken()), (0, before));
    }

    #[test]
    fn memory_at_a_chosen_address_can_be_replaced_in_parts() {
        let _alone = ALONE.lock().unwrap();
        let (before, size) = (taken(), 64 * STEP);
        let Some(at) = (1..100).map(|n| n << 32).find(|&at| map_at(at, size, 0) as u64 == at) else { panic!("no address is free") };
        assert_eq!(map_over(at + STEP, 2 * STEP, 3) as u64, at + STEP);
        unsafe { ((at + STEP) as *mut u64).write(7) };
        assert_eq!(map_over(at, size, 0) as u64, at);
        assert_eq!(taken(), before);
        assert_eq!(map_over(at + STEP, PAGE, 3) as u64, at + STEP);
        assert_eq!(unsafe { ((at + STEP) as *const u64).read() }, 0);
        assert_eq!((unmap(at, size), taken()), (0, before));
        assert_eq!(protect(at, PAGE, 1), ENOMEM);
    }

    #[test]
    fn reservations_count_and_are_limited() {
        let _alone = ALONE.lock().unwrap();
        let before = taken();
        let at = map(0, 10 * PAGE, 3);
        assert!(at > 0 && taken() == before + 10 * PAGE);
        // Freeing the middle leaves the two ends.
        assert_eq!(unmap(at as u64 + 2 * PAGE, 3 * PAGE), 0);
        assert_eq!(taken(), before + 7 * PAGE);
        assert_eq!(unmap(at as u64, 10 * PAGE), 0);
        assert_eq!(taken(), before);
        assert_eq!(map(0, *LIMIT + PAGE, 3), ENOMEM);
        assert_eq!(taken(), before);
    }

    #[test]
    fn large_memory_takes_room_only_where_it_is_written() {
        let _alone = ALONE.lock().unwrap();
        let (before, size) = (taken(), (*LIMIT / 2).max(LARGE) / STEP * STEP + STEP);
        ARENA.lock().unwrap().may_view = true;
        let all: Vec<u64> = (0..8).map(|_| map(0, size, 3) as u64).collect();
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
        let at = map(0, size, 0) as u64;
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
