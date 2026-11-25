//! Pure-Rust terminal engine: VT parser, grid, scrollback, modes.
//! Tuned for throughput and memory: 8-byte cells, interned styles and
//! hyperlinks, trimmed scrollback rows, per-row version stamps for cheap
//! render diffing. Readability is secondary.
#![allow(
    clippy::too_many_arguments,
    clippy::collapsible_if,
    clippy::collapsible_else_if
)]

use crate::input::{MouseEventMode, MouseFormat};
use crate::kitty;
use kitty_exec::{ScrollOp, KITTY_APC_MAX_DEFAULT};
use std::collections::{HashMap, VecDeque};
use unicode_segmentation::GraphemeCursor;
use unicode_width::UnicodeWidthChar;

mod kitty_exec;

pub(crate) const W_NARROW: u8 = 0;
pub(crate) const W_WIDE: u8 = 1;
pub(crate) const W_TAIL: u8 = 2;
pub(crate) const W_HEAD: u8 = 3;
const CPM: u32 = 0x1F_FFFF;
const GR_BIT: u32 = 1 << 23;
/// A styled cell without text that Ghostty stores as codepoint content (a
/// narrowed spacer or split wide char), so it is empty even when its style
/// only sets a background; BCE fills are not.
const PEN_BLANK: u32 = 1 << 24;
/// Character protection (DECSCA or ISO SPA): selective erases skip the cell.
const PROT: u32 = 1 << 25;

/// Which protection was set most recently on a screen (Ghostty never resets
/// it to off, so ECH knows whether ISO protection applies).
pub(crate) const PROT_OFF: u8 = 0;
pub(crate) const PROT_ISO: u8 = 1;
pub(crate) const PROT_DEC: u8 = 2;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Cell {
    pub c: u32,
    pub s: u16,
    pub l: u16,
}
pub(crate) const BLANK: Cell = Cell { c: 0, s: 0, l: 0 };

impl Cell {
    #[inline(always)]
    pub fn cp(self) -> u32 {
        self.c & CPM
    }
    #[inline(always)]
    pub fn wide(self) -> u8 {
        ((self.c >> 21) & 3) as u8
    }
    #[inline(always)]
    pub fn has_gr(self) -> bool {
        self.c & GR_BIT != 0
    }
    #[inline(always)]
    fn protected(self) -> bool {
        self.c & PROT != 0
    }
    #[inline(always)]
    pub fn mk(cp: u32, wide: u8, s: u16, l: u16) -> Cell {
        Cell {
            c: cp | ((wide as u32) << 21),
            s,
            l,
        }
    }
    #[inline(always)]
    fn set_wide(&mut self, w: u8) {
        self.c = (self.c & !(3 << 21)) | ((w as u32) << 21);
    }
    /// Whether this blank is a styled cell without text (PEN_BLANK) rather
    /// than a background fill.
    #[inline]
    pub(crate) fn pen_blank(self) -> bool {
        self.c & PEN_BLANK != 0
    }
    /// Turn a spacer or cleared wide char into a narrow empty cell that keeps
    /// its style.
    fn set_narrow_blank(&mut self) {
        self.set_wide(W_NARROW);
        if self.cp() == 0 && self.s != 0 {
            self.c |= PEN_BLANK;
        }
    }
}

pub(crate) const RF_WRAP: u8 = 1;
pub(crate) const RF_CONT: u8 = 2;
pub(crate) const RF_PROMPT: u8 = 4;
/// Ghostty's prompt_continuation row mark.
pub(crate) const RF_PROMPT_CONT: u8 = 8;
/// Any semantic prompt mark (Ghostty's semantic_prompt != .none).
const RF_PROMPT_ANY: u8 = RF_PROMPT | RF_PROMPT_CONT;

/// The cursor's semantic content (OSC 133), as Ghostty tracks it.
const SEM_OUTPUT: u8 = 0;
const SEM_PROMPT: u8 = 1;
const SEM_INPUT: u8 = 2;

/// Whether the shell redraws its prompt after a resize (OSC 133 `redraw`).
const REDRAW_NONE: u8 = 0;
const REDRAW_ALL: u8 = 1;
const REDRAW_LAST: u8 = 2;

type Graphemes = Vec<(u16, Box<[u32]>)>;

#[derive(Clone, Default)]
pub(crate) struct Row {
    pub cells: Vec<Cell>,
    pub ver: u64,
    pub flags: u8,
    pub gr: Option<Box<Graphemes>>,
}

impl Row {
    fn new(cols: usize, fill: Cell, ver: u64) -> Row {
        Row {
            cells: vec![fill; cols],
            ver,
            flags: 0,
            gr: None,
        }
    }
    #[inline(always)]
    pub fn cell(&self, x: usize) -> Cell {
        match self.cells.get(x) {
            Some(c) => *c,
            None => BLANK,
        }
    }
    #[inline]
    pub fn wrap(&self) -> bool {
        self.flags & RF_WRAP != 0
    }
    #[inline]
    pub fn cont(&self) -> bool {
        self.flags & RF_CONT != 0
    }
    pub fn extra(&self, x: usize) -> &[u32] {
        if let Some(g) = &self.gr {
            for (gx, cps) in g.iter() {
                if *gx as usize == x {
                    return cps;
                }
            }
        }
        &[]
    }
    fn clear_gr(&mut self, x: usize) {
        if let Some(g) = &mut self.gr {
            g.retain(|(gx, _)| *gx as usize != x);
            if g.is_empty() {
                self.gr = None;
            }
        }
    }
    fn clear_gr_range(&mut self, a: usize, b: usize) {
        if let Some(g) = &mut self.gr {
            g.retain(|(gx, _)| (*gx as usize) < a || (*gx as usize) >= b);
            if g.is_empty() {
                self.gr = None;
            }
        }
    }
    fn push_gr(&mut self, x: usize, cp: u32) {
        let g = self.gr.get_or_insert_with(Default::default);
        for (gx, cps) in g.iter_mut() {
            if *gx as usize == x {
                if cps.len() >= 1024 {
                    return;
                }
                let mut v = std::mem::take(cps).into_vec();
                v.push(cp);
                *cps = v.into_boxed_slice();
                return;
            }
        }
        g.push((x as u16, vec![cp].into_boxed_slice()));
        if let Some(c) = self.cells.get_mut(x) {
            c.c |= GR_BIT;
        }
    }
    fn set_gr(&mut self, x: usize, cps: &[u32]) {
        self.clear_gr(x);
        if cps.is_empty() {
            if let Some(c) = self.cells.get_mut(x) {
                c.c &= !GR_BIT;
            }
            return;
        }
        self.gr
            .get_or_insert_with(Default::default)
            .push((x as u16, cps.into()));
        if let Some(c) = self.cells.get_mut(x) {
            c.c |= GR_BIT;
        }
    }
    fn fit(&mut self, cols: usize) {
        if self.cells.len() < cols {
            self.cells.resize(cols, BLANK);
        }
    }
    /// Shrink to content: scrollback rows only keep cells up to the last non-default one.
    fn trim(&mut self) {
        let mut n = self.cells.len();
        while n > 0 && self.cells[n - 1] == BLANK {
            n -= 1;
        }
        self.cells.truncate(n);
        self.cells.shrink_to_fit();
    }
    pub fn bytes(&self) -> usize {
        64 + self.cells.capacity() * 8
            + self
                .gr
                .as_ref()
                .map_or(0, |g| g.iter().map(|(_, c)| 24 + c.len() * 4).sum())
    }
    pub fn has_text(&self) -> bool {
        self.cells.iter().any(|c| c.cp() != 0)
    }
}

// ------------------------------------------------------------ styles

pub(crate) const C_NONE: u32 = 0;
pub(crate) const C_PAL: u32 = 1 << 24;
pub(crate) const C_RGB: u32 = 2 << 24;

pub(crate) const SF_BOLD: u16 = 1;
pub(crate) const SF_ITALIC: u16 = 2;
pub(crate) const SF_FAINT: u16 = 4;
pub(crate) const SF_BLINK: u16 = 8;
pub(crate) const SF_INVERSE: u16 = 16;
pub(crate) const SF_INVISIBLE: u16 = 32;
pub(crate) const SF_STRIKE: u16 = 64;
pub(crate) const SF_OVERLINE: u16 = 128;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Style {
    pub fg: u32,
    pub bg: u32,
    pub ul: u32,
    pub flags: u16,
    pub uline: u8,
}
impl Style {
    #[inline]
    pub fn is_default(&self) -> bool {
        *self == Style::default()
    }
    /// A style that only sets a background (what a BCE fill carries).
    #[inline]
    pub fn bg_only(&self) -> bool {
        self.bg != C_NONE
            && *self
                == Style {
                    bg: self.bg,
                    ..Default::default()
                }
    }
}

pub(crate) struct Interner<T: Eq + std::hash::Hash + Clone + Default> {
    pub items: Vec<T>,
    map: HashMap<T, u16>,
}
impl<T: Eq + std::hash::Hash + Clone + Default> Interner<T> {
    fn new() -> Self {
        Interner {
            items: vec![T::default()],
            map: HashMap::new(),
        }
    }
    fn get(&mut self, v: &T) -> Option<u16> {
        if let Some(&i) = self.map.get(v) {
            return Some(i);
        }
        if self.items.len() >= u16::MAX as usize {
            return None;
        }
        let i = self.items.len() as u16;
        self.items.push(v.clone());
        self.map.insert(v.clone(), i);
        Some(i)
    }
    fn reset(&mut self) {
        self.items.truncate(1);
        self.map.clear();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

pub(crate) fn default_palette() -> [Rgb; 256] {
    let mut p = [Rgb::default(); 256];
    const NAMED: [(u8, u8, u8); 16] = [
        (0x1D, 0x1F, 0x21),
        (0xCC, 0x66, 0x66),
        (0xB5, 0xBD, 0x68),
        (0xF0, 0xC6, 0x74),
        (0x81, 0xA2, 0xBE),
        (0xB2, 0x94, 0xBB),
        (0x8A, 0xBE, 0xB7),
        (0xC5, 0xC8, 0xC6),
        (0x66, 0x66, 0x66),
        (0xD5, 0x4E, 0x53),
        (0xB9, 0xCA, 0x4A),
        (0xE7, 0xC5, 0x47),
        (0x7A, 0xA6, 0xDA),
        (0xC3, 0x97, 0xD8),
        (0x70, 0xC0, 0xB1),
        (0xEA, 0xEA, 0xEA),
    ];
    for (i, (r, g, b)) in NAMED.iter().enumerate() {
        p[i] = Rgb {
            r: *r,
            g: *g,
            b: *b,
        };
    }
    let mut i = 16;
    for r in 0..6u8 {
        for g in 0..6u8 {
            for b in 0..6u8 {
                let v = |x: u8| if x == 0 { 0 } else { x * 40 + 55 };
                p[i] = Rgb {
                    r: v(r),
                    g: v(g),
                    b: v(b),
                };
                i += 1;
            }
        }
    }
    for (k, slot) in p.iter_mut().enumerate().skip(232) {
        let v = ((k - 232) * 10 + 8) as u8;
        *slot = Rgb { r: v, g: v, b: v };
    }
    p
}

// ------------------------------------------------------------ unicode

#[inline]
pub(crate) fn cp_width(c: u32) -> u8 {
    if c < 0x300 {
        if c < 0x20 || (0x7f..0xa0).contains(&c) {
            return 0;
        }
        return 1;
    }
    // Halfwidth (semi-)voiced marks are East Asian Halfwidth letters (width 1)
    // in Ghostty's tables; unicode-width treats them as combining.
    if c == 0xFF9E || c == 0xFF9F {
        return 1;
    }
    // Regional indicators are wide even alone (Ghostty); unicode-width says 1.
    if (0x1F1E6..=0x1F1FF).contains(&c) {
        return 2;
    }
    if let Some(w) = width_override(c) {
        return w;
    }
    match char::from_u32(c) {
        Some(ch) => ch.width().unwrap_or(0).min(2) as u8,
        None => 1,
    }
}

/// Bit per 64-code-point block holding any WIDTH_OVERRIDES entry, so the
/// common case skips the table search.
const WIDTH_OVERRIDE_BLOCKS: [u64; (WIDTH_OVERRIDES[WIDTH_OVERRIDES.len() - 1].1 >> 12) as usize
    + 1] = {
    let mut m = [0u64; (WIDTH_OVERRIDES[WIDTH_OVERRIDES.len() - 1].1 >> 12) as usize + 1];
    let mut i = 0;
    while i < WIDTH_OVERRIDES.len() {
        let (a, b, _) = WIDTH_OVERRIDES[i];
        let mut blk = a >> 6;
        while blk <= b >> 6 {
            m[(blk >> 6) as usize] |= 1 << (blk & 63);
            blk += 1;
        }
        i += 1;
    }
    m
};

#[inline]
fn width_override(c: u32) -> Option<u8> {
    let blk = c >> 6;
    let word = WIDTH_OVERRIDE_BLOCKS.get((blk >> 6) as usize)?;
    if word & (1 << (blk & 63)) == 0 {
        return None;
    }
    WIDTH_OVERRIDES
        .binary_search_by(|&(a, b, _)| {
            if c < a {
                std::cmp::Ordering::Greater
            } else if c > b {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()
        .map(|i| WIDTH_OVERRIDES[i].2)
}

/// Code points above U+02FF where Ghostty's width (uucode 0.2.0, Unicode 17.0:
/// zero for controls, separators, default ignorables, Mn/Me and Hangul V/T
/// except emoji modifiers and prepend; two for East Asian Wide/Fullwidth)
/// differs from unicode-width. Generated by diffing both over every code point.
const WIDTH_OVERRIDES: &[(u32, u32, u8)] = &[
    (0x605, 0x605, 1),
    (0x70F, 0x70F, 1),
    (0x890, 0x891, 1),
    (0x8E2, 0x8E2, 1),
    (0x9BE, 0x9BE, 1),
    (0x9D7, 0x9D7, 1),
    (0xB3E, 0xB3E, 1),
    (0xB57, 0xB57, 1),
    (0xBBE, 0xBBE, 1),
    (0xBD7, 0xBD7, 1),
    (0xCC0, 0xCC0, 1),
    (0xCC2, 0xCC2, 1),
    (0xCC7, 0xCC8, 1),
    (0xCCA, 0xCCB, 1),
    (0xCD5, 0xCD6, 1),
    (0xD3E, 0xD3E, 1),
    (0xD4E, 0xD4E, 1),
    (0xD57, 0xD57, 1),
    (0xDCF, 0xDCF, 1),
    (0xDDF, 0xDDF, 1),
    (0x115F, 0x115F, 0),
    (0x1715, 0x1715, 1),
    (0x1734, 0x1734, 1),
    (0x17A4, 0x17A4, 1),
    (0x17D8, 0x17D8, 1),
    (0x1B35, 0x1B35, 1),
    (0x1B3B, 0x1B3B, 1),
    (0x1B3D, 0x1B3D, 1),
    (0x1B43, 0x1B44, 1),
    (0x1BAA, 0x1BAA, 1),
    (0x1BF2, 0x1BF3, 1),
    (0x2028, 0x2029, 0),
    (0x2D7F, 0x2D7F, 0),
    (0x2E3A, 0x2E3B, 2),
    (0x302E, 0x302F, 2),
    (0xA8FA, 0xA8FA, 1),
    (0xA953, 0xA953, 1),
    (0xA9C0, 0xA9C0, 1),
    (0x111C0, 0x111C0, 1),
    (0x111C2, 0x111C3, 1),
    (0x11235, 0x11235, 1),
    (0x1133E, 0x1133E, 1),
    (0x1134D, 0x1134D, 1),
    (0x11357, 0x11357, 1),
    (0x113B8, 0x113B8, 1),
    (0x113C2, 0x113C2, 1),
    (0x113C5, 0x113C5, 1),
    (0x113C7, 0x113C9, 1),
    (0x113CF, 0x113CF, 1),
    (0x113D1, 0x113D1, 1),
    (0x114B0, 0x114B0, 1),
    (0x114BD, 0x114BD, 1),
    (0x115AF, 0x115AF, 1),
    (0x116B6, 0x116B6, 1),
    (0x11930, 0x11930, 1),
    (0x1193D, 0x1193D, 1),
    (0x1193F, 0x1193F, 1),
    (0x11941, 0x11941, 1),
    (0x11A84, 0x11A89, 1),
    (0x11D46, 0x11D46, 1),
    (0x11F02, 0x11F02, 1),
    (0x11F41, 0x11F41, 1),
    (0x16D63, 0x16D63, 0),
    (0x16D67, 0x16D6A, 0),
    (0x16FF0, 0x16FF1, 2),
    (0x1D165, 0x1D166, 1),
    (0x1D16D, 0x1D172, 1),
];

/// Code points with an emoji variation sequence in Unicode 17.0
/// emoji-variation-sequences.txt (Ghostty's `is_emoji_vs_base`).
const EMOJI_VS_BASE: &[(u32, u32)] = &[
    (0x23, 0x23),
    (0x2A, 0x2A),
    (0x30, 0x39),
    (0xA9, 0xA9),
    (0xAE, 0xAE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x231A, 0x231B),
    (0x2328, 0x2328),
    (0x23CF, 0x23CF),
    (0x23E9, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x2604),
    (0x260E, 0x260E),
    (0x2611, 0x2611),
    (0x2614, 0x2615),
    (0x2618, 0x2618),
    (0x261D, 0x261D),
    (0x2620, 0x2620),
    (0x2622, 0x2623),
    (0x2626, 0x2626),
    (0x262A, 0x262A),
    (0x262E, 0x262F),
    (0x2638, 0x263A),
    (0x2640, 0x2640),
    (0x2642, 0x2642),
    (0x2648, 0x2653),
    (0x265F, 0x2660),
    (0x2663, 0x2663),
    (0x2665, 0x2666),
    (0x2668, 0x2668),
    (0x267B, 0x267B),
    (0x267E, 0x267F),
    (0x2692, 0x2697),
    (0x2699, 0x2699),
    (0x269B, 0x269C),
    (0x26A0, 0x26A1),
    (0x26A7, 0x26A7),
    (0x26AA, 0x26AB),
    (0x26B0, 0x26B1),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26C8, 0x26C8),
    (0x26CE, 0x26CF),
    (0x26D1, 0x26D1),
    (0x26D3, 0x26D4),
    (0x26E9, 0x26EA),
    (0x26F0, 0x26F5),
    (0x26F7, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2702, 0x2702),
    (0x2705, 0x2705),
    (0x2708, 0x270D),
    (0x270F, 0x270F),
    (0x2712, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271D, 0x271D),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2764),
    (0x2795, 0x2797),
    (0x27A1, 0x27A1),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F004, 0x1F004),
    (0x1F170, 0x1F171),
    (0x1F17E, 0x1F17F),
    (0x1F202, 0x1F202),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F237, 0x1F237),
    (0x1F30D, 0x1F30F),
    (0x1F315, 0x1F315),
    (0x1F31C, 0x1F31C),
    (0x1F321, 0x1F321),
    (0x1F324, 0x1F32C),
    (0x1F336, 0x1F336),
    (0x1F378, 0x1F378),
    (0x1F37D, 0x1F37D),
    (0x1F393, 0x1F393),
    (0x1F396, 0x1F397),
    (0x1F399, 0x1F39B),
    (0x1F39E, 0x1F39F),
    (0x1F3A7, 0x1F3A7),
    (0x1F3AC, 0x1F3AE),
    (0x1F3C2, 0x1F3C2),
    (0x1F3C4, 0x1F3C4),
    (0x1F3C6, 0x1F3C6),
    (0x1F3CA, 0x1F3CE),
    (0x1F3D4, 0x1F3E0),
    (0x1F3ED, 0x1F3ED),
    (0x1F3F3, 0x1F3F3),
    (0x1F3F5, 0x1F3F5),
    (0x1F3F7, 0x1F3F7),
    (0x1F408, 0x1F408),
    (0x1F415, 0x1F415),
    (0x1F41F, 0x1F41F),
    (0x1F426, 0x1F426),
    (0x1F43F, 0x1F43F),
    (0x1F441, 0x1F442),
    (0x1F446, 0x1F449),
    (0x1F44D, 0x1F44E),
    (0x1F453, 0x1F453),
    (0x1F46A, 0x1F46A),
    (0x1F47D, 0x1F47D),
    (0x1F4A3, 0x1F4A3),
    (0x1F4B0, 0x1F4B0),
    (0x1F4B3, 0x1F4B3),
    (0x1F4BB, 0x1F4BB),
    (0x1F4BF, 0x1F4BF),
    (0x1F4CB, 0x1F4CB),
    (0x1F4DA, 0x1F4DA),
    (0x1F4DF, 0x1F4DF),
    (0x1F4E4, 0x1F4E6),
    (0x1F4EA, 0x1F4ED),
    (0x1F4F7, 0x1F4F7),
    (0x1F4F9, 0x1F4FB),
    (0x1F4FD, 0x1F4FD),
    (0x1F508, 0x1F508),
    (0x1F50D, 0x1F50D),
    (0x1F512, 0x1F513),
    (0x1F549, 0x1F54A),
    (0x1F550, 0x1F567),
    (0x1F56F, 0x1F570),
    (0x1F573, 0x1F579),
    (0x1F587, 0x1F587),
    (0x1F58A, 0x1F58D),
    (0x1F590, 0x1F590),
    (0x1F5A5, 0x1F5A5),
    (0x1F5A8, 0x1F5A8),
    (0x1F5B1, 0x1F5B2),
    (0x1F5BC, 0x1F5BC),
    (0x1F5C2, 0x1F5C4),
    (0x1F5D1, 0x1F5D3),
    (0x1F5DC, 0x1F5DE),
    (0x1F5E1, 0x1F5E1),
    (0x1F5E3, 0x1F5E3),
    (0x1F5E8, 0x1F5E8),
    (0x1F5EF, 0x1F5EF),
    (0x1F5F3, 0x1F5F3),
    (0x1F5FA, 0x1F5FA),
    (0x1F610, 0x1F610),
    (0x1F687, 0x1F687),
    (0x1F68D, 0x1F68D),
    (0x1F691, 0x1F691),
    (0x1F694, 0x1F694),
    (0x1F698, 0x1F698),
    (0x1F6AD, 0x1F6AD),
    (0x1F6B2, 0x1F6B2),
    (0x1F6B9, 0x1F6BA),
    (0x1F6BC, 0x1F6BC),
    (0x1F6CB, 0x1F6CB),
    (0x1F6CD, 0x1F6CF),
    (0x1F6E0, 0x1F6E5),
    (0x1F6E9, 0x1F6E9),
    (0x1F6F0, 0x1F6F0),
    (0x1F6F3, 0x1F6F3),
];

fn in_ranges(table: &[(u32, u32)], c: u32) -> bool {
    table
        .binary_search_by(|&(a, b)| {
            if c < a {
                std::cmp::Ordering::Greater
            } else if c > b {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

pub(crate) fn emoji_vs_base(c: u32) -> bool {
    in_ranges(EMOJI_VS_BASE, c)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Effect {
    Ignore,
    NoChange,
    Wide,
    Narrow,
}

pub(crate) fn width_effect(prev: u32, cp: u32) -> Effect {
    if cp == 0xFE0F || cp == 0xFE0E {
        if !emoji_vs_base(prev) {
            return Effect::Ignore;
        }
        return if cp == 0xFE0F {
            Effect::Wide
        } else {
            Effect::Narrow
        };
    }
    // Skin-tone modifiers are wide alone but zero-width inside a grapheme,
    // so they never widen their base (Ghostty's width_zero_in_grapheme).
    if (0x1F3FB..=0x1F3FF).contains(&cp) {
        return Effect::NoChange;
    }
    if cp_width(cp) != 0 {
        return Effect::Wide;
    }
    Effect::NoChange
}

/// Emoji_Modifier_Base ranges from Unicode 17.0 emoji-data.txt (the data
/// Ghostty's uucode tables are built from).
const EMOJI_MODIFIER_BASE: &[(u32, u32)] = &[
    (0x261D, 0x261D),
    (0x26F9, 0x26F9),
    (0x270A, 0x270D),
    (0x1F385, 0x1F385),
    (0x1F3C2, 0x1F3C4),
    (0x1F3C7, 0x1F3C7),
    (0x1F3CA, 0x1F3CC),
    (0x1F442, 0x1F443),
    (0x1F446, 0x1F450),
    (0x1F466, 0x1F478),
    (0x1F47C, 0x1F47C),
    (0x1F481, 0x1F483),
    (0x1F485, 0x1F487),
    (0x1F48F, 0x1F48F),
    (0x1F491, 0x1F491),
    (0x1F4AA, 0x1F4AA),
    (0x1F574, 0x1F575),
    (0x1F57A, 0x1F57A),
    (0x1F590, 0x1F590),
    (0x1F595, 0x1F596),
    (0x1F645, 0x1F647),
    (0x1F64B, 0x1F64F),
    (0x1F6A3, 0x1F6A3),
    (0x1F6B4, 0x1F6B6),
    (0x1F6C0, 0x1F6C0),
    (0x1F6CC, 0x1F6CC),
    (0x1F90C, 0x1F90C),
    (0x1F90F, 0x1F90F),
    (0x1F918, 0x1F91F),
    (0x1F926, 0x1F926),
    (0x1F930, 0x1F939),
    (0x1F93C, 0x1F93E),
    (0x1F977, 0x1F977),
    (0x1F9B5, 0x1F9B6),
    (0x1F9B8, 0x1F9B9),
    (0x1F9BB, 0x1F9BB),
    (0x1F9CD, 0x1F9CF),
    (0x1F9D1, 0x1F9DD),
    (0x1FAC3, 0x1FAC5),
    (0x1FAF0, 0x1FAF8),
];

/// The DECRQSS SGR report, in Ghostty's order and encoding
/// (`Terminal.printAttributes`). The underline color is not reported.
fn sgr_report(st: &Style) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("0");
    let flag = |f: u16| st.flags & f != 0;
    if flag(SF_BOLD) {
        out.push_str(";1");
    }
    if flag(SF_FAINT) {
        out.push_str(";2");
    }
    if flag(SF_ITALIC) {
        out.push_str(";3");
    }
    match st.uline {
        0 => {}
        1 => out.push_str(";4"),
        n => {
            let _ = write!(out, ";4:{n}");
        }
    }
    for (f, code) in [
        (SF_OVERLINE, 53),
        (SF_BLINK, 5),
        (SF_INVERSE, 7),
        (SF_INVISIBLE, 8),
        (SF_STRIKE, 9),
    ] {
        if flag(f) {
            let _ = write!(out, ";{code}");
        }
    }
    for (c, base, bright, ext) in [(st.fg, 30, 90, 38), (st.bg, 40, 100, 48)] {
        let v = c & 0xff_ffff;
        match c & !0xff_ffff {
            C_PAL if v >= 16 => {
                let _ = write!(out, ";{ext}:5:{v}");
            }
            C_PAL if v >= 8 => {
                let _ = write!(out, ";{}", bright + v - 8);
            }
            C_PAL => {
                let _ = write!(out, ";{}", base + v);
            }
            C_RGB => {
                let _ = write!(
                    out,
                    ";{ext}:2::{}:{}:{}",
                    v >> 16,
                    (v >> 8) & 0xff,
                    v & 0xff
                );
            }
            _ => {}
        }
    }
    out.push('m');
    out
}

fn is_emoji_modifier_base(c: u32) -> bool {
    in_ranges(EMOJI_MODIFIER_BASE, c)
}

/// Extended_Pictographic ranges from Unicode 17.0 emoji-data.txt.
const EXTENDED_PICTOGRAPHIC: &[(u32, u32)] = &[
    (0xA9, 0xA9),
    (0xAE, 0xAE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x231A, 0x231B),
    (0x2328, 0x2328),
    (0x23CF, 0x23CF),
    (0x23E9, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x2604),
    (0x260E, 0x260E),
    (0x2611, 0x2611),
    (0x2614, 0x2615),
    (0x2618, 0x2618),
    (0x261D, 0x261D),
    (0x2620, 0x2620),
    (0x2622, 0x2623),
    (0x2626, 0x2626),
    (0x262A, 0x262A),
    (0x262E, 0x262F),
    (0x2638, 0x263A),
    (0x2640, 0x2640),
    (0x2642, 0x2642),
    (0x2648, 0x2653),
    (0x265F, 0x2660),
    (0x2663, 0x2663),
    (0x2665, 0x2666),
    (0x2668, 0x2668),
    (0x267B, 0x267B),
    (0x267E, 0x267F),
    (0x2692, 0x2697),
    (0x2699, 0x2699),
    (0x269B, 0x269C),
    (0x26A0, 0x26A1),
    (0x26A7, 0x26A7),
    (0x26AA, 0x26AB),
    (0x26B0, 0x26B1),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26C8, 0x26C8),
    (0x26CE, 0x26CF),
    (0x26D1, 0x26D1),
    (0x26D3, 0x26D4),
    (0x26E9, 0x26EA),
    (0x26F0, 0x26F5),
    (0x26F7, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2702, 0x2702),
    (0x2705, 0x2705),
    (0x2708, 0x270D),
    (0x270F, 0x270F),
    (0x2712, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271D, 0x271D),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2764),
    (0x2795, 0x2797),
    (0x27A1, 0x27A1),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F004, 0x1F004),
    (0x1F02C, 0x1F02F),
    (0x1F094, 0x1F09F),
    (0x1F0AF, 0x1F0B0),
    (0x1F0C0, 0x1F0C0),
    (0x1F0CF, 0x1F0D0),
    (0x1F0F6, 0x1F0FF),
    (0x1F170, 0x1F171),
    (0x1F17E, 0x1F17F),
    (0x1F18E, 0x1F18E),
    (0x1F191, 0x1F19A),
    (0x1F1AE, 0x1F1E5),
    (0x1F201, 0x1F20F),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F232, 0x1F23A),
    (0x1F23C, 0x1F23F),
    (0x1F249, 0x1F25F),
    (0x1F266, 0x1F321),
    (0x1F324, 0x1F393),
    (0x1F396, 0x1F397),
    (0x1F399, 0x1F39B),
    (0x1F39E, 0x1F3F0),
    (0x1F3F3, 0x1F3F5),
    (0x1F3F7, 0x1F3FA),
    (0x1F400, 0x1F4FD),
    (0x1F4FF, 0x1F53D),
    (0x1F549, 0x1F54E),
    (0x1F550, 0x1F567),
    (0x1F56F, 0x1F570),
    (0x1F573, 0x1F57A),
    (0x1F587, 0x1F587),
    (0x1F58A, 0x1F58D),
    (0x1F590, 0x1F590),
    (0x1F595, 0x1F596),
    (0x1F5A4, 0x1F5A5),
    (0x1F5A8, 0x1F5A8),
    (0x1F5B1, 0x1F5B2),
    (0x1F5BC, 0x1F5BC),
    (0x1F5C2, 0x1F5C4),
    (0x1F5D1, 0x1F5D3),
    (0x1F5DC, 0x1F5DE),
    (0x1F5E1, 0x1F5E1),
    (0x1F5E3, 0x1F5E3),
    (0x1F5E8, 0x1F5E8),
    (0x1F5EF, 0x1F5EF),
    (0x1F5F3, 0x1F5F3),
    (0x1F5FA, 0x1F64F),
    (0x1F680, 0x1F6C5),
    (0x1F6CB, 0x1F6D2),
    (0x1F6D5, 0x1F6E5),
    (0x1F6E9, 0x1F6E9),
    (0x1F6EB, 0x1F6F0),
    (0x1F6F3, 0x1F6FF),
    (0x1F7DA, 0x1F7FF),
    (0x1F80C, 0x1F80F),
    (0x1F848, 0x1F84F),
    (0x1F85A, 0x1F85F),
    (0x1F888, 0x1F88F),
    (0x1F8AE, 0x1F8AF),
    (0x1F8BC, 0x1F8BF),
    (0x1F8C2, 0x1F8CF),
    (0x1F8D9, 0x1F8FF),
    (0x1F90C, 0x1F93A),
    (0x1F93C, 0x1F945),
    (0x1F947, 0x1F9FF),
    (0x1FA58, 0x1FA5F),
    (0x1FA6E, 0x1FAFF),
    (0x1FC00, 0x1FFFD),
];

/// Ghostty's `grapheme_break == .extended_pictographic`: uucode gives
/// modifier bases their own break class, so they are excluded.
fn is_plain_extended_pictographic(c: u32) -> bool {
    in_ranges(EXTENDED_PICTOGRAPHIC, c) && !is_emoji_modifier_base(c)
}

/// True if a grapheme boundary exists between the cluster `prev` and `c`.
///
/// UAX #29 with Ghostty's (uucode's) UTS #51 tailoring: a skin-tone modifier
/// only joins when the code point right before it is an Emoji_Modifier_Base.
pub(crate) fn is_break(scratch: &mut String, prev: &[u32], c: u32) -> bool {
    if (0x1F3FB..=0x1F3FF).contains(&c) && !prev.last().is_some_and(|&p| is_emoji_modifier_base(p))
    {
        return true;
    }
    scratch.clear();
    for &p in prev {
        scratch.push(char::from_u32(p).unwrap_or('\u{FFFD}'));
    }
    let at = scratch.len();
    scratch.push(char::from_u32(c).unwrap_or('\u{FFFD}'));
    let mut cur = GraphemeCursor::new(at, scratch.len(), true);
    cur.is_boundary(scratch, 0).unwrap_or(true)
}

pub(crate) fn grapheme_width(cps: &[u32]) -> (usize, u8) {
    if cps.is_empty() {
        return (0, 0);
    }
    if cps[0] > 0x10FFFF {
        return (1, 1);
    }
    let mut scratch = String::new();
    let mut width = cp_width(cps[0]);
    let mut prev = cps[0];
    let mut len = 1;
    let mut kept: Vec<u32> = vec![cps[0]];
    while len < cps.len() {
        let cp = cps[len];
        if cp > 0x10FFFF || is_break(&mut scratch, &kept, cp) {
            break;
        }
        match width_effect(prev, cp) {
            Effect::Ignore => {}
            Effect::NoChange => {
                prev = cp;
                kept.push(cp);
            }
            Effect::Wide => {
                width = 2;
                prev = cp;
                kept.push(cp);
            }
            Effect::Narrow => {
                width = 1;
                prev = cp;
                kept.push(cp);
            }
        }
        len += 1;
    }
    (len, width)
}

// ------------------------------------------------------------ modes

// DEC private modes tracked by bit index.
const DEC_MODES: [u16; 40] = [
    1, 3, 4, 5, 6, 7, 8, 9, 12, 25, 40, 45, 47, 66, 67, 69, 1000, 1002, 1003, 1004, 1005, 1006,
    1007, 1015, 1016, 1035, 1036, 1039, 1045, 1047, 1048, 1049, 2004, 2026, 2027, 2031, 2033, 2048,
    1001, 2,
];
const ANSI_MODES: [u16; 4] = [2, 4, 12, 20];

fn mode_bit(mode: u16, ansi: bool) -> Option<u32> {
    if ansi {
        ANSI_MODES
            .iter()
            .position(|m| *m == mode)
            .map(|i| 48 + i as u32)
    } else {
        DEC_MODES[..38]
            .iter()
            .position(|m| *m == mode)
            .map(|i| i as u32)
    }
}
const fn dbit(mode: u16) -> u64 {
    let mut i = 0;
    while i < 38 {
        if DEC_MODES[i] == mode {
            return 1u64 << i;
        }
        i += 1;
    }
    0
}
const fn abit(mode: u16) -> u64 {
    let mut i = 0;
    while i < 4 {
        if ANSI_MODES[i] == mode {
            return 1u64 << (48 + i);
        }
        i += 1;
    }
    0
}
pub(crate) const MD_CURSOR_KEYS: u64 = dbit(1);
pub(crate) const MD_REVERSE: u64 = dbit(5);
pub(crate) const MD_ORIGIN: u64 = dbit(6);
pub(crate) const MD_WRAP: u64 = dbit(7);
pub(crate) const MD_BLINK: u64 = dbit(12);
pub(crate) const MD_CURSOR_VISIBLE: u64 = dbit(25);
pub(crate) const MD_KEYPAD: u64 = dbit(66);
pub(crate) const MD_BACKARROW: u64 = dbit(67);
pub(crate) const MD_LRMARGIN: u64 = dbit(69);
const MD_REVWRAP: u64 = dbit(45);
const MD_REVWRAP_EXT: u64 = dbit(1045);
pub(crate) const MD_IGNORE_KEYPAD_NUMLOCK: u64 = dbit(1035);
pub(crate) const MD_ALT_ESC_PREFIX: u64 = dbit(1036);
pub(crate) const MD_GRAPHEME: u64 = dbit(2027);
pub(crate) const MD_SYNC: u64 = dbit(2026);
/// Mode 2033 visibility report: "potentially visible".
const VISIBILITY_REPORT: &str = "\x1b[?999;1n";
pub(crate) const MD_INBAND_SIZE: u64 = dbit(2048);
pub(crate) const MD_INSERT: u64 = abit(4);
pub(crate) const MD_LNM: u64 = abit(20);
const MD_DEFAULT: u64 =
    dbit(7) | dbit(25) | dbit(1007) | dbit(1035) | dbit(1036) | dbit(2027) | abit(12);

// ------------------------------------------------------------ screen

#[derive(Clone, Copy, Default)]
pub(crate) struct Charset {
    g: [u8; 4], // 0 ascii/utf8, 1 dec special, 2 uk
    gl: u8,
    ss: Option<u8>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Cursor {
    pub x: u16,
    pub y: u16,
    pub pending: bool,
    pub pen: Style,
    pub pen_id: u16,
    pub link: u16,
    pub cs: Charset,
    pub origin: bool,
    /// Printed cells are protected.
    pub protected: bool,
}

pub(crate) struct Screen {
    pub lines: VecDeque<Row>,
    pub cur: Cursor,
    saved: Option<Cursor>,
    kitty: [u8; 8],
    kidx: usize,
    /// Ghostty's page capacity in columns: growing past it without reflow
    /// rebuilds rows, which drops wrap flags and old-edge spacer heads.
    cap_cols: u16,
    /// Semantic content of the cursor (SEM_*) and whether input ends at the
    /// end of the line (OSC 133;I). Not part of DECSC.
    sem: u8,
    sem_eol: bool,
    /// The most recent protection mode (PROT_*).
    protected_mode: u8,
    /// Kitty graphics images and placements of this screen.
    pub gfx: kitty::Storage,
}

impl Screen {
    fn new(cols: u16, rows: u16, ver: &mut u64) -> Screen {
        let mut lines = VecDeque::with_capacity(rows as usize);
        for _ in 0..rows {
            *ver += 1;
            lines.push_back(Row::new(cols as usize, BLANK, *ver));
        }
        Screen {
            lines,
            cur: Cursor::default(),
            saved: None,
            kitty: [0; 8],
            kidx: 0,
            cap_cols: cols,
            sem: SEM_OUTPUT,
            sem_eol: false,
            protected_mode: PROT_OFF,
            gfx: kitty::Storage::new(0, kitty::load::Limits::default()),
        }
    }
    /// Apply resize results. The live cursor keeps its pending wrap; the saved
    /// cursor follows Ghostty: off-screen goes to the top-left, and a pending
    /// wrap that is no longer at the right edge becomes the next column.
    fn place_cursors(&mut self, (cur, saved): ResizedCursors, cols: u16) {
        self.cur.x = cur.0;
        self.cur.y = cur.1;
        if let (Some(sv), Some(pos)) = (&mut self.saved, saved) {
            match pos {
                Some((x, y)) => {
                    sv.x = x;
                    sv.y = y;
                    if sv.pending && x != cols - 1 {
                        sv.pending = false;
                        sv.x += 1;
                    }
                }
                None => {
                    sv.x = 0;
                    sv.y = 0;
                    sv.pending = false;
                }
            }
        }
    }
    #[inline]
    pub fn kitty_flags(&self) -> u8 {
        self.kitty[self.kidx]
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DynColor {
    pub ovr: Option<Rgb>,
}
impl DynColor {
    pub fn get(&self) -> Option<Rgb> {
        self.ovr
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Ground,
    Esc,
    Csi,
    CsiIgnore,
    Osc,
    OscEsc,
    Dcs,
    DcsEsc,
    Str,
    StrEsc,
}

const OSC_MAX: usize = 4 * 1024 * 1024;
const DCS_MAX: usize = 64 * 1024;

pub(crate) struct Term {
    pub cols: u16,
    pub rows: u16,
    pub scr: [Screen; 2],
    pub alt: bool,
    pub styles: Interner<Style>,
    pub links: Interner<Box<str>>,
    pub modes: u64,
    pub top: u16,
    pub bot: u16,
    pub left: u16,
    pub right: u16,
    tabs: Vec<bool>,
    pub viewport: Option<usize>,
    pub max_bytes: usize,
    pub hist_bytes: usize,
    pub compacted: usize,
    pub ver: u64,
    pub full_ver: u64,
    pub style_epoch: u64,
    pub palette: [Rgb; 256],
    pub default_palette: [Rgb; 256],
    pub fg: DynColor,
    pub bg: DynColor,
    pub cursor_color: DynColor,
    pub mouse_event: MouseEventMode,
    pub mouse_format: MouseFormat,
    pub mok2: bool,
    pub cursor_style: u8, // 0 block 1 bar 2 underline 3 hollow
    /// The cursor shape of the inactive screen: Ghostty keeps it on each
    /// screen's cursor.
    other_cursor_style: u8,
    /// Whether the alternate screen exists yet: Ghostty creates it on first
    /// use at the current size, which sets its page capacity.
    alt_made: bool,
    /// How the shell redraws its prompt on resize (REDRAW_*). Ghostty's C
    /// API starts with "no redraw" for embedders, while a full reset restores
    /// the terminal default ("redraw all").
    prompt_redraw: u8,
    pub cell_w: u32,
    pub cell_h: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub bell: u16,
    pub pwd: Vec<Vec<u8>>,
    pub clip: Vec<Vec<u8>>,
    pub out: Vec<Vec<u8>>,
    c1: bool,
    pub color_scheme: Option<u8>, // 1 dark 2 light
    pub activity: u64,
    prev_char: u32,
    scratch: String,
    // parser
    st: St,
    params: [u16; 32],
    np: usize,
    colon: u32,
    /// The CSI parameters end with a separator (an empty trailing parameter,
    /// which Ghostty does not count).
    trail_sep: bool,
    have_param: bool,
    inter: [u8; 2],
    ni: usize,
    private: u8,
    buf: Vec<u8>,
    overflow: bool,
    utf_cp: u32,
    utf_need: u8,
    str_kind: u8,
    /// The SOS/PM/APC string being read (Ghostty treats all three as APC).
    apc: Apc,
    /// Kitty graphics APC payload limit.
    pub kitty_apc_max: usize,
}

/// APC protocol state (Ghostty's apc.Handler).
pub(crate) enum Apc {
    Idle,
    Identify,
    Kitty(Box<kitty::command::Parser>),
    Ignore,
}

macro_rules! cur {
    ($t:expr) => {
        $t.scr[$t.alt as usize].cur
    };
}

impl Term {
    pub fn new(cols: u16, rows: u16, max_bytes: usize) -> Term {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let mut ver = 0;
        let p = Screen::new(cols, rows, &mut ver);
        let a = Screen::new(cols, rows, &mut ver);
        let pal = default_palette();
        Term {
            cols,
            rows,
            scr: [p, a],
            alt: false,
            styles: Interner::new(),
            links: Interner::new(),
            modes: MD_DEFAULT,
            top: 0,
            bot: rows - 1,
            left: 0,
            right: cols - 1,
            tabs: (0..cols).map(|i| i % 8 == 0).collect(),
            viewport: None,
            max_bytes,
            hist_bytes: 0,
            compacted: 0,
            ver,
            full_ver: 1,
            style_epoch: 1,
            palette: pal,
            default_palette: pal,
            fg: DynColor { ovr: None },
            bg: DynColor { ovr: None },
            cursor_color: DynColor { ovr: None },
            mouse_event: MouseEventMode::None,
            mouse_format: MouseFormat::X10,
            mok2: false,
            cursor_style: 0,
            other_cursor_style: 0,
            alt_made: false,
            prompt_redraw: REDRAW_NONE,
            cell_w: 0,
            cell_h: 0,
            width_px: 0,
            height_px: 0,
            bell: 0,
            pwd: Vec::new(),
            clip: Vec::new(),
            out: Vec::new(),
            c1: false,
            color_scheme: None,
            activity: 0,
            prev_char: 0,
            scratch: String::new(),
            st: St::Ground,
            params: [0; 32],
            np: 0,
            colon: 0,
            trail_sep: false,
            have_param: false,
            inter: [0; 2],
            ni: 0,
            private: 0,
            buf: Vec::new(),
            overflow: false,
            utf_cp: 0,
            utf_need: 0,
            str_kind: 0,
            apc: Apc::Idle,
            kitty_apc_max: KITTY_APC_MAX_DEFAULT,
        }
    }

    // ------------------------------------------------ accessors

    #[inline]
    pub fn screen(&self) -> &Screen {
        &self.scr[self.alt as usize]
    }
    #[inline]
    pub fn base(&self) -> usize {
        self.screen().lines.len() - self.rows as usize
    }
    #[inline]
    pub fn total(&self) -> usize {
        self.screen().lines.len()
    }
    pub fn viewport_top(&self) -> usize {
        let b = self.base();
        if self.alt {
            return b;
        }
        match self.viewport {
            None => b,
            Some(t) => t.min(b),
        }
    }
    #[inline]
    pub fn line(&self, abs: usize) -> Option<&Row> {
        self.screen().lines.get(abs)
    }
    #[inline]
    pub fn mode(&self, m: u64) -> bool {
        self.modes & m != 0
    }
    #[inline]
    fn arow(&mut self, y: u16) -> &mut Row {
        self.ver += 1;
        let v = self.ver;
        let rows = self.rows as usize;
        let s = &mut self.scr[self.alt as usize];
        let i = s.lines.len() - rows + y as usize;
        let r = &mut s.lines[i];
        r.ver = v;
        r
    }
    #[inline]
    fn arow_ro(&self, y: u16) -> &Row {
        let s = &self.scr[self.alt as usize];
        &s.lines[s.lines.len() - self.rows as usize + y as usize]
    }

    fn blank_cell(&mut self) -> Cell {
        let bg = cur!(self).pen.bg;
        if bg == C_NONE {
            return BLANK;
        }
        let st = Style {
            bg,
            ..Default::default()
        };
        Cell {
            c: 0,
            s: self.intern_style(&st),
            l: 0,
        }
    }

    pub fn intern_style(&mut self, s: &Style) -> u16 {
        if s.is_default() {
            return 0;
        }
        if let Some(i) = self.styles.get(s) {
            return i;
        }
        self.gc_styles();
        self.styles.get(s).unwrap_or(0)
    }

    fn intern_link(&mut self, uri: &str) -> u16 {
        let key: Box<str> = uri.into();
        if let Some(i) = self.links.get(&key) {
            return i;
        }
        self.gc_links();
        self.links.get(&key).unwrap_or(0)
    }

    fn all_rows_mut(&mut self) -> impl Iterator<Item = &mut Row> {
        let [a, b] = &mut self.scr;
        a.lines.iter_mut().chain(b.lines.iter_mut())
    }

    fn gc_styles(&mut self) {
        let mut used = vec![false; self.styles.items.len()];
        used[0] = true;
        for s in &self.scr {
            for r in &s.lines {
                for c in &r.cells {
                    used[c.s as usize] = true;
                }
            }
            used[s.cur.pen_id as usize] = true;
            if let Some(sv) = &s.saved {
                used[sv.pen_id as usize] = true;
            }
        }
        let old = std::mem::take(&mut self.styles.items);
        self.styles.reset();
        let mut remap = vec![0u16; old.len()];
        for (i, st) in old.iter().enumerate().skip(1) {
            if used[i] {
                remap[i] = self.styles.get(st).unwrap_or(0);
            }
        }
        for r in self.all_rows_mut() {
            for c in r.cells.iter_mut() {
                c.s = remap[c.s as usize];
            }
        }
        for s in &mut self.scr {
            s.cur.pen_id = remap[s.cur.pen_id as usize];
            if let Some(sv) = &mut s.saved {
                sv.pen_id = remap[sv.pen_id as usize];
            }
        }
        self.style_epoch += 1;
        self.full_ver += 1;
    }

    fn gc_links(&mut self) {
        let mut used = vec![false; self.links.items.len()];
        for s in &self.scr {
            for r in &s.lines {
                for c in &r.cells {
                    used[c.l as usize] = true;
                }
            }
            used[s.cur.link as usize] = true;
        }
        let old = std::mem::take(&mut self.links.items);
        self.links.reset();
        let mut remap = vec![0u16; old.len()];
        for (i, st) in old.iter().enumerate().skip(1) {
            if used[i] {
                remap[i] = self.links.get(st).unwrap_or(0);
            }
        }
        for r in self.all_rows_mut() {
            for c in r.cells.iter_mut() {
                c.l = remap[c.l as usize];
            }
        }
        for s in &mut self.scr {
            s.cur.link = remap[s.cur.link as usize];
        }
        self.full_ver += 1;
    }

    // ------------------------------------------------ parser

    pub fn feed(&mut self, data: &[u8]) {
        self.activity = self.activity.wrapping_add(1);
        let mut i = 0;
        let n = data.len();
        while i < n {
            let b = data[i];
            match self.st {
                St::Ground => {
                    if self.utf_need == 0 {
                        // Fast path: printable ASCII run.
                        if (0x20..0x7f).contains(&b) {
                            let mut j = i + 1;
                            while j < n && (0x20..0x7f).contains(&data[j]) {
                                j += 1;
                            }
                            self.print_ascii(&data[i..j]);
                            i = j;
                            continue;
                        }
                        if b < 0x20 || b == 0x7f {
                            self.control(b);
                        } else if b < 0x80 {
                        } else if b & 0xE0 == 0xC0 && b >= 0xC2 {
                            self.utf_cp = (b & 0x1F) as u32;
                            self.utf_need = 1;
                        } else if b & 0xF0 == 0xE0 {
                            self.utf_cp = (b & 0x0F) as u32;
                            self.utf_need = 2;
                        } else if b & 0xF8 == 0xF0 && b <= 0xF4 {
                            self.utf_cp = (b & 0x07) as u32;
                            self.utf_need = 3;
                        } else {
                            self.print(0xFFFD);
                        }
                    } else if b & 0xC0 == 0x80 {
                        self.utf_cp = (self.utf_cp << 6) | (b & 0x3F) as u32;
                        self.utf_need -= 1;
                        if self.utf_need == 0 {
                            let cp = self.utf_cp;
                            let cp = if (0xD800..0xE000).contains(&cp) || cp > 0x10FFFF {
                                0xFFFD
                            } else {
                                cp
                            };
                            // Ghostty (like xterm) ignores C0 and C1 controls
                            // that arrive UTF-8 encoded.
                            if cp & !0x9F != 0 {
                                self.print(cp);
                            }
                        }
                    } else {
                        self.utf_need = 0;
                        self.print(0xFFFD);
                        continue; // reprocess byte
                    }
                }
                // High bytes inside escape, CSI and SOS/PM/APC sequences
                // follow Ghostty's parse table: 0x80-0x9F are C1 controls
                // (ESC + b-0x40) and 0xA0-0xFF are ignored. OSC and DCS
                // keep them as UTF-8 payload.
                // SOS/PM/APC entry bytes continue the current string.
                St::Str if matches!(b, 0x98 | 0x9e | 0x9f) => {}
                St::Esc | St::Csi | St::CsiIgnore | St::Str if b >= 0x80 => {
                    if self.st == St::Str && b <= 0x9f {
                        self.apc_end();
                    }
                    if b <= 0x9f {
                        self.st = St::Esc;
                        self.ni = 0;
                        self.esc_byte(b - 0x40);
                    }
                }
                St::Esc => self.esc_byte(b),
                St::Csi => self.csi_byte(b),
                St::CsiIgnore => {
                    if (0x40..0x7f).contains(&b) {
                        self.st = St::Ground;
                    } else if b == 0x1b {
                        self.st = St::Esc;
                        self.ni = 0;
                    } else if b < 0x20 {
                        self.control(b);
                    }
                }
                St::Osc => match b {
                    0x07 => {
                        self.osc_dispatch(true);
                        self.st = St::Ground;
                    }
                    0x1b => {
                        self.osc_dispatch(false);
                        self.st = St::Esc;
                        self.ni = 0;
                    }
                    0x18 | 0x1a => self.st = St::Ground,
                    // Other C0 controls are dropped from the string (Ghostty).
                    0x00..=0x1f => {}
                    _ => {
                        if self.buf.len() < OSC_MAX {
                            self.buf.push(b);
                        } else {
                            self.overflow = true;
                        }
                    }
                },
                St::OscEsc => {
                    if b == b'\\' {
                        self.osc_dispatch(false);
                        self.st = St::Ground;
                    } else {
                        self.st = St::Esc;
                        self.ni = 0;
                        continue;
                    }
                }
                St::Dcs => match b {
                    0x1b => {
                        self.dcs_dispatch();
                        self.st = St::Esc;
                        self.ni = 0;
                    }
                    0x18 | 0x1a => self.st = St::Ground,
                    _ => {
                        if self.buf.len() < DCS_MAX {
                            self.buf.push(b);
                        } else {
                            self.overflow = true;
                        }
                    }
                },
                St::DcsEsc => {
                    if b == b'\\' {
                        self.dcs_dispatch();
                        self.st = St::Ground;
                    } else {
                        self.st = St::Esc;
                        self.ni = 0;
                        continue;
                    }
                }
                // Ghostty ends SOS/PM/APC strings on ESC, CAN, SUB and C1
                // controls only (BEL is content) and runs the APC command
                // whichever ends it.
                St::Str => match b {
                    0x1b => {
                        self.apc_end();
                        self.st = St::StrEsc;
                    }
                    0x18 | 0x1a => {
                        self.apc_end();
                        self.st = St::Ground;
                    }
                    _ => {
                        let end = data[i..]
                            .iter()
                            .position(|&c| matches!(c, 0x18 | 0x1a | 0x1b) || c >= 0x80)
                            .map_or(n, |o| i + o);
                        self.apc_put(&data[i..end]);
                        i = end;
                        continue;
                    }
                },
                St::StrEsc => {
                    if b == b'\\' {
                        self.st = St::Ground;
                    } else {
                        self.st = St::Esc;
                        self.ni = 0;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }

    fn reset_params(&mut self) {
        self.np = 0;
        self.params[0] = 0;
        self.colon = 0;
        self.trail_sep = false;
        self.have_param = false;
        self.ni = 0;
        self.private = 0;
    }

    fn esc_byte(&mut self, b: u8) {
        match b {
            0x18 | 0x1a => self.st = St::Ground,
            0x1b => self.ni = 0,
            0x00..=0x1f => self.control(b),
            0x20..=0x2f => {
                if self.ni < 2 {
                    self.inter[self.ni] = b;
                    self.ni += 1;
                }
            }
            _ => {
                if self.ni == 0 {
                    match b {
                        b'[' => {
                            self.reset_params();
                            self.st = St::Csi;
                            return;
                        }
                        b']' => {
                            self.buf.clear();
                            self.overflow = false;
                            self.c1 = false;
                            self.st = St::Osc;
                            return;
                        }
                        b'P' => {
                            self.buf.clear();
                            self.overflow = false;
                            self.st = St::Dcs;
                            return;
                        }
                        b'_' | b'X' | b'^' => {
                            self.c1 = false;
                            self.str_kind = b;
                            self.st = St::Str;
                            self.apc = Apc::Identify;
                            return;
                        }
                        _ => {}
                    }
                }
                self.st = St::Ground;
                self.esc_dispatch(b);
            }
        }
    }

    fn csi_byte(&mut self, b: u8) {
        match b {
            // Parameter bytes after an intermediate make the sequence invalid.
            b'0'..=b';' if self.ni > 0 => self.st = St::CsiIgnore,
            b'0'..=b'9' => {
                let p = &mut self.params[self.np];
                *p = p.saturating_mul(10).saturating_add((b - b'0') as u16);
                self.have_param = true;
                self.trail_sep = false;
            }
            b';' | b':' => {
                if b == b':' {
                    self.colon |= 1 << self.np;
                }
                self.have_param = true;
                self.trail_sep = true;
                if self.np < 31 {
                    self.np += 1;
                    self.params[self.np] = 0;
                }
            }
            b'<'..=b'?' => {
                if !self.have_param && self.private == 0 && self.ni == 0 {
                    self.private = b;
                } else {
                    self.st = St::CsiIgnore;
                }
            }
            0x20..=0x2f => {
                if self.ni < 2 {
                    self.inter[self.ni] = b;
                    self.ni += 1;
                } else {
                    self.st = St::CsiIgnore;
                }
            }
            0x40..=0x7e => {
                if self.have_param {
                    self.np += 1;
                } else {
                    self.np = 0;
                }
                self.st = St::Ground;
                self.csi_dispatch(b);
            }
            0x1b => {
                self.st = St::Esc;
                self.ni = 0;
            }
            0x18 | 0x1a => self.st = St::Ground,
            0x00..=0x1f => self.control(b),
            _ => {}
        }
    }

    #[inline]
    fn p(&self, i: usize, d: u16) -> u16 {
        if i < self.np && self.params[i] != 0 {
            self.params[i]
        } else {
            d
        }
    }
    #[inline]
    fn praw(&self, i: usize) -> u16 {
        if i < self.np {
            self.params[i]
        } else {
            0
        }
    }

    fn reply(&mut self, s: &str) {
        self.out.push(s.as_bytes().to_vec());
    }

    // ------------------------------------------------ controls

    fn control(&mut self, b: u8) {
        match b {
            0x07 => self.bell = self.bell.saturating_add(1),
            // From a pending wrap, BS still moves one column left (Ghostty).
            0x08 => self.cursor_left(1),
            0x09 => self.tab(1),
            0x0a..=0x0c => {
                self.index();
                if self.mode(MD_LNM) {
                    self.cr();
                }
            }
            0x0d => self.cr(),
            0x0e => cur!(self).cs.gl = 1,
            0x0f => cur!(self).cs.gl = 0,
            0x1b => {
                self.st = St::Esc;
                self.ni = 0;
            }
            _ => {}
        }
    }

    fn cr(&mut self) {
        // In origin mode Ghostty always returns to the left margin.
        let l = if self.mode(MD_ORIGIN) || cur!(self).x >= self.left {
            self.left
        } else {
            0
        };
        let c = &mut cur!(self);
        c.x = l;
        c.pending = false;
    }

    fn tab(&mut self, n: u16) {
        for _ in 0..n {
            // Ghostty's horizontalTab stops at the right margin and does not
            // move a cursor that is already past it.
            let lim = self.right;
            let mut x = cur!(self).x;
            while x < lim {
                x += 1;
                if self.tabs[x as usize] {
                    break;
                }
            }
            cur!(self).x = x;
        }
    }

    fn back_tab(&mut self, n: u16) {
        for _ in 0..n {
            let mut x = cur!(self).x;
            // Ghostty's horizontalTabBack only stops at the left margin in
            // origin mode.
            let lim = if self.mode(MD_ORIGIN) { self.left } else { 0 };
            while x > lim {
                x -= 1;
                if self.tabs[x as usize] {
                    break;
                }
            }
            cur!(self).x = x;
        }
        // Ghostty moves with Screen.cursorLeft here, which keeps a pending wrap.
    }

    // ------------------------------------------------ printing

    fn print_ascii(&mut self, run: &[u8]) {
        // Fast path when nothing unusual is active.
        let simple = !self.mode(MD_INSERT)
            && {
                let cs = cur!(self).cs;
                cs.ss.is_none() && cs.g[cs.gl as usize] == 0
            }
            && self.right == self.cols - 1
            && cur!(self).x < self.cols;
        if !simple {
            for &b in run {
                self.print(b as u32);
            }
            return;
        }
        let wrap = self.mode(MD_WRAP);
        let cols = self.cols as usize;
        let n = run.len();
        let mut k = 0;
        while k < n {
            if cur!(self).pending {
                if wrap {
                    self.print_wrap();
                } else {
                    self.print(run[k] as u32);
                    k += 1;
                    continue;
                }
            }
            let (x, y, pen, link, prot) = {
                let c = cur!(self);
                (
                    c.x as usize,
                    c.y,
                    c.pen_id,
                    c.link,
                    if c.protected { PROT } else { 0 },
                )
            };
            let row = self.arow(y);
            if row.cells.len() < cols {
                row.fit(cols);
            }
            let mut xx = x;
            let mut slow = false;
            let mut last = false;
            loop {
                let old = row.cells[xx];
                if old.wide() != W_NARROW || old.has_gr() {
                    slow = true;
                    break;
                }
                let mut cell = Cell::mk(run[k] as u32, W_NARROW, pen, link);
                cell.c |= prot;
                row.cells[xx] = cell;
                k += 1;
                if xx == cols - 1 {
                    last = true;
                    break;
                }
                xx += 1;
                if k == n {
                    break;
                }
            }
            if k > 0 {
                self.prev_char = run[k - 1] as u32;
            }
            let c = &mut cur!(self);
            c.x = xx as u16;
            if last {
                c.pending = true;
            }
            if slow {
                self.print(run[k] as u32);
                k += 1;
            }
        }
    }

    pub fn print(&mut self, c: u32) {
        let right_limit = if cur!(self).x > self.right {
            self.cols
        } else {
            self.right + 1
        };
        if c > 255 && self.mode(MD_GRAPHEME) && cur!(self).x > 0 {
            if self.print_grapheme(c, right_limit) {
                return;
            }
        }
        let width = if c <= 0xFF { 1 } else { cp_width(c) };
        if width == 0 {
            if self.mode(MD_GRAPHEME) {
                return;
            }
            let cu = cur!(self);
            let left: u16 = if self.mode(MD_WRAP) && cu.pending {
                0
            } else {
                1
            };
            if cu.x == 0 && left == 1 {
                return;
            }
            let mut px = cu.x - left;
            if self.arow_ro(cu.y).cell(px as usize).wide() == W_TAIL && px > 0 {
                px -= 1;
            }
            let prev = self.arow_ro(cu.y).cell(px as usize);
            if prev.cp() == 0 {
                return;
            }
            // Without grapheme clustering a variation selector only attaches
            // to an Extended_Pictographic base (Ghostty).
            if (c == 0xFE0F || c == 0xFE0E) && !is_plain_extended_pictographic(prev.cp()) {
                return;
            }
            self.arow(cu.y).push_gr(px as usize, c);
            return;
        }
        self.prev_char = c;
        if cur!(self).pending && self.mode(MD_WRAP) {
            self.print_wrap();
        }
        if self.mode(MD_INSERT) && cur!(self).x + (width as u16) < self.cols {
            self.insert_blanks(width as u16);
        }
        if width == 1 {
            self.print_cell(c, W_NARROW);
        } else if right_limit - self.left > 1 {
            if cur!(self).x == right_limit - 1 {
                if !self.mode(MD_WRAP) {
                    return;
                }
                if right_limit == self.cols {
                    let y = cur!(self).y;
                    self.arow(y).flags |= RF_WRAP;
                    self.print_cell(0, W_HEAD);
                } else {
                    self.print_cell(0, W_NARROW);
                }
                self.print_wrap();
            }
            self.print_cell(c, W_WIDE);
            cur!(self).x += 1;
            self.print_cell(0, W_TAIL);
        } else {
            self.print_cell(0, W_NARROW);
        }
        let cu = &mut cur!(self);
        if cu.x == right_limit - 1 {
            cu.pending = true;
        } else {
            cu.x += 1;
        }
    }

    /// Returns true when `c` was consumed as part of the previous grapheme.
    fn print_grapheme(&mut self, c: u32, right_limit: u16) -> bool {
        let cu = cur!(self);
        let left: u16 = if self.mode(MD_WRAP) {
            (!cu.pending) as u16
        } else if cu.x != right_limit - 1 {
            1
        } else {
            (self.arow_ro(cu.y).cell(cu.x as usize).cp() == 0) as u16
        };
        let mut left = left;
        let mut px = cu.x - left;
        if self.arow_ro(cu.y).cell(px as usize).wide() == W_TAIL {
            if px == 0 {
                return false;
            }
            px -= 1;
            left += 1;
        }
        let row = self.arow_ro(cu.y);
        let prev = row.cell(px as usize);
        if prev.cp() == 0 {
            return false;
        }
        let mut cps: [u32; 16] = [0; 16];
        let mut ncp = 0;
        cps[0] = prev.cp();
        ncp += 1;
        let extra = row.extra(px as usize);
        let mut big: Vec<u32> = Vec::new();
        let slice: &[u32] = if extra.len() < 16 {
            for &e in extra {
                cps[ncp] = e;
                ncp += 1;
            }
            &cps[..ncp]
        } else {
            big.push(prev.cp());
            big.extend_from_slice(extra);
            &big
        };
        let last = *slice.last().unwrap_or(&0);
        let mut scratch = std::mem::take(&mut self.scratch);
        let brk = is_break(&mut scratch, slice, c);
        self.scratch = scratch;
        if brk {
            return false;
        }
        let y = cu.y;
        let (mut gy, mut gx) = (y, px);
        match width_effect(last, c) {
            Effect::Ignore => return true,
            Effect::Wide => {
                if prev.wide() != W_WIDE {
                    if px == right_limit - 1 {
                        if !self.mode(MD_WRAP) {
                            return true;
                        }
                        let row_wrap = right_limit == self.cols;
                        let moved: Vec<u32> = self.arow_ro(y).extra(px as usize).to_vec();
                        {
                            let (pen, link) = (cur!(self).pen_id, cur!(self).link);
                            let prot = if cur!(self).protected { PROT } else { 0 };
                            let r = self.arow(y);
                            if row_wrap {
                                r.flags |= RF_WRAP;
                            }
                            r.clear_gr(px as usize);
                            let w = if row_wrap { W_HEAD } else { W_NARROW };
                            let cell = &mut r.cells[px as usize];
                            // Ghostty prints the head with the current pen, but
                            // a cell with graphemes only loses its content.
                            *cell = if moved.is_empty() {
                                let mut c = Cell::mk(0, w, pen, link);
                                c.c |= prot;
                                c
                            } else {
                                let mut c = Cell {
                                    c: cell.c & PROT,
                                    ..*cell
                                };
                                c.set_wide(w);
                                c
                            };
                            if w == W_NARROW {
                                // A styled blank, not a BCE background.
                                cell.set_narrow_blank();
                            }
                        }
                        cur!(self).x = px;
                        cur!(self).pending = false;
                        self.print_wrap();
                        self.print_cell(prev.cp(), W_WIDE);
                        let (nx, ny) = (cur!(self).x, cur!(self).y);
                        if !moved.is_empty() {
                            self.arow(ny).set_gr(nx as usize, &moved);
                        }
                        let _ = px;
                        gy = ny;
                        gx = nx;
                    } else {
                        let r = self.arow(y);
                        r.cells[px as usize].set_wide(W_WIDE);
                        cur!(self).x = px;
                    }
                    cur!(self).x += 1;
                    self.print_cell(0, W_TAIL);
                    let cu = &mut cur!(self);
                    // Ghostty leaves a pending wrap set here: after a resize
                    // keeps it, the next print still wraps.
                    if cu.x == right_limit - 1 {
                        cu.pending = true;
                    } else {
                        cu.x += 1;
                    }
                }
            }
            Effect::Narrow => {
                if prev.wide() == W_WIDE {
                    let cols = self.cols;
                    let r = self.arow(y);
                    r.cells[px as usize].set_wide(W_NARROW);
                    if px < cols - 1 {
                        r.cells[px as usize + 1].set_narrow_blank();
                    }
                    let cu = &mut cur!(self);
                    cu.pending = false;
                    cu.x = (px + 1).min(right_limit - 1);
                }
            }
            Effect::NoChange => {}
        }
        let _ = left;
        self.arow(gy).push_gr(gx as usize, c);
        true
    }

    fn print_cell(&mut self, c: u32, wide: u8) {
        let cu = cur!(self);
        let c = {
            let key = match cu.cs.ss {
                Some(k) => {
                    cur!(self).cs.ss = None;
                    k
                }
                None => cu.cs.gl,
            };
            match cu.cs.g[key as usize & 3] {
                1 if (0x5f..0x7f).contains(&c) => DEC_SPECIAL[(c - 0x5f) as usize] as u32,
                2 if c == b'#' as u32 => 0xA3,
                1 | 2 if c > 0xff => ' ' as u32,
                _ => c,
            }
        };
        let cols = self.cols as usize;
        let x = cu.x as usize;
        let (pen, link) = (cu.pen_id, cu.link);
        let mut row = self.arow(cu.y);
        if x >= row.cells.len() {
            row.fit(cols);
        }
        let old = row.cells[x];
        // Ghostty: replacing either half of a wide char that starts in the
        // first two columns may orphan a spacer head on the row above.
        let breaks_col0_wide = x <= 1
            && ((old.wide() == W_WIDE && wide != W_WIDE && x + 1 < cols)
                || (old.wide() == W_TAIL && wide != W_TAIL));
        if old.wide() != wide && matches!(old.wide(), W_WIDE | W_TAIL) {
            // Splitting a wide char clears its other half with the
            // background color (BCE), as Ghostty does. Only this rare case
            // builds that cell and looks the row up again.
            let blank = self.blank_cell();
            row = self.arow(cu.y);
            if old.wide() == W_WIDE {
                if x + 1 < cols {
                    row.cells[x + 1] = blank;
                    row.clear_gr(x + 1);
                }
            } else if x > 0 {
                row.cells[x - 1] = blank;
                row.clear_gr(x - 1);
            }
        }
        if old.has_gr() {
            row.clear_gr(x);
        }
        let mut cell = Cell::mk(c, wide, pen, link);
        if c == 0 && wide == W_NARROW {
            // A printed blank (wide char wrapping inside a right margin)
            // carries the pen's style, not a BCE background (Ghostty's
            // printCell(0, .narrow)).
            cell.set_narrow_blank();
        }
        if cu.protected {
            cell.c |= PROT;
        }
        row.cells[x] = cell;
        if breaks_col0_wide {
            self.clear_spacer_head_above(cu.y);
        }
    }

    /// When the wide char at column 0 of row y goes away, the spacer head
    /// left at the end of the row above (where it didn't fit) becomes a plain
    /// blank, as in Ghostty.
    /// The row above active row y, which for row 0 is the last history row
    /// (Ghostty moves up by page pin).
    fn row_above(&mut self, y: u16) -> Option<&mut Row> {
        self.ver += 1;
        let v = self.ver;
        let rows = self.rows as usize;
        let s = &mut self.scr[self.alt as usize];
        let i = (s.lines.len() - rows + y as usize).checked_sub(1)?;
        let r = &mut s.lines[i];
        r.ver = v;
        Some(r)
    }

    fn row_above_ends_in_head(&self, y: u16) -> bool {
        let rows = self.rows as usize;
        let s = &self.scr[self.alt as usize];
        (s.lines.len() - rows + y as usize)
            .checked_sub(1)
            .and_then(|i| s.lines[i].cells.get(self.cols as usize - 1))
            .is_some_and(|c| c.wide() == W_HEAD)
    }

    /// The print path's version: Ghostty checks cursor.y > 0 here, so unlike
    /// splitCellBoundary it never reaches into history.
    fn clear_spacer_head_above(&mut self, y: u16) {
        if y == 0 || !self.row_above_ends_in_head(y) {
            return;
        }
        let last = self.cols as usize - 1;
        if let Some(r) = self.row_above(y) {
            // Ghostty only turns the head narrow; its style stays.
            r.cells[last].set_narrow_blank();
        }
    }

    /// Ghostty's splitCellBoundary: an edit boundary at column x clears, with
    /// the BCE blank, a wide char straddling it; at the screen edge the spacer
    /// head of a wrapped row; and near column 0 of a continuation row whose
    /// wide char started there, the spacer head on the row above.
    fn split_cell_boundary(&mut self, y: u16, x: usize) {
        let cols = self.cols as usize;
        let wide_at = |row: &Row, x: usize| row.cells.get(x).map_or(W_NARROW, |c| c.wide());
        if x >= cols {
            let row = self.arow_ro(y);
            if row.wrap() && wide_at(row, cols - 1) == W_HEAD {
                let fill = self.blank_cell();
                let r = self.arow(y);
                r.cells[cols - 1] = fill;
                r.clear_gr(cols - 1);
            }
            return;
        }
        if x <= 1 {
            let row = self.arow_ro(y);
            if row.cont() && wide_at(row, 0) == W_WIDE && self.row_above_ends_in_head(y) {
                let fill = self.blank_cell();
                if let Some(r) = self.row_above(y) {
                    r.cells[cols - 1] = fill;
                    r.clear_gr(cols - 1);
                }
            }
        }
        if x > 0 && wide_at(self.arow_ro(y), x - 1) == W_WIDE {
            let fill = self.blank_cell();
            let r = self.arow(y);
            r.fit(cols);
            for i in [x - 1, x] {
                r.cells[i] = fill;
                r.clear_gr(i);
            }
        }
    }

    fn print_wrap(&mut self) {
        // Like Ghostty, only a wrap from the screen's last column is a soft
        // wrap; wrapping at a right margin or after a back-tab moved the
        // cursor off the edge just moves to the next line.
        let (x, y) = (cur!(self).x, cur!(self).y);
        let mark = x == self.cols - 1;
        if mark {
            self.arow(y).flags |= RF_WRAP;
        }
        // A soft wrap keeps the semantic content, even input that ends at
        // the end of the line (Ghostty restores it after the index).
        let scr = self.alt as usize;
        let sem = (self.scr[scr].sem, self.scr[scr].sem_eol);
        self.index();
        (self.scr[scr].sem, self.scr[scr].sem_eol) = sem;
        let l = self.left;
        let y2 = cur!(self).y;
        if mark {
            self.arow(y2).flags |= RF_CONT;
        }
        let c = &mut cur!(self);
        c.x = l;
        c.pending = false;
    }

    // ------------------------------------------------ scrolling

    pub fn index(&mut self) {
        cur!(self).pending = false;
        let y = cur!(self).y;
        if y == self.bot {
            let x = cur!(self).x;
            if x >= self.left && x <= self.right {
                let k = self.kitty_scroll_begin(-1, self.kitty_scroll_up_op());
                self.scroll_up(1);
                self.kitty_scroll_end(k);
            }
        } else if y < self.rows - 1 {
            cur!(self).y += 1;
        }
        // Ghostty: input that ends at the end of the line becomes output;
        // otherwise a new line at a prompt or input is a continuation.
        let scr = &mut self.scr[self.alt as usize];
        if scr.sem != SEM_OUTPUT {
            if scr.sem_eol {
                scr.sem = SEM_OUTPUT;
                scr.sem_eol = false;
            } else {
                let y = cur!(self).y;
                let r = self.arow(y);
                r.flags = (r.flags & !RF_PROMPT_ANY) | RF_PROMPT_CONT;
            }
        }
    }

    fn reverse_index(&mut self) {
        let y = cur!(self).y;
        if y == self.top {
            // Scrolling keeps a pending wrap; moving up clears it (Ghostty).
            let x = cur!(self).x;
            if x >= self.left && x <= self.right {
                let k = self.kitty_scroll_begin(1, ScrollOp::InPlace);
                self.scroll_down_region(self.top, 1);
                self.kitty_scroll_end(k);
            }
        } else {
            if y > 0 {
                cur!(self).y -= 1;
            }
            cur!(self).pending = false;
        }
    }

    fn full_width(&self) -> bool {
        self.left == 0 && self.right == self.cols - 1
    }

    fn new_row(&mut self) -> Row {
        let fill = self.blank_cell();
        self.ver += 1;
        Row::new(self.cols as usize, fill, self.ver)
    }

    /// Scroll the scroll region up by n (content moves up). A full-width region
    /// starting at the top row pushes into history even when its bottom margin
    /// is above the last row; rows below the region stay put (as Ghostty).
    pub fn scroll_up(&mut self, n: u16) {
        let n = n.min(self.bot - self.top + 1);
        if self.top == 0 && self.full_width() {
            for _ in 0..n {
                self.push_line(self.bot);
            }
            return;
        }
        self.delete_lines_at(self.top, n, false);
    }

    /// Move the top active row into history (primary screen) and insert a blank
    /// row below active row `bot`. Row flags travel with their rows.
    fn push_line(&mut self, bot: u16) {
        let fill = self.blank_cell();
        self.push_line_with(bot, fill);
    }

    /// ED 22 on a screen without scrollback: the top row stays as history
    /// (Ghostty's page keeps it although the screen has no scrollback).
    /// History is capped near the capacity of Ghostty's first page, where it
    /// would start pruning.
    fn push_page_history(&mut self) {
        let cols = self.cols as usize;
        self.ver += 1;
        let v = self.ver;
        // std_capacity (215x215) grid bytes over the bytes of one row.
        let cap = (371_520 / (8 + 8 * cols)).max(self.rows as usize);
        let s = &mut self.scr[self.alt as usize];
        s.lines.push_back(Row::new(cols, BLANK, v));
        while s.lines.len() > cap {
            s.lines.pop_front();
            s.rows_dropped(1, false);
        }
    }

    /// Scroll the top row into history, adding a row of `fill` at `bot`.
    fn push_line_with(&mut self, bot: u16, fill: Cell) {
        let rows = self.rows as usize;
        let cols = self.cols as usize;
        self.ver += 1;
        let v = self.ver;
        let recycle = |mut r: Row| -> Row {
            r.cells.clear();
            r.cells.resize(cols, fill);
            r.flags = 0;
            r.gr = None;
            r.ver = v;
            r
        };
        let bot = bot as usize;
        if self.alt || self.max_bytes == 0 {
            // No history: recycle the top row's buffer.
            let s = &mut self.scr[self.alt as usize];
            let base = s.lines.len() - rows;
            let r = s.lines.remove(base).unwrap_or_default();
            s.lines.insert(base + bot, recycle(r));
            return;
        }
        let s = &mut self.scr[0];
        // The top active row becomes history. It is compacted later, when idle.
        let hi = s.lines.len() - rows;
        self.hist_bytes += s.lines[hi].bytes();
        let min_hist = min_history_rows(self.cols, self.rows);
        let mut spare: Option<Row> = None;
        while self.hist_bytes > self.max_bytes && s.lines.len() + 1 - rows > min_hist {
            let Some(r) = s.lines.pop_front() else { break };
            s.rows_dropped(1, false);
            self.hist_bytes = self.hist_bytes.saturating_sub(r.bytes());
            self.compacted = self.compacted.saturating_sub(1);
            if let Some(vp) = &mut self.viewport {
                *vp = vp.saturating_sub(1);
            }
            spare = Some(r);
        }
        let row = match spare {
            Some(r) => recycle(r),
            None => Row::new(cols, fill, v),
        };
        // Inserting below the region makes the old top active row history.
        let at = s.lines.len() - rows + bot + 1;
        s.lines.insert(at, row);
    }

    /// Compact up to `budget` cold scrollback rows. Returns true when no
    /// uncompacted history remains.
    pub fn compress_step(&mut self, budget: usize) -> bool {
        let rows = self.rows as usize;
        let s = &mut self.scr[0];
        let base = s.lines.len() - rows;
        let start = self.compacted.min(base);
        let end = (start + budget).min(base);
        for i in start..end {
            let r = &mut s.lines[i];
            let before = r.bytes();
            r.trim();
            self.hist_bytes = self.hist_bytes.saturating_sub(before - r.bytes());
        }
        self.compacted = end;
        end >= base
    }

    /// Delete n lines at active row y within the scroll region. With
    /// `clear_wrap`, the rows that shift up lose their wrap and continuation
    /// flags (DL, CSI S below the top row); index scrolling keeps them.
    fn delete_lines_at(&mut self, y: u16, n: u16, clear_wrap: bool) {
        let n = n.min(self.bot - y + 1);
        if n == 0 {
            return;
        }
        let rows = self.rows as usize;
        // An index in a full-width region rotates rows (Ghostty's
        // cursorScrollRegionUp); DL and margin scrolls go through deleteLines.
        if clear_wrap || !self.full_width() {
            self.rows_will_be_shifted(y, self.bot);
        }
        if clear_wrap && self.full_width() {
            self.clear_wrap_flags(y + n, self.bot);
        }
        if self.full_width() {
            for _ in 0..n {
                let r = self.new_row();
                let s = &mut self.scr[self.alt as usize];
                let base = s.lines.len() - rows;
                s.lines.remove(base + y as usize);
                s.lines.insert(base + self.bot as usize, r);
            }
            return;
        }
        let (l, rr) = (self.left as usize, self.right as usize + 1);
        let fill = self.blank_cell();
        for yy in y..=self.bot {
            let src = yy + n;
            self.move_span(yy, (src <= self.bot).then_some(src), l, rr, fill);
        }
    }

    /// Copy columns [l, rr) of active row `src` (or `fill` when None) onto
    /// row `dst`, graphemes included.
    fn move_span(&mut self, dst: u16, src: Option<u16>, l: usize, rr: usize, fill: Cell) {
        let (cells, gr): (Vec<Cell>, Vec<(u16, Box<[u32]>)>) = match src {
            Some(src) => {
                let r = self.arow_ro(src);
                let gr =
                    r.gr.iter()
                        .flat_map(|g| g.iter())
                        .filter(|(x, _)| (l..rr).contains(&(*x as usize)))
                        .cloned()
                        .collect();
                (r.cells[l..rr].to_vec(), gr)
            }
            None => (vec![fill; rr - l], Vec::new()),
        };
        let r = self.arow(dst);
        r.cells[l..rr].copy_from_slice(&cells);
        r.clear_gr_range(l, rr);
        for (x, cps) in gr {
            r.set_gr(x as usize, &cps);
        }
    }

    /// End a soft wrap at active row y: the row loses its wrap flag and the
    /// next row its continuation flag (EL 0/2, ECH, DCH in Ghostty).
    fn unwrap_row(&mut self, y: u16) {
        // Only touch rows whose flags change: arow() marks the row dirty, and
        // EL runs constantly in TUIs. Like Ghostty's cursorResetWrap, the next
        // row keeps its continuation flag unless this row was wrapped.
        if self.arow_ro(y).flags & RF_WRAP == 0 {
            return;
        }
        let last = self.cols as usize - 1;
        let fill = self.blank_cell();
        let row = self.arow(y);
        row.flags &= !RF_WRAP;
        // The spacer head of a wide char that wrapped no longer means anything
        // (Ghostty's cursorResetWrap clears it with the BCE blank).
        if row.cells.get(last).is_some_and(|c| c.wide() == W_HEAD) {
            row.cells[last] = fill;
            row.clear_gr(last);
        }
        if y + 1 < self.rows && self.arow_ro(y + 1).flags & RF_CONT != 0 {
            self.arow(y + 1).flags &= !RF_CONT;
        }
    }

    /// Ghostty's rowWillBeShifted for active rows a..=b before IL/DL move them:
    /// a spacer head no longer belongs to a wrapped wide char once the row
    /// moves, and wide chars split by the left/right margins are cleared.
    fn rows_will_be_shifted(&mut self, a: u16, b: u16) {
        let cols = self.cols as usize;
        let (l, r) = (self.left as usize, self.right as usize);
        let edge = r == cols - 1 || l < 2;
        for y in a..=b.min(self.rows - 1) {
            let row = self.arow_ro(y);
            let wide_at = |x: usize| row.cells.get(x).map_or(W_NARROW, |c| c.wide());
            let head = edge && wide_at(cols - 1) == W_HEAD;
            let split_l = l > 0 && wide_at(l) == W_TAIL;
            // A wide char in the last column without a tail (left by a
            // non-reflow shrink) is cleared too: Ghostty's tail write lands
            // in the page's spare capacity.
            let split_r = wide_at(r) == W_WIDE;
            if !(head || split_l || split_r) {
                continue;
            }
            let row = self.arow(y);
            if head {
                row.cells[cols - 1].set_narrow_blank();
            }
            for (x, tail) in [(l.wrapping_sub(1), l), (r, r + 1)]
                .into_iter()
                .zip([split_l, split_r])
                .filter_map(|(xs, on)| on.then_some(xs))
            {
                row.clear_gr(x);
                let cell = &mut row.cells[x];
                *cell = Cell { c: 0, ..*cell };
                cell.set_narrow_blank();
                if let Some(t) = row.cells.get_mut(tail) {
                    t.set_narrow_blank();
                }
            }
        }
    }

    /// Clear wrap and continuation flags on active rows a..=b.
    fn clear_wrap_flags(&mut self, a: u16, b: u16) {
        for y in a..=b.min(self.rows - 1) {
            if self.arow_ro(y).flags & (RF_WRAP | RF_CONT) != 0 {
                self.arow(y).flags &= !(RF_WRAP | RF_CONT);
            }
        }
    }

    /// Insert n blank lines at active row y within the scroll region (IL, SD,
    /// reverse index). Rows that shift down lose their wrap and continuation
    /// flags, as in Ghostty.
    fn scroll_down_region(&mut self, y: u16, n: u16) {
        let n = n.min(self.bot - y + 1);
        if n == 0 {
            return;
        }
        let rows = self.rows as usize;
        self.rows_will_be_shifted(y, self.bot);
        // Only full-width moves drop wrap flags; with left/right margins
        // the rows keep them (Ghostty).
        if y + n <= self.bot && self.full_width() {
            self.clear_wrap_flags(y, self.bot - n);
        }
        if self.full_width() {
            for _ in 0..n {
                let r = self.new_row();
                let s = &mut self.scr[self.alt as usize];
                let base = s.lines.len() - rows;
                s.lines.remove(base + self.bot as usize);
                s.lines.insert(base + y as usize, r);
            }
            return;
        }
        let (l, rr) = (self.left as usize, self.right as usize + 1);
        let fill = self.blank_cell();
        let mut yy = self.bot;
        loop {
            self.move_span(yy, (yy >= y + n).then(|| yy - n), l, rr, fill);
            if yy == y {
                break;
            }
            yy -= 1;
        }
    }

    // ------------------------------------------------ editing

    /// Clear cells [a, b) on active row y, splitting wide characters cleanly.
    fn clear_cells(&mut self, y: u16, a: usize, b: usize, fill: Cell) {
        self.clear_cells_prot(y, a, b, fill, false);
    }

    /// Clear cells [a, b) of active row y; with `prot`, protected cells stay.
    fn clear_cells_prot(&mut self, y: u16, a: usize, b: usize, fill: Cell, prot: bool) {
        let cols = self.cols as usize;
        let b = b.min(cols);
        if a >= b {
            return;
        }
        let row = self.arow(y);
        row.fit(cols);
        let mut a = a;
        let mut b = b;
        if a > 0 && row.cells[a].wide() == W_TAIL {
            a -= 1;
        }
        if b < cols && row.cells[b].wide() == W_TAIL {
            b += 1;
        }
        if prot {
            for i in a..b {
                if !row.cells[i].protected() {
                    row.cells[i] = fill;
                    row.clear_gr(i);
                }
            }
            return;
        }
        for c in &mut row.cells[a..b] {
            *c = fill;
        }
        row.clear_gr_range(a, b);
    }

    fn insert_blanks(&mut self, n: u16) {
        let cu = cur!(self);
        if cu.x < self.left || cu.x > self.right {
            return;
        }
        let x = cu.x as usize;
        let rr = self.right as usize + 1;
        let n = (n as usize).min(rr - x);
        let fill = self.blank_cell();
        let cols = self.cols as usize;
        let row = self.arow(cu.y);
        row.fit(cols);
        // A wide char split by the cursor or the right margin is cleared with
        // the BCE blank (Ghostty).
        if row.cells[x].wide() == W_TAIL && x > 0 {
            for i in [x - 1, x] {
                row.cells[i] = fill;
                row.clear_gr(i);
            }
        }
        if rr < cols && row.cells[rr - 1].wide() == W_WIDE {
            for i in [rr - 1, rr] {
                row.cells[i] = fill;
                row.clear_gr(i);
            }
        }
        // shift right
        let gr_old: Vec<(u16, Box<[u32]>)> =
            row.gr.as_ref().map(|g| (**g).clone()).unwrap_or_default();
        row.cells.copy_within(x..rr - n, x + n);
        for c in &mut row.cells[x..x + n] {
            *c = fill;
        }
        // wide split at right edge
        if row.cells[rr - 1].wide() == W_WIDE {
            row.cells[rr - 1] = fill;
        }
        let mut ng: Graphemes = Vec::new();
        for (gx, cps) in gr_old {
            let gx = gx as usize;
            if gx < x || gx >= rr {
                ng.push((gx as u16, cps));
            } else if gx + n < rr {
                ng.push(((gx + n) as u16, cps));
            }
        }
        row.gr = if ng.is_empty() {
            None
        } else {
            Some(Box::new(ng))
        };
        for i in 0..row.cells.len() {
            let has = row
                .gr
                .as_ref()
                .is_some_and(|g| g.iter().any(|(gx, _)| *gx as usize == i));
            if has {
                row.cells[i].c |= GR_BIT;
            } else {
                row.cells[i].c &= !GR_BIT;
            }
        }
        cur!(self).pending = false;
    }

    fn delete_chars(&mut self, n: u16) {
        let cu = cur!(self);
        if cu.x < self.left || cu.x > self.right {
            return;
        }
        let x = cu.x as usize;
        let rr = self.right as usize + 1;
        let n = (n as usize).min(rr - x);
        self.split_cell_boundary(cu.y, x);
        self.split_cell_boundary(cu.y, x + n);
        self.split_cell_boundary(cu.y, rr);
        let fill = self.blank_cell();
        let cols = self.cols as usize;
        let row = self.arow(cu.y);
        row.fit(cols);
        let gr_old: Graphemes = row.gr.as_ref().map(|g| (**g).clone()).unwrap_or_default();
        row.cells.copy_within(x + n..rr, x);
        for c in &mut row.cells[rr - n..rr] {
            *c = fill;
        }
        let mut ng: Graphemes = Vec::new();
        for (gx, cps) in gr_old {
            let gx = gx as usize;
            if gx < x || gx >= rr {
                ng.push((gx as u16, cps));
            } else if gx >= x + n {
                ng.push(((gx - n) as u16, cps));
            }
        }
        row.gr = if ng.is_empty() {
            None
        } else {
            Some(Box::new(ng))
        };
        for i in 0..row.cells.len() {
            let has = row
                .gr
                .as_ref()
                .is_some_and(|g| g.iter().any(|(gx, _)| *gx as usize == i));
            if has {
                row.cells[i].c |= GR_BIT;
            } else {
                row.cells[i].c &= !GR_BIT;
            }
        }
        self.unwrap_row(cu.y);
        cur!(self).pending = false;
    }

    fn erase_line(&mut self, mode: u16, selective: bool) {
        let cu = cur!(self);
        let fill = self.blank_cell();
        let cols = self.cols as usize;
        let prot = self.erase_protected(selective);
        match mode {
            0 => {
                self.clear_cells_prot(cu.y, cu.x as usize, cols, fill, prot);
                self.unwrap_row(cu.y);
            }
            1 => self.clear_cells_prot(cu.y, 0, cu.x as usize + 1, fill, prot),
            2 => {
                self.clear_cells_prot(cu.y, 0, cols, fill, prot);
                self.unwrap_row(cu.y);
            }
            // Ghostty ignores other modes entirely, keeping a pending wrap.
            _ => return,
        }
        cur!(self).pending = false;
    }

    /// Clear a whole row. With protection, protected cells and the row's
    /// flags stay (Ghostty's clearRows).
    fn clear_row_prot(&mut self, y: u16, fill: Cell, prot: bool) {
        if prot {
            self.clear_cells_prot(y, 0, self.cols as usize, fill, true);
        } else {
            self.clear_row(y, fill);
        }
    }

    fn clear_row(&mut self, y: u16, fill: Cell) {
        let cols = self.cols as usize;
        let r = self.arow(y);
        r.cells.clear();
        r.cells.resize(cols, fill);
        r.gr = None;
        r.flags = 0;
    }

    fn erase_display(&mut self, mode: u16, selective: bool) {
        let fill = self.blank_cell();
        let cu = cur!(self);
        let prot = self.erase_protected(selective);
        match mode {
            0 => {
                self.erase_line(0, selective);
                for y in cu.y + 1..self.rows {
                    self.clear_row_prot(y, fill, prot);
                }
            }
            1 => {
                self.erase_line(1, selective);
                for y in 0..cu.y {
                    self.clear_row_prot(y, fill, prot);
                }
            }
            2 => {
                if !self.alt && self.arow_ro(self.rows - 1).flags & RF_PROMPT_ANY != 0 {
                    self.scroll_clear();
                }
                for y in 0..self.rows {
                    self.clear_row_prot(y, fill, prot);
                }
                cur!(self).pending = false;
                self.kitty_clear_screen();
                self.full_ver += 1;
            }
            // Scroll the screen contents into history, then the rows are blank.
            // Ghostty scrolls the rows with text away on both screens; the alt
            // screen just has no history to keep them in.
            22 => {
                self.scroll_clear();
                cur!(self).pending = false;
                self.kitty_clear_screen();
                self.full_ver += 1;
            }
            3 if self.alt => {
                let rows = self.rows as usize;
                let s = &mut self.scr[1];
                let n = s.lines.len() - rows;
                s.lines.drain(..n);
                s.rows_dropped(n, true);
                self.full_ver += 1;
            }
            3 => {
                let rows = self.rows as usize;
                let s = &mut self.scr[0];
                let n = s.lines.len() - rows;
                s.lines.drain(..n);
                s.rows_dropped(n, true);
                self.hist_bytes = 0;
                self.compacted = 0;
                self.viewport = None;
                self.full_ver += 1;
            }
            _ => {}
        }
    }

    /// Per style id, whether it only sets a background.
    fn bce_styles(&self) -> Vec<bool> {
        self.styles
            .items
            .iter()
            .map(|st| {
                st.bg != C_NONE
                    && *st
                        == Style {
                            bg: st.bg,
                            ..Default::default()
                        }
            })
            .collect()
    }

    fn scroll_clear(&mut self) {
        let bce = self.bce_styles();
        let mut last = None;
        for y in (0..self.rows).rev() {
            if !self.arow_ro(y).cells.iter().all(|c| cell_empty(c, &bce)) {
                last = Some(y);
                break;
            }
        }
        if let Some(l) = last {
            // Ghostty grows the page list here: the new rows are plain
            // blanks, not BCE fills. Without scrollback (the alt screen, or
            // history disabled) the rows still stay in Ghostty's page as
            // history until a resize or ED 3.
            for _ in 0..=l {
                if self.alt || self.max_bytes == 0 {
                    self.push_page_history();
                } else {
                    self.push_line_with(self.rows - 1, BLANK);
                }
            }
            // The cursor stays on its row, which moved up with the content;
            // if that row went into history it lands at the top-left.
            let c = &mut cur!(self);
            if c.y > l {
                c.y -= l + 1;
            } else {
                c.y = 0;
                c.x = 0;
            }
        }
    }

    // ------------------------------------------------ cursor

    fn set_cursor(&mut self, row: u16, col: u16) {
        let (top, bot, left, right) = if self.mode(MD_ORIGIN) {
            (self.top, self.bot, self.left, self.right)
        } else {
            (0, self.rows - 1, 0, self.cols - 1)
        };
        let y = (top + row.saturating_sub(1)).min(bot);
        let x = (left + col.saturating_sub(1)).min(right);
        let c = &mut cur!(self);
        c.x = x;
        c.y = y;
        c.pending = false;
    }

    fn cursor_up(&mut self, n: u16) {
        let top = if cur!(self).y >= self.top {
            self.top
        } else {
            0
        };
        let c = &mut cur!(self);
        c.y = c.y.saturating_sub(n).max(top);
        c.pending = false;
    }
    fn cursor_down(&mut self, n: u16) {
        let bot = if cur!(self).y <= self.bot {
            self.bot
        } else {
            self.rows - 1
        };
        let c = &mut cur!(self);
        c.y = (c.y.saturating_add(n)).min(bot);
        c.pending = false;
    }
    // Ghostty: without reverse wrap the cursor ignores the left margin; with
    // mode 45 it wraps onto soft-wrapped rows above, and with mode 1045 it
    // wraps across every row and from the top margin to the bottom one.
    fn cursor_left(&mut self, n: u16) {
        let mut count = n.max(1);
        let ext = self.mode(MD_REVWRAP_EXT);
        if !self.mode(MD_WRAP) || !(ext || self.mode(MD_REVWRAP)) {
            let c = &mut cur!(self);
            c.x = c.x.saturating_sub(count);
            c.pending = false;
            return;
        }
        if cur!(self).pending {
            count -= 1;
            cur!(self).pending = false;
        }
        let (top, bot, right) = (self.top, self.bot, self.right);
        let left = if cur!(self).x < self.left {
            0
        } else {
            self.left
        };
        if !ext && cur!(self).x == left && cur!(self).y <= top {
            let c = &mut cur!(self);
            c.x = left;
            c.y = top;
            return;
        }
        loop {
            let c = &mut cur!(self);
            let amount = (c.x - left).min(count);
            count -= amount;
            c.x -= amount;
            if count == 0 {
                break;
            }
            if c.y == top {
                if !ext {
                    break;
                }
                c.x = right;
                c.y = bot;
                count -= 1;
                continue;
            }
            if c.y == 0 {
                break;
            }
            let y = c.y;
            if !ext && !self.arow_ro(y - 1).wrap() {
                break;
            }
            let c = &mut cur!(self);
            c.x = right;
            c.y = y - 1;
            count -= 1;
        }
    }
    fn cursor_right(&mut self, n: u16) {
        let r = if cur!(self).x <= self.right {
            self.right
        } else {
            self.cols - 1
        };
        let c = &mut cur!(self);
        c.x = c.x.saturating_add(n).min(r);
        c.pending = false;
    }

    fn save_cursor(&mut self) {
        let mut c = cur!(self);
        c.origin = self.mode(MD_ORIGIN);
        self.scr[self.alt as usize].saved = Some(c);
    }
    fn restore_cursor(&mut self) {
        let s = self.scr[self.alt as usize].saved;
        match s {
            Some(mut c) => {
                c.x = c.x.min(self.cols - 1);
                c.y = c.y.min(self.rows - 1);
                if c.origin {
                    self.modes |= MD_ORIGIN;
                } else {
                    self.modes &= !MD_ORIGIN;
                }
                // The hyperlink is not part of the saved cursor (Ghostty).
                c.link = cur!(self).link;
                cur!(self) = c;
            }
            None => {
                self.modes &= !MD_ORIGIN;
                let c = &mut cur!(self);
                c.x = 0;
                c.y = 0;
                c.pending = false;
                c.pen = Style::default();
                c.pen_id = 0;
                c.cs = Charset::default();
                c.protected = false;
            }
        }
    }

    // ------------------------------------------------ modes

    fn switch_screen(&mut self, to_alt: bool) {
        if self.alt == to_alt {
            return;
        }
        // Switching screens always ends the hyperlink (Ghostty).
        cur!(self).link = 0;
        // The screen being left keeps its cursor shape; the new one copies it.
        self.other_cursor_style = self.cursor_style;
        if to_alt && !self.alt_made {
            self.alt_made = true;
            self.scr[1].cap_cols = self.cols;
            // Ghostty creates the alternate screen with the primary's kitty
            // limits.
            let p = &self.scr[0].gfx;
            self.scr[1].gfx = kitty::Storage::new(p.total_limit, p.limits.clone());
        }
        let c = cur!(self);
        let sem = (
            self.scr[self.alt as usize].sem,
            self.scr[self.alt as usize].sem_eol,
        );
        self.alt = to_alt;
        (
            self.scr[to_alt as usize].sem,
            self.scr[to_alt as usize].sem_eol,
        ) = sem;
        let d = &mut cur!(self);
        d.x = c.x;
        d.y = c.y;
        d.pending = c.pending;
        d.pen = c.pen;
        d.pen_id = c.pen_id;
        d.link = 0;
        d.cs = c.cs;
        d.protected = c.protected;
        self.full_ver += 1;
    }

    /// Clear the alternate screen with the BCE blank of the alternate
    /// screen's own cursor (Ghostty erases before any cursor copy).
    fn clear_alt(&mut self) {
        let rows = self.rows;
        let was = self.alt;
        self.alt = true;
        let fill = self.blank_cell();
        // An ED 2 on the alternate screen: ISO protection holds.
        let prot = self.erase_protected(false);
        for y in 0..rows {
            self.clear_row_prot(y, fill, prot);
        }
        self.alt = was;
    }

    pub fn set_mode(&mut self, mode: u16, ansi: bool, on: bool) -> bool {
        let Some(bit) = mode_bit(mode, ansi) else {
            return false;
        };
        let m = 1u64 << bit;
        if !ansi {
            match mode {
                5 => {
                    if self.mode(m) != on {
                        self.full_ver += 1;
                    }
                }
                6 => {
                    if on {
                        self.modes |= m;
                    } else {
                        self.modes &= !m;
                    }
                    self.set_cursor(1, 1);
                    return true;
                }
                9 | 1000 | 1002 | 1003 => {
                    let ev = match mode {
                        9 => MouseEventMode::X10,
                        1000 => MouseEventMode::Normal,
                        1002 => MouseEventMode::Button,
                        _ => MouseEventMode::Any,
                    };
                    if on {
                        self.mouse_event = ev;
                    } else if self.mouse_event == ev {
                        self.mouse_event = MouseEventMode::None;
                    }
                }
                1005 | 1006 | 1015 | 1016 => {
                    let f = match mode {
                        1005 => MouseFormat::Utf8,
                        1006 => MouseFormat::Sgr,
                        1015 => MouseFormat::Urxvt,
                        _ => MouseFormat::SgrPixels,
                    };
                    if on {
                        self.mouse_format = f;
                    } else if self.mouse_format == f {
                        self.mouse_format = MouseFormat::X10;
                    }
                }
                47 => self.switch_screen(on),
                1047 => {
                    if on {
                        self.switch_screen(true);
                    } else {
                        if self.alt {
                            // The clear drops the pending wrap before the
                            // cursor is copied to the primary screen.
                            self.clear_alt();
                            cur!(self).pending = false;
                        }
                        self.switch_screen(false);
                    }
                }
                1048 => {
                    if on {
                        self.save_cursor();
                    } else {
                        self.restore_cursor();
                    }
                }
                // Like Ghostty, 1049 is not idempotent: set always saves the
                // cursor and clears the alternate screen, reset always
                // restores the primary screen's saved cursor. The clear drops
                // the pending wrap, which survives only when the cursor is
                // copied from the primary screen afterwards.
                1049 => {
                    if on {
                        self.save_cursor();
                        if self.alt {
                            cur!(self).pending = false;
                        }
                        self.clear_alt();
                        self.switch_screen(true);
                    } else {
                        // Leaving with 1049 copies no cursor, so the primary
                        // screen gets its own cursor shape back.
                        if self.alt {
                            let own = self.other_cursor_style;
                            let sem = (self.scr[0].sem, self.scr[0].sem_eol);
                            self.switch_screen(false);
                            self.cursor_style = own;
                            (self.scr[0].sem, self.scr[0].sem_eol) = sem;
                        }
                        self.restore_cursor();
                    }
                }
                69 => {
                    if !on {
                        self.left = 0;
                        self.right = self.cols - 1;
                    }
                }
                2048 => {
                    if on {
                        self.modes |= m;
                        self.inband_size_report();
                        return true;
                    }
                }
                3 => {
                    // DECCOLM (Ghostty's deccolm): without mode 40 it only
                    // stays reset; with it the terminal becomes 132 or 80
                    // columns wide, is cleared, and the cursor goes home.
                    if !self.mode(dbit(40)) {
                        self.modes &= !m;
                        return true;
                    }
                    if on {
                        self.modes |= m;
                    } else {
                        self.modes &= !m;
                    }
                    self.resize(if on { 132 } else { 80 }, self.rows);
                    self.erase_display(2, false);
                    self.set_cursor(1, 1);
                    return true;
                }
                2033 if on => {
                    // Enabling always reports visibility. The server does not
                    // track pane visibility, so like upstream the pane is
                    // reported as potentially visible.
                    self.modes |= m;
                    self.reply(VISIBILITY_REPORT);
                    return true;
                }
                _ => {}
            }
        }
        if on {
            self.modes |= m;
        } else {
            self.modes &= !m;
        }
        true
    }

    pub fn get_mode(&self, mode: u16, ansi: bool) -> Option<bool> {
        mode_bit(mode, ansi).map(|b| self.modes & (1u64 << b) != 0)
    }

    pub fn inband_size_report(&mut self) {
        if self.cell_w == 0 || self.cell_h == 0 {
            return;
        }
        let s = format!(
            "\x1b[48;{};{};{};{}t",
            self.rows,
            self.cols,
            self.rows as u32 * self.cell_h,
            self.cols as u32 * self.cell_w
        );
        self.reply(&s);
    }

    // ------------------------------------------------ dispatch

    fn esc_dispatch(&mut self, b: u8) {
        if self.ni > 0 {
            let i0 = self.inter[0];
            match i0 {
                b'(' | b')' | b'*' | b'+' => {
                    let slot = (i0 - b'(') as usize;
                    let set = match b {
                        b'0' => 1,
                        b'A' => 2,
                        _ => 0,
                    };
                    cur!(self).cs.g[slot] = set;
                }
                b'#' if b == b'8' => {
                    // DECALN also resets origin mode, and the pen keeps only
                    // its colors, which the E cells take (Ghostty).
                    self.modes &= !MD_ORIGIN;
                    let old = cur!(self).pen;
                    let pen = Style {
                        fg: old.fg,
                        bg: old.bg,
                        ..Style::default()
                    };
                    let pen_id = self.intern_style(&pen);
                    cur!(self).pen = pen;
                    cur!(self).pen_id = pen_id;
                    for y in 0..self.rows {
                        let cols = self.cols as usize;
                        let r = self.arow(y);
                        r.cells.clear();
                        r.cells
                            .resize(cols, Cell::mk('E' as u32, W_NARROW, pen_id, 0));
                        r.gr = None;
                        r.flags = 0;
                    }
                    self.top = 0;
                    self.bot = self.rows - 1;
                    self.left = 0;
                    self.right = self.cols - 1;
                    let c = &mut cur!(self);
                    c.x = 0;
                    c.y = 0;
                    c.pending = false;
                }
                _ => {}
            }
            return;
        }
        match b {
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'D' => self.index(),
            b'E' => {
                self.index();
                self.cr();
            }
            b'M' => self.reverse_index(),
            b'H' => {
                let x = cur!(self).x as usize;
                self.tabs[x] = true;
            }
            b'c' => self.full_reset(),
            b'=' => self.modes |= MD_KEYPAD,
            b'>' => self.modes &= !MD_KEYPAD,
            b'N' => cur!(self).cs.ss = Some(2),
            b'O' => cur!(self).cs.ss = Some(3),
            b'n' => cur!(self).cs.gl = 2,
            b'o' => cur!(self).cs.gl = 3,
            b'Z' => self.reply("\x1b[?62;22c"),
            b'V' => self.set_protected(PROT_ISO),
            b'W' => self.set_protected(PROT_OFF),
            _ => {}
        }
    }

    /// DECSCA and SPA/EPA (Ghostty's setProtectedMode).
    fn set_protected(&mut self, mode: u8) {
        let s = &mut self.scr[self.alt as usize];
        s.cur.protected = mode != PROT_OFF;
        if mode != PROT_OFF {
            s.protected_mode = mode;
        }
    }

    /// Whether an erase skips protected cells: ISO protection always counts,
    /// DEC protection only for the selective (`?`) forms.
    fn erase_protected(&self, selective: bool) -> bool {
        selective || self.screen().protected_mode == PROT_ISO
    }

    pub fn full_reset(&mut self) {
        let (cols, rows, max) = (self.cols, self.rows, self.max_bytes);
        let keep = (
            std::mem::take(&mut self.out),
            self.bell,
            std::mem::take(&mut self.pwd),
            std::mem::take(&mut self.clip),
            self.cell_w,
            self.cell_h,
            self.width_px,
            self.height_px,
            self.color_scheme,
            self.default_palette,
            self.ver,
            self.full_ver,
            self.style_epoch,
            self.activity,
            (
                self.scr[0].gfx.total_limit,
                self.scr[0].gfx.limits.clone(),
                self.kitty_apc_max,
            ),
            // Ghostty's full reset leaves the palette and the dynamic colors.
            (self.palette, self.fg, self.bg, self.cursor_color),
        );
        *self = Term::new(cols, rows, max);
        // Kitty storage is emptied but keeps its limits (Ghostty).
        let (limit, limits, apc_max) = keep.14;
        self.scr[0].gfx = kitty::Storage::new(limit, limits);
        self.kitty_apc_max = apc_max;
        self.prompt_redraw = REDRAW_ALL;
        self.out = keep.0;
        self.bell = keep.1;
        self.pwd = keep.2;
        self.clip = keep.3;
        self.cell_w = keep.4;
        self.cell_h = keep.5;
        self.width_px = keep.6;
        self.height_px = keep.7;
        self.color_scheme = keep.8;
        self.default_palette = keep.9;
        (self.palette, self.fg, self.bg, self.cursor_color) = keep.15;
        // Keep versions monotonic so render diffing never confuses old rows.
        let base = keep.10 + 1;
        for (i, r) in self.all_rows_mut().enumerate() {
            r.ver = base + i as u64;
        }
        self.ver = base + 2 * rows as u64 + 2;
        self.full_ver = keep.11 + 1;
        self.style_epoch = keep.12 + 1;
        self.activity = keep.13;
    }

    fn csi_dispatch(&mut self, f: u8) {
        let pm = self.private;
        let i0 = if self.ni > 0 { self.inter[0] } else { 0 };
        // Like Ghostty: colon separators are only valid for SGR, and the
        // single-parameter commands ignore a sequence with more parameters.
        if self.colon != 0 && f != b'm' {
            return;
        }
        if self.np - usize::from(self.trail_sep) > 1
            && i0 == 0
            && (pm == 0 || (pm == b'?' && matches!(f, b'J' | b'K')))
            && b"@ABCDEFGIJKLMPSTXZabdejk`".contains(&f)
        {
            return;
        }
        // For these an explicit 0 means zero (a no-op), not the default 1.
        let count = if self.np == 0 { 1 } else { self.praw(0) };
        if count == 0 && pm == 0 && i0 == 0 && b"ILMPSTZ".contains(&f) {
            return;
        }
        match (pm, i0, f) {
            (0, 0, b'@') => self.insert_blanks(self.p(0, 1)),
            (0, 0, b'A') | (0, 0, b'k') => self.cursor_up(self.p(0, 1)),
            (0, 0, b'B') => self.cursor_down(self.p(0, 1)),
            (0, 0, b'C') => self.cursor_right(self.p(0, 1)),
            // HPR/VPR position absolutely from the current cell like Ghostty:
            // they ignore scroll margins and an explicit 0 only ends a
            // pending wrap.
            (0, 0, b'a') => {
                let c = cur!(self);
                self.set_cursor(c.y + 1, (c.x + 1).saturating_add(count));
            }
            (0, 0, b'e') => {
                let c = cur!(self);
                self.set_cursor((c.y + 1).saturating_add(count), c.x + 1);
            }
            (0, 0, b'D') | (0, 0, b'j') => self.cursor_left(self.p(0, 1)),
            (0, 0, b'E') => {
                self.cursor_down(self.p(0, 1));
                self.cr();
            }
            (0, 0, b'F') => {
                self.cursor_up(self.p(0, 1));
                self.cr();
            }
            // Like HPR/VPR, Ghostty passes the absolute row to setCursorPos,
            // which adds the origin-mode offset again.
            (0, 0, b'G') | (0, 0, b'`') => {
                let row = cur!(self).y + 1;
                self.set_cursor(row, self.p(0, 1));
            }
            (0, 0, b'H') | (0, 0, b'f') => self.set_cursor(self.p(0, 1), self.p(1, 1)),
            (0, 0, b'I') => self.tab(self.p(0, 1)),
            (0, 0, b'J') | (b'?', 0, b'J') => self.erase_display(self.praw(0), pm == b'?'),
            (0, 0, b'K') | (b'?', 0, b'K') => self.erase_line(self.praw(0), pm == b'?'),
            (0, b'"', b'q') => {
                // DECSCA: 0 and 2 end protection, 1 starts DEC protection.
                let n = self.np - usize::from(self.trail_sep);
                let mode = match (n, self.praw(0)) {
                    (0, _) | (1, 0) | (1, 2) => Some(PROT_OFF),
                    (1, 1) => Some(PROT_DEC),
                    _ => None,
                };
                if let Some(m) = mode {
                    self.set_protected(m);
                }
            }
            (0, 0, b'L') => {
                let (x, y) = (cur!(self).x, cur!(self).y);
                // Ghostty ignores IL/DL with the cursor outside the margins.
                if y >= self.top && y <= self.bot && x >= self.left && x <= self.right {
                    self.scroll_down_region(y, self.p(0, 1));
                    self.cr_margin();
                }
            }
            (0, 0, b'M') => {
                let (x, y) = (cur!(self).x, cur!(self).y);
                // Ghostty ignores IL/DL with the cursor outside the margins.
                if y >= self.top && y <= self.bot && x >= self.left && x <= self.right {
                    self.delete_lines_at(y, self.p(0, 1), true);
                    self.cr_margin();
                }
            }
            (0, 0, b'P') => self.delete_chars(self.p(0, 1)),
            (0, 0, b'S') => {
                // Ghostty scrolls into history only with scrollback or a region
                // reaching the last row; otherwise SU is deleteLines.
                let no_scrollback = self.alt || self.max_bytes == 0;
                let n = self.p(0, 1);
                let h = (self.bot - self.top + 1).min(n) as isize;
                let k = self.kitty_scroll_begin(-h, self.kitty_scroll_up_op());
                if self.top == 0
                    && self.full_width()
                    && (!no_scrollback || self.bot == self.rows - 1)
                {
                    self.scroll_up(n);
                } else {
                    self.delete_lines_at(self.top, n, true);
                }
                self.kitty_scroll_end(k);
            }
            (0, 0, b'T') => {
                let n = self.p(0, 1);
                let h = (self.bot - self.top + 1).min(n) as isize;
                let k = self.kitty_scroll_begin(h, ScrollOp::InPlace);
                self.scroll_down_region(self.top, n);
                self.kitty_scroll_end(k);
            }
            (0, 0, b'X') => {
                let cu = cur!(self);
                let fill = self.blank_cell();
                let x = cu.x as usize;
                let cols = self.cols as usize;
                let mut n = (self.p(0, 1) as usize).min(cols - x);
                // Ending on a wide char takes its tail too (Ghostty), so a
                // protected wide char is never split.
                if x + n < cols && self.arow_ro(cu.y).cell(x + n - 1).wide() == W_WIDE {
                    n += 1;
                }
                self.split_cell_boundary(cu.y, x);
                self.split_cell_boundary(cu.y, x + n);
                self.unwrap_row(cu.y);
                // ECH honors only ISO protection.
                let prot = self.erase_protected(false);
                self.clear_cells_prot(cu.y, x, x + n, fill, prot);
                cur!(self).pending = false;
            }
            (0, 0, b'Z') => self.back_tab(self.p(0, 1)),
            (0, 0, b'b') => {
                let c = self.prev_char;
                if c != 0 {
                    for _ in 0..self.p(0, 1) {
                        self.print(c);
                    }
                }
            }
            // DA1 answers whatever its parameters are, as Ghostty does.
            (0, 0, b'c') => self.reply("\x1b[?62;22c"),
            (b'>', 0, b'c') => self.reply("\x1b[>1;0;0c"),
            (b'=', 0, b'c') => self.reply("\x1bP!|00000000\x1b\\"),
            (0, 0, b'd') => {
                let col = cur!(self).x + 1;
                self.set_cursor(self.p(0, 1), col);
            }
            // TBC needs its parameter in Ghostty; a bare `CSI g` is ignored.
            (0, 0, b'g') if self.np != 1 => {}
            (0, 0, b'g') => match self.praw(0) {
                0 => {
                    let x = cur!(self).x as usize;
                    self.tabs[x] = false;
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            (0, 0, b'h') | (0, 0, b'l') | (b'?', 0, b'h') | (b'?', 0, b'l') => {
                let on = f == b'h';
                for i in 0..self.np {
                    let m = self.params[i];
                    self.set_mode(m, pm == 0, on);
                }
            }
            (0, 0, b'm') => self.sgr(),
            (b'>', 0, b'm') => {
                if self.praw(0) == 4 {
                    self.mok2 = self.np > 1 && self.params[1] == 2;
                } else if self.np == 0 {
                    self.mok2 = false;
                }
            }
            (b'>', 0, b'n') => {
                if self.praw(0) == 4 {
                    self.mok2 = false;
                }
            }
            // A trailing separator adds no parameter (Ghostty).
            (0, 0, b'n') | (b'?', 0, b'n') if self.np - usize::from(self.trail_sep) != 1 => {}
            (0, 0, b'n') => match self.praw(0) {
                5 => self.reply("\x1b[0n"),
                6 => {
                    let c = cur!(self);
                    let (y, x) = if self.mode(MD_ORIGIN) {
                        (c.y.saturating_sub(self.top), c.x.saturating_sub(self.left))
                    } else {
                        (c.y, c.x)
                    };
                    let s = format!("\x1b[{};{}R", y + 1, x + 1);
                    self.reply(&s);
                }
                _ => {}
            },
            // Ghostty answers only these two private reports (no DECXCPR).
            (b'?', 0, b'n') => match self.praw(0) {
                998 => self.reply(VISIBILITY_REPORT),
                996 => {
                    if let Some(cs) = self.color_scheme {
                        let s = format!("\x1b[?997;{cs}n");
                        self.reply(&s);
                    }
                }
                _ => {}
            },
            // DECRQM: like Ghostty, only the DEC form with exactly one
            // parameter is answered; the ANSI form gets no reply.
            (b'?', b'$', b'p') if self.np - usize::from(self.trail_sep) == 1 => {
                let m = self.praw(0);
                let st = match self.get_mode(m, false) {
                    Some(true) => 1,
                    Some(false) => 2,
                    None => 0,
                };
                self.reply(&format!("\x1b[?{m};{st}$y"));
            }
            // DECSTR is not implemented by Ghostty: soft reset is ignored.
            (0, b'!', b'p') => {}
            (0, b' ', b'q') => {
                let v = self.praw(0);
                let (style, blink) = match v {
                    0 => (0, false),
                    1 => (0, true),
                    2 => (0, false),
                    3 => (2, true),
                    4 => (2, false),
                    5 => (1, true),
                    6 => (1, false),
                    _ => return,
                };
                self.cursor_style = style;
                if blink {
                    self.modes |= MD_BLINK;
                } else {
                    self.modes &= !MD_BLINK;
                }
            }
            (b'>', 0, b'q') => self.reply("\x1bP>|goat-herdr\x1b\\"),
            (0, 0, b'r') if self.np - usize::from(self.trail_sep) > 2 => {}
            (0, 0, b'r') => {
                let top = self.p(0, 1);
                let bot = self.p(1, self.rows).min(self.rows);
                if top < bot {
                    self.top = top - 1;
                    self.bot = bot - 1;
                    self.set_cursor(1, 1);
                }
            }
            (0, 0, b's') => {
                if self.np - usize::from(self.trail_sep) > 2 {
                } else if self.mode(MD_LRMARGIN) {
                    let l = self.p(0, 1);
                    let r = self.p(1, self.cols).min(self.cols);
                    if l < r {
                        self.left = l - 1;
                        self.right = r - 1;
                        self.set_cursor(1, 1);
                    }
                } else if self.np == 0 {
                    self.save_cursor();
                }
            }
            (0, 0, b'u') => self.restore_cursor(),
            (0, 0, b't') => self.window_op(),
            (b'?', 0, b'u') => {
                let fl = self.screen().kitty_flags();
                let s = format!("\x1b[?{fl}u");
                self.reply(&s);
            }
            (b'>', 0, b'u') => {
                let fl = (self.praw(0) & 31) as u8;
                let s = &mut self.scr[self.alt as usize];
                if s.kidx + 1 >= s.kitty.len() {
                    s.kitty.copy_within(1.., 0);
                } else {
                    s.kidx += 1;
                }
                s.kitty[s.kidx] = fl;
            }
            (b'<', 0, b'u') => {
                let n = self.p(0, 1) as usize;
                let s = &mut self.scr[self.alt as usize];
                for _ in 0..n {
                    s.kitty[s.kidx] = 0;
                    if s.kidx == 0 {
                        break;
                    }
                    s.kidx -= 1;
                }
            }
            (b'=', 0, b'u') => {
                let fl = (self.praw(0) & 31) as u8;
                let mode = self.p(1, 1);
                let s = &mut self.scr[self.alt as usize];
                let c = &mut s.kitty[s.kidx];
                match mode {
                    1 => *c = fl,
                    2 => *c |= fl,
                    3 => *c &= !fl,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn cr_margin(&mut self) {
        let l = self.left;
        let c = &mut cur!(self);
        c.x = l;
        c.pending = false;
    }

    fn window_op(&mut self) {
        match self.praw(0) {
            14 => {
                if self.cell_w != 0 && self.cell_h != 0 {
                    let s = format!(
                        "\x1b[4;{};{}t",
                        self.rows as u32 * self.cell_h,
                        self.cols as u32 * self.cell_w
                    );
                    self.reply(&s);
                }
            }
            16 => {
                if self.cell_w != 0 && self.cell_h != 0 {
                    let s = format!("\x1b[6;{};{}t", self.cell_h, self.cell_w);
                    self.reply(&s);
                }
            }
            18 if self.cell_w != 0 && self.cell_h != 0 => {
                let s = format!("\x1b[8;{};{}t", self.rows, self.cols);
                self.reply(&s);
            }
            _ => {}
        }
    }

    fn sgr(&mut self) {
        let mut st = cur!(self).pen;
        if self.np == 0 {
            st = Style::default();
        }
        // A trailing empty parameter (`CSI 1 ; m`) is not a parameter in
        // Ghostty.
        let np = self.np - usize::from(self.trail_sep && self.np > 1);
        let colon = |i: usize| self.colon & (1 << i) != 0;
        let mut i = 0;
        while i < np {
            let v = self.params[i];
            let mut next = i + 1;
            // Like Ghostty, colon sub-parameters are only valid after 4, 38,
            // 48 and 58; otherwise the whole colon group is ignored.
            if colon(i) && !matches!(v, 4 | 38 | 48 | 58) {
                let mut k = i + 1;
                while k < np && colon(k) {
                    k += 1;
                }
                i = k + 1;
                continue;
            }
            match v {
                0 => st = Style::default(),
                1 => st.flags |= SF_BOLD,
                2 => st.flags |= SF_FAINT,
                3 => st.flags |= SF_ITALIC,
                4 => {
                    if !colon(i) {
                        st.uline = 1;
                    } else if i + 1 >= np {
                        // `4:` with no style: ignored.
                    } else if colon(i + 1) {
                        // `4:x:...`: an unknown colon group, ignored.
                        let mut k = i + 1;
                        while k < np && colon(k) {
                            k += 1;
                        }
                        next = k + 1;
                    } else {
                        let u = self.params[i + 1];
                        st.uline = if u <= 5 { u as u8 } else { 1 };
                        next = i + 2;
                    }
                }
                5 | 6 => st.flags |= SF_BLINK,
                7 => st.flags |= SF_INVERSE,
                8 => st.flags |= SF_INVISIBLE,
                9 => st.flags |= SF_STRIKE,
                21 => st.uline = 2,
                22 => st.flags &= !(SF_BOLD | SF_FAINT),
                23 => st.flags &= !SF_ITALIC,
                24 => st.uline = 0,
                25 => st.flags &= !SF_BLINK,
                27 => st.flags &= !SF_INVERSE,
                28 => st.flags &= !SF_INVISIBLE,
                29 => st.flags &= !SF_STRIKE,
                30..=37 => st.fg = C_PAL | (v - 30) as u32,
                38 | 48 | 58 => {
                    // Ghostty's sgr.Parser: `5` takes one index, `2` takes
                    // r;g;b (or with colons r:g:b, or a colorspace then
                    // r:g:b); anything else skips only this attribute.
                    let rgb = |r: u16, g: u16, b: u16| {
                        C_RGB
                            | ((r & 0xff) as u32) << 16
                            | ((g & 0xff) as u32) << 8
                            | (b & 0xff) as u32
                    };
                    let p = |k: usize| self.params[k];
                    let mut col = None;
                    match (np - i >= 2).then(|| p(i + 1)) {
                        Some(5) if np - i >= 3 => {
                            col = Some(C_PAL | (p(i + 2) & 0xff) as u32);
                            next = i + 3;
                        }
                        Some(2) if np - i >= 5 => {
                            if !colon(i) {
                                col = Some(rgb(p(i + 2), p(i + 3), p(i + 4)));
                                next = i + 5;
                            } else {
                                let mut count = 0;
                                while i + 1 + count < np - 1 && colon(i + 1 + count) {
                                    count += 1;
                                }
                                match count {
                                    3 => {
                                        col = Some(rgb(p(i + 2), p(i + 3), p(i + 4)));
                                        next = i + 5;
                                    }
                                    4 => {
                                        col = Some(rgb(p(i + 3), p(i + 4), p(i + 5)));
                                        next = i + 6;
                                    }
                                    _ => next = i + 2 + count,
                                }
                            }
                        }
                        _ => {}
                    }
                    if let Some(c) = col {
                        match v {
                            38 => st.fg = c,
                            48 => st.bg = c,
                            _ => st.ul = c,
                        }
                    }
                }
                39 => st.fg = C_NONE,
                40..=47 => st.bg = C_PAL | (v - 40) as u32,
                49 => st.bg = C_NONE,
                53 => st.flags |= SF_OVERLINE,
                55 => st.flags &= !SF_OVERLINE,
                59 => st.ul = C_NONE,
                90..=97 => st.fg = C_PAL | (v - 90 + 8) as u32,
                100..=107 => st.bg = C_PAL | (v - 100 + 8) as u32,
                _ => {}
            }
            i = next.max(i + 1);
        }
        let id = self.intern_style(&st);
        let c = &mut cur!(self);
        c.pen = st;
        c.pen_id = id;
    }

    // ------------------------------------------------ OSC / DCS

    fn osc_dispatch(&mut self, bel: bool) {
        if self.overflow {
            return;
        }
        let buf = std::mem::take(&mut self.buf);
        let term = if bel { "\x07" } else { "\x1b\\" };
        let (num, rest) = match buf.iter().position(|&b| b == b';') {
            Some(p) => (&buf[..p], &buf[p + 1..]),
            None => (&buf[..], &[][..]),
        };
        // Ghostty's OSC state machine takes plain decimal numbers only: no
        // sign and no leading zero.
        let canonical = !num.is_empty()
            && num.iter().all(u8::is_ascii_digit)
            && (num.len() == 1 || num[0] != b'0');
        let num: u32 = std::str::from_utf8(num)
            .ok()
            .filter(|_| canonical)
            .and_then(|s| s.parse().ok())
            .unwrap_or(u32::MAX);
        match num {
            // OSC 4/104/10-12 follow Ghostty's osc/parsers/color.zig: empty
            // fields are skipped, indexes 256-260 name special colors (which
            // have no effect), and a bad field ends a set but not a reset.
            4 => {
                let s = String::from_utf8_lossy(rest).into_owned();
                let mut it = s.split(';').filter(|t| !t.is_empty());
                let mut resp = String::new();
                while let (Some(idx), Some(spec)) = (it.next(), it.next()) {
                    let Some(idx) = zig_parse_u9(idx) else { break };
                    if idx > 260 {
                        break;
                    }
                    if spec == "?" {
                        if let Ok(i) = u8::try_from(idx) {
                            let c = self.palette[i as usize];
                            resp.push_str(&format!("\x1b]4;{i};{}{term}", rgb_report(c)));
                        }
                        continue;
                    }
                    let Some(c) = parse_color(spec) else { break };
                    if let Ok(i) = u8::try_from(idx) {
                        self.palette[i as usize] = c;
                        self.full_ver += 1;
                    }
                }
                if !resp.is_empty() {
                    self.reply(&resp);
                }
            }
            104 => {
                let s = String::from_utf8_lossy(rest).into_owned();
                let mut any = false;
                for idx in s.split(';').filter(|t| !t.is_empty()) {
                    match zig_parse_u9(idx) {
                        Some(i @ 0..=255) => {
                            self.palette[i as usize] = self.default_palette[i as usize];
                            any = true;
                        }
                        Some(256..=260) => any = true,
                        _ => {}
                    }
                }
                if !any {
                    self.palette = self.default_palette;
                }
                self.full_ver += 1;
            }
            10..=19 => {
                let s = String::from_utf8_lossy(rest).into_owned();
                let mut n = num;
                let mut resp = String::new();
                for spec in s.split(';').filter(|t| !t.is_empty()) {
                    if spec == "?" {
                        let c = match n {
                            10 => self.fg.get(),
                            11 => self.bg.get(),
                            12 => self.cursor_color.get().or(self.fg.get()),
                            _ => None,
                        };
                        if let Some(c) = c {
                            resp.push_str(&format!("\x1b]{n};{}{term}", rgb_report(c)));
                        }
                    } else {
                        let Some(c) = parse_color(spec) else { break };
                        let slot = match n {
                            10 => &mut self.fg,
                            11 => &mut self.bg,
                            12 => &mut self.cursor_color,
                            _ => {
                                n += 1;
                                continue;
                            }
                        };
                        slot.ovr = Some(c);
                        self.full_ver += 1;
                    }
                    if n == 19 {
                        break;
                    }
                    n += 1;
                }
                if !resp.is_empty() {
                    self.reply(&resp);
                }
            }
            // Resets take no arguments; only separators may follow (Ghostty).
            110..=112 if rest.iter().all(|&b| b == b';') => {
                match num {
                    110 => self.fg.ovr = None,
                    111 => self.bg.ovr = None,
                    _ => self.cursor_color.ovr = None,
                }
                self.full_ver += 1;
            }
            7 => self.pwd.push(rest.to_vec()),
            9 => {
                if let Some(p) = rest.strip_prefix(b"9;") {
                    let p = p
                        .strip_prefix(b"\"")
                        .and_then(|q| q.strip_suffix(b"\""))
                        .unwrap_or(p);
                    self.pwd.push(p.to_vec());
                }
            }
            1337 => {
                if let Some(p) = rest.strip_prefix(b"CurrentDir=") {
                    self.pwd.push(p.to_vec());
                }
            }
            8 => {
                let (_, uri) = match rest.iter().position(|&b| b == b';') {
                    Some(p) => (&rest[..p], &rest[p + 1..]),
                    None => (rest, &[][..]),
                };
                let id = if uri.is_empty() {
                    0
                } else {
                    let u = String::from_utf8_lossy(uri).into_owned();
                    self.intern_link(&u)
                };
                cur!(self).link = id;
            }
            52 => {
                let (kind, data) = match rest.iter().position(|&b| b == b';') {
                    Some(p) => (&rest[..p], &rest[p + 1..]),
                    None => return,
                };
                if data == b"?" {
                    return;
                }
                if !(kind.is_empty() || kind.contains(&b'c')) {
                    return;
                }
                if data.is_empty() {
                    return;
                }
                use base64::Engine as _;
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                    if !bytes.is_empty() && bytes.len() <= 192 * 1024 {
                        self.clip.push(bytes);
                    }
                }
            }
            133 => self.semantic_prompt(rest),
            _ => {}
        }
        let mut buf = buf;
        buf.clear();
        self.buf = buf;
    }

    /// OSC 133 semantic prompts, following Ghostty's parser and
    /// Terminal.semanticPrompt.
    fn semantic_prompt(&mut self, data: &[u8]) {
        let Some((&k, tail)) = data.split_first() else {
            return;
        };
        let opts: &[u8] = match tail.split_first() {
            None => &[],
            Some((b';', o)) if k != b'L' => o,
            _ => return,
        };
        let opt = |key: &[u8]| {
            opts.split(|&b| b == b';').find_map(|seg| {
                let eq = seg.iter().position(|&b| b == b'=')?;
                (&seg[..eq] == key).then(|| &seg[eq + 1..])
            })
        };
        let kind = match opt(b"k") {
            Some(b"c" | b"s") => RF_PROMPT_CONT,
            _ => RF_PROMPT,
        };
        let scr = self.alt as usize;
        match k {
            b'L' => self.fresh_line(),
            b'A' | b'N' => {
                self.fresh_line();
                self.set_prompt(kind);
                match opt(b"redraw") {
                    Some(b"0") => self.prompt_redraw = REDRAW_NONE,
                    Some(b"1") => self.prompt_redraw = REDRAW_ALL,
                    Some(b"last") => self.prompt_redraw = REDRAW_LAST,
                    _ => {}
                }
            }
            b'P' => self.set_prompt(kind),
            b'B' | b'I' => {
                self.scr[scr].sem = SEM_INPUT;
                self.scr[scr].sem_eol = k == b'I';
            }
            b'C' => {
                self.scr[scr].sem = SEM_OUTPUT;
                self.scr[scr].sem_eol = false;
                // Output starting at column 0 of a prompt row overwrites
                // the prompt (Ghostty's fish heuristic).
                let (x, y) = (cur!(self).x, cur!(self).y);
                if x == 0 && self.arow_ro(y).flags & RF_PROMPT_ANY != 0 {
                    self.arow(y).flags &= !RF_PROMPT_ANY;
                }
            }
            b'D' => {
                self.scr[scr].sem = SEM_OUTPUT;
                self.scr[scr].sem_eol = false;
            }
            _ => {}
        }
    }

    fn set_prompt(&mut self, kind: u8) {
        let scr = self.alt as usize;
        self.scr[scr].sem = SEM_PROMPT;
        self.scr[scr].sem_eol = false;
        let y = cur!(self).y;
        let r = self.arow(y);
        r.flags = (r.flags & !RF_PROMPT_ANY) | kind;
    }

    /// OSC 133;L: move to a new line unless at the left margin (or column 0
    /// when left of it).
    fn fresh_line(&mut self) {
        let x = cur!(self).x;
        let l = if x < self.left { 0 } else { self.left };
        if x != l {
            self.cr();
            self.index();
        }
    }

    fn dcs_dispatch(&mut self) {
        if self.overflow {
            return;
        }
        let buf = std::mem::take(&mut self.buf);
        // Ghostty buffers at most two DECRQSS bytes and drops longer requests.
        if buf.starts_with(b"$q") && buf.len() <= 4 {
            let q = &buf[2..];
            let r = match q {
                b"r" => Some(format!("{};{}r", self.top + 1, self.bot + 1)),
                b"s" if self.mode(MD_LRMARGIN) => {
                    Some(format!("{};{}s", self.left + 1, self.right + 1))
                }
                b"m" => Some(sgr_report(&cur!(self).pen)),
                b" q" => {
                    let blink = self.mode(MD_BLINK);
                    let n = match self.cursor_style {
                        1 => 5,
                        2 => 3,
                        _ => 1,
                    } + (!blink) as u8;
                    Some(format!("{n} q"))
                }
                _ => None,
            };
            let s = match r {
                Some(v) => format!("\x1bP1$r{v}\x1b\\"),
                None => "\x1bP0$r\x1b\\".to_string(),
            };
            self.reply(&s);
        } else if buf.starts_with(b"+q") {
            for key in buf[2..].split(|&b| b == b';') {
                let k = String::from_utf8_lossy(key).to_ascii_uppercase();
                if k == "544E" {
                    let s = format!("\x1bP1+r544E={}\x1b\\", hex_upper(crate::TERM.as_bytes()));
                    self.reply(&s);
                    continue;
                }
                if let Ok(i) =
                    crate::terminfo::XTGETTCAP.binary_search_by(|(hk, _)| (*hk).cmp(k.as_str()))
                {
                    let r = crate::terminfo::XTGETTCAP[i].1;
                    self.reply(r);
                }
            }
        }
        self.buf = buf;
        self.buf.clear();
    }

    // ------------------------------------------------ resize

    /// After a primary resize at a prompt or input, clear the prompt so the
    /// shell can redraw it (Ghostty's clearPromptForRedraw): the cursor row
    /// for `redraw=last`, otherwise every row from the prompt's first row.
    fn clear_prompt_for_redraw(&mut self, cols: u16, rows: u16) {
        let s = &self.scr[0];
        if self.prompt_redraw == REDRAW_NONE || s.sem == SEM_OUTPUT {
            return;
        }
        let cy = s.lines.len() - rows as usize + s.cur.y as usize;
        let start = if self.prompt_redraw == REDRAW_LAST {
            Some(cy)
        } else {
            prompt_start(&s.lines, cy)
        };
        let Some(start) = start else { return };
        let end = if self.prompt_redraw == REDRAW_LAST {
            cy + 1
        } else {
            s.lines.len()
        };
        let hist = s.lines.len() - rows as usize;
        for i in start..end {
            self.ver += 1;
            let r = &mut self.scr[0].lines[i];
            if i < hist {
                // History rows stay trimmed; keep the byte count in step.
                self.hist_bytes = self.hist_bytes.saturating_sub(r.bytes());
                r.cells.clear();
                r.gr = None;
                self.hist_bytes += r.bytes();
            } else {
                r.cells.clear();
                r.cells.resize(cols as usize, BLANK);
                r.gr = None;
            }
            r.ver = self.ver;
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        self.modes &= !MD_SYNC;
        if cols == self.cols && rows == self.rows {
            return;
        }
        let old_cols = self.cols;
        let old_rows = self.rows;
        let reflow = self.mode(MD_WRAP);
        let bce = self.bce_styles();
        // primary
        {
            let cur = self.scr[0].cur;
            let mut lines = std::mem::take(&mut self.scr[0].lines);
            let saved = self.scr[0].saved.map(|s| (s.x, s.y));
            let mut kp = self.scr[0].take_pins();
            let (nl, cursors) = resize_screen(
                &mut lines,
                old_cols,
                old_rows,
                cols,
                rows,
                (cur.x, cur.y),
                saved,
                &mut kp,
                reflow && cols != old_cols,
                true,
                self.max_bytes == 0,
                &mut self.scr[0].cap_cols,
                &bce,
                &mut self.ver,
            );
            self.scr[0].lines = nl;
            self.scr[0].put_pins(&kp);
            // Ghostty keeps the live cursor's pending wrap across a resize.
            self.scr[0].place_cursors(cursors, cols);
        }
        {
            let cur = self.scr[1].cur;
            let mut lines = std::mem::take(&mut self.scr[1].lines);
            let saved = self.scr[1].saved.map(|s| (s.x, s.y));
            let mut kp = self.scr[1].take_pins();
            let (nl, cursors) = resize_screen(
                &mut lines,
                old_cols,
                old_rows,
                cols,
                rows,
                (cur.x, cur.y),
                saved,
                &mut kp,
                false,
                false,
                true,
                &mut self.scr[1].cap_cols,
                &bce,
                &mut self.ver,
            );
            self.scr[1].lines = nl;
            self.scr[1].put_pins(&kp);
            self.scr[1].place_cursors(cursors, cols);
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bot = rows - 1;
        self.left = 0;
        self.right = cols - 1;
        if cols != old_cols {
            self.tabs = (0..cols).map(|i| i % 8 == 0).collect();
        }
        // Recompute history bytes and enforce the limit.
        let r = rows as usize;
        let s = &mut self.scr[0];
        let hist = s.lines.len() - r;
        let mut bytes = 0;
        for row in s.lines.iter_mut().take(hist) {
            row.trim();
            bytes += row.bytes();
        }
        self.hist_bytes = bytes;
        self.activity = self.activity.wrapping_add(1);
        if self.max_bytes == 0 {
            s.lines.drain(..hist);
            s.rows_dropped(hist, true);
            self.hist_bytes = 0;
        } else {
            let min_hist = min_history_rows(cols, rows);
            while self.hist_bytes > self.max_bytes && s.lines.len() > r + min_hist {
                if let Some(row) = s.lines.pop_front() {
                    s.rows_dropped(1, false);
                    self.hist_bytes = self.hist_bytes.saturating_sub(row.bytes());
                }
            }
        }
        self.compacted = self.scr[0].lines.len() - r;
        // Ghostty prunes and (without scrollback) erases history during the
        // resize, before clearing the prompt for redraw.
        self.clear_prompt_for_redraw(cols, rows);
        self.viewport = None;
        self.full_ver += 1;
        if self.mode(MD_INBAND_SIZE) {
            self.inband_size_report();
        }
    }

    /// ghostty_terminal_clear_screen: keep the cursor's logical line, drop the rest.
    pub fn clear_screen_keep_line(&mut self) -> bool {
        if self.alt {
            return false;
        }
        let cy = cur!(self).y;
        let mut first = cy;
        while first > 0 && self.arow_ro(first).cont() {
            first -= 1;
        }
        let mut last = cy;
        while last + 1 < self.rows && self.arow_ro(last).wrap() {
            last += 1;
        }
        for y in last + 1..self.rows {
            self.clear_row(y, BLANK);
        }
        let rows = self.rows as usize;
        let s = &mut self.scr[0];
        let hist = s.lines.len() - rows;
        s.lines.drain(..hist);
        s.rows_dropped(hist, true);
        self.hist_bytes = 0;
        self.compacted = 0;
        if first > 0 {
            let s = &mut self.scr[0];
            s.lines.drain(..first as usize);
            s.rows_dropped(first as usize, true);
            for _ in 0..first {
                self.ver += 1;
                let r = Row::new(self.cols as usize, BLANK, self.ver);
                self.scr[0].lines.push_back(r);
            }
            cur!(self).y -= first;
        }
        self.arow(0).flags &= !RF_CONT;
        self.viewport = None;
        self.full_ver += 1;
        true
    }
}

const DEC_SPECIAL: [u16; 32] = [
    0x00A0, 0x25C6, 0x2592, 0x2409, 0x240C, 0x240D, 0x240A, 0x00B0, 0x00B1, 0x2424, 0x240B, 0x2518,
    0x2510, 0x250C, 0x2514, 0x253C, 0x23BA, 0x23BB, 0x2500, 0x23BC, 0x23BD, 0x251C, 0x2524, 0x2534,
    0x252C, 0x2502, 0x2264, 0x2265, 0x03C0, 0x2260, 0x00A3, 0x00B7,
];

/// Keep at least two pages of history, as Ghostty's page-granular limits do,
/// so small byte limits keep a usable amount of scrollback.
fn min_history_rows(cols: u16, rows: u16) -> usize {
    const GRID_BYTES: usize = 215 * (8 + 8 * 215);
    let page_rows = (GRID_BYTES / (8 + 8 * cols as usize)).max(1);
    let pages = (rows as usize).div_ceil(page_rows) + 1;
    (pages * page_rows).saturating_sub(rows as usize)
}

fn hex_upper(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn rgb_report(c: Rgb) -> String {
    format!(
        "rgb:{:04x}/{:04x}/{:04x}",
        c.r as u32 * 257,
        c.g as u32 * 257,
        c.b as u32 * 257
    )
}

/// Parse an X11 color spec the way Ghostty's RGB.parse does: `#` with 1 to 4
/// hex digits per component, an X11 color name (any case), bare 3 or 6 digit
/// hex, `rgb:r/g/b` with 1 to 4 hex digits each, or `rgbi:` intensities from 0
/// to 1. Spaces and tabs around the spec are ignored.
pub(crate) fn parse_color(spec: &str) -> Option<Rgb> {
    let s = spec.trim_matches([' ', '\t']);
    let rgb = |c: [u8; 3]| Rgb {
        r: c[0],
        g: c[1],
        b: c[2],
    };
    let split3 = |h: &str| -> Option<[u8; 3]> {
        let k = h.len() / 3;
        let p = |i: usize| h.get(i * k..(i + 1) * k).and_then(color_hex);
        Some([p(0)?, p(1)?, p(2)?])
    };
    if let Some(h) = s.strip_prefix('#') {
        return match h.len() {
            3 | 6 | 9 | 12 => split3(h).map(rgb),
            _ => None,
        };
    }
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if let Ok(i) = crate::x11_colors::X11_COLORS.binary_search_by(|e| e.0.cmp(lower.as_str())) {
        return Some(rgb(crate::x11_colors::X11_COLORS[i].1));
    }
    if matches!(s.len(), 3 | 6) {
        return split3(s).map(rgb);
    }
    let (rest, intensity) = if let Some(r) = s.strip_prefix("rgbi:") {
        (r, true)
    } else {
        (s.strip_prefix("rgb:")?, false)
    };
    let mut it = rest.splitn(3, '/');
    let mut comp = [0u8; 3];
    for c in comp.iter_mut() {
        let p = it.next()?;
        *c = if intensity {
            color_intensity(p)?
        } else {
            color_hex(p)?
        };
    }
    Some(rgb(comp))
}

/// Zig's std.fmt.parseInt for a base-10 u9: an optional sign (`-` only for
/// zero) and digits that underscores may separate.
fn zig_parse_u9(s: &str) -> Option<u16> {
    let (neg, d) = match s.as_bytes().first() {
        Some(b'+') => (false, &s[1..]),
        Some(b'-') => (true, &s[1..]),
        _ => (false, s),
    };
    let b = d.as_bytes();
    if b.is_empty() || b[0] == b'_' || b[b.len() - 1] == b'_' {
        return None;
    }
    let mut n = 0u32;
    for &c in b {
        if c != b'_' {
            n = n * 10 + (c as char).to_digit(10)?;
            if n > 511 {
                return None;
            }
        }
    }
    if neg && n != 0 {
        return None;
    }
    Some(n as u16)
}

/// One color component of 1 to 4 hex digits, scaled to 8 bits by truncating
/// division. Like Zig's parseUnsigned, underscores may separate digits.
fn color_hex(p: &str) -> Option<u8> {
    let b = p.as_bytes();
    if b.is_empty() || b.len() > 4 || b[0] == b'_' || b[b.len() - 1] == b'_' {
        return None;
    }
    let mut n = 0u32;
    for &c in b {
        if c != b'_' {
            n = n * 16 + (c as char).to_digit(16)?;
        }
    }
    let max = (1u32 << (4 * b.len())) - 1;
    Some((n * 255 / max) as u8)
}

/// One `rgbi:` intensity: a decimal from 0 to 1 (Ghostty's fraction.parse).
fn color_intensity(p: &str) -> Option<u8> {
    let (neg, v) = match p.as_bytes().first() {
        Some(b'+') => (false, &p[1..]),
        Some(b'-') => (true, &p[1..]),
        _ => (false, p),
    };
    let (int, frac) = v.split_once('.').unwrap_or((v, ""));
    let mut ip = 0f64;
    for c in int.bytes() {
        if !c.is_ascii_digit() {
            return None;
        }
        ip = ip * 10.0 + f64::from(c - b'0');
    }
    let (mut fp, mut scale) = (0u64, 1u64);
    for c in frac.bytes() {
        if !c.is_ascii_digit() {
            return None;
        }
        if scale < 1_000_000_000_000_000 {
            fp = fp * 10 + u64::from(c - b'0');
            scale *= 10;
        }
    }
    if int.len() + frac.len() == 0 {
        return None;
    }
    let m = ip + fp as f64 / scale as f64;
    let v = if neg { -m } else { m };
    if !(0.0..=1.0).contains(&v) {
        return None;
    }
    Some((v * 255.0) as u8)
}

/// Resize one screen the way Ghostty's page list does: rows and columns are resized
/// in the same order (rows first when narrowing), trailing blank rows are
/// trimmed, and the rows below the cursor are preserved across reflow.
/// A position tracked through a resize (Ghostty's tracked pins): an absolute
/// row in the screen's lines, history included.
#[derive(Clone, Copy, PartialEq, Debug)]
struct RPos {
    y: usize,
    x: usize,
}

/// Where the cursor and the saved cursor end up after a resize. A saved
/// cursor that left the active area is `Some(None)`.
type ResizedCursors = ((u16, u16), Option<Option<(u16, u16)>>);

#[allow(clippy::too_many_arguments)] // mirrors Ghostty's resize options
fn resize_screen(
    lines: &mut VecDeque<Row>,
    old_cols: u16,
    old_rows: u16,
    cols: u16,
    rows: u16,
    cur: (u16, u16),
    saved: Option<(u16, u16)>,
    // Kitty placement anchors (absolute rows), tracked like Ghostty's pins.
    // A pin whose row is dropped becomes `None`.
    extra: &mut [Option<RPos>],
    reflow: bool,
    primary: bool,
    // The screen has no scrollback, so Ghostty erases its history.
    erase_history: bool,
    cap_cols: &mut u16,
    bce: &[bool],
    ver: &mut u64,
) -> (VecDeque<Row>, ResizedCursors) {
    let mut out = std::mem::take(lines);
    let (c, oc, or, r) = (
        cols as usize,
        old_cols as usize,
        old_rows as usize,
        rows as usize,
    );
    while out.len() < or {
        *ver += 1;
        out.push_back(Row::new(oc, BLANK, *ver));
    }
    let base = out.len() - or;
    // Ghostty passes the cursor from before the resize to both steps.
    let orig_cy = cur.1 as usize;
    let mut pins = Vec::with_capacity(2 + extra.len());
    pins.push(Some(RPos {
        y: base + cur.1 as usize,
        x: cur.0 as usize,
    }));
    pins.push(saved.map(|(x, y)| RPos {
        y: base + y as usize,
        x: x as usize,
    }));
    pins.extend_from_slice(extra);
    if reflow {
        *cap_cols = cols;
    } else if cols > old_cols
        && (cols > *cap_cols
            || out
                .iter()
                .any(|r| r.cells.get(oc - 1).is_some_and(|c| c.wide() == W_HEAD)))
    {
        // Ghostty's slow path copies only the old width into wider rows:
        // the wrap flags come from the blank destination and a spacer head
        // at the old edge turns narrow.
        *cap_cols = cols;
        for row in out.iter_mut() {
            row.flags &= !(RF_WRAP | RF_CONT);
            if let Some(l) = row.cells.get_mut(oc - 1) {
                if l.wide() == W_HEAD {
                    l.set_narrow_blank();
                }
            }
            *ver += 1;
            row.ver = *ver;
        }
    }
    if reflow && cols > old_cols {
        reflow_step(&mut out, oc, c, or, &mut pins, orig_cy, bce, ver);
        resize_rows(&mut out, or, r, &pins, orig_cy, c, ver);
    } else if reflow {
        resize_rows(&mut out, or, r, &pins, orig_cy, oc, ver);
        reflow_step(&mut out, oc, c, r, &mut pins, orig_cy, bce, ver);
    } else {
        // Ghostty resizes columns before rows, so cut-off cells no longer
        // keep a row from being trimmed.
        for row in out.iter_mut() {
            if row.cells.len() > c {
                // Ghostty only clears the cut-off cells: a wide char in the
                // new last column keeps its width without the tail, and the
                // wrap flag stays.
                row.cells.truncate(c);
                if let Some(g) = &mut row.gr {
                    g.retain(|(x, _)| (*x as usize) < c);
                    if g.is_empty() {
                        row.gr = None;
                    }
                }
            }
            *ver += 1;
            row.ver = *ver;
        }
        for p in pins.iter_mut().flatten() {
            p.x = p.x.min(c - 1);
        }
        resize_rows(&mut out, or, r, &pins, orig_cy, c, ver);
    }
    let mut popped = 0;
    if !primary {
        while out.len() > r {
            out.pop_front();
            popped += 1;
        }
    }
    while out.len() < r {
        *ver += 1;
        out.push_back(Row::new(c, BLANK, *ver));
    }
    let skip = out.len() - r;
    for row in out.iter_mut().skip(skip) {
        row.fit(c);
    }
    // A position that went into history leaves the active area; Ghostty
    // moves the cursor to the top-left then. Erasing history instead moves
    // its pins to the first remaining row, so they stay in the active area.
    let top = popped + skip;
    let place = |p: RPos| {
        if p.y >= top {
            Some((p.x.min(c - 1) as u16, (p.y - top) as u16))
        } else {
            erase_history.then_some((0, 0))
        }
    };
    let cur = pins[0].and_then(place).unwrap_or((0, 0));
    let saved = saved.map(|_| pins[1].and_then(place));
    for (e, p) in extra.iter_mut().zip(&pins[2..]) {
        *e = p.and_then(|p| {
            (p.y >= popped).then(|| RPos {
                y: p.y - popped,
                x: p.x.min(c - 1),
            })
        });
    }
    (out, (cur, saved))
}

fn resize_rows(
    out: &mut VecDeque<Row>,
    old_r: usize,
    new_r: usize,
    pins: &[Option<RPos>],
    orig_cy: usize,
    cols: usize,
    ver: &mut u64,
) {
    while out.len() < old_r {
        *ver += 1;
        out.push_back(Row::new(cols, BLANK, *ver));
    }
    // Rows holding a tracked position are never trimmed (Ghostty).
    let keep = pins.iter().flatten().map(|p| p.y).max().unwrap_or(0);
    if new_r < old_r {
        let mut max = old_r - new_r;
        while max > 0 && out.len() > keep + 1 && out.back().is_some_and(|r| !r.has_text()) {
            out.pop_back();
            max -= 1;
        }
    } else if new_r > old_r && orig_cy + 1 < old_r {
        // Growing with the cursor above the last row appends blank rows;
        // with it on the last row the screen extends into history (Ghostty).
        for _ in 0..new_r - old_r {
            *ver += 1;
            out.push_back(Row::new(cols, BLANK, *ver));
        }
    }
    while out.len() < new_r {
        *ver += 1;
        out.push_back(Row::new(cols, BLANK, *ver));
    }
}

fn count_cont(out: &VecDeque<Row>, screen_rows: usize, cabs: usize) -> usize {
    let top = out.len().saturating_sub(screen_rows);
    if cabs < top {
        return 0;
    }
    (top..=cabs.min(out.len().saturating_sub(1)))
        .filter(|&i| out[i].cont())
        .count()
}

fn reflow_step(
    out: &mut VecDeque<Row>,
    old_cols: usize,
    cols: usize,
    screen_rows: usize,
    pins: &mut [Option<RPos>],
    // Ghostty's resizeCols measures the rows below the cursor with the
    // cursor row from before the row resize, against the new row count.
    orig_cy: usize,
    bce: &[bool],
    ver: &mut u64,
) {
    let Some(cp) = pins[0] else { return };
    let remaining = screen_rows.saturating_sub(orig_cy + 1);
    let wrapped_before = count_cont(out, screen_rows, cp.y);
    let mut nl = reflow_lines(out, old_cols, cols, pins, bce, ver);
    while nl.len() < screen_rows {
        *ver += 1;
        nl.push_back(Row::new(cols, BLANK, *ver));
    }
    let cabs = pins[0].map_or(cp.y, |p| p.y);
    let y = cabs.saturating_sub(nl.len() - screen_rows);
    let current = screen_rows - (y.min(screen_rows - 1) + 1);
    let wrapped_after = count_cont(&nl, screen_rows, cabs);
    let req = remaining
        .saturating_sub(wrapped_after.saturating_sub(wrapped_before))
        .saturating_sub(current);
    for _ in 0..req {
        *ver += 1;
        nl.push_back(Row::new(cols, BLANK, *ver));
    }
    *out = nl;
}

/// The first row of the prompt at or above `from` (Ghostty's promptIterator
/// going left/up): a prompt row, or the top of a run of continuation rows.
fn prompt_start(lines: &VecDeque<Row>, from: usize) -> Option<usize> {
    let mut i = from;
    loop {
        let f = lines[i].flags;
        if f & RF_PROMPT != 0 {
            return Some(i);
        }
        if f & RF_PROMPT_CONT != 0 {
            let mut top = i;
            while top > 0 {
                let p = lines[top - 1].flags;
                if p & RF_PROMPT != 0 {
                    return Some(top - 1);
                }
                if p & RF_PROMPT_CONT == 0 {
                    return Some(top);
                }
                top -= 1;
            }
            // Continuations up to the first row (trimmed scrollback):
            // Ghostty falls back to the row it started from.
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

/// Ghostty's Cell.isEmpty: no text, narrow, and not a background-only fill
/// (`bce[s]` marks styles that only set a background, which Ghostty stores
/// as bg_color content).
fn cell_empty(c: &Cell, bce: &[bool]) -> bool {
    c.cp() == 0
        && c.wide() == W_NARROW
        && (c.c & PEN_BLANK != 0 || !bce.get(c.s as usize).copied().unwrap_or(false))
}

/// Where Ghostty's reflow cursor sits after writing `logical[..upto]` into
/// rows of `cols`: wide chars that don't fit wrap, a dropped spacer head
/// reached with a full row wraps, and a full row leaves x on the last column
/// (pending wrap).
fn reflow_col(logical: &[Cell], heads: &[usize], cols: usize, upto: usize) -> usize {
    let mut len = 0usize;
    let mut hi = 0;
    let mut heads_at = |k: usize, len: &mut usize| {
        while hi < heads.len() && heads[hi] <= k {
            if heads[hi] == k && *len >= cols {
                *len = 0;
            }
            hi += 1;
        }
    };
    for (k, c) in logical.iter().enumerate().take(upto) {
        heads_at(k, &mut len);
        if c.wide() == W_TAIL {
            continue;
        }
        let need = if c.wide() == W_WIDE && cols >= 2 {
            2
        } else {
            1
        };
        if len + need > cols {
            len = 0;
        }
        len += need;
    }
    heads_at(upto, &mut len);
    len.min(cols - 1)
}

fn reflow_lines(
    lines: &mut VecDeque<Row>,
    old_cols: usize,
    cols: usize,
    pins: &mut [Option<RPos>],
    bce: &[bool],
    ver: &mut u64,
) -> VecDeque<Row> {
    let mut out: VecDeque<Row> = VecDeque::with_capacity(lines.len());
    let mut logical: Vec<Cell> = Vec::new();
    let mut lgr: Vec<(usize, Box<[u32]>)> = Vec::new();
    let mut lflags: u8 = 0;
    // Logical-line offsets of the tracked positions and where they land.
    let np = pins.len();
    let mut news: Vec<Option<(usize, usize)>> = vec![None; np];
    let mut offs: Vec<Option<usize>> = vec![None; np];
    let mut pin_x: Vec<Option<usize>> = vec![None; np];
    let mut abs = 0usize;
    let mut pending_blank = 0usize;
    // Where Ghostty's reflow cursor stopped after the last written row. It
    // only moves to the next row when the next row is written, so pins
    // clamped at the start of a line use this stale column.
    let mut last_x = 0usize;
    let orig = pins.to_vec();
    let src = std::mem::take(lines);
    let n = src.len();
    let mut it = src.into_iter();
    while abs < n {
        // Ghostty's viewport pin sits on the screen's first row, so that row
        // is always written (one cell when blank).
        let viewport_row = abs == 0;
        logical.clear();
        lgr.clear();
        offs.fill(None);
        let mut srcs: Vec<(usize, u8)> = Vec::new();
        let mut heads: Vec<usize> = Vec::new();
        let mut first = true;
        loop {
            let Some(r) = it.next() else { break };
            let wrapped = r.wrap();
            if first {
                lflags = r.flags & RF_PROMPT_ANY;
                first = false;
            }
            let start = logical.len();
            let mut cells = r.cells;
            pin_x.fill(None);
            for (i, p) in orig.iter().enumerate() {
                if let Some(p) = p.filter(|p| p.y == abs) {
                    pin_x[i] = Some(p.x);
                }
            }
            // A wrapped row spans the full old width even if its trailing
            // blanks were trimmed in history. Drop the spacer head that
            // pushed a wide char to the next row.
            if wrapped {
                if cells.len() < old_cols {
                    cells.resize(old_cols, BLANK);
                }
                if let Some(l) = cells.last() {
                    if l.wide() == W_HEAD {
                        cells.pop();
                        // Ghostty writes nothing for the head, but reaching
                        // it with a full row still wraps to a new row.
                        heads.push(start + cells.len());
                    }
                }
            } else {
                let mut e = cells.len();
                // Ghostty writes a row up to its last non-empty cell.
                while e > 0 && cell_empty(&cells[e - 1], bce) {
                    e -= 1;
                }
                // A blank row with a prompt mark is meaningful: Ghostty
                // writes its first cell.
                if e == 0 && r.flags & RF_PROMPT_ANY != 0 {
                    e = 1;
                }
                // The viewport pin at (0, 0) of the screen's first row makes
                // Ghostty copy that row's first cell, style included.
                if viewport_row && start == 0 {
                    e = e.max(1);
                }
                let trimmed = e;
                for (i, px) in pin_x.iter_mut().enumerate() {
                    let Some(x) = px.as_mut() else { continue };
                    // Other pins past the content are pulled into the
                    // destination row; the cursor keeps its column.
                    if i != 0 && *x >= trimmed {
                        let at = if start == 0 {
                            last_x
                        } else {
                            reflow_col(&logical, &heads, cols, start)
                        };
                        *x = (*x).min(cols - 1 - at);
                    }
                    e = e.max(*x + 1);
                }
                if cells.len() < e {
                    cells.resize(e, BLANK);
                }
                cells.truncate(e);
            }
            for (i, px) in pin_x.iter().enumerate() {
                if let Some(x) = px {
                    offs[i] = Some(start + x);
                }
            }
            if let Some(g) = r.gr {
                for (x, cps) in g.into_iter() {
                    if (x as usize) < cells.len() {
                        lgr.push((start + x as usize, cps));
                    }
                }
            }
            // Ghostty skips a blank continuation row without ending the
            // logical line, so the next row joins the line it continued.
            // The viewport pin keeps the screen's first row from being blank.
            let joins_next = !wrapped
                && abs != 0
                && r.flags & RF_CONT != 0
                && r.flags & RF_PROMPT_ANY == 0
                && cells.is_empty();
            // Ghostty copies a source row's prompt mark onto the rows it
            // writes; blank rows write nothing.
            if !cells.is_empty() || r.flags & RF_PROMPT_ANY != 0 {
                srcs.push((start, r.flags & RF_PROMPT_ANY));
            }
            logical.extend_from_slice(&cells);
            abs += 1;
            if (!wrapped && !joins_next) || abs >= n {
                break;
            }
        }
        // Blank lines are deferred so trailing blanks are never written.
        if logical.is_empty()
            && offs.iter().all(Option::is_none)
            && lflags & RF_PROMPT_ANY == 0
            && !viewport_row
        {
            pending_blank += 1;
            continue;
        }
        for _ in 0..pending_blank {
            *ver += 1;
            out.push_back(Row::new(0, BLANK, *ver));
        }
        pending_blank = 0;
        // Split into rows of `cols`.
        let mut row = Row {
            cells: Vec::with_capacity(cols),
            ver: 0,
            flags: lflags,
            gr: None,
        };
        let mut k = 0;
        let mut first_row = true;
        let mut src_i = 0;
        let mut src_flag = lflags;
        let mut head_i = 0;
        let push_row =
            |row: &mut Row, out: &mut VecDeque<Row>, ver: &mut u64, wrap: bool, cont: bool| {
                *ver += 1;
                let mut r = std::mem::replace(
                    row,
                    Row {
                        cells: Vec::with_capacity(cols),
                        ver: 0,
                        flags: 0,
                        gr: None,
                    },
                );
                r.ver = *ver;
                if wrap {
                    r.flags |= RF_WRAP;
                }
                if cont {
                    r.flags |= RF_CONT;
                }
                out.push_back(r);
            };
        // A dropped spacer head at the current offset wraps a full row.
        macro_rules! head_wrap {
            ($k:expr) => {
                while head_i < heads.len() && heads[head_i] <= $k {
                    if heads[head_i] == $k && row.cells.len() >= cols {
                        push_row(&mut row, &mut out, ver, true, !first_row);
                        row.flags = src_flag;
                        first_row = false;
                    }
                    head_i += 1;
                }
            };
        }
        while k < logical.len() {
            let c = logical[k];
            let w = c.wide();
            if w == W_TAIL {
                k += 1;
                continue;
            }
            let need = if w == W_WIDE { 2 } else { 1 };
            head_wrap!(k);
            while src_i < srcs.len() && srcs[src_i].0 <= k {
                src_flag = srcs[src_i].1;
                row.flags = (row.flags & !RF_PROMPT_ANY) | src_flag;
                src_i += 1;
            }
            if row.cells.len() + need > cols {
                // A wide char that doesn't fit leaves a spacer head in the
                // last column, unless the row is already full.
                if need == 2 && cols >= 2 && row.cells.len() < cols {
                    // Ghostty moves the cursor before the wide char wraps,
                    // so a cursor on it ends up on the spacer head.
                    for i in 0..np {
                        if offs[i] == Some(k) {
                            news[i] = Some((out.len(), row.cells.len()));
                        }
                    }
                    row.cells.push(Cell::mk(0, W_HEAD, 0, 0));
                }
                push_row(&mut row, &mut out, ver, true, !first_row);
                row.flags = src_flag;
                first_row = false;
            }
            for i in 0..np {
                if offs[i] == Some(k) && news[i].is_none() {
                    news[i] = Some((out.len(), row.cells.len()));
                }
            }
            let x = row.cells.len();
            if c.has_gr() {
                if let Some(pos) = lgr.iter().position(|(o, _)| *o == k) {
                    let cps = std::mem::take(&mut lgr[pos].1);
                    row.gr
                        .get_or_insert_with(Default::default)
                        .push((x as u16, cps));
                }
            }
            if need == 2 && cols < 2 {
                row.cells.push(Cell::mk(0, W_NARROW, c.s, c.l));
            } else {
                row.cells.push(c);
                if need == 2 {
                    // Ghostty copies the tail cell as is (it may carry a
                    // different pen than the wide char).
                    let tail = logical
                        .get(k + 1)
                        .copied()
                        .filter(|t| t.wide() == W_TAIL)
                        .unwrap_or(Cell::mk(0, W_TAIL, c.s, c.l));
                    row.cells.push(tail);
                }
            }
            for i in 0..np {
                if offs[i] == Some(k + 1) && w == W_WIDE {
                    // the position sat on the tail
                    news[i] = Some((out.len(), row.cells.len() - 1));
                }
            }
            k += 1;
        }
        head_wrap!(logical.len());
        for i in 0..np {
            let Some(off) = offs[i] else { continue };
            if off >= logical.len() && news[i].is_none() {
                let mut x = row.cells.len() + (off - logical.len());
                let mut y = out.len();
                while x >= cols {
                    // cursor past the end: wrap onto following rows
                    x -= cols;
                    y += 1;
                }
                news[i] = Some((y, x));
            }
        }
        last_x = if logical.is_empty() && viewport_row && offs.iter().all(Option::is_none) {
            1
        } else {
            row.cells.len().min(cols - 1)
        };
        push_row(&mut row, &mut out, ver, false, !first_row);
        for i in 0..np {
            if let Some((y, x)) = news[i].take() {
                while out.len() <= y {
                    *ver += 1;
                    out.push_back(Row::new(cols, BLANK, *ver));
                }
                pins[i] = Some(RPos {
                    y,
                    x: x.min(cols - 1),
                });
            }
        }
    }
    out
}
