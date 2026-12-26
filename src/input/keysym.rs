//! X11 keysym lookup used by browser and agent key injection.

/// Convert X11 keysym to xkb keycode (evdev keycode + 8).
pub fn keysym_to_keycode(keysym: u32) -> Option<u32> {
    match keysym {
        // Letters (a-z / A-Z)
        0x61 | 0x41 => 38,
        0x62 | 0x42 => 56,
        0x63 | 0x43 => 54,
        0x64 | 0x44 => 40,
        0x65 | 0x45 => 26,
        0x66 | 0x46 => 41,
        0x67 | 0x47 => 42,
        0x68 | 0x48 => 43,
        0x69 | 0x49 => 31,
        0x6a | 0x4a => 44,
        0x6b | 0x4b => 45,
        0x6c | 0x4c => 46,
        0x6d | 0x4d => 58,
        0x6e | 0x4e => 57,
        0x6f | 0x4f => 32,
        0x70 | 0x50 => 33,
        0x71 | 0x51 => 24,
        0x72 | 0x52 => 27,
        0x73 | 0x53 => 39,
        0x74 | 0x54 => 28,
        0x75 | 0x55 => 30,
        0x76 | 0x56 => 55,
        0x77 | 0x57 => 25,
        0x78 | 0x58 => 53,
        0x79 | 0x59 => 29,
        0x7a | 0x5a => 52,
        // Digits 0-9 and shifted symbols on same keys
        0x30 | 0x29 => 19,
        0x31 | 0x21 => 10,
        0x32 | 0x40 => 11,
        0x33 | 0x23 => 12,
        0x34 | 0x24 => 13,
        0x35 | 0x25 => 14,
        0x36 | 0x5e => 15,
        0x37 | 0x26 => 16,
        0x38 | 0x2a => 17,
        0x39 | 0x28 => 18,
        // Function keys F1-F12
        0xffbe => 67,
        0xffbf => 68,
        0xffc0 => 69,
        0xffc1 => 70,
        0xffc2 => 71,
        0xffc3 => 72,
        0xffc4 => 73,
        0xffc5 => 74,
        0xffc6 => 75,
        0xffc7 => 76,
        0xffc8 => 95,
        0xffc9 => 96,
        // Modifiers
        0xffe1 => 50,
        0xffe2 => 62, // Shift L/R
        0xffe3 => 37,
        0xffe4 => 105, // Control L/R
        0xffe9 => 64,
        0xffea => 108, // Alt L/R
        0xffeb => 133,
        0xffec => 134, // Super L/R
        0xffe5 => 66,  // Caps_Lock
        // Navigation
        0xff0d => 36,
        0xff1b => 9,
        0xff08 => 22,
        0xff09 => 23,
        0x20 => 65,
        0xffff => 119,
        0xff63 => 118,
        0xff50 => 110,
        0xff57 => 115,
        0xff55 => 112,
        0xff56 => 117,
        // Arrows
        0xff51 => 113,
        0xff52 => 111,
        0xff53 => 114,
        0xff54 => 116,
        // Symbols (key and shifted variant grouped)
        0x2d | 0x5f => 20, // minus / underscore
        0x3d | 0x2b => 21, // equal / plus
        0x5b | 0x7b => 34, // bracketleft / braceleft
        0x5d | 0x7d => 35, // bracketright / braceright
        0x5c | 0x7c => 51, // backslash / bar
        0x3b | 0x3a => 47, // semicolon / colon
        0x27 | 0x22 => 48, // apostrophe / quotedbl
        0x60 | 0x7e => 49, // grave / tilde
        0x2c | 0x3c => 59, // comma / less
        0x2e | 0x3e => 60, // period / greater
        0x2f | 0x3f => 61, // slash / question
        // Misc
        0xff13 => 127,
        0xff14 => 78,
        0xff61 => 107,
        0xff7f => 77,
        _ => {
            log::debug!("Unknown keysym 0x{:x}, no keycode mapping", keysym);
            return None;
        }
    }
    .into()
}
