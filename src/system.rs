//! What programs ask Linux about the computer, about themselves and about the network, in files and in calls.

use crate::events::{IN, OUT, Object, Turn};
use crate::{calls::put, memory, shared::Pass, win::*};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::OnceLock;

/// The user and the group that everything belongs to.
pub const USER: u32 = 1000;

/// The program that is running, which Linux calls `/proc/self/exe`.
pub static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

pub fn program() -> String { PROGRAM.get().map_or(String::new(), |p| p.to_string_lossy().into_owned()) }

fn computer() -> String { std::env::var("COMPUTERNAME").map_or("windows".into(), |n| n.to_lowercase()) }

/// What such a file says, if it's one of those that can be answered.
pub fn text(name: &str) -> Option<String> {
    if !name.starts_with("/proc/") && !name.starts_with("/etc/") { return None; }
    let mut memory = MemoryStatus { length: size_of::<MemoryStatus>() as u32, ..Default::default() };
    let mut own = MemoryUse { length: size_of::<MemoryUse>() as u32, ..Default::default() };
    unsafe {
        GlobalMemoryStatusEx(&mut memory);
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut own, own.length);
    }
    let line = |name: &str, bytes: u64| format!("{:<16}{:>8} kB\n", format!("{name}:"), bytes / 1024);
    Some(match name {
        "/proc/meminfo" => line("MemTotal", memory.total) + &line("MemFree", memory.free) + &line("MemAvailable", memory.free),
        "/proc/self/status" => line("VmSize", memory::taken()) + &line("VmHWM", own.most as u64) + &line("VmRSS", own.now as u64),
        "/proc/self/limits" => {
            let line = |name: &str, soft: &str, hard: &str| format!("{name:<26}{soft:<21}{hard:<21}{:<10}\n", "bytes");
            let most = memory::LIMIT.to_string();
            format!("{:<26}{:<21}{:<21}{:<10}\n", "Limit", "Soft Limit", "Hard Limit", "Units")
                + &line("Max data size", "unlimited", "unlimited")
                + &line("Max stack size", &(*crate::STACK_BYTES).to_string(), "unlimited")
                + &line("Max address space", &most, &most)
        }
        "/proc/uptime" => { let ms = unsafe { GetTickCount64() }; format!("{0}.{1:02} {0}.{1:02}\n", ms / 1000, ms % 1000 / 10) }
        "/etc/hostname" => computer() + "\n",
        "/etc/resolv.conf" => name_servers(&adapters()).iter().map(|server| format!("nameserver {server}\n")).collect(),
        "/etc/hosts" => {
            let own = std::env::var("SystemRoot").ok().and_then(|root| std::fs::read(format!("{root}\\System32\\drivers\\etc\\hosts")).ok());
            format!("127.0.0.1 localhost\n::1 localhost\n{}", String::from_utf8_lossy(&own.unwrap_or_default()).replace('\r', ""))
        }
        _ => return None,
    })
}

/// A way out of this computer: how soon Windows takes it, and who it asks for names there.
struct Adapter { order: (bool, u32), servers: Vec<IpAddr> }

fn adapters() -> Vec<Adapter> {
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
fn name_servers(adapters: &[Adapter]) -> Vec<IpAddr> {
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
enum Device { Zero, Full, Random }

pub fn device(name: &str) -> Option<Box<dyn Object>> {
    Some(Box::new(match name { "/dev/zero" => Device::Zero, "/dev/full" => Device::Full, "/dev/random" | "/dev/urandom" => Device::Random, _ => return None }))
}

pub fn random(to: &mut [u8]) -> i64 {
    const FROM_SYSTEM: u32 = 2;
    for part in to.chunks_mut(1 << 30) { if unsafe { BCryptGenRandom(0, part.as_mut_ptr(), part.len() as u32, FROM_SYSTEM) } != 0 { return -5; } }
    to.len() as i64
}

impl Object for Device {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if matches!(self, Device::Random) { return Some(random(to)); }
        to.fill(0);
        Some(to.len() as i64)
    }
    fn write(&self, from: &[u8]) -> Option<i64> { Some(if matches!(self, Device::Full) { -28 } else { from.len() as i64 }) }
    fn ready(&self) -> u32 { IN | OUT }
    fn turn(&self) -> &Turn { static NEVER: Turn = Turn::new(); &NEVER }
    fn news(&self) -> [u32; 2] { [0; 2] }
    fn mode(&self) -> u32 { 0o020666 }
    fn give(&self, _to: &crate::files::Receiver) -> Option<(u8, Vec<u8>)> {
        let mut rest = vec![];
        ["/dev/zero", "/dev/full", "/dev/random"][*self as usize].to_string().put(&mut rest);
        Some((crate::events::DEVICE, rest))
    }
}

pub unsafe fn name(to: u64) -> i64 {
    let fields = ["Linux", &computer(), concat!("6.1.0-rattle-win-", env!("CARGO_PKG_VERSION")), "#1 on Windows", "x86_64", "(none)"];
    for (index, field) in fields.into_iter().enumerate() {
        let mut text = [0u8; 65];
        let size = field.len().min(64);
        text[..size].copy_from_slice(&field.as_bytes()[..size]);
        unsafe { put(to + 65 * index as u64, text) };
    }
    0
}

/// The time that the program spent, in units of 100 ns: its own and Windows' for it.
fn time_spent() -> [u64; 2] {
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
    fn memory_is_reported_in_the_linux_form() {
        let number = |file: &str, name: &str| -> u64 {
            let text = text(file).unwrap();
            let line = text.lines().find(|l| l.starts_with(name)).unwrap();
            line.strip_prefix(name).unwrap().trim().strip_suffix(" kB").unwrap().parse().unwrap()
        };
        let (total, free, own) = (number("/proc/meminfo", "MemTotal:"), number("/proc/meminfo", "MemAvailable:"), number("/proc/self/status", "VmRSS:"));
        assert!(0 < own && own < total && free <= total);
        assert!(text("/proc/self/maps").is_none());
    }

    #[test]
    fn name_servers_come_from_the_adapter_that_windows_prefers() {
        let adapter = |order, servers: &[&str]| Adapter { order, servers: servers.iter().map(|s| s.parse().unwrap()).collect() };
        let all = [
            adapter((true, 5), &["fec0:0:0:ffff::1", "10.9.9.9"]),
            adapter((false, 30), &["192.168.1.1", "1.1.1.1"]),
            adapter((false, 20), &["fe80::1", "192.168.1.1", "2606:4700:4700::1111"]),
        ];
        assert_eq!(name_servers(&all).iter().map(|s| s.to_string()).collect::<Vec<_>>(), ["192.168.1.1", "2606:4700:4700::1111", "1.1.1.1"]);
        // This computer's own have to be readable too.
        assert!(text("/etc/resolv.conf").unwrap().lines().all(|l| l.strip_prefix("nameserver ").is_some_and(|a| a.parse::<IpAddr>().is_ok())));
        assert!(text("/etc/hosts").unwrap().starts_with("127.0.0.1 localhost\n"));
    }
}
