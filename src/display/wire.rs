//! Wayland's messages: each has the number of an object, what happens to it, and then arguments of whole words. Open
//! files go along beside them.

use crate::events::{OUT, Object};
use crate::files::Open;
use crate::pipes::Paired;
use std::collections::VecDeque;
use std::sync::Arc;

/// Something that the program asks for. Arguments that aren't there read as nothing, and `is_bad` tells of it.
pub struct Request<'a> { pub object: u32, pub code: u16, body: &'a [u8], files: &'a mut VecDeque<Open>, pub is_bad: bool }

impl<'a> Request<'a> {
    /// The first message of these bytes, and how long it is. None, if it isn't whole yet.
    pub fn first(bytes: &'a [u8], files: &'a mut VecDeque<Open>) -> Option<Result<(Request<'a>, usize), ()>> {
        let word = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        let (object, second) = (word(0)?, word(4)?);
        let size = (second >> 16) as usize;
        if size < 8 || size % 4 != 0 { return Some(Err(())); }
        Some(Ok((Request { object, code: second as u16, body: bytes.get(8..size)?, files, is_bad: false }, size)))
    }

    fn take(&mut self, size: usize) -> &'a [u8] {
        let Some((part, rest)) = self.body.split_at_checked(size) else { self.is_bad = true; return &[]; };
        self.body = rest;
        part
    }

    pub fn number(&mut self) -> u32 { self.take(4).try_into().map_or(0, u32::from_le_bytes) }
    pub fn int(&mut self) -> i32 { self.number() as i32 }
    pub fn fixed(&mut self) -> f64 { self.int() as f64 / 256.0 }
    pub fn ints<const N: usize>(&mut self) -> [i32; N] { std::array::from_fn(|_| self.int()) }

    pub fn bytes(&mut self) -> &'a [u8] {
        let size = self.number() as usize;
        let whole = self.take(size.next_multiple_of(4));
        &whole[..size.min(whole.len())]
    }

    /// None, if the program sent no text.
    pub fn text(&mut self) -> Option<String> {
        let bytes = self.bytes();
        bytes.split_last().map(|(_, text)| String::from_utf8_lossy(text).into_owned())
    }

    pub fn file(&mut self) -> Option<Open> {
        let file = self.files.pop_front();
        self.is_bad |= file.is_none();
        file
    }
}

pub enum Arg<'a> { U(u32), I(i32), F(f64), T(&'a str), B(&'a [u8]), File(&'a Open) }

/// What is on its way to the program.
pub struct Out { pair: Arc<Paired>, parts: VecDeque<(Vec<u8>, Vec<Open>)>, pub is_broken: bool }

impl Out {
    pub fn new(pair: Arc<Paired>) -> Out { Out { pair, parts: VecDeque::new(), is_broken: false } }

    pub fn tell(&mut self, object: u32, code: u16, args: &[Arg]) {
        if object == 0 { return; }
        let (mut body, mut files) = (vec![], vec![]);
        for arg in args {
            match arg {
                Arg::U(n) => body.extend(n.to_le_bytes()),
                Arg::I(n) => body.extend(n.to_le_bytes()),
                Arg::F(x) => body.extend(((x * 256.0).round() as i32).to_le_bytes()),
                Arg::T(text) => { body.extend((text.len() as u32 + 1).to_le_bytes()); body.extend(text.as_bytes()); body.push(0); }
                Arg::B(bytes) => { body.extend((bytes.len() as u32).to_le_bytes()); body.extend(*bytes); }
                Arg::File(open) => files.push(Open::clone(open)),
            }
            body.resize(body.len().next_multiple_of(4), 0);
        }
        // Files belong to the first byte that they come with.
        if self.parts.back().is_none_or(|last| !files.is_empty() || last.0.len() > 1 << 14) { self.parts.push_back((vec![], files)); }
        let (bytes, _) = self.parts.back_mut().expect("one was just added");
        bytes.extend(object.to_le_bytes());
        bytes.extend(((body.len() as u32 + 8) << 16 | code as u32).to_le_bytes());
        bytes.extend(body);
    }

    /// Whether the program doesn't read what it gets, so that the less important things had better wait.
    pub fn is_slow(&self) -> bool { self.parts.len() > 1 }

    pub fn flush(&mut self) {
        while let Some((bytes, files)) = self.parts.front_mut() {
            if self.pair.ready() & OUT == 0 { return; }
            let mut parcel = match self.pair.pack(files) { Ok(parcel) => parcel, Err(_) => { self.is_broken = true; break } };
            match self.pair.send(bytes, &mut parcel) {
                None => return,
                Some(done) if done < 0 => { self.is_broken = true; break }
                Some(done) if (done as usize) < bytes.len() => { bytes.drain(..done as usize); files.clear(); }
                Some(_) => { self.parts.pop_front(); }
            }
        }
        if self.is_broken { self.parts.clear(); }
    }
}
