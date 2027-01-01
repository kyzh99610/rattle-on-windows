//! Timers that send a signal when they run out: `alarm`, `setitimer` and `timer_create`.

use crate::calls::{self, get, put};
use crate::events::{EINVAL, Turn};
use crate::signals::{self, Info};
use std::collections::BTreeMap;
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

/// What a timer goes by. Windows doesn't tell when a program has used so much of a processor, so that is looked at from
/// time to time.
#[derive(Clone, Copy, PartialEq)]
enum Clock { Running, OfDay, Used }

impl Clock {
    fn now(self) -> Duration {
        let mut now = [0u64; 2];
        match self {
            Clock::Used => return calls::used(false),
            Clock::Running => unsafe { calls::clock(1, now.as_mut_ptr() as u64) },
            Clock::OfDay => unsafe { calls::clock(0, now.as_mut_ptr() as u64) },
        };
        Duration::new(now[0], now[1] as u32)
    }
}

/// `next` is on the timer's own clock. None means that it's off.
#[derive(Clone, Copy)]
struct Alarm { clock: Clock, next: Option<Duration>, every: Duration, info: Option<Info>, thread: Option<u32>, missed: u32 }

/// The first three are those of `setitimer`, and the program gets the others from `timer_create`.
static ALARMS: Mutex<BTreeMap<u32, Alarm>> = Mutex::new(BTreeMap::new());
static CHANGE: Turn = Turn::new();
const FIRST_MADE: u32 = 3;

impl Alarm {
    fn left(&self) -> Duration { self.next.map_or(Duration::ZERO, |next| next.saturating_sub(self.clock.now()).max(Duration::from_nanos(1000))) }

    fn set(&mut self, first: Duration, every: Duration, is_absolute: bool) {
        self.next = if first.is_zero() { None } else if is_absolute { Some(first) } else { Some(self.clock.now() + first) };
        (self.every, self.missed) = (every, 0);
    }

    /// The signal, if it has run out.
    fn ring(&mut self) -> Option<(Option<Info>, Option<u32>)> {
        let (next, now) = (self.next?, self.clock.now());
        if now < next { return None; }
        let more = if self.every.is_zero() { 0 } else { (now - next).as_nanos() / self.every.as_nanos() };
        self.next = if self.every.is_zero() { None } else { Some(next + Duration::from_nanos((self.every.as_nanos() * (more + 1)) as u64)) };
        self.missed = more.min(i32::MAX as u128) as u32;
        let mut info = self.info;
        if let Some(info) = &mut info && info.code == FROM_TIMER { info.more[0] = info.more[0] as u32 as u64 | (self.missed as u64) << 32; }
        Some((info, self.thread))
    }
}

/// A thread of our own that waits for all of them.
fn watch() {
    static START: Once = Once::new();
    START.call_once(|| {
        std::thread::spawn(|| loop {
            let seen = CHANGE.now();
            let (mut rings, mut wait) = (vec![], None::<Duration>);
            for alarm in ALARMS.lock().unwrap().values_mut() {
                rings.extend(alarm.ring());
                if alarm.next.is_none() { continue; }
                const LOOK: Duration = Duration::from_millis(1);
                // Several threads can use it up faster than time goes by.
                let left = if alarm.clock == Clock::Used { (alarm.left() / 8).max(LOOK) } else { alarm.left() };
                wait = Some(wait.map_or(left, |w| w.min(left)));
            }
            for (info, thread) in rings { if let Some(info) = info { signals::post(info, thread); } }
            CHANGE.wait(seen, Some(Instant::now() + wait.unwrap_or(Duration::from_secs(1 << 30))));
        });
    });
}

fn change<T>(run: impl FnOnce(&mut BTreeMap<u32, Alarm>) -> T) -> T {
    let result = run(&mut ALARMS.lock().unwrap());
    watch();
    CHANGE.next();
    result
}

fn of_process(which: u32) -> Alarm {
    const SIGNALS: [u32; 3] = [signals::ALARM, 26, 27];
    Alarm { clock: if which == 0 { Clock::Running } else { Clock::Used }, next: None, every: Duration::ZERO, info: Some(Info::new(SIGNALS[which as usize], signals::Sender::Kernel)), thread: None, missed: 0 }
}

/// A `struct itimerval`, which counts microseconds.
unsafe fn give_old(alarm: Option<&Alarm>, to: u64) {
    let words = |d: Duration| [d.as_secs(), d.subsec_micros() as u64];
    if to != 0 { unsafe { put(to, alarm.map_or([[0; 2]; 2], |a| [words(a.every), words(a.left())])) }; }
}

pub unsafe fn tell(which: u64, to: u64) -> i64 {
    if which > 2 { return EINVAL; }
    unsafe { give_old(ALARMS.lock().unwrap().get(&(which as u32)), to) };
    0
}

pub unsafe fn set(which: u64, new: u64, old: u64) -> i64 {
    if which > 2 { return EINVAL; }
    let wanted = if new == 0 { [[0; 2]; 2] } else { unsafe { get::<[[u64; 2]; 2]>(new) } };
    if wanted.iter().any(|w| w[1] >= 1_000_000 || w[0] > 1 << 40) { return EINVAL; }
    let [every, first] = wanted.map(|[s, micros]| Duration::new(s, micros as u32 * 1000));
    change(|all| {
        unsafe { give_old(all.get(&(which as u32)), old) };
        all.entry(which as u32).or_insert_with(|| of_process(which as u32)).set(first, every, false);
    });
    0
}

/// `alarm`, which says how many seconds the last one still had.
pub fn ring_once(seconds: u64) -> i64 {
    change(|all| {
        let alarm = all.entry(0).or_insert_with(|| of_process(0));
        let left = if alarm.next.is_none() { Duration::ZERO } else { alarm.left() };
        alarm.set(Duration::from_secs(seconds as u32 as u64), Duration::ZERO, false);
        left.as_secs() as i64 + if left.subsec_millis() >= 500 || left.as_secs() == 0 && !left.is_zero() { 1 } else { 0 }
    })
}

const FROM_TIMER: i32 = -2;

/// `timer_create`, `timer_settime`, `timer_gettime`, `timer_getoverrun` and `timer_delete`.
pub unsafe fn control(call: u64, [a, b, d, e]: [u64; 4]) -> i64 {
    const NO_SIGNAL: u32 = 1;
    const FOR_THREAD: u32 = 4;
    let number = a as u32;
    let words = |d: Duration| [d.as_secs(), d.subsec_nanos() as u64];
    unsafe {
        if call == 222 {
            let clock = match a { 0 => Clock::OfDay, 1 | 4 | 7 => Clock::Running, 2 | 3 => Clock::Used, _ => return EINVAL };
            return change(|all| {
                let id = (FIRST_MADE..).find(|id| !all.contains_key(id)).unwrap_or(FIRST_MADE);
                let (value, signal, how, thread) = if b == 0 { ((id - FIRST_MADE) as u64, signals::ALARM, 0, 0) } else { (get::<u64>(b), get::<u32>(b + 8), get::<u32>(b + 12), get::<u32>(b + 16)) };
                if how != NO_SIGNAL && !(1..=64).contains(&signal) || !matches!(how, 0 | NO_SIGNAL | FOR_THREAD) { return EINVAL; }
                if how == FOR_THREAD && !signals::is_thread(thread) { return EINVAL; }
                let info = (how != NO_SIGNAL).then_some(Info { signal, code: FROM_TIMER, more: [(id - FIRST_MADE) as u64, value, 0, 0] });
                all.insert(id, Alarm { clock, next: None, every: Duration::ZERO, info, thread: (how == FOR_THREAD).then_some(thread), missed: 0 });
                put(d, id - FIRST_MADE);
                0
            });
        }
        let id = number.saturating_add(FIRST_MADE);
        if !ALARMS.lock().unwrap().contains_key(&id) { return EINVAL; }
        let give = |alarm: &Alarm, to: u64| if to != 0 { put(to, [words(alarm.every), words(alarm.left())]) };
        match call {
            223 => {
                let wanted = get::<[[u64; 2]; 2]>(d);
                if wanted.iter().any(|w| w[1] >= 1_000_000_000 || w[0] > 1 << 40) { return EINVAL; }
                let [every, first] = wanted.map(|[s, n]| Duration::new(s, n as u32));
                change(|all| { if let Some(alarm) = all.get_mut(&id) { give(alarm, e); alarm.set(first, every, b & 1 != 0); } });
                0
            }
            224 => { if let Some(alarm) = ALARMS.lock().unwrap().get(&id) { give(alarm, b); } 0 }
            225 => ALARMS.lock().unwrap().get(&id).map_or(EINVAL, |alarm| alarm.missed as i64),
            _ => { change(|all| all.remove(&id)); 0 }
        }
    }
}
