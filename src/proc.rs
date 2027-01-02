//! The files in which Linux tells programs about the computer and themselves: `/proc`, some of `/sys`, and the files of
//! `/etc` that depend on where the computer is.

use crate::system::{self, RELEASE, adapters, computer, name_servers};
use crate::{family, files, image, memory, ptys, tree, win::*};
use crate::shared::Process;
use std::sync::LazyLock;

/// What one of those files says now.
pub fn text(name: &str) -> Option<Vec<u8>> {
    let name = name.strip_prefix("/proc/thread-self/").map(|rest| format!("/proc/self/{rest}")).unwrap_or_else(|| {
        let own = name.strip_prefix("/proc/").and_then(|rest| rest.split_once('/')).filter(|(number, _)| number.parse() == Ok(family::number()));
        own.map_or(name.to_string(), |(_, rest)| format!("/proc/self/{rest}"))
    });
    if let Some(of) = name.strip_prefix("/proc/self/") {
        return match of {
            "cmdline" => Some(image::born_with(0)),
            "environ" => Some(image::born_with(1)),
            "auxv" => Some(image::born_with(2)),
            _ => about_self(of).map(String::into_bytes),
        };
    }
    if !["/proc/", "/sys/", "/etc/"].iter().any(|folder| name.starts_with(folder)) { return None; }
    if let Some((number, what)) = number_and_rest(&name) { return about_other(number, what); }
    about_computer(&name).map(String::into_bytes)
}

fn line(name: &str, bytes: u64) -> String { format!("{:<16}{:>8} kB\n", format!("{name}:"), bytes / 1024) }

fn memory_use() -> MemoryUse {
    let mut own = MemoryUse { length: size_of::<MemoryUse>() as u32, ..Default::default() };
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut own, own.length) };
    own
}

/// Of any process: its number, its name, the processes that it belongs to, and what it has used.
struct About { id: u32, name: String, parent: i64, group: i64, session: i64, terminal: u64, state: &'static str, time: [u64; 2], started: u64, memory: MemoryUse, room: u64, stack: u64 }

fn own() -> About {
    About {
        id: family::number(), name: own_name(), parent: family::parent(), group: family::group_of(0), session: family::session_of(0), terminal: ptys::own(), state: "R (running)",
        time: system::time_spent(), started: started(Process::own().started), memory: memory_use(), room: memory::taken(), stack: image::first_rsp(),
    }
}

impl About {
    fn of(other: &family::Other) -> About {
        const MAY_LOOK: u32 = 0x410;
        let mut all = About {
            id: other.number, name: name_in(&other.title), parent: other.parent as i64, group: other.group as i64, session: other.session as i64, terminal: other.terminal,
            state: if other.halted { "T (stopped)" } else { "S (sleeping)" }, time: [0; 2], started: started(other.process.started), memory: MemoryUse::default(), room: 0, stack: 0,
        };
        if let Some(handle) = other.process.open_to(MAY_LOOK) {
            let (mut rest, [user, kernel]) = ([0u64; 2], &mut all.time);
            let [created, ended] = &mut rest;
            unsafe {
                GetProcessTimes(handle, created, ended, kernel, user);
                K32GetProcessMemoryInfo(handle, &mut all.memory, size_of::<MemoryUse>() as u32);
                CloseHandle(handle);
            }
            all.room = all.memory.promised.max(all.memory.now) as u64;
        }
        all
    }

    fn status(&self) -> String {
        let (id, [user, group]) = (self.id, [false, true].map(system::ids));
        let all = |ids: [u32; 3]| format!("{}\t{}\t{}\t{}", ids[0], ids[1], ids[2], ids[1]);
        format!("Name:\t{}\nState:\t{}\nTgid:\t{id}\nPid:\t{id}\nPPid:\t{}\nTracerPid:\t0\nUid:\t{}\nGid:\t{}\n", self.name, self.state, self.parent, all(user), all(group))
            + &line("VmSize", self.room) + &line("VmHWM", self.memory.most as u64) + &line("VmRSS", self.memory.now as u64)
            + &format!("Threads:\t1\nCpus_allowed_list:\t0-{}\n", processors() - 1)
    }

    fn stat(&self) -> String {
        let ([user, kernel], zeros) = (self.time.map(|t| t / 100_000), |n: usize| " 0".repeat(n));
        let terminal = match self.terminal { ptys::NONE => 0, ptys::WINDOW_OF_WINDOWS if ptys::exists(0) => ptys::place(0)[1], ptys::WINDOW_OF_WINDOWS => 0, line => ptys::place(line - 1)[1] };
        let front = ptys::group_in(self.terminal);
        format!("{} ({}) {} {} {} {} {terminal} {front} 4194304 {} 0 0 0 {user} {kernel} 0 0 20 0 1 0 {} {} {} 18446744073709551615 0 0 {}", self.id, self.name, &self.state[..1], self.parent, self.group, self.session, self.memory.faults, self.started, self.room, self.memory.now / 4096, self.stack)
            + &zeros(9) + " 17" + &zeros(14) + "\n"
    }

    fn statm(&self) -> String { format!("{} {} 0 0 0 {1} 0\n", self.room / 4096, self.memory.now / 4096) }
}

/// The number of a process and what the name asks of it.
fn number_and_rest(name: &str) -> Option<(u32, &str)> {
    let (number, what) = name.strip_prefix("/proc/")?.split_once('/')?;
    Some((number.parse().ok()?, what))
}

fn about_other(number: u32, what: &str) -> Option<Vec<u8>> {
    let what = what.strip_prefix(&format!("task/{number}/")).unwrap_or(what);
    if !["cmdline", "comm", "status", "stat", "statm", "cgroup"].contains(&what) { return None; }
    let other = family::other(number)?;
    Some(match what {
        "cmdline" => other.title,
        "comm" => (name_in(&other.title) + "\n").into_bytes(),
        "status" => About::of(&other).status().into_bytes(),
        "stat" => About::of(&other).stat().into_bytes(),
        "statm" => About::of(&other).statm().into_bytes(),
        _ => b"0::/\n".to_vec(),
    })
}

/// The folders in `/proc`, with what is in them and what kind that is.
pub fn folder(name: &str) -> Option<Vec<(String, u8)>> {
    const FILE: u8 = 8;
    const FOLDER: u8 = 4;
    const LINK: u8 = 10;
    const FILES: [&str; 10] = ["cmdline", "cpuinfo", "filesystems", "loadavg", "meminfo", "stat", "uptime", "version", "mounts", "self"];
    const OF_ALL: [&str; 6] = ["cgroup", "cmdline", "comm", "stat", "statm", "status"];
    const OF_OWN: [&str; 8] = ["auxv", "environ", "limits", "maps", "mountinfo", "mounts", "oom_score", "oom_score_adj"];
    let name = name.trim_end_matches('/');
    let all = |names: &[&str], kind: u8| names.iter().map(|name| (name.to_string(), kind)).collect::<Vec<_>>();
    if name == "/proc" {
        let numbers = family::others().into_iter().map(|other| (other.number.to_string(), FOLDER));
        return Some(numbers.chain(FILES.map(|name| (name.to_string(), if matches!(name, "self" | "mounts") { LINK } else { FILE }))).collect());
    }
    if let Some(rest) = name.strip_prefix("/sys/devices/system/cpu") {
        let all = (0..processors()).map(|n| (format!("cpu{n}"), FOLDER));
        if rest.is_empty() { return Some(all.chain(["online", "possible", "present"].map(|name| (name.to_string(), FILE))).collect()); }
        return rest.strip_prefix("/cpu")?.parse().is_ok_and(|n: usize| n < processors()).then(Vec::new);
    }
    if name == "/dev/fd" { return Some(files::numbers().into_iter().map(|n| (n.to_string(), LINK)).collect()); }
    let (who, what) = match name.strip_prefix("/proc/")?.split_once('/') { Some((who, what)) => (who, what), None => (&name[6..], "") };
    let number = if who == "self" || who == "thread-self" { family::number() } else { who.parse().ok()? };
    let is_own = number == family::number();
    if !is_own && family::other(number).is_none() { return None; }
    let task = format!("task/{number}");
    Some(match what {
        "" => [all(&OF_ALL, FILE), all(&["cwd", "exe", "root"], LINK), all(&["fd", "task"], FOLDER), if is_own { [all(&OF_OWN, FILE), all(&["fdinfo"], FOLDER)].concat() } else { vec![] }].concat(),
        "fd" if is_own => files::numbers().into_iter().map(|n| (n.to_string(), LINK)).collect(),
        "fd" => vec![],
        "fdinfo" if is_own => files::numbers().into_iter().map(|n| (n.to_string(), FILE)).collect(),
        "task" => vec![(number.to_string(), FOLDER)],
        _ if what == task => all(&OF_ALL, FILE),
        _ => return None,
    })
}

fn about_self(name: &str) -> Option<String> {
    let own_task = format!("task/{}/", family::number());
    let name = name.strip_prefix(&own_task).unwrap_or(name);
    Some(match name {
        "status" => own().status(),
        "limits" => {
            let line = |name: &str, soft: &str, hard: &str, unit: &str| format!("{name:<26}{soft:<21}{hard:<21}{unit:<10}\n");
            let most = memory::LIMIT.to_string();
            line("Limit", "Soft Limit", "Hard Limit", "Units")
                + &line("Max data size", "unlimited", "unlimited", "bytes")
                + &line("Max stack size", &(*crate::STACK_BYTES).to_string(), "unlimited", "bytes")
                + &line("Max open files", "1024", &files::MOST_NUMBERS.to_string(), "files")
                + &line("Max address space", &most, &most, "bytes")
        }
        "stat" => own().stat(),
        "statm" => own().statm(),
        "comm" => own_name() + "\n",
        "maps" => maps(),
        "cgroup" => "0::/\n".into(),
        "mounts" => mounts(),
        "mountinfo" => mounts().lines().enumerate().map(|(n, line)| { let part: Vec<&str> = line.split(' ').collect(); format!("{} 1 0:{} / {} {} - {} {} {3}\n", n + 20, n + 20, part[1], part[3], part[2], part[0]) }).collect(),
        _ if let Some(number) = name.strip_prefix("fdinfo/") => files::about_number(number.parse().ok()?)?,
        "loginuid" => u32::MAX.to_string(),
        "oom_score_adj" | "oom_score" | "oom_adj" => "0\n".into(),
        _ => return None,
    })
}

fn own_name() -> String { short_name(&system::program()) }

/// Linux keeps 15 bytes of it.
fn short_name(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    String::from_utf8_lossy(&name.as_bytes()[..name.len().min(15)]).into_owned()
}

fn name_in(line: &[u8]) -> String { short_name(String::from_utf8_lossy(line.split(|&c| c == 0).next().unwrap_or_default()).trim_start_matches('-')) }

/// When a program began, in hundredths of a second since the computer did.
fn started(created: u64) -> u64 {
    let mut now = 0u64;
    unsafe {
        GetSystemTimePreciseAsFileTime(&mut now);
        (GetTickCount64() / 10).saturating_sub(now.saturating_sub(created) / 100_000)
    }
}

/// All memory that the program has, as far as it knows. C libraries look for the first thread's stack in here.
fn maps() -> String {
    let mut all: Vec<(u64, u64, &str)> = memory::in_use().into_iter().map(|(start, end)| (start, end, "")).collect();
    let [program, stack] = image::own_memory();
    all.push((program[0], program[1], "program"));
    all.push((stack[0], stack[1], "[stack]"));
    all.sort_unstable();
    let (path, mut text) = (files::linux_name(&system::program()), String::new());
    for (start, end, name) in all.into_iter().filter(|a| a.0 < a.1) {
        let mut at = start;
        while at < end {
            let mut info = MemoryInfo::default();
            if unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MemoryInfo>()) } == 0 { break; }
            let to = (info.at + info.size).min(end);
            let rights = match info.rights & 0xff { _ if info.state != MEM_COMMIT => "---", 1 | 0 => "---", 2 => "r--", 4 | 8 => "rw-", 0x10 | 0x20 => "r-x", _ => "rwx" };
            let name = match name { "program" => path.clone(), "" => image::library_at(at).unwrap_or_default(), other => other.to_string() };
            // The stack grows as far down as its limit, so nothing may seem to lie below it.
            text += &format!("{at:08x}-{to:08x} {rights}p 00000000 00:00 {} {name}\n", if name.is_empty() || name.starts_with('[') { 0 } else { 1 });
            at = to;
        }
    }
    text
}

/// The tree, and every drive.
fn mounts() -> String {
    let mut text = match tree::root() { Some(root) => format!("{} / ntfs rw,relatime 0 0\nproc /proc proc rw,relatime 0 0\n", root[..2].to_uppercase()), None => String::new() };
    let drives = unsafe { GetLogicalDrives() };
    for n in (0..26).filter(|n| drives >> n & 1 != 0) { text += &format!("{}: /{} ntfs rw,relatime 0 0\n", (b'A' + n) as char, (b'a' + n) as char); }
    text
}

fn processors() -> usize { std::thread::available_parallelism().map_or(1, |n| n.get()) }

/// What the processor says about itself: its maker, its name, and its family, model and stepping.
static PROCESSOR: LazyLock<(String, String, [u32; 3])> = LazyLock::new(|| {
    use std::arch::x86_64::__cpuid;
    let text = |words: &[u32]| String::from_utf8_lossy(&words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>()).trim_matches(['\0', ' ']).to_string();
    let (first, about) = (__cpuid(0), __cpuid(1).eax);
    let name: Vec<u32> = (0x8000_0002..=0x8000_0004u32).map(|n| __cpuid(n)).flat_map(|r| [r.eax, r.ebx, r.ecx, r.edx]).collect();
    let (family, model) = (about >> 8 & 15, about >> 4 & 15);
    let is_new = family == 15;
    let numbers = [if is_new { family + (about >> 20 & 255) } else { family }, if is_new || family == 6 { model + (about >> 12 & 0xf0) } else { model }, about & 15];
    (text(&[first.ebx, first.edx, first.ecx]), text(&name), numbers)
});

fn processor_flags() -> String {
    let mut all = vec!["fpu", "tsc", "msr", "cx8", "cmov", "mmx", "fxsr", "sse", "sse2", "syscall", "nx", "lm", "constant_tsc", "nonstop_tsc"];
    macro_rules! flags { ($($name:tt as $shown:literal)*) => { $(if std::arch::is_x86_feature_detected!($name) { all.push($shown); })* } }
    flags!("sse3" as "pni" "pclmulqdq" as "pclmulqdq" "ssse3" as "ssse3" "fma" as "fma" "cmpxchg16b" as "cx16" "sse4.1" as "sse4_1" "sse4.2" as "sse4_2" "movbe" as "movbe" "popcnt" as "popcnt" "aes" as "aes" "xsave" as "xsave" "avx" as "avx" "f16c" as "f16c" "rdrand" as "rdrand" "lzcnt" as "abm" "sse4a" as "sse4a" "bmi1" as "bmi1" "avx2" as "avx2" "bmi2" as "bmi2" "avx512f" as "avx512f" "avx512dq" as "avx512dq" "rdseed" as "rdseed" "adx" as "adx" "avx512ifma" as "avx512ifma" "avx512cd" as "avx512cd" "sha" as "sha_ni" "avx512bw" as "avx512bw" "avx512vl" as "avx512vl" "avx512vbmi" as "avx512vbmi" "gfni" as "gfni" "vaes" as "vaes" "vpclmulqdq" as "vpclmulqdq");
    all.join(" ")
}

fn about_computer(name: &str) -> Option<String> {
    let all = processors();
    Some(match name {
        "/proc/meminfo" => {
            let mut memory = MemoryStatus { length: size_of::<MemoryStatus>() as u32, ..Default::default() };
            unsafe { GlobalMemoryStatusEx(&mut memory) };
            line("MemTotal", memory.total) + &line("MemFree", memory.free) + &line("MemAvailable", memory.free) + &["Buffers", "Cached", "SwapCached", "SwapTotal", "SwapFree", "Shmem", "SReclaimable"].map(|name| line(name, 0)).concat()
        }
        "/proc/cpuinfo" => {
            let ((maker, name, [family, model, stepping]), flags) = (&*PROCESSOR, processor_flags());
            (0..all).map(|n| format!("processor\t: {n}\nvendor_id\t: {maker}\ncpu family\t: {family}\nmodel\t\t: {model}\nmodel name\t: {name}\nstepping\t: {stepping}\nphysical id\t: 0\nsiblings\t: {all}\ncore id\t\t: {n}\ncpu cores\t: {all}\napicid\t\t: {n}\nfpu\t\t: yes\nflags\t\t: {flags}\nclflush size\t: 64\ncache_alignment\t: 64\naddress sizes\t: 48 bits physical, 48 bits virtual\n\n")).collect()
        }
        "/proc/stat" => {
            const TIMES_OF_PROCESSORS: u32 = 8;
            // For each one: idle, kernel and user time, and three more numbers.
            let (mut times, mut now) = (vec![[0u64; 6]; all], 0u64);
            unsafe {
                NtQuerySystemInformation(TIMES_OF_PROCESSORS, times.as_mut_ptr().cast(), (all * 48) as u32, std::ptr::null_mut());
                GetSystemTimePreciseAsFileTime(&mut now);
            }
            // Windows counts idle time as its own.
            let row = |name: String, times: &[[u64; 6]]| {
                let [idle, kernel, user] = [0, 1, 2].map(|which| times.iter().map(|one| one[which]).sum::<u64>() / 100_000);
                format!("{name} {user} 0 {} {idle} 0 0 0 0 0 0\n", kernel.saturating_sub(idle))
            };
            let began = (now / 10_000_000).saturating_sub(11_644_473_600 + unsafe { GetTickCount64() } / 1000);
            row("cpu ".into(), &times) + &(0..all).map(|n| row(format!("cpu{n}"), &times[n..=n])).collect::<String>() + &format!("intr 0\nctxt 0\nbtime {began}\nprocesses 1\nprocs_running 1\nprocs_blocked 0\n")
        }
        "/proc/uptime" => { let ms = unsafe { GetTickCount64() }; format!("{0}.{1:02} {0}.{1:02}\n", ms / 1000, ms % 1000 / 10) }
        "/proc/loadavg" => format!("0.00 0.00 0.00 1/1 {}\n", family::number()),
        "/proc/version" => format!("Linux version {RELEASE} (on Windows)\n"),
        "/proc/mounts" => mounts(),
        "/proc/filesystems" => "nodev\tproc\n\tntfs\n".into(),
        "/proc/cmdline" => "\n".into(),
        "/proc/sys/kernel/ostype" => "Linux\n".into(),
        "/proc/sys/kernel/osrelease" => format!("{RELEASE}\n"),
        "/proc/sys/kernel/hostname" | "/etc/hostname" => computer() + "\n",
        "/proc/sys/kernel/pid_max" => "4194304\n".into(),
        "/proc/sys/kernel/threads-max" => "1000000\n".into(),
        "/proc/sys/kernel/ngroups_max" => "65536\n".into(),
        "/proc/sys/kernel/cap_last_cap" => "40\n".into(),
        "/proc/sys/kernel/overflowuid" | "/proc/sys/kernel/overflowgid" => "65534\n".into(),
        "/proc/sys/kernel/random/uuid" => new_id() + "\n",
        "/proc/sys/kernel/random/boot_id" => { static BOOT: LazyLock<String> = LazyLock::new(new_id); BOOT.clone() + "\n" }
        "/proc/sys/vm/overcommit_memory" => "1\n".into(),
        "/proc/sys/vm/max_map_count" => "1048576\n".into(),
        "/proc/sys/fs/file-max" | "/proc/sys/fs/nr_open" => "1048576\n".into(),
        "/proc/sys/fs/inotify/max_user_watches" | "/proc/sys/fs/inotify/max_user_instances" => "1048576\n".into(),
        "/proc/sys/fs/inotify/max_queued_events" => "16384\n".into(),
        "/proc/sys/fs/pipe-max-size" => "1048576\n".into(),
        "/proc/sys/net/core/somaxconn" => "4096\n".into(),
        "/sys/devices/system/cpu/online" | "/sys/devices/system/cpu/possible" | "/sys/devices/system/cpu/present" => format!("0-{}\n", all - 1),
        "/sys/kernel/mm/transparent_hugepage/enabled" => "always madvise [never]\n".into(),
        // Some systems come without one, or with an empty file that they fill when they start.
        "/etc/machine-id" if tree::root().is_none_or(|root| std::fs::metadata(std::path::Path::new(root).join("etc").join("machine-id")).map_or(0, |about| about.len()) == 0) => own_id("machine") + "\n",
        "/etc/resolv.conf" => name_servers(&adapters()).iter().map(|server| format!("nameserver {server}\n")).collect(),
        "/etc/hosts" => {
            let own = std::env::var("SystemRoot").ok().and_then(|root| std::fs::read(format!("{root}\\System32\\drivers\\etc\\hosts")).ok());
            format!("127.0.0.1 localhost\n::1 localhost\n{}", String::from_utf8_lossy(&own.unwrap_or_default()).replace('\r', ""))
        }
        _ => return None,
    })
}

/// A number that only this computer has, and always the same. It's made from the one that Windows gave the computer, which
/// nobody can tell from it.
fn own_id(purpose: &str) -> String {
    const LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const IS_TEXT: u32 = 2;
    let (mut value, mut size) = ([0u16; 64], 128);
    unsafe { RegGetValueW(LOCAL_MACHINE, wide(r"SOFTWARE\Microsoft\Cryptography").as_ptr(), wide("MachineGuid").as_ptr(), IS_TEXT, std::ptr::null_mut(), value.as_mut_ptr().cast(), &mut size) };
    let all = format!("rattle-win {purpose} {} {}", computer(), String::from_utf16_lossy(&value));
    let [a, b] = crate::known::mix(all.as_bytes(), [0; 2]);
    format!("{a:016x}{b:016x}")
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    unsafe { BCryptGenRandom(0, bytes.as_mut_ptr(), 16, 2) };
    (bytes[6], bytes[8]) = (bytes[6] & 15 | 0x40, bytes[8] & 0x3f | 0x80);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

/// The devices in `/dev`: the permissions, the number of the file, and what Linux calls the device.
pub const DEVICES: [(&str, u32, [u64; 2]); 8] = [
    ("null", 0o666, [4, 0x103]), ("zero", 0o666, [5, 0x105]), ("full", 0o666, [6, 0x107]), ("random", 0o666, [7, 0x108]),
    ("urandom", 0o666, [8, 0x109]), ("tty", 0o666, [11, 0x500]), ("ptmx", 0o666, [2, 0x502]), ("dxg", 0o666, [12, 0xa7d]),
];

pub fn device(name: &str) -> Option<(u32, [u64; 2])> {
    const IS_DEVICE: u32 = 0o020000;
    let name = name.strip_prefix("/dev/")?;
    if name == "pts/ptmx" { return Some((IS_DEVICE, ptys::place_of_maker())); }
    if let Some(number) = name.strip_prefix("pts/") { return number.parse().ok().filter(|&n| ptys::exists(n)).map(|n| (IS_DEVICE | 0o620, ptys::place(n))); }
    DEVICES.iter().find(|d| d.0 == name).map(|d| (IS_DEVICE | d.1, d.2))
}

/// The number of an open file, if the name stands for one.
pub fn number_in(name: &str) -> Option<u64> {
    match name { "/dev/stdin" => return Some(0), "/dev/stdout" => return Some(1), "/dev/stderr" => return Some(2), _ => {} }
    let own = || { let (who, rest) = name.strip_prefix("/proc/")?.split_once('/')?; (who == "self" || who == "thread-self" || who.parse() == Ok(family::number())).then_some(rest)?.strip_prefix("fd/") };
    name.strip_prefix("/dev/fd/").or_else(own)?.parse().ok()
}

/// The places in `/proc` that are links, such as to the files that the program has open.
pub fn link(name: &str) -> Option<String> {
    match name { "/dev/fd" => return Some("/proc/self/fd".into()), "/dev/stdin" | "/dev/stdout" | "/dev/stderr" => return Some(format!("/proc/self/fd/{}", number_in(name)?)), _ => {} }
    let rest = name.strip_prefix("/proc/")?;
    if rest == "self" { return Some(family::number().to_string()); }
    if rest == "mounts" { return Some("self/mounts".into()); }
    let (who, what) = rest.split_once('/')?;
    if who != "self" && who != "thread-self" && who.parse() != Ok(family::number()) { return None; }
    match what {
        "exe" => Some(files::linux_name(&system::program())),
        "cwd" => std::env::current_dir().ok().map(|folder| files::linux_name(&folder.to_string_lossy())),
        "root" => Some("/".into()),
        _ => files::describe_number(what.strip_prefix("fd/")?.parse().ok()?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(name: &str) -> String { String::from_utf8(text(name).unwrap()).unwrap() }

    #[test]
    fn memory_is_reported_in_the_linux_form() {
        let number = |file: &str, name: &str| -> u64 {
            let text = read(file);
            let line = text.lines().find(|l| l.starts_with(name)).unwrap();
            line.strip_prefix(name).unwrap().trim().strip_suffix(" kB").unwrap().parse().unwrap()
        };
        let (total, free, own) = (number("/proc/meminfo", "MemTotal:"), number("/proc/meminfo", "MemAvailable:"), number("/proc/self/status", "VmRSS:"));
        assert!(0 < own && own < total && free <= total);
        assert!(text("/proc/self/nothing").is_none() && text("/home/x").is_none());
    }

    #[test]
    fn what_programs_take_apart_has_the_right_form() {
        // Linux has 52 fields here, and the second may have spaces.
        assert_eq!(read("/proc/self/stat").rsplit(')').next().unwrap().split_whitespace().count(), 50);
        assert_eq!(read("/proc/cpuinfo").matches("processor\t: ").count(), processors());
        assert_eq!(read("/proc/stat").lines().filter(|l| l.starts_with("cpu")).count(), processors() + 1);
        assert_eq!(read("/proc/sys/kernel/random/uuid").trim().len(), 36);
        assert!(read("/etc/machine-id").len() == 33 && read("/etc/machine-id") == read("/etc/machine-id"));
        assert_eq!(read(&format!("/proc/{}/comm", family::number())), read("/proc/self/comm"));
        assert!(read("/proc/mounts").contains("C: /c ntfs"));
    }

    #[test]
    fn names_of_computers_can_be_looked_up() {
        assert!(read("/etc/resolv.conf").lines().all(|l| l.strip_prefix("nameserver ").is_some_and(|a| a.parse::<std::net::IpAddr>().is_ok())));
        assert!(read("/etc/hosts").starts_with("127.0.0.1 localhost\n"));
    }
}
