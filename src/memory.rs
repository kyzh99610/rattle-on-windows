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

use crate::win::*;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

const PAGE: u64 = 4096;
const SPACE: u64 = 1 << 42;
const ENOMEM: i64 = -12;
const EEXIST: i64 = -17;
const EINVAL: i64 = -22;
/// Where Windows lets a reservation begin.
const STEP: u64 = 1 << 16;

/// Half of what Windows could still promise when the program started, or as many GB as RATTLE_WIN_MEMORY says.
pub static LIMIT: LazyLock<u64> = LazyLock::new(|| {
    if let Some(wanted) = std::env::var("RATTLE_WIN_MEMORY").ok().and_then(|m| m.parse::<u64>().ok()) { return wanted.min(4096) << 30; }
    let mut status = MemoryStatus { length: size_of::<MemoryStatus>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut status) };
    status.free_promises / 2 & !(PAGE - 1)
});

pub fn taken() -> u64 { ARENA.lock().unwrap().taken }

/// `used` has every piece of memory in use, and `placed` the reservations outside the range, both by where they start.
struct Arena { start: u64, next: u64, taken: u64, used: BTreeMap<u64, u64>, placed: BTreeMap<u64, u64> }

static ARENA: LazyLock<Mutex<Arena>> = LazyLock::new(|| {
    let start = unsafe { VirtualAlloc(std::ptr::null_mut(), SPACE as usize, MEM_RESERVE, PAGE_READWRITE) } as u64;
    assert!(start != 0, "Windows refused the address space");
    Mutex::new(Arena { start, next: start, taken: 0, used: BTreeMap::new(), placed: BTreeMap::new() })
});

fn pages(size: u64) -> Option<u64> { Some(size.checked_add(PAGE - 1)? & !(PAGE - 1)).filter(|&s| s != 0 && s <= SPACE) }

fn commit(at: u64, size: u64) -> bool {
    !unsafe { VirtualAlloc(at as *mut _, size as usize, MEM_COMMIT, PAGE_READWRITE) }.is_null()
}

fn decommit(at: u64, size: u64) { unsafe { VirtualFree(at as *mut _, size as usize, MEM_DECOMMIT) }; }

impl Arena {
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

    fn remove(&mut self, at: u64, size: u64) {
        let end = at + size;
        let hit: Vec<_> = self.used.range(..end).rev().take_while(|&(&s, &n)| s + n > at).map(|(&s, &n)| (s, n)).collect();
        for (start, length) in hit {
            self.used.remove(&start);
            self.taken -= (start + length).min(end) - start.max(at);
            if start < at { self.used.insert(start, at - start); }
            if start + length > end { self.used.insert(end, start + length - end); }
        }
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
            decommit(at, size);
            self.remove(at, size);
            if self.in_range(at, size) { continue; }
            let Some((&start, &length)) = self.placed.range(..=at).next_back() else { continue };
            let before = self.used.range(..=start).next_back().is_some_and(|(&s, &n)| s + n > start);
            if !before && self.used.range(start..start + length).next().is_none() {
                unsafe { VirtualFree(start as *mut _, 0, MEM_RELEASE) };
                self.placed.remove(&start);
            }
        }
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
    let mut arena = ARENA.lock().unwrap();
    if !arena.has_room(size) { return ENOMEM; }
    let Some(at) = arena.find(size) else { return ENOMEM };
    if !commit(at, size) { return ENOMEM; }
    arena.add(at, size);
    arena.next = at + size;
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
    if !arena.has_room(new - old) { return ENOMEM; }
    if arena.in_range(at, old) {
        let (start, end) = arena.gap(at + old);
        if start == at + old && end - start >= new - old && commit(start, new - old) {
            arena.add(start, new - old);
            return at as i64;
        }
    }
    if !may_move { return ENOMEM; }
    let Some(to) = arena.find(new) else { return ENOMEM };
    if !commit(to, new) { return ENOMEM; }
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, to as *mut u8, old as usize) };
    arena.add(to, new);
    arena.free(&parts);
    to as i64
}

pub fn advise(at: u64, size: u64, advice: u64) -> i64 {
    const DONTNEED: u64 = 4;
    if advice != DONTNEED { return 0; }
    let Some(size) = pages(size) else { return 0 };
    let arena = ARENA.lock().unwrap();
    let Some(parts) = arena.parts(at, size) else { return EINVAL };
    if !arena.is_used(at, size) { return ENOMEM; }
    for (at, size) in parts {
        decommit(at, size);
        if !commit(at, size) { return ENOMEM; }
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
