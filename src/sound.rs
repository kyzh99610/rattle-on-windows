//! Sound for Linux programs. Nearly all of them give it to PulseAudio, through a local socket. Here that server is a
//! thread in the program itself, which hands the sound on to Windows. Each connection has a server of its own, as
//! Windows mixes the sound of all.
//!
//! What goes through the socket is either sound or a message, in which each part begins with a letter that tells its
//! kind. All numbers have their highest byte first.

mod speaker;

use crate::calls::is_traced;
use crate::events::{self, Object, Waits};
use crate::pipes::{self, About, Kind, Paired};
use crate::win::{GetCurrentThread, SetThreadPriority};
use crate::{display, system};
use speaker::Speaker;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

const SOCKET: &str = "pulse/native";

/// What programs find in `PULSE_SERVER`.
pub fn address() -> String { format!("unix:{}/{SOCKET}", display::FOLDER) }

/// Whether this is where programs find the server.
pub fn is_at(name: &[u8]) -> bool { std::str::from_utf8(name).ok().and_then(|name| name.strip_prefix(display::FOLDER)).is_some_and(|rest| rest.trim_start_matches('/') == SOCKET) }

/// Takes a connection, and returns the program's end of it.
pub fn welcome(about: About, name: &[u8]) -> Paired {
    let (own, its) = pipes::pair_of(Kind::Stream, [about, About { who: pipes::who(), name: name.to_vec() }]);
    let _ = std::thread::Builder::new().name("sound".into()).spawn(move || serve(its));
    own
}

/// The version of the protocol that is spoken here. Newer parts are only about sharing memory.
const VERSION: u32 = 32;
const NOBODY: u32 = u32::MAX;
const FULL: u32 = 0x1_0000;

// Messages

type Properties = Vec<(String, Vec<u8>)>;

/// Reads a message, part by part.
struct Reading<'a> { left: &'a [u8], is_bad: bool }

impl Reading<'_> {
    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let Some((first, rest)) = self.left.split_first_chunk() else { self.is_bad = true; self.left = &[]; return [0; N] };
        self.left = rest;
        *first
    }
    fn kind(&mut self, wanted: u8) { if self.bytes() != [wanted] { self.is_bad = true; } }
    fn word(&mut self) -> u32 { u32::from_be_bytes(self.bytes()) }
    fn many(&mut self, size: usize) -> Vec<u8> {
        if size > self.left.len() { self.is_bad = true; return vec![]; }
        let (first, rest) = self.left.split_at(size);
        self.left = rest;
        first.to_vec()
    }

    fn number(&mut self) -> u32 { self.kind(b'L'); self.word() }
    fn byte(&mut self) -> u8 { self.kind(b'B'); self.bytes::<1>()[0] }
    fn flag(&mut self) -> bool { match self.bytes() { [b'1'] => true, [b'0'] => false, _ => { self.is_bad = true; false } } }
    fn blob(&mut self) -> Vec<u8> { self.kind(b'x'); let size = self.word() as usize; self.many(size) }
    fn text(&mut self) -> Option<String> {
        match self.bytes() { [b't'] => {} [b'N'] => return None, _ => { self.is_bad = true; return None; } }
        let size = self.left.iter().position(|&b| b == 0).unwrap_or(self.left.len());
        let text = self.many(size);
        self.bytes::<1>();
        Some(String::from_utf8_lossy(&text).into_owned())
    }
    fn form(&mut self) -> Form { self.kind(b'a'); let [kind, channels] = self.bytes(); Form { kind, channels, rate: self.word() } }
    fn places(&mut self) -> Vec<u8> { self.kind(b'm'); let [count] = self.bytes(); self.many(count as usize) }
    fn volumes(&mut self) -> Vec<u32> { self.kind(b'v'); let [count] = self.bytes(); (0..count).map(|_| self.word()).collect() }
    fn time(&mut self) -> [u32; 2] { self.kind(b'T'); [self.word(), self.word()] }
    fn properties(&mut self) -> Properties {
        self.kind(b'P');
        let mut all = vec![];
        while !self.is_bad && let Some(name) = self.text() { self.number(); all.push((name, self.blob())); }
        all
    }
}

/// Writes one, part by part.
#[derive(Default)]
struct Writing(Vec<u8>);

impl Writing {
    fn part(mut self, kind: u8, content: &[u8]) -> Writing { self.0.push(kind); self.0.extend(content); self }
    fn number(self, n: u32) -> Writing { self.part(b'L', &n.to_be_bytes()) }
    fn byte(self, n: u8) -> Writing { self.part(b'B', &[n]) }
    fn flag(self, is_on: bool) -> Writing { self.part(if is_on { b'1' } else { b'0' }, &[]) }
    fn span(self, micros: u64) -> Writing { self.part(b'U', &micros.to_be_bytes()) }
    fn count(self, n: u64) -> Writing { self.part(b'R', &n.to_be_bytes()) }
    fn place(self, n: i64) -> Writing { self.part(b'r', &n.to_be_bytes()) }
    fn volume(self, n: u32) -> Writing { self.part(b'V', &n.to_be_bytes()) }
    fn time(self, [seconds, micros]: [u32; 2]) -> Writing { self.part(b'T', &[seconds.to_be_bytes(), micros.to_be_bytes()].concat()) }
    fn text(self, text: &str) -> Writing { let mut new = self.part(b't', text.as_bytes()); new.0.push(0); new }
    fn nothing(self) -> Writing { self.part(b'N', &[]) }
    fn form(self, form: &Form) -> Writing { let mut new = self.part(b'a', &[form.kind, form.channels]); new.0.extend(form.rate.to_be_bytes()); new }
    fn places(self, places: &[u8]) -> Writing { let mut new = self.part(b'm', &[places.len() as u8]); new.0.extend(places); new }
    fn volumes(self, all: &[u32]) -> Writing { let mut new = self.part(b'v', &[all.len() as u8]); all.iter().for_each(|n| new.0.extend(n.to_be_bytes())); new }
    fn properties(self, all: &Properties) -> Writing {
        let new = all.iter().fold(self.part(b'P', &[]), |new, (name, value)| {
            let size = value.len() as u32;
            new.text(name).number(size).part(b'x', &[&size.to_be_bytes()[..], value].concat())
        });
        new.nothing()
    }
    /// How PulseAudio describes sound that isn't packed.
    fn described(self, form: &Form, places: &[u8]) -> Writing {
        let names: Vec<&str> = places.iter().map(|&place| PLACES.get(place as usize).copied().unwrap_or("aux0")).collect();
        let text = |name: &str, value: String| (name.to_string(), [value.as_bytes(), &[0]].concat());
        self.part(b'f', &[]).byte(1).properties(&vec![
            text("format.sample_format", format!("\"{}\"", KINDS[form.kind as usize])), text("format.rate", form.rate.to_string()),
            text("format.channels", form.channels.to_string()), text("format.channel_map", format!("\"{}\"", names.join(","))),
        ])
    }
}

/// The program's end of the connection. Several threads write to it.
struct Out(Arc<Paired>, Mutex<()>);

impl Out {
    fn send(&self, message: Writing) {
        /// A program that doesn't read for so long won't do so again.
        const LONGEST: Duration = Duration::from_secs(5);
        let mut frame = (message.0.len() as u32).to_be_bytes().to_vec();
        frame.extend(NOBODY.to_be_bytes());
        frame.extend([0; 12]);
        frame.extend(message.0);
        let _alone = self.1.lock().unwrap();
        events::write_by(&*self.0, &frame, Waits::Until(Instant::now() + LONGEST), |part| self.0.send(part, &mut None));
    }

    fn reply(&self, tag: u32, run: impl FnOnce(Writing) -> Writing) { self.send(run(Writing::default().number(2).number(tag))); }
    fn refuse(&self, tag: u32, error: u32) { self.send(Writing::default().number(0).number(tag).number(error)); }
    /// Tells something that nobody asked for.
    fn tell(&self, what: u32, run: impl FnOnce(Writing) -> Writing) { self.send(run(Writing::default().number(what).number(NOBODY))); }
}

// Sound

#[derive(Clone, Copy, Debug, PartialEq)]
struct Form { kind: u8, channels: u8, rate: u32 }

const KINDS: [&str; 13] = ["u8", "aLaw", "uLaw", "s16le", "s16be", "float32le", "float32be", "s32le", "s32be", "s24le", "s24be", "s24-32le", "s24-32be"];
const SIZES: [usize; 13] = [1, 1, 1, 2, 2, 4, 4, 4, 4, 3, 3, 4, 4];
const PLACES: [&str; 12] = ["mono", "front-left", "front-right", "front-center", "rear-center", "rear-left", "rear-right", "lfe", "front-left-of-center", "front-right-of-center", "side-left", "side-right"];

impl Form {
    fn is_possible(&self) -> bool { (self.kind as usize) < KINDS.len() && (1..=32).contains(&self.channels) && (1..=768_000).contains(&self.rate) }
    fn frame(&self) -> usize { SIZES[self.kind as usize] * self.channels as usize }
    fn size_of(&self, micros: u64) -> u32 { ((micros * self.rate as u64).div_ceil(1_000_000) * self.frame() as u64).min(u32::MAX as u64) as u32 }
    fn micros(&self, bytes: u64) -> u64 { bytes / self.frame() as u64 * 1_000_000 / self.rate as u64 }

    /// From the words of a description, such as `"s16le"`. Where several are fine, it takes the first one.
    fn described(all: &Properties) -> Option<(Form, Vec<u8>)> {
        let value = |name: &str| all.iter().find(|one| one.0 == name).map(|one| String::from_utf8_lossy(&one.1).into_owned());
        let words = |text: String| -> Vec<String> { text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').filter(|word| !word.is_empty() && !matches!(*word, "min" | "max")).map(String::from).collect() };
        let number = |name: &str| value(name).and_then(|text| words(text).first()?.parse::<u32>().ok());
        let kind = value("format.sample_format").and_then(|text| { let all = words(text); KINDS.iter().position(|kind| all.first().is_some_and(|word| word == kind)) })?;
        let form = Form { kind: kind as u8, channels: number("format.channels").unwrap_or(2).min(32) as u8, rate: number("format.rate").unwrap_or(48_000) };
        let places: Vec<u8> = value("format.channel_map").map_or(vec![], |text| words(text).iter().map(|word| PLACES.iter().position(|place| place == word).unwrap_or(12) as u8).collect());
        form.is_possible().then(|| (form, if places.len() == form.channels as usize { places } else { usual_places(form.channels) }))
    }
}

fn usual_places(channels: u8) -> Vec<u8> {
    match channels { 1 => vec![0], 2 => vec![1, 2], 3 => vec![1, 2, 7], 4 => vec![1, 2, 5, 6], 5 => vec![1, 2, 5, 6, 3], 6 => vec![1, 2, 5, 6, 3, 7], 8 => vec![1, 2, 5, 6, 3, 7, 10, 11], count => (12..12 + count).collect() }
}

/// Makes numbers from -1 to 1 of sound of every kind.
fn samples(kind: u8, bytes: &[u8]) -> Vec<f32> {
    let words = |size: usize, run: fn(&[u8]) -> f32| bytes.chunks_exact(size).map(run).collect();
    fn whole(bytes: [u8; 4]) -> f32 { (i32::from_le_bytes(bytes) as f64 / 2f64.powi(31)) as f32 }
    /// What telephones use: a sign, three bits for how loud, and four for the rest.
    fn law(byte: u8, is_a: bool) -> f32 {
        let code = if is_a { byte ^ 0x55 } else { !byte };
        let (loud, rest) = ((code >> 4 & 7) as i32, (code & 15) as i32);
        let size = if !is_a { (((rest << 3) + 0x84) << loud) - 0x84 } else if loud == 0 { (rest << 4) + 8 } else { ((rest << 4) + 0x108) << (loud - 1) };
        let is_negative = if is_a { code & 0x80 == 0 } else { code & 0x80 != 0 };
        (if is_negative { -size } else { size }) as f32 / 32768.0
    }
    match kind {
        0 => words(1, |b| (b[0] as f32 - 128.0) / 128.0),
        1 => words(1, |b| law(b[0], true)),
        2 => words(1, |b| law(b[0], false)),
        3 => words(2, |b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0),
        4 => words(2, |b| i16::from_be_bytes([b[0], b[1]]) as f32 / 32768.0),
        5 => words(4, |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        6 => words(4, |b| f32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        7 => words(4, |b| whole([b[0], b[1], b[2], b[3]])),
        8 => words(4, |b| whole([b[3], b[2], b[1], b[0]])),
        9 => words(3, |b| whole([0, b[0], b[1], b[2]])),
        10 => words(3, |b| whole([0, b[2], b[1], b[0]])),
        11 => words(4, |b| whole([0, b[0], b[1], b[2]])),
        _ => words(4, |b| whole([0, b[3], b[2], b[1]])),
    }
}

/// How much louder a volume makes the samples. PulseAudio's goes with the ear.
fn strength(volume: u32) -> f32 { (volume as f32 / FULL as f32).powi(3) }

// Streams

/// How much a stream keeps, in bytes: at most, if all goes well, before it starts to play, and what is worth asking for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sizes { most: u32, usual: u32, start: u32, least: u32 }

impl Sizes {
    fn read(a: &mut Reading) -> Sizes { Sizes { most: a.number(), usual: a.number(), start: a.number(), least: a.number() } }

    /// `u32::MAX` leaves the choice to the server.
    fn fitting(self, form: &Form) -> Sizes {
        const USUAL: u64 = 2_000_000;
        const LEAST: u64 = 20_000;
        let frame = form.frame() as u32;
        let most = self.most.clamp(frame * 2, 4 << 20);
        let usual = if self.usual == u32::MAX { form.size_of(USUAL) } else { self.usual }.clamp(frame, most);
        let least = if self.least == u32::MAX { form.size_of(LEAST).min(usual / 4 / frame * frame) } else { self.least }.max(frame);
        let usual = usual.max(least + frame);
        Sizes { most: most.max(usual), usual, start: self.start.min(usual + frame - least), least }
    }
    fn write(&self, to: Writing) -> Writing { to.number(self.most).number(self.usual).number(self.start).number(self.least) }
}

struct State {
    form: Form,
    places: Vec<u8>,
    sizes: Sizes,
    queue: VecDeque<u8>,
    /// How much the program has written and the speaker has taken, and what it was asked for and hasn't written yet.
    written: i64,
    read: i64,
    asked: u32,
    is_corked: bool,
    plays: bool,
    /// It plays what there is, however little that is.
    starts_now: bool,
    /// Who waits until everything was heard.
    drains: Option<u32>,
    is_dry: bool,
    volumes: Vec<u32>,
    is_muted: bool,
    /// How long it has played, and how long it had nothing to play, in bytes.
    played_for: u64,
    dry_for: u64,
    /// What the speaker still had then, in microseconds.
    ahead: (u64, Instant),
    name: String,
    properties: Properties,
    is_cleared: bool,
    is_over: bool,
}

struct Stream { number: u32, state: Mutex<State>, news: Condvar }

const REQUEST: u32 = 61;
const UNDERFLOW: u32 = 63;
const STARTED: u32 = 86;

impl Stream {
    fn change<T>(&self, run: impl FnOnce(&mut State) -> T) -> T {
        let result = run(&mut self.state.lock().unwrap());
        self.news.notify_all();
        result
    }
}

impl State {
    /// How much the program should write now, which then counts as asked for.
    fn ask(&mut self) -> u32 {
        let missing = (self.sizes.usual as i64 - self.queue.len() as i64 - self.asked as i64).max(0) as u32;
        if missing < self.sizes.least { return 0; }
        let missing = missing / self.form.frame() as u32 * self.form.frame() as u32;
        self.asked += missing;
        missing
    }

    fn may_play(&self) -> bool { !self.is_corked && (self.plays || self.drains.is_some() || !self.queue.is_empty() && (self.starts_now || self.queue.len() >= self.sizes.start as usize)) }

    fn write(&mut self, bytes: &[u8], from: i64, how: u8) {
        self.asked = self.asked.saturating_sub(bytes.len() as u32);
        let target = match how { 0 => self.written + from, 1 => from, 2 => self.read + from, _ => self.read + self.queue.len() as i64 + from };
        // The program goes back and writes something else there, or leaves a gap.
        if target < self.written {
            let keeps = (target - self.read).clamp(0, self.queue.len() as i64) as usize;
            self.queue.truncate(keeps);
        } else {
            let silence = if self.form.kind == 0 { 0x80 } else { 0 };
            self.queue.extend(std::iter::repeat_n(silence, (target - self.written).min(self.sizes.most as i64) as usize));
        }
        // What the speaker has already taken is too late.
        let late = (self.read - target).clamp(0, bytes.len() as i64) as usize;
        let room = (self.sizes.most as usize).saturating_sub(self.queue.len());
        self.queue.extend(&bytes[late..(late + room).min(bytes.len())]);
        self.written = self.read + self.queue.len() as i64;
        self.is_dry &= self.queue.is_empty();
    }

    /// Whole frames from the front, as loud as they should be.
    fn take(&mut self, frames: usize) -> Vec<f32> {
        let size = frames * self.form.frame();
        let bytes: Vec<u8> = self.queue.drain(..size).collect();
        self.read += size as i64;
        self.played_for += size as u64;
        let mut all = samples(self.form.kind, &bytes);
        let strengths: Vec<f32> = self.volumes.iter().map(|&v| if self.is_muted { 0.0 } else { strength(v) }).collect();
        if strengths.iter().any(|&s| s != 1.0) { for frame in all.chunks_exact_mut(strengths.len()) { for (sample, strength) in frame.iter_mut().zip(&strengths) { *sample *= strength; } } }
        all
    }
}

/// Plays a stream until it's over, in a thread of its own.
fn play(stream: &Stream, out: &Out, whose: &str) {
    const SOON: i32 = 15;
    const PAUSE: Duration = Duration::from_millis(5);
    // How much the speaker gets in advance, in microseconds. Nothing of that can be taken back, except all of it.
    const AHEAD: [u64; 2] = [30_000, 150_000];
    unsafe { SetThreadPriority(GetCurrentThread(), SOON) };
    let (mut speaker, mut form) = (None::<Speaker>, None::<Form>);
    let mut state = stream.state.lock().unwrap();
    while !state.is_over {
        if std::mem::take(&mut state.is_cleared) && let Some(speaker) = &mut speaker { speaker.clear(); state.ahead.0 = 0; }
        if !state.may_play() {
            if let Some(speaker) = &mut speaker { speaker.run(false); }
            state = stream.news.wait(state).unwrap();
            continue;
        }
        if form != Some(state.form) {
            let (now, places) = (state.form, state.places.clone());
            drop(state);
            (speaker, form) = (Some(Speaker::open(now.rate, &places, whose)), Some(now));
            state = stream.state.lock().unwrap();
            continue;
        }
        let Some(to) = &mut speaker else { continue };
        if !state.plays {
            state.plays = true;
            out.tell(STARTED, |a| a.number(stream.number));
        }
        to.run(true);
        if to.has_moved() { form = None; continue; }
        let Some(waiting) = to.waiting() else { form = None; continue };
        let frame = state.form.frame();
        let ahead = (state.form.micros(state.sizes.usual as u64) / 2).clamp(AHEAD[0], AHEAD[1]);
        let most = ((ahead * state.form.rate as u64 / 1_000_000) as u32).min(to.size());
        let frames = (most.saturating_sub(waiting) as usize).min(state.queue.len() / frame);
        let samples = state.take(frames);
        // The loudspeakers may have gone in this moment. Then it goes on with others.
        if !to.put(&samples) { form = None; continue; }
        let left = waiting + frames as u32;
        state.ahead = (left as u64 * 1_000_000 / state.form.rate as u64 + to.delay(), Instant::now());
        let wanted = state.ask();
        if wanted > 0 { out.tell(REQUEST, |a| a.number(stream.number).number(wanted)); }
        if left == 0 && state.queue.len() < frame {
            if let Some(tag) = state.drains.take() {
                (state.plays, state.starts_now) = (false, false);
                out.reply(tag, |a| a);
                continue;
            }
            if !state.is_dry { state.is_dry = true; let at = state.read; out.tell(UNDERFLOW, |a| a.number(stream.number).place(at)); }
            state.dry_for += (PAUSE.as_micros() as u64 * state.form.rate as u64 / 1_000_000) * frame as u64;
            if state.sizes.start > 0 { (state.plays, state.starts_now) = (false, false); continue; }
        }
        state = stream.news.wait_timeout(state, PAUSE).unwrap().0;
    }
}

// The server

struct Server { out: Arc<Out>, streams: HashMap<u32, Arc<Stream>>, next: u32, version: u32, properties: Properties, volumes: Vec<u32>, is_muted: bool, hears: u32 }

fn serve(pair: Paired) {
    let pair = Arc::new(pair);
    let mut server = Server { out: Arc::new(Out(pair.clone(), Mutex::new(()))), streams: HashMap::new(), next: 0, version: VERSION, properties: vec![], volumes: vec![FULL; 2], is_muted: false, hears: 0 };
    let (mut bytes, mut buffer) = (vec![], vec![0u8; 1 << 16]);
    const HEAD: usize = 20;
    /// No program sends more at once.
    const MOST: usize = 16 << 20;
    'all: while let Ok(got) = pair.receive(&mut buffer, true, Waits::ForEver) && got.size > 0 {
        bytes.extend(&buffer[..got.size]);
        let mut at = 0;
        while let Some(head) = bytes.get(at..at + HEAD) {
            let word = |n: usize| u32::from_be_bytes(head[4 * n..4 * n + 4].try_into().unwrap());
            let (size, channel, from, how) = (word(0) as usize, word(1), (word(2) as i64) << 32 | word(3) as i64, word(4));
            if size > MOST { break 'all; }
            let Some(body) = bytes.get(at + HEAD..at + HEAD + size) else { break };
            if channel == NOBODY { if !server.answer(body) { break 'all; } }
            else if let Some(stream) = server.streams.get(&channel) { stream.change(|state| state.write(body, from, how as u8)); }
            at += HEAD + size;
        }
        bytes.drain(..at);
    }
    for stream in server.streams.values() { stream.change(|state| state.is_over = true); }
    pair.shut_down(2);
}

const INVALID: u32 = 3;
const NO_SUCH: u32 = 5;
const NOT_SUPPORTED: u32 = 19;
/// The one that there is, with the number 0.
const SINK: &str = "windows";

impl Server {
    /// Returns whether the message made sense.
    fn answer(&mut self, body: &[u8]) -> bool {
        let mut a = Reading { left: body, is_bad: false };
        let (what, tag) = (a.number(), a.number());
        let out = self.out.clone();
        if is_traced() { eprintln!("[sound: request {what} with {} bytes]", body.len()); }
        match what {
            3 => self.make_stream(tag, &mut a),
            4 => { let number = a.number(); match self.streams.remove(&number) { Some(stream) => { stream.change(|state| state.is_over = true); out.reply(tag, |a| a); self.changed(0x22, number); } None => out.refuse(tag, NO_SUCH) } }
            8 => { self.version = (a.number() & 0xffff).min(VERSION); a.blob(); out.reply(tag, |a| a.number(VERSION)); }
            9 => { self.properties = a.properties(); out.reply(tag, |a| a.number(0)); }
            10 => { let name = a.text(); if is_sink(NOBODY, &name) { out.reply(tag, |a| a.number(0)) } else { out.refuse(tag, NO_SUCH) } }
            12 => self.with(tag, a.number(), |stream| {
                // It also plays what wouldn't be enough to start with.
                let is_silent = stream.change(|state| { let is_silent = state.queue.is_empty() && !state.plays; if !is_silent { state.drains = Some(tag); } is_silent });
                if is_silent { out.reply(tag, |a| a); }
            }),
            13 => out.reply(tag, |a| (0..5).fold(a, |a, _| a.number(0))),
            14 => { let (number, time) = (a.number(), a.time()); self.with(tag, number, |stream| tell_times(stream, &out, tag, time)); }
            20 => {
                let host = system::computer();
                out.reply(tag, |a| a.text("rattle-win").text(env!("CARGO_PKG_VERSION")).text("root").text(&host).form(&USUAL).text(SINK).nothing().number(1).places(&usual_places(2)));
            }
            21 => { let (number, name) = (a.number(), a.text()); if is_sink(number, &name) { out.reply(tag, |a| self.about_sink(a)) } else { out.refuse(tag, NO_SUCH) } }
            22 => out.reply(tag, |a| self.about_sink(a)),
            27 => { let number = a.number(); if number == 0 { out.reply(tag, |a| self.about_client(a)) } else { out.refuse(tag, NO_SUCH) } }
            28 => out.reply(tag, |a| self.about_client(a)),
            29 => { let number = a.number(); match self.streams.get(&number) { Some(stream) => out.reply(tag, |a| about_stream(a, stream)), None => out.refuse(tag, NO_SUCH) } }
            30 => out.reply(tag, |a| self.streams.values().fold(a, |a, stream| about_stream(a, stream))),
            // No microphone, no other parts, and nothing that was stored.
            5 | 11 | 18 | 19 | 23 | 25 | 31 | 33 | 88 => out.refuse(tag, NO_SUCH),
            24 | 26 | 32 | 34 | 89 => out.reply(tag, |a| a),
            35 => { self.hears = a.number(); out.reply(tag, |a| a); }
            36 => { a.number(); a.text(); self.volumes = a.volumes(); out.reply(tag, |a| a); self.changed(0x10, 0); }
            39 => { a.number(); a.text(); self.is_muted = a.flag(); out.reply(tag, |a| a); self.changed(0x10, 0); }
            37 => { let (number, volumes) = (a.number(), a.volumes()); self.with(tag, number, |stream| { stream.change(|state| state.set_volumes(&volumes)); out.reply(tag, |a| a); }); self.changed(0x12, number); }
            69 => { let (number, is_muted) = (a.number(), a.flag()); self.with(tag, number, |stream| { stream.change(|state| state.is_muted = is_muted); out.reply(tag, |a| a); }); self.changed(0x12, number); }
            41 => { let (number, is_corked) = (a.number(), a.flag()); self.with(tag, number, |stream| { stream.change(|state| state.is_corked = is_corked); out.reply(tag, |a| a); }); self.changed(0x12, number); }
            42 | 43 | 60 => self.with(tag, a.number(), |stream| {
                let wanted = stream.change(|state| match what {
                    42 => { state.queue.clear(); (state.written, state.plays, state.starts_now, state.is_cleared) = (state.read, false, false, true); state.ask() }
                    43 => { state.starts_now = true; 0 }
                    _ => { (state.plays, state.starts_now) = (false, false); 0 }
                });
                out.reply(tag, |a| a);
                if wanted > 0 { out.tell(REQUEST, |a| a.number(stream.number).number(wanted)); }
            }),
            46 => { let (number, name) = (a.number(), a.text()); self.with(tag, number, |stream| { stream.change(|state| state.name = name.unwrap_or_default()); out.reply(tag, |a| a); }); }
            72 => {
                let (number, sizes) = (a.number(), Sizes::read(&mut a));
                self.with(tag, number, |stream| {
                    let (sizes, wanted) = stream.change(|state| { state.sizes = sizes.fitting(&state.form); (state.sizes, state.ask()) });
                    out.reply(tag, |a| sizes.write(a).span(0));
                    if wanted > 0 { out.tell(REQUEST, |a| a.number(stream.number).number(wanted)); }
                });
            }
            74 => { let (number, rate) = (a.number(), a.number()); self.with(tag, number, |stream| { if (1..=768_000).contains(&rate) { stream.change(|state| state.form.rate = rate); } out.reply(tag, |a| a); }); }
            81 | 84 => self.with(tag, a.number(), |_| out.reply(tag, |a| a)),
            82 | 85 => out.reply(tag, |a| a),
            15..=17 => out.refuse(tag, NOT_SUPPORTED),
            7 | 38 | 40 | 44..=99 => out.refuse(tag, NOT_SUPPORTED),
            _ => return false,
        }
        if a.is_bad && is_traced() { eprintln!("[sound: request {what} isn't whole]"); }
        !a.is_bad
    }

    fn with(&self, tag: u32, number: u32, run: impl FnOnce(&Stream)) { match self.streams.get(&number) { Some(stream) => run(stream), None => self.out.refuse(tag, NO_SUCH) } }

    /// Tells a program that wants to hear of it what has changed: a sink (0) or a stream (2), and that it's new (0), other than before (0x10), or gone (0x20).
    fn changed(&self, what: u32, number: u32) { if self.hears >> (what & 15) & 1 != 0 { self.out.tell(66, |a| a.number(what).number(number)); } }

    fn name(&self) -> String { property(&self.properties, "application.name").or_else(|| property(&self.properties, "application.process.binary")).unwrap_or_default() }

    fn make_stream(&mut self, tag: u32, a: &mut Reading) {
        let (mut form, mut places, number, name) = (a.form(), a.places(), a.number(), a.text());
        let most = a.number();
        let is_corked = a.flag();
        let (usual, start, least) = (a.number(), a.number(), a.number());
        a.number();
        let mut volumes = a.volumes();
        for _ in 0..7 { a.flag(); }
        let (is_muted, _, properties) = (a.flag(), a.flag(), a.properties());
        let mut has_volume = true;
        if self.version >= 14 { has_volume = a.flag(); a.flag(); }
        if self.version >= 15 { for _ in 0..3 { a.flag(); } }
        if self.version >= 17 { a.flag(); }
        if self.version >= 18 { a.flag(); }
        if self.version >= 21 {
            let mut found = None;
            let count = a.byte();
            for _ in 0..count { a.kind(b'f'); let (kind, all) = (a.byte(), a.properties()); if kind == 1 && found.is_none() { found = Form::described(&all); } }
            if count > 0 { match found { Some(found) => (form, places) = found, None => return self.out.refuse(tag, NOT_SUPPORTED) } }
        }
        if a.is_bad { return; }
        if !form.is_possible() || places.len() != form.channels as usize { return self.out.refuse(tag, INVALID); }
        if !is_sink(number, &name) { return self.out.refuse(tag, NO_SUCH); }
        if !has_volume || volumes.len() != places.len() { volumes = vec![FULL; places.len()]; }
        let sizes = Sizes { most, usual, start, least }.fitting(&form);
        let mut state = State {
            form, places: places.clone(), sizes, queue: VecDeque::new(), written: 0, read: 0, asked: 0, is_corked, plays: false, starts_now: false, drains: None, is_dry: false, volumes, is_muted,
            played_for: 0, dry_for: 0, ahead: (0, Instant::now()), name: property(&properties, "media.name").unwrap_or_default(), properties, is_cleared: false, is_over: false,
        };
        let asked = state.ask();
        let number = self.next;
        self.next += 1;
        let stream = Arc::new(Stream { number, state: Mutex::new(state), news: Condvar::new() });
        self.streams.insert(number, stream.clone());
        self.out.reply(tag, |a| sizes.write(a.number(number).number(number).number(asked)).form(&form).places(&places).number(0).text(SINK).flag(false).span(0).described(&form, &places));
        let (out, whose) = (self.out.clone(), self.name());
        let _ = std::thread::Builder::new().name("sound".into()).spawn(move || play(&stream, &out, &whose));
        self.changed(2, number);
    }

    fn about_sink(&self, a: Writing) -> Writing {
        const KNOWS_ITS_DELAY: u32 = 2;
        const IN_DECIBELS: u32 = 0x20;
        let description = vec![("device.description".to_string(), b"Windows\0".to_vec()), ("device.class".to_string(), b"sound\0".to_vec())];
        let plays = self.streams.values().any(|stream| stream.state.lock().unwrap().plays);
        a.number(0).text(SINK).text("Windows").form(&USUAL).places(&usual_places(2)).number(NOBODY).volumes(&self.volumes).flag(self.is_muted).number(NOBODY).nothing()
            .span(0).text("rattle-win").number(KNOWS_ITS_DELAY | IN_DECIBELS).properties(&description).span(0).volume(FULL).number(!plays as u32).number(FULL + 1).number(NOBODY)
            .number(0).nothing().byte(1).described(&USUAL, &usual_places(2))
    }

    fn about_client(&self, a: Writing) -> Writing { a.number(0).text(&self.name()).number(NOBODY).text("rattle-win").properties(&self.properties) }
}

/// The form that Windows' own programs mostly use.
const USUAL: Form = Form { kind: 5, channels: 2, rate: 48_000 };

fn is_sink(number: u32, name: &Option<String>) -> bool { number == 0 || number == NOBODY && name.as_deref().is_none_or(|name| [SINK, "@DEFAULT_SINK@", ""].contains(&name)) }

fn property(all: &Properties, name: &str) -> Option<String> { all.iter().find(|one| one.0 == name).map(|one| String::from_utf8_lossy(&one.1).trim_end_matches('\0').to_string()) }

impl State {
    /// One number is for all channels.
    fn set_volumes(&mut self, all: &[u32]) { if let Some(&first) = all.first() { let count = self.places.len(); self.volumes = if all.len() == count { all.to_vec() } else { vec![first; count] }; } }
}

fn about_stream(a: Writing, stream: &Stream) -> Writing {
    let state = stream.state.lock().unwrap();
    a.number(stream.number).text(&state.name).number(NOBODY).number(0).number(0).form(&state.form).places(&state.places).volumes(&state.volumes).span(state.form.micros(state.queue.len() as u64)).span(state.ahead.0)
        .text("").text("rattle-win").flag(state.is_muted).properties(&state.properties).flag(state.is_corked).flag(true).flag(true).described(&state.form, &state.places)
}

/// From this, programs know which part of their sound is heard now.
fn tell_times(stream: &Stream, out: &Out, tag: u32, time: [u32; 2]) {
    let state = stream.state.lock().unwrap();
    let plays = state.plays && !state.is_corked;
    let passed = if plays { state.ahead.1.elapsed().as_micros() as u64 } else { 0 };
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    out.reply(tag, |a| a.span(state.ahead.0.saturating_sub(passed)).span(0).flag(plays && !state.is_dry).time(time).time([now.as_secs() as u32, now.subsec_micros()])
        .place(state.written).place(state.read).count(if state.is_dry { state.dry_for } else { 0 }).count(state.played_for));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_kinds_of_sound_say_the_same() {
        let half = [vec![0xc0], vec![], vec![], vec![0, 0x40], vec![0x40, 0], 0.5f32.to_le_bytes().to_vec(), 0.5f32.to_be_bytes().to_vec(), vec![0, 0, 0, 0x40], vec![0x40, 0, 0, 0], vec![0, 0, 0x40], vec![0x40, 0, 0], vec![0, 0, 0x40, 0], vec![0, 0x40, 0, 0]];
        for (kind, bytes) in half.iter().enumerate().filter(|one| !one.1.is_empty()) { assert_eq!(samples(kind as u8, bytes), [0.5], "{}", KINDS[kind]); }
        // The loudest and the quietest ones of telephones.
        assert_eq!(samples(1, &[0xaa, 0x2a, 0xd5]).map_to(32768.0), [32256, -32256, 8]);
        assert_eq!(samples(2, &[0x80, 0x00, 0xff]).map_to(32768.0), [32124, -32124, 0]);
    }

    trait MapTo { fn map_to(self, size: f32) -> Vec<i32>; }
    impl MapTo for Vec<f32> { fn map_to(self, size: f32) -> Vec<i32> { self.iter().map(|x| (x * size) as i32).collect() } }

    #[test]
    fn descriptions_are_understood() {
        let (form, places) = (Form { kind: 3, channels: 2, rate: 44_100 }, vec![1, 2]);
        let written = Writing::default().described(&form, &places).0;
        let mut a = Reading { left: &written, is_bad: false };
        a.kind(b'f');
        assert_eq!(a.byte(), 1);
        assert_eq!(Form::described(&a.properties()), Some((form, places)));
        assert!(!a.is_bad && a.left.is_empty());
        let several = vec![("format.sample_format".into(), b"[ \"float32le\", \"s16le\" ]\0".to_vec()), ("format.rate".into(), b"{ \"min\": 8000, \"max\": 96000 }\0".to_vec()), ("format.channels".into(), b"6\0".to_vec())];
        assert_eq!(Form::described(&several), Some((Form { kind: 5, channels: 6, rate: 8000 }, usual_places(6))));
    }

    #[test]
    fn sizes_fit() {
        let form = Form { kind: 3, channels: 2, rate: 48_000 };
        let left_open = Sizes { most: u32::MAX, usual: u32::MAX, start: u32::MAX, least: u32::MAX };
        assert_eq!(left_open.fitting(&form), Sizes { most: 4 << 20, usual: 384_000, start: 384_000 + 4 - 3840, least: 3840 });
        assert_eq!(Sizes { most: 0, usual: 0, start: 0, least: 0 }.fitting(&form), Sizes { most: 8, usual: 8, start: 0, least: 4 });
    }
}
