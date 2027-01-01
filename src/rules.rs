//! The code of `rules/src/lib.rt`, which Rattle has proved there. `build.rs` only leaves out the contracts.
//!
//! What is proved ends here: what calls these functions is ordinary Rust, and so is everything that talks to Windows.

include!(concat!(env!("OUT_DIR"), "/rules.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    /// Simple numbers in an order that looks random, always the same.
    fn numbers(mut seed: u64) -> impl FnMut(u64) -> u64 { move |end| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) % end } }

    /// Rattle has proved which bytes are in use. That the parts stay in order and apart, and that no free place is missed, is only tested.
    #[test]
    fn parts_stay_in_order() {
        const SIZE: u64 = 64;
        let (mut next, mut used, mut bytes) = (numbers(1), vec![], [false; SIZE as usize]);
        for _ in 0..50_000 {
            let (size, from) = (1 + next(12), next(SIZE));
            if next(2) == 0 {
                let fits = |at: &u64| at + size <= SIZE && bytes[*at as usize..(at + size) as usize].iter().all(|b| !b);
                assert_eq!(place(&used, from, size, SIZE), (from..SIZE).find(fits), "{used:?} {from} {size}");
                let Some(at) = place(&used, from, size, SIZE) else { continue };
                used = added(&used, (at, at + size));
                bytes[at as usize..(at + size) as usize].fill(true);
            } else {
                let end = (from + size).min(SIZE);
                used = removed(&used, (from, end));
                bytes[from as usize..end as usize].fill(false);
            }
            assert!(used.iter().all(|p| p.0 < p.1) && used.windows(2).all(|p| p[0].1 < p[1].0), "{used:?}");
            for byte in 0..SIZE { assert_eq!(used.iter().any(|p| (p.0..p.1).contains(&byte)), bytes[byte as usize]); }
        }
    }

    #[test]
    fn times_and_pages() {
        assert_eq!((seconds_and_nanoseconds(12_345_678), steps_to_wait(100), steps_to_wait(101)), ((1, 234_567_800), 1, 2));
        assert_eq!([0, 1, 4096, 4097, u64::MAX - 4095, u64::MAX - 4094].map(whole_pages), [Some(0), Some(4096), Some(4096), Some(8192), Some(u64::MAX - 4095), None]);
    }
}
