//! Cell widths and grapheme clusters, matching Ghostty: the property table is
//! generated from the UCD (see unicode_tables.rs) and the break rules are
//! uucode's computeGraphemeBreakNoControl, precomputed like Ghostty's
//! unicode/grapheme.zig.

use crate::unicode_tables::{RECORDS, STAGE1, STAGE2};

// Grapheme break classes (uucode's GraphemeBreakNoControl order).
const OTHER: u8 = 0;
const PREPEND: u8 = 1;
const REGIONAL_INDICATOR: u8 = 2;
const SPACING_MARK: u8 = 3;
const L: u8 = 4;
const V: u8 = 5;
const T: u8 = 6;
const LV: u8 = 7;
const LVT: u8 = 8;
const ZWJ: u8 = 9;
const ZWNJ: u8 = 10;
pub(crate) const EXTENDED_PICTOGRAPHIC: u8 = 11;
const EMOJI_MODIFIER_BASE: u8 = 12;
const EMOJI_MODIFIER: u8 = 13;
const INCB_EXTEND: u8 = 14;
const INCB_LINKER: u8 = 15;
const INCB_CONSONANT: u8 = 16;
const CLASSES: usize = 17;

// Break states (uucode's BreakState).
const S_DEFAULT: u8 = 0;
const S_REGIONAL_INDICATOR: u8 = 1;
const S_EXTENDED_PICTOGRAPHIC: u8 = 2;
const S_INCB_CONSONANT: u8 = 3;
const S_INCB_LINKER: u8 = 4;
const STATES: usize = 5;

/// The packed properties of one code point.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Props(u16);

impl Props {
    #[inline]
    pub fn width(self) -> u8 {
        (self.0 & 3) as u8
    }
    #[inline]
    pub fn zero_in_grapheme(self) -> bool {
        self.0 & 4 != 0
    }
    #[inline]
    pub fn grapheme_break(self) -> u8 {
        ((self.0 >> 3) & 0x1F) as u8
    }
    #[inline]
    pub fn emoji_vs_base(self) -> bool {
        self.0 & 0x100 != 0
    }
}

#[inline]
pub(crate) fn props(c: u32) -> Props {
    if c > 0x10FFFF {
        // Ghostty: width 1, zero width in a grapheme, no break class.
        return Props(1 | 4);
    }
    let block = STAGE1[(c >> 8) as usize] as usize;
    Props(RECORDS[STAGE2[block][(c & 0xFF) as usize] as usize])
}

/// A grapheme break state carried between code points of one cluster.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct BreakState(u8);

/// Whether a grapheme boundary lies between `cp1` and `cp2`, updating the
/// state (Ghostty's unicode.graphemeBreak).
#[inline]
pub(crate) fn grapheme_break(cp1: u32, cp2: u32, state: &mut BreakState) -> bool {
    let gb1 = props(cp1).grapheme_break() as usize;
    let gb2 = props(cp2).grapheme_break() as usize;
    let v = BREAKS[(state.0 as usize * CLASSES + gb1) * CLASSES + gb2];
    state.0 = v >> 1;
    v & 1 != 0
}

/// Each (state, gb1, gb2): the break result in bit 0 and the new state above.
static BREAKS: [u8; STATES * CLASSES * CLASSES] = {
    let mut t = [0u8; STATES * CLASSES * CLASSES];
    let mut s = 0;
    while s < STATES {
        let mut a = 0;
        while a < CLASSES {
            let mut b = 0;
            while b < CLASSES {
                let mut st = s as u8;
                let brk = compute_break(a as u8, b as u8, &mut st);
                t[(s * CLASSES + a) * CLASSES + b] = brk as u8 | (st << 1);
                b += 1;
            }
            a += 1;
        }
        s += 1;
    }
    t
};

const fn keeps_emoji_state(gb: u8) -> bool {
    matches!(
        gb,
        INCB_EXTEND
            | INCB_LINKER
            | ZWNJ
            | ZWJ
            | EXTENDED_PICTOGRAPHIC
            | EMOJI_MODIFIER_BASE
            | EMOJI_MODIFIER
    )
}

const fn keeps_incb_state(gb: u8) -> bool {
    matches!(gb, INCB_CONSONANT | INCB_LINKER | INCB_EXTEND | ZWJ)
}

const fn is_extend(gb: u8) -> bool {
    gb == ZWNJ || gb == INCB_EXTEND || gb == INCB_LINKER
}

const fn is_incb_extend(gb: u8) -> bool {
    gb == INCB_EXTEND || gb == ZWJ
}

const fn is_extended_pictographic(gb: u8) -> bool {
    gb == EXTENDED_PICTOGRAPHIC || gb == EMOJI_MODIFIER_BASE
}

/// uucode's computeGraphemeBreakNoControl: UAX #29 with an emoji modifier
/// only joining right after an emoji modifier base (UTS #51).
const fn compute_break(gb1: u8, gb2: u8, state: &mut u8) -> bool {
    // A state only survives while both code points can continue it.
    match *state {
        S_REGIONAL_INDICATOR if gb1 != REGIONAL_INDICATOR || gb2 != REGIONAL_INDICATOR => {
            *state = S_DEFAULT
        }
        S_EXTENDED_PICTOGRAPHIC if !keeps_emoji_state(gb1) || !keeps_emoji_state(gb2) => {
            *state = S_DEFAULT
        }
        S_INCB_CONSONANT | S_INCB_LINKER if !keeps_incb_state(gb1) || !keeps_incb_state(gb2) => {
            *state = S_DEFAULT
        }
        _ => {}
    }

    // GB6-GB8: Hangul syllables.
    if gb1 == L && matches!(gb2, L | V | LV | LVT) {
        return false;
    }
    if (gb1 == LV || gb1 == V) && (gb2 == V || gb2 == T) {
        return false;
    }
    if (gb1 == LVT || gb1 == T) && gb2 == T {
        return false;
    }
    // GB9a, GB9b.
    if gb2 == SPACING_MARK || gb1 == PREPEND {
        return false;
    }
    // GB9c: Indic conjuncts.
    if gb1 == INCB_CONSONANT {
        if is_incb_extend(gb2) {
            *state = S_INCB_CONSONANT;
            return false;
        } else if gb2 == INCB_LINKER {
            *state = S_INCB_LINKER;
            return false;
        }
    } else if *state == S_INCB_CONSONANT {
        if gb2 == INCB_LINKER {
            *state = S_INCB_LINKER;
            return false;
        } else if is_incb_extend(gb2) {
            return false;
        } else {
            *state = S_DEFAULT;
        }
    } else if *state == S_INCB_LINKER {
        if gb2 == INCB_LINKER || is_incb_extend(gb2) {
            return false;
        } else if gb2 == INCB_CONSONANT {
            *state = S_DEFAULT;
            return false;
        } else {
            *state = S_DEFAULT;
        }
    }
    // GB11: emoji ZWJ and modifier sequences.
    if is_extended_pictographic(gb1) {
        if is_extend(gb2) || gb2 == ZWJ {
            *state = S_EXTENDED_PICTOGRAPHIC;
            return false;
        }
        if gb1 == EMOJI_MODIFIER_BASE && gb2 == EMOJI_MODIFIER {
            *state = S_EXTENDED_PICTOGRAPHIC;
            return false;
        }
    } else if *state == S_EXTENDED_PICTOGRAPHIC {
        if (is_extend(gb1) || gb1 == EMOJI_MODIFIER) && (is_extend(gb2) || gb2 == ZWJ) {
            return false;
        } else if gb1 == ZWJ && is_extended_pictographic(gb2) {
            *state = S_DEFAULT;
            return false;
        } else {
            *state = S_DEFAULT;
        }
    }
    // GB12, GB13: regional indicator pairs.
    if gb1 == REGIONAL_INDICATOR && gb2 == REGIONAL_INDICATOR {
        if *state == S_DEFAULT {
            *state = S_REGIONAL_INDICATOR;
            return false;
        }
        *state = S_DEFAULT;
        return true;
    }
    // GB9, GB999.
    !(is_extend(gb2) || gb2 == ZWJ)
}

/// How a code point joining a grapheme changes its width (Ghostty's
/// graphemeWidthEffect).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Effect {
    /// A variation selector after a code point it cannot modify: dropped.
    Ignore,
    NoChange,
    Wide,
    Narrow,
}

#[inline]
pub(crate) fn width_effect(prev: u32, cp: u32) -> Effect {
    if cp == 0xFE0F || cp == 0xFE0E {
        if !props(prev).emoji_vs_base() {
            return Effect::Ignore;
        }
        return if cp == 0xFE0F {
            Effect::Wide
        } else {
            Effect::Narrow
        };
    }
    if !props(cp).zero_in_grapheme() {
        return Effect::Wide;
    }
    Effect::NoChange
}

/// The length and cell width of the first grapheme of `cps` (Ghostty's
/// graphemeWidth).
pub(crate) fn grapheme_width(cps: &[u32]) -> (usize, u8) {
    let Some(&first) = cps.first() else {
        return (0, 0);
    };
    if first > 0x10FFFF {
        return (1, 1);
    }
    let mut width = props(first).width();
    let mut prev = first;
    let mut state = BreakState::default();
    let mut len = 1;
    while len < cps.len() {
        let cp = cps[len];
        if cp > 0x10FFFF {
            break;
        }
        let before = state;
        if grapheme_break(prev, cp, &mut state) {
            break;
        }
        match width_effect(prev, cp) {
            Effect::Ignore => state = before,
            Effect::NoChange => prev = cp,
            Effect::Wide => {
                width = 2;
                prev = cp;
            }
            Effect::Narrow => {
                width = 1;
                prev = cp;
            }
        }
        len += 1;
    }
    (len, width)
}

/// Whether `c` starts a new grapheme after the cluster `cluster`, replaying
/// the cluster through the break rules as Ghostty's print does.
pub(crate) fn breaks_after(cluster: &[u32], c: u32) -> bool {
    let Some((&first, rest)) = cluster.split_first() else {
        return true;
    };
    let mut state = BreakState::default();
    let mut prev = first;
    for &cp in rest {
        grapheme_break(prev, cp, &mut state);
        prev = cp;
    }
    grapheme_break(prev, c, &mut state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_widths_need_no_table() {
        // cp_width answers below U+0300 without the table; it must agree.
        for c in 0..0x300 {
            assert_eq!(crate::term::cp_width(c), props(c).width(), "U+{c:04X}");
        }
    }

    #[test]
    fn grapheme_breaks_follow_the_ghostty_tailoring() {
        let joins = |a: &[u32], c: u32| !breaks_after(a, c);
        // Combining marks, ZWJ emoji, flags, Hangul and Indic conjuncts join.
        assert!(joins(&[0x65], 0x301));
        assert!(joins(&[0x1F468, 0x200D], 0x1F469));
        assert!(joins(&[0x1F1F8], 0x1F1EA));
        assert!(!joins(&[0x1F1F8, 0x1F1EA], 0x1F1EA));
        assert!(joins(&[0x1100], 0x1161));
        assert!(joins(&[0x915, 0x94D], 0x937));
        // A skin tone only joins right after a modifier base.
        assert!(joins(&[0x1F44D], 0x1F3FB));
        assert!(!joins(&[0x41], 0x1F3FB));
        assert!(!joins(&[0x2764], 0x1F3FB));
    }

    #[test]
    fn grapheme_width_applies_variation_selectors_to_their_bases() {
        assert_eq!(grapheme_width(&[0x2764, 0xFE0F]), (2, 2));
        assert_eq!(grapheme_width(&[0x2764, 0xFE0E]), (2, 1));
        // A selector on a code point without variations is dropped.
        assert_eq!(grapheme_width(&[0x41, 0xFE0F]), (2, 1));
        assert_eq!(grapheme_width(&[0x1F44D, 0x1F3FD]), (2, 2));
        assert_eq!(grapheme_width(&[0x61, 0x62]), (1, 1));
    }
}
