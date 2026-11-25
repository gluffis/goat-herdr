//! Packed scrollback rows: a cold history row's cells and graphemes encoded
//! as varint runs, typically an eighth of the cell array's size.
//!
//! Layout: the row's accounted byte size (so the scrollback budget is
//! unchanged by packing), the cell count, then runs of cells sharing their
//! attribute bits, style and link (`len, attrs, style, link, code points`),
//! then the graphemes (`count, (column, len, code points)*`). Everything is
//! a LEB128 varint.

use super::{Cell, Graphemes, CPM};

fn put(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    /// Most values are ASCII code points and small attributes: one byte.
    #[inline(always)]
    fn get(&mut self) -> u32 {
        if let Some(&b) = self.data.get(self.pos) {
            if b < 0x80 {
                self.pos += 1;
                return u32::from(b);
            }
        }
        self.get_long()
    }
    fn get_long(&mut self) -> u32 {
        let mut v = 0u32;
        let mut shift = 0;
        while let Some(&b) = self.data.get(self.pos) {
            self.pos += 1;
            v |= u32::from(b & 0x7F) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        v
    }
}

/// Encode a row's cells and graphemes, with its accounted size.
pub(super) fn pack(cells: &[Cell], gr: Option<&Graphemes>, accounted: usize) -> Box<[u8]> {
    let mut out = Vec::with_capacity(8 + cells.len() + cells.len() / 4);
    put(&mut out, u32::try_from(accounted).unwrap_or(u32::MAX));
    put(&mut out, cells.len() as u32);
    let mut i = 0;
    while i < cells.len() {
        let head = cells[i];
        let attrs = head.c & !CPM;
        let mut j = i + 1;
        while j < cells.len()
            && cells[j].c & !CPM == attrs
            && cells[j].s == head.s
            && cells[j].l == head.l
        {
            j += 1;
        }
        put(&mut out, (j - i) as u32);
        put(&mut out, attrs >> 21);
        put(&mut out, u32::from(head.s));
        put(&mut out, u32::from(head.l));
        for c in &cells[i..j] {
            put(&mut out, c.c & CPM);
        }
        i = j;
    }
    let gr = gr.map_or(&[][..], |g| g.as_slice());
    put(&mut out, gr.len() as u32);
    for (x, cps) in gr {
        put(&mut out, u32::from(*x));
        put(&mut out, cps.len() as u32);
        for &cp in cps.iter() {
            put(&mut out, cp);
        }
    }
    out.into_boxed_slice()
}

/// The accounted byte size stored with a packed row.
pub(super) fn accounted(data: &[u8]) -> usize {
    Reader { data, pos: 0 }.get() as usize
}

/// Decode a packed row's cells and graphemes.
pub(super) fn unpack(data: &[u8]) -> (Vec<Cell>, Option<Box<Graphemes>>) {
    let mut cells = Vec::new();
    let gr = unpack_into(data, &mut cells);
    (cells, gr)
}

/// Decode a packed row into `cells` (cleared first, its capacity reused).
pub(super) fn unpack_into(data: &[u8], cells: &mut Vec<Cell>) -> Option<Box<Graphemes>> {
    let mut r = Reader { data, pos: 0 };
    r.get();
    let n = r.get() as usize;
    cells.clear();
    cells.reserve_exact(n);
    while cells.len() < n && r.pos < data.len() {
        let len = r.get() as usize;
        let attrs = r.get() << 21;
        let s = r.get() as u16;
        let l = r.get() as u16;
        let take = len.min(n - cells.len());
        cells.extend((0..take).map(|_| Cell {
            c: attrs | (r.get() & CPM),
            s,
            l,
        }));
    }
    let count = r.get() as usize;
    (count > 0).then(|| {
        let mut g: Graphemes = Vec::with_capacity(count);
        for _ in 0..count {
            let x = r.get() as u16;
            let len = r.get() as usize;
            let cps: Box<[u32]> = (0..len).map(|_| r.get()).collect();
            g.push((x, cps));
        }
        Box::new(g)
    })
}

#[cfg(test)]
mod tests {
    use super::super::{GR_BIT, PEN_BLANK, PROT};
    use super::*;

    #[test]
    fn packed_rows_round_trip_every_cell_bit() {
        let mut cells = Vec::new();
        for (i, cp) in [0x41u32, 0, 0x10FFFF, 0x4E00, 0x1F600, 0x20]
            .into_iter()
            .enumerate()
        {
            for attrs in [
                0,
                1 << 21,
                2 << 21,
                3 << 21,
                GR_BIT,
                PEN_BLANK,
                PROT,
                PROT | GR_BIT | (3 << 21),
            ] {
                cells.push(Cell {
                    c: cp | attrs,
                    s: (i * 7) as u16 % 3,
                    l: if i % 2 == 0 { 0 } else { u16::MAX },
                });
                cells.push(Cell {
                    c: cp | attrs,
                    s: 1,
                    l: 0,
                });
            }
        }
        let gr: Graphemes = vec![
            (0, vec![0x301].into()),
            (500, vec![0x200D, 0x1F469, 0xFE0F].into()),
        ];
        let data = pack(&cells, Some(&gr), 123_456);
        assert_eq!(accounted(&data), 123_456);
        let (back, back_gr) = unpack(&data);
        assert_eq!(back, cells);
        assert_eq!(back_gr.as_deref(), Some(&gr));
        let (empty, none) = unpack(&pack(&[], None, 64));
        assert!(empty.is_empty() && none.is_none());
    }
}
