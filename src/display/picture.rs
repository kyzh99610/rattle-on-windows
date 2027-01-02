//! Pictures: what a program drew into shared memory, and how several of them become what a window shows.
//!
//! Each dot is a word with alpha, red, green and blue, and the colors are already multiplied with alpha. Wayland and
//! Windows agree on that.

use super::desk::*;
use crate::files::{self, Open};
use crate::win::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Rect { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect { Rect { x, y, w, h } }
    pub fn right(&self) -> i32 { self.x.saturating_add(self.w) }
    pub fn bottom(&self) -> i32 { self.y.saturating_add(self.h) }
    pub fn is_empty(&self) -> bool { self.w <= 0 || self.h <= 0 }

    pub fn and(&self, other: &Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Rect { x, y, w: (self.right().min(other.right()) - x).max(0), h: (self.bottom().min(other.bottom()) - y).max(0) }
    }

    /// The smallest one that has both.
    pub fn or(&self, other: &Rect) -> Rect {
        if self.is_empty() { return *other; }
        if other.is_empty() { return *self; }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect { x, y, w: self.right().max(other.right()) - x, h: self.bottom().max(other.bottom()) - y }
    }

    pub fn has(&self, x: f64, y: f64) -> bool { x >= self.x as f64 && y >= self.y as f64 && x < self.right() as f64 && y < self.bottom() as f64 }
}

/// Some places that were added and others that were taken out again.
#[derive(Clone, Default)]
pub struct Region(pub Vec<(Rect, bool)>);

impl Region { pub fn has(&self, x: f64, y: f64) -> bool { self.0.iter().rev().find(|(rect, _)| rect.has(x, y)).is_some_and(|(_, adds)| *adds) } }

// What the program shares

struct Mapped { at: *const u8, size: usize }

impl Mapped {
    fn new(open: &Open) -> Option<Mapped> {
        const MAY_READ: u32 = 4;
        let (handle, mut size) = (files::handle_of(open), 0);
        unsafe {
            if handle == 0 || GetFileSizeEx(handle, &mut size) == 0 || size <= 0 { return None; }
            let section = CreateFileMappingW(handle, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
            if section == 0 { return None; }
            let at = MapViewOfFile(section, MAY_READ, 0, 0, 0);
            CloseHandle(section);
            (!at.is_null()).then_some(Mapped { at: at.cast(), size: size as usize })
        }
    }
}

impl Drop for Mapped { fn drop(&mut self) { unsafe { UnmapViewOfFile(self.at.cast()) }; } }

/// Memory that the program draws into.
pub struct Pool { open: Open, mapped: RefCell<Option<Mapped>> }

impl Pool {
    pub fn new(open: Open) -> Pool { Pool { mapped: RefCell::new(Mapped::new(&open)), open } }

    /// Runs with this much of the memory, if there is as much.
    fn with<T>(&self, offset: usize, size: usize, run: impl FnOnce(*const u8) -> T) -> Option<T> {
        let end = offset.checked_add(size)?;
        let mut mapped = self.mapped.borrow_mut();
        // The file may have grown since.
        if mapped.as_ref().is_none_or(|m| m.size < end) { *mapped = None; *mapped = Mapped::new(&self.open); }
        mapped.as_ref().filter(|m| m.size >= end).map(|m| run(unsafe { m.at.add(offset) }))
    }
}

pub enum Content { Shared { pool: Rc<Pool>, offset: usize, stride: usize, form: Form }, Color(u32) }

/// How the program writes its colors.
#[derive(Clone, Copy, PartialEq)]
pub enum Form { Argb, Xrgb, Abgr, Xbgr }

impl Form {
    pub const ALL: [(u32, Form); 4] = [(0, Form::Argb), (1, Form::Xrgb), (0x3432_4241, Form::Abgr), (0x3432_4258, Form::Xbgr)];
    pub fn of(number: u32) -> Option<Form> { Form::ALL.iter().find(|(n, _)| *n == number).map(|(_, form)| *form) }

    fn convert(self, from: u32) -> u32 {
        let swapped = from & 0xff00_ff00 | from >> 16 & 0xff | (from & 0xff) << 16;
        match self { Form::Argb => from, Form::Xrgb => from | 0xff00_0000, Form::Abgr => swapped, Form::Xbgr => swapped | 0xff00_0000 }
    }
}

pub struct Buffer { pub id: u32, pub w: i32, pub h: i32, pub content: Content, pub is_gone: Cell<bool> }

#[derive(Default, Clone)]
pub struct Picture { pub w: i32, pub h: i32, pub dots: Vec<u32>, pub is_opaque: bool }

impl Picture {
    pub fn all(&self) -> Rect { Rect::new(0, 0, self.w, self.h) }

    /// Takes over these parts of what the program drew. False, if its memory isn't as large as it said.
    pub fn take(&mut self, buffer: &Buffer, parts: &[Rect], turn: u32) -> bool {
        let (w, h) = if turn & 1 == 0 { (buffer.w, buffer.h) } else { (buffer.h, buffer.w) };
        let is_new = (self.w, self.h) != (w, h);
        if is_new { *self = Picture { w, h, dots: vec![0; w as usize * h as usize], is_opaque: false }; }
        let whole = [self.all()];
        let parts = if is_new || turn != 0 { &whole } else { parts };
        match &buffer.content {
            Content::Color(color) => { self.is_opaque = color >> 24 == 255; self.dots.fill(*color); true }
            Content::Shared { pool, offset, stride, form } => {
                self.is_opaque = matches!(form, Form::Xrgb | Form::Xbgr);
                pool.with(*offset, stride * buffer.h as usize, |at| {
                    let row = |y: usize| unsafe { std::slice::from_raw_parts(at.add(y * stride).cast::<u32>(), buffer.w as usize) };
                    if turn != 0 { return self.take_turned(row, buffer, *form, turn); }
                    for part in parts.iter().map(|part| part.and(&whole[0])).filter(|part| !part.is_empty()) {
                        for y in part.y..part.bottom() {
                            let (columns, start) = (part.x as usize..part.right() as usize, y as usize * w as usize);
                            let (from, to) = (&row(y as usize)[columns.clone()], &mut self.dots[start + columns.start..start + columns.end]);
                            if *form == Form::Argb { to.copy_from_slice(from); } else { for (to, from) in to.iter_mut().zip(from) { *to = form.convert(*from); } }
                        }
                    }
                }).is_some()
            }
        }
    }

    /// The same for a program that draws for a screen that was turned or mirrored.
    fn take_turned<'a>(&mut self, row: impl Fn(usize) -> &'a [u32], buffer: &Buffer, form: Form, turn: u32) {
        let (bw, bh) = (buffer.w, buffer.h);
        for y in 0..self.h {
            for x in 0..self.w {
                let mirrored = if turn & 4 != 0 { self.w - 1 - x } else { x };
                let (from_x, from_y) = match turn & 3 { 0 => (mirrored, y), 1 => (y, bh - 1 - mirrored), 2 => (bw - 1 - mirrored, bh - 1 - y), _ => (bw - 1 - y, mirrored) };
                self.dots[(y * self.w + x) as usize] = form.convert(row(from_y as usize)[from_x as usize]);
            }
        }
    }

    /// The same picture in another size.
    pub fn scaled(&self, w: i32, h: i32) -> Picture {
        let mut new = Picture { w, h, dots: vec![0; w as usize * h as usize], is_opaque: self.is_opaque };
        let all = new.all();
        draw(&mut new.dots, w, all, self, [0.0, 0.0, self.w as f64, self.h as f64], all, true);
        new
    }
}

// Drawing

fn over(under: u32, dot: u32) -> u32 {
    let alpha = dot >> 24;
    if alpha == 255 { return dot; }
    if dot == 0 { return under; }
    let rest = 255 - alpha;
    let part = |bits: u32| { let product = bits * rest + 0x80_0080; (product + (product >> 8 & 0xff_00ff)) >> 8 & 0xff_00ff };
    dot.wrapping_add(part(under & 0xff_00ff) | part(under >> 8 & 0xff_00ff) << 8)
}

/// How much of the second dot is in the mixture, in parts of 256.
fn mix(a: u32, b: u32, share: u32) -> u32 {
    let part = |a: u32, b: u32| (a * (256 - share) + b * share) >> 8 & 0xff_00ff;
    part(a & 0xff_00ff, b & 0xff_00ff) | part(a >> 8 & 0xff_00ff, b >> 8 & 0xff_00ff) << 8
}

/// Which dots of the source a dot of the target lies between, and how near it is to the second.
fn steps(from: f64, size: f64, most: i32, count: i32, wanted: std::ops::Range<i32>) -> Vec<(u32, u32, u32)> {
    let step = size / count as f64;
    wanted.map(|n| {
        let at = (from + (n as f64 + 0.5) * step - 0.5).clamp(0.0, (most - 1) as f64);
        let first = at.floor();
        (first as u32, (first as u32 + 1).min(most as u32 - 1), ((at - first) * 256.0) as u32)
    }).collect()
}

/// Draws a part of a picture to `place`, but only what is inside of `clip`. `covers` overwrites what was there.
pub fn draw(to: &mut [u32], width: i32, clip: Rect, picture: &Picture, source: [f64; 4], place: Rect, covers: bool) {
    let height = to.len() as i32 / width.max(1);
    let clip = clip.and(&place).and(&Rect::new(0, 0, width, height));
    if clip.is_empty() || picture.dots.is_empty() || source[2] <= 0.0 || source[3] <= 0.0 { return; }
    let covers = covers || picture.is_opaque;
    let columns = clip.x as usize..clip.right() as usize;
    let is_same_size = source.iter().all(|n| n.fract() == 0.0) && (source[2], source[3]) == (place.w as f64, place.h as f64)
        && Rect::new(source[0] as i32, source[1] as i32, place.w, place.h).and(&picture.all()) == Rect::new(source[0] as i32, source[1] as i32, place.w, place.h);
    if is_same_size {
        let (left, top) = (source[0] as i32 - place.x, source[1] as i32 - place.y);
        for y in clip.y..clip.bottom() {
            let start = ((y + top) * picture.w + left + clip.x) as usize;
            let (from, row) = (&picture.dots[start..start + clip.w as usize], &mut to[(y * width) as usize..][columns.clone()]);
            if covers { row.copy_from_slice(from); } else { for (to, from) in row.iter_mut().zip(from) { *to = over(*to, *from); } }
        }
        return;
    }
    let across = steps(source[0], source[2], picture.w, place.w, clip.x - place.x..clip.right() - place.x);
    let down = steps(source[1], source[3], picture.h, place.h, clip.y - place.y..clip.bottom() - place.y);
    let line = |row: &mut [u32], &(upper, lower, near): &(u32, u32, u32)| {
        let row_at = |y: u32| &picture.dots[y as usize * picture.w as usize..][..picture.w as usize];
        let (upper, lower) = (row_at(upper), row_at(lower));
        for (to, &(left, right, share)) in row[columns.clone()].iter_mut().zip(&across) {
            let (left, right) = (left as usize, right as usize);
            let dot = mix(mix(upper[left], upper[right], share), mix(lower[left], lower[right], share), near);
            *to = if covers { dot } else { over(*to, dot) };
        }
    };
    let rows = &mut to[(clip.y * width) as usize..(clip.bottom() * width) as usize];
    // This is slow enough for a large window that it's worth several threads.
    const MUCH: i32 = 200_000;
    let threads = if clip.w.saturating_mul(clip.h) < MUCH { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get()).min(8) };
    let share = (clip.h as usize).div_ceil(threads);
    if threads == 1 { for (row, step) in rows.chunks_mut(width as usize).zip(&down) { line(row, step); } return; }
    std::thread::scope(|all| for (rows, steps) in rows.chunks_mut(share * width as usize).zip(down.chunks(share)) {
        let line = &line;
        all.spawn(move || for (row, step) in rows.chunks_mut(width as usize).zip(steps) { line(row, step); });
    });
}

/// A picture that Windows can show.
pub struct Canvas { pub dc: Handle, bitmap: Handle, old: Handle, bits: *mut u32, pub w: i32, pub h: i32 }

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        let (w, h) = (w.max(1), h.max(1));
        let info = BitmapInfo { size: 40, width: w, height: -h, planes: 1, bits: 32, ..Default::default() };
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, 0, 0);
            if bitmap == 0 { DeleteDC(dc); return None; }
            Some(Canvas { dc, bitmap, old: SelectObject(dc, bitmap), bits, w, h })
        }
    }

    pub fn all(&self) -> Rect { Rect::new(0, 0, self.w, self.h) }
    pub fn dots(&mut self) -> &mut [u32] { unsafe { GdiFlush(); std::slice::from_raw_parts_mut(self.bits, self.w as usize * self.h as usize) } }

    /// Shows a part of it in the window.
    pub fn show(&self, window: Window, part: Rect) {
        unsafe {
            let dc = GetDC(window);
            BitBlt(dc, part.x, part.y, part.w, part.h, self.dc, part.x, part.y, COPY);
            ReleaseDC(window, dc);
        }
    }
}

pub const COPY: u32 = 0xcc_0020;

impl Drop for Canvas { fn drop(&mut self) { unsafe { SelectObject(self.dc, self.old); DeleteObject(self.bitmap); DeleteDC(self.dc); } } }

/// A mouse pointer, or an icon, of this picture.
pub fn to_icon(picture: &Picture, hot: Option<(i32, i32)>) -> Handle {
    if picture.w <= 0 || picture.h <= 0 { return 0; }
    // Windows wants the colors as they are without alpha.
    let dots: Vec<u32> = picture.dots.iter().map(|&dot| {
        let alpha = dot >> 24;
        if alpha == 0 { return 0; }
        let color = |shift: u32| ((dot >> shift & 0xff) * 255 / alpha).min(255) << shift;
        alpha << 24 | color(16) | color(8) | color(0)
    }).collect();
    let mask = vec![0u8; (picture.w as usize).div_ceil(16) * 2 * picture.h as usize];
    unsafe {
        let (mask, color) = (CreateBitmap(picture.w, picture.h, 1, 1, mask.as_ptr().cast()), CreateBitmap(picture.w, picture.h, 1, 32, dots.as_ptr().cast()));
        let (x, y) = hot.unwrap_or_default();
        let icon = CreateIconIndirect(&IconInfo { is_icon: hot.is_none() as i32, x: x.clamp(0, picture.w - 1) as u32, y: y.clamp(0, picture.h - 1) as u32, mask, color });
        DeleteObject(mask);
        DeleteObject(color);
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(w: i32, h: i32) -> Picture { Picture { w, h, dots: (0..w * h).map(|n| 0xff00_0000 | n as u32).collect(), is_opaque: true } }

    #[test]
    fn rects_and_regions() {
        let (a, b) = (Rect::new(0, 0, 10, 10), Rect::new(5, 6, 10, 10));
        assert_eq!((a.and(&b), a.or(&b)), (Rect::new(5, 6, 5, 4), Rect::new(0, 0, 15, 16)));
        assert!(a.and(&Rect::new(20, 0, 1, 1)).is_empty());
        let region = Region(vec![(a, true), (b, false), (Rect::new(7, 7, 1, 1), true)]);
        assert_eq!([(1.0, 1.0), (6.0, 6.5), (7.5, 7.5), (10.0, 1.0)].map(|(x, y)| region.has(x, y)), [true, false, true, false]);
    }

    #[test]
    fn a_picture_of_the_same_size_stays_as_it_is() {
        let picture = checked(4, 3);
        let mut to = vec![0; 36];
        draw(&mut to, 6, Rect::new(0, 0, 6, 6), &picture, [1.0, 0.0, 3.0, 3.0], Rect::new(2, 4, 3, 3), false);
        assert_eq!(to[26..29], picture.dots[1..4]);
        assert_eq!(to[32..35], picture.dots[5..8]);
        assert_eq!(to.iter().filter(|&&dot| dot != 0).count(), 6);
    }

    #[test]
    fn a_larger_picture_keeps_its_corners() {
        let picture = Picture { w: 2, h: 2, dots: vec![0xff00_0000, 0xffff_ffff, 0xff00_ff00, 0xff00_00ff], is_opaque: true };
        let large = picture.scaled(600, 600);
        assert_eq!([0, 599, 600 * 599, 360_000 - 1].map(|n| large.dots[n]), [picture.dots[0], picture.dots[1], picture.dots[2], picture.dots[3]]);
        assert!(large.dots.iter().all(|dot| dot >> 24 == 255));
        let same = picture.scaled(2, 2);
        assert_eq!(same.dots, picture.dots);
    }

    #[test]
    fn colors_mix_by_their_alpha() {
        assert_eq!(over(0xff10_2030, 0), 0xff10_2030);
        assert_eq!(over(0xff10_2030, 0xff01_0203), 0xff01_0203);
        assert_eq!(over(0xffff_ffff, 0x8000_0000), 0xff7f_7f7f);
        assert_eq!(over(0, 0x8040_2010), 0x8040_2010);
    }

    #[test]
    fn turned_pictures_come_upright() {
        let mut picture = Picture::default();
        let buffer = Buffer { id: 0, w: 3, h: 2, content: Content::Color(0), is_gone: false.into() };
        let rows = [[1u32, 2, 3], [4, 5, 6]];
        for (turn, size, wanted) in [(1, (2, 3), vec![4, 1, 5, 2, 6, 3]), (2, (3, 2), vec![6, 5, 4, 3, 2, 1]), (3, (2, 3), vec![3, 6, 2, 5, 1, 4]), (4, (3, 2), vec![3, 2, 1, 6, 5, 4])] {
            (picture.w, picture.h) = size;
            picture.dots = vec![0; 6];
            picture.take_turned(|y| &rows[y], &buffer, Form::Argb, turn);
            assert_eq!(picture.dots, wanted, "turned by {turn}");
        }
    }
}
