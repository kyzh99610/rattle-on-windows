//! What came of reading the code of a program or a library that Rattle didn't make, kept in files for the next time.
//!
//! Reading the whole C library takes longer than all else that a small program does, and every program uses it. The same
//! code always gives the same stubs, at the same distance from it. So the files have the stubs as they are in memory,
//! and the few addresses in there that change from program to program are put in afterwards.
//!
//! A file counts only for exactly this code and this version of rattle-win. If it's missing or damaged, the code is read.

use crate::context;
use crate::rewrite::{Found, STUB, What};
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

/// Smaller code is read faster than a file is found.
const LEAST: usize = 64 << 10;
/// All files together take no more than this, in bytes.
const MOST: u64 = 256 << 20;

/// Tells one piece of code from all others.
#[derive(Clone, Copy, PartialEq)]
pub struct Key([u64; 2]);

/// Two numbers for some bytes. That's xxHash's way to mix them, which is made to be fast, and not against somebody who
/// wants two texts with the same numbers.
pub fn mix(bytes: &[u8], start: [u64; 2]) -> [u64; 2] {
    const P: [u64; 3] = [0x9e37_79b1_85eb_ca87, 0xc2b2_ae3d_27d4_eb4f, 0x1656_67b1_9e37_79f9];
    let step = |lane: u64, word: u64| lane.wrapping_add(word.wrapping_mul(P[1])).rotate_left(31).wrapping_mul(P[0]);
    let word = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().unwrap());
    let mut lanes = [start[0].wrapping_add(P[0]), start[1].wrapping_add(P[1]), start[0] ^ P[2], start[1].wrapping_sub(P[0])];
    let mut chunks = bytes.chunks_exact(32);
    for chunk in &mut chunks { for (at, lane) in lanes.iter_mut().enumerate() { *lane = step(*lane, word(&chunk[8 * at..8 * at + 8])); } }
    let mut rest = [0u8; 32];
    rest[..chunks.remainder().len()].copy_from_slice(chunks.remainder());
    for (at, lane) in lanes.iter_mut().enumerate() { *lane = step(*lane, word(&rest[8 * at..8 * at + 8])); }
    [0, 1].map(|which| {
        let mut all = lanes.iter().fold(bytes.len() as u64 ^ P[which], |all, &lane| (all ^ step(which as u64, lane)).wrapping_mul(P[0]).wrapping_add(P[2]));
        for by in [33, 29, 32] { all = (all ^ all >> by).wrapping_mul(P[1]); }
        all
    })
}

/// This build of rattle-win, as the linker marked it.
fn own_build() -> [u64; 2] {
    unsafe extern "C" { static __ImageBase: u8; }
    let head = unsafe { std::slice::from_raw_parts(&raw const __ImageBase, 1024) };
    // Windows writes the place where it loaded this into the header, and the rest stays.
    let at = u32::from_le_bytes(head[0x3c..0x40].try_into().unwrap()) as usize;
    let mut own = head.to_vec();
    if let Some(place) = own.get_mut(at + 0x30..at + 0x38) { place.fill(0); }
    mix(&own, [1, STUB as u64])
}

impl Key {
    /// For code in a file, of which `facts` tell where it goes.
    pub fn new(file: &[u8], code: &[&[u8]], facts: &[u64]) -> Option<Key> {
        if code.iter().map(|c| c.len()).sum::<usize>() < LEAST { return None; }
        // The tables of sections say where the code is.
        let sections = usize::try_from(u64::from_le_bytes(file.get(0x28..0x30)?.try_into().unwrap())).ok()?;
        let slots = context::slots();
        let facts: Vec<u8> = facts.iter().copied().chain([slots.context, slots.pointer, slots.second_pointer, slots.spare, slots.second_spare].map(u64::from)).flat_map(u64::to_le_bytes).collect();
        let parts = [&facts[..], &file[..file.len().min(4096)], file.get(sections..(sections + (64 << 10)).min(file.len())).unwrap_or_default()];
        Some(Key(parts.iter().chain(code).fold(own_build(), |now, part| mix(part, now))))
    }

    pub fn forget(key: Option<Key>) { if let Some(key) = key { let _ = std::fs::remove_file(key.place()); } }

    pub fn place(self) -> PathBuf { folder().join(format!("{:016x}{:016x}", self.0[0], self.0[1])) }
}

fn folder() -> PathBuf { std::env::temp_dir().join("rattle-win-code") }

/// A patch of code: where it is, how long it is, and how far into it the instruction is that it's for. `absolute` is
/// where its stub has an address that depends on the place, and 0 if it has none.
#[derive(Clone, Copy)]
pub struct Site { pub at: u64, pub length: u8, pub own: u8, pub is_call: bool, has_rest: bool, pub has_room: bool, absolute: u8 }

const SITE: usize = 16;

impl Site {
    fn to_bytes(self) -> [u8; SITE] {
        let mut bytes = [0; SITE];
        bytes[..8].copy_from_slice(&self.at.to_le_bytes());
        bytes[8..14].copy_from_slice(&[self.length, self.own, self.is_call as u8, self.has_rest as u8, self.has_room as u8, self.absolute]);
        bytes
    }

    fn of(bytes: &[u8]) -> Site {
        let flag = |at: usize| bytes[at] != 0;
        Site { at: u64::from_le_bytes(bytes[..8].try_into().unwrap()), length: bytes[8], own: bytes[9], is_call: flag(10), has_rest: flag(11), has_room: flag(12), absolute: bytes[13] }
    }
}

/// What a file says, but for the stubs, which are read right into their place.
pub struct Known { file: File, sum: u64, pub distance: u64, pub sites: Vec<Site>, pub traps: Vec<u64>, pub calls: usize, pub accesses: usize }

/// A file starts with so many numbers: the key, sums of the tables and of the stubs, the distance from the code to the
/// stubs, and how many of each there are.
const HEAD: usize = 9;
/// Where a stub goes on after a system call, if it has more to do.
const REST: u64 = 64;

fn sum(bytes: &[u8]) -> u64 { let [a, b] = mix(bytes, [0; 2]); a ^ b }

impl Known {
    pub fn find(key: Key) -> Option<Known> {
        let mut file = File::open(key.place()).ok()?;
        let mut head = [0u8; HEAD * 8];
        file.read_exact(&mut head).ok()?;
        let [k0, k1, sum_of_tables, sum_of_stubs, distance, calls, accesses, sites, traps] = std::array::from_fn(|n| u64::from_le_bytes(head[8 * n..8 * n + 8].try_into().unwrap()));
        let size = file.metadata().ok()?.len();
        if [k0, k1] != key.0 || sites > size || traps > size || (HEAD as u64 + traps) * 8 + sites * (SITE + STUB) as u64 != size { return None; }
        let mut text = vec![0u8; sites as usize * SITE + traps as usize * 8];
        file.read_exact(&mut text).ok()?;
        if sum(&text) != sum_of_tables { return None; }
        let (of_sites, of_traps) = text.split_at(sites as usize * SITE);
        Some(Known {
            file, sum: sum_of_stubs, distance, calls: calls as usize, accesses: accesses as usize, sites: of_sites.chunks_exact(SITE).map(Site::of).collect(),
            traps: of_traps.chunks_exact(8).map(|t| u64::from_le_bytes(t.try_into().unwrap())).collect(),
        })
    }

    /// Writes the stubs to `first`, for code that is loaded at `base`. False if the file is damaged.
    pub unsafe fn write(&mut self, base: u64, first: u64) -> bool {
        let stubs = unsafe { std::slice::from_raw_parts_mut(first as *mut u8, self.sites.len() * STUB) };
        if self.file.read_exact(stubs).is_err() || sum(stubs) != self.sum { return false; }
        for (site, stub) in self.sites.iter().zip(stubs.chunks_exact_mut(STUB)).filter(|s| s.0.is_call) {
            let back = if site.has_rest { stub.as_ptr() as u64 + REST } else { base.wrapping_add(site.at + site.length as u64) };
            stub[site.absolute as usize..site.absolute as usize + 8].copy_from_slice(&back.to_le_bytes());
            stub[STUB - 8..].copy_from_slice(&context::entry_address().to_le_bytes());
        }
        true
    }

    /// Keeps what was found and written, if the next program can use it.
    pub unsafe fn keep(key: Key, base: u64, first: u64, found: &Found) -> Option<()> {
        let mut stubs = unsafe { std::slice::from_raw_parts(first as *const u8, found.patches.len() * STUB) }.to_vec();
        let mut tables = vec![];
        for (index, (patch, stub)) in found.patches.iter().zip(stubs.chunks_exact_mut(STUB)).enumerate() {
            let (is_call, has_rest) = (matches!(patch.what, What::Call), !patch.after.is_empty());
            let mut absolute = 0;
            if is_call {
                // `mov rcx, where to go on`. The program's own instructions can look like that, but for the address. The
                // numbers that depend on the place aren't kept.
                let back = if has_rest { first + (index * STUB) as u64 + REST } else { base.wrapping_add(patch.at + patch.length as u64) };
                absolute = stub.windows(10).position(|code| code[..2] == [0x48, 0xb9] && code[2..] == back.to_le_bytes())? + 2;
                if stub[STUB - 8..] != context::entry_address().to_le_bytes() { return None; }
                stub[absolute..absolute + 8].fill(0);
                stub[STUB - 8..].fill(0);
            }
            let own = patch.before.iter().map(|i| i.len()).sum::<usize>();
            let site = Site { at: patch.at, length: patch.length.try_into().ok()?, own: own.try_into().ok()?, is_call, has_rest, has_room: patch.has_room, absolute: absolute as u8 };
            tables.extend(site.to_bytes());
        }
        tables.extend(found.traps.iter().flat_map(|t| t.to_le_bytes()));
        let head = [key.0[0], key.0[1], sum(&tables), sum(&stubs), first.wrapping_sub(base), found.calls as u64, found.accesses as u64, found.patches.len() as u64, found.traps.len() as u64];
        let (folder, place) = (folder(), key.place());
        std::fs::create_dir_all(&folder).ok()?;
        make_room(&folder);
        // Others find all of it or nothing.
        let part = folder.join(format!("{}.part", std::process::id()));
        let all = [&head.map(u64::to_le_bytes).concat()[..], &tables, &stubs].concat();
        if std::fs::write(&part, all).and_then(|()| std::fs::rename(&part, &place)).is_err() { let _ = std::fs::remove_file(&part); }
        Some(())
    }
}

/// Deletes the oldest files when there are too many.
fn make_room(folder: &std::path::Path) -> Option<()> {
    let mut all: Vec<_> = std::fs::read_dir(folder).ok()?.flatten().filter_map(|file| { let about = file.metadata().ok()?; Some((about.modified().ok()?, about.len(), file.path())) }).collect();
    let mut size: u64 = all.iter().map(|file| file.1).sum();
    if size <= MOST { return None; }
    all.sort();
    for (_, length, path) in all { if size > MOST / 2 && std::fs::remove_file(path).is_ok() { size -= length; } }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_tell_texts_apart() {
        let text: Vec<u8> = (0..1000u32).map(|n| (n * n % 251) as u8).collect();
        let mut seen = std::collections::HashSet::new();
        for length in 0..200 { assert!(seen.insert(mix(&text[..length], [0; 2]))); }
        for at in 0..text.len() { let mut other = text.clone(); other[at] ^= 1; assert!(seen.insert(mix(&other, [0; 2]))); }
        for start in 1..100 { assert!(seen.insert(mix(&text, [start, 0])) && seen.insert(mix(&text, [0, start]))); }
        // Each half is as good.
        assert_eq!(seen.iter().map(|s| s[0]).collect::<std::collections::HashSet<_>>().len(), seen.len());
        assert_eq!(seen.iter().map(|s| s[1]).collect::<std::collections::HashSet<_>>().len(), seen.len());
    }
}
