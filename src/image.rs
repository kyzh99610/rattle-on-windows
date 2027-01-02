//! Loading a program, and aiming its system calls at our stubs.
//!
//! A program with shared libraries names another one in its file, `ld.so`, which Linux loads beside it and starts
//! instead. That one maps each library into memory itself, and the code in there is rewritten at that moment.

use crate::known::{Key, Known};
use crate::shared::pass;
use crate::{context, memory, rewrite, system, tree, win::*};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering::{Relaxed, SeqCst}};

static START: AtomicU64 = AtomicU64::new(0);

/// Where the stubs are, and the system call or the instruction that each stands for.
#[derive(Clone, Default)]
struct Stubs { start: u64, sites: Vec<u64>, patches: Vec<(u64, bool)> }
pass!(Stubs { start, sites, patches });

/// Code that was rewritten, and where its stubs are. `traps` are system calls without a stub, and `without_room` are
/// instructions that had no room for a jump to theirs.
#[derive(Clone, Default)]
struct Part { name: String, base: u64, code: (u64, u64), stubs: Stubs, room: (u64, u64), traps: Vec<u64>, without_room: Vec<(u64, u64)> }
pass!(Part { name, base, code, stubs, room, traps, without_room });

/// The program itself, its `ld.so` and its libraries. Whoever handles a fault looks here and can't wait for a lock, so
/// nothing leaves this list.
struct Entry { part: Part, is_gone: AtomicBool, next: *mut Entry }
static PARTS: AtomicPtr<Entry> = AtomicPtr::new(null_mut());

fn add_part(part: Part) {
    let entry = Box::leak(Box::new(Entry { part, is_gone: AtomicBool::new(false), next: PARTS.load(SeqCst) }));
    while let Err(other) = PARTS.compare_exchange(entry.next, entry, SeqCst, SeqCst) { entry.next = other; }
}

fn entries() -> impl Iterator<Item = &'static Entry> {
    let mut next = PARTS.load(SeqCst);
    std::iter::from_fn(move || { let entry = unsafe { next.as_ref() }?; next = entry.next; Some(entry) }).filter(|e| !e.is_gone.load(SeqCst))
}

fn parts() -> impl Iterator<Item = &'static Part> { entries().map(|e| &e.part) }

/// The program gives this memory back. Returns where the stubs are that nobody needs any more.
pub fn forget(start: u64, end: u64) -> Vec<(u64, u64)> {
    entries().filter(|e| start <= e.part.code.0 && e.part.code.1 <= end).filter(|e| !e.is_gone.swap(true, SeqCst)).map(|e| e.part.room).filter(|r| r.0 < r.1).collect()
}

/// Whether a thread that stops there runs the program's code, and not ours or Windows' own.
pub fn is_program(at: u64) -> bool {
    const FROM_A_FILE_OF_WINDOWS: u32 = 0x100_0000;
    let mut info = MemoryInfo::default();
    unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MemoryInfo>()) != 0 && info.kind != FROM_A_FILE_OF_WINDOWS && info.state == MEM_COMMIT }
}

/// The instruction that a stub stands for, and whether the thread has made the system call there already.
fn in_stub(at: u64) -> Option<(u64, bool)> {
    parts().find_map(|Part { stubs, .. }| {
        let from = usize::try_from(at.checked_sub(stubs.start)?).ok()?;
        if let Some(&site) = stubs.sites.get(from / STUB) { return Some((site, false)); }
        let from = from - stubs.sites.len() * STUB;
        let &(site, is_call) = stubs.patches.get(from / rewrite::STUB)?;
        Some((site, is_call && from % rewrite::STUB >= 64))
    })
}

/// Where the program would be on Linux, which has no stubs. C libraries look at this in their handlers.
pub fn shown(at: u64) -> u64 { in_stub(at).map_or(at, |(site, is_done)| if is_done { site + 2 } else { site }) }

/// The system call that comes back to `at`.
pub fn shown_call(at: u64) -> u64 { in_stub(at).map_or(at - 2, |s| s.0) }

/// Whether an address in the program's code comes right after something that calls.
pub fn comes_from_call(at: u64) -> bool {
    if !parts().any(|p| p.code.0 + 8 <= at && at < p.code.1) { return false; }
    let before: [u8; 7] = unsafe { crate::calls::get(at - 7) };
    before[2] == 0xe8 || [5, 4, 1, 0].iter().any(|&n| before[n] == 0xff && before[n + 1] >> 3 & 7 == 2)
}

/// Whether the code of a library with such a name lies in there.
pub fn holds(start: u64, end: u64, is_it: impl Fn(&str) -> bool) -> bool { parts().any(|p| start <= p.code.0 && p.code.1 <= end && is_it(&p.name)) }

/// How far into the program or into which library an address is, for messages.
pub fn place_of(at: u64) -> String {
    let at = shown(at);
    match parts().find(|p| !p.name.is_empty() && (p.code.0..p.code.1).contains(&at)) {
        Some(part) => format!("{:#x} in {}", at.wrapping_sub(part.base), part.name),
        None => format!("{:#x}", at.wrapping_sub(START.load(Relaxed))),
    }
}

/// All memory that the program itself was put into.
static WHOLE: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Where nothing of Windows ever is, so that a copy of the program can have the same place in its own process.
const USUAL_PLACE: u64 = 0x1230_0000_0000;
const USUAL_STACK: u64 = 0x1232_0000_0000;

/// What a copy of this program needs to have it at the same place.
pub struct Given { start: u64, whole: [u64; 2], stack: [u64; 2], stack_from: u64, born: [u64; 5], parts: Vec<Part> }
pass!(Given { start, whole, stack, stack_from, born, parts });

/// The stack has nothing of interest below `rsp`, if the thread is on that one.
pub fn give(rsp: u64) -> Given {
    let (whole, stack) = ([0, 1].map(|i| WHOLE[i].load(Relaxed)), [STACK_LOW.load(Relaxed), STACK_HIGH.load(Relaxed)]);
    let stack_from = if (stack[0]..stack[1]).contains(&rsp) { (rsp - 4 * PAGE).max(stack[0]) & !(PAGE - 1) } else { stack[0] };
    Given { start: START.load(Relaxed), whole, stack, stack_from, born: BORN.each_ref().map(|a| a.load(Relaxed)), parts: parts().cloned().collect() }
}

pub fn receive(given: Given, from: Handle) -> bool {
    for ([low, high], start) in [(given.whole, given.whole[0]), (given.stack, given.stack_from)] {
        if !memory::reserve_at(low, high - low) || !memory::copy_from(from, low, high, start) { return false; }
    }
    unsafe { FlushInstructionCache(GetCurrentProcess(), given.whole[0] as *const _, (given.whole[1] - given.whole[0]) as usize) };
    for (to, value) in [(&START, given.start), (&WHOLE[0], given.whole[0]), (&WHOLE[1], given.whole[1]), (&STACK_LOW, given.stack[0]), (&STACK_HIGH, given.stack[1])] { to.store(value, Relaxed); }
    for (to, from) in BORN.iter().zip(given.born) { to.store(from, Relaxed); }
    given.parts.into_iter().rev().for_each(add_part);
    true
}

/// A program in memory. The thread begins at `start`, which is in `ld.so` if there is one. That is at `helper`.
pub struct Image { pub base: u64, pub entry: u64, pub start: u64, pub helper: u64, pub headers: u64, pub header_count: u64, pub summary: String }

const PAGE: u64 = 4096;
/// Windows gives out addresses in steps of this.
const STEP: u64 = 1 << 16;
const STUB: usize = 48;

struct Segment { flags: u32, offset: u64, address: u64, in_file: u64, in_memory: u64, align: u64 }

fn number(file: &[u8], at: u64, size: usize) -> Result<u64, String> {
    let bytes = usize::try_from(at).ok().and_then(|at| file.get(at..at.checked_add(size)?)).ok_or("the file is cut short")?;
    let mut word = [0; 8];
    word[..size].copy_from_slice(bytes);
    Ok(u64::from_le_bytes(word))
}

/// The parts of a program's file that go into memory, and the path of its `ld.so`.
struct Layout { is_fixed: bool, entry: u64, headers: u64, count: u64, segments: Vec<Segment>, links_c: bool, helper: Option<String> }

fn layout(file: &[u8]) -> Result<Layout, String> {
    if file.get(..6) != Some(b"\x7fELF\x02\x01") || number(file, 18, 2)? != 62 { return Err("this isn't an x86-64 Linux program".into()); }
    let is_fixed = match number(file, 16, 2)? { 2 => true, 3 => false, _ => return Err("this is a part of a program, and not a whole one".into()) };
    let (entry, headers, count) = (number(file, 24, 8)?, number(file, 32, 8)?, number(file, 56, 2)?);

    let (mut segments, mut links_c, mut helper) = (Vec::new(), false, None);
    for index in 0..count {
        let at = headers.checked_add(index * 56).ok_or("the file is malformed")?;
        match number(file, at, 4)? {
            1 => segments.push(Segment {
                flags: number(file, at + 4, 4)? as u32, offset: number(file, at + 8, 8)?, address: number(file, at + 16, 8)?,
                in_file: number(file, at + 32, 8)?, in_memory: number(file, at + 40, 8)?, align: number(file, at + 48, 8)?,
            }),
            3 => {
                let (from, size) = (number(file, at + 8, 8)? as usize, number(file, at + 32, 8)? as usize);
                let name = from.checked_add(size).and_then(|end| file.get(from..end)).ok_or("the file is cut short")?;
                helper = Some(String::from_utf8_lossy(name.split(|&b| b == 0).next().unwrap_or(name)).into_owned());
            }
            7 => links_c = true,
            _ => {}
        }
    }

    Ok(Layout { is_fixed, entry, headers, count, segments, links_c, helper })
}

pub fn load(file: &[u8]) -> Result<Image, String> {
    let Layout { is_fixed, entry, headers, count, segments, links_c, helper } = layout(file)?;
    let size = segments.iter().map(|s| s.address.saturating_add(s.in_memory)).max().ok_or("the program is empty")?;
    let lowest = segments.iter().map(|s| s.address).min().unwrap_or(0) & !(STEP - 1);
    if size >= 1 << 40 || segments.iter().any(|s| s.in_file > s.in_memory) { return Err("the program is malformed".into()); }
    // A jump reaches 2 GB. C code comes first in large programs, so what is added to it goes before that.
    let is_large = size >= 1 << 31;
    if is_large && is_fixed { return Err("a program of over 2 GB has to be position-independent".into()); }
    let size = size.next_multiple_of(PAGE);
    let align = segments.iter().map(|s| s.align).max().unwrap_or(PAGE).max(PAGE);
    if !align.is_power_of_two() || align > 1 << 30 { return Err("the program asks for an odd alignment".into()); }

    let (mut sites, mut unclear) = (Vec::new(), 0);
    let mut found = rewrite::Found::default();
    let plain = rewrite::plain_code(file);
    let functions = match if plain.is_some() { None } else { rewrite::functions(file) } {
        Some(all) => all,
        None if plain.is_some() => Vec::new(),
        None if links_c || is_fixed => return Err("this program lost the tables that say where its code is".into()),
        None => Vec::new(),
    };
    let code_of = |s: &Segment| usize::try_from(s.offset).ok().and_then(|at| file.get(at..at.checked_add(s.in_file as usize)?)).ok_or("the file is cut short");
    let all_code = segments.iter().filter(|s| s.flags & 1 != 0).map(code_of).collect::<Result<Vec<_>, _>>()?;
    let key = if plain.is_some() { Key::new(file, &all_code, &[size, is_large as u64]) } else { None };
    let mut known = key.and_then(Known::find);
    for s in segments.iter().filter(|s| s.flags & 1 != 0 && known.is_none()) {
        let code = code_of(s)?;
        if let Some(plain) = &plain { read_others(file, code, s, plain, &mut found)?; continue; }
        // Rattle's own part makes all its calls in the one way that `find_calls` knows.
        if functions.iter().any(|f| (s.address..s.address + s.in_file).contains(&f.start)) {
            found.add(rewrite::read_code(code, s.address, &functions)?);
            continue;
        }
        let (calls, other) = find_calls(code);
        sites.extend(calls.into_iter().map(|site| (s.address + site.0 as u64, site.1, site.2)));
        unclear += other;
    }

    let patches = known.as_ref().map_or(found.patches.len(), |known| known.sites.len());
    let stubs = ((sites.len() * STUB + patches * rewrite::STUB).max(1) as u64).next_multiple_of(PAGE);
    let total = if is_fixed { size + stubs - lowest } else { size + stubs + align };
    let space = if is_fixed { memory::reserve_at(lowest, total) && memory::commit(lowest, total) } else { false };
    if is_fixed && !space { return Err("the addresses that this program needs are taken. Try again, or build it position-independent".into()); }
    let space = if is_fixed { lowest } else { memory::somewhere(USUAL_PLACE, total, MEM_RESERVE | MEM_COMMIT) };
    if space == 0 { return Err("Windows has no memory left for the program".into()); }
    let base = if is_fixed { 0 } else if is_large { (space + stubs).next_multiple_of(align) } else { space.next_multiple_of(align) };
    let first_stub = if is_large { base - stubs } else { base + size };
    for s in &segments {
        let bytes = file.get(s.offset as usize..(s.offset + s.in_file) as usize).ok_or("the file is cut short")?;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (base + s.address) as *mut u8, bytes.len()) };
    }

    let (calls, accesses, trapping) = known.as_ref().map_or((found.calls, found.accesses, found.traps.len()), |known| (known.calls, known.accesses, known.traps.len()));
    let redirected = sites.len() + calls;
    let whole = (space, space + total);
    let without_room = match &mut known {
        Some(known) => match place_known(base, whole, known, first_stub, (0, 0), "") {
            Some(count) => count,
            // The next start reads the code again.
            None => { Key::forget(key); return Err("what was kept about its code is damaged. Try again".into()); }
        },
        None => place(base, whole, &sites, found, first_stub, (0, 0), "", key)?,
    };
    for s in &segments {
        let protect = if s.flags & 1 != 0 { PAGE_EXECUTE_READ } else if s.flags & 2 != 0 { PAGE_READWRITE } else { PAGE_READONLY };
        set_rights(base + s.address, s.in_memory, protect)?;
    }
    set_rights(first_stub, stubs, PAGE_EXECUTE_READ)?;
    unsafe { FlushInstructionCache(GetCurrentProcess(), space as *const _, total as usize) };
    START.store(base, Relaxed);
    WHOLE[0].store(space, Relaxed);
    WHOLE[1].store(space + total, Relaxed);
    let summary = if !functions.is_empty() || plain.is_some() {
        format!("{} system calls and {} uses of the thread pointer redirected, {} calls that trap, {unclear} look-alikes left alone", redirected, accesses, trapping + without_room)
    } else {
        format!("{redirected} system calls redirected, {unclear} look-alikes left alone")
    };
    let headers = segments.iter().find(|s| (s.offset..s.offset + s.in_file).contains(&headers)).map_or(headers, |s| s.address + headers - s.offset);
    let (helper, start) = match helper { Some(name) => load_helper(&name)?, None => (0, base + entry) };
    Ok(Image { base, entry: base + entry, start, helper, headers: base + headers, header_count: count, summary })
}

/// Reads the code of a program that Rattle didn't make, in one part of its file.
fn read_others(file: &[u8], code: &[u8], s: &Segment, plain: &[(u64, u64)], found: &mut rewrite::Found) -> Result<(), String> {
    let inside: Vec<(u64, u64)> = plain.iter().copied().filter(|p| p.0 >= s.address && p.1 <= s.address + s.in_file).collect();
    if let Some(regions) = rewrite::regions(file, &inside) { return rewrite::read_regions(code, s.address, &regions, found); }
    for (start, end) in inside { rewrite::read_plain(&code[(start - s.address) as usize..(end - s.address) as usize], start, found)?; }
    Ok(())
}

/// Writes the stubs, and the jumps to them. Says how many instructions had no room for a jump.
#[allow(clippy::too_many_arguments)]
fn place(base: u64, code: (u64, u64), sites: &[(u64, usize, u32)], found: rewrite::Found, first_stub: u64, room: (u64, u64), name: &str, key: Option<Key>) -> Result<usize, String> {
    let mut without_room = vec![];
    for (index, &(address, length, call)) in sites.iter().enumerate() {
        let (site, stub) = (base.wrapping_add(address), first_stub + (index * STUB) as u64);
        unsafe { aim(site, length, call, stub) };
        if !is_near(site, stub) { without_room.push((site, stub)); }
    }
    let stub_at = |index: usize| first_stub + (sites.len() * STUB + index * rewrite::STUB) as u64;
    let numbered: Vec<(usize, &rewrite::Patch)> = found.patches.iter().enumerate().collect();
    let write = |part: &[(usize, &rewrite::Patch)]| part.iter().try_for_each(|&(index, patch)| {
        let stub = stub_at(index);
        let code = rewrite::assemble(patch, base, stub, &context::slots(), context::entry_address())?;
        unsafe { put_jump(base.wrapping_add(patch.at), patch.length, stub, &code) };
        Ok::<(), String>(())
    });
    let mut chunks = numbered.chunks(numbered.len().div_ceil(rewrite::workers()).max(256));
    let first = chunks.next().unwrap_or_default();
    std::thread::scope(|scope| {
        let threads: Vec<_> = chunks.map(|part| scope.spawn(move || write(part))).collect();
        write(first)?;
        threads.into_iter().try_for_each(|t| t.join().unwrap())
    })?;
    let at = |address: u64| base.wrapping_add(address);
    for &(index, patch) in &numbered { if !patch.has_room || !is_near(at(patch.at), stub_at(index)) { without_room.push((at(patch.at), stub_at(index))); } }
    if let Some(key) = key && numbered.iter().all(|(index, patch)| is_near(at(patch.at), stub_at(*index))) { unsafe { Known::keep(key, base, first_stub, &found) }; }
    without_room.sort_unstable();
    let call = |p: &rewrite::Patch| (at(p.at + p.before.iter().map(|i| i.len() as u64).sum::<u64>()), matches!(p.what, rewrite::What::Call));
    let stubs = Stubs { start: first_stub, sites: sites.iter().map(|s| at(s.0 + s.1 as u64 - 2)).collect(), patches: found.patches.iter().map(call).collect() };
    let mut traps: Vec<u64> = found.traps.iter().map(|&t| at(t)).collect();
    for &trap in &traps { unsafe { (trap as *mut [u8; 2]).write_unaligned([0x0f, 0x0b]) }; }
    traps.sort_unstable();
    let count = without_room.len();
    add_part(Part { name: name.to_string(), base, code, stubs, room, traps, without_room });
    Ok(count)
}

/// The same with what an earlier program found in this code. None, if the file about that is damaged.
fn place_known(base: u64, code: (u64, u64), known: &mut Known, first_stub: u64, room: (u64, u64), name: &str) -> Option<usize> {
    if !unsafe { known.write(base, first_stub) } { return None; }
    let (mut without_room, mut patches) = (vec![], Vec::with_capacity(known.sites.len()));
    for (index, one) in known.sites.iter().enumerate() {
        let (site, stub) = (base.wrapping_add(one.at), first_stub + (index * rewrite::STUB) as u64);
        unsafe { put_jump(site, one.length as usize, stub, &[]) };
        if !one.has_room { without_room.push((site, stub)); }
        patches.push((site + one.own as u64, one.is_call));
    }
    let mut traps: Vec<u64> = known.traps.iter().map(|&t| base.wrapping_add(t)).collect();
    for &trap in &traps { unsafe { (trap as *mut [u8; 2]).write_unaligned([0x0f, 0x0b]) }; }
    traps.sort_unstable();
    without_room.sort_unstable();
    let count = without_room.len();
    add_part(Part { name: name.to_string(), base, code, stubs: Stubs { start: first_stub, sites: vec![], patches }, room, traps, without_room });
    Some(count)
}

/// Puts `ld.so` into memory. Returns where it is, and where the thread begins.
fn load_helper(name: &str) -> Result<(u64, u64), String> {
    let problem = |e: String| format!("this program needs {name}, which loads its shared libraries, and {e}");
    let file = tree::find(name).and_then(|path| std::fs::read(path).ok()).ok_or_else(|| problem("no Linux folder here has that. `rattle-win setup alpine` and `rattle-win setup ubuntu` download one".into()))?;
    let Layout { entry, segments, .. } = layout(&file).map_err(problem)?;
    let size = segments.iter().map(|s| s.address.saturating_add(s.in_memory)).max().unwrap_or(0);
    let base = memory::map(0, size, 3);
    if size == 0 || size > 1 << 30 || base < 0 { return Err(problem("there is no memory left for it".into())); }
    let base = base as u64;
    for s in &segments {
        let bytes = file.get(s.offset as usize..(s.offset + s.in_file) as usize).ok_or("the file is cut short")?;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (base + s.address) as *mut u8, bytes.len()) };
    }
    for s in &segments {
        let (start, end) = (s.address & !(PAGE - 1), (s.address + s.in_memory).next_multiple_of(PAGE));
        if s.flags & 1 != 0 { rewrite_mapped(&file, name, base + start, end - start, s.offset & !(PAGE - 1)).map_err(problem)?; }
        memory::protect(base + start, end - start, (s.flags as u64 & 1) << 2 | s.flags as u64 & 2 | (s.flags as u64 & 4) >> 2);
    }
    Ok((base, base + entry))
}

/// Every place in a file's code that would be rewritten, for the tests that compare this with other tools.
pub fn list_places(file: &[u8]) -> Result<Vec<(u64, &'static str)>, String> {
    let mut all = vec![];
    let plain = rewrite::plain_code(file).ok_or("the file doesn't say where its code is")?;
    for s in layout(file)?.segments.iter().filter(|s| s.flags & 1 != 0) {
        let mut found = rewrite::Found::default();
        read_others(file, &file[s.offset as usize..(s.offset + s.in_file) as usize], s, &plain, &mut found)?;
        all.extend(found.traps.iter().map(|&at| (at, "call")));
        all.extend(found.patches.iter().map(|p| (p.at + p.before.iter().map(|i| i.len() as u64).sum::<u64>(), if matches!(p.what, rewrite::What::Call) { "call" } else { "pointer" })));
    }
    all.sort_unstable();
    Ok(all)
}

/// Rewrites code that was just copied from a file to `at`, before anything runs there.
pub fn rewrite_mapped(file: &[u8], name: &str, at: u64, size: u64, offset: u64) -> Result<(), String> {
    let Layout { segments, .. } = layout(file)?;
    let mut all = vec![];
    // Which part of the file this is says where its code thinks it is.
    for s in segments.iter().filter(|s| s.flags & 1 != 0 && s.offset < offset + size && s.offset + s.in_file > offset) {
        let code = usize::try_from(s.offset).ok().and_then(|from| file.get(from..from.checked_add(s.in_file as usize)?)).ok_or("the file is cut short")?;
        let base = at.wrapping_sub(offset).wrapping_sub(s.address.wrapping_sub(s.offset));
        let key = Key::new(file, &[code], &[offset, size, s.address, s.offset]);
        if let Some(mut known) = key.and_then(Known::find) {
            let stubs = ((known.sites.len() * rewrite::STUB).max(1) as u64).next_multiple_of(PAGE);
            let room = memory::beside(at, size, stubs).ok_or("there is no memory left near it")?;
            if base.wrapping_add(known.distance) == room && place_known(base, (at, at + size), &mut known, room, (room, room + stubs), name).is_some() {
                memory::protect(room, stubs, 5);
                continue;
            }
            memory::unmap(room, stubs);
        }
        let plain = rewrite::plain_code(file).unwrap_or_else(|| vec![(s.address, s.address + s.in_file)]);
        let mut found = rewrite::Found::default();
        read_others(file, code, s, &plain, &mut found)?;
        let is_here = |address: u64, length: u64| { let to = base.wrapping_add(address); to >= at && to + length <= at + size };
        found.patches.retain(|p| is_here(p.at, p.length as u64));
        found.traps.retain(|&t| is_here(t, 2));
        // Without anything to change it's in the list as well, for messages and for who asks what is where.
        if found.patches.is_empty() && found.traps.is_empty() { add_part(Part { name: name.to_string(), base, code: (at, at + size), ..Part::default() }); } else { all.push((base, found, key)); }
    }
    for (base, found, key) in all {
        let stubs = ((found.patches.len() * rewrite::STUB).max(1) as u64).next_multiple_of(PAGE);
        let room = memory::beside(at, size, stubs).ok_or("there is no memory left near it")?;
        place(base, (at, at + size), &[], found, room, (room, room + stubs), name, key)?;
        memory::protect(room, stubs, 5);
    }
    unsafe { FlushInstructionCache(GetCurrentProcess(), at as *const _, size as usize) };
    Ok(())
}

/// Where the thread goes on if the instruction at `at` stands for one that had no room for a jump.
pub fn stub_of(at: u64) -> Option<u64> {
    parts().find_map(|p| p.without_room.binary_search_by_key(&at, |one| one.0).ok().map(|n| p.without_room[n].1))
}

/// Whether the invalid instruction at `at` stands for a system call that had no room for a jump.
pub fn is_trap(at: u64) -> bool { parts().any(|p| p.traps.binary_search(&at).is_ok()) }

/// Each `mov eax, N; syscall`, as its offset, length and number. Also counts any other place that has the
/// bytes of `syscall`, which are usually part of some constant.
fn find_calls(code: &[u8]) -> (Vec<(usize, usize, u32)>, usize) {
    let (mut found, mut other) = (Vec::new(), 0);
    for at in 0..code.len().saturating_sub(1) {
        if code[at..at + 2] != [0x0f, 0x05] { continue; }
        let word = |from: usize| u32::from_le_bytes(code[from..from + 4].try_into().unwrap());
        if at >= 7 && code[at - 7..at - 4] == [0x48, 0xc7, 0xc0] && word(at - 4) < 1024 {
            found.push((at - 7, 9, word(at - 4)));
        } else if at >= 5 && code[at - 5] == 0xb8 && word(at - 4) < 1024 {
            found.push((at - 5, 7, word(at - 4)));
        } else {
            other += 1;
        }
    }
    (found, other)
}

unsafe fn aim(site: u64, length: usize, call: u32, stub: u64) {
    let mut code = vec![0xb8]; // mov eax, call
    code.extend(call.to_le_bytes());
    code.extend([0x65, 0x4c, 0x8b, 0x1c, 0x25]); // mov r11, gs:[the thread's slot]
    code.extend((0x1480 + 8 * context::tls_index()).to_le_bytes());
    code.extend([0x48, 0xb9]); // mov rcx, where to return
    code.extend((site + length as u64).to_le_bytes());
    code.extend([0xff, 0x25, 0, 0, 0, 0]); // jmp to the address that follows
    code.extend(context::entry_address().to_le_bytes());
    assert!(code.len() <= STUB);
    unsafe { put_jump(site, length, stub, &code) };
}

/// Whether a jump can reach that far.
fn is_near(site: u64, stub: u64) -> bool { i32::try_from(stub.wrapping_sub(site + 5) as i64).is_ok() }

unsafe fn put_jump(site: u64, length: usize, stub: u64, code: &[u8]) {
    let mut jump = vec![0xe9];
    jump.extend((stub.wrapping_sub(site + 5) as i32).to_le_bytes());
    if length < jump.len() || !is_near(site, stub) { jump = vec![0x0f, 0x0b]; }
    jump.resize(length, 0x90);
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len());
        std::ptr::copy_nonoverlapping(jump.as_ptr(), site as *mut u8, length);
    }
}

fn set_rights(at: u64, size: u64, protect: u32) -> Result<(), String> {
    let mut old = 0;
    if size == 0 || unsafe { VirtualProtect(at as *mut _, size as usize, protect, &mut old) } != 0 { return Ok(()); }
    Err("Windows refused to set the program's memory rights".into())
}

/// Builds the stack that Linux gives a new program. Returns where `rsp` starts.
pub fn make_stack(image: &Image, args: &[Vec<u8>], env: &[Vec<u8>], size: u64) -> Result<u64, String> {
    let mut strings = Vec::new();
    let mut put = |text: &[u8]| { let at = strings.len() as u64; strings.extend(text.iter().filter(|&&b| b != 0)); strings.push(0); at };
    let args: Vec<u64> = args.iter().map(|a| put(a)).collect();
    let args_end = put(b"") - 1;
    let env: Vec<u64> = env.iter().map(|e| put(e)).collect();
    let env_end = put(b"");
    let (name, platform) = (args.first().copied().unwrap_or_else(|| put(b"")), put(b"x86_64"));
    let random = strings.len() as u64;
    strings.resize(strings.len() + 16, 0);
    unsafe { BCryptGenRandom(0, strings[random as usize..].as_mut_ptr(), 16, 2) };

    const ABOVE: u64 = 1 << 16;
    let total = (size + strings.len() as u64 + (1 << 20)).next_multiple_of(1 << 16);
    let low = memory::somewhere(USUAL_STACK, total, MEM_RESERVE | MEM_COMMIT);
    if low == 0 { return Err("Windows has no memory left for the stack".into()); }
    let text = low + total - ABOVE - strings.len() as u64;
    unsafe { std::ptr::copy_nonoverlapping(strings.as_ptr(), text as *mut u8, strings.len()) };

    let [user, group] = system::owner();
    let mut words = vec![args.len() as u64];
    words.extend(args.iter().map(|a| text + a).chain([0]).chain(env.iter().map(|e| text + e)).chain([0]));
    let before_numbers = words.len() as u64;
    for (tag, value) in [(3, image.headers), (4, 56), (5, image.header_count), (6, PAGE), (7, image.helper), (8, 0), (9, image.entry), (11, user as u64), (12, user as u64), (13, group as u64), (14, group as u64), (15, text + platform), (17, 100), (23, 0), (25, text + random), (31, text + name), (0, 0)] {
        words.extend([tag, value]);
    }
    let rsp = (text - 8 * words.len() as u64) & !15;
    unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), rsp as *mut u64, words.len()) };
    for (to, from) in BORN.iter().zip([rsp, text, text + args_end + 1, text + env_end, rsp + before_numbers * 8]) { to.store(from, Relaxed); }
    STACK_LOW.store(low, Relaxed);
    STACK_HIGH.store(low + total, Relaxed);
    Ok(rsp)
}

/// Where the program found its stack at first, its arguments and its environment, and the numbers that Linux adds.
static BORN: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
pub fn first_rsp() -> u64 { BORN[0].load(Relaxed) }

/// The arguments, the environment or those numbers, as they lie in memory now.
pub fn born_with(which: usize) -> Vec<u8> {
    let at = BORN.each_ref().map(|a| a.load(Relaxed));
    if at[0] == 0 { return vec![]; }
    let pairs = |n: &u64| unsafe { crate::calls::get::<u64>(at[4] + n * 16) } != 0;
    let (from, to) = match which { 0 => (at[1], at[2]), 1 => (at[2], at[3]), _ => (at[4], at[4] + ((0..64).take_while(pairs).count() as u64 + 1) * 16) };
    unsafe { std::slice::from_raw_parts(from as *const u8, (to - from) as usize) }.to_vec()
}

/// Where the program and its first stack are.
pub fn own_memory() -> [[u64; 2]; 2] { [WHOLE.each_ref().map(|a| a.load(Relaxed)), [STACK_LOW.load(Relaxed), STACK_HIGH.load(Relaxed)]] }

/// The name of the library whose code is there.
pub fn library_at(at: u64) -> Option<String> { parts().find(|p| !p.name.is_empty() && (p.code.0..p.code.1).contains(&at)).map(|p| if p.name.starts_with('/') { p.name.clone() } else { format!("/usr/lib/{}", p.name) }) }

static STACK_LOW: AtomicU64 = AtomicU64::new(0);
static STACK_HIGH: AtomicU64 = AtomicU64::new(0);

/// Rattle's start code looks for the stack's low end this way.
pub fn on_main_stack(at: u64) -> bool { (STACK_LOW.load(Relaxed)..STACK_HIGH.load(Relaxed) - 8).contains(&at) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_kept_gives_the_same_code_elsewhere() {
        // Calls and accesses, next to instructions that look like parts of a stub.
        let pieces: [&[u8]; 7] = [
            &[0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0], &[0x0f, 0x05], &[0x48, 0xb9, 1, 2, 3, 4, 5, 6, 7, 8], &[0x64, 0x89, 0x02], &[0x90], &[0x48, 0x89, 0xc7],
            &[0xb8, 0x27, 0, 0, 0],
        ];
        let (mut code, mut random) = (vec![], std::process::id());
        while code.len() < 200 << 10 { random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); code.extend(pieces[(random >> 16) as usize % pieces.len()]); }
        code.extend([0xc3; 16]);
        let read = || { let mut found = rewrite::Found::default(); rewrite::read_plain(&code, 0, &mut found).unwrap(); found };
        let size = (code.len() as u64).next_multiple_of(PAGE);
        let stubs = ((read().patches.len() * rewrite::STUB) as u64).next_multiple_of(PAGE);
        let key = Key::new(&[0; 64], &[&code], &[random as u64]);
        // Right from Windows, as other tests count what the program has.
        let fresh = || { let at = unsafe { VirtualAlloc(std::ptr::null_mut(), (size + stubs) as usize, 0x3000, 0x40) } as u64; unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len()) }; at };
        let all = |at: u64| unsafe { std::slice::from_raw_parts(at as *const u8, (size + stubs) as usize) }.to_vec();
        let (one, other, last) = (fresh(), fresh(), fresh());
        place(one, (one, one + size), &[], read(), one + size, (0, 0), "", key).unwrap();
        place(other, (other, other + size), &[], read(), other + size, (0, 0), "", None).unwrap();
        let wanted = all(other);
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), other as *mut u8, code.len()); std::ptr::write_bytes((other + size) as *mut u8, 0, stubs as usize) };
        let find = || key.and_then(Known::find);
        let mut known = find().expect("it was kept");
        assert!(known.distance == size && known.sites.len() == read().patches.len() && known.traps == read().traps);
        place_known(other, (other, other + size), &mut known, other + size, (0, 0), "").unwrap();
        assert!(all(other) == wanted && known.sites.iter().filter(|s| s.is_call).count() > 1000);
        // Damaged files don't count, wherever the damage is.
        let file = key.unwrap().place();
        let text = std::fs::read(&file).unwrap();
        for at in [0, 17, 33, 100, text.len() / 2, text.len() - 1] {
            let mut damaged = text.clone();
            damaged[at] ^= 4;
            std::fs::write(&file, damaged).unwrap();
            assert!(find().is_none_or(|mut known| known.distance != size || !unsafe { known.write(last, last + size) }), "{at}");
        }
        std::fs::write(&file, &text[..text.len() - 1]).unwrap();
        assert!(find().is_none());
        Key::forget(key);
        assert!(!file.exists());
    }
}
