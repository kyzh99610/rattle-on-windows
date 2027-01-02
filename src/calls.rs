//! What each Linux system call does on Windows. A negative result is a Linux error number.

use crate::files::{self, HERE};
use crate::signals::{self, EINTR, RESTARTS, Sender};
use crate::{alarms, context::Context, events, family, image, memory, net, rules, segments, system, watches, win::*};
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

pub fn is_traced() -> bool {
    static TRACED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("RATTLE_WIN_TRACE").is_some());
    *TRACED
}

/// How often each call was made, and how many microseconds all of them took.
static SPENT: [[AtomicU64; 2]; 512] = [const { [const { AtomicU64::new(0) }; 2] }; 512];

pub fn is_counted() -> bool {
    static COUNTS: LazyLock<bool> = LazyLock::new(|| std::env::var_os("RATTLE_WIN_TRACE").is_some_and(|how| how == "now"));
    *COUNTS
}

/// The calls that took the longest since the last time that somebody asked.
pub fn what_took_long() -> String {
    let mut all: Vec<(u64, u64, usize)> = SPENT.iter().enumerate().map(|(call, [count, time])| (time.swap(0, SeqCst), count.swap(0, SeqCst), call)).filter(|one| one.1 != 0).collect();
    all.sort_unstable_by(|a, b| b.cmp(a));
    all.iter().take(24).map(|(time, count, call)| format!("  call {call}: {count} times, {} ms\n", time / 1000)).collect()
}

/// With a 2 it tells of each call when it begins too, which shows the one that never ends. With `main` it does so for
/// the first thread of each process only, as all threads of a large program take too long to tell of. With `now` it
/// tells of none, but says every five seconds what each thread is doing.
fn shows(begins: bool, call: u64) -> bool {
    static HOW: LazyLock<String> = LazyLock::new(|| std::env::var("RATTLE_WIN_TRACE").unwrap_or_default());
    is_traced() && match HOW.as_str() { "main" => crate::FIRST_THREAD.get() == Some(&unsafe { GetCurrentThreadId() }), "now" => false, "2" => true, _ => !begins || matches!(call, 7 | 23 | 35 | 202 | 230 | 232 | 270 | 271 | 281 | 441) }
}

pub unsafe fn get<T: Copy>(at: u64) -> T { unsafe { (at as *const T).read_unaligned() } }
pub unsafe fn put<T>(at: u64, value: T) { unsafe { (at as *mut T).write_unaligned(value) } }

#[unsafe(no_mangle)]
unsafe extern "C" fn rw_syscall(context: *mut Context) {
    let c = unsafe { &mut *context };
    // A call loses these two on Linux.
    (c.rcx, c.r11) = (c.rip, c.flags);
    const LEAVES_HANDLER: u64 = 15;
    while c.rax == LEAVES_HANDLER || !unsafe { one_call(c) } {
        if c.rax == LEAVES_HANDLER && !unsafe { signals::leave_handler(c) } { return; }
    }
}

/// Returns false if the call has to start again.
unsafe fn one_call(c: &mut Context) -> bool {
    let (call, args) = (c.rax, [c.rdi, c.rsi, c.rdx, c.r10, c.r8, c.r9]);
    if call == 158 && args[0] == 0x1002 { c.set_pointer(args[1]); }
    if call == 158 && args[0] == 0x1001 { c.set_second_pointer(args[1]); }
    if call == 218 { c.clears = args[0]; }
    // A thread can't lose the stack that it still runs on, so that waits until it ends.
    if call == 11 && (args[0]..args[0].saturating_add(args[1])).contains(&c.rsp) {
        (c.freed, c.rax) = ([args[0], args[1]], 0);
        return true;
    }
    if matches!(call, 60 | 231) && c.newborn.is_some() {
        c.rax = family::child_ends(c, args[0] as u32) as u64;
        return true;
    }
    if call == 60 {
        unsafe { Context::exit_thread(c) };
    }
    let began = is_counted().then(Instant::now);
    if shows(true, call) { eprintln!("[{} call {call} {args:x?} … at {}, rsp {:#x}]", unsafe { GetCurrentThreadId() }, image::place_of(c.rip), c.rsp); }
    let result = unsafe { answer(c, call, args) };
    if let Some(began) = began && let Some([count, time]) = SPENT.get(call as usize) {
        count.fetch_add(1, SeqCst);
        time.fetch_add(began.elapsed().as_micros() as u64, SeqCst);
    }
    if result == events::EPIPE {
        const NO_SIGNAL: u64 = 0x4000;
        let (target, flags) = match call { 1 | 18 | 20 | 40 | 296 | 328 => (args[0], 0), 44 => (args[0], args[3]), 46 => (args[0], args[2]), 307 => (args[0], args[3]), 275 => (args[2], 0), 276 => (args[1], 0), _ => (0, NO_SIGNAL) };
        if flags & NO_SIGNAL == 0 && files::signals_end(target) { signals::pipe_broke(); }
    }
    if shows(false, call) {
        let name = match call { 2 | 4 | 6 | 21 | 76 | 80 | 82..=90 | 137 => args[0], 257 | 258 | 262..=265 | 267..=269 | 280 | 316 | 332 | 439 | 452 => args[1], 266 => args[2], _ => 0 };
        let name = if name == 0 { String::new() } else { format!(" {:?}", unsafe { std::ffi::CStr::from_ptr(name as *const _) }) };
        eprintln!("[{} call {call} {args:x?}{name} = {result}]", unsafe { GetCurrentThreadId() });
    }
    if result == RESTARTS { return unsafe { signals::deliver(c, Some(call)) }; }
    c.rax = result as u64;
    true
}

unsafe fn answer(c: &mut Context, call: u64, [a, b, d, e, f, g]: [u64; 6]) -> i64 {
    unsafe {
        match call {
            0 => files::read(a, b, d),
            1 => files::write(a, b, d),
            2 => files::open_new(HERE, a, b, d),
            3 => files::close(a),
            4 => files::stat(HERE, a, b, true),
            6 => files::stat(HERE, a, b, false),
            5 => files::fstat(a, b),
            7 => events::poll(a, b, events::after(d as i32 as i64)),
            8 => files::seek(a, b as i64, d as u32),
            9 if e & 0x10_0020 == 0x10_0020 && a != 0 => memory::map_at(a, b, d),
            9 if e & 0x31 == 0x21 => memory::map_shared(b, d),
            9 if e & 0x20 != 0 && e & 0x10 == 0 => memory::map(a, b, d),
            9 if e & 0x20 != 0 => memory::map_over(a, b, d),
            9 => memory::map_file(a, b, d, e, f, g),
            10 => memory::protect(a, b, d),
            11 => memory::unmap(a, b),
            12 => 0x1_0000, // Never what was asked for, and then C takes its memory from `mmap`.
            13 => signals::set_action(a, b, d, e),
            14 if a <= 2 => signals::set_mask(a, b, d, e),
            14 => if b == 0 || image::on_main_stack(b) { -22 } else { -14 },
            16 => files::device_control(a, b as u32 as u64, d),
            17 => files::read_at(a, b, d, e),
            18 => files::write_at(a, b, d, e),
            19 => files::read_parts(a, b, d),
            20 => files::write_parts(a, b, d),
            21 => files::access(HERE, a, b),
            22 => events::make_pipe(a, 0),
            23 => select(a, [b, d, e], f, true),
            24 => { SwitchToThread(); 0 }
            25 => memory::remap(a, b, d, e & 1 != 0),
            26 => memory::sync(a, b),
            27 => memory::is_there(a, b, d),
            28 => memory::advise(a, b, d),
            32 => files::copy_from(a, 0, false),
            33 => files::copy_to(a, b, false),
            34 => signals::pause(),
            35 => sleep(1, 0, a, b),
            36 => alarms::tell(a, b),
            37 => alarms::ring_once(a),
            38 => alarms::set(a, b, d),
            39 => family::own_number() as i64,
            40 => files::send_file(a, b, d, e),
            41 => net::socket(a as i32, b as i32, d as i32),
            42 => net::connect(a, b, d as i32),
            43 => net::accept(a, b, d, 0),
            44 => net::send_to(a, b, d, e, f, g as i32),
            45 => net::receive_from(a, b, d, e, f, g),
            46 => net::send_message(a, b, d),
            47 => net::receive_message(a, b, d),
            299 => net::receive_many(a, b, d, e, f),
            307 => net::many(d, b, |at, _| net::send_message(a, at, e)),
            48 => net::shutdown(a, b as i32),
            49 => net::bind(a, b, d as i32),
            50 => net::listen(a, b as i32),
            51 => net::name(a, b, d, getsockname),
            52 => net::name(a, b, d, getpeername),
            53 => events::make_pair(a, b, e),
            54 => net::set_option(a, b, d, e, f as i32),
            55 => net::get_option(a, b, d, e, f),
            56 if a & 0x1_0100 == 0x1_0100 => c.spawn(a, b, d, e, f).map_or(-11, i64::from),
            // Nobody gets a namespace of its own here. Programs that want to shut others in hear it as they would in a container.
            56 if a & 0x7e02_0000 != 0 => -1,
            56 => family::divide(c, a, b, d, e, f),
            57 => family::divide(c, 0, 0, 0, 0, 0),
            58 => family::divide(c, 0x4100, 0, 0, 0, 0),
            59 => family::execute(c, HERE, a, b, d, false),
            61 => family::wait(a as i32, b, d, e),
            62 => family::kill(a as i32, b),
            63 => system::name(a),
            72 => files::control(a, b, d),
            73 => files::lock(a, b),
            74 | 75 => files::sync(a),
            76 => files::truncate_path(a, b),
            77 => files::truncate(a, b),
            79 => files::current_folder(a, b),
            80 => files::enter_folder(a),
            81 => files::enter_open_folder(a),
            82 => files::rename(HERE, a, HERE, b, 0),
            83 => files::make_folder(HERE, a, b),
            84 => files::remove(HERE, a, true),
            86 => files::link(HERE, a, HERE, b),
            87 => files::remove(HERE, a, false),
            29 => segments::get(a, b, d),
            30 => segments::attach(a, b, d),
            31 => segments::control(a, b, d),
            67 => segments::detach(a),
            88 => files::symbolic_link(a, HERE, b),
            89 => files::read_link(HERE, a, b, d),
            90 => files::set_mode(HERE, a, b),
            91 => files::set_open_mode(a, b, false),
            95 => UMASK.swap(a as u32 & 0o777, SeqCst) as i64,
            96 => time_of_day(a, b),
            97 => { put(b, limit(a)); 0 }
            98 => system::usage(b),
            99 => system_information(a),
            100 => system::times(a),
            102 | 104 | 107 | 108 => system::ids(call == 104 || call == 108)[(call > 104) as usize] as i64,
            105 | 106 => system::become_one(call == 106, [a; 3], true),
            113 | 114 => system::become_one(call == 114, [a, b, b], false),
            117 | 119 => system::become_one(call == 119, [a, b, d], false),
            92..=94 | 260 => system::give_away(call, [a, b, d, e, f]),
            116 => if system::ids(false)[1] == 0 { 0 } else { -1 },
            122 | 123 => system::ids(call == 123)[1] as i64,
            109 => family::set_group(a, b),
            110 => family::parent(),
            111 => family::group_of(0),
            112 => family::start_session(),
            121 => family::group_of(a),
            124 => family::session_of(a),
            115 => { if a as u32 > 0 { put(b, system::ids(true)[1]); } 1 }
            118 | 120 => { for (to, id) in [a, b, d].into_iter().zip(system::ids(call == 120)) { put(to, id); } 0 }
            125 => rights(a, b),
            126 => if system::ids(false)[1] == 0 { 0 } else { -1 },
            // What only root may do, and nobody can here: other roots, disks, clocks, and looking into other programs.
            101 | 155 | 161 | 163 | 165..=168 | 170..=173 | 179 | 227 | 272 | 304 | 308 | 321 => -1,
            // How much of something the program may take, or how important it is. Nothing here counts that.
            141 | 142 | 144 | 149..=152 | 203 | 251 | 325 => 0,
            252 => 4 << 13,
            // Notes beside files. Windows keeps them another way.
            188..=199 => -95,
            127 => { put(a, signals::pending()); 0 }
            128 => match events::after_span(d) { Ok(end) => signals::wait_for(a, b, end), Err(error) => error },
            129 if a as u32 == family::number() => signals::raise_with(b, d, None),
            130 => signals::with_mask(c, a, b, signals::pause),
            131 => signals::set_stack(c, a, b),
            132 | 235 | 261 => old_times(call, a, b, d),
            133 => files::make_node(HERE, a, b),
            259 => files::make_node(a, b, d),
            137 => files::disk_of_path(a, b),
            138 => files::disk_of_open(a, b),
            140 => 20,
            143 => { put(b, 0u32); 0 }
            145 => 0,
            146 | 147 if matches!(a, 1 | 2) => if call == 146 { 99 } else { 1 },
            146 | 147 => if matches!(a, 0 | 3 | 5) { 0 } else { -22 },
            157 => own_settings(c, a, b, d),
            158 if matches!(a, 0x1001 | 0x1002) => 0,
            158 if a == 0x1003 => { put(b, c.pointer); 0 }
            158 if a == 0x1004 => { put(b, c.second_pointer); 0 }
            162 => 0,
            187 | 221 | 277 => if files::find(a).is_some() { 0 } else { -9 },
            186 | 218 => thread() as i64,
            200 => signals::raise(b, Sender::Thread, Some(a as u32)),
            201 => { let mut now = [0u64; 2]; clock(0, now.as_mut_ptr() as u64); if a != 0 { put(a, now[0]); } now[0] as i64 }
            222..=226 => alarms::control(call, [a, b, d, e]),
            234 => signals::raise(d, Sender::Thread, Some(b as u32)),
            202 => futex(a, b & 127, d as u32, e, b & 256 != 0, b & 128 == 0 && memory::is_shared(a)),
            204 => affinity(b, d),
            213 => if a as i32 > 0 { events::make_epoll(0) } else { -22 },
            217 => files::read_folder(a, b, d),
            228 => clock(a, b),
            229 => match a { 0..=1 | 4..=7 => { if b != 0 { put(b, [0u64, 100]); } 0 } _ => -22 },
            230 => sleep(a, b, d, e),
            231 => signals::exit(a as u32 & 0xff),
            232 => events::epoll_wait(a, b, d, events::after(e as i32 as i64)),
            281 => signals::with_mask(c, f, g, || events::epoll_wait(a, b, d, events::after(e as i32 as i64))),
            233 => events::epoll_control(a, b, d, e),
            247 => family::wait_for(a, b, d, e, f),
            257 => files::open_new(a, b, d, e),
            85 => files::open_new(HERE, a, 0o1101, b),
            258 => files::make_folder(a, b, d),
            262 => files::stat_at(a, b, d, e),
            263 => files::remove(a, b, d & 0x200 != 0),
            264 => files::rename(a, b, d, e, 0),
            265 => files::link(a, b, d, e),
            266 => files::symbolic_link(a, b, d),
            267 => files::read_link(a, b, d, e),
            452 if e & 0x1000 != 0 && get::<u8>(b) == 0 => files::set_open_mode(a, d, true),
            268 | 452 => files::set_mode(a, b, d),
            269 | 439 => files::access(a, b, d),
            270 => {
                let [mask, size] = if g == 0 { [0; 2] } else { get(g) };
                signals::with_mask(c, mask, size, || select(a, [b, d, e], f, false))
            }
            253 => events::make_watches(0),
            254 => watches::add(a, b, d),
            255 => watches::remove(a, b),
            271 => match events::after_span(d) { Ok(end) => signals::with_mask(c, e, f, || events::poll(a, b, end)), Err(error) => error },
            // Locks that a thread holds when it ends. What ends here, ends as a whole.
            273 => 0,
            275 => files::splice(a, b, d, e, f, g),
            276 => events::copy_between(a, b, d, e),
            280 => files::set_times(a, b, if d == 0 { None } else { Some(get(d)) }, e & 0x100 == 0),
            282 => events::make_signals(a, b, d, 0),
            283 => events::make_timer(a, b),
            284 => events::make_counter(a, 0),
            285 => files::allocate(a, b, d, e),
            286 => events::set_timer(a, b, d, e),
            287 => events::tell_timer(a, b),
            288 => net::accept(a, b, d, e as i32),
            289 => events::make_signals(a, b, d, e),
            290 => events::make_counter(a, b),
            291 => events::make_epoll(a),
            292 => if a as u32 == b as u32 || d & !0o200_0000 != 0 { -22 } else { files::copy_to(a, b, d != 0) },
            293 => events::make_pipe(a, b),
            294 => events::make_watches(a),
            297 if a as u32 == family::number() => signals::raise_with(d, e, Some(b as u32)),
            302 => { if e != 0 { let old = limit(b); if d != 0 { let done = set_limit(b, d); if done != 0 { return done; } } put(e, old); 0 } else if d != 0 { set_limit(b, d) } else { 0 } }
            160 => set_limit(a, b),
            295 => files::parts_at(a, b, d, e, files::read_at),
            296 => files::parts_at(a, b, d, e, files::write_at),
            306 => if files::find(a).is_some() { 0 } else { -9 },
            309 => { if a != 0 { put(a, GetCurrentProcessorNumber()); } if b != 0 { put(b, 0u32); } 0 }
            316 => files::rename(a, b, d, e, f),
            318 => if b == 0 { 0 } else { system::random(std::slice::from_raw_parts_mut(a as *mut u8, b.min(1 << 31) as usize)) },
            319 => files::memory_file(b),
            322 => family::execute(c, a, b, d, e, f & 0x1000 != 0),
            326 => files::copy_range(a, b, d, e, f, g),
            327 if e as i64 == -1 => files::read_parts(a, b, d),
            327 => files::parts_at(a, b, d, e, files::read_at),
            328 if e as i64 == -1 => files::write_parts(a, b, d),
            324 => order_memory(a),
            328 => files::parts_at(a, b, d, e, files::write_at),
            332 => files::statx(a, b, d, f),
            424 => family::kill_by(a, b, e),
            434 => family::open_ending(a as i32, b),
            436 => files::close_range(a, b, d),
            441 => match events::after_span(e) { Ok(end) => signals::with_mask(c, f, g, || events::epoll_wait(a, b, d, end)), Err(error) => error },
            _ => {
                if is_traced() { eprintln!("[call {call} isn't supported]"); }
                -38
            }
        }
    }
}

/// The first thread has the number of the process.
fn thread() -> u32 {
    let (own, process) = (unsafe { GetCurrentThreadId() }, family::number());
    if crate::FIRST_THREAD.get() == Some(&own) { process } else { own }
}

/// The permissions that new files would lack on Linux. Here it's only remembered.
pub static UMASK: AtomicU32 = AtomicU32::new(0o022);

/// `select` takes microseconds and tells how much time was left. `pselect6` takes nanoseconds.
unsafe fn select(count: u64, sets: [u64; 3], timeout: u64, is_old: bool) -> i64 {
    unsafe {
        let Some([seconds, part]) = (timeout != 0).then(|| get::<[u64; 2]>(timeout)) else { return events::select(count, sets, None) };
        let nanoseconds = if is_old { part.saturating_mul(1000) } else { part };
        if seconds > 1 << 40 || nanoseconds >= 1_000_000_000 { return -22; }
        let end = Instant::now().checked_add(Duration::new(seconds, nanoseconds as u32));
        let result = events::select(count, sets, end);
        if is_old && result >= 0 {
            let left = end.map_or(Duration::ZERO, |e| e.saturating_duration_since(Instant::now()));
            put(timeout, [left.as_secs(), left.subsec_micros() as u64]);
        }
        result
    }
}

/// If a signal ends this, it says in `left` how long it should still have been.
unsafe fn sleep(which: u64, flags: u64, at: u64, left: u64) -> i64 {
    const ABSOLUTE: u64 = 1;
    let mut now = [0u64; 2];
    unsafe {
        if at == 0 { return -14; }
        if clock(which, now.as_mut_ptr() as u64) != 0 { return -22; }
        let end = match events::after_span(at) {
            Err(error) => return error,
            Ok(_) if flags & ABSOLUTE != 0 => {
                let span = |[s, n]: [u64; 2]| Duration::new(s, n as u32);
                Instant::now() + span(get(at)).saturating_sub(span(now))
            }
            Ok(end) => end.unwrap_or_else(|| Instant::now() + Duration::from_secs(1 << 40)),
        };
        if events::sleep_until(end) { return 0; }
        let rest = end.saturating_duration_since(Instant::now());
        if flags & ABSOLUTE == 0 && left != 0 { put(left, [rest.as_secs(), rest.subsec_nanos() as u64]); }
        EINTR
    }
}

unsafe fn time_of_day(to: u64, zone: u64) -> i64 {
    let mut now = [0u64; 2];
    unsafe {
        clock(0, now.as_mut_ptr() as u64);
        if to != 0 { put(to, [now[0], now[1] / 1000]); }
        if zone != 0 { put(zone, 0u64); }
    }
    0
}

/// `utime`, `utimes` and `futimesat`, which have whole seconds or microseconds.
unsafe fn old_times(call: u64, a: u64, b: u64, d: u64) -> i64 {
    unsafe {
        let (folder, name, at) = if call == 261 { (a, b, d) } else { (HERE, a, b) };
        let times = match (at, call) {
            (0, _) => None,
            (_, 132) => Some(get::<[i64; 2]>(at).map(|seconds| [seconds, 0])),
            _ => Some(get::<[[i64; 2]; 2]>(at).map(|[seconds, micros]| [seconds, micros.saturating_mul(1000)])),
        };
        files::set_times(folder, name, times, true)
    }
}

/// The part of `prctl` that is about a thread's name and about what a program may become.
unsafe fn own_settings(c: &mut Context, what: u64, value: u64, size: u64) -> i64 {
    static NO_NEW_RIGHTS: AtomicU32 = AtomicU32::new(0);
    const GET_AUXV: u64 = 0x4155_5856;
    unsafe {
        match what {
            // What becomes of the program when the one that started it ends.
            1 => 0,
            2 => { put(value, 0u32); 0 }
            GET_AUXV => { let all = image::born_with(2); std::ptr::copy_nonoverlapping(all.as_ptr(), value as *mut u8, all.len().min(size as usize)); all.len() as i64 }
            // Whether the program could have each of root's rights.
            23 => if value <= 40 { 1 } else { -22 },
            24 => 0,
            3 => 1,
            4 => if value <= 1 { 0 } else { -22 },
            15 => {
                let text = std::ffi::CStr::from_ptr(value as *const _).to_bytes();
                c.name = [0; 16];
                c.name[..text.len().min(15)].copy_from_slice(&text[..text.len().min(15)]);
                0
            }
            16 => { put(value, c.name); 0 }
            38 => { NO_NEW_RIGHTS.store(1, SeqCst); 0 }
            39 => NO_NEW_RIGHTS.load(SeqCst) as i64,
            _ => -22,
        }
    }
}

/// `capget`. Root has all rights, and others have none.
unsafe fn rights(header: u64, to: u64) -> i64 {
    const NEWEST: u32 = 0x2008_0522;
    unsafe {
        let version = get::<u32>(header);
        if !matches!(version, 0x1998_0330 | 0x2007_1026 | NEWEST) { put(header, NEWEST); return if to == 0 { 0 } else { -22 }; }
        if to == 0 { return 0; }
        let [low, high] = if system::ids(false)[1] == 0 { [u32::MAX, 0x1ff] } else { [0; 2] };
        put(to, [low, low, 0]);
        if version != 0x1998_0330 { put(to + 12, [high, high, 0]); }
        0
    }
}

/// Reads a Linux `timespec`, rounded up.
unsafe fn milliseconds(at: u64) -> Option<u32> {
    if at == 0 { return None; }
    let [seconds, nanoseconds] = unsafe { get::<[u64; 2]>(at) };
    Some(seconds.saturating_mul(1000).saturating_add(nanoseconds.div_ceil(1_000_000)).min(u32::MAX as u64 - 1) as u32)
}

unsafe fn futex(word: u64, operation: u64, value: u32, timeout: u64, realtime: bool, is_shared: bool) -> i64 {
    const WAIT: u64 = 0;
    const WAKE: u64 = 1;
    const REQUEUE: u64 = 3;
    const WAIT_BITSET: u64 = 9;
    const WAKE_BITSET: u64 = 10;
    unsafe {
        match operation {
            WAIT | WAIT_BITSET => {
                let word = word as *const u32;
                if std::ptr::read_volatile(word) != value { return -11; }
                let limit = if operation == WAIT { milliseconds(timeout) } else { until(timeout, realtime) };
                if is_shared { return wait_for_others(word, value, limit); }
                let Some(limit) = limit else {
                    if signals::interrupts() { return RESTARTS; }
                    if let Some(_waits) = signals::waiting_at(word) { WaitOnAddress(word, &value, 4, u32::MAX); }
                    return if signals::interrupts() { RESTARTS } else { 0 };
                };
                // Windows may give up a clock tick early, and Linux never does.
                let end = Instant::now() + Duration::from_millis(limit as u64);
                loop {
                    let left = end.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000);
                    if left == 0 { return -110; }
                    if signals::interrupts() { return EINTR; }
                    let Some(_waits) = signals::waiting_at(word) else { continue };
                    if WaitOnAddress(word, &value, 4, left as u32) != 0 { return if signals::interrupts() { EINTR } else { 0 }; }
                }
            }
            // Windows doesn't say how many threads woke, and Rattle's runtime doesn't ask.
            WAKE | WAKE_BITSET if value >= 64 => { WakeByAddressAll(word as *const u32); 0 }
            // Instead of moving waiting threads to another word, this wakes them. They all look again what they waited for.
            REQUEUE => { WakeByAddressAll(word as *const u32); 0 }
            WAKE | WAKE_BITSET => { for _ in 0..value { WakeByAddressSingle(word as *const u32); } 0 }
            6 | 8 | 13 => take_lock(&*(word as *const AtomicU32), operation == 8, if timeout == 0 { None } else { until(timeout, operation == 6 || realtime) }, is_shared),
            7 => {
                let (word, own) = (&*(word as *const AtomicU32), thread());
                if word.load(SeqCst) & LOCK_OWNER != own { return -1; }
                word.store(0, SeqCst);
                WakeByAddressSingle(word.as_ptr());
                0
            }
            _ => -38,
        }
    }
}

const LOCK_OWNER: u32 = 0x3fff_ffff;

/// Takes a lock that says who has it. Linux also lends its owner the importance of those who wait, which Windows does by
/// itself for threads that don't get to run.
fn take_lock(word: &AtomicU32, only_tries: bool, limit: Option<u32>, is_shared: bool) -> i64 {
    const WAITERS: u32 = 1 << 31;
    let (own, end) = (thread(), limit.map(|ms| Instant::now() + Duration::from_millis(ms as u64)));
    let mut others = 0;
    loop {
        let now = word.load(SeqCst);
        if now & LOCK_OWNER == 0 {
            if word.compare_exchange(now, now & WAITERS | others | own, SeqCst, SeqCst).is_ok() { return 0; }
            continue;
        }
        if now & LOCK_OWNER == own { return -35; }
        if only_tries { return -11; }
        // Whoever has it then knows that it has to tell us.
        if now & WAITERS == 0 { let _ = word.compare_exchange(now, now | WAITERS, SeqCst, SeqCst); continue; }
        // And there may be more like us.
        others = WAITERS;
        let left = end.map(|end| end.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000) as u32);
        if left == Some(0) { return -110; }
        if is_shared { unsafe { wait_for_others(word.as_ptr(), now, left) }; }
        else if let Some(_waits) = signals::waiting_at(word.as_ptr()) { unsafe { WaitOnAddress(word.as_ptr(), &now, 4, left.unwrap_or(u32::MAX)) }; }
        if signals::interrupts() { return RESTARTS; }
    }
}

/// `membarrier`: all other threads of the process see what this one wrote before, and the other way round. Windows has the
/// same.
fn order_memory(what: u64) -> i64 {
    const KNOWN: u64 = 0x7f;
    match what {
        0 => KNOWN as i64,
        1 | 2 | 8 | 32 => { unsafe { FlushProcessWriteBuffers() }; 0 }
        4 | 16 | 64 => 0,
        _ => -22,
    }
}

/// Windows can't tell another process about an address, so a thread looks again and again if several have it.
unsafe fn wait_for_others(word: *const u32, value: u32, limit: Option<u32>) -> i64 {
    let start = Instant::now();
    let end = limit.map(|ms| start + Duration::from_millis(ms as u64));
    for turn in 0u32.. {
        let now = Instant::now();
        if unsafe { std::ptr::read_volatile(word) } != value { return 0; }
        if end.is_some_and(|e| e <= now) { return -110; }
        // Somebody may have changed it and changed it back. Everyone who waits has to look again what for anyway.
        if end.is_none() && now - start > Duration::from_millis(50) { return 0; }
        if turn < 100 { unsafe { SwitchToThread() }; if signals::interrupts() { return if end.is_some() { EINTR } else { RESTARTS }; } }
        else if !events::sleep_until(now + Duration::from_millis(1)) { return if end.is_some() { EINTR } else { RESTARTS }; }
    }
    0
}

/// How long it is until a moment, on the clock that runs since the start or on that of the day.
unsafe fn until(at: u64, realtime: bool) -> Option<u32> {
    if at == 0 { return None; }
    let nanoseconds = |[s, n]: [u64; 2]| s as u128 * 1_000_000_000 + n as u128;
    let mut now = [0u64; 2];
    unsafe { clock(!realtime as u64, now.as_mut_ptr() as u64) };
    let left = nanoseconds(unsafe { get(at) }).saturating_sub(nanoseconds(now));
    Some(left.div_ceil(1_000_000).min(u32::MAX as u128 - 1) as u32)
}

/// How long the process or the calling thread has kept a processor busy.
pub fn used(only_thread: bool) -> Duration {
    let (mut kernel, mut user, mut other) = (0u64, 0u64, [0u64; 2]);
    let [created, ended] = &mut other;
    unsafe { if only_thread { GetThreadTimes(GetCurrentThread(), created, ended, &mut kernel, &mut user) } else { GetProcessTimes(GetCurrentProcess(), created, ended, &mut kernel, &mut user) } };
    Duration::from_nanos((kernel + user) * 100)
}

pub unsafe fn clock(which: u64, to: u64) -> i64 {
    unsafe {
        let time = match which {
            0 | 5 => {
                let mut ticks = 0;
                GetSystemTimePreciseAsFileTime(&mut ticks);
                rules::seconds_and_nanoseconds(ticks - 116_444_736_000_000_000).into()
            }
            1 | 4 | 6 | 7 => {
                let (mut ticks, mut rate) = (0, 1);
                QueryPerformanceCounter(&mut ticks);
                QueryPerformanceFrequency(&mut rate);
                let (ticks, rate) = (ticks as u64, rate as u64);
                [ticks / rate, (ticks % rate) as u64 * 1_000_000_000 / rate]
            }
            2 | 3 => {
                let nanoseconds = used(which == 3).as_nanos() as u64;
                [nanoseconds / 1_000_000_000, nanoseconds % 1_000_000_000]
            }
            _ => return -22,
        };
        put(to, time);
        0
    }
}

/// What a program may have of something, now and at most.
/// How much of something the program may have, and up to what it may raise that itself. Some close every number that they
/// could have open, so that is a small one.
fn limit(of: u64) -> [u64; 2] {
    if let Some([soft, hard]) = LIMITS.lock().unwrap().get(&of) { return [*soft, *hard]; }
    match of { 3 => [*crate::STACK_BYTES, u64::MAX], 7 => [1024, files::MOST_NUMBERS as u64], 9 => [*memory::LIMIT; 2], _ => [u64::MAX; 2] }
}

/// What the program set itself. This only remembers it.
static LIMITS: Mutex<BTreeMap<u64, [u64; 2]>> = Mutex::new(BTreeMap::new());

unsafe fn set_limit(of: u64, from: u64) -> i64 {
    let [soft, hard] = unsafe { get::<[u64; 2]>(from) };
    if of > 15 || soft > hard { return -22; }
    if hard > limit(of)[1] { return -1; }
    LIMITS.lock().unwrap().insert(of, [soft, hard]);
    0
}

unsafe fn system_information(to: u64) -> i64 {
    let mut status = MemoryStatus { length: size_of::<MemoryStatus>() as u32, ..Default::default() };
    unsafe {
        GlobalMemoryStatusEx(&mut status);
        put(to, [0u8; 112]);
        put(to, GetTickCount64() / 1000);
        put(to + 80, 1u16);
        put(to + 32, status.total);
        put(to + 40, status.free);
        put(to + 104, 1u32);
    }
    0
}

unsafe fn affinity(size: u64, to: u64) -> i64 {
    let count = std::thread::available_parallelism().map_or(1, |n| n.get()).min(64);
    if size < 8 { return -22; }
    unsafe { put(to, u64::MAX >> (64 - count)) };
    8
}
