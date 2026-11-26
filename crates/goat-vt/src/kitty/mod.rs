//! Kitty graphics protocol: image storage and placements, ported from
//! Ghostty's terminal/kitty/graphics_*.zig. Storage is per screen; placement
//! anchors are pins into the screen's rows.

pub(crate) mod animation;
pub(crate) mod command;
mod diacritics;
pub(crate) mod load;
pub(crate) mod render;

use command::{Compression, Format};
use load::{Limits, LoadingImage};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// Process-wide generation counter shared by every storage (Ghostty).
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageError {
    OutOfMemory,
    InsufficientData,
    InvalidData,
    DecompressionFailed,
    DimensionsRequired,
    DimensionsTooLarge,
    FilePathTooLong,
    TemporaryFileNotInTempDir,
    TemporaryFileNotNamedCorrectly,
    UnsupportedFormat,
    UnsupportedMedium,
    UnsupportedDepth,
}

impl ImageError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            ImageError::OutOfMemory => "ENOMEM: out of memory",
            ImageError::InsufficientData => "ENODATA: insufficient data",
            ImageError::InvalidData => "EINVAL: invalid data",
            ImageError::DecompressionFailed => "EINVAL: decompression failed",
            ImageError::FilePathTooLong => "EINVAL: file path too long",
            ImageError::TemporaryFileNotInTempDir => "EINVAL: temporary file not in temp dir",
            ImageError::TemporaryFileNotNamedCorrectly => {
                "EINVAL: temporary file not named correctly"
            }
            ImageError::UnsupportedFormat => "EINVAL: unsupported format",
            ImageError::UnsupportedMedium => "EINVAL: unsupported medium",
            ImageError::UnsupportedDepth => "EINVAL: unsupported pixel depth",
            ImageError::DimensionsRequired => "EINVAL: dimensions required",
            ImageError::DimensionsTooLarge => "EINVAL: dimensions too large",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ImageData {
    Complete(Vec<u8>),
    NativeFile(load::NativeFile),
}

impl Default for ImageData {
    fn default() -> Self {
        ImageData::Complete(Vec::new())
    }
}

impl ImageData {
    pub(crate) fn len(&self) -> usize {
        match self {
            ImageData::Complete(d) => d.len(),
            ImageData::NativeFile(f) => f.len(),
        }
    }

    pub(crate) fn bytes(&self) -> Option<&[u8]> {
        match self {
            ImageData::Complete(d) => Some(d),
            ImageData::NativeFile(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Image {
    pub id: u32,
    pub number: u32,
    pub width: u32,
    pub height: u32,
    pub format: Format,
    pub compression: Compression,
    pub data: ImageData,
    pub transient: bool,
    pub implicit_id: bool,
    pub placement_count: u32,
    pub generation: u64,
    /// Payload fingerprint of the displayed pixels, computed when first
    /// needed and reset when they change.
    pub fingerprint: std::sync::OnceLock<u64>,
    /// Set by the first animation command; replacing the image drops it.
    pub animation: Option<Box<animation::Animation>>,
}

impl Default for Image {
    fn default() -> Self {
        Image {
            id: 0,
            number: 0,
            width: 0,
            height: 0,
            format: Format::Rgb,
            compression: Compression::None,
            data: ImageData::default(),
            transient: false,
            implicit_id: false,
            placement_count: 0,
            generation: 0,
            fingerprint: std::sync::OnceLock::new(),
            animation: None,
        }
    }
}

impl Image {
    /// Bytes reserved against the storage limit: base data plus frames.
    pub(crate) fn storage_size(&self) -> usize {
        self.data.len() + self.animation.as_ref().map_or(0, |a| a.frame_bytes())
    }

    /// The displayed animation frame when it is not the root frame.
    pub(crate) fn shown_frame(&self) -> Option<&[u8]> {
        let anim = self.animation.as_ref()?;
        let i = anim.current_index.checked_sub(1)?;
        anim.frames.get(i as usize).map(|f| f.data.as_slice())
    }

    /// Pixels of 1-based frame `number`; frame 1 is the image data.
    pub(crate) fn frame_data(&self, number: u32) -> Option<&[u8]> {
        match number {
            0 => None,
            1 => self.data.bytes(),
            n => self
                .animation
                .as_ref()?
                .frames
                .get(n as usize - 2)
                .map(|f| f.data.as_slice()),
        }
    }

    pub(crate) fn frame_data_mut(&mut self, number: u32) -> Option<&mut [u8]> {
        match number {
            0 => None,
            1 => match &mut self.data {
                ImageData::Complete(d) => Some(d.as_mut_slice()),
                ImageData::NativeFile(_) => None,
            },
            n => self
                .animation
                .as_mut()?
                .frames
                .get_mut(n as usize - 2)
                .map(|f| f.data.as_mut_slice()),
        }
    }
}

/// A tracked position: an index into the screen's rows (history included)
/// and a column. Row operations keep it current; `garbage` marks a pin
/// whose row was pruned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pin {
    pub y: usize,
    pub x: u16,
    pub garbage: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PlacementId {
    /// External ids are chosen by the client; internal ones by us.
    pub external: bool,
    pub id: u32,
}

impl PlacementId {
    fn preferred_over(self, other: PlacementId) -> bool {
        if self.external != other.external {
            return self.external;
        }
        self.id < other.id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PlacementKey {
    pub image_id: u32,
    pub placement_id: PlacementId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Location {
    Pin(Pin),
    Virtual,
    Relative {
        parent: PlacementKey,
        horizontal_offset: i32,
        vertical_offset: i32,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Placement {
    pub location: Location,
    pub x_offset: u32,
    pub y_offset: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub columns: u32,
    pub rows: u32,
    pub z: i32,
}

/// Terminal size facts placement geometry depends on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Metrics {
    pub cols: u16,
    pub rows: u16,
    pub width_px: u32,
    pub height_px: u32,
}

impl Metrics {
    fn cell_width(&self) -> u32 {
        self.width_px / self.cols as u32
    }
    fn cell_height(&self) -> u32 {
        self.height_px / self.rows as u32
    }
}

/// Where the screen's active area and rows are, for pin conversions.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geom {
    pub m: Metrics,
    /// Index of the first active row.
    pub base: usize,
    /// Number of rows, history included.
    pub total: usize,
    /// Index of the first viewport row.
    pub viewport_top: usize,
}

impl Geom {
    /// The active row of `pin`, if it is in the active area.
    pub(crate) fn active_y(&self, pin: &Pin) -> Option<usize> {
        (pin.y >= self.base && pin.y < self.total).then(|| pin.y - self.base)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SourceRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Rect {
    pub top_left: Pin,
    pub bottom_right: Pin,
}

impl Rect {
    fn contains(&self, y: usize, x: u16) -> bool {
        x >= self.top_left.x
            && x <= self.bottom_right.x
            && y >= self.top_left.y
            && y <= self.bottom_right.y
    }
}

fn saturating_mul(a: u32, b: u32) -> u32 {
    a.saturating_mul(b)
}

fn scale_dimension(value: u32, numerator: u32, denominator: u32) -> u32 {
    if denominator == 0 {
        return 0;
    }
    let rounded = (value as u64 * numerator as u64 + denominator as u64 / 2) / denominator as u64;
    u32::try_from(rounded).unwrap_or(u32::MAX)
}

fn div_ceil(a: u32, b: u32) -> u32 {
    if b == 0 {
        0
    } else {
        a.div_ceil(b)
    }
}

impl Placement {
    pub(crate) fn source_rect(&self, image: &Image) -> SourceRect {
        let x = self.source_x.min(image.width);
        let y = self.source_y.min(image.height);
        SourceRect {
            x,
            y,
            width: (if self.source_width > 0 {
                self.source_width
            } else {
                image.width
            })
            .min(image.width - x),
            height: (if self.source_height > 0 {
                self.source_height
            } else {
                image.height
            })
            .min(image.height - y),
        }
    }

    pub(crate) fn cell_offset(&self, m: &Metrics) -> (u32, u32) {
        let cw = m.cell_width();
        let ch = m.cell_height();
        (
            if cw > 0 { self.x_offset.min(cw - 1) } else { 0 },
            if ch > 0 { self.y_offset.min(ch - 1) } else { 0 },
        )
    }

    pub(crate) fn pixel_size(&self, image: &Image, m: &Metrics) -> (u32, u32) {
        let src = self.source_rect(image);
        let (width, height) = (src.width, src.height);
        if self.columns == 0 && self.rows == 0 {
            return (width, height);
        }
        let cw = m.cell_width();
        let ch = m.cell_height();
        let (ox, oy) = self.cell_offset(m);
        if self.columns > 0 && self.rows > 0 {
            return (
                saturating_mul(cw, self.columns).saturating_sub(ox),
                saturating_mul(ch, self.rows).saturating_sub(oy),
            );
        }
        if self.columns > 0 {
            let w = saturating_mul(cw, self.columns).saturating_sub(ox);
            return (w, scale_dimension(w, height, width));
        }
        let h = saturating_mul(ch, self.rows).saturating_sub(oy);
        (scale_dimension(h, width, height), h)
    }

    pub(crate) fn grid_size(&self, image: &Image, m: &Metrics) -> (u32, u32) {
        if self.columns > 0 && self.rows > 0 {
            return (self.columns, self.rows);
        }
        let (w, h) = self.pixel_size(image, m);
        let (ox, oy) = self.cell_offset(m);
        (
            div_ceil(w.saturating_add(ox), m.cell_width()),
            div_ceil(h.saturating_add(oy), m.cell_height()),
        )
    }

    pub(crate) fn clip_top(&mut self, image: &Image, m: &Metrics, count: u32, span: u32) -> bool {
        let src = self.source_rect(image);
        let crop = if self.rows > 0 {
            (src.height as u64 * count as u64 / span as u64) as u32
        } else {
            saturating_mul(m.cell_height(), count)
        };
        if crop >= src.height {
            return false;
        }
        self.source_x = src.x;
        self.source_y = src.y + crop;
        self.source_width = src.width;
        self.source_height = src.height - crop;
        if self.rows > 0 {
            self.rows -= count;
        }
        true
    }

    pub(crate) fn clip_bottom(
        &mut self,
        image: &Image,
        m: &Metrics,
        count: u32,
        span: u32,
    ) -> bool {
        let src = self.source_rect(image);
        if src.height == 0 {
            return false;
        }
        if self.rows > 0 {
            let crop = (src.height as u64 * count as u64 / span as u64) as u32;
            if crop >= src.height {
                return false;
            }
            self.source_height = src.height - crop;
            self.rows -= count;
        } else {
            let visible = saturating_mul(m.cell_height(), span - count);
            let offset = self.cell_offset(m).1;
            if visible <= offset {
                return false;
            }
            self.source_height = src.height.min(visible - offset);
        }
        self.source_x = src.x;
        self.source_y = src.y;
        self.source_width = src.width;
        true
    }

    pub(crate) fn rect(&self, image: &Image, g: &Geom) -> Option<Rect> {
        let (cols, rows) = self.grid_size(image, &g.m);
        let Location::Pin(pin) = self.location else {
            return None;
        };
        if pin.garbage || cols == 0 || rows == 0 {
            return None;
        }
        let y = (pin.y + (rows as usize - 1)).min(g.total.saturating_sub(1));
        let x = (pin.x as u32)
            .saturating_add(cols - 1)
            .min(g.m.cols as u32 - 1) as u16;
        Some(Rect {
            top_left: pin,
            bottom_right: Pin {
                y,
                x,
                garbage: false,
            },
        })
    }
}

pub(crate) const PARENT_CHAIN_LIMIT: usize = 8;

#[derive(Clone, Copy, Debug)]
pub(crate) enum ParentError {
    ParentImageNotFound,
    ParentPlacementNotFound,
    SelfParent,
    Cycle,
    TooDeep,
    AncestorNotFound,
}

impl ParentError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            ParentError::ParentImageNotFound => "ENOPARENT: parent image not found",
            ParentError::ParentPlacementNotFound => "ENOPARENT: parent placement not found",
            ParentError::SelfParent => "EINVAL: placement cannot be its own parent",
            ParentError::Cycle => "ECYCLE: parent chain creates a cycle",
            ParentError::TooDeep => "ETOODEEP: parent chain too deep",
            ParentError::AncestorNotFound => "ENOENT: parent chain ancestor not found",
        }
    }
}

pub(crate) struct ResolvedChain {
    pub root: Placement,
    pub horizontal_offset: i32,
    pub vertical_offset: i32,
}

pub(crate) struct Storage {
    pub dirty: bool,
    pub generation: u64,
    next_image_id: u32,
    next_internal_placement_id: u32,
    pub images: BTreeMap<u32, Image>,
    pub placements: BTreeMap<PlacementKey, Placement>,
    pub loading: Option<Box<LoadingImage>>,
    pub limits: Limits,
    pub total_bytes: usize,
    pub total_limit: usize,
}

impl Storage {
    pub(crate) fn new(total_limit: usize, limits: Limits) -> Storage {
        Storage {
            dirty: false,
            generation: 0,
            next_image_id: 2_147_483_647,
            next_internal_placement_id: 0,
            images: BTreeMap::new(),
            placements: BTreeMap::new(),
            loading: None,
            limits,
            total_bytes: 0,
            total_limit,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.total_limit != 0
    }

    pub(crate) fn mark_mutated(&mut self) {
        self.dirty = true;
        self.generation = next_generation();
    }

    pub(crate) fn set_limit(&mut self, limit: usize) {
        if limit == 0 {
            let limits = self.limits.clone();
            *self = Storage::new(0, limits);
            self.mark_mutated();
        }
        if limit < self.total_bytes {
            let req = self.total_bytes - limit;
            self.evict_except(req, None);
        }
        self.total_limit = limit;
    }

    pub(crate) fn next_image_id(&mut self, implicit: bool) -> u32 {
        let mut id = if implicit { self.next_image_id } else { 1 };
        for _ in 0..self.images.len() + 2 {
            if id != 0 && !self.images.contains_key(&id) {
                break;
            }
            id = id.wrapping_add(1);
        }
        if id == 0 {
            id = 1;
        }
        if implicit {
            self.next_image_id = id.wrapping_add(1);
        }
        id
    }

    pub(crate) fn add_image(&mut self, mut img: Image) -> Result<(), ImageError> {
        let new_len = img.data.len();
        if new_len > self.total_limit {
            return Err(ImageError::OutOfMemory);
        }
        let old_len = self.images.get(&img.id).map_or(0, Image::storage_size);
        let total = self.total_bytes - old_len + new_len;
        if total > self.total_limit {
            let req = total - self.total_limit;
            if !self.evict_except(req, Some(img.id)) {
                return Err(ImageError::OutOfMemory);
            }
        }
        if let Some(old) = self.images.remove(&img.id) {
            self.remove_placements_by_image_id(old.id, &mut |_| {});
            self.images.insert(old.id, old);
            self.remove_orphans(false);
            if let Some(old) = self.images.remove(&img.id) {
                self.total_bytes -= old.storage_size();
            }
        }
        img.placement_count = 0;
        self.total_bytes += new_len;
        self.mark_mutated();
        img.generation = self.generation;
        self.images.insert(img.id, img);
        Ok(())
    }

    /// Add or replace a placement. `id` 0 picks an internal id.
    pub(crate) fn add_placement(
        &mut self,
        image_id: u32,
        placement_id: u32,
        p: Placement,
    ) -> Result<(), ImageError> {
        self.reap_garbage();
        let key = PlacementKey {
            image_id,
            placement_id: if placement_id == 0 {
                let id = self.next_internal_placement_id;
                self.next_internal_placement_id = id.wrapping_add(1);
                PlacementId {
                    external: false,
                    id,
                }
            } else {
                PlacementId {
                    external: true,
                    id: placement_id,
                }
            },
        };
        if !self.placements.contains_key(&key) {
            let img = self
                .images
                .get_mut(&image_id)
                .ok_or(ImageError::InvalidData)?;
            img.placement_count = img
                .placement_count
                .checked_add(1)
                .filter(|c| *c < (1 << 30))
                .ok_or(ImageError::OutOfMemory)?;
        }
        self.placements.insert(key, p);
        self.mark_mutated();
        Ok(())
    }

    /// Remove placements whose rows were pruned.
    pub(crate) fn reap_garbage(&mut self) {
        let keys: Vec<PlacementKey> = self
            .placements
            .iter()
            .filter(|(_, p)| matches!(p.location, Location::Pin(pin) if pin.garbage))
            .map(|(k, _)| *k)
            .collect();
        if keys.is_empty() {
            return;
        }
        for k in keys {
            self.remove_placement(&k);
        }
        self.remove_orphans(false);
        self.mark_mutated();
    }

    pub(crate) fn remove_placement(&mut self, key: &PlacementKey) {
        if self.placements.remove(key).is_some() {
            if let Some(img) = self.images.get_mut(&key.image_id) {
                img.placement_count = img.placement_count.saturating_sub(1);
            }
        }
    }

    fn remove_placements_by_image_id(&mut self, image_id: u32, on: &mut dyn FnMut(u32)) {
        let keys: Vec<PlacementKey> = self
            .placements
            .keys()
            .filter(|k| k.image_id == image_id)
            .copied()
            .collect();
        for k in keys {
            self.remove_placement(&k);
            on(k.image_id);
        }
    }

    /// Remove relative placements whose parent is gone, repeatedly. With
    /// `delete_unused`, their images go too once unused.
    pub(crate) fn remove_orphans(&mut self, delete_unused: bool) -> bool {
        let mut any = false;
        loop {
            let orphans: Vec<PlacementKey> = self
                .placements
                .iter()
                .filter(|(_, p)| match p.location {
                    Location::Relative { parent, .. } => !self.placements.contains_key(&parent),
                    _ => false,
                })
                .map(|(k, _)| *k)
                .collect();
            if orphans.is_empty() {
                return any;
            }
            any = true;
            for k in orphans {
                self.remove_placement(&k);
                if delete_unused {
                    self.delete_if_unused(k.image_id);
                }
            }
        }
    }

    pub(crate) fn resolve_parent(
        &mut self,
        child: Option<PlacementKey>,
        parent_image_id: u32,
        parent_placement_id: u32,
    ) -> Result<PlacementKey, ParentError> {
        self.reap_garbage();
        if !self.images.contains_key(&parent_image_id) {
            return Err(ParentError::ParentImageNotFound);
        }
        let parent = if parent_placement_id > 0 {
            let key = PlacementKey {
                image_id: parent_image_id,
                placement_id: PlacementId {
                    external: true,
                    id: parent_placement_id,
                },
            };
            if !self.placements.contains_key(&key) {
                return Err(ParentError::ParentPlacementNotFound);
            }
            key
        } else {
            let mut best: Option<PlacementId> = None;
            for k in self.placements.keys() {
                if k.image_id != parent_image_id {
                    continue;
                }
                match best {
                    None => best = Some(k.placement_id),
                    Some(b) if k.placement_id.preferred_over(b) => best = Some(k.placement_id),
                    _ => {}
                }
            }
            PlacementKey {
                image_id: parent_image_id,
                placement_id: best.ok_or(ParentError::ParentPlacementNotFound)?,
            }
        };
        if child == Some(parent) {
            return Err(ParentError::SelfParent);
        }
        let mut depth = 1;
        let mut key = parent;
        loop {
            if child == Some(key) {
                return Err(ParentError::Cycle);
            }
            let p = self
                .placements
                .get(&key)
                .ok_or(ParentError::AncestorNotFound)?;
            match p.location {
                Location::Relative { parent, .. } => {
                    if depth >= PARENT_CHAIN_LIMIT {
                        return Err(ParentError::TooDeep);
                    }
                    depth += 1;
                    key = parent;
                }
                _ => break,
            }
        }
        Ok(parent)
    }

    pub(crate) fn resolve_chain(
        &self,
        parent: PlacementKey,
        horizontal_offset: i32,
        vertical_offset: i32,
    ) -> Option<ResolvedChain> {
        let mut h = horizontal_offset;
        let mut v = vertical_offset;
        let mut key = parent;
        let mut depth = 1;
        loop {
            let p = self.placements.get(&key)?;
            match p.location {
                Location::Relative {
                    parent,
                    horizontal_offset,
                    vertical_offset,
                } => {
                    if depth >= PARENT_CHAIN_LIMIT {
                        return None;
                    }
                    depth += 1;
                    h = h.saturating_add(horizontal_offset);
                    v = v.saturating_add(vertical_offset);
                    key = parent;
                }
                _ => {
                    return Some(ResolvedChain {
                        root: *p,
                        horizontal_offset: h,
                        vertical_offset: v,
                    })
                }
            }
        }
    }

    pub(crate) fn image_by_number(&self, number: u32) -> Option<&Image> {
        let mut newest: Option<&Image> = None;
        for img in self.images.values() {
            if img.number == number && newest.is_none_or(|n| img.generation > n.generation) {
                newest = Some(img);
            }
        }
        newest
    }

    pub(crate) fn image_id_by_id_or_number(&self, image_id: u32, number: u32) -> Option<u32> {
        if image_id != 0 {
            return self.images.contains_key(&image_id).then_some(image_id);
        }
        self.image_by_number(number).map(|i| i.id)
    }

    /// The displayed pixels of `image_id` changed without re-adding it:
    /// stamp a fresh generation so renderers replace what they hold.
    pub(crate) fn mark_image_content_changed(&mut self, image_id: u32) {
        self.mark_mutated();
        if let Some(img) = self.images.get_mut(&image_id) {
            img.generation = self.generation;
            img.fingerprint = std::sync::OnceLock::new();
        }
    }

    /// Read a retained native file into memory so animation commands can
    /// edit it (Ghostty's materializeBacking).
    pub(crate) fn materialize(&mut self, image_id: u32) -> Result<(), ImageError> {
        let Some(img) = self.images.get_mut(&image_id) else {
            return Ok(());
        };
        let ImageData::NativeFile(f) = &img.data else {
            return Ok(());
        };
        let bytes = f.copy_rgba().map_err(|_| ImageError::InvalidData)?;
        let before = img.data.len();
        let after = bytes.len();
        img.data = ImageData::Complete(bytes);
        self.total_bytes = self.total_bytes - before + after;
        self.mark_image_content_changed(image_id);
        Ok(())
    }

    /// Convert an image's base data to RGBA in place; all animation
    /// composition happens in RGBA.
    pub(crate) fn convert_to_rgba(&mut self, image_id: u32) {
        let Some(img) = self.images.get_mut(&image_id) else {
            return;
        };
        if img.format == Format::Rgba {
            return;
        }
        let Some(old) = img.data.bytes() else {
            return;
        };
        let rgba = animation::rgba_from_format(img.format, old);
        self.total_bytes = self.total_bytes - old.len() + rgba.len();
        img.data = ImageData::Complete(rgba);
        img.format = Format::Rgba;
        self.mark_image_content_changed(image_id);
    }

    /// Reserve bytes for a new animation frame of `image_id`, evicting other
    /// images if needed. The caller attaches the frame or releases the bytes.
    pub(crate) fn reserve_animation_bytes(
        &mut self,
        image_id: u32,
        bytes: usize,
    ) -> Result<(), ImageError> {
        if bytes > self.total_limit {
            return Err(ImageError::OutOfMemory);
        }
        let total = self.total_bytes + bytes;
        if total > self.total_limit {
            let req = total - self.total_limit;
            if req > self.total_limit || !self.evict_except(req, Some(image_id)) {
                return Err(ImageError::OutOfMemory);
            }
        }
        self.total_bytes += bytes;
        Ok(())
    }

    /// Delete an animation frame (`d=f/F`). Without extra frames the
    /// lowercase form does nothing and the uppercase form deletes the image
    /// and its placements. The frame number is clamped to the last frame,
    /// zero selects the root frame, and deleting the root promotes frame 2.
    fn delete_animation_frame(
        &mut self,
        image_id: u32,
        image_number: u32,
        frame: u32,
        delete: bool,
    ) {
        if image_id == 0 && image_number == 0 {
            return;
        }
        let Some(id) = self.image_id_by_id_or_number(image_id, image_number) else {
            return;
        };
        let Some(img) = self.images.get_mut(&id) else {
            return;
        };
        let Some(anim) = img.animation.as_mut().filter(|a| !a.frames.is_empty()) else {
            if delete {
                self.remove_placements_by_image_id(id, &mut |_| {});
                if let Some(img) = self.images.remove(&id) {
                    self.total_bytes -= img.storage_size();
                }
            }
            return;
        };
        let number = frame.min(anim.frame_count()).max(1);
        let removed_idx = number.saturating_sub(2);
        if number == 1 {
            let promoted = anim.frames.remove(0);
            anim.root_gap_ms = promoted.gap_ms;
            let freed = img.data.len();
            img.data = ImageData::Complete(promoted.data);
            self.total_bytes -= freed;
        } else {
            let removed = anim.frames.remove(removed_idx as usize);
            self.total_bytes -= removed.data.len();
        }
        let Some(anim) = self.images.get_mut(&id).and_then(|i| i.animation.as_mut()) else {
            return;
        };
        let remaining = anim.frames.len() as u32;
        if anim.current_index > remaining || removed_idx == anim.current_index {
            anim.current_index = anim.current_index.min(remaining);
            self.mark_image_content_changed(id);
        } else {
            if removed_idx < anim.current_index {
                anim.current_index -= 1;
            }
            // Ghostty keeps the image generation here even when the shown
            // frame changes (deleting the displayed frame 2 shows the root),
            // so only the payload fingerprint is reset.
            if let Some(img) = self.images.get_mut(&id) {
                img.fingerprint = std::sync::OnceLock::new();
            }
            self.mark_mutated();
        }
    }

    pub(crate) fn delete_if_unused(&mut self, image_id: u32) {
        let Some(img) = self.images.get(&image_id) else {
            return;
        };
        if img.placement_count > 0 {
            return;
        }
        self.total_bytes -= img.storage_size();
        self.images.remove(&image_id);
    }

    /// Remove placements visible in the active area (Ghostty's
    /// deleteVisiblePlacements); pins wholly in history are kept.
    pub(crate) fn delete_visible(&mut self, g: &Geom, delete_unused: bool) {
        let keys: Vec<PlacementKey> = self
            .placements
            .iter()
            .filter(|(k, p)| {
                let Location::Pin(pin) = p.location else {
                    return false;
                };
                if pin.garbage {
                    return false;
                }
                if g.active_y(&pin).is_none() {
                    let Some(img) = self.images.get(&k.image_id) else {
                        return false;
                    };
                    let Some(r) = p.rect(img, g) else {
                        return false;
                    };
                    if g.active_y(&r.bottom_right).is_none() {
                        return false;
                    }
                }
                true
            })
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            self.remove_placement(&k);
            if delete_unused {
                self.delete_if_unused(k.image_id);
            }
        }
    }

    fn delete_by_id(&mut self, image_id: u32, placement_id: u32, delete_unused: bool) {
        let mut matched = placement_id == 0;
        if placement_id == 0 {
            self.remove_placements_by_image_id(image_id, &mut |_| {});
        } else {
            let key = PlacementKey {
                image_id,
                placement_id: PlacementId {
                    external: true,
                    id: placement_id,
                },
            };
            if self.placements.contains_key(&key) {
                self.remove_placement(&key);
                matched = true;
            }
        }
        if delete_unused && matched {
            self.delete_if_unused(image_id);
        }
    }

    /// Remove placements whose rectangle covers (`y`, `x`), filtered.
    fn delete_intersecting(
        &mut self,
        g: &Geom,
        y: usize,
        x: u16,
        delete_unused: bool,
        z: Option<i32>,
    ) {
        let keys: Vec<PlacementKey> = self
            .placements
            .iter()
            .filter(|(k, p)| {
                let Some(img) = self.images.get(&k.image_id) else {
                    return false;
                };
                let Some(r) = p.rect(img, g) else {
                    return false;
                };
                r.contains(y, x) && z.is_none_or(|z| p.z == z)
            })
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            self.remove_placement(&k);
            if delete_unused {
                self.delete_if_unused(k.image_id);
            }
        }
    }

    /// Execute a delete command. `cursor` is the active cursor position.
    pub(crate) fn delete(&mut self, g: &Geom, cursor: (u16, u16), d: &command::Delete) {
        use command::DeleteAction as A;
        let placements_before = self.placements.len();
        let images_before = self.images.len();
        let delete = d.delete;
        match d.action {
            A::All => self.delete_visible(g, delete),
            A::Id {
                image_id,
                placement_id,
            } => self.delete_by_id(image_id, placement_id, delete),
            A::Newest {
                image_number,
                placement_id,
            } => {
                if let Some(id) = self.image_by_number(image_number).map(|i| i.id) {
                    self.delete_by_id(id, placement_id, delete);
                }
            }
            A::IntersectCursor => {
                let (x, y) = cursor;
                self.delete_intersecting(g, g.base + y as usize, x, delete, None);
            }
            A::IntersectCell { x, y } | A::IntersectCellZ { x, y, .. } => {
                let z = match d.action {
                    A::IntersectCellZ { z, .. } => Some(z),
                    _ => None,
                };
                if x > 0 && y > 0 {
                    let (x, y) = (x - 1, y - 1);
                    if x <= u16::MAX as u32 && y < g.m.rows as u32 {
                        self.delete_intersecting(g, g.base + y as usize, x as u16, delete, z);
                    }
                }
            }
            A::Column { x } => {
                if x > 0 {
                    let x = x - 1;
                    let keys: Vec<PlacementKey> = self
                        .placements
                        .iter()
                        .filter(|(k, p)| {
                            let Some(img) = self.images.get(&k.image_id) else {
                                return false;
                            };
                            p.rect(img, g).is_some_and(|r| {
                                r.top_left.x as u32 <= x && r.bottom_right.x as u32 >= x
                            })
                        })
                        .map(|(k, _)| *k)
                        .collect();
                    for k in keys {
                        self.remove_placement(&k);
                        if delete {
                            self.delete_if_unused(k.image_id);
                        }
                    }
                }
            }
            A::Row { y } => {
                if y > 0 && y - 1 < g.m.rows as u32 {
                    let row = g.base + (y - 1) as usize;
                    let keys: Vec<PlacementKey> = self
                        .placements
                        .iter()
                        .filter(|(k, p)| {
                            let Some(img) = self.images.get(&k.image_id) else {
                                return false;
                            };
                            p.rect(img, g)
                                .is_some_and(|r| row >= r.top_left.y && row <= r.bottom_right.y)
                        })
                        .map(|(k, _)| *k)
                        .collect();
                    for k in keys {
                        self.remove_placement(&k);
                        if delete {
                            self.delete_if_unused(k.image_id);
                        }
                    }
                }
            }
            A::Z { z } => {
                let keys: Vec<PlacementKey> = self
                    .placements
                    .iter()
                    .filter(|(_, p)| p.location != Location::Virtual && p.z == z)
                    .map(|(k, _)| *k)
                    .collect();
                for k in keys {
                    self.remove_placement(&k);
                    if delete {
                        self.delete_if_unused(k.image_id);
                    }
                }
            }
            A::Range { first, last } => {
                if last != 0 && first <= last {
                    let keys: Vec<PlacementKey> = self
                        .placements
                        .keys()
                        .filter(|k| k.image_id >= first && k.image_id <= last)
                        .copied()
                        .collect();
                    for k in keys {
                        self.remove_placement(&k);
                    }
                    if delete {
                        let ids: Vec<u32> = self
                            .images
                            .keys()
                            .filter(|id| **id >= first && **id <= last)
                            .copied()
                            .collect();
                        for id in ids {
                            self.delete_if_unused(id);
                        }
                    }
                }
            }
            A::AnimationFrames {
                image_id,
                image_number,
                frame,
            } => self.delete_animation_frame(image_id, image_number, frame, delete),
        }
        self.remove_orphans(delete);
        if self.placements.len() != placements_before || self.images.len() != images_before {
            self.mark_mutated();
        }
    }

    /// ED 2 and scroll-clear: drop visible placements and unused images.
    pub(crate) fn clear_screen(&mut self, g: &Geom) {
        let placements_before = self.placements.len();
        let images_before = self.images.len();
        self.delete_visible(g, true);
        self.remove_orphans(false);
        let ids: Vec<u32> = self.images.keys().copied().collect();
        for id in ids {
            self.delete_if_unused(id);
        }
        if self.placements.len() != placements_before || self.images.len() != images_before {
            self.mark_mutated();
        }
    }

    /// Evict images until `req` bytes are free: transient and unplaced first,
    /// then the oldest.
    fn evict_except(&mut self, req: usize, exclude: Option<u32>) -> bool {
        let images_before = self.images.len();
        let mut evicted = 0;
        let mut ok = true;
        while evicted < req {
            let best = self
                .images
                .values()
                .filter(|img| Some(img.id) != exclude)
                .map(|img| {
                    let priority = u8::from(!img.transient) + 2 * u8::from(img.placement_count > 0);
                    (priority, img.generation, img.id)
                })
                .min();
            let Some((_, _, id)) = best else {
                ok = false;
                break;
            };
            self.remove_placements_by_image_id(id, &mut |_| {});
            if let Some(img) = self.images.remove(&id) {
                evicted += img.storage_size();
                self.total_bytes -= img.storage_size();
            }
        }
        if self.images.len() != images_before {
            self.remove_orphans(false);
            self.mark_mutated();
        }
        ok
    }

    /// Visit every pin for row bookkeeping.
    pub(crate) fn pins_mut(&mut self) -> impl Iterator<Item = &mut Pin> {
        self.placements
            .values_mut()
            .filter_map(|p| match &mut p.location {
                Location::Pin(pin) => Some(pin),
                _ => None,
            })
    }

    /// Rows were dropped from the front: shift pins, and mark pins in the
    /// dropped rows as garbage (pruning) or move them to the first row
    /// (erasing).
    pub(crate) fn rows_dropped(&mut self, n: usize, erase: bool) {
        if n == 0 {
            return;
        }
        for pin in self.pins_mut() {
            pin_rows_dropped(pin, n, erase);
        }
    }
}

/// Rows were dropped from the front: shift the pin, or mark it as garbage
/// (pruning) or move it to the first row (erasing) if its row was dropped.
pub(crate) fn pin_rows_dropped(pin: &mut Pin, n: usize, erase: bool) {
    if pin.y >= n {
        pin.y -= n;
    } else {
        pin.y = 0;
        pin.x = 0;
        pin.garbage |= !erase;
    }
}
