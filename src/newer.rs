//! How long an instruction is that the disassembler doesn't know.
//!
//! Large libraries, such as the one for mathematics in PyTorch, also have code for processors that are only just coming,
//! with Intel's APX and AVX10. It never runs on others. But who doesn't know how long its instructions are goes on in the
//! middle of one, and then sees things that aren't there. What the instructions do doesn't matter here.

use iced_x86::{Decoder, DecoderOptions, Instruction};

/// Reads one instruction after the other. Those that are newer count as invalid, but have their right length.
pub struct Reader<'a> { decoder: Decoder<'a>, code: &'a [u8], start: u64 }

impl<'a> Reader<'a> {
    pub fn new(code: &'a [u8], start: u64) -> Reader<'a> { Reader { decoder: Decoder::with_ip(64, code, start, DecoderOptions::NONE), code, start } }
}

impl Iterator for Reader<'_> {
    type Item = Instruction;
    fn next(&mut self) -> Option<Instruction> {
        if !self.decoder.can_decode() { return None; }
        let at = self.decoder.position();
        let mut i = self.decoder.decode();
        if i.is_invalid() && let Some(size) = length(&self.code[at..]) && self.decoder.set_position(at + size).is_ok() {
            let ip = self.start + at as u64;
            self.decoder.set_ip(ip + size as u64);
            i = Instruction::default();
            i.set_len(size);
            i.set_ip(ip);
        }
        Some(i)
    }
}

/// The length of a new instruction. None, if these bytes aren't one.
pub fn length(code: &[u8]) -> Option<usize> {
    // Another size of operand, another segment, and repeating.
    let before = code.iter().take_while(|b| matches!(b, 0x64..=0x67 | 0xf2 | 0xf3)).count();
    let rest = &code[before..];
    let size = match rest {
        [0xd5, extra, ..] => old_form(&code[..before], *extra, &rest[2..])?,
        [0x62, first, second, _, ..] => 4 + after(first & 7, second & 3 == 1, &rest[4..])?,
        [0xc4, first, second, ..] => 3 + after(first & 0x1f, second & 3 == 1, &rest[3..])?,
        [0xc5, first, ..] => 2 + after(1, first & 3 == 1, &rest[2..])?,
        _ => return None,
    };
    (before + size <= code.len().min(15)).then_some(before + size)
}

/// APX gives the old instructions more registers, through two bytes in place of one. All that follows is as it was.
fn old_form(before: &[u8], extra: u8, rest: &[u8]) -> Option<usize> {
    const SECOND_TABLE: u8 = 0x80;
    let mut old = before.to_vec();
    old.push(0x40 | extra & 0xf);
    if extra & SECOND_TABLE != 0 { old.push(0x0f); }
    let start = old.len();
    old.extend(&rest[..rest.len().min(15)]);
    let i = Decoder::with_ip(64, &old, 0, DecoderOptions::NONE).decode();
    // This one is new, and jumps to the eight bytes after it, which the old one reads from.
    (!i.is_invalid()).then(|| 2 + i.len() - start)
}

/// What comes after the prefix of a vector instruction: the operation, where its operands are, and a number.
fn after(table: u8, is_short: bool, rest: &[u8]) -> Option<usize> {
    /// Here APX has the old instructions once more, with one operand more.
    const OLD: u8 = 4;
    let (&operation, &place) = (rest.first()?, rest.get(1)?);
    let (kind, which) = (place >> 6, place >> 3 & 7);
    let has_index = kind != 3 && place & 7 == 4;
    let base = if has_index { rest.get(2)? & 7 } else { place & 7 };
    let distance = match kind { 0 if base == 5 => 4, 1 => 1, 2 => 4, _ => 0 };
    let word = if is_short { 2 } else { 4 };
    let number = match (table, operation) {
        (3, _) => 1,
        (7, _) => 4,
        (1, 0x70..=0x73 | 0xc2 | 0xc4..=0xc6) => 1,
        (OLD, 0x24 | 0x2c | 0x6b | 0x80 | 0x83 | 0xc0 | 0xc1) => 1,
        (OLD, 0x69 | 0x81) => word,
        (OLD, 0xf6) if which < 2 => 1,
        (OLD, 0xf7) if which < 2 => word,
        _ => 0,
    };
    Some(2 + has_index as usize + distance + number)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From PyTorch's library for mathematics, and the last few from Intel's manual. Each line is one instruction.
    const CODE: &[&[u8]] = &[
        &[0xd5, 0x51, 0x8b, 0x3e],                                          // mov (%r30), %r23d
        &[0xd5, 0xd0, 0xaf, 0xfb],                                          // imul %r19d, %r23d
        &[0xc4, 0xc2, 0x7d, 0x1a, 0x08],                                    // vbroadcastf128 (%r8), %ymm1
        &[0xd5, 0x18, 0xc1, 0xe7, 0x04],                                    // shl $4, %r23
        &[0xd5, 0x55, 0x8b, 0x45, 0x00],                                    // mov 0(%r29), %r24d
        &[0x62, 0xf9, 0xfb, 0x08, 0x12, 0x54, 0x0f, 0xfc],                  // vmovddup -0x20(%r23,%r17,1), %xmm2
        &[0x62, 0xf9, 0xfb, 0x08, 0x12, 0x64, 0x0f, 0xff],                  // vmovddup -8(%r23,%r17,1), %xmm4
        &[0x62, 0xf9, 0xfb, 0x08, 0x12, 0x6c, 0x0f, 0xfd],
        &[0xd5, 0x55, 0x8b, 0x0c, 0x24],                                    // mov (%r28), %r25d
        &[0x62, 0x31, 0xc5, 0x08, 0x57, 0xc0],                              // vxorpd %xmm16, %xmm7, %xmm8
        &[0x62, 0xf4, 0x6c, 0x18, 0x81, 0xc0, 0x78, 0x56, 0x34, 0x12],      // add $0x12345678, %rax, %r18
        &[0xd5, 0x19, 0xb8, 1, 2, 3, 4, 5, 6, 7, 8],                        // mov $0x0807060504030201, %r24
        &[0xd5, 0x00, 0xa1, 1, 2, 3, 4, 5, 6, 7, 8],                        // jmpabs 0x0807060504030201
    ];

    #[test]
    fn newer_instructions_have_their_length() {
        let (all, mut at) = (CODE.concat(), 0x1000);
        let read: Vec<Instruction> = Reader::new(&all, at).collect();
        for (one, i) in CODE.iter().zip(&read) {
            assert_eq!((i.ip(), i.len()), (at, one.len()), "{one:02x?}");
            at = i.next_ip();
        }
        assert_eq!(read.len(), CODE.len());
    }
}
