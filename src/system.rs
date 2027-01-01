//! The few files in Linux's `/proc` that programs look at to learn about the computer and about themselves.

use crate::{memory, win::*};
use std::path::PathBuf;
use std::sync::OnceLock;

/// The program that is running, which Linux calls `/proc/self/exe`.
pub static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

pub fn program() -> String { PROGRAM.get().map_or(String::new(), |p| p.to_string_lossy().into_owned()) }

/// What such a file says, if it's one of those that can be answered.
pub fn text(name: &str) -> Option<String> {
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
                + &line("Max stack size", &crate::STACK_BYTES.to_string(), "unlimited")
                + &line("Max address space", &most, &most)
        }
        _ => return None,
    })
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
}
