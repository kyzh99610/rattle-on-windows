//! Pipes, and pairs of connected sockets. Only programs that run here ever have the other end, so these can follow
//! Linux to the byte: how much fits, which writes stay whole, and what one end hears once the other is gone.

use crate::events::{self, AGAIN, EBADF, EINVAL, EPIPE, ERR, HUP, IN, OUT, Object, RDHUP, Turn, when};
use crate::signals::{self, RESTARTS};
use crate::files::Receiver;
use crate::shared::{Guard, Pass, Process, Shared, State, pass};
use std::collections::VecDeque;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

// Pipes

const PAGE: usize = 4096;

/// Linux's pipes hold pages and not bytes. A short write goes on in the last page if it fits there whole.
struct Page { bytes: Vec<u8>, start: usize, grows: bool, is_packet: bool }
pass!(Page { bytes, start, grows, is_packet });

impl Page { fn left(&self) -> &[u8] { &self.bytes[self.start..] } }

pub struct Content {
    pages: VecDeque<Page>,
    /// How many pages fit.
    limit: usize,
    /// With `O_DIRECT`, a read takes what one write put in.
    keeps_packets: bool,
    has_reader: bool,
    has_writer: bool,
    news: [u32; 2],
    /// How often each side of a pipe with a name was opened.
    opened: [u32; 2],
    /// For the keyboard: whether somebody waits for a key, as it's read only then.
    wanted: Option<bool>,
}

pass!(Content { pages, limit, keeps_packets, has_reader, has_writer, news, opened, wanted });
pub type Pipe = Shared<Content>;

impl State for Content {
    const MOST: usize = (1 << 20) / PAGE * (PAGE + 32) + (1 << 12);
    fn closed(&mut self, side: usize) {
        if side == WRITER { self.has_writer = false } else { self.has_reader = false }
        self.news[1 - side] += 1;
        // Nobody can read the rest any more.
        if !self.has_reader && !self.has_writer { self.pages.clear(); }
    }
}

const WRITER: usize = 1;

/// One end of a pipe. It goes away with the last number that stands for it.
pub struct End { pub pipe: Arc<Pipe>, pub writes: bool }

pub fn pipe(keeps_packets: bool) -> (End, End) {
    let content = Content { pages: VecDeque::new(), limit: 16, keeps_packets, has_reader: true, has_writer: true, news: [0; 2], opened: [0; 2], wanted: None };
    let pipe = Shared::new(content, [1, 1]);
    (End { pipe: pipe.clone(), writes: false }, End { pipe, writes: true })
}

/// A pipe with a name, which is in a folder like a file. `id` tells it from others in all processes. Whoever opens one
/// side waits until somebody opens the other, unless it `waits` for nothing.
pub fn open_named(id: u64, reads: bool, writes: bool, waits: bool) -> Result<(Option<End>, Option<End>), i64> {
    const NOBODY_READS: i64 = -6;
    let fresh = Content { pages: VecDeque::new(), limit: 16, keeps_packets: false, has_reader: false, has_writer: false, news: [0; 2], opened: [0; 2], wanted: None };
    let sides = [reads as u32, writes as u32];
    let (mut before, mut is_met) = ([0; 2], false);
    let pipe = Shared::join(id, fresh, sides, |content| {
        before = content.opened;
        // Whoever is there now may be gone by the time that this one looks again.
        is_met = if reads { content.has_writer } else { content.has_reader };
        (content.has_reader, content.has_writer) = (content.has_reader || reads, content.has_writer || writes);
        for side in 0..2 { content.opened[side] += sides[side]; }
    }).ok_or(-12)?;
    pipe.turn.next();
    let ends = (reads.then(|| End { pipe: pipe.clone(), writes: false }), writes.then(|| End { pipe: pipe.clone(), writes: true }));
    if reads && writes || is_met { return Ok(ends); }
    loop {
        let seen = pipe.turn.now();
        {
            let content = pipe.lock();
            let other = if reads { content.has_writer } else { content.has_reader };
            // It counts, too, if somebody came and has gone again.
            if other || content.opened[reads as usize] != before[reads as usize] { return Ok(ends); }
        }
        if !waits { return if writes { Err(NOBODY_READS) } else { Ok(ends) }; }
        if signals::interrupts() { return Err(RESTARTS); }
        pipe.turn.wait(seen, None);
    }
}

impl Content {
    fn is_full(&self) -> bool { self.pages.len() >= self.limit }

    fn copy_to(&self, to: &mut [u8]) -> usize {
        let mut done = 0;
        for page in &self.pages {
            let size = page.left().len().min(to.len() - done);
            to[done..done + size].copy_from_slice(&page.left()[..size]);
            done += size;
            if done == to.len() || page.is_packet { break; }
        }
        done
    }

    /// Whoever waits to write only hears of it when there was no room before.
    fn remove(&mut self, size: usize, loses_rest_of_packet: bool) {
        let (was_full, mut size) = (self.is_full(), size);
        while let Some(page) = self.pages.front_mut().filter(|_| size > 0) {
            let left = page.left().len();
            let is_lost = page.is_packet && loses_rest_of_packet;
            if size < left && !is_lost { page.start += size; break; }
            self.pages.pop_front();
            size = if is_lost { 0 } else { size - left };
        }
        if was_full && !self.is_full() { self.news[1] += 1; }
    }
}

impl End {
    /// Somebody wants to read and there is nothing yet.
    fn ask(&self, mut content: Guard<'_, Content>) {
        if content.wanted != Some(false) { return; }
        content.wanted = Some(true);
        drop(content);
        self.pipe.turn.next();
    }

    pub fn only_on_demand(&self) { self.pipe.lock().wanted = Some(false); }

    /// Waits until somebody asks. False, if nobody ever will.
    pub fn is_wanted(&self) -> bool {
        loop {
            let seen = self.pipe.turn.now();
            { let content = self.pipe.lock(); if !content.has_reader { return false; } if content.wanted == Some(true) { return true; } }
            self.pipe.turn.wait(seen, None);
        }
    }

    /// Whoever reads next hears that this is the end, and can go on after that.
    pub fn put_end(&self) {
        let mut content = self.pipe.lock();
        content.pages.push_back(Page { bytes: vec![], start: 0, grows: false, is_packet: false });
        content.news[0] += 1;
        content.wanted = content.wanted.map(|_| false);
        drop(content);
        self.pipe.turn.next();
    }

    pub fn forget(&self) { self.pipe.lock().pages.clear(); }

    /// The same end once more in this process.
    pub fn another(&self) -> End {
        self.pipe.give(Process::own(), if self.writes { [0, 1] } else { [1, 0] });
        End { pipe: self.pipe.clone(), writes: self.writes }
    }

    /// Tells this pipe from others.
    pub fn place(&self) -> u64 { self.pipe.id }

    pub fn capacity(&self) -> i64 { (self.pipe.lock().limit * PAGE) as i64 }

    pub fn set_capacity(&self, wanted: u32) -> i64 {
        if wanted > 1 << 31 { return EINVAL; }
        let (mut content, size) = (self.pipe.lock(), (wanted as usize).max(PAGE).next_power_of_two());
        if size / PAGE > content.limit && size > 1 << 20 { return -1; }
        if content.pages.len() > size / PAGE { return -16; }
        content.limit = size / PAGE;
        drop(content);
        self.pipe.turn.next();
        size as i64
    }

    pub fn keep_packets(&self, is_on: bool) { self.pipe.lock().keeps_packets = is_on; }

    /// Reads, and leaves it in the pipe unless this `removes` it.
    pub fn take(&self, to: &mut [u8], removes: bool) -> Option<i64> {
        if self.writes { return Some(EBADF); }
        if to.is_empty() { return Some(0); }
        let mut content = self.pipe.lock();
        if content.pages.is_empty() {
            let result = if content.has_writer { None } else { Some(0) };
            self.ask(content);
            return result;
        }
        // The end of what somebody typed, after which more may come.
        if content.pages[0].left().is_empty() { content.pages.pop_front(); return Some(0); }
        let size = content.copy_to(to);
        if removes {
            content.remove(size, true);
            drop(content);
            self.pipe.turn.next();
        }
        Some(size as i64)
    }

    /// Takes out what was looked at.
    pub fn skip(&self, size: usize) {
        self.pipe.lock().remove(size, false);
        self.pipe.turn.next();
    }

    /// How many bytes wait to be read.
    pub fn waiting(&self) -> usize { self.pipe.lock().pages.iter().map(|p| p.left().len()).sum() }

    /// How many pages are free, once at least one is.
    pub fn free_pages(&self, waits: bool) -> Result<usize, i64> {
        loop {
            let seen = self.pipe.turn.now();
            {
                let content = self.pipe.lock();
                if !content.has_reader { return Err(EPIPE); }
                if !content.is_full() { return Ok(content.limit - content.pages.len()); }
            }
            if !waits { return Err(AGAIN); }
            if signals::interrupts() { return Err(RESTARTS); }
            self.pipe.turn.wait(seen, None);
        }
    }

    /// Puts pages of a file in, the first of which starts at `offset` in its page. Returns how much fitted.
    pub fn put_pages(&self, from: &[u8], offset: u64) -> usize {
        let (mut content, mut done) = (self.pipe.lock(), 0);
        while done < from.len() && !content.is_full() {
            let size = (PAGE - (offset as usize + done) % PAGE).min(from.len() - done);
            content.pages.push_back(Page { bytes: from[done..done + size].to_vec(), start: 0, grows: false, is_packet: false });
            done += size;
        }
        content.news[0] += 1;
        drop(content);
        self.pipe.turn.next();
        done
    }
}

impl Drop for End { fn drop(&mut self) { self.pipe.leave(self.writes as usize); } }

impl Object for End {
    fn read(&self, to: &mut [u8]) -> Option<i64> { self.take(to, true) }

    fn write(&self, from: &[u8]) -> Option<i64> {
        if !self.writes { return Some(EBADF); }
        if from.is_empty() { return Some(0); }
        let mut content = self.pipe.lock();
        if !content.has_reader { return Some(EPIPE); }
        let (mut done, short) = (0, from.len() % PAGE);
        if short > 0 && let Some(last) = content.pages.back_mut().filter(|p| p.grows && p.bytes.len() + short <= PAGE) {
            last.bytes.extend(&from[..short]);
            done = short;
        }
        let keeps_packets = content.keeps_packets;
        while done < from.len() && !content.is_full() {
            let size = (from.len() - done).min(PAGE);
            content.pages.push_back(Page { bytes: from[done..done + size].to_vec(), start: 0, grows: !keeps_packets, is_packet: keeps_packets });
            done += size;
        }
        if done == 0 { return None; }
        content.wanted = content.wanted.map(|_| false);
        content.news[0] += 1;
        drop(content);
        self.pipe.turn.next();
        Some(done as i64)
    }

    fn ready(&self) -> u32 {
        let content = self.pipe.lock();
        if self.writes { return when(!content.is_full(), OUT) | when(!content.has_reader, ERR); }
        let (is_empty, result) = (content.pages.is_empty(), when(!content.pages.is_empty(), IN) | when(!content.has_writer, HUP));
        if is_empty { self.ask(content); }
        result
    }

    fn turn(&self) -> &Turn { &self.pipe.turn }
    fn news(&self) -> [u32; 2] { self.pipe.lock().news }
    fn mode(&self) -> u32 { 0o010600 }
    fn pipe(&self) -> Option<&End> { Some(self) }

    fn give(&self, to: &Receiver) -> Option<(u8, Vec<u8>)> {
        if !self.pipe.give(to.process, if self.writes { [0, 1] } else { [1, 0] }) { return None; }
        let mut rest = vec![];
        (self.pipe.id, self.writes).put(&mut rest);
        Some((events::PIPE, rest))
    }
}

/// A pipe with a name that was opened for both at once.
pub struct BothEnds(pub End, pub End);

impl Object for BothEnds {
    fn read(&self, to: &mut [u8]) -> Option<i64> { self.0.read(to) }
    fn write(&self, from: &[u8]) -> Option<i64> { self.1.write(from) }
    fn ready(&self) -> u32 { self.0.ready() | self.1.ready() }
    fn turn(&self) -> &Turn { self.0.turn() }
    fn news(&self) -> [u32; 2] { self.0.news() }
    fn mode(&self) -> u32 { 0o010600 }

    fn give(&self, to: &Receiver) -> Option<(u8, Vec<u8>)> { self.0.pipe.give(to.process, [1, 1]).then(|| (events::BOTH_ENDS, self.0.pipe.id.to_le_bytes().to_vec())) }
}

/// Copies from one pipe to another, and takes it out of the first if this `moves` it. Whole pages go over as they are.
pub fn between(source: &End, target: &End, size: usize, waits: bool, moves: bool) -> i64 {
    if Arc::ptr_eq(&source.pipe, &target.pipe) { return EINVAL; }
    let mut done = 0;
    loop {
        // First something has to be there, and then room for it.
        loop {
            let seen = source.pipe.turn.now();
            { let input = source.pipe.lock(); if !input.pages.is_empty() || !input.has_writer { break; } }
            if !waits { return AGAIN; }
            if signals::interrupts() { return RESTARTS; }
            source.pipe.turn.wait(seen, None);
        }
        loop {
            let seen = target.pipe.turn.now();
            { let output = target.pipe.lock(); if !output.is_full() { break; } if !output.has_reader { return EPIPE; } }
            if !waits { return AGAIN; }
            if signals::interrupts() { return RESTARTS; }
            target.pipe.turn.wait(seen, None);
        }
        // Always in this order, so that two threads can't each wait for the other's.
        let (first, second) = if source.pipe.id < target.pipe.id { (&source.pipe, &target.pipe) } else { (&target.pipe, &source.pipe) };
        let (mut a, mut b) = (first.lock(), second.lock());
        let (input, output) = if Arc::ptr_eq(first, &source.pipe) { (&mut *a, &mut *b) } else { (&mut *b, &mut *a) };
        if !output.has_reader { return EPIPE; }
        let mut next = 0;
        while done < size && !output.is_full() && let Some(page) = input.pages.get(next) {
            let part = page.left().len().min(size - done);
            let is_moved = moves && part == page.left().len();
            output.pages.push_back(Page { bytes: page.bytes[..page.start + part].to_vec(), start: page.start, grows: page.grows && is_moved, is_packet: page.is_packet });
            done += part;
            if moves { input.remove(part, false); } else { next += 1; }
        }
        let is_over = done > 0 || input.pages.is_empty() && !input.has_writer;
        if done > 0 { output.news[0] += 1; }
        drop((a, b));
        if is_over {
            target.pipe.turn.next();
            if moves { source.pipe.turn.next(); }
            return done as i64;
        }
    }
}

// Pairs

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { Stream = 1, Datagram = 2, Sequence = 5 }

struct Message { bytes: Vec<u8>, start: usize, weight: usize }
pass!(Message { bytes, start, weight });

#[derive(Default)]
pub struct Side {
    queue: VecDeque<Message>,
    news: [u32; 2],
    stops_reading: bool,
    stops_writing: bool,
    /// The other end went away without reading everything. It hears of that once.
    was_reset: bool,
    is_gone: bool,
    /// It sent something to an end that had gone away.
    is_alone: bool,
}
pass!(Side { queue, news, stops_reading, stops_writing, was_reset, is_gone, is_alone });

impl Side {
    /// What the messages that wait here cost the one that sent them.
    fn weight(&self) -> usize { self.queue.iter().map(|m| m.weight).sum() }
}

pub struct Both { sides: [Side; 2], tells_of_ends: bool }
pass!(Both { sides, tells_of_ends });

impl Index<usize> for Both { type Output = Side; fn index(&self, side: usize) -> &Side { &self.sides[side] } }
impl IndexMut<usize> for Both { fn index_mut(&mut self, side: usize) -> &mut Side { &mut self.sides[side] } }

impl State for Both {
    const MOST: usize = 2 << 20;
    fn closed(&mut self, side: usize) {
        let had_some = std::mem::take(&mut self[side].queue).iter().any(|m| m.start < m.bytes.len());
        self[side].is_gone = true;
        let tells = self.tells_of_ends;
        let other = &mut self[1 - side];
        if tells {
            (other.stops_reading, other.stops_writing) = (true, true);
            other.was_reset |= had_some;
        }
        for news in &mut other.news { *news += 1; }
    }
}

/// One of two sockets that are connected with each other and nothing else.
pub struct Paired { pub both: Arc<Shared<Both>>, pub side: usize, kind: Kind }

pub fn pair(kind: Kind) -> (Paired, Paired) {
    // Both share a turn, so that waiting for one end hears of everything about it.
    let both = Shared::new(Both { sides: Default::default(), tells_of_ends: kind != Kind::Datagram }, [1, 1]);
    (Paired { both: both.clone(), side: 0, kind }, Paired { both, side: 1, kind })
}

/// What Linux lets one end have on its way.
pub const BUFFER: usize = 212_992;

/// What a message of this size takes of that: its own bytes as Linux allocates them, and what describes it.
fn weight(size: usize) -> usize {
    const MOST_IN_ONE: usize = 16_384 - 320;
    let pages = size.saturating_sub(MOST_IN_ONE).next_multiple_of(PAGE).min(16 * PAGE);
    let pages = if size > MOST_IN_ONE { pages } else { 0 };
    (size.saturating_sub(pages) + 320).next_power_of_two().max(512) + pages + 256
}

/// How much was read and how long the message was, or an error.
type Got = Result<(usize, usize), i64>;

impl Paired {
    pub fn kind(&self) -> Kind { self.kind }

    /// The same side of it in another process.
    pub fn open(id: u64, side: usize, kind: u8) -> Option<Paired> {
        Some(Paired { both: Shared::open(id)?, side, kind: [Kind::Stream, Kind::Datagram, Kind::Sequence].into_iter().find(|&k| k as u8 == kind)? })
    }

    fn try_receive(&self, to: &mut [u8], removes: bool) -> Option<Got> {
        let mut sides = self.both.lock();
        let (own, keeps_messages) = (&mut sides[self.side], self.kind != Kind::Stream);
        if own.was_reset && (keeps_messages || own.queue.is_empty()) {
            own.was_reset = false;
            return Some(Err(-104));
        }
        if own.queue.is_empty() { return if own.stops_reading && self.kind != Kind::Datagram { Some(Ok((0, 0))) } else { None }; }
        let (mut done, mut next, mut whole) = (0, 0, 0);
        while let Some(message) = own.queue.get_mut(next) {
            let left = &message.bytes[message.start..];
            let size = left.len().min(to.len() - done);
            to[done..done + size].copy_from_slice(&left[..size]);
            done += size;
            whole = if keeps_messages { left.len() } else { done };
            let is_used_up = keeps_messages || size == left.len();
            if !removes { next += 1; } else if is_used_up { own.queue.pop_front(); } else { message.start += size; }
            if keeps_messages || done == to.len() { break; }
        }
        if removes {
            sides[1 - self.side].news[1] += 1;
            drop(sides);
            self.both.turn.next();
        }
        Some(Ok((done, whole)))
    }

    pub fn receive(&self, to: &mut [u8], removes: bool, waits: bool) -> Got {
        loop {
            let seen = self.both.turn.now();
            if let Some(result) = self.try_receive(to, removes) { return result; }
            if !waits { return Err(AGAIN); }
            if self.is_over() { return Ok((0, 0)); }
            if signals::interrupts() { return Err(RESTARTS); }
            self.both.turn.wait(seen, None);
        }
    }

    /// What can be read, or the size of the next message where each is read alone.
    pub fn waiting(&self) -> usize {
        let most = if self.kind == Kind::Datagram { 1 } else { usize::MAX };
        self.both.lock()[self.side].queue.iter().take(most).map(|m| m.bytes.len() - m.start).sum()
    }

    /// What went wrong since somebody last asked.
    /// A datagram socket loses the other one once it knows that it's gone.
    pub fn is_alone(&self) -> bool { self.both.lock()[self.side].is_alone }

    pub fn take_error(&self) -> i32 { if std::mem::take(&mut self.both.lock()[self.side].was_reset) { 104 } else { 0 } }
}

impl Drop for Paired { fn drop(&mut self) { self.both.leave(self.side); } }

impl Object for Paired {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if to.is_empty() { return Some(0); }
        self.try_receive(to, true).map(|got| got.map_or_else(|error| error, |got| got.0 as i64))
    }

    fn write(&self, from: &[u8]) -> Option<i64> {
        const MOST_AT_ONCE: usize = BUFFER / 2 - 64;
        let mut sides = self.both.lock();
        let (kind, other) = (self.kind, 1 - self.side);
        let own = &mut sides[self.side];
        if kind == Kind::Stream {
            if own.stops_writing { return Some(EPIPE); }
            if from.is_empty() { return Some(0); }
        } else {
            if own.was_reset { own.was_reset = false; return Some(-104); }
            if from.len() > BUFFER - 32 { return Some(-90); }
            if own.stops_writing { return Some(EPIPE); }
            if own.is_alone { return Some(-107); }
        }
        let (mut done, mut used) = (0, sides[other].weight());
        if used >= BUFFER { return None; }
        if sides[other].is_gone {
            // It loses what it hasn't read yet, too.
            let own = &mut sides[self.side];
            own.is_alone = true;
            own.queue.clear();
            return Some(-111);
        }
        if sides[other].stops_reading { return Some(EPIPE); }
        loop {
            let size = if kind == Kind::Stream { (from.len() - done).min(MOST_AT_ONCE) } else { from.len() };
            let weight = weight(size);
            sides[other].queue.push_back(Message { bytes: from[done..done + size].to_vec(), start: 0, weight });
            (done, used) = (done + size, used + weight);
            if done == from.len() || used >= BUFFER { break; }
        }
        sides[other].news[0] += 1;
        drop(sides);
        self.both.turn.next();
        Some(done as i64)
    }

    fn ready(&self) -> u32 {
        let sides = self.both.lock();
        let own = &sides[self.side];
        when(own.was_reset, ERR) | when(own.stops_reading, IN | RDHUP) | when(own.stops_reading && own.stops_writing, HUP)
            | when(!own.queue.is_empty(), IN) | when(sides[1 - self.side].weight() * 4 <= BUFFER, OUT)
    }

    fn turn(&self) -> &Turn { &self.both.turn }
    fn news(&self) -> [u32; 2] { self.both.lock()[self.side].news }
    fn mode(&self) -> u32 { 0o140777 }
    fn pair(&self) -> Option<&Paired> { Some(self) }

    fn give(&self, to: &Receiver) -> Option<(u8, Vec<u8>)> {
        if !self.both.give(to.process, if self.side == 1 { [0, 1] } else { [1, 0] }) { return None; }
        let mut rest = vec![];
        (self.both.id, [self.side as u8, self.kind as u8]).put(&mut rest);
        Some((events::PAIR, rest))
    }
    fn is_over(&self) -> bool { self.both.lock()[self.side].stops_reading }

    fn shut_down(&self, how: u64) -> i64 {
        if how > 2 { return EINVAL; }
        let mut sides = self.both.lock();
        let (reading, writing) = (how != 1, how != 0);
        let own = &mut sides[self.side];
        (own.stops_reading, own.stops_writing) = (own.stops_reading | reading, own.stops_writing | writing);
        if self.kind != Kind::Datagram {
            let other = &mut sides[1 - self.side];
            (other.stops_reading, other.stops_writing) = (other.stops_reading | writing, other.stops_writing | reading);
        }
        for side in &mut sides.sides { for news in &mut side.news { *news += 1; } }
        drop(sides);
        self.both.turn.next();
        0
    }
}

/// Reads from something into a pipe, as only a pipe can say whether there is something to read.
pub fn pump(mut read: impl FnMut(&mut [u8]) -> i64 + Send + 'static, closes: impl FnOnce() + Send + 'static) -> End {
    let (reader, writer) = pipe(false);
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; 1 << 14];
        loop {
            let size = read(&mut buffer);
            if size <= 0 || events::write(&writer, &buffer[..size as usize], true) < 0 { break; }
        }
        closes();
    });
    reader
}
