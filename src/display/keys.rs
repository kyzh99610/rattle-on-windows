//! Keys. Windows tells which one was pressed by the number that the keyboard gives it, and Linux has numbers of its own.
//! What a key means is up to the program there, which gets a description of the keyboard. This writes one from the
//! layout that Windows uses now.

use super::desk::*;
use crate::win::Handle;
use std::fmt::Write;

/// Linux's number of a key.
pub fn number(scan: u32, is_extended: bool) -> u32 {
    if is_extended {
        return match scan {
            0x1c => 96, 0x1d => 97, 0x35 => 98, 0x37 => 99, 0x38 => 100, 0x45 => 69, 0x46 => 119,
            0x47..=0x49 => scan - 0x47 + 102, 0x4b => 105, 0x4d => 106, 0x4f..=0x53 => scan - 0x4f + 107,
            0x5b..=0x5d => scan - 0x5b + 125, 0x20 => 113, 0x2e => 114, 0x30 => 115, 0x10 => 165, 0x19 => 163, 0x22 => 164, 0x24 => 166,
            0x6a => 158, 0x69 => 159, 0x67 => 173, 0x68 => 128, 0x65 => 217, 0x66 => 156, 0x32 => 172, 0x6c => 155,
            _ => 0,
        };
    }
    match scan {
        0x45 => 119, 0x54 => 99, 0x56 => 86, 0x57 => 87, 0x58 => 88, 0x64..=0x6e => scan - 0x64 + 183, 0x70 => 93, 0x73 => 89, 0x76 => 194, 0x79 => 92, 0x7b => 94, 0x7d => 124, 0x7e => 121,
        0xf1 => 123, 0xf2 => 122,
        1..=0x53 => scan,
        _ => 0,
    }
}

/// The keys that mean what the layout says, with Linux's name for each.
const WITH_LETTERS: [(u32, u32, &str); 51] = {
    let mut all = [(0, 0, ""); 51];
    let names = ["AE01", "AE02", "AE03", "AE04", "AE05", "AE06", "AE07", "AE08", "AE09", "AE10", "AE11", "AE12", "AD01", "AD02", "AD03", "AD04", "AD05", "AD06", "AD07", "AD08", "AD09", "AD10", "AD11", "AD12",
        "AC01", "AC02", "AC03", "AC04", "AC05", "AC06", "AC07", "AC08", "AC09", "AC10", "AC11", "TLDE", "BKSL", "AB01", "AB02", "AB03", "AB04", "AB05", "AB06", "AB07", "AB08", "AB09", "AB10", "SPCE", "LSGT", "AB11", "AE13"];
    // The numbers of Windows and of Linux, which are almost always the same.
    let places = [(2, 12), (16, 12), (30, 12), (43, 11), (57, 1), (86, 1), (0x73, 1), (0x7d, 1)];
    let (mut n, mut part) = (0, 0);
    while part < places.len() {
        let mut more = 0;
        while more < places[part].1 {
            let scan = places[part].0 + more;
            all[n] = (scan, match scan { 0x73 => 89, 0x7d => 124, same => same }, names[n]);
            n += 1;
            more += 1;
        }
        part += 1;
    }
    all
};

/// All others, with what they mean. Two meanings are for without and with shift, or the lock for numbers.
const OTHERS: [(u32, &str, &str); 96] = [
    (1, "ESC", "Escape"), (14, "BKSP", "BackSpace"), (15, "TAB", "Tab, ISO_Left_Tab"), (28, "RTRN", "Return"), (29, "LCTL", "Control_L"), (42, "LFSH", "Shift_L"), (54, "RTSH", "Shift_R"), (55, "KPMU", "KP_Multiply"),
    (56, "LALT", "Alt_L"), (58, "CAPS", "Caps_Lock"), (59, "FK01", "F1"), (60, "FK02", "F2"), (61, "FK03", "F3"), (62, "FK04", "F4"), (63, "FK05", "F5"), (64, "FK06", "F6"), (65, "FK07", "F7"), (66, "FK08", "F8"), (67, "FK09", "F9"), (68, "FK10", "F10"),
    (69, "NMLK", "Num_Lock"), (70, "SCLK", "Scroll_Lock"), (71, "KP7", "KP_Home, KP_7"), (72, "KP8", "KP_Up, KP_8"), (73, "KP9", "KP_Prior, KP_9"), (74, "KPSU", "KP_Subtract"), (75, "KP4", "KP_Left, KP_4"), (76, "KP5", "KP_Begin, KP_5"), (77, "KP6", "KP_Right, KP_6"),
    (78, "KPAD", "KP_Add"), (79, "KP1", "KP_End, KP_1"), (80, "KP2", "KP_Down, KP_2"), (81, "KP3", "KP_Next, KP_3"), (82, "KP0", "KP_Insert, KP_0"), (83, "KPDL", "KP_Delete, KP_Decimal"), (87, "FK11", "F11"), (88, "FK12", "F12"),
    (92, "HENK", "Henkan_Mode"), (93, "HKTG", "Hiragana_Katakana"), (94, "MUHE", "Muhenkan"), (96, "KPEN", "KP_Enter"), (97, "RCTL", "Control_R"), (98, "KPDV", "KP_Divide"), (99, "PRSC", "Print"), (100, "RALT", "Alt_R"),
    (102, "HOME", "Home"), (103, "UP", "Up"), (104, "PGUP", "Prior"), (105, "LEFT", "Left"), (106, "RGHT", "Right"), (107, "END", "End"), (108, "DOWN", "Down"), (109, "PGDN", "Next"), (110, "INS", "Insert"), (111, "DELE", "Delete"),
    (113, "MUTE", "XF86AudioMute"), (114, "VOL-", "XF86AudioLowerVolume"), (115, "VOL+", "XF86AudioRaiseVolume"), (119, "PAUS", "Pause"), (122, "HNGL", "Hangul"), (123, "HJCV", "Hangul_Hanja"), (125, "LWIN", "Super_L"), (126, "RWIN", "Super_R"), (127, "COMP", "Menu"),
    (128, "STOP", "Cancel"), (155, "I163", "XF86Mail"), (156, "I164", "XF86Favorites"), (158, "I166", "XF86Back"), (159, "I167", "XF86Forward"), (163, "I171", "XF86AudioNext"), (164, "I172", "XF86AudioPlay"), (165, "I173", "XF86AudioPrev"), (166, "I174", "XF86AudioStop"),
    (172, "I180", "XF86HomePage"), (173, "I181", "XF86Reload"), (183, "FK13", "F13"), (184, "FK14", "F14"), (185, "FK15", "F15"), (186, "FK16", "F16"), (187, "FK17", "F17"), (188, "FK18", "F18"), (189, "FK19", "F19"), (190, "FK20", "F20"),
    (191, "FK21", "F21"), (192, "FK22", "F22"), (193, "FK23", "F23"), (194, "FK24", "F24"), (217, "I225", "XF86Search"), (121, "I129", "KP_Separator"), (130, "FRNT", "XF86Go"), (131, "UNDO", "Undo"), (133, "COPY", "XF86Copy"), (135, "PAST", "XF86Paste"), (137, "CUT", "XF86Cut"), (138, "HELP", "Help"), (140, "I148", "XF86Calculator"),
];

/// Linux's number for a character, or for an accent that waits for a letter.
fn symbol(character: char, waits: bool) -> u32 {
    let accent = if !waits { 0 } else { match character {
        '`' => 0xfe50, '´' | '\'' => 0xfe51, '^' => 0xfe52, '~' => 0xfe53, '¯' => 0xfe54, '˘' => 0xfe55, '˙' => 0xfe56, '¨' | '"' => 0xfe57, '°' | '˚' => 0xfe58, '˝' => 0xfe59, 'ˇ' => 0xfe5a, '¸' | ',' => 0xfe5b, '˛' => 0xfe5c, 'ͺ' => 0xfe5d,
        _ => 0,
    } };
    match character as u32 { _ if accent != 0 => accent, code @ (0x20..=0x7e | 0xa0..=0xff) => code, code if code < 0x20 => 0, code => 0x100_0000 | code }
}

/// What a key writes without anything, with shift, with the key for third meanings, and with both.
fn meanings(scan: u32, layout: Handle) -> ([u32; 4], bool) {
    const TO_KEY: u32 = 3;
    const LEAVES_STATE: u32 = 4;
    const SHIFT: usize = 0x10;
    const CAPITALS: usize = 0x14;
    let key = unsafe { MapVirtualKeyExW(scan, TO_KEY, layout) };
    let ask = |held: &[usize], locked: bool| {
        let (mut state, mut text) = ([0u8; 256], [0u16; 8]);
        for &key in held { state[key] = 0x80; }
        if locked { state[CAPITALS] = 1; }
        let count = unsafe { ToUnicodeEx(key, scan, state.as_ptr(), text.as_mut_ptr(), 8, LEAVES_STATE, layout) };
        let text = &text[..(count.unsigned_abs() as usize).min(8)];
        // Some keys write several characters at once, which no single number stands for.
        let mut all = char::decode_utf16(text.iter().copied()).filter_map(Result::ok);
        match (all.next(), all.next()) { (Some(one), None) => symbol(one, count < 0), _ => 0 }
    };
    if key == 0 { return ([0; 4], false); }
    const BOTH: [usize; 4] = [0x11, 0x12, 0xa2, 0xa5];
    let all = [ask(&[], false), ask(&[SHIFT], false), ask(&BOTH, false), ask(&[&[SHIFT][..], &BOTH].concat(), false)];
    (all, all[0] != all[1] && ask(&[], true) == all[1])
}

pub struct Layout { pub text: String, pub has_third: bool }

/// Keys that no keyboard has. They stand for the characters that an input method wrote last.
pub const SPARE: std::ops::RangeInclusive<u32> = 224..=247;

/// Describes the keyboard in the language that `libxkbcommon` reads.
pub fn describe(layout: Handle, more: &[char]) -> Layout {
    let keys = WITH_LETTERS.map(|(scan, number, name)| (number, name, meanings(scan, layout)));
    let has_third = keys.iter().any(|(_, _, (all, _))| all[2] != 0 || all[3] != 0);
    let mut text = String::from("xkb_keymap {\nxkb_keycodes \"windows\" {\nminimum = 8;\nmaximum = 255;\n");
    for (number, name) in keys.iter().map(|k| (k.0, k.1)).chain(OTHERS.iter().map(|k| (k.0, k.1))) { let _ = writeln!(text, "<{name}> = {};", number + 8); }
    for n in 0..more.len() as u32 { let _ = writeln!(text, "<W{n}> = {};", SPARE.start() + n + 8); }
    text += "indicator 1 = \"Caps Lock\";\nindicator 2 = \"Num Lock\";\n};\n";
    text += r#"xkb_types "windows" {
virtual_modifiers NumLock, Alt, LevelThree, Super;
type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
type "TWO_LEVEL" { modifiers = Shift; map[Shift] = Level2; level_name[Level1] = "Base"; level_name[Level2] = "Shift"; };
type "ALPHABETIC" { modifiers = Shift+Lock; map[Shift] = Level2; map[Lock] = Level2; level_name[Level1] = "Base"; level_name[Level2] = "Caps"; };
type "KEYPAD" { modifiers = Shift+NumLock; map[Shift] = Level2; map[NumLock] = Level2; level_name[Level1] = "Base"; level_name[Level2] = "Number"; };
type "FOUR_LEVEL" { modifiers = Shift+LevelThree; map[Shift] = Level2; map[LevelThree] = Level3; map[Shift+LevelThree] = Level4; level_name[Level1] = "Base"; level_name[Level2] = "Shift"; level_name[Level3] = "AltGr"; level_name[Level4] = "Shift AltGr"; };
type "FOUR_LEVEL_SEMIALPHABETIC" { modifiers = Shift+Lock+LevelThree; map[Shift] = Level2; map[Lock] = Level2; map[LevelThree] = Level3; map[Shift+LevelThree] = Level4; map[Lock+LevelThree] = Level3; preserve[Lock+LevelThree] = Lock; map[Lock+Shift+LevelThree] = Level4; preserve[Lock+Shift+LevelThree] = Lock; level_name[Level1] = "Base"; level_name[Level2] = "Shift"; level_name[Level3] = "AltGr"; level_name[Level4] = "Shift AltGr"; };
};
xkb_compatibility "windows" {
virtual_modifiers NumLock, Alt, LevelThree, Super;
interpret.useModMapMods = AnyLevel;
interpret.repeat = False;
interpret ISO_Level3_Shift+AnyOf(all) { virtualModifier = LevelThree; useModMapMods = level1; action = SetMods(modifiers=LevelThree,clearLocks); };
interpret Num_Lock+AnyOf(all) { virtualModifier = NumLock; action = LockMods(modifiers=NumLock); };
interpret Alt_L+AnyOf(all) { virtualModifier = Alt; action = SetMods(modifiers=modMapMods,clearLocks); };
interpret Alt_R+AnyOf(all) { virtualModifier = Alt; action = SetMods(modifiers=modMapMods,clearLocks); };
interpret Super_L+AnyOf(all) { virtualModifier = Super; action = SetMods(modifiers=modMapMods,clearLocks); };
interpret Super_R+AnyOf(all) { virtualModifier = Super; action = SetMods(modifiers=modMapMods,clearLocks); };
interpret Any+Exactly(Lock) { action = LockMods(modifiers=Lock); };
interpret Any+AnyOf(all) { action = SetMods(modifiers=modMapMods,clearLocks); };
indicator "Caps Lock" { whichModState = locked; modifiers = Lock; };
indicator "Num Lock" { whichModState = locked; modifiers = NumLock; };
};
xkb_symbols "windows" {
name[group1] = "Windows";
"#;
    let write = |all: &[u32]| all.iter().map(|&one| if one == 0 { "NoSymbol".to_string() } else { format!("{one:#x}") }).collect::<Vec<_>>().join(", ");
    for (_, name, (all, is_letter)) in keys {
        if all == [0; 4] { continue; }
        let has_four = all[2] != 0 || all[3] != 0;
        let kind = match (has_four, is_letter) { (false, false) => "TWO_LEVEL", (false, true) => "ALPHABETIC", (true, false) => "FOUR_LEVEL", (true, true) => "FOUR_LEVEL_SEMIALPHABETIC" };
        let _ = writeln!(text, "key <{name}> {{ type = \"{kind}\", symbols[Group1] = [ {} ] }};", write(&all[..if has_four { 4 } else { 2 }]));
    }
    for (_, name, meaning) in OTHERS {
        let meaning = if name == "RALT" && has_third { "ISO_Level3_Shift" } else { meaning };
        let kind = if !meaning.contains(',') { "ONE_LEVEL" } else if meaning.starts_with("KP_") { "KEYPAD" } else { "TWO_LEVEL" };
        let _ = writeln!(text, "key <{name}> {{ type = \"{kind}\", symbols[Group1] = [ {meaning} ] }};");
    }
    for (n, &one) in more.iter().enumerate() { let _ = writeln!(text, "key <W{n}> {{ type = \"ONE_LEVEL\", symbols[Group1] = [ {:#x} ] }};", symbol(one, false)); }
    text += "modifier_map Shift { <LFSH>, <RTSH> };\nmodifier_map Lock { <CAPS> };\nmodifier_map Control { <LCTL>, <RCTL> };\nmodifier_map Mod2 { <NMLK> };\nmodifier_map Mod4 { <LWIN>, <RWIN> };\n";
    text += if has_third { "modifier_map Mod1 { <LALT> };\nmodifier_map Mod5 { <RALT> };\n" } else { "modifier_map Mod1 { <LALT>, <RALT> };\n" };
    text += "};\n};\n";
    Layout { text, has_third }
}

pub const SHIFT: u32 = 1;
pub const CAPITALS: u32 = 2;
pub const CONTROL: u32 = 4;
pub const ALT: u32 = 8;
pub const NUMBERS: u32 = 0x10;
const SUPER: u32 = 0x40;
const THIRD: u32 = 0x80;

/// Which of the keys that change others are among these.
pub fn held(keys: &[u32], has_third: bool) -> u32 {
    keys.iter().fold(0, |all, key| all | match key { 42 | 54 => SHIFT, 29 | 97 => CONTROL, 56 => ALT, 100 => if has_third { THIRD } else { ALT }, 125 | 126 => SUPER, _ => 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_the_numbers_of_linux() {
        // Escape, A, the arrow up, the one on the number block, enter on it, both controls, and the two that share a number.
        let all = [(1, false, 1), (0x1e, false, 30), (0x48, true, 103), (0x48, false, 72), (0x1c, true, 96), (0x1d, false, 29), (0x1d, true, 97), (0x45, true, 69), (0x45, false, 119), (0x53, true, 111)];
        for (scan, extended, wanted) in all { assert_eq!(number(scan, extended), wanted, "{scan:#x}"); }
        let mut names: Vec<&str> = WITH_LETTERS.iter().map(|k| k.2).chain(OTHERS.iter().map(|k| k.1)).collect();
        let mut numbers: Vec<u32> = WITH_LETTERS.iter().map(|k| k.1).chain(OTHERS.iter().map(|k| k.0)).collect();
        names.sort();
        numbers.sort();
        assert!(names.windows(2).all(|n| n[0] != n[1]) && numbers.windows(2).all(|n| n[0] != n[1]));
        assert_eq!(WITH_LETTERS[24], (30, 30, "AC01"));
        assert_eq!(WITH_LETTERS[35], (41, 41, "TLDE"));
        assert_eq!(WITH_LETTERS[46..], [(53, 53, "AB10"), (57, 57, "SPCE"), (86, 86, "LSGT"), (0x73, 89, "AB11"), (0x7d, 124, "AE13")]);
    }

    #[test]
    fn the_layout_says_what_keys_write() {
        let layout = describe(unsafe { GetKeyboardLayout(0) }, &['中']);
        assert!(layout.text.contains("key <SPCE>") && layout.text.contains("<AC01> = 38;") && layout.text.contains("0x1004e2d"), "{}", layout.text);
        assert_eq!([symbol('a', false), symbol('é', false), symbol('ж', false), symbol('^', true), symbol('\u{1b}', false)], [0x61, 0xe9, 0x100_0436, 0xfe52, 0]);
    }
}
