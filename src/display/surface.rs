//! Surfaces. A program describes what it wants to change about one, and `commit` makes all of that true at once.

use super::picture::*;
use super::{Display, Thing, wire::Arg::*};
use std::collections::VecDeque;
use std::rc::Rc;

pub type Id = u32;

/// What the next `commit` changes.
#[derive(Default)]
pub struct Change {
    /// The new picture, or that there is none any more.
    pub buffer: Option<Option<Rc<Buffer>>>,
    /// Which parts are new, in the surface's own measure and in the buffer's.
    pub damage: Vec<Rect>,
    pub buffer_damage: Vec<Rect>,
    pub input: Option<Option<Region>>,
    pub scale: Option<i32>,
    pub turn: Option<u32>,
    pub source: Option<Option<[f64; 4]>>,
    pub target: Option<Option<(i32, i32)>>,
    /// Who wants to hear when it's time for the next picture, and when this one was shown.
    pub frames: Vec<Id>,
    pub feedback: Vec<Id>,
    /// The surfaces on it from the lowest one up, with itself among them, and where they are.
    pub order: Option<Vec<Id>>,
    pub places: Vec<(Id, i32, i32)>,
    pub geometry: Option<Rect>,
    pub least: Option<(i32, i32)>,
    pub most: Option<(i32, i32)>,
}

impl Change {
    /// Puts a later change on top of this one. Returns a buffer that is never shown now.
    fn add(&mut self, later: Change) -> Option<Rc<Buffer>> {
        macro_rules! newer { ($($field:ident)*) => { $(if later.$field.is_some() { self.$field = later.$field; })* } }
        let unused = if later.buffer.is_some() { std::mem::replace(&mut self.buffer, later.buffer).flatten() } else { None };
        newer!(input scale turn source target order geometry least most);
        self.damage.extend(later.damage);
        self.buffer_damage.extend(later.buffer_damage);
        self.frames.extend(later.frames);
        self.feedback.extend(later.feedback);
        self.places.extend(later.places);
        unused
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role { None, Part { of: Id, is_sync: bool }, Window, Cursor { x: i32, y: i32 }, Dragged }

pub struct Surface {
    pub next: Change,
    /// What a part of another surface has committed, and shows only together with that one.
    held: Change,
    pub picture: Picture,
    pub scale: i32,
    pub turn: u32,
    pub source: Option<[f64; 4]>,
    pub target: Option<(i32, i32)>,
    pub input: Option<Region>,
    pub role: Role,
    /// Where it is on the surface that it's a part of.
    pub place: (i32, i32),
    pub order: Vec<Id>,
    pub frames: Vec<Id>,
    pub feedback: Vec<Id>,
    /// Which dots of the picture are new since it was last drawn.
    pub hurt: Rect,
    pub fraction: Id,
    /// Whether the program wants Windows to draw the frame and the title, if it said so.
    pub has_frame: Option<bool>,
    /// The screen that the program knows that it's on.
    pub screen: Option<usize>,
}

impl Surface {
    pub fn new(id: Id) -> Surface {
        Surface { next: Change::default(), held: Change::default(), picture: Picture::default(), scale: 1, turn: 0, source: None, target: None, input: None, role: Role::None,
            place: (0, 0), order: vec![id], frames: vec![], feedback: vec![], hurt: Rect::default(), fraction: 0, has_frame: None, screen: None }
    }

    /// The part of the picture that shows.
    pub fn seen(&self) -> [f64; 4] {
        match self.source {
            Some(source) => source.map(|n| n * self.scale as f64),
            None => [0.0, 0.0, self.picture.w as f64, self.picture.h as f64],
        }
    }

    /// How large it is, in the program's measure.
    pub fn size(&self) -> (i32, i32) {
        if self.picture.dots.is_empty() { return (0, 0); }
        let of_source = self.source.map(|[_, _, w, h]| (w.round() as i32, h.round() as i32));
        self.target.or(of_source).unwrap_or((self.picture.w / self.scale, self.picture.h / self.scale))
    }
}

/// A surface and where it is, in the measure of the lowest one.
#[derive(Clone, Copy, Debug)]
pub struct Node { pub id: Id, pub at: Rect }

impl Display {
    pub fn surface(&mut self, id: Id) -> Option<&mut Surface> { self.surfaces.get_mut(&id) }

    /// Everything that is drawn for a surface, from the lowest one up.
    pub fn nodes(&self, root: Id) -> Vec<Node> {
        fn add(all: &Display, id: Id, x: i32, y: i32, to: &mut Vec<Node>) {
            let Some(surface) = all.surfaces.get(&id) else { return };
            if surface.picture.dots.is_empty() { return; }
            for &part in &surface.order {
                if part == id { let (w, h) = surface.size(); to.push(Node { id, at: Rect { x, y, w, h } }); }
                else if let Some(Surface { place, .. }) = all.surfaces.get(&part) { add(all, part, x + place.0, y + place.1, to); }
            }
        }
        let mut nodes = vec![];
        add(self, root, 0, 0, &mut nodes);
        nodes
    }

    /// The surface that one is a part of in the end, which may be itself.
    pub fn root(&self, mut id: Id) -> Id {
        while let Some(Surface { role: Role::Part { of, .. }, .. }) = self.surfaces.get(&id) { id = *of; }
        id
    }

    /// Whether what it commits waits for the surface that it's on.
    fn waits(&self, id: Id) -> bool { matches!(self.surfaces.get(&id), Some(Surface { role: Role::Part { of, is_sync }, .. }) if *is_sync || self.waits(*of)) }

    pub fn commit(&mut self, id: Id) {
        let waits = self.waits(id);
        let Some(surface) = self.surfaces.get_mut(&id) else { return };
        let next = std::mem::take(&mut surface.next);
        if waits {
            if let Some(unused) = surface.held.add(next) { self.release(&unused); }
            return;
        }
        let mut change = std::mem::take(&mut surface.held);
        if let Some(unused) = change.add(next) { self.release(&unused); }
        self.apply(id, change);
        self.show(id);
    }

    /// A part doesn't wait any more, so what it committed meanwhile comes true.
    pub fn let_go(&mut self, id: Id) {
        if self.waits(id) { return; }
        let Some(surface) = self.surfaces.get_mut(&id) else { return };
        let change = std::mem::take(&mut surface.held);
        self.apply(id, change);
        self.show(id);
    }

    /// The program may draw into it again, as its content was copied.
    fn release(&mut self, buffer: &Buffer) { if !buffer.is_gone.get() && buffer.id != 0 { self.out.tell(buffer.id, 0, &[]); } }

    fn apply(&mut self, id: Id, change: Change) {
        let Some(surface) = self.surfaces.get_mut(&id) else { return };
        let before = (surface.size(), surface.source);
        let Change { buffer, damage, mut buffer_damage, input, scale, turn, source, target, frames, feedback, order, places, geometry, least, most } = change;
        if let Some(input) = input { surface.input = input; }
        if let Some(scale) = scale { surface.scale = scale; }
        if let Some(turn) = turn { surface.turn = turn; }
        if let Some(source) = source { surface.source = source; }
        if let Some(target) = target { surface.target = target; }
        surface.frames.extend(frames);
        let old_feedback = std::mem::replace(&mut surface.feedback, feedback);
        let mut is_moved = order.is_some();
        if let Some(order) = order { surface.order = order; }

        let mut done = None;
        match buffer {
            None => {}
            Some(None) => { surface.picture = Picture::default(); is_moved = true; }
            Some(Some(buffer)) => {
                // Which dots of the buffer the surface's own measure means.
                let (w, h) = if surface.turn & 1 == 0 { (buffer.w, buffer.h) } else { (buffer.h, buffer.w) };
                let seen = match surface.source { Some(source) => source.map(|n| n * surface.scale as f64), None => [0.0, 0.0, w as f64, h as f64] };
                let size = surface.target.unwrap_or(((seen[2] / surface.scale as f64) as i32, (seen[3] / surface.scale as f64) as i32));
                let (by_x, by_y) = (seen[2] / size.0.max(1) as f64, seen[3] / size.1.max(1) as f64);
                buffer_damage.extend(damage.iter().map(|d| {
                    let (x, y) = ((seen[0] + d.x as f64 * by_x).floor().max(0.0) as i32, (seen[1] + d.y as f64 * by_y).floor().max(0.0) as i32);
                    let (right, bottom) = ((seen[0] + d.right() as f64 * by_x).ceil().min(w as f64) as i32, (seen[1] + d.bottom() as f64 * by_y).ceil().min(h as f64) as i32);
                    Rect::new(x, y, right - x, bottom - y)
                }));
                let was = (surface.picture.w, surface.picture.h);
                let is_whole = surface.picture.take(&buffer, &buffer_damage, surface.turn);
                let all = surface.picture.all();
                let hurt = if was == (w, h) && surface.turn == 0 { buffer_damage.iter().fold(Rect::default(), |all, part| all.or(part)).and(&all) } else { all };
                surface.hurt = surface.hurt.or(&hurt);
                if !is_whole {
                    const INVALID_FILE: u32 = 2;
                    self.fail(id, INVALID_FILE, "the buffer's memory is smaller than it should be");
                    return;
                }
                done = Some(buffer);
            }
        }
        is_moved |= before != (surface.size(), surface.source);
        if let Some(buffer) = done { self.release(&buffer); }
        for old in old_feedback { self.out.tell(old, 2, &[]); self.forget(old); }
        for (part, x, y) in places { if let Some(part) = self.surfaces.get_mut(&part) { is_moved |= part.place != (x, y); part.place = (x, y); } }
        let root = self.root(id);
        if let Some(window) = self.windows.get_mut(&root) {
            window.is_moved |= is_moved;
            if root == id {
                if let Some(geometry) = geometry { window.is_moved |= window.geometry != Some(geometry); window.geometry = Some(geometry); }
                if let Some(least) = least { window.least = least; }
                if let Some(most) = most { window.most = most; }
            }
        }
        // What the parts on it have committed comes true together with it.
        let parts = self.surfaces.get(&id).map(|s| s.order.clone()).unwrap_or_default();
        for part in parts {
            if part == id || !self.waits(part) { continue; }
            let held = self.surfaces.get_mut(&part).map(|s| std::mem::take(&mut s.held));
            if let Some(held) = held { self.apply(part, held); }
        }
    }

    /// Shows what a commit changed.
    fn show(&mut self, id: Id) {
        let root = self.root(id);
        self.wants_beat();
        match self.surfaces.get(&root).map(|s| s.role) {
            Some(Role::Window) => self.update_window(root, root == id),
            Some(Role::Cursor { .. }) => self.make_cursor(),
            Some(Role::Dragged) => self.move_dragged(),
            _ => {}
        }
    }

    pub fn surface_request(&mut self, id: Id, code: u16, a: &mut super::Request) {
        match code {
            0 => { self.remove_surface(id); self.forget(id); }
            1 => { // attach
                let buffer = a.number();
                let buffer = match self.things.get(&buffer) { Some((Thing::Buffer(buffer), _)) => Some(buffer.clone()), _ => None };
                let unused = self.surface(id).and_then(|s| s.next.buffer.replace(buffer.clone())).flatten();
                if let Some(unused) = unused.filter(|old| buffer.is_none_or(|new| !Rc::ptr_eq(old, &new))) { self.release(&unused); }
            }
            2 | 9 => {
                let [x, y, w, h] = a.ints();
                let Some(surface) = self.surface(id) else { return };
                if code == 2 { surface.next.damage.push(Rect { x, y, w, h }) } else { surface.next.buffer_damage.push(Rect { x, y, w, h }) }
            }
            3 => { let callback = a.number(); self.add(callback, Thing::Callback, 1); if let Some(surface) = self.surface(id) { surface.next.frames.push(callback); } }
            4 | 10 => {}
            5 => {
                let region = a.number();
                let region = match self.things.get(&region) { Some((Thing::Region(region), _)) => Some(region.clone()), _ => None };
                if let Some(surface) = self.surface(id) { surface.next.input = Some(region); }
            }
            6 => self.commit(id),
            7 => { let turn = a.number(); if turn > 7 { return self.fail(id, 1, "there is no such transform"); } if let Some(surface) = self.surface(id) { surface.next.turn = Some(turn); } }
            8 => { let scale = a.int(); if scale < 1 { return self.fail(id, 0, "the scale isn't positive"); } if let Some(surface) = self.surface(id) { surface.next.scale = Some(scale); } }
            _ => a.is_bad = true,
        }
    }

    pub fn remove_surface(&mut self, id: Id) {
        self.close_window(id);
        self.lose_surface(id);
        let Some(mut surface) = self.surfaces.remove(&id) else { return };
        if let Role::Part { of, .. } = surface.role { self.take_part_off(of, id); }
        for buffer in [surface.next.buffer.take(), surface.held.buffer.take()].into_iter().flatten().flatten() { self.release(&buffer); }
        for callback in surface.frames.into_iter().chain(surface.next.frames).chain(surface.held.frames) { self.forget(callback); }
        for feedback in surface.feedback.into_iter().chain(surface.next.feedback).chain(surface.held.feedback) { self.out.tell(feedback, 2, &[]); self.forget(feedback); }
    }

    fn take_part_off(&mut self, of: Id, part: Id) {
        if let Some(parent) = self.surfaces.get_mut(&of) {
            parent.order.retain(|&other| other != part);
            if let Some(order) = &mut parent.next.order { order.retain(|&other| other != part); }
            if let Some(order) = &mut parent.held.order { order.retain(|&other| other != part); }
        }
        let root = self.root(of);
        if let Some(window) = self.windows.get_mut(&root) { window.is_moved = true; }
        self.show(of);
    }

    /// `wl_subcompositor.get_subsurface`
    pub fn make_part(&mut self, new: Id, id: Id, of: Id, version: u32) {
        let is_free = self.surfaces.get(&id).is_some_and(|s| s.role == Role::None) && self.surfaces.contains_key(&of) && self.root(of) != id && id != of;
        if !is_free { return self.fail(new, 0, "this surface can't become a part of that one"); }
        self.add(new, Thing::Part(id), version);
        if let Some(surface) = self.surfaces.get_mut(&id) { surface.role = Role::Part { of, is_sync: true }; surface.place = (0, 0); }
        if let Some(parent) = self.surfaces.get_mut(&of) { let order = parent.order.clone(); parent.next.order.get_or_insert(order).push(id); }
    }

    pub fn part_request(&mut self, me: Id, id: Id, code: u16, a: &mut super::Request) {
        let Some(&Surface { role: Role::Part { of, .. }, .. }) = self.surfaces.get(&id) else { if code == 0 { self.forget(me); } return };
        match code {
            0 => {
                if let Some(surface) = self.surfaces.get_mut(&id) { surface.role = Role::None; }
                self.take_part_off(of, id);
                self.forget(me);
            }
            1 => { let [x, y] = a.ints(); if let Some(parent) = self.surfaces.get_mut(&of) { parent.next.places.push((id, x, y)); } }
            2 | 3 => {
                let other = a.number();
                let Some(parent) = self.surfaces.get_mut(&of) else { return };
                let order = parent.next.order.get_or_insert_with(|| parent.order.clone());
                order.retain(|&one| one != id);
                let Some(at) = order.iter().position(|&one| one == other) else { return self.fail(me, 0, "that surface isn't beside this one") };
                order.insert(if code == 2 { at + 1 } else { at }, id);
            }
            4 | 5 => {
                if let Some(surface) = self.surfaces.get_mut(&id) { surface.role = Role::Part { of, is_sync: code == 4 }; }
                if code == 5 { self.let_go(id); }
            }
            _ => a.is_bad = true,
        }
    }

    /// Tells those who wait that it's time for the next picture. What isn't seen may take its time.
    pub fn beat(&mut self, now: u32, is_slow: bool) {
        let hidden: Vec<Id> = self.windows.iter().filter(|(_, w)| w.is_hidden()).map(|(&id, _)| id).collect();
        let mut due = VecDeque::new();
        let (mut shown, mut left) = (vec![], false);
        for id in self.surfaces.keys().copied().collect::<Vec<_>>() {
            let waits = !hidden.is_empty() && hidden.contains(&self.root(id)) && !is_slow;
            let Some(surface) = self.surfaces.get_mut(&id) else { continue };
            if waits { left |= !surface.frames.is_empty(); continue; }
            due.extend(surface.frames.drain(..));
            shown.append(&mut surface.feedback);
        }
        // They are numbered as the program made them.
        due.make_contiguous().sort_unstable();
        for callback in due { self.out.tell(callback, 0, &[U(now)]); self.forget(callback); }
        for feedback in shown { self.tell_shown(feedback); }
        if left { unsafe { super::SetTimer(self.hub, super::SLOW_BEAT, 1000, 0) }; }
    }
}
