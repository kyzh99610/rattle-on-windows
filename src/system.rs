//! What programs ask Linux about the computer, about themselves and about the network, in files and in calls.

use crate::events::{IN, OUT, Object, Turn};
use crate::{calls::put, files, shared::Pass, tree, win::*};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{LazyLock, OnceLock};

/// The user and the group that the program runs as: the real one, the one that counts, and one that it may go back to.
/// Everything belongs to one user. In a Linux tree that is root, as everywhere where such trees are unpacked.
static IDS: LazyLock<[[AtomicU32; 3]; 2]> = LazyLock::new(|| std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(owner()[0]))));

pub fn owner() -> [u32; 2] { [if tree::root().is_some() { 0 } else { 1000 }; 2] }

pub fn ids(of_group: bool) -> [u32; 3] { std::array::from_fn(|n| IDS[of_group as usize][n].load(SeqCst)) }

pub fn set_ids(all: [[u32; 3]; 2]) { for (to, from) in IDS.iter().flatten().zip(all.iter().flatten()) { to.store(*from, SeqCst); } }

/// Lets the program run as somebody else, where -1 means no change. Only root may become anybody.
pub fn become_one(of_group: bool, wanted: [u64; 3], sets_all_for_root: bool) -> i64 {
    let (now, is_root) = (ids(of_group), ids(false)[1] == 0);
    let wanted = wanted.map(|id| id as u32);
    if !is_root && wanted.iter().any(|id| *id != u32::MAX && !now.contains(id)) { return -1; }
    let all = if sets_all_for_root && !is_root { [u32::MAX, wanted[1], u32::MAX] } else { wanted };
    for (to, id) in IDS[of_group as usize].iter().zip(all) { if id != u32::MAX { to.store(id, SeqCst); } }
    0
}

/// Who new files belong to, if that isn't the owner of everything.
pub fn maker() -> Option<[u32; 2]> { Some([ids(false)[1], ids(true)[1]]).filter(|ids| tree::root().is_some() && *ids != owner()) }

/// `chown`. Windows has other users than Linux, so files only remember it, and only those in a tree.
pub unsafe fn give_away(call: u64, [a, b, c, d, e]: [u64; 5]) -> i64 {
    const NOT_THROUGH_LINKS: u64 = 0x100;
    const ITSELF: u64 = 0x1000;
    let mut about = [0u8; 144];
    let to = about.as_mut_ptr() as u64;
    let found = unsafe { match call {
        93 => files::fstat(a, to),
        92 | 94 => files::stat(files::HERE, a, to, call == 92),
        _ => files::stat_at(a, b, to, e & (NOT_THROUGH_LINKS | ITSELF)),
    } };
    if found < 0 { return found; }
    let wanted = if call == 260 { [c, d] } else { [b, c] };
    let wanted = wanted.map(|id| id as u32);
    let is_allowed = ids(false)[1] == 0 || wanted.iter().zip([false, true]).all(|(&id, of_group)| id == u32::MAX || ids(of_group)[1] == id);
    if !is_allowed { return -1; }
    let now = unsafe { crate::calls::get::<[u32; 2]>(to + 28) };
    let changes = wanted.iter().zip(now).any(|(&id, now)| id != u32::MAX && id != now);
    if !changes || tree::root().is_none() { return 0; }
    unsafe { match call {
        93 => files::set_open_owner(a, wanted),
        92 | 94 => files::set_owner(files::HERE, a, call == 92, wanted),
        _ if e & ITSELF != 0 && (b == 0 || crate::calls::get::<u8>(b) == 0) => files::set_open_owner(a, wanted),
        _ => files::set_owner(a, b, e & NOT_THROUGH_LINKS == 0, wanted),
    } }
}

/// The program that is running, which Linux calls `/proc/self/exe`.
pub static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

pub fn program() -> String { PROGRAM.get().map_or(String::new(), |p| p.to_string_lossy().into_owned()) }

pub fn computer() -> String { std::env::var("COMPUTERNAME").map_or("windows".into(), |n| n.to_lowercase()) }

/// A way out of this computer: how soon Windows takes it, and who it asks for names there.
pub struct Adapter { order: (bool, u32), servers: Vec<IpAddr> }

pub fn adapters() -> Vec<Adapter> {
    const SKIP_ADDRESSES: u32 = 1 | 2 | 4;
    const WITH_GATEWAYS: u32 = 0x80;
    const OVERFLOW: u32 = 111;
    let (mut room, mut size) = (vec![0u64; 1 << 12], 1 << 15);
    loop {
        match unsafe { GetAdaptersAddresses(0, SKIP_ADDRESSES | WITH_GATEWAYS, std::ptr::null(), room.as_mut_ptr().cast(), &mut size) } {
            0 => break,
            OVERFLOW => room.resize(size as usize / 8 + 1, 0),
            _ => return vec![],
        }
    }
    let (mut found, mut at) = (vec![], room.as_ptr() as u64);
    // The numbers are where Windows' `IP_ADAPTER_ADDRESSES` has each field.
    let word = |at: u64| unsafe { crate::calls::get::<u64>(at) };
    while at != 0 {
        const UP: u32 = 1;
        if word(at + 104) as u32 == UP {
            let (mut servers, mut next) = (vec![], word(at + 48));
            while next != 0 {
                let address = word(next + 16);
                servers.extend(match unsafe { crate::calls::get::<u16>(address) } {
                    2 => Some(IpAddr::V4(Ipv4Addr::from(unsafe { crate::calls::get::<[u8; 4]>(address + 4) }))),
                    23 => Some(IpAddr::V6(Ipv6Addr::from(unsafe { crate::calls::get::<[u8; 16]>(address + 8) }))),
                    _ => None,
                });
                next = word(next + 8);
            }
            found.push(Adapter { order: (word(at + 208) == 0, (word(at + 216) as u32).min((word(at + 216) >> 32) as u32)), servers });
        }
        at = word(at + 8);
    }
    found
}

/// Linux takes at most three. Windows lists some IPv6 addresses for every network that nobody answers at, and those
/// that only work together with the number of an adapter.
pub fn name_servers(adapters: &[Adapter]) -> Vec<IpAddr> {
    let mut sorted: Vec<&Adapter> = adapters.iter().collect();
    sorted.sort_by_key(|a| a.order);
    let mut all: Vec<IpAddr> = vec![];
    for &server in sorted.iter().flat_map(|a| &a.servers) {
        let is_usable = match server { IpAddr::V4(_) => true, IpAddr::V6(v6) => v6.segments()[0] & 0xff80 != 0xfe80 };
        if is_usable && !all.contains(&server) && all.len() < 3 { all.push(server); }
    }
    all
}

/// The files in `/dev` that only Linux has.
#[derive(Clone, Copy)]
enum Device { Zero, Full, Random, Cards }

pub fn device(name: &str) -> Option<Box<dyn Object>> {
    Some(Box::new(match name { "/dev/zero" => Device::Zero, "/dev/full" => Device::Full, "/dev/random" | "/dev/urandom" => Device::Random, crate::graphics::NAME => Device::Cards, _ => return None }))
}

pub fn random(to: &mut [u8]) -> i64 {
    const FROM_SYSTEM: u32 = 2;
    for part in to.chunks_mut(1 << 30) { if unsafe { BCryptGenRandom(0, part.as_mut_ptr(), part.len() as u32, FROM_SYSTEM) } != 0 { return -5; } }
    to.len() as i64
}

impl Object for Device {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        match self { Device::Random => return Some(random(to)), Device::Cards => return Some(-22), _ => {} }
        to.fill(0);
        Some(to.len() as i64)
    }
    fn write(&self, from: &[u8]) -> Option<i64> { Some(match self { Device::Full => -28, Device::Cards => -22, _ => from.len() as i64 }) }
    fn ready(&self) -> u32 { IN | OUT }
    fn turn(&self) -> &Turn { static NEVER: Turn = Turn::new(); &NEVER }
    fn news(&self) -> [u32; 2] { [0; 2] }
    fn mode(&self) -> u32 { 0o020666 }
    fn draws(&self) -> bool { matches!(self, Device::Cards) }
    fn give(&self, _to: &crate::files::Receiver) -> Option<(u8, Vec<u8>)> {
        let mut rest = vec![];
        ["/dev/zero", "/dev/full", "/dev/random", crate::graphics::NAME][*self as usize].to_string().put(&mut rest);
        Some((crate::events::DEVICE, rest))
    }
}

/// The version of Linux whose calls these are, and ours.
pub const RELEASE: &str = concat!("6.1.0-rattle-win-", env!("CARGO_PKG_VERSION"));

pub unsafe fn name(to: u64) -> i64 {
    let fields = ["Linux", &computer(), RELEASE, "#1 on Windows", "x86_64", "(none)"];
    for (index, field) in fields.into_iter().enumerate() {
        let mut text = [0u8; 65];
        let size = field.len().min(64);
        text[..size].copy_from_slice(&field.as_bytes()[..size]);
        unsafe { put(to + 65 * index as u64, text) };
    }
    0
}

/// The time that the program spent, in units of 100 ns: its own and Windows' for it.
pub fn time_spent() -> [u64; 2] {
    let (mut created, mut ended, mut kernel, mut user) = (0, 0, 0, 0);
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) };
    [user, kernel]
}

pub unsafe fn usage(to: u64) -> i64 {
    let mut own = MemoryUse { length: size_of::<MemoryUse>() as u32, ..Default::default() };
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut own, own.length);
        put(to, [0u64; 18]);
        put(to, time_spent().map(|t| [t / 10_000_000, t % 10_000_000 / 10]));
        put(to + 32, own.most as u64 / 1024);
        put(to + 64, own.faults as u64);
    }
    0
}

/// Linux counts these in hundredths of a second.
pub unsafe fn times(to: u64) -> i64 {
    unsafe { if to != 0 { put(to, [time_spent().map(|t| t / 100_000), [0; 2]]); } GetTickCount64() as i64 / 10 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_servers_come_from_the_adapter_that_windows_prefers() {
        let adapter = |order, servers: &[&str]| Adapter { order, servers: servers.iter().map(|s| s.parse().unwrap()).collect() };
        let all = [
            adapter((true, 5), &["fec0:0:0:ffff::1", "10.9.9.9"]),
            adapter((false, 30), &["192.168.1.1", "1.1.1.1"]),
            adapter((false, 20), &["fe80::1", "192.168.1.1", "2606:4700:4700::1111"]),
        ];
        assert_eq!(name_servers(&all).iter().map(|s| s.to_string()).collect::<Vec<_>>(), ["192.168.1.1", "2606:4700:4700::1111", "1.1.1.1"]);
    }
}
