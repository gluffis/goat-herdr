//! Plain/VT text export and bounded word selection, matching Ghostty's
//! PageFormatter semantics (deferred blank rows/cells, unwrap, trim).
use crate::term::*;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sel {
    pub sx: u16,
    pub sy: usize,
    pub ex: u16,
    pub ey: usize,
    pub rect: bool,
}

pub(crate) fn sgr_open(out: &mut String, s: &Style) {
    out.push_str("\x1b[0m");
    let f = s.flags;
    if f & SF_BOLD != 0 {
        out.push_str("\x1b[1m");
    }
    if f & SF_FAINT != 0 {
        out.push_str("\x1b[2m");
    }
    if f & SF_ITALIC != 0 {
        out.push_str("\x1b[3m");
    }
    if f & SF_BLINK != 0 {
        out.push_str("\x1b[5m");
    }
    if f & SF_INVERSE != 0 {
        out.push_str("\x1b[7m");
    }
    if f & SF_INVISIBLE != 0 {
        out.push_str("\x1b[8m");
    }
    if f & SF_STRIKE != 0 {
        out.push_str("\x1b[9m");
    }
    if f & SF_OVERLINE != 0 {
        out.push_str("\x1b[53m");
    }
    match s.uline {
        0 => {}
        1 => out.push_str("\x1b[4m"),
        2 => out.push_str("\x1b[4:2m"),
        3 => out.push_str("\x1b[4:3m"),
        4 => out.push_str("\x1b[4:4m"),
        _ => out.push_str("\x1b[4:5m"),
    }
    for (p, c) in [(38, s.fg), (48, s.bg), (58, s.ul)] {
        match c & 0xff00_0000 {
            C_PAL => {
                let _ = write!(out, "\x1b[{p};5;{}m", c & 0xff);
            }
            C_RGB => {
                let _ = write!(
                    out,
                    "\x1b[{p};2;{};{};{}m",
                    (c >> 16) & 0xff,
                    (c >> 8) & 0xff,
                    c & 0xff
                );
            }
            _ => {}
        }
    }
}

#[inline]
fn push_cp(out: &mut String, cp: u32) {
    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
}

pub(crate) fn format(t: &Term, sel: Sel, vt: bool, unwrap: bool, trim: bool) -> String {
    let mut out = String::new();
    let total = t.total();
    let cols = t.cols as usize;
    let Sel {
        mut sx,
        mut sy,
        mut ex,
        mut ey,
        rect,
    } = sel;
    if rect {
        if sx > ex {
            std::mem::swap(&mut sx, &mut ex);
        }
        if sy > ey {
            std::mem::swap(&mut sy, &mut ey);
        }
    } else if (sy, sx) > (ey, ex) {
        std::mem::swap(&mut sx, &mut ex);
        std::mem::swap(&mut sy, &mut ey);
    }
    if sy >= total || sx as usize >= cols {
        return out;
    }
    let mut ex = (ex as usize).min(cols - 1);
    let mut ey = ey.min(total - 1);
    if unwrap && !rect {
        if let Some(r) = t.line(ey) {
            if r.cell(ex).wide() == W_HEAD && ey < total - 1 {
                ey += 1;
                ex = 0;
            }
        }
    }
    let sx = sx as usize;
    if sy == ey && sx > ex {
        return out;
    }
    let mut blank_rows = 0usize;
    let mut blank_cells = 0usize;
    let mut style = Style::default();
    let mut style_id: u16 = 0;
    for y in sy..=ey {
        let Some(line) = t.line(y) else { break };
        let row: &Row = &line;
        let row_end = if rect || y == ey { ex + 1 } else { cols };
        let row_start = if sx > 0 && (rect || y == sy) {
            match row.cell(sx).wide() {
                W_TAIL => sx - 1,
                W_HEAD => continue,
                _ => sx,
            }
        } else {
            0
        };
        if !(row_start..row_end).any(|x| row.cell(x).cp() != 0) {
            blank_rows += 1;
            continue;
        }
        if blank_rows > 0 {
            if vt && !style.is_default() {
                out.push_str("\x1b[0m");
                style = Style::default();
                style_id = 0;
            }
            for _ in 0..blank_rows {
                out.push_str(if vt { "\r\n" } else { "\n" });
            }
            blank_rows = 0;
        }
        if !row.wrap() || !unwrap {
            blank_rows += 1;
        }
        if !row.cont() || !unwrap {
            blank_cells = 0;
        }
        for x in row_start..row_end {
            let cell = row.cell(x);
            let w = cell.wide();
            if w == W_HEAD || w == W_TAIL {
                continue;
            }
            let styled = vt && (cell.cp() != 0 || cell.s != 0);
            if !styled {
                if cell.cp() == 0 {
                    blank_cells += 1;
                    continue;
                }
                if cell.cp() == ' ' as u32 && trim {
                    blank_cells += 1;
                    continue;
                }
            }
            if blank_cells > 0 {
                for _ in 0..blank_cells {
                    out.push(' ');
                }
                blank_cells = 0;
            }
            if vt && cell.s != style_id {
                let cs = t
                    .styles
                    .items
                    .get(cell.s as usize)
                    .copied()
                    .unwrap_or_default();
                if cs != style {
                    if !style.is_default() && cs.is_default() {
                        out.push_str("\x1b[0m");
                    }
                    style = cs;
                    if !cs.is_default() {
                        sgr_open(&mut out, &cs);
                    }
                }
                style_id = cell.s;
            }
            if cell.cp() == 0 {
                out.push(' ');
            } else {
                push_cp(&mut out, cell.cp());
                if cell.has_gr() {
                    for &cp in row.extra(x) {
                        push_cp(&mut out, cp);
                    }
                }
            }
        }
    }
    if vt && !style.is_default() {
        out.push_str("\x1b[0m");
    }
    out
}

/// Expand a word around (x, y) within `budget` examined cells, crossing soft wraps.
pub(crate) fn select_word(
    t: &Term,
    x: u16,
    y: usize,
    bounds: &[u32],
    budget: usize,
) -> Option<Sel> {
    let cols = t.cols as usize;
    let total = t.total();
    let is_b = |cp: u32| bounds.contains(&cp);
    let cell_at = |x: usize, y: usize| t.line(y).map_or(BLANK, |r| r.cell(x));
    let mut cost = 1usize;
    if cost > budget {
        return None;
    }
    let class = is_b(cell_at(x as usize, y).cp());
    let (mut lx, mut ly) = (x as usize, y);
    loop {
        let prev = if lx > 0 {
            (lx - 1, ly)
        } else if ly > 0 && t.line(ly - 1).is_some_and(|r| r.wrap()) {
            (cols - 1, ly - 1)
        } else {
            break;
        };
        cost += 1;
        if cost > budget {
            return None;
        }
        let c = cell_at(prev.0, prev.1);
        let w = c.wide();
        if w != W_TAIL && w != W_HEAD && is_b(c.cp()) != class {
            break;
        }
        (lx, ly) = prev;
    }
    let (mut rx, mut ry) = (x as usize, y);
    loop {
        let next = if rx + 1 < cols {
            (rx + 1, ry)
        } else if ry + 1 < total && t.line(ry).is_some_and(|r| r.wrap()) {
            (0, ry + 1)
        } else {
            break;
        };
        cost += 1;
        if cost > budget {
            return None;
        }
        let c = cell_at(next.0, next.1);
        let w = c.wide();
        if w != W_TAIL && w != W_HEAD && is_b(c.cp()) != class {
            break;
        }
        (rx, ry) = next;
    }
    Some(Sel {
        sx: lx as u16,
        sy: ly,
        ex: rx as u16,
        ey: ry,
        rect: false,
    })
}
