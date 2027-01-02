//! Where the sound goes: to the loudspeakers as Windows has them, into a file, or nowhere if there is nothing to play it.

use std::ffi::c_void;
use std::io::{Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

/// Names a file that gets the sound instead of the loudspeakers, at the same speed. It's for testing.
pub const VARIABLE: &str = "RATTLE_WIN_SOUND";

#[repr(C)] struct Guid(u32, u16, u16, [u8; 8]);
const ENUMERATOR: Guid = Guid(0xbcde_0395, 0xe52f, 0x467c, [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e]);
const IS_ENUMERATOR: Guid = Guid(0xa956_64d2, 0x9614, 0x4f35, [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6]);
const IS_CLIENT: Guid = Guid(0x1cb9_ad4c, 0xdbfa, 0x4c32, [0xb1, 0x78, 0xc2, 0xf5, 0x68, 0xa7, 0x03, 0xb2]);
const IS_RENDERER: Guid = Guid(0xf294_acfc, 0x3146, 0x4483, [0xa7, 0xbf, 0xad, 0xdc, 0xa7, 0xc2, 0x60, 0xe2]);
const IS_SESSION: Guid = Guid(0xf4b1_a599, 0x7266, 0x4319, [0xa8, 0xca, 0xe7, 0x0a, 0xcb, 0x11, 0xe8, 0xcd]);
const IS_FLOAT: Guid = Guid(3, 0, 0x10, [0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);

/// `WAVEFORMATEXTENSIBLE`, which has no gaps between its parts.
#[repr(C, packed)] struct Form { tag: u16, channels: u16, rate: u32, speed: u32, frame: u16, bits: u16, more: u16, used: u16, places: u32, kind: Guid }

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
    fn CoTaskMemFree(memory: *const c_void);
    fn CoCreateInstance(class: *const Guid, outer: *const c_void, context: u32, kind: *const Guid, new: *mut Com) -> i32;
}

/// An object of Windows, which has its functions in a table.
#[repr(transparent)] struct Com(*const *const usize);
type This = *const *const usize;

impl Com {
    const NONE: Com = Com(std::ptr::null());
    /// The function at that place of the table. Its type has to be right.
    unsafe fn at<F: Copy>(&self, place: usize) -> F { unsafe { std::mem::transmute_copy(&*(*self.0).add(place)) } }
    unsafe fn ask(&self, place: usize) -> i32 { unsafe { self.at::<unsafe extern "system" fn(This) -> i32>(place)(self.0) } }
    /// Most functions write their answer where the last argument says.
    unsafe fn get<T>(&self, place: usize, mut answer: T) -> Option<T> {
        (unsafe { self.at::<unsafe extern "system" fn(This, *mut T) -> i32>(place)(self.0, &mut answer) } >= 0).then_some(answer)
    }
}

impl Drop for Com { fn drop(&mut self) { if !self.0.is_null() { unsafe { self.ask(2) }; } } }

enum To {
    Device { client: Com, renderer: Com, size: u32, name: Vec<u16> },
    /// Plays as fast as loudspeakers would.
    Time { file: Option<std::fs::File>, bytes: u32, written: u64, played: u64, since: Option<Instant> },
}

pub struct Speaker {
    to: To,
    rate: u32,
    runs: bool,
    /// Which of the program's channels comes at each place.
    order: Vec<usize>,
    looked: Instant,
}

/// Windows' places for channels, in PulseAudio's order.
const PLACES: [u32; 12] = [4, 1, 2, 4, 0x100, 0x10, 0x20, 8, 0x40, 0x80, 0x200, 0x400];

/// Windows wants the channels in an order of its own. Returns that, and which places there are.
fn order(places: &[u8]) -> (Vec<usize>, u32) {
    let bits: Vec<u32> = places.iter().map(|&place| PLACES.get(place as usize).copied().unwrap_or(0)).collect();
    let all = bits.iter().fold(0, |all, bit| all | bit);
    let mut order: Vec<usize> = (0..places.len()).collect();
    // Without names for all of them, they stay as they are.
    if all.count_ones() as usize != places.len() { return (order, [4, 3].get(places.len() - 1).copied().unwrap_or(0)); }
    order.sort_by_key(|&at| bits[at]);
    (order, all)
}

impl Speaker {
    /// `places` says where each channel belongs, and `name` whose sound it is.
    pub fn open(rate: u32, places: &[u8], name: &str) -> Speaker {
        let (order, mask) = order(places);
        let nowhere = |file| To::Time { file, bytes: 0, written: 0, played: 0, since: None };
        let to = match std::env::var_os(VARIABLE) {
            Some(file) => nowhere(std::fs::File::create(file).ok()),
            None => unsafe { device(rate, places.len() as u16, mask, name) }.unwrap_or_else(|| nowhere(None)),
        };
        Speaker { to, rate, runs: false, order, looked: Instant::now() }
    }

    /// Whether the sound belongs somewhere else now, as somebody plugged in headphones or chose others in Windows.
    pub fn has_moved(&mut self) -> bool {
        const PAUSE: Duration = Duration::from_secs(1);
        if self.looked.elapsed() < PAUSE || matches!(self.to, To::Time { file: Some(_), .. }) { return false; }
        self.looked = Instant::now();
        let now = unsafe { usual_device() }.map(|device| unsafe { name_of(&device) });
        match &self.to { To::Device { name, .. } => now.is_some_and(|now| now != *name), To::Time { .. } => now.is_some() }
    }

    /// How many frames are still to be heard, if the loudspeakers are still there.
    pub fn waiting(&mut self) -> Option<u32> {
        match &mut self.to {
            To::Device { client, .. } => unsafe { client.get(6, 0u32) },
            To::Time { written, played, since, .. } => {
                if let Some(start) = since {
                    let now = Instant::now();
                    let passed = (now - *start).as_nanos() * self.rate as u128 / 1_000_000_000;
                    *start += Duration::from_nanos((passed * 1_000_000_000 / self.rate as u128) as u64);
                    *played = (*played + passed as u64).min(*written);
                }
                Some((*written - *played) as u32)
            }
        }
    }

    /// How many frames fit in at once.
    pub fn size(&self) -> u32 { if let To::Device { size, .. } = self.to { size } else { self.rate } }

    /// How long it takes from there to the ear, in microseconds.
    pub fn delay(&self) -> u64 { if let To::Device { client, .. } = &self.to { unsafe { client.get(5, 0i64) }.map_or(0, |time| time as u64 / 10) } else { 0 } }

    /// Takes whole frames, for which there is room.
    pub fn put(&mut self, samples: &[f32]) -> bool {
        let channels = self.order.len();
        let frames = samples.len() / channels;
        if frames == 0 { return true; }
        let sorted = samples.chunks_exact(channels).flat_map(|frame| self.order.iter().map(|&at| frame[at]));
        match &mut self.to {
            To::Device { renderer, .. } => unsafe {
                let mut room: *mut f32 = std::ptr::null_mut();
                if renderer.at::<unsafe extern "system" fn(This, u32, *mut *mut f32) -> i32>(3)(renderer.0, frames as u32, &mut room) < 0 { return false; }
                for (at, sample) in sorted.enumerate() { *room.add(at) = sample; }
                renderer.at::<unsafe extern "system" fn(This, u32, u32) -> i32>(4)(renderer.0, frames as u32, 0) >= 0
            },
            To::Time { file, bytes, written, .. } => {
                *written += frames as u64;
                let Some(file) = file else { return true };
                let content: Vec<u8> = sorted.flat_map(f32::to_le_bytes).collect();
                *bytes += content.len() as u32;
                file.rewind().is_ok() && file.write_all(&head(self.rate, channels as u32, *bytes)).is_ok() && file.seek(SeekFrom::End(0)).is_ok() && file.write_all(&content).is_ok()
            }
        }
    }

    /// Starts to play, or holds.
    pub fn run(&mut self, runs: bool) {
        if self.runs == runs { return; }
        self.runs = runs;
        self.waiting();
        match &mut self.to {
            To::Device { client, .. } => unsafe { client.ask(if runs { 10 } else { 11 }); },
            To::Time { since, .. } => *since = runs.then(Instant::now),
        }
    }

    /// Forgets what nobody has heard yet.
    pub fn clear(&mut self) {
        self.run(false);
        match &mut self.to { To::Device { client, .. } => unsafe { client.ask(12); }, To::Time { written, played, .. } => *played = *written }
    }
}

/// The beginning of a WAV file.
fn head(rate: u32, channels: u32, bytes: u32) -> Vec<u8> {
    let mut head = b"RIFF".to_vec();
    head.extend((bytes + 36).to_le_bytes());
    head.extend(b"WAVEfmt ");
    for number in [16, 3 | channels << 16, rate, rate * channels * 4, channels * 4 | 32 << 16] { head.extend(number.to_le_bytes()); }
    head.extend(b"data");
    head.extend(bytes.to_le_bytes());
    head
}

/// The loudspeakers that the user has chosen in Windows.
unsafe fn usual_device() -> Option<Com> {
    const FOR_ALL_THREADS: u32 = 0;
    const HERE: u32 = 1;
    const SPEAKER: u32 = 0;
    const FOR_ALL: u32 = 0;
    unsafe {
        CoInitializeEx(std::ptr::null(), FOR_ALL_THREADS);
        let (mut all, mut device) = (Com::NONE, Com::NONE);
        if CoCreateInstance(&ENUMERATOR, std::ptr::null(), HERE, &IS_ENUMERATOR, &mut all) < 0 { return None; }
        (all.at::<unsafe extern "system" fn(This, u32, u32, *mut Com) -> i32>(4)(all.0, SPEAKER, FOR_ALL, &mut device) >= 0).then_some(device)
    }
}

unsafe fn name_of(device: &Com) -> Vec<u16> {
    unsafe {
        let Some(text) = device.get(5, std::ptr::null::<u16>()).filter(|text| !text.is_null()) else { return vec![] };
        let name = (0..).map(|at| *text.add(at)).take_while(|&c| c != 0).collect();
        CoTaskMemFree(text.cast());
        name
    }
}

unsafe fn device(rate: u32, channels: u16, places: u32, name: &str) -> Option<To> {
    const ANYWHERE: u32 = 23;
    const SHARED: u32 = 0;
    // Windows brings every kind of sound into the form that the loudspeakers need.
    const CONVERTS_WELL: u32 = 0x8800_0000;
    /// In steps of 100 nanoseconds.
    const SIZE: i64 = 2_000_000;
    unsafe {
        let (device, mut client, mut renderer) = (usual_device()?, Com::NONE, Com::NONE);
        if device.at::<unsafe extern "system" fn(This, *const Guid, u32, *const c_void, *mut Com) -> i32>(3)(device.0, &IS_CLIENT, ANYWHERE, std::ptr::null(), &mut client) < 0 { return None; }
        let frame = channels * 4;
        let form = Form { tag: 0xfffe, channels, rate, speed: rate * frame as u32, frame, bits: 32, more: 22, used: 32, places, kind: IS_FLOAT };
        let start: unsafe extern "system" fn(This, u32, u32, i64, i64, *const Form, *const Guid) -> i32 = client.at(3);
        if start(client.0, SHARED, CONVERTS_WELL, SIZE, 0, &form, std::ptr::null()) < 0 { return None; }
        let size = client.get(4, 0u32)?;
        let service: unsafe extern "system" fn(This, *const Guid, *mut Com) -> i32 = client.at(14);
        if service(client.0, &IS_RENDERER, &mut renderer) < 0 { return None; }
        // Windows' own list of what makes sound shows this name.
        let mut session = Com::NONE;
        if !name.is_empty() && service(client.0, &IS_SESSION, &mut session) >= 0 {
            let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
            session.at::<unsafe extern "system" fn(This, *const u16, *const Guid) -> i32>(5)(session.0, name.as_ptr(), std::ptr::null());
        }
        Some(To::Device { client, renderer, size, name: name_of(&device) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_come_in_the_order_of_windows() {
        assert_eq!(order(&[1, 2]), (vec![0, 1], 3));
        assert_eq!(order(&[0]), (vec![0], 4));
        // Front, rear, centre and the deep one, as ALSA has them.
        assert_eq!(order(&[1, 2, 5, 6, 3, 7]), (vec![0, 1, 4, 5, 2, 3], 0x3f));
        // Places without a name.
        assert_eq!(order(&[12, 13, 14]), (vec![0, 1, 2], 0));
    }
}
