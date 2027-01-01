//! Terminals without a window of Windows (`/dev/ptmx` and `/dev/pts`), as `tmux`, `script` and editors make them for the
//! programs that run inside of them. One side belongs to whoever shows the terminal, and the other to those programs.
//!
//! In between are the rules by which Linux edits a line, shows what is typed, and turns Ctrl+C into a signal.

use crate::calls::{get, put};
use crate::events::{EINVAL, ERR, HUP, IN, OUT, Object, Turn, when};
use crate::files::{self, Receiver, What};
use crate::shared::{Pass, Process, Shared, State, pass};
use crate::signals::{self, Info, Sender};
use crate::{family, terminal};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EPERM: i64 = -1;
const EIO: i64 = -5;
const NO_TERMINAL: i64 = -25;
const INTERRUPT: u32 = 2;
const QUIT: u32 = 3;
const HANG_UP: u32 = 1;
const SUSPEND: u32 = 20;
pub const WANTS_TO_READ: u32 = 21;
const WINDOW: u32 = 28;
const GOES_ON: u32 = 18;

/// Sides: who shows the terminal, and who runs in it.
const SHOWS: usize = 0;
const RUNS: usize = 1;

// Linux's `termios`

const INPUT: usize = 0;
const OUTPUT: usize = 1;
const LOCAL: usize = 3;
// Input
const NEW_LINE_IS_RETURN: u32 = 0o100;
const IGNORES_RETURN: u32 = 0o200;
const RETURN_IS_NEW_LINE: u32 = 0o400;
const CAN_STOP: u32 = 0o2000;
const ANY_GOES_ON: u32 = 0o4000;
const IS_UTF8: u32 = 0o40000;
// Output
const PROCESSES: u32 = 1;
const ADDS_RETURN: u32 = 4;
const RETURN_TO_NEW_LINE: u32 = 0o10;
const NO_RETURN_AT_START: u32 = 0o20;
const NEW_LINE_RETURNS: u32 = 0o40;
const TABS_ARE_SPACES: u32 = 0o14000;
// Local
const SIGNALS: u32 = 1;
const LINES: u32 = 2;
const ECHO: u32 = 0o10;
const ECHO_ERASES: u32 = 0o20;
const ECHO_ENDS_LINE: u32 = 0o40;
const ECHO_NEW_LINE: u32 = 0o100;
const KEEPS_REST: u32 = 0o200;
const ECHO_CONTROL: u32 = 0o1000;
const ECHO_ERASES_LINE: u32 = 0o4000;
const EXTENDED: u32 = 0o100000;
/// Places in the list of letters that do something.
const ERASE: usize = 2;
const ERASE_LINE: usize = 3;
const END_OF_FILE: usize = 4;
const TIME: usize = 5;
const LEAST: usize = 6;
const START: usize = 8;
const STOP: usize = 9;
const SUSPENDS: usize = 10;
const END_OF_LINE: usize = 11;
const SHOW_AGAIN: usize = 12;
const ERASE_WORD: usize = 14;
const QUOTE: usize = 15;
const END_OF_LINE_2: usize = 16;
const LETTERS: [u8; 19] = [3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0];

/// What everybody who has one of its sides shares.
#[derive(Default)]
pub struct Line {
    flags: [u32; 4],
    letters: [u8; 19],
    size: [u16; 4],
    /// Which programs are in front, and which session the terminal belongs to.
    group: u32,
    session: u32,
    /// What programs can read: whole lines, or all that came.
    ready: VecDeque<Vec<u8>>,
    /// The line that somebody still types.
    edited: Vec<u8>,
    /// What is still to be shown.
    output: Vec<u8>,
    column: u32,
    /// Where the line that is typed begins.
    start: u32,
    is_stopped: bool,
    is_quoted: bool,
    is_locked: bool,
    keeps_packets: bool,
    is_taken: bool,
    is_shown: bool,
    /// Whether programs have it. None, if none ever had.
    runs: Option<bool>,
    news: [[u32; 2]; 2],
}
pass!(Line { flags, letters, size, group, session, ready, edited, output, column, start, is_stopped, is_quoted, is_locked, keeps_packets, is_taken, is_shown, runs, news });

const MOST_INPUT: usize = 1 << 12;
const MOST_OUTPUT: usize = 1 << 14;

impl State for Line {
    const MOST: usize = 1 << 17;
    fn closed(&mut self, side: usize) {
        if side == SHOWS { self.is_shown = false } else { self.runs = Some(false) }
        for side in &mut self.news { side[0] += 1; side[1] += 1; }
    }
}

fn is_control(c: u8) -> bool { c < 32 || c == 127 }

impl Line {
    fn has(&self, which: usize, bit: u32) -> bool { self.flags[which] & bit != 0 }
    fn is(&self, c: u8, letter: usize) -> bool { c == self.letters[letter] && c != 0 }
    /// Whether it belongs to the letter before it.
    fn goes_on(&self, c: u8) -> bool { c & 0xc0 == 0x80 && self.has(INPUT, IS_UTF8) }

    fn waiting(&self) -> usize { self.ready.iter().map(Vec::len).sum::<usize>() + if self.has(LOCAL, LINES) { 0 } else { self.edited.len() } }

    fn is_readable(&self) -> bool {
        if self.has(LOCAL, LINES) { return !self.ready.is_empty(); }
        let least = if self.letters[TIME] == 0 { self.letters[LEAST].max(1) as usize } else { 1 };
        self.waiting() >= least
    }

    // What programs write

    /// Shows one letter as the settings say.
    fn show(&mut self, c: u8) {
        if !self.has(OUTPUT, PROCESSES) { return self.output.push(c); }
        match c {
            b'\n' => {
                if self.has(OUTPUT, NEW_LINE_RETURNS) { self.column = 0; }
                if self.has(OUTPUT, ADDS_RETURN) { self.column = 0; self.output.push(b'\r'); }
                self.start = self.column;
            }
            b'\r' if self.has(OUTPUT, NO_RETURN_AT_START) && self.column == 0 => return,
            b'\r' if self.has(OUTPUT, RETURN_TO_NEW_LINE) => {
                if self.has(OUTPUT, NEW_LINE_RETURNS) { (self.column, self.start) = (0, 0); }
                return self.output.push(b'\n');
            }
            b'\r' => (self.column, self.start) = (0, 0),
            b'\t' => {
                let spaces = 8 - (self.column & 7);
                self.column += spaces;
                if self.flags[OUTPUT] & TABS_ARE_SPACES == TABS_ARE_SPACES { return self.output.extend(std::iter::repeat_n(b' ', spaces as usize)); }
            }
            8 => self.column = self.column.saturating_sub(1),
            c if !is_control(c) && !self.goes_on(c) => self.column += 1,
            _ => {}
        }
        self.output.push(c);
    }

    fn write(&mut self, from: &[u8]) -> Option<usize> {
        if self.is_stopped { return None; }
        let mut done = 0;
        for &c in from {
            if self.output.len() >= MOST_OUTPUT { break; }
            self.show(c);
            done += 1;
        }
        if done > 0 { self.news[SHOWS][0] += 1; }
        (done > 0 || from.is_empty()).then_some(done)
    }

    // What somebody types

    /// Shows what was typed. Linux writes control letters as `^C`.
    fn echo(&mut self, c: u8) {
        if self.has(LOCAL, ECHO_CONTROL) && is_control(c) && c != b'\t' {
            self.output.extend([b'^', c ^ 0o100]);
            self.column += 2;
        } else { self.show(c); }
        self.news[SHOWS][0] += 1;
    }

    fn echo_all(&mut self, text: &[u8]) { for &c in text { self.show(c); } self.news[SHOWS][0] += 1; }

    fn finish(&mut self) {
        self.ready.push_back(std::mem::take(&mut self.edited));
        self.news[RUNS][0] += 1;
    }

    fn erase(&mut self, which: usize) {
        if self.edited.is_empty() { return; }
        let echoes = self.has(LOCAL, ECHO);
        if which == ERASE_LINE && !(echoes && self.has(LOCAL, ECHO_ENDS_LINE) && self.has(LOCAL, ECHO_ERASES_LINE) && self.has(LOCAL, ECHO_ERASES)) {
            self.edited.clear();
            if echoes { self.echo(self.letters[ERASE_LINE]); if self.has(LOCAL, ECHO_ENDS_LINE) { self.echo_all(b"\n"); } }
            return;
        }
        let mut is_in_word = false;
        while !self.edited.is_empty() {
            let mut at = self.edited.len() - 1;
            while at > 0 && self.goes_on(self.edited[at]) { at -= 1; }
            let c = self.edited[at];
            if self.goes_on(c) { break; }
            if which == ERASE_WORD {
                if c.is_ascii_alphanumeric() || c == b'_' { is_in_word = true } else if is_in_word { break; }
            }
            self.edited.truncate(at);
            if echoes {
                if which == ERASE && !self.has(LOCAL, ECHO_ERASES) { self.echo(self.letters[ERASE]); }
                else if c == b'\t' { self.erase_tab(); }
                else {
                    let shows_control = self.has(LOCAL, ECHO_CONTROL);
                    for _ in 0..if is_control(c) { if shows_control { 2 } else { 0 } } else { 1 } { self.echo_all(b"\x08 \x08"); }
                }
            }
            if which == ERASE { break; }
        }
    }

    /// Goes back to where the tab began, which depends on all before it.
    fn erase_tab(&mut self) {
        let from = self.edited.iter().rposition(|&c| c == b'\t').map(|at| at + 1);
        let width = |c: &u8| if is_control(*c) { if self.has(LOCAL, ECHO_CONTROL) { 2 } else { 0 } } else { !self.goes_on(*c) as u32 };
        let before: u32 = self.edited[from.unwrap_or(0)..].iter().map(width).sum::<u32>() + if from.is_none() { self.start } else { 0 };
        for _ in 0..8 - (before & 7) { self.show(8); }
        self.news[SHOWS][0] += 1;
    }

    /// One letter from the keyboard. Returns the signal that it stands for.
    fn take(&mut self, mut c: u8) -> Option<u32> {
        if std::mem::take(&mut self.is_quoted) { self.keep(c); return None; }
        if self.has(INPUT, CAN_STOP) {
            if self.is(c, START) { self.go_on(); return None; }
            if self.is(c, STOP) { self.is_stopped = true; return None; }
        }
        if self.has(LOCAL, SIGNALS) && let Some(signal) = [(0, INTERRUPT), (1, QUIT), (SUSPENDS, SUSPEND)].iter().find(|(letter, _)| self.is(c, *letter)).map(|s| s.1) {
            if !self.has(LOCAL, KEEPS_REST) { self.forget(true, true); }
            if self.has(INPUT, CAN_STOP) { self.go_on(); }
            if self.has(LOCAL, ECHO) { self.echo(c); }
            return Some(signal);
        }
        if self.is_stopped && self.has(INPUT, CAN_STOP) && self.has(INPUT, ANY_GOES_ON) { self.go_on(); }
        match c {
            b'\r' if self.has(INPUT, IGNORES_RETURN) => return None,
            b'\r' if self.has(INPUT, RETURN_IS_NEW_LINE) => c = b'\n',
            b'\n' if self.has(INPUT, NEW_LINE_IS_RETURN) => c = b'\r',
            _ => {}
        }
        if self.has(LOCAL, LINES) {
            let (is_extended, echoes) = (self.has(LOCAL, EXTENDED), self.has(LOCAL, ECHO));
            for which in [ERASE, ERASE_LINE, ERASE_WORD] { if self.is(c, which) && (which != ERASE_WORD || is_extended) { self.erase(which); return None; } }
            if self.is(c, QUOTE) && is_extended {
                self.is_quoted = true;
                if echoes && self.has(LOCAL, ECHO_CONTROL) { self.echo_all(b"^\x08"); }
                return None;
            }
            if self.is(c, SHOW_AGAIN) && is_extended && echoes {
                self.echo(c);
                self.echo_all(b"\n");
                for c in self.edited.clone() { self.echo(c); }
                return None;
            }
            if c == b'\n' {
                if echoes || self.has(LOCAL, ECHO_NEW_LINE) { self.echo_all(b"\n"); }
                self.edited.push(c);
                self.finish();
                return None;
            }
            if self.is(c, END_OF_FILE) { self.finish(); return None; }
            if self.is(c, END_OF_LINE) || self.is(c, END_OF_LINE_2) && is_extended {
                self.keep(c);
                self.finish();
                return None;
            }
        }
        self.keep(c);
        None
    }

    fn keep(&mut self, c: u8) {
        if self.has(LOCAL, ECHO) {
            if self.edited.is_empty() { self.start = self.column; }
            if c == b'\n' { self.echo_all(b"\n") } else { self.echo(c) }
        }
        // Linux drops what doesn't fit in a line.
        if self.has(LOCAL, LINES) && self.edited.len() >= MOST_INPUT - 1 { return; }
        self.edited.push(c);
        if !self.has(LOCAL, LINES) { self.news[RUNS][0] += 1; }
    }

    fn go_on(&mut self) { if std::mem::take(&mut self.is_stopped) { self.news[RUNS][1] += 1; } }

    fn forget(&mut self, input: bool, output: bool) {
        if input { self.ready.clear(); self.edited.clear(); }
        if output { self.output.clear(); self.news[RUNS][1] += 1; }
    }

    fn change(&mut self, flags: [u32; 4], letters: [u8; 19]) {
        let had_lines = self.has(LOCAL, LINES);
        (self.flags, self.letters) = (flags, letters);
        // What was typed so far can be read at once without lines, and is a line of its own with them.
        if had_lines != self.has(LOCAL, LINES) && !self.edited.is_empty() { self.finish(); }
        if !self.has(INPUT, CAN_STOP) { self.go_on(); }
    }

    fn read(&mut self, to: &mut [u8]) -> usize {
        let mut done = 0;
        let has_lines = self.has(LOCAL, LINES);
        if !has_lines && !self.edited.is_empty() { self.ready.push_back(std::mem::take(&mut self.edited)); }
        while let Some(part) = self.ready.front_mut() {
            let size = part.len().min(to.len() - done);
            to[done..done + size].copy_from_slice(&part[..size]);
            part.drain(..size);
            done += size;
            if part.is_empty() { self.ready.pop_front(); }
            if has_lines || done == to.len() { break; }
        }
        self.news[SHOWS][1] += 1;
        done
    }
}

// Who hears of Ctrl+C

/// The programs of one session, and the signals that its terminal had for them. Each of them looks for its own.
#[derive(Default)]
pub struct Session { sent: VecDeque<(u32, [u32; 2])>, count: u32 }
pass!(Session { sent, count });

/// Instead of a group: whoever is in front, and the one who leads the session.
const ALL_IN_FRONT: u32 = 0;

impl State for Session {
    const MOST: usize = 1 << 14;
    /// Nobody shows the terminal any more.
    fn closed(&mut self, side: usize) { if side == SHOWS { self.send(ALL_IN_FRONT, HANG_UP); } }
    fn changed(_: &Shared<Session>) { hear(); }
}

impl Session {
    fn send(&mut self, group: u32, signal: u32) {
        self.count += 1;
        self.sent.push_back((self.count, [group, signal]));
        if self.sent.len() > 64 { self.sent.pop_front(); }
    }
}

const LINE: u64 = 5 << 61;
const SESSION: u64 = 5 << 61 | 1 << 40;

/// The terminal that this program belongs to: the window, a number of `/dev/pts`, or none.
pub const WINDOW_OF_WINDOWS: u64 = 0;
pub const NONE: u64 = u64::MAX;
#[derive(Clone)]
enum Own { Window, None, Line(u64, Arc<Shared<Session>>, Arc<Shared<Line>>) }
/// Nobody waits for anything else while this is locked, as others ask for it while they have a terminal locked.
static OWN: Mutex<Own> = Mutex::new(Own::Window);
/// How many of the terminal's signals this program has seen. Whoever has this may lock a terminal, but not the other way.
static SEEN: Mutex<u32> = Mutex::new(0);

/// 0 for the window, and one more than the number of any other.
pub fn own() -> u64 {
    if let Some(terminal) = family::acting().and_then(family::Newborn::terminal) { return terminal; }
    match &*OWN.lock().unwrap() { Own::Window => WINDOW_OF_WINDOWS, Own::None => NONE, Own::Line(number, ..) => number + 1 }
}

/// This program belongs to that terminal from now on.
pub fn enter(terminal: u64) {
    change(terminal);
    family::tell_terminal(own());
}

fn change(terminal: u64) {
    let mut seen = SEEN.lock().unwrap();
    let old = std::mem::replace(&mut *OWN.lock().unwrap(), Own::None);
    if let Own::Line(_, session, _) = old { session.leave(RUNS); }
    let new = match terminal {
        WINDOW_OF_WINDOWS => Own::Window,
        NONE => Own::None,
        _ => match (Shared::<Session>::open(SESSION | (terminal - 1)), Shared::<Line>::open(LINE | (terminal - 1))) {
            (Some(session), Some(line)) if session.give(Process::own(), [0, 1]) => { *seen = session.lock().count; Own::Line(terminal - 1, session, line) }
            _ => Own::None,
        },
    };
    *OWN.lock().unwrap() = new;
}

/// Another program runs in this one's place, and has the terminal.
pub fn let_go() { change(NONE); }

/// This program ends. Without the one that leads it, a session loses its terminal.
pub fn ends() {
    let Own::Line(_, session, line) = OWN.lock().unwrap().clone() else { return };
    let group = {
        let mut line = line.lock();
        if line.session != family::number() { return; }
        line.session = 0;
        std::mem::take(&mut line.group)
    };
    if group != 0 { session.lock().send(group, HANG_UP); }
}

/// Takes the signals that the terminal had for this program.
fn hear() {
    let (new, group, leader) = {
        let mut seen = SEEN.lock().unwrap();
        let Own::Line(_, session, line) = OWN.lock().unwrap().clone() else { return };
        let new: Vec<[u32; 2]> = { let all = session.lock(); let new = all.sent.iter().filter(|s| s.0 > *seen).map(|s| s.1).collect(); *seen = all.count; new };
        let line = line.lock();
        (new, line.group, line.session)
    };
    if new.is_empty() || family::is_replaced() { return; }
    let own = family::group_of(0) as u32;
    for [to, signal] in new {
        if to != own && !(to == ALL_IN_FRONT && (group == own || leader == family::number())) { continue; }
        signals::post(Info::new(signal, Sender::Kernel), None);
        if signal == HANG_UP { signals::post(Info::new(GOES_ON, Sender::Kernel), None); }
    }
}

// The two sides

pub struct Side { number: u64, line: Arc<Shared<Line>>, session: Arc<Shared<Session>>, side: usize, waits: AtomicBool }

impl Drop for Side {
    fn drop(&mut self) {
        self.line.leave(self.side);
        if self.side == SHOWS { self.session.leave(SHOWS); hear(); }
    }
}

/// The window counts as the terminal with this number, where there is one.
pub const WINDOW_NUMBER: u64 = 0;

/// A new terminal, as the side that shows it.
pub fn make() -> Option<Side> {
    const MOST: u64 = 1 << 12;
    (1..MOST).find_map(|number| {
        let mut is_new = false;
        let line = Shared::<Line>::join(LINE | number, Line::default(), [1, 0], |line| if !line.is_taken {
            is_new = true;
            *line = Line { flags: [0x500, 5, 0xbf, 0x8a3b], letters: LETTERS, is_locked: true, is_taken: true, is_shown: true, ..Default::default() };
        })?;
        // The one who took it a moment ago would still be there.
        if !is_new { line.leave(SHOWS); return None; }
        let session = Shared::<Session>::join(SESSION | number, Session::default(), [1, 0], |_| {})?;
        Some(Side { number, line, session, side: SHOWS, waits: false.into() })
    })
}

/// The side for programs.
pub fn open(number: u64) -> Result<Side, i64> {
    const NOT_THERE: i64 = -2;
    let line = Shared::<Line>::open(LINE | number).ok_or(NOT_THERE)?;
    let session = Shared::<Session>::open(SESSION | number).ok_or(NOT_THERE)?;
    { let line = line.lock(); if !line.is_shown { return Err(NOT_THERE); } if line.is_locked { return Err(EIO); } }
    line.give(Process::own(), [0, 1]);
    line.lock().runs = Some(true);
    line.turn.next();
    Ok(Side { number, line, session, side: RUNS, waits: false.into() })
}

pub fn exists(number: u64) -> bool { if number == WINDOW_NUMBER { terminal::is_there() } else { Shared::<Line>::open(LINE | number).is_some_and(|line| line.lock().is_shown) } }
pub fn all() -> Vec<u64> { (0..256).filter(|&number| exists(number)).collect() }

/// The number in `/dev/pts/3`.
pub fn number_in(name: &str) -> Option<u64> { name.strip_prefix("/dev/pts/")?.parse().ok() }

pub fn receive(from: &mut &[u8]) -> Option<Side> {
    let (number, side) = <(u64, usize)>::take(from);
    Some(Side { number, line: Shared::open(LINE | number)?, session: Shared::open(SESSION | number)?, side, waits: false.into() })
}

impl Object for Side {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        let mut line = self.line.lock();
        if self.side == SHOWS {
            if line.output.is_empty() || line.is_stopped { return if line.runs == Some(false) { Some(EIO) } else { None }; }
            if to.is_empty() { return Some(0); }
            // With this, the first byte says whether anything else happened.
            let first = line.keeps_packets as usize;
            if first > 0 { to[0] = 0; }
            let size = line.output.len().min(to.len() - first);
            to[first..first + size].copy_from_slice(&line.output[..size]);
            line.output.drain(..size);
            line.news[RUNS][1] += 1;
            drop(line);
            self.line.turn.next();
            return Some((first + size) as i64);
        }
        if to.is_empty() { return Some(0); }
        // Linux stops a program that isn't in front. Here it waits until it is.
        let (group, session) = (line.group, line.session);
        drop(line);
        if group != 0 && own() == self.number + 1 && session as i64 == family::session_of(0) && group as i64 != family::group_of(0) {
            if signals::is_deaf_to(WANTS_TO_READ) { return Some(EIO); }
            family::kill(0, WANTS_TO_READ as u64);
            return None;
        }
        let mut line = self.line.lock();
        // Linux tells only those who were waiting already.
        if !line.is_shown { return Some(if self.waits.swap(false, SeqCst) { EIO } else { 0 }); }
        if !line.is_readable() {
            let never_waits = !line.has(LOCAL, LINES) && line.letters[LEAST] == 0 && line.letters[TIME] == 0;
            self.waits.store(!never_waits, SeqCst);
            return never_waits.then_some(0);
        }
        self.waits.store(false, SeqCst);
        let done = line.read(to);
        drop(line);
        self.line.turn.next();
        Some(done as i64)
    }

    fn patience(&self) -> Option<Duration> {
        if self.side == SHOWS { return None; }
        let line = self.line.lock();
        (!line.has(LOCAL, LINES) && line.letters[LEAST] == 0 && line.letters[TIME] > 0).then(|| Duration::from_millis(100 * line.letters[TIME] as u64))
    }

    fn write(&self, from: &[u8]) -> Option<i64> {
        let mut line = self.line.lock();
        if self.side == RUNS {
            if !line.is_shown { return Some(EIO); }
            let done = line.write(from);
            drop(line);
            self.line.turn.next();
            return done.map(|n| n as i64);
        }
        let (mut done, mut signals) = (0, vec![]);
        for &c in from {
            if line.waiting() >= MOST_INPUT || line.output.len() >= 2 * MOST_OUTPUT { break; }
            signals.extend(line.take(c));
            done += 1;
        }
        let group = line.group;
        drop(line);
        self.line.turn.next();
        for signal in signals { self.send(group, signal); }
        (done > 0 || from.is_empty()).then_some(done)
    }

    fn ready(&self) -> u32 {
        let line = self.line.lock();
        if self.side == SHOWS { when(!line.output.is_empty() && !line.is_stopped, IN) | when(line.waiting() < MOST_INPUT, OUT) | when(line.runs == Some(false), HUP) }
        else if !line.is_shown { IN | OUT | ERR | HUP }
        else { when(line.is_readable(), IN) | when(line.output.len() < MOST_OUTPUT && !line.is_stopped, OUT) }
    }

    fn turn(&self) -> &Turn { &self.line.turn }
    fn news(&self) -> [u32; 2] { self.line.lock().news[self.side] }
    fn mode(&self) -> u32 { if self.side == SHOWS { 0o020666 } else { 0o020620 } }
    fn terminal(&self) -> Option<&Side> { Some(self) }

    fn give(&self, to: &Receiver) -> Option<(u8, Vec<u8>)> {
        let (shows, runs) = ((self.side == SHOWS) as u32, (self.side == RUNS) as u32);
        if !self.line.give(to.process, [shows, runs]) || !self.session.give(to.process, [shows, 0]) { return None; }
        let mut rest = vec![];
        (self.number, self.side).put(&mut rest);
        Some((crate::events::TERMINAL, rest))
    }
}

impl Side {
    pub fn name(&self) -> String { if self.side == SHOWS { "/dev/ptmx".into() } else { format!("/dev/pts/{}", self.number) } }
    /// What `stat` says of it: its number in that folder, and what Linux calls the device.
    pub fn place(&self) -> [u64; 2] { if self.side == SHOWS { place_of_maker() } else { place(self.number) } }

    fn send(&self, group: u32, signal: u32) {
        if group == 0 { return; }
        self.session.lock().send(group, signal);
        hear();
    }

    /// The window has this size now.
    pub fn resize(&self, size: [u16; 4]) {
        let mut line = self.line.lock();
        if line.size == size { return; }
        line.size = size;
        let group = line.group;
        drop(line);
        self.send(group, WINDOW);
    }

    pub fn has_output(&self) -> bool { !self.line.lock().output.is_empty() }
    /// Whether programs still have it.
    pub fn is_used(&self) -> bool { self.line.lock().runs != Some(false) }
    pub fn settings(&self) -> ([u32; 4], [u8; 19]) { let line = self.line.lock(); (line.flags, line.letters) }
    pub fn unlock(&self, flags: [u32; 4], letters: [u8; 19]) { let mut line = self.line.lock(); line.is_locked = false; line.change(flags, letters); }
    pub fn other(&self) -> Result<Side, i64> { open(self.number) }

    /// Makes it the terminal of this program's session.
    pub fn become_own(&self) -> i64 {
        if own() == self.number + 1 { return 0; }
        if let Some(child) = family::acting() { return if child.leads() && own() == NONE { child.take_terminal(self.number + 1); 0 } else { EPERM }; }
        let (number, session) = (family::number(), family::session_of(0));
        if own() != NONE || session != number as i64 { return EPERM; }
        { let line = self.line.lock(); if line.session != 0 && line.session != number { return EPERM; } }
        enter(self.number + 1);
        set_group(self.number + 1, family::group_of(0) as u32, number);
        0
    }

    pub unsafe fn control(&self, request: u64, to: u64) -> i64 {
        const DRAINS: u64 = 0x5409;
        const FLOW: u64 = 0x540a;
        const FORGET: u64 = 0x540b;
        const ALONE: [u64; 2] = [0x540c, 0x540d];
        const OWN: u64 = 0x540e;
        const TELL_GROUP: u64 = 0x540f;
        const SET_GROUP: u64 = 0x5410;
        const UNSENT: u64 = 0x5411;
        const TYPE: u64 = 0x5412;
        const TELL_SIZE: u64 = 0x5413;
        const SET_SIZE: u64 = 0x5414;
        const UNREAD: u64 = 0x541b;
        const PACKETS: u64 = 0x5420;
        const LET_GO: u64 = 0x5422;
        const BREAK: u64 = 0x5425;
        const TELL_SESSION: u64 = 0x5429;
        const TELL_NUMBER: u64 = 0x8004_5430;
        const LOCK: u64 = 0x4004_5431;
        const IS_LOCKED: u64 = 0x8004_5439;
        const OTHER_SIDE: u64 = 0x5441;
        const SEND_SIGNAL: u64 = 0x4004_5436;
        const KIND: u64 = 0x5424;
        let (shows, is_own) = (self.side == SHOWS, own() == self.number + 1);
        if !shows && !self.line.lock().is_shown { return if request == SET_GROUP { NO_TERMINAL } else { EIO }; }
        unsafe {
            match request {
                _ if terminal::tells(request) => { let (flags, letters) = self.settings(); terminal::tell_settings(request, to, flags, letters); }
                _ if let Some(forgets) = terminal::sets(request) => {
                    let (flags, letters) = terminal::get_settings(to);
                    let mut line = self.line.lock();
                    if forgets { line.forget(true, false); }
                    line.change(flags, letters);
                    drop(line);
                    self.line.turn.next();
                }
                TELL_SIZE => put(to, self.line.lock().size),
                SET_SIZE => self.resize(get(to)),
                TELL_GROUP | TELL_SESSION if !shows && !is_own => return NO_TERMINAL,
                TELL_GROUP => put(to, self.line.lock().group),
                TELL_SESSION => match self.line.lock().session { 0 => return NO_TERMINAL, session => put(to, session) },
                SET_GROUP => {
                    let (group, session) = (get::<u32>(to), family::session_of(0));
                    if !is_own || self.line.lock().session as i64 != session { return NO_TERMINAL; }
                    if group as i32 <= 0 { return EINVAL; }
                    if family::takes_terminal(group) { return 0; }
                    match family::session_of(group as u64) { its if its < 0 => return its, its if its != session => return EPERM, _ => {} }
                    set_group(self.number + 1, group, session as u32);
                }
                OWN if shows => return NO_TERMINAL,
                OWN => return self.become_own(),
                LET_GO if !is_own => return NO_TERMINAL,
                LET_GO => match family::acting() { Some(child) => child.take_terminal(NONE), None => { ends(); enter(NONE); } },
                FORGET => {
                    if to > 2 { return EINVAL; }
                    // What one side reads is what the other one wrote.
                    let (input, output) = (to != 1, to != 0);
                    let mut line = self.line.lock();
                    if shows { line.forget(output, input) } else { line.forget(input, output) }
                    drop(line);
                    self.line.turn.next();
                }
                FLOW => {
                    if to > 3 { return EINVAL; }
                    let mut line = self.line.lock();
                    if to == 0 { line.is_stopped = true } else if to == 1 { line.go_on() }
                    drop(line);
                    self.line.turn.next();
                }
                UNREAD => { let line = self.line.lock(); put(to, if shows { line.output.len() } else if line.has(LOCAL, LINES) { line.ready.front().map_or(0, Vec::len) } else { line.waiting() } as u32); }
                TYPE => { let c = get::<u8>(to); let (signal, group) = { let mut line = self.line.lock(); (line.take(c), line.group) }; self.line.turn.next(); if let Some(signal) = signal { self.send(group, signal); } }
                UNSENT | KIND => put(to, 0u32),
                DRAINS | BREAK => {}
                _ if ALONE.contains(&request) => {}
                _ if !shows => return NO_TERMINAL,
                TELL_NUMBER => put(to, self.number as u32),
                LOCK => self.line.lock().is_locked = get::<u32>(to) != 0,
                IS_LOCKED => put(to, self.line.lock().is_locked as u32),
                PACKETS => self.line.lock().keeps_packets = get::<u32>(to) != 0,
                SEND_SIGNAL => { let group = self.line.lock().group; self.send(group, to as u32); }
                OTHER_SIDE => { self.line.lock().is_locked = false; return match self.other() { Ok(other) => files::add_open(files::new_open(What::Object(Box::new(other)), to as u32 & 0o4003 | 0o100000), to & 0o2000000 != 0), Err(error) => error }; }
                _ => return NO_TERMINAL,
            }
        }
        0
    }
}

/// The group that is in front in that terminal, or -1.
pub fn group_in(terminal: u64) -> i64 {
    match terminal {
        WINDOW_OF_WINDOWS => terminal::group(),
        NONE => -1,
        _ => Shared::<Line>::open(LINE | (terminal - 1)).map_or(-1, |line| line.lock().group as i64),
    }
}

/// That group is in front from now on, in that session.
pub fn set_group(terminal: u64, group: u32, session: u32) {
    match terminal {
        WINDOW_OF_WINDOWS => terminal::set_group(group, session),
        NONE => {}
        _ => if let Some(line) = Shared::<Line>::open(LINE | (terminal - 1)) { { let mut line = line.lock(); (line.group, line.session) = (group, session); } line.turn.next(); }
    }
}

/// Linux's numbers for the files in `/dev/pts`, and for the devices.
pub fn place(number: u64) -> [u64; 2] { [number + 3, (136 + (number >> 8)) << 8 | number & 0xff] }
pub fn place_of_maker() -> [u64; 2] { [2, 5 << 8 | 2] }
