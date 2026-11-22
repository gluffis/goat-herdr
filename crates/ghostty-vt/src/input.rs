//! Key, mouse, and focus encoders. A direct port of Ghostty's input encoders
//! (key_encode.zig, function_keys.zig, kitty.zig, mouse_encode.zig) so pane
//! input keeps byte-identical behavior without the native library.
#![allow(non_upper_case_globals)]
use crate::ffi::*;
use std::fmt::Write as _;

// Ghostty Mods bit layout.
pub(crate) const M_SHIFT: u16 = 1;
pub(crate) const M_CTRL: u16 = 2;
pub(crate) const M_ALT: u16 = 4;
pub(crate) const M_SUPER: u16 = 8;
const M_CAPS: u16 = 16;
const M_NUM: u16 = 32;
const M_BINDING: u16 = 15;
const M_ALT_SIDE_RIGHT: u16 = 256;

const K_DISAMBIGUATE: u8 = 1;
const K_REPORT_EVENTS: u8 = 2;
const K_REPORT_ALTERNATES: u8 = 4;
const K_REPORT_ALL: u8 = 8;
const K_REPORT_ASSOCIATED: u8 = 16;

#[derive(Clone, Copy, Default)]
pub(crate) struct KeyOpts {
    pub cursor_app: bool,
    pub keypad_app: bool,
    pub backarrow: bool,
    pub ignore_keypad_numlock: bool,
    pub alt_esc_prefix: bool,
    pub mok2: bool,
    pub kitty: u8,
    pub option_as_alt: bool,
}

#[derive(Clone, Default)]
pub(crate) struct KeyEv {
    pub action: GhosttyKeyAction,
    pub key: GhosttyKey,
    pub mods: u16,
    pub consumed: u16,
    pub utf8: Box<str>,
    pub unshifted: u32,
    pub composing: bool,
}

const A_RELEASE: GhosttyKeyAction = GhosttyKeyAction_GHOSTTY_KEY_ACTION_RELEASE;
const A_PRESS: GhosttyKeyAction = GhosttyKeyAction_GHOSTTY_KEY_ACTION_PRESS;
const A_REPEAT: GhosttyKeyAction = GhosttyKeyAction_GHOSTTY_KEY_ACTION_REPEAT;

fn is_control(cp: u32) -> bool {
    cp < 0x20 || cp == 0x7f
}
fn is_control_utf8(s: &str) -> bool {
    s.len() == 1 && is_control(s.as_bytes()[0] as u32)
}

/// Unicode codepoint of a physical key on a US layout (Ghostty `Key.codepoint`).
pub(crate) fn key_codepoint(key: GhosttyKey) -> Option<u32> {
    let k = key;
    Some(match k {
        _ if (GhosttyKey_GHOSTTY_KEY_A..=GhosttyKey_GHOSTTY_KEY_Z).contains(&k) => {
            b'a' as u32 + (k - GhosttyKey_GHOSTTY_KEY_A) as u32
        }
        _ if (GhosttyKey_GHOSTTY_KEY_DIGIT_0..=GhosttyKey_GHOSTTY_KEY_DIGIT_9).contains(&k) => {
            b'0' as u32 + (k - GhosttyKey_GHOSTTY_KEY_DIGIT_0) as u32
        }
        _ if (GhosttyKey_GHOSTTY_KEY_NUMPAD_0..=GhosttyKey_GHOSTTY_KEY_NUMPAD_9).contains(&k) => {
            b'0' as u32 + (k - GhosttyKey_GHOSTTY_KEY_NUMPAD_0) as u32
        }
        GhosttyKey_GHOSTTY_KEY_SEMICOLON => ';' as u32,
        GhosttyKey_GHOSTTY_KEY_SPACE => ' ' as u32,
        GhosttyKey_GHOSTTY_KEY_QUOTE => '\'' as u32,
        GhosttyKey_GHOSTTY_KEY_COMMA => ',' as u32,
        GhosttyKey_GHOSTTY_KEY_BACKQUOTE => '`' as u32,
        GhosttyKey_GHOSTTY_KEY_PERIOD => '.' as u32,
        GhosttyKey_GHOSTTY_KEY_SLASH => '/' as u32,
        GhosttyKey_GHOSTTY_KEY_MINUS => '-' as u32,
        GhosttyKey_GHOSTTY_KEY_EQUAL => '=' as u32,
        GhosttyKey_GHOSTTY_KEY_BRACKET_LEFT => '[' as u32,
        GhosttyKey_GHOSTTY_KEY_BRACKET_RIGHT => ']' as u32,
        GhosttyKey_GHOSTTY_KEY_BACKSLASH => '\\' as u32,
        GhosttyKey_GHOSTTY_KEY_TAB => '\t' as u32,
        GhosttyKey_GHOSTTY_KEY_NUMPAD_DECIMAL => '.' as u32,
        GhosttyKey_GHOSTTY_KEY_NUMPAD_DIVIDE => '/' as u32,
        GhosttyKey_GHOSTTY_KEY_NUMPAD_MULTIPLY => '*' as u32,
        GhosttyKey_GHOSTTY_KEY_NUMPAD_SUBTRACT => '-' as u32,
        GhosttyKey_GHOSTTY_KEY_NUMPAD_ADD => '+' as u32,
        GhosttyKey_GHOSTTY_KEY_NUMPAD_EQUAL => '=' as u32,
        _ => return None,
    })
}

/// Kitty functional key table: (code, final, is_modifier).
fn kitty_entry(key: GhosttyKey) -> Option<(u32, u8, bool)> {
    Some(match key {
        GhosttyKey_GHOSTTY_KEY_ESCAPE => (27, b'u', false),
        GhosttyKey_GHOSTTY_KEY_ENTER => (13, b'u', false),
        GhosttyKey_GHOSTTY_KEY_TAB => (9, b'u', false),
        GhosttyKey_GHOSTTY_KEY_BACKSPACE => (127, b'u', false),
        GhosttyKey_GHOSTTY_KEY_INSERT => (2, b'~', false),
        GhosttyKey_GHOSTTY_KEY_DELETE => (3, b'~', false),
        GhosttyKey_GHOSTTY_KEY_ARROW_LEFT => (1, b'D', false),
        GhosttyKey_GHOSTTY_KEY_ARROW_RIGHT => (1, b'C', false),
        GhosttyKey_GHOSTTY_KEY_ARROW_UP => (1, b'A', false),
        GhosttyKey_GHOSTTY_KEY_ARROW_DOWN => (1, b'B', false),
        GhosttyKey_GHOSTTY_KEY_PAGE_UP => (5, b'~', false),
        GhosttyKey_GHOSTTY_KEY_PAGE_DOWN => (6, b'~', false),
        GhosttyKey_GHOSTTY_KEY_HOME => (1, b'H', false),
        GhosttyKey_GHOSTTY_KEY_END => (1, b'F', false),
        GhosttyKey_GHOSTTY_KEY_CAPS_LOCK => (57358, b'u', true),
        GhosttyKey_GHOSTTY_KEY_SCROLL_LOCK => (57359, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUM_LOCK => (57360, b'u', true),
        GhosttyKey_GHOSTTY_KEY_PRINT_SCREEN => (57361, b'u', false),
        GhosttyKey_GHOSTTY_KEY_PAUSE => (57362, b'u', false),
        GhosttyKey_GHOSTTY_KEY_F1 => (1, b'P', false),
        GhosttyKey_GHOSTTY_KEY_F2 => (1, b'Q', false),
        GhosttyKey_GHOSTTY_KEY_F3 => (13, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F4 => (1, b'S', false),
        GhosttyKey_GHOSTTY_KEY_F5 => (15, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F6 => (17, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F7 => (18, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F8 => (19, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F9 => (20, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F10 => (21, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F11 => (23, b'~', false),
        GhosttyKey_GHOSTTY_KEY_F12 => (24, b'~', false),
        k if (GhosttyKey_GHOSTTY_KEY_F13..=GhosttyKey_GHOSTTY_KEY_F25).contains(&k) => {
            (57376 + (k - GhosttyKey_GHOSTTY_KEY_F13) as u32, b'u', false)
        }
        k if (GhosttyKey_GHOSTTY_KEY_NUMPAD_0..=GhosttyKey_GHOSTTY_KEY_NUMPAD_9).contains(&k) => (
            57399 + (k - GhosttyKey_GHOSTTY_KEY_NUMPAD_0) as u32,
            b'u',
            false,
        ),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_DECIMAL => (57409, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_DIVIDE => (57410, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_MULTIPLY => (57411, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_SUBTRACT => (57412, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_ADD => (57413, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_ENTER => (57414, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_EQUAL => (57415, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_SEPARATOR => (57416, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_LEFT => (57417, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_RIGHT => (57418, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_UP => (57419, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_DOWN => (57420, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_PAGE_UP => (57421, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_PAGE_DOWN => (57422, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_HOME => (57423, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_END => (57424, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_INSERT => (57425, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_DELETE => (57426, b'u', false),
        GhosttyKey_GHOSTTY_KEY_NUMPAD_BEGIN => (57427, b'u', false),
        GhosttyKey_GHOSTTY_KEY_SHIFT_LEFT => (57441, b'u', true),
        GhosttyKey_GHOSTTY_KEY_SHIFT_RIGHT => (57447, b'u', true),
        GhosttyKey_GHOSTTY_KEY_CONTROL_LEFT => (57442, b'u', true),
        GhosttyKey_GHOSTTY_KEY_CONTROL_RIGHT => (57448, b'u', true),
        GhosttyKey_GHOSTTY_KEY_META_LEFT => (57444, b'u', true),
        GhosttyKey_GHOSTTY_KEY_META_RIGHT => (57450, b'u', true),
        GhosttyKey_GHOSTTY_KEY_ALT_LEFT => (57443, b'u', true),
        GhosttyKey_GHOSTTY_KEY_ALT_RIGHT => (57449, b'u', true),
        _ => return None,
    })
}

/// xterm modifier parameter (1 + shift/alt/ctrl/super weights) for Ghostty binding mods.
fn xterm_code(m: u16) -> u32 {
    1 + (m & M_SHIFT != 0) as u32
        + 2 * (m & M_ALT != 0) as u32
        + 4 * (m & M_CTRL != 0) as u32
        + 8 * (m & M_SUPER != 0) as u32
}

fn ss(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

/// Ghostty `pcStyleFunctionKey`.
fn pc_style(key: GhosttyKey, mods: u16, o: &KeyOpts) -> Option<Vec<u8>> {
    let m = mods & M_BINDING;
    let code = xterm_code(m);
    let keypad_app = !o.ignore_keypad_numlock && o.keypad_app;
    let pc = |prefix: &str, fin: &str| -> Vec<u8> { format!("{prefix}{code}{fin}").into_bytes() };
    // pcStyle(fmt) ++ cursorKey(normal, app)
    let cursor = |fin: char| -> Vec<u8> {
        if m != 0 {
            format!("\x1b[1;{code}{fin}").into_bytes()
        } else if o.cursor_app {
            format!("\x1bO{fin}").into_bytes()
        } else {
            format!("\x1b[{fin}").into_bytes()
        }
    };
    let tilde = |n: u32| -> Vec<u8> {
        if m != 0 {
            format!("\x1b[{n};{code}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let fss3 = |fin: char| -> Vec<u8> {
        if m != 0 {
            format!("\x1b[1;{code}{fin}").into_bytes()
        } else {
            format!("\x1bO{fin}").into_bytes()
        }
    };
    let kp = |suffix: char, normal: &str| -> Vec<u8> {
        if keypad_app {
            if m == 0 {
                format!("\x1bO{suffix}").into_bytes()
            } else {
                format!("\x1bO{code}{suffix}").into_bytes()
            }
        } else {
            ss(normal)
        }
    };
    let _ = pc;
    use crate::ffi as f;
    Some(match key {
        f::GhosttyKey_GHOSTTY_KEY_ARROW_UP | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_UP => cursor('A'),
        f::GhosttyKey_GHOSTTY_KEY_ARROW_DOWN | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_DOWN => cursor('B'),
        f::GhosttyKey_GHOSTTY_KEY_ARROW_RIGHT | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_RIGHT => {
            cursor('C')
        }
        f::GhosttyKey_GHOSTTY_KEY_ARROW_LEFT | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_LEFT => cursor('D'),
        f::GhosttyKey_GHOSTTY_KEY_NUMPAD_BEGIN => cursor('E'),
        f::GhosttyKey_GHOSTTY_KEY_HOME | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_HOME => cursor('H'),
        f::GhosttyKey_GHOSTTY_KEY_END | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_END => cursor('F'),
        f::GhosttyKey_GHOSTTY_KEY_INSERT | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_INSERT => tilde(2),
        f::GhosttyKey_GHOSTTY_KEY_DELETE | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_DELETE => tilde(3),
        f::GhosttyKey_GHOSTTY_KEY_PAGE_UP | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_PAGE_UP => tilde(5),
        f::GhosttyKey_GHOSTTY_KEY_PAGE_DOWN | f::GhosttyKey_GHOSTTY_KEY_NUMPAD_PAGE_DOWN => {
            tilde(6)
        }
        f::GhosttyKey_GHOSTTY_KEY_HELP => tilde(28),
        f::GhosttyKey_GHOSTTY_KEY_CONTEXT_MENU => tilde(29),
        f::GhosttyKey_GHOSTTY_KEY_F1 => fss3('P'),
        f::GhosttyKey_GHOSTTY_KEY_F2 => fss3('Q'),
        f::GhosttyKey_GHOSTTY_KEY_F3 => {
            if m != 0 {
                format!("\x1b[13;{code}~").into_bytes()
            } else {
                ss("\x1bOR")
            }
        }
        f::GhosttyKey_GHOSTTY_KEY_F4 => fss3('S'),
        f::GhosttyKey_GHOSTTY_KEY_F5 => tilde(15),
        f::GhosttyKey_GHOSTTY_KEY_F6 => tilde(17),
        f::GhosttyKey_GHOSTTY_KEY_F7 => tilde(18),
        f::GhosttyKey_GHOSTTY_KEY_F8 => tilde(19),
        f::GhosttyKey_GHOSTTY_KEY_F9 => tilde(20),
        f::GhosttyKey_GHOSTTY_KEY_F10 => tilde(21),
        f::GhosttyKey_GHOSTTY_KEY_F11 => tilde(23),
        f::GhosttyKey_GHOSTTY_KEY_F12 => tilde(24),
        k if (f::GhosttyKey_GHOSTTY_KEY_F13..=f::GhosttyKey_GHOSTTY_KEY_F25).contains(&k) => {
            const N: [u32; 13] = [25, 26, 28, 29, 31, 32, 33, 34, 42, 43, 44, 45, 46];
            tilde(N[(k - f::GhosttyKey_GHOSTTY_KEY_F13) as usize])
        }
        k if (f::GhosttyKey_GHOSTTY_KEY_NUMPAD_0..=f::GhosttyKey_GHOSTTY_KEY_NUMPAD_9)
            .contains(&k) =>
        {
            let i = (k - f::GhosttyKey_GHOSTTY_KEY_NUMPAD_0) as u8;
            let normal = [(b'0' + i)];
            kp(
                (b'p' + i) as char,
                std::str::from_utf8(&normal).unwrap_or("0"),
            )
        }
        f::GhosttyKey_GHOSTTY_KEY_NUMPAD_DECIMAL => kp('n', "."),
        f::GhosttyKey_GHOSTTY_KEY_NUMPAD_DIVIDE => kp('o', "/"),
        f::GhosttyKey_GHOSTTY_KEY_NUMPAD_MULTIPLY => kp('j', "*"),
        f::GhosttyKey_GHOSTTY_KEY_NUMPAD_SUBTRACT => kp('m', "-"),
        f::GhosttyKey_GHOSTTY_KEY_NUMPAD_ADD => kp('k', "+"),
        f::GhosttyKey_GHOSTTY_KEY_NUMPAD_ENTER => kp('M', "\r"),
        f::GhosttyKey_GHOSTTY_KEY_BACKSPACE => {
            if !o.mok2 {
                let s = match m {
                    M_SHIFT => Some("\x7f"),
                    x if x == M_ALT || x == M_ALT | M_SHIFT => Some("\x1b\x7f"),
                    x if x == M_CTRL | M_SHIFT => Some("\x08"),
                    x if x == M_ALT | M_CTRL => Some("\x1b\x08"),
                    x if x == M_SUPER || x == M_SUPER | M_SHIFT => Some("\x7f"),
                    x if x == M_ALT | M_SUPER || x == M_ALT | M_SUPER | M_SHIFT => Some("\x1b\x7f"),
                    x if x == M_SUPER | M_CTRL || x == M_SUPER | M_CTRL | M_SHIFT => Some("\x08"),
                    x if x == M_ALT | M_SUPER | M_CTRL
                        || x == M_ALT | M_SUPER | M_CTRL | M_SHIFT =>
                    {
                        Some("\x1b\x08")
                    }
                    _ => None,
                };
                if let Some(s) = s {
                    return Some(ss(s));
                }
            } else if m != 0 && m != M_CTRL {
                return Some(format!("\x1b[27;{code};127~").into_bytes());
            }
            if m == M_CTRL {
                return Some(ss(if o.backarrow { "\x7f" } else { "\x08" }));
            }
            ss(if o.backarrow { "\x08" } else { "\x7f" })
        }
        f::GhosttyKey_GHOSTTY_KEY_TAB => match m {
            0 => ss("\t"),
            M_SHIFT if !o.mok2 => ss("\x1b[Z"),
            M_ALT if !o.mok2 => ss("\x1b\t"),
            _ => format!("\x1b[27;{code};9~").into_bytes(),
        },
        f::GhosttyKey_GHOSTTY_KEY_ENTER => match m {
            0 => ss("\r"),
            M_ALT if !o.mok2 => ss("\x1b\r"),
            _ => format!("\x1b[27;{code};13~").into_bytes(),
        },
        f::GhosttyKey_GHOSTTY_KEY_ESCAPE => match m {
            0 => ss("\x1b"),
            M_ALT if !o.mok2 => ss("\x1b\x1b"),
            _ => format!("\x1b[27;{code};27~").into_bytes(),
        },
        _ => return None,
    })
}

fn ctrl_seq(key: GhosttyKey, utf8: &str, unshifted: u32, mods: u16) -> Option<u8> {
    if mods & M_CTRL == 0 {
        return None;
    }
    let mut unset = mods & M_BINDING & !M_ALT;
    let mut ch: u8 = if utf8.len() == 1 {
        utf8.as_bytes()[0]
    } else if let Some(cp) = key_codepoint(key).filter(|cp| *cp <= 0xff) {
        if unset != M_CTRL {
            return None;
        }
        cp as u8
    } else {
        return None;
    };
    if unset & M_SHIFT != 0 && !ch.is_ascii_uppercase() && ch != b'@' {
        unset &= !M_SHIFT;
    }
    if ch.is_ascii_uppercase() && unshifted > 0 && unshifted <= 0xff {
        ch = unshifted as u8;
    }
    if unset != M_CTRL {
        return None;
    }
    Some(match ch {
        b' ' => 0,
        b'/' => 31,
        b'0' => 48,
        b'1' => 49,
        b'2' => 0,
        b'3' => 27,
        b'4' => 28,
        b'5' => 29,
        b'6' => 30,
        b'7' => 31,
        b'8' => 127,
        b'9' => 57,
        b'?' => 127,
        b'@' => 0,
        b'\\' => 28,
        b']' => 29,
        b'^' => 30,
        b'_' => 31,
        b'a'..=b'h' | b'j' | b'k' | b'l' | b'n'..=b'z' => ch - b'a' + 1,
        b'~' => 30,
        _ => return None,
    })
}

const MACOS: bool = cfg!(target_os = "macos");

fn legacy_alt_prefix(out: &mut Vec<u8>, ev: &KeyEv, binding: u16, o: &KeyOpts) -> bool {
    if binding & M_ALT == 0 || !o.alt_esc_prefix {
        return false;
    }
    if MACOS && !o.option_as_alt {
        return false;
    }
    let utf8 = ev.utf8.as_bytes();
    if utf8.len() == 1 {
        out.push(0x1b);
        out.extend_from_slice(utf8);
        return true;
    }
    let mut buf = [0u8; 4];
    let value: &[u8] = if MACOS && ev.unshifted > 0 {
        match char::from_u32(ev.unshifted) {
            Some(c) => c.encode_utf8(&mut buf).as_bytes(),
            None => return false,
        }
    } else if !utf8.is_empty() {
        utf8
    } else if ev.unshifted > 0 {
        match char::from_u32(ev.unshifted) {
            Some(c) => c.encode_utf8(&mut buf).as_bytes(),
            None => return false,
        }
    } else {
        return false;
    };
    out.push(0x1b);
    out.extend_from_slice(value);
    true
}

fn effective_mods(ev: &KeyEv) -> u16 {
    if ev.utf8.is_empty() {
        ev.mods
    } else {
        ev.mods & !ev.consumed
    }
}

fn single_cp(s: &str) -> Option<u32> {
    let mut it = s.chars();
    match (it.next(), it.next()) {
        (Some(c), None) => Some(c as u32),
        _ => None,
    }
}

fn legacy(out: &mut Vec<u8>, ev: &KeyEv, o: &KeyOpts) {
    let all = ev.mods;
    let binding = effective_mods(ev) & M_BINDING;
    if ev.action != A_PRESS && ev.action != A_REPEAT {
        return;
    }
    if ev.composing {
        return;
    }
    if let Some(seq) = pc_style(ev.key, all, o) {
        let mut skip = false;
        if !ev.utf8.is_empty()
            && matches!(
                ev.key,
                GhosttyKey_GHOSTTY_KEY_BACKSPACE
                    | GhosttyKey_GHOSTTY_KEY_ENTER
                    | GhosttyKey_GHOSTTY_KEY_ESCAPE
            )
            && !is_control_utf8(&ev.utf8)
        {
            if ev.key == GhosttyKey_GHOSTTY_KEY_BACKSPACE {
                return;
            }
            skip = true;
        }
        if !skip {
            out.extend_from_slice(&seq);
            return;
        }
    }
    let utf8 = &*ev.utf8;
    if o.mok2 {
        if let Some(cp) = single_cp(utf8) {
            let mut m = all & M_BINDING;
            if MACOS && !o.option_as_alt {
                m &= !M_ALT;
            }
            let should = (0x40..=0x7f).contains(&cp) || (m & !M_SHIFT) != 0 || cp == ' ' as u32;
            if should && m != 0 {
                let _ = write!(Str(out), "\x1b[27;{};{}~", xterm_code(m), cp);
                return;
            }
        }
    }
    if let Some(c) = ctrl_seq(ev.key, utf8, ev.unshifted, all) {
        if binding & M_ALT != 0 {
            out.push(0x1b);
        }
        out.push(c);
        return;
    }
    if utf8.is_empty() {
        legacy_alt_prefix(out, ev, binding, o);
        return;
    }
    if ev.mods & M_CTRL != 0 {
        if let Some(mut ch) = single_cp(utf8) {
            let mut shift = ev.mods & M_SHIFT != 0;
            let alt = ev.mods & M_ALT != 0;
            if (b'A' as u32..=b'Z' as u32).contains(&ch) && shift {
                ch = ch - b'A' as u32 + b'a' as u32;
            }
            if ev.unshifted != ch {
                shift = false;
            }
            let v = 1 + shift as u32 + 2 * alt as u32 + 4;
            let _ = write!(Str(out), "\x1b[{ch};{v}u");
            return;
        }
    }
    if legacy_alt_prefix(out, ev, binding, o) {
        return;
    }
    if MACOS && all & M_SUPER != 0 {
        return;
    }
    out.extend_from_slice(utf8.as_bytes());
}

fn kitty(out: &mut Vec<u8>, ev: &KeyEv, o: &KeyOpts) {
    let f = o.kitty;
    if ev.action == A_RELEASE {
        if f & K_REPORT_EVENTS == 0 {
            return;
        }
        if f & K_REPORT_ALL == 0
            && matches!(
                ev.key,
                GhosttyKey_GHOSTTY_KEY_ENTER
                    | GhosttyKey_GHOSTTY_KEY_BACKSPACE
                    | GhosttyKey_GHOSTTY_KEY_TAB
            )
        {
            return;
        }
    }
    let all = ev.mods;
    let binding = effective_mods(ev) & M_BINDING;
    let entry =
        kitty_entry(ev.key).or_else(|| (ev.unshifted > 0).then_some((ev.unshifted, b'u', false)));
    // preprocessing
    'pre: {
        if ev.composing {
            if let Some(e) = entry {
                if e.2 {
                    break 'pre;
                }
            }
            return;
        }
        if !ev.utf8.is_empty()
            && matches!(
                ev.key,
                GhosttyKey_GHOSTTY_KEY_ENTER | GhosttyKey_GHOSTTY_KEY_BACKSPACE
            )
            && !is_control_utf8(&ev.utf8)
        {
            if ev.key == GhosttyKey_GHOSTTY_KEY_BACKSPACE {
                return;
            }
            out.extend_from_slice(ev.utf8.as_bytes());
            return;
        }
        if f & K_REPORT_ALL == 0 {
            if binding == 0 {
                match ev.key {
                    GhosttyKey_GHOSTTY_KEY_ENTER => return out.push(b'\r'),
                    GhosttyKey_GHOSTTY_KEY_TAB => return out.push(b'\t'),
                    GhosttyKey_GHOSTTY_KEY_BACKSPACE => return out.push(0x7f),
                    _ => {}
                }
            }
            if !ev.utf8.is_empty()
                && binding == 0
                && ev.action != A_RELEASE
                && !ev.utf8.chars().any(|c| is_control(c as u32))
            {
                out.extend_from_slice(ev.utf8.as_bytes());
                return;
            }
        }
    }
    let Some((code, fin, modifier)) = entry else {
        if ev.action == A_RELEASE || ev.utf8.is_empty() {
            return;
        }
        out.extend_from_slice(ev.utf8.as_bytes());
        return;
    };
    if modifier && f & K_REPORT_ALL == 0 {
        return;
    }
    // Kitty mods: shift 1 alt 2 ctrl 4 super 8 hyper 16 meta 32 caps 64 num 128
    let km: u32 = (all & M_SHIFT != 0) as u32
        | ((all & M_ALT != 0) as u32) << 1
        | ((all & M_CTRL != 0) as u32) << 2
        | ((all & M_SUPER != 0) as u32) << 3
        | ((all & M_CAPS != 0) as u32) << 6
        | ((all & M_NUM != 0) as u32) << 7;
    let event: u8 = if f & K_REPORT_EVENTS != 0 {
        match ev.action {
            A_PRESS => 1,
            A_RELEASE => 3,
            _ => 2,
        }
    } else {
        0
    };
    let mut alts: [Option<u32>; 2] = [None, None];
    if f & K_REPORT_ALTERNATES != 0 && !is_control(code) {
        let mut it = ev.utf8.chars();
        if let Some(c1) = it.next() {
            let c1 = c1 as u32;
            if c1 != code && km & 1 != 0 {
                alts[0] = Some(c1);
            }
            let has2 = it.next().is_some();
            if let Some(base) = key_codepoint(ev.key) {
                if base != code && c1 != base && !has2 {
                    alts[1] = Some(base);
                }
            }
        } else if let Some(base) = key_codepoint(ev.key) {
            if base != code {
                alts[1] = Some(base);
            }
        }
    }
    let mut text: &str = "";
    if f & K_REPORT_ASSOCIATED != 0 && event != 3 {
        let alt_prevents = if MACOS { o.option_as_alt } else { true };
        let prevents = (km & 2 != 0 && alt_prevents) || km & (4 | 8 | 16 | 32) != 0;
        if !prevents {
            text = &ev.utf8;
        }
    }
    let mods = km + 1;
    let w = &mut Str(out);
    if fin == b'u' || fin == b'~' {
        let _ = write!(w, "\x1b[{code}");
        if let Some(s) = alts[0] {
            let _ = write!(w, ":{s}");
        }
        if let Some(b) = alts[1] {
            if alts[0].is_none() {
                let _ = write!(w, "::{b}");
            } else {
                let _ = write!(w, ":{b}");
            }
        }
        let mut emit_prior = false;
        if event != 0 && event != 1 {
            let _ = write!(w, ";{mods}:{event}");
            emit_prior = true;
        } else if mods > 1 {
            let _ = write!(w, ";{mods}");
            emit_prior = true;
        }
        let mut count = 0;
        for c in text.chars() {
            let cp = c as u32;
            if is_control(cp) {
                continue;
            }
            if count == 0 {
                if !emit_prior {
                    w.0.push(b';');
                }
                w.0.push(b';');
            } else {
                w.0.push(b':');
            }
            let _ = write!(w, "{cp}");
            count += 1;
        }
        w.0.push(fin);
    } else if event != 0 {
        let _ = write!(w, "\x1b[1;{mods}:{event}{}", fin as char);
    } else if mods > 1 {
        let _ = write!(w, "\x1b[1;{mods}{}", fin as char);
    } else {
        let _ = write!(w, "\x1b[{}", fin as char);
    }
}

pub(crate) fn encode_key(ev: &KeyEv, o: &KeyOpts) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    if o.kitty != 0 {
        kitty(&mut out, ev, o);
    } else {
        legacy(&mut out, ev, o);
    }
    out
}

/// fmt::Write adapter over a byte vector.
pub(crate) struct Str<'a>(pub &'a mut Vec<u8>);
impl std::fmt::Write for Str<'_> {
    #[inline]
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

// ---------------------------------------------------------------- mouse

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum MouseEventMode {
    #[default]
    None,
    X10,
    Normal,
    Button,
    Any,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum MouseFormat {
    #[default]
    X10,
    Utf8,
    Sgr,
    Urxvt,
    SgrPixels,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct MouseOpts {
    pub event: MouseEventMode,
    pub format: MouseFormat,
    pub screen_w: u32,
    pub screen_h: u32,
    pub cell_w: u32,
    pub cell_h: u32,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct MouseEv {
    pub action: GhosttyMouseAction,
    pub button: Option<GhosttyMouseButton>,
    pub mods: u16,
    pub x: f32,
    pub y: f32,
}

const MA_PRESS: GhosttyMouseAction = GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_PRESS;
const MA_RELEASE: GhosttyMouseAction = GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_RELEASE;
const MA_MOTION: GhosttyMouseAction = GhosttyMouseAction_GHOSTTY_MOUSE_ACTION_MOTION;

pub(crate) fn mouse_format_from_raw(v: GhosttyMouseFormat) -> MouseFormat {
    match v {
        GhosttyMouseFormat_GHOSTTY_MOUSE_FORMAT_UTF8 => MouseFormat::Utf8,
        GhosttyMouseFormat_GHOSTTY_MOUSE_FORMAT_SGR => MouseFormat::Sgr,
        GhosttyMouseFormat_GHOSTTY_MOUSE_FORMAT_URXVT => MouseFormat::Urxvt,
        GhosttyMouseFormat_GHOSTTY_MOUSE_FORMAT_SGR_PIXELS => MouseFormat::SgrPixels,
        _ => MouseFormat::X10,
    }
}

pub(crate) fn encode_mouse(ev: &MouseEv, o: &MouseOpts) -> Vec<u8> {
    let mut out = Vec::new();
    let is_btn = |b: GhosttyMouseButton| ev.button == Some(b);
    let report = match o.event {
        MouseEventMode::None => false,
        MouseEventMode::X10 => {
            ev.action == MA_PRESS
                && (is_btn(GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT)
                    || is_btn(GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_MIDDLE)
                    || is_btn(GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_RIGHT))
        }
        MouseEventMode::Normal => ev.action != MA_MOTION,
        MouseEventMode::Button => ev.button.is_some(),
        MouseEventMode::Any => true,
    };
    if !report {
        return out;
    }
    let (sw, sh) = (o.screen_w as f32, o.screen_h as f32);
    if ev.action != MA_RELEASE && (ev.x < 0.0 || ev.y < 0.0 || ev.x > sw || ev.y > sh) {
        // Motion modes report out-of-viewport events only while a button is held,
        // which this encoder never tracks.
        return out;
    }
    let cw = o.cell_w.max(1);
    let ch = o.cell_h.max(1);
    let cols = (o.screen_w / cw).max(1);
    let rows = (o.screen_h / ch).max(1);
    let cx = ((ev.x.max(0.0) as f64 / cw as f64) as u32).min(cols - 1);
    let cy = ((ev.y.max(0.0) as f64 / ch as f64) as u32).min(rows - 1);
    let mut code: u32 = match ev.button {
        None => 3,
        Some(_)
            if ev.action == MA_RELEASE
                && !matches!(o.format, MouseFormat::Sgr | MouseFormat::SgrPixels) =>
        {
            3
        }
        Some(b) => match b {
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_LEFT => 0,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_MIDDLE => 1,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_RIGHT => 2,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FOUR => 64,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_FIVE => 65,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_SIX => 66,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_SEVEN => 67,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_EIGHT => 128,
            GhosttyMouseButton_GHOSTTY_MOUSE_BUTTON_NINE => 129,
            _ => return out,
        },
    };
    if o.event != MouseEventMode::X10 {
        if ev.mods & M_SHIFT != 0 {
            code += 4;
        }
        if ev.mods & M_ALT != 0 {
            code += 8;
        }
        if ev.mods & M_CTRL != 0 {
            code += 16;
        }
    }
    if ev.action == MA_MOTION {
        code += 32;
    }
    let fin = if ev.action == MA_RELEASE { 'm' } else { 'M' };
    let w = &mut Str(&mut out);
    match o.format {
        MouseFormat::X10 => {
            if cx > 222 || cy > 222 {
                return out;
            }
            w.0.extend_from_slice(b"\x1b[M");
            w.0.push((32 + code) as u8);
            w.0.push((32 + cx + 1) as u8);
            w.0.push((32 + cy + 1) as u8);
        }
        MouseFormat::Utf8 => {
            w.0.extend_from_slice(b"\x1b[M");
            w.0.push((32 + code) as u8);
            let mut b = [0u8; 4];
            for v in [cx + 33, cy + 33] {
                if let Some(c) = char::from_u32(v) {
                    w.0.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                }
            }
        }
        MouseFormat::Sgr => {
            let _ = write!(w, "\x1b[<{code};{};{}{fin}", cx + 1, cy + 1);
        }
        MouseFormat::Urxvt => {
            let _ = write!(w, "\x1b[{};{};{}M", 32 + code, cx + 1, cy + 1);
        }
        MouseFormat::SgrPixels => {
            let px = ev.x.round() as i32;
            let py = ev.y.round() as i32;
            let _ = write!(w, "\x1b[<{code};{px};{py}{fin}");
        }
    }
    out
}

#[allow(dead_code)]
fn _unused() -> (u16, u16) {
    (M_ALT_SIDE_RIGHT, M_CAPS)
}
