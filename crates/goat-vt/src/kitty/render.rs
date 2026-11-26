//! Describing kitty placements for renderers: Ghostty's placement render
//! info plus herdr's payload, fingerprint and unicode placeholder handling.

use super::diacritics::DIACRITICS;
use super::{Geom, Image, ImageData, Location, Placement, Storage};
use crate::pane_graphics_files::OwnedExport;
use crate::term::{Style, Term, C_PAL, C_RGB};
use crate::{
    KittyImageDescriptor, KittyImageFormat, KittyImagePlacement, KittyPlacementRenderInfo,
    KITTY_UNICODE_PLACEHOLDER,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

fn api_format(image: &Image) -> KittyImageFormat {
    match image.format {
        super::command::Format::Rgb => KittyImageFormat::Rgb,
        super::command::Format::Png => KittyImageFormat::Png,
        _ => KittyImageFormat::Rgba,
    }
}

/// herdr's payload fingerprint: the length, size, format and data.
fn fingerprint(data: &[u8], width: u32, height: u32, format: KittyImageFormat) -> u64 {
    let mut hasher = DefaultHasher::new();
    data.len().hash(&mut hasher);
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    format.hash(&mut hasher);
    if !data.is_empty() {
        data.hash(&mut hasher);
    }
    hasher.finish()
}

/// The fingerprint of an image when known without hashing pixels.
pub(crate) fn known_fingerprint(image: &Image) -> Option<u64> {
    match &image.data {
        ImageData::NativeFile(f) => Some(f.fingerprint()),
        ImageData::Complete(_) => image.fingerprint.get().copied(),
    }
}

fn image_fingerprint(image: &Image) -> u64 {
    let shown = match (image.shown_frame(), &image.data) {
        (Some(frame), _) => frame,
        (None, ImageData::NativeFile(f)) => return f.fingerprint(),
        (None, ImageData::Complete(d)) => d,
    };
    *image
        .fingerprint
        .get_or_init(|| fingerprint(shown, image.width, image.height, api_format(image)))
}

type Payload = (KittyImageDescriptor, Vec<u8>, Option<Arc<OwnedExport>>);

fn payload<F>(image: &Image, placement_id: u32, needs_data: &mut F) -> Option<Payload>
where
    F: FnMut(KittyImageDescriptor) -> bool,
{
    let source = match &image.data {
        ImageData::NativeFile(f) => Some(f.clone()),
        ImageData::Complete(_) => None,
    };
    let descriptor = KittyImageDescriptor {
        image_id: image.id,
        placement_id,
        image_width: image.width,
        image_height: image.height,
        format: if source.is_some() {
            KittyImageFormat::Rgba
        } else {
            api_format(image)
        },
        data_len: image.shown_frame().map_or(image.data.len(), <[u8]>::len),
        data_fingerprint: image_fingerprint(image),
        source_file: source.is_some(),
    };
    let data = if needs_data(descriptor) {
        match (&source, image.shown_frame(), &image.data) {
            (Some(s), ..) => s.copy_rgba().ok()?,
            (None, Some(frame), _) => frame.to_vec(),
            (None, None, ImageData::Complete(d)) => d.clone(),
            (None, None, ImageData::NativeFile(_)) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    Some((descriptor, data, source))
}

struct ViewportPos {
    col: i32,
    row: i32,
    visible: bool,
}

const HIDDEN: ViewportPos = ViewportPos {
    col: 0,
    row: 0,
    visible: false,
};

fn viewport_pos(storage: &Storage, p: &Placement, image: &Image, g: &Geom) -> ViewportPos {
    let (pin, col_offset, row_offset) = match p.location {
        Location::Pin(pin) => (pin, 0, 0),
        Location::Virtual => return HIDDEN,
        Location::Relative {
            parent,
            horizontal_offset,
            vertical_offset,
        } => {
            let Some(chain) = storage.resolve_chain(parent, horizontal_offset, vertical_offset)
            else {
                return HIDDEN;
            };
            match chain.root.location {
                Location::Pin(pin) => (pin, chain.horizontal_offset, chain.vertical_offset),
                _ => return HIDDEN,
            }
        }
    };
    if pin.garbage || pin.y >= g.total {
        return HIDDEN;
    }
    let row = (pin.y as i64 - g.viewport_top as i64) as i32;
    let row = row.saturating_add(row_offset);
    let col = (pin.x as i32).saturating_add(col_offset);
    let (gc, gr) = p.grid_size(image, &g.m);
    let visible = row as i64 + gr as i64 > 0
        && row < g.m.rows as i32
        && col as i64 + gc as i64 > 0
        && col < g.m.cols as i32;
    ViewportPos { col, row, visible }
}

/// Visible placements of the active screen, ordered by z.
pub(crate) fn placements<F>(t: &Term, mut needs_data: F) -> Vec<KittyImagePlacement>
where
    F: FnMut(KittyImageDescriptor) -> bool,
{
    let screen = t.alt as usize;
    let storage = &t.scr[screen].gfx;
    let g = t.kitty_geom(screen);
    let mut out = Vec::new();
    let mut has_virtual = false;
    for (key, p) in &storage.placements {
        if p.location == Location::Virtual {
            has_virtual = true;
            continue;
        }
        let Some(image) = storage.images.get(&key.image_id) else {
            continue;
        };
        let vp = viewport_pos(storage, p, image, &g);
        if !vp.visible {
            continue;
        }
        if image.compression != super::command::Compression::None {
            continue;
        }
        let Some((d, data, source_file)) = payload(image, key.placement_id.id, &mut needs_data)
        else {
            continue;
        };
        let (pixel_width, pixel_height) = p.pixel_size(image, &g.m);
        let (grid_cols, grid_rows) = p.grid_size(image, &g.m);
        let src = p.source_rect(image);
        out.push(KittyImagePlacement {
            image_id: key.image_id,
            placement_id: key.placement_id.id,
            z: p.z,
            x_offset: p.x_offset,
            y_offset: p.y_offset,
            image_width: image.width,
            image_height: image.height,
            format: d.format,
            data_len: d.data_len,
            data_fingerprint: d.data_fingerprint,
            data,
            source_file,
            render: KittyPlacementRenderInfo {
                pixel_width,
                pixel_height,
                grid_cols,
                grid_rows,
                viewport_col: vp.col,
                viewport_row: vp.row,
                source_x: src.x,
                source_y: src.y,
                source_width: src.width,
                source_height: src.height,
            },
        });
    }
    if has_virtual {
        out.extend(virtual_placements(t, storage, &mut needs_data));
    }
    out.sort_by_key(|p| p.z);
    out
}

#[derive(Clone, Copy)]
struct VirtualCell {
    x: u16,
    y: u16,
    image_id_low: u32,
    image_id_high: Option<u32>,
    placement_id: Option<u32>,
    row: Option<u32>,
    col: Option<u32>,
}

#[derive(Clone, Copy)]
struct VirtualRun {
    x: u16,
    y: u16,
    image_id_low: u32,
    image_id_high: Option<u32>,
    placement_id: Option<u32>,
    row: u32,
    col: u32,
    width: u32,
}

impl VirtualRun {
    fn from_cell(c: VirtualCell) -> VirtualRun {
        VirtualRun {
            x: c.x,
            y: c.y,
            image_id_low: c.image_id_low,
            image_id_high: c.image_id_high,
            placement_id: c.placement_id,
            row: c.row.unwrap_or(0),
            col: c.col.unwrap_or(0),
            width: 1,
        }
    }

    fn append(&mut self, c: VirtualCell) -> bool {
        if self.image_id_low != c.image_id_low
            || self.placement_id != c.placement_id
            || c.row.is_some_and(|r| r != self.row)
            || c.col.is_some_and(|col| col != self.col + self.width)
            || c.image_id_high
                .is_some_and(|h| Some(h) != self.image_id_high)
        {
            return false;
        }
        self.width += 1;
        true
    }

    fn image_id(self) -> u32 {
        self.image_id_low | (self.image_id_high.unwrap_or(0) << 24)
    }

    fn placement_id(self) -> u32 {
        self.placement_id.unwrap_or(0)
    }

    fn synthetic_placement_id(self) -> u32 {
        let mut hasher = DefaultHasher::new();
        self.image_id().hash(&mut hasher);
        self.placement_id().hash(&mut hasher);
        self.row.hash(&mut hasher);
        self.col.hash(&mut hasher);
        self.width.hash(&mut hasher);
        self.x.hash(&mut hasher);
        self.y.hash(&mut hasher);
        1 + ((hasher.finish() as u32) % 900_000)
    }
}

fn color_to_id(c: u32) -> Option<u32> {
    match c & 0xff00_0000 {
        C_PAL => Some(c & 0xff),
        C_RGB => Some(c & 0x00ff_ffff),
        _ => None,
    }
}

fn diacritic_index(cp: u32) -> Option<u32> {
    DIACRITICS.binary_search(&cp).ok().map(|i| i as u32)
}

fn virtual_cell(x: u16, y: u16, extra: &[u32], style: &Style) -> VirtualCell {
    VirtualCell {
        x,
        y,
        image_id_low: color_to_id(style.fg).unwrap_or(0),
        image_id_high: extra
            .get(2)
            .and_then(|c| diacritic_index(*c))
            .filter(|h| *h <= u8::MAX as u32),
        placement_id: color_to_id(style.ul).filter(|id| *id != 0),
        row: extra.first().and_then(|c| diacritic_index(*c)),
        col: extra.get(1).and_then(|c| diacritic_index(*c)),
    }
}

fn scale_u32(value: u32, source: u32, dest: u32) -> u32 {
    (value as u64 * source as u64 / dest.max(1) as u64).min(u32::MAX as u64) as u32
}

fn virtual_placements<F>(
    t: &Term,
    storage: &Storage,
    needs_data: &mut F,
) -> Vec<KittyImagePlacement>
where
    F: FnMut(KittyImageDescriptor) -> bool,
{
    let cols = t.cols.max(1);
    let rows = t.rows.max(1);
    let cell_width = (t.width_px / cols as u32).max(1);
    let cell_height = (t.height_px / rows as u32).max(1);
    let screen = t.screen();
    let top = t.viewport_top();
    let default_style = Style::default();
    let mut runs = Vec::new();
    for y in 0..rows {
        let Some(row) = screen.lines.get(top + y as usize) else {
            continue;
        };
        let mut current: Option<VirtualRun> = None;
        for x in 0..cols {
            let c = row.cell(x as usize);
            if c.cp() != KITTY_UNICODE_PLACEHOLDER {
                if let Some(run) = current.take() {
                    runs.push(run);
                }
                continue;
            }
            let style = t.styles.items.get(c.s as usize).unwrap_or(&default_style);
            let cell = virtual_cell(x, y, row.extra(x as usize), style);
            if let Some(run) = current.as_mut() {
                if run.append(cell) {
                    continue;
                }
                runs.push(*run);
            }
            current = Some(VirtualRun::from_cell(cell));
        }
        if let Some(run) = current {
            runs.push(run);
        }
    }
    let mut out = Vec::new();
    for run in runs {
        let image_id = run.image_id();
        let want = run.placement_id();
        let spec = storage.placements.iter().find(|(k, p)| {
            p.location == Location::Virtual
                && k.image_id == image_id
                && (want == 0 || k.placement_id.id == want)
        });
        let Some((_, spec)) = spec else { continue };
        let Some(image) = storage.images.get(&image_id) else {
            continue;
        };
        if image.compression != super::command::Compression::None {
            continue;
        }
        let (w, h) = (image.width, image.height);
        let grid_cols = if spec.columns == 0 {
            w.saturating_add(cell_width - 1) / cell_width
        } else {
            spec.columns
        }
        .max(1);
        let grid_rows = if spec.rows == 0 {
            h.saturating_add(cell_height - 1) / cell_height
        } else {
            spec.rows
        }
        .max(1);
        if run.col >= grid_cols || run.row >= grid_rows {
            continue;
        }
        let visible_cols = run.width.min(grid_cols - run.col).max(1);
        let source_x = scale_u32(run.col, w, grid_cols);
        let source_y = scale_u32(run.row, h, grid_rows);
        let source_width = scale_u32(visible_cols, w, grid_cols)
            .max(1)
            .min(w.saturating_sub(source_x));
        let source_height = scale_u32(1, h, grid_rows)
            .max(1)
            .min(h.saturating_sub(source_y));
        if source_width == 0 || source_height == 0 {
            continue;
        }
        let placement_id = run.synthetic_placement_id();
        let Some((d, data, source_file)) = payload(image, placement_id, needs_data) else {
            continue;
        };
        out.push(KittyImagePlacement {
            image_id,
            placement_id,
            z: spec.z,
            x_offset: 0,
            y_offset: 0,
            image_width: w,
            image_height: h,
            format: d.format,
            data_len: d.data_len,
            data_fingerprint: d.data_fingerprint,
            data,
            source_file,
            render: KittyPlacementRenderInfo {
                pixel_width: visible_cols.saturating_mul(cell_width).max(1),
                pixel_height: cell_height.max(1),
                grid_cols: visible_cols,
                grid_rows: 1,
                viewport_col: run.x as i32,
                viewport_row: run.y as i32,
                source_x,
                source_y,
                source_width,
                source_height,
            },
        });
    }
    out
}

/// Whether the storage holds any placements (for the empty-generation cache).
pub(crate) fn has_placements(storage: &Storage) -> bool {
    !storage.placements.is_empty()
}
