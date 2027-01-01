//! Pipes, and pairs of connected sockets. Nobody outside this process ever has the other end, so these can follow
//! Linux to the byte: how much fits, which writes stay whole, and what one end hears once the other is gone.

use crate::events::{self, AGAIN, EBADF, EINVAL, EPIPE, ERR, HUP, IN, OUT, Object, RDHUP, Turn, when};
use crate::signals::{self, RESTARTS};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

// Pipes

const PAGE: usize = 4096;

/// Linux's pipes hold pages and not bytes. A short write goes on in the last page if it fits there whole.
struct Page { bytes: Vec<u8>, start: usize, grows: bool, is_packet: bool }

impl Page { fn left(&self) -> &[u8] { &self.bytes[self.start..] } }

struct Content {
    pages: VecDeque<Page>,
    /// How many pages fit.
    limit: usize,
    /// With `O_DIRECT`, a read takes what one write put in.
    keeps_packets: bool,
    has_reader: bool,
    has_writer: bool,
    news: [u32; 2],
}

pub struct Pipe { content: Mutex<Content>, turn: Turn }

/// One end of a pipe. It goes away with the last number that stands for it.
pub struct End { pipe: Arc<Pipe>, writes: bool }

pub fn pipe(keeps_packets: bool) -> (End, End) {
    let content = Content { pages: VecDeque::new(), limit: 16, keeps_packets, has_reader: true, has_writer: true, news: [0; 2] };
    let pipe = Arc::new(Pipe { content: Mutex::new(content), turn: Turn::new() });
    (End { pipe: pipe.clone(), writes: false }, End { pipe, writes: true })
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
    /// Tells this pipe from others.
    pub fn place(&self) -> u64 { Arc::as_ptr(&self.pipe) as u64 }

    pub fn capacity(&self) -> i64 { (self.pipe.content.lock().unwrap().limit * PAGE) as i64 }

    pub fn set_capacity(&self, wanted: u32) -> i64 {
        if wanted > 1 << 31 { return EINVAL; }
        let (mut content, size) = (self.pipe.content.lock().unwrap(), (wanted as usize).max(PAGE).next_power_of_two());
        if size / PAGE > content.limit && size > 1 << 20 { return -1; }
        if content.pages.len() > size / PAGE { return -16; }
        content.limit = size / PAGE;
        drop(content);
        self.pipe.turn.next();
        size as i64
    }

    pub fn keep_packets(&self, is_on: bool) { self.pipe.content.lock().unwrap().keeps_packets = is_on; }

    /// Reads, and leaves it in the pipe unless this `removes` it.
    pub fn take(&self, to: &mut [u8], removes: bool) -> Option<i64> {
        if self.writes { return Some(EBADF); }
        if to.is_empty() { return Some(0); }
        let mut content = self.pipe.content.lock().unwrap();
        if content.pages.is_empty() { return if content.has_writer { None } else { Some(0) }; }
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
        self.pipe.content.lock().unwrap().remove(size, false);
        self.pipe.turn.next();
    }

    /// How many bytes wait to be read.
    pub fn waiting(&self) -> usize { self.pipe.content.lock().unwrap().pages.iter().map(|p| p.left().len()).sum() }

    /// How many pages are free, once at least one is.
    pub fn free_pages(&self, waits: bool) -> Result<usize, i64> {
        loop {
            let seen = self.pipe.turn.now();
            {
                let content = self.pipe.content.lock().unwrap();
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
        let (mut content, mut done) = (self.pipe.content.lock().unwrap(), 0);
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

impl Drop for End {
    fn drop(&mut self) {
        let mut content = self.pipe.content.lock().unwrap();
        if self.writes { content.has_writer = false } else { content.has_reader = false }
        content.news[!self.writes as usize] += 1;
        drop(content);
        self.pipe.turn.next();
    }
}

impl Object for End {
    fn read(&self, to: &mut [u8]) -> Option<i64> { self.take(to, true) }

    fn write(&self, from: &[u8]) -> Option<i64> {
        if !self.writes { return Some(EBADF); }
        if from.is_empty() { return Some(0); }
        let mut content = self.pipe.content.lock().unwrap();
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
        content.news[0] += 1;
        drop(content);
        self.pipe.turn.next();
        Some(done as i64)
    }

    fn ready(&self) -> u32 {
        let content = self.pipe.content.lock().unwrap();
        if self.writes { when(!content.is_full(), OUT) | when(!content.has_reader, ERR) } else { when(!content.pages.is_empty(), IN) | when(!content.has_writer, HUP) }
    }

    fn turn(&self) -> &Turn { &self.pipe.turn }
    fn news(&self) -> [u32; 2] { self.pipe.content.lock().unwrap().news }
    fn mode(&self) -> u32 { 0o010600 }
    fn pipe(&self) -> Option<&End> { Some(self) }
}

/// Copies from one pipe to another, and takes it out of the first if this `moves` it. Whole pages go over as they are.
pub fn between(source: &End, target: &End, size: usize, waits: bool, moves: bool) -> i64 {
    if Arc::ptr_eq(&source.pipe, &target.pipe) { return EINVAL; }
    let mut done = 0;
    loop {
        // First something has to be there, and then room for it.
        loop {
            let seen = source.pipe.turn.now();
            { let input = source.pipe.content.lock().unwrap(); if !input.pages.is_empty() || !input.has_writer { break; } }
            if !waits { return AGAIN; }
            if signals::interrupts() { return RESTARTS; }
            source.pipe.turn.wait(seen, None);
        }
        loop {
            let seen = target.pipe.turn.now();
            { let output = target.pipe.content.lock().unwrap(); if !output.is_full() { break; } if !output.has_reader { return EPIPE; } }
            if !waits { return AGAIN; }
            if signals::interrupts() { return RESTARTS; }
            target.pipe.turn.wait(seen, None);
        }
        // Always in this order, so that two threads can't each wait for the other's.
        let (first, second) = if Arc::as_ptr(&source.pipe) < Arc::as_ptr(&target.pipe) { (&source.pipe, &target.pipe) } else { (&target.pipe, &source.pipe) };
        let (mut a, mut b) = (first.content.lock().unwrap(), second.content.lock().unwrap());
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

#[derive(Default)]
struct Side {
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

impl Side {
    /// What the messages that wait here cost the one that sent them.
    fn weight(&self) -> usize { self.queue.iter().map(|m| m.weight).sum() }
}

struct Both { sides: Mutex<[Side; 2]>, turn: Turn, kind: Kind }

/// One of two sockets that are connected with each other and nothing else.
pub struct Paired { both: Arc<Both>, side: usize }

pub fn pair(kind: Kind) -> (Paired, Paired) {
    // Both share a turn, so that waiting for one end hears of everything about it.
    let both = Arc::new(Both { sides: Mutex::default(), turn: Turn::new(), kind });
    (Paired { both: both.clone(), side: 0 }, Paired { both, side: 1 })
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
    pub fn kind(&self) -> Kind { self.both.kind }

    fn try_receive(&self, to: &mut [u8], removes: bool) -> Option<Got> {
        let mut sides = self.both.sides.lock().unwrap();
        let (own, keeps_messages) = (&mut sides[self.side], self.both.kind != Kind::Stream);
        if own.was_reset && (keeps_messages || own.queue.is_empty()) {
            own.was_reset = false;
            return Some(Err(-104));
        }
        if own.queue.is_empty() { return if own.stops_reading && self.both.kind != Kind::Datagram { Some(Ok((0, 0))) } else { None }; }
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
        let most = if self.both.kind == Kind::Datagram { 1 } else { usize::MAX };
        self.both.sides.lock().unwrap()[self.side].queue.iter().take(most).map(|m| m.bytes.len() - m.start).sum()
    }

    /// What went wrong since somebody last asked.
    /// A datagram socket loses the other one once it knows that it's gone.
    pub fn is_alone(&self) -> bool { self.both.sides.lock().unwrap()[self.side].is_alone }

    pub fn take_error(&self) -> i32 { if std::mem::take(&mut self.both.sides.lock().unwrap()[self.side].was_reset) { 104 } else { 0 } }
}

impl Drop for Paired {
    fn drop(&mut self) {
        let mut sides = self.both.sides.lock().unwrap();
        let had_some = std::mem::take(&mut sides[self.side].queue).iter().any(|m| m.start < m.bytes.len());
        sides[self.side].is_gone = true;
        let other = &mut sides[1 - self.side];
        if self.both.kind != Kind::Datagram {
            (other.stops_reading, other.stops_writing) = (true, true);
            other.was_reset |= had_some;
        }
        for news in &mut other.news { *news += 1; }
        drop(sides);
        self.both.turn.next();
    }
}

impl Object for Paired {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if to.is_empty() { return Some(0); }
        self.try_receive(to, true).map(|got| got.map_or_else(|error| error, |got| got.0 as i64))
    }

    fn write(&self, from: &[u8]) -> Option<i64> {
        const MOST_AT_ONCE: usize = BUFFER / 2 - 64;
        let mut sides = self.both.sides.lock().unwrap();
        let (kind, other) = (self.both.kind, 1 - self.side);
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
        let sides = self.both.sides.lock().unwrap();
        let own = &sides[self.side];
        when(own.was_reset, ERR) | when(own.stops_reading, IN | RDHUP) | when(own.stops_reading && own.stops_writing, HUP)
            | when(!own.queue.is_empty(), IN) | when(sides[1 - self.side].weight() * 4 <= BUFFER, OUT)
    }

    fn turn(&self) -> &Turn { &self.both.turn }
    fn news(&self) -> [u32; 2] { self.both.sides.lock().unwrap()[self.side].news }
    fn mode(&self) -> u32 { 0o140777 }
    fn pair(&self) -> Option<&Paired> { Some(self) }
    fn is_over(&self) -> bool { self.both.sides.lock().unwrap()[self.side].stops_reading }

    fn shut_down(&self, how: u64) -> i64 {
        if how > 2 { return EINVAL; }
        let mut sides = self.both.sides.lock().unwrap();
        let (reading, writing) = (how != 1, how != 0);
        let own = &mut sides[self.side];
        (own.stops_reading, own.stops_writing) = (own.stops_reading | reading, own.stops_writing | writing);
        if self.both.kind != Kind::Datagram {
            let other = &mut sides[1 - self.side];
            (other.stops_reading, other.stops_writing) = (other.stops_reading | writing, other.stops_writing | reading);
        }
        for side in &mut *sides { for news in &mut side.news { *news += 1; } }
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
