//! goat-herdr's terminal engine: VT parser, grid, scrollback, reflow, text
//! export, and key/mouse/focus encoders, in pure Rust.
#![allow(dead_code)]
// Hot-path code favors flat loops and inline tuple types over abstractions.
#![allow(
    clippy::type_complexity,
    clippy::explicit_counter_loop,
    clippy::while_let_loop,
    clippy::needless_range_loop
)]

pub mod ffi;
mod format;
mod input;
mod kitty;
mod term;
mod terminfo;
mod unicode;
mod unicode_tables;
mod x11_colors;

#[cfg(target_os = "linux")]
mod native_image_sources;
pub mod pane_graphics_files;

use std::cell::Cell as StdCell;
use std::fmt;
use std::mem;
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::format::Sel;
use crate::pane_graphics_files::OwnedExport;
use crate::term::{Term, W_HEAD, W_TAIL, W_WIDE};

/// Terminfo entry the terminal emulates; child processes should see it as TERM.
pub const TERM: &str = "xterm-256color";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(i32);

const E_INVALID: Error = Error(-2);
const KITTY_IMAGE_STORAGE_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const APC_MAX_BYTES_KITTY: usize = 16 * 1024 * 1024;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "terminal error {}", self.0)
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dirty {
    Clean,
    Partial,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCompressionResult {
    Unsupported,
    Pending,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowSelection {
    pub start_x: u16,
    pub end_x: u16,
}

impl RowSelection {
    pub fn range(self) -> RangeInclusive<u16> {
        self.start_x..=self.end_x
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusEvent {
    Gained,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorScheme {
    Light,
    Dark,
}

pub const MOD_SHIFT: u16 = ffi::MODS_SHIFT as u16;
pub const MOD_CTRL: u16 = ffi::MODS_CTRL as u16;
pub const MOD_ALT: u16 = ffi::MODS_ALT as u16;
pub const MOD_SUPER: u16 = ffi::MODS_SUPER as u16;

pub const KEY_ENTER: ffi::RawKey = ffi::KEY_ENTER;
pub const KEY_UP: ffi::RawKey = ffi::KEY_ARROW_UP;
pub const KEY_DOWN: ffi::RawKey = ffi::KEY_ARROW_DOWN;
pub const KEY_LEFT: ffi::RawKey = ffi::KEY_ARROW_LEFT;
pub const KEY_RIGHT: ffi::RawKey = ffi::KEY_ARROW_RIGHT;
pub const KEY_A: ffi::RawKey = ffi::KEY_A;

pub const MOUSE_ACTION_PRESS: ffi::RawMouseAction = ffi::MOUSE_ACTION_PRESS;
pub const MOUSE_ACTION_RELEASE: ffi::RawMouseAction = ffi::MOUSE_ACTION_RELEASE;
pub const MOUSE_ACTION_MOTION: ffi::RawMouseAction = ffi::MOUSE_ACTION_MOTION;
pub const MOUSE_BUTTON_LEFT: ffi::RawMouseButton = ffi::MOUSE_BUTTON_LEFT;
pub const MOUSE_BUTTON_RIGHT: ffi::RawMouseButton = ffi::MOUSE_BUTTON_RIGHT;
pub const MOUSE_BUTTON_MIDDLE: ffi::RawMouseButton = ffi::MOUSE_BUTTON_MIDDLE;
pub const MOUSE_BUTTON_WHEEL_UP: ffi::RawMouseButton = ffi::MOUSE_BUTTON_FOUR;
pub const MOUSE_BUTTON_WHEEL_DOWN: ffi::RawMouseButton = ffi::MOUSE_BUTTON_FIVE;
pub const MOUSE_BUTTON_WHEEL_LEFT: ffi::RawMouseButton = ffi::MOUSE_BUTTON_SIX;
pub const MOUSE_BUTTON_WHEEL_RIGHT: ffi::RawMouseButton = ffi::MOUSE_BUTTON_SEVEN;
pub const MOUSE_FORMAT_SGR: ffi::RawMouseFormat = ffi::MOUSE_FORMAT_SGR;
pub const MOUSE_FORMAT_SGR_PIXELS: ffi::RawMouseFormat = ffi::MOUSE_FORMAT_SGR_PIXELS;

pub const MODE_APPLICATION_CURSOR_KEYS: u16 = 1;
pub const MODE_FOCUS_EVENT: u16 = 1004;
pub const MODE_MOUSE_UTF8: u16 = 1005;
pub const MODE_MOUSE_SGR: u16 = 1006;
pub const MODE_MOUSE_ALTERNATE_SCROLL: u16 = 1007;
pub const MODE_MOUSE_SGR_PIXELS: u16 = 1016;
pub const MODE_BRACKETED_PASTE: u16 = 2004;
pub const MODE_SYNCHRONIZED_OUTPUT: u16 = 2026;
pub const MODE_GRAPHEME_CLUSTER: u16 = 2027;
pub const MODE_COLOR_SCHEME_REPORT: u16 = 2031;

pub const KITTY_UNICODE_PLACEHOLDER: u32 = 0x10EEEE;

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub enum KittyImageFormat {
    Rgb,
    Rgba,
    Png,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KittyImagePlacement {
    pub image_id: u32,
    pub placement_id: u32,
    pub z: i32,
    pub x_offset: u32,
    pub y_offset: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub format: KittyImageFormat,
    pub data_len: usize,
    pub data_fingerprint: u64,
    pub data: Vec<u8>,
    pub source_file: Option<Arc<OwnedExport>>,
    pub render: KittyPlacementRenderInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KittyImageDescriptor {
    pub image_id: u32,
    pub placement_id: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub format: KittyImageFormat,
    pub data_len: usize,
    pub data_fingerprint: u64,
    pub source_file: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KittyPlacementRenderInfo {
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub viewport_col: i32,
    pub viewport_row: i32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorVisualStyle {
    Bar,
    Block,
    Underline,
    BlockHollow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveScreen {
    Primary,
    Alternate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalScrollbar {
    pub total: usize,
    pub offset: usize,
    pub len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorViewport {
    pub x: u16,
    pub y: u16,
    pub wide_tail: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderCursor {
    pub viewport: Option<CursorViewport>,
    pub visible: bool,
    pub blinking: bool,
    pub visual_style: CursorVisualStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl From<term::Rgb> for RgbColor {
    #[inline]
    fn from(v: term::Rgb) -> Self {
        RgbColor {
            r: v.r,
            g: v.g,
            b: v.b,
        }
    }
}
impl From<RgbColor> for term::Rgb {
    #[inline]
    fn from(v: RgbColor) -> Self {
        term::Rgb {
            r: v.r,
            g: v.g,
            b: v.b,
        }
    }
}

pub fn default_palette() -> [RgbColor; 256] {
    term::default_palette().map(Into::into)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellColor {
    Palette(u8),
    Rgb(RgbColor),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fg_color: Option<CellColor>,
    pub bg_color: Option<CellColor>,
    pub underline_color: Option<CellColor>,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub blink: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
    pub overline: bool,
    pub underline: u8,
    pub underlined: bool,
}

#[inline]
fn cell_color(c: u32) -> Option<CellColor> {
    match c & 0xff00_0000 {
        term::C_PAL => Some(CellColor::Palette((c & 0xff) as u8)),
        term::C_RGB => Some(CellColor::Rgb(RgbColor {
            r: (c >> 16) as u8,
            g: (c >> 8) as u8,
            b: c as u8,
        })),
        _ => None,
    }
}

impl From<&term::Style> for CellStyle {
    fn from(s: &term::Style) -> Self {
        let f = s.flags;
        CellStyle {
            fg_color: cell_color(s.fg),
            bg_color: cell_color(s.bg),
            underline_color: cell_color(s.ul),
            bold: f & term::SF_BOLD != 0,
            italic: f & term::SF_ITALIC != 0,
            faint: f & term::SF_FAINT != 0,
            blink: f & term::SF_BLINK != 0,
            inverse: f & term::SF_INVERSE != 0,
            invisible: f & term::SF_INVISIBLE != 0,
            strikethrough: f & term::SF_STRIKE != 0,
            overline: f & term::SF_OVERLINE != 0,
            underline: s.uline,
            underlined: s.uline != 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderColors {
    pub background: RgbColor,
    pub foreground: RgbColor,
    pub palette: [RgbColor; 256],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellWide {
    Narrow,
    Wide,
    SpacerTail,
    SpacerHead,
}

impl CellWide {
    #[inline]
    fn from_raw(w: u8) -> Self {
        match w {
            W_WIDE => CellWide::Wide,
            W_TAIL => CellWide::SpacerTail,
            W_HEAD => CellWide::SpacerHead,
            _ => CellWide::Narrow,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenTextCell {
    pub wide: CellWide,
    pub graphemes: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenTextRow {
    pub cells: Vec<ScreenTextCell>,
    pub soft_wrapped: bool,
    pub wrap_continuation: bool,
}

pub fn unicode_codepoint_width(codepoint: u32) -> u8 {
    if codepoint > 0x10FFFF {
        return 1;
    }
    term::cp_width(codepoint)
}

pub fn unicode_grapheme_width(codepoints: &[u32]) -> (usize, u8) {
    unicode::grapheme_width(codepoints)
}

pub fn encode_focus(event: FocusEvent) -> Result<Vec<u8>, Error> {
    Ok(match event {
        FocusEvent::Gained => b"\x1b[I".to_vec(),
        FocusEvent::Lost => b"\x1b[O".to_vec(),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum LinkTarget {
    Uri(String),
    Text { text: String, clicked_byte: usize },
}

/// Inclusive display-cell columns on the current viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkRegion {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
}

type WritePtyCallback = dyn FnMut(&[u8]) + Send;

pub struct Terminal {
    t: Term,
    max_scrollback: usize,
    write_pty: Option<Box<WritePtyCallback>>,
    color_scheme: Option<ColorScheme>,
    /// The kitty generation last seen without placements.
    kitty_empty_generation: StdCell<Option<u64>>,
}

// Unicode White_Space, matching Rust's char::is_whitespace URL boundaries.
const WORD_BOUNDARIES: &[u32] = &[
    9, 10, 11, 12, 13, 32, 0x85, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005,
    0x2006, 0x2007, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
];

impl Terminal {
    pub fn new(cols: u16, rows: u16, max_scrollback: usize) -> Result<Self, Error> {
        Ok(Terminal {
            t: Term::new(cols, rows, max_scrollback),
            max_scrollback,
            write_pty: None,
            color_scheme: None,
            kitty_empty_generation: StdCell::new(None),
        })
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.t.feed(bytes);
        self.flush();
    }

    pub fn compression_activity(&self) -> Result<u64, Error> {
        Ok(self.t.activity)
    }

    /// Idle-time scrollback compaction: rows enter history at full width and
    /// are trimmed to their content here, a batch per call.
    pub fn compress_incremental(&mut self) -> Result<TerminalCompressionResult, Error> {
        Ok(if self.t.compress_step(4096) {
            TerminalCompressionResult::Complete
        } else {
            TerminalCompressionResult::Pending
        })
    }

    pub fn set_default_palette(&mut self, palette: &[RgbColor; 256]) -> Result<(), Error> {
        let p = palette.map(term::Rgb::from);
        // Entries the program did not override follow the new default.
        for i in 0..256 {
            if self.t.palette[i] == self.t.default_palette[i] {
                self.t.palette[i] = p[i];
            }
        }
        self.t.default_palette = p;
        self.t.full_ver += 1;
        Ok(())
    }

    pub fn default_palette(&self) -> Result<[RgbColor; 256], Error> {
        Ok(self.t.default_palette.map(Into::into))
    }

    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> Result<(), Error> {
        if cols == 0 || rows == 0 {
            return Err(E_INVALID);
        }
        self.t.cell_w = cell_width_px;
        self.t.cell_h = cell_height_px;
        self.t.width_px = (cols as u32).saturating_mul(cell_width_px.max(1));
        self.t.height_px = (rows as u32).saturating_mul(cell_height_px.max(1));
        self.t.resize(cols, rows);
        self.flush();
        Ok(())
    }

    /// Deliver each reply as its own PTY write, in order.
    fn flush(&mut self) {
        if self.t.out.is_empty() {
            return;
        }
        let mut out = mem::take(&mut self.t.out);
        if let Some(cb) = self.write_pty.as_mut() {
            for r in &out {
                cb(r);
            }
        }
        out.clear();
        self.t.out = out;
    }

    /// Enable kitty graphics with herdr's settings: a 64 MiB image store,
    /// file, temporary file and shared memory media, a 16 MiB APC payload
    /// limit, and retained file sources.
    pub fn enable_kitty_graphics(&mut self) -> Result<(), Error> {
        let limits = kitty::load::Limits {
            file: true,
            temporary_dir: Some(std::env::temp_dir().to_string_lossy().into_owned()),
            shared_memory: true,
            snapshot_file: true,
        };
        self.t.kitty_enable(KITTY_IMAGE_STORAGE_LIMIT_BYTES, limits);
        self.t.kitty_apc_max = APC_MAX_BYTES_KITTY;
        Ok(())
    }

    /// Retain uncompressed RGBA file uploads as immutable host snapshots.
    pub fn set_kitty_source_forwarding(&mut self, enabled: bool) -> Result<(), Error> {
        for s in &mut self.t.scr {
            s.gfx.limits.snapshot_file = enabled;
        }
        Ok(())
    }

    pub fn set_write_pty_callback<F>(&mut self, callback: F) -> Result<(), Error>
    where
        F: FnMut(&[u8]) + Send + 'static,
    {
        self.write_pty = Some(Box::new(callback));
        Ok(())
    }

    pub fn set_color_scheme(&mut self, color_scheme: Option<ColorScheme>) -> Option<ColorScheme> {
        self.t.color_scheme = color_scheme.map(|c| match c {
            ColorScheme::Dark => 1,
            ColorScheme::Light => 2,
        });
        mem::replace(&mut self.color_scheme, color_scheme)
    }

    pub fn take_bell_count(&mut self) -> u16 {
        mem::take(&mut self.t.bell)
    }

    pub fn take_pwd_changes(&mut self) -> Vec<Vec<u8>> {
        mem::take(&mut self.t.pwd)
    }

    pub fn take_clipboard_writes(&mut self) -> Vec<Vec<u8>> {
        mem::take(&mut self.t.clip)
    }

    #[inline]
    fn split_mode(mode: u16) -> (u16, bool) {
        (mode & 0x7fff, mode & 0x8000 != 0)
    }

    pub fn mode_get(&self, mode: u16) -> Result<bool, Error> {
        let (m, ansi) = Self::split_mode(mode);
        self.t.get_mode(m, ansi).ok_or(E_INVALID)
    }

    pub fn mode_set(&mut self, mode: u16, value: bool) -> Result<(), Error> {
        let (m, ansi) = Self::split_mode(mode);
        if self.t.set_mode(m, ansi, value) {
            self.flush();
            Ok(())
        } else {
            Err(E_INVALID)
        }
    }

    pub fn kitty_keyboard_flags(&self) -> Result<u8, Error> {
        Ok(self.t.screen().kitty_flags())
    }

    /// True while any mouse tracking mode (9, 1000, 1002, 1003) is set, as
    /// libghostty reports it, even if resetting another mode cleared the
    /// encoder's current event mode.
    pub fn mouse_tracking_enabled(&self) -> Result<bool, Error> {
        Ok([9, 1000, 1002, 1003]
            .into_iter()
            .any(|m| self.t.get_mode(m, false) == Some(true)))
    }

    pub fn modify_other_keys_enabled(&self) -> Result<bool, Error> {
        Ok(self.t.mok2)
    }

    pub fn active_screen(&self) -> Result<ActiveScreen, Error> {
        Ok(if self.t.alt {
            ActiveScreen::Alternate
        } else {
            ActiveScreen::Primary
        })
    }

    pub fn total_rows(&self) -> Result<usize, Error> {
        Ok(self.t.total())
    }

    pub fn scrollback_rows(&self) -> Result<usize, Error> {
        Ok(self.t.base())
    }

    pub fn max_scrollback(&self) -> usize {
        self.max_scrollback
    }

    pub fn scrollbar(&self) -> Result<TerminalScrollbar, Error> {
        Ok(TerminalScrollbar {
            total: self.t.total(),
            offset: self.t.viewport_top(),
            len: self.t.rows as usize,
        })
    }

    /// Track the row at viewport row `y` and return the screen row the
    /// previously tracked row has moved to (`None` once it was pruned or the
    /// terminal was reset). Used by the Windows recent-output fallback.
    pub fn track_row(&mut self, y: u32) -> Option<usize> {
        self.t.track_row(y as usize)
    }

    fn check_screen(&self, x: u16, y: u32) -> Result<usize, Error> {
        if x >= self.t.cols || y as usize >= self.t.total() {
            return Err(E_INVALID);
        }
        Ok(y as usize)
    }

    fn check_viewport(&self, x: u16, y: u32) -> Result<usize, Error> {
        if x >= self.t.cols || y >= self.t.rows as u32 {
            return Err(E_INVALID);
        }
        Ok(self.t.viewport_top() + y as usize)
    }

    pub fn screen_cell(&self, x: u16, y: u32) -> Result<(CellWide, Vec<u32>), Error> {
        let abs = self.check_screen(x, y)?;
        let row = self.t.line(abs).ok_or(E_INVALID)?;
        let c = row.cell(x as usize);
        Ok((
            CellWide::from_raw(c.wide()),
            cell_graphemes(&row, x as usize),
        ))
    }

    pub fn screen_text_rows(&self) -> Result<Vec<ScreenTextRow>, Error> {
        self.screen_text_rows_range(0, usize::MAX)
    }

    /// Visit a screen row without allocating an owned grapheme vector for each cell.
    /// The borrowed graphemes are valid only for the duration of each callback.
    /// Like `screen_text_rows_range`, rows outside the active screen/history are empty.
    pub fn for_each_screen_row_cell(
        &self,
        row: u32,
        mut visit: impl FnMut(CellWide, &[u32]),
    ) -> Result<(), Error> {
        let Some(r) = self.t.line(row as usize) else {
            return Ok(());
        };
        let mut buf: Vec<u32> = Vec::new();
        for x in 0..self.t.cols as usize {
            let c = r.cell(x);
            buf.clear();
            if c.cp() != 0 {
                buf.push(c.cp());
                if c.has_gr() {
                    buf.extend_from_slice(r.extra(x));
                }
            }
            visit(CellWide::from_raw(c.wide()), &buf);
        }
        Ok(())
    }

    pub fn screen_text_rows_range(
        &self,
        start_row: usize,
        end_row_exclusive: usize,
    ) -> Result<Vec<ScreenTextRow>, Error> {
        let total = self.t.total();
        let start = start_row.min(total);
        let end = end_row_exclusive.min(total).max(start);
        let cols = self.t.cols as usize;
        let mut rows = Vec::with_capacity(end - start);
        for y in start..end {
            let Some(line) = self.t.line(y) else { break };
            let r: &term::Row = &line;
            let mut cells = Vec::with_capacity(cols);
            for x in 0..cols {
                cells.push(ScreenTextCell {
                    wide: CellWide::from_raw(r.cell(x).wide()),
                    graphemes: cell_graphemes(r, x),
                });
            }
            rows.push(ScreenTextRow {
                cells,
                soft_wrapped: r.wrap(),
                wrap_continuation: r.cont(),
            });
        }
        Ok(rows)
    }

    pub fn viewport_hyperlink_uri(&self, x: u16, y: u32) -> Result<Option<String>, Error> {
        let abs = self.check_viewport(x, y)?;
        Ok(self.link_at(x as usize, abs))
    }

    fn link_at(&self, x: usize, abs: usize) -> Option<String> {
        let r = self.t.line(abs)?;
        let l = r.cell(x).l;
        if l == 0 {
            return None;
        }
        self.t.links.items.get(l as usize).map(|s| s.to_string())
    }

    pub fn viewport_link_target(&self, x: u16, y: u32) -> Result<Option<LinkTarget>, Error> {
        Ok(self.viewport_link_selection(x, y)?.map(|(t, _, _)| t))
    }

    fn viewport_link_selection(
        &self,
        x: u16,
        y: u32,
    ) -> Result<Option<(LinkTarget, Option<Sel>, (u16, usize))>, Error> {
        let abs = self.check_viewport(x, y)?;
        let mut x = x;
        let row = self.t.line(abs).ok_or(E_INVALID)?;
        if row.cell(x as usize).wide() == W_TAIL {
            x = x.saturating_sub(1);
        }
        if let Some(uri) = self.link_at(x as usize, abs) {
            return Ok(Some((LinkTarget::Uri(uri), None, (x, abs))));
        }
        let graphemes = cell_graphemes(&row, x as usize);
        if graphemes
            .first()
            .copied()
            .and_then(char::from_u32)
            .is_none_or(char::is_whitespace)
        {
            return Ok(None);
        }
        let Some(sel) = format::select_word(&self.t, x, abs, WORD_BOUNDARIES, 8192) else {
            return Ok(None);
        };
        let text = format::format(&self.t, sel, false, true, false);
        let prefix = format::format(
            &self.t,
            Sel {
                ex: x,
                ey: abs,
                ..sel
            },
            false,
            true,
            false,
        );
        let clicked_len: usize = graphemes
            .into_iter()
            .filter_map(char::from_u32)
            .map(char::len_utf8)
            .sum();
        Ok(Some((
            LinkTarget::Text {
                text,
                clicked_byte: prefix.len().saturating_sub(clicked_len),
            },
            Some(sel),
            (x, abs),
        )))
    }

    /// Resolve only the bounded plain-text token. OSC 8 regions are resolved by
    /// clients from frame hyperlink IDs; their full URI activation path is unchanged.
    pub fn viewport_link_regions(
        &self,
        x: u16,
        y: u32,
        resolve: fn(&str, usize) -> Option<std::ops::Range<usize>>,
    ) -> Result<Vec<LinkRegion>, Error> {
        let cols = self.t.cols;
        let rows = self.t.rows;
        if x >= cols || y >= u32::from(rows) {
            return Ok(Vec::new());
        }
        let Some((LinkTarget::Text { text, clicked_byte }, Some(sel), _)) =
            self.viewport_link_selection(x, y)?
        else {
            return Ok(Vec::new());
        };
        let Some(range) = resolve(&text, clicked_byte) else {
            return Ok(Vec::new());
        };
        let top = self.t.viewport_top();
        let to_vp = |cx: u16, abs: usize, clipped: (u16, u32)| -> (u16, u32) {
            if abs < top || abs >= top + rows as usize {
                clipped
            } else {
                (cx, (abs - top) as u32)
            }
        };
        let (start_col, start_row) = to_vp(sel.sx, sel.sy, (0, 0));
        let (end_col, end_row) = to_vp(sel.ex, sel.ey, (cols - 1, u32::from(rows - 1)));
        let cell_len = |abs: usize, cx: usize| -> usize {
            let Some(r) = self.t.line(abs) else { return 0 };
            let c = r.cell(cx);
            if matches!(c.wide(), W_HEAD | W_TAIL) {
                return 0;
            }
            cell_graphemes(&r, cx)
                .into_iter()
                .filter_map(char::from_u32)
                .map(char::len_utf8)
                .sum()
        };
        let first_abs = top + start_row as usize;
        let prefix = format::format(
            &self.t,
            Sel {
                ex: start_col,
                ey: first_abs,
                ..sel
            },
            false,
            true,
            false,
        );
        let mut byte = prefix
            .len()
            .saturating_sub(cell_len(first_abs, start_col as usize));
        let mut regions: Vec<LinkRegion> = Vec::new();
        for row in start_row..=end_row {
            let abs = top + row as usize;
            let Some(line) = self.t.line(abs) else { break };
            let r: &term::Row = &line;
            let left = if row == start_row { start_col } else { 0 };
            let right = if row == end_row { end_col } else { cols - 1 };
            for col in left..=right {
                let wide = r.cell(col as usize).wide();
                if matches!(wide, W_HEAD | W_TAIL) {
                    continue;
                }
                let len = cell_len(abs, col as usize);
                if byte < range.end && byte + len > range.start {
                    let end = if wide == W_WIDE {
                        (col + 1).min(cols - 1)
                    } else {
                        col
                    };
                    if let Some(last) = regions
                        .last_mut()
                        .filter(|l| u32::from(l.row) == row && l.end_col + 1 == col)
                    {
                        last.end_col = end;
                    } else {
                        regions.push(LinkRegion {
                            row: row as u16,
                            start_col: col,
                            end_col: end,
                        });
                    }
                }
                byte += len;
            }
        }
        Ok(regions)
    }

    fn read(
        &self,
        start: (u16, usize),
        end: (u16, usize),
        rect: bool,
        vt: bool,
        unwrap: bool,
    ) -> String {
        format::format(
            &self.t,
            Sel {
                sx: start.0,
                sy: start.1,
                ex: end.0,
                ey: end.1,
                rect,
            },
            vt,
            unwrap,
            true,
        )
    }

    pub fn read_text_viewport(
        &self,
        start: (u16, u32),
        end: (u16, u32),
        rectangle: bool,
    ) -> Result<String, Error> {
        let s = self.check_viewport(start.0, start.1)?;
        let e = self.check_viewport(end.0, end.1)?;
        Ok(self.read((start.0, s), (end.0, e), rectangle, false, true))
    }

    pub fn read_ansi_viewport(
        &self,
        start: (u16, u32),
        end: (u16, u32),
        rectangle: bool,
    ) -> Result<String, Error> {
        let s = self.check_viewport(start.0, start.1)?;
        let e = self.check_viewport(end.0, end.1)?;
        Ok(self.read((start.0, s), (end.0, e), rectangle, true, false))
    }

    pub fn read_text_screen(
        &self,
        start: (u16, u32),
        end: (u16, u32),
        rectangle: bool,
    ) -> Result<String, Error> {
        let s = self.check_screen(start.0, start.1)?;
        let e = self.check_screen(end.0, end.1)?;
        Ok(self.read((start.0, s), (end.0, e), rectangle, false, true))
    }

    pub fn read_ansi_screen(
        &self,
        start: (u16, u32),
        end: (u16, u32),
        rectangle: bool,
        unwrap: bool,
    ) -> Result<String, Error> {
        let s = self.check_screen(start.0, start.1)?;
        let e = self.check_screen(end.0, end.1)?;
        Ok(self.read((start.0, s), (end.0, e), rectangle, true, unwrap))
    }

    pub fn clear_screen(&mut self) -> bool {
        self.t.clear_screen_keep_line()
    }

    pub fn scroll_viewport_bottom(&mut self) {
        self.t.viewport = None;
    }

    pub fn scroll_viewport_delta(&mut self, delta: isize) {
        if self.t.alt {
            return;
        }
        let max = self.t.base();
        let cur = self.t.viewport_top() as isize;
        let new = (cur + delta).clamp(0, max as isize) as usize;
        self.t.viewport = if new >= max { None } else { Some(new) };
    }

    pub fn scroll_viewport_row(&mut self, row: usize) {
        if self.t.alt {
            return;
        }
        let max = self.t.base();
        let new = row.min(max);
        self.t.viewport = if new >= max { None } else { Some(new) };
    }

    pub fn cols(&self) -> Result<u16, Error> {
        Ok(self.t.cols)
    }

    pub fn rows(&self) -> Result<u16, Error> {
        Ok(self.t.rows)
    }

    pub fn cursor_y(&self) -> Result<u16, Error> {
        Ok(self.t.screen().cur.y)
    }

    pub fn effective_foreground_color(&self) -> Result<Option<RgbColor>, Error> {
        Ok(self.t.fg.get().map(Into::into))
    }

    pub fn effective_cursor_color(&self) -> Result<Option<RgbColor>, Error> {
        Ok(self.t.cursor_color.get().map(Into::into))
    }

    pub fn width_px(&self) -> Result<u32, Error> {
        Ok(self.t.width_px)
    }

    pub fn height_px(&self) -> Result<u32, Error> {
        Ok(self.t.height_px)
    }

    pub fn kitty_graphics_generation(&self) -> Result<u64, Error> {
        Ok(self.t.screen().gfx.generation)
    }

    pub fn kitty_graphics_may_have_placements(&self) -> Result<bool, Error> {
        let generation = self.kitty_graphics_generation()?;
        Ok(generation != 0 && self.kitty_empty_generation.get() != Some(generation))
    }

    /// Current fingerprint of each stored image, placed or not, when it is known
    /// without hashing pixels. `None` means deleted or replaced since last seen.
    pub fn kitty_image_fingerprints(&self, image_ids: &[u32]) -> Result<Vec<Option<u64>>, Error> {
        let images = &self.t.screen().gfx.images;
        Ok(image_ids
            .iter()
            .map(|id| images.get(id).and_then(kitty::render::known_fingerprint))
            .collect())
    }

    pub fn kitty_image_placements(&self) -> Result<Vec<KittyImagePlacement>, Error> {
        self.kitty_image_placements_with_data_filter(|_| true)
    }

    pub fn kitty_image_placements_with_data_filter<F>(
        &self,
        needs_data: F,
    ) -> Result<Vec<KittyImagePlacement>, Error>
    where
        F: FnMut(KittyImageDescriptor) -> bool,
    {
        let storage = &self.t.screen().gfx;
        let generation = storage.generation;
        if generation == 0 || self.kitty_empty_generation.get() == Some(generation) {
            return Ok(Vec::new());
        }
        if !kitty::render::has_placements(storage) {
            self.kitty_empty_generation.set(Some(generation));
            return Ok(Vec::new());
        }
        Ok(kitty::render::placements(&self.t, needs_data))
    }

    fn key_opts(&self) -> input::KeyOpts {
        let t = &self.t;
        input::KeyOpts {
            cursor_app: t.mode(term::MD_CURSOR_KEYS),
            keypad_app: t.mode(term::MD_KEYPAD),
            backarrow: t.mode(term::MD_BACKARROW),
            ignore_keypad_numlock: t.mode(term::MD_IGNORE_KEYPAD_NUMLOCK),
            alt_esc_prefix: t.mode(term::MD_ALT_ESC_PREFIX),
            mok2: t.mok2,
            kitty: t.screen().kitty_flags(),
            option_as_alt: false,
        }
    }
}

fn cell_graphemes(row: &term::Row, x: usize) -> Vec<u32> {
    let c = row.cell(x);
    if c.cp() == 0 {
        return Vec::new();
    }
    if !c.has_gr() {
        return vec![c.cp()];
    }
    let extra = row.extra(x);
    let mut v = Vec::with_capacity(1 + extra.len());
    v.push(c.cp());
    v.extend_from_slice(extra);
    v
}

// ---------------------------------------------------------------- render state

struct RRow {
    cells: Vec<term::Cell>,
    gr: Option<Box<Vec<(u16, Box<[u32]>)>>>,
    ver: u64,
    dirty: StdCell<bool>,
    flags: u8,
}

pub struct RenderState {
    cols: u16,
    rows: u16,
    data: Vec<RRow>,
    styles: Vec<term::Style>,
    style_epoch: u64,
    full_ver: u64,
    dirty: StdCell<Dirty>,
    init: bool,
    cursor: RenderCursor,
    background: RgbColor,
    foreground: RgbColor,
    palette: [RgbColor; 256],
}

impl RenderState {
    pub fn new() -> Result<Self, Error> {
        Ok(RenderState {
            cols: 0,
            rows: 0,
            data: Vec::new(),
            styles: Vec::new(),
            style_epoch: 0,
            full_ver: 0,
            dirty: StdCell::new(Dirty::Clean),
            init: false,
            cursor: RenderCursor {
                viewport: None,
                visible: true,
                blinking: false,
                visual_style: CursorVisualStyle::Block,
            },
            background: RgbColor { r: 0, g: 0, b: 0 },
            foreground: RgbColor {
                r: 0xff,
                g: 0xff,
                b: 0xff,
            },
            palette: default_palette(),
        })
    }

    pub fn update(&mut self, terminal: &Terminal) -> Result<(), Error> {
        let t = &terminal.t;
        let redraw = !self.init
            || self.cols != t.cols
            || self.rows != t.rows
            || self.full_ver != t.full_ver
            || self.style_epoch != t.style_epoch;
        let cols = t.cols as usize;
        if redraw {
            self.init = true;
            self.cols = t.cols;
            self.rows = t.rows;
            self.full_ver = t.full_ver;
            self.style_epoch = t.style_epoch;
            self.styles.clear();
            self.styles.extend_from_slice(&t.styles.items);
            self.palette = t.palette.map(Into::into);
            self.data.resize_with(t.rows as usize, || RRow {
                cells: Vec::new(),
                gr: None,
                ver: u64::MAX,
                dirty: StdCell::new(true),
                flags: 0,
            });
            self.dirty.set(Dirty::Full);
        } else if self.styles.len() < t.styles.items.len() {
            let n = self.styles.len();
            self.styles.extend_from_slice(&t.styles.items[n..]);
        }
        let top = t.viewport_top();
        let mut any = false;
        for (y, rr) in self.data.iter_mut().enumerate() {
            // The version check needs no decoding of packed scrollback rows.
            let Some(stored) = t.raw_line(top + y) else {
                continue;
            };
            if redraw || rr.ver != stored.ver {
                let Some(line) = t.line(top + y) else {
                    continue;
                };
                let row: &term::Row = &line;
                rr.cells.clear();
                let n = row.cells.len().min(cols);
                rr.cells.extend_from_slice(&row.cells[..n]);
                rr.cells.resize(cols, term::BLANK);
                rr.gr = row.gr.clone();
                rr.flags = row.flags;
                rr.ver = row.ver;
                rr.dirty.set(true);
                any = true;
            }
        }
        if any && !redraw && self.dirty.get() == Dirty::Clean {
            self.dirty.set(Dirty::Partial);
        }
        let s = t.screen();
        let cur = s.cur;
        let abs = t.base() + cur.y as usize;
        let viewport = if abs >= top && abs < top + t.rows as usize {
            let y = (abs - top) as u16;
            // Ghostty checks whether the cell left of the cursor is wide, so a
            // wide char left without a tail (non-reflow shrink) still counts.
            let tail = cur.x > 0
                && t.line(abs)
                    .is_some_and(|r| r.cell(cur.x as usize - 1).wide() == W_WIDE);
            Some(CursorViewport {
                x: cur.x,
                y,
                wide_tail: tail,
            })
        } else {
            None
        };
        self.cursor = RenderCursor {
            viewport,
            visible: t.mode(term::MD_CURSOR_VISIBLE),
            blinking: t.mode(term::MD_BLINK),
            visual_style: match t.cursor_style {
                1 => CursorVisualStyle::Bar,
                2 => CursorVisualStyle::Underline,
                3 => CursorVisualStyle::BlockHollow,
                _ => CursorVisualStyle::Block,
            },
        };
        if let (Some(bg), Some(fg)) = (t.bg.get(), t.fg.get()) {
            if t.mode(term::MD_REVERSE) {
                self.background = fg.into();
                self.foreground = bg.into();
            } else {
                self.background = bg.into();
                self.foreground = fg.into();
            }
        }
        Ok(())
    }

    pub fn cols(&self) -> Result<u16, Error> {
        Ok(self.cols)
    }

    pub fn rows(&self) -> Result<u16, Error> {
        Ok(self.rows)
    }

    pub fn dirty(&self) -> Result<Dirty, Error> {
        Ok(self.dirty.get())
    }

    pub fn cursor(&self) -> Result<RenderCursor, Error> {
        Ok(self.cursor)
    }

    pub fn colors(&self) -> Result<RenderColors, Error> {
        Ok(RenderColors {
            background: self.background,
            foreground: self.foreground,
            palette: self.palette,
        })
    }

    pub fn clean(&mut self) -> Result<(), Error> {
        for r in &self.data {
            r.dirty.set(false);
        }
        self.dirty.set(Dirty::Clean);
        Ok(())
    }

    pub fn set_dirty(&mut self, dirty: Dirty) -> Result<(), Error> {
        self.dirty.set(dirty);
        Ok(())
    }

    pub fn populate_row_iterator<'a>(
        &'a self,
        iterator: &'a mut RowIterator,
    ) -> Result<RowIter<'a>, Error> {
        iterator.y = usize::MAX;
        Ok(RowIter { iterator, rs: self })
    }
}

pub struct RowIterator {
    y: usize,
}

impl RowIterator {
    pub fn new() -> Result<Self, Error> {
        Ok(RowIterator { y: usize::MAX })
    }
}

pub struct RowIter<'a> {
    iterator: &'a mut RowIterator,
    rs: &'a RenderState,
}

impl<'a> RowIter<'a> {
    #[inline]
    fn row(&self) -> Result<&'a RRow, Error> {
        self.rs.data.get(self.iterator.y).ok_or(E_INVALID)
    }

    // Advances a cursor; rows are read in place, so this is not an Iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> bool {
        let n = self.iterator.y.wrapping_add(1);
        if n < self.rs.data.len() {
            self.iterator.y = n;
            true
        } else {
            self.iterator.y = self.rs.data.len();
            false
        }
    }

    /// A full redraw reports every row, whatever its own flag says.
    pub fn next_dirty(&mut self) -> Option<u16> {
        let full = self.rs.dirty.get() == Dirty::Full;
        let mut n = self.iterator.y.wrapping_add(1);
        while n < self.rs.data.len() {
            if full || self.rs.data[n].dirty.get() {
                self.iterator.y = n;
                return Some(n as u16);
            }
            n += 1;
        }
        self.iterator.y = self.rs.data.len();
        None
    }

    pub fn dirty(&self) -> Result<bool, Error> {
        Ok(self.row()?.dirty.get())
    }

    pub fn wrap_state(&self) -> Result<(bool, bool), Error> {
        let r = self.row()?;
        Ok((r.flags & term::RF_WRAP != 0, r.flags & term::RF_CONT != 0))
    }

    pub fn clear_dirty(&mut self) -> Result<(), Error> {
        self.set_dirty(false)
    }

    pub fn set_dirty(&mut self, dirty: bool) -> Result<(), Error> {
        self.row()?.dirty.set(dirty);
        Ok(())
    }

    pub fn selection(&self) -> Result<Option<RowSelection>, Error> {
        self.row()?;
        Ok(None)
    }

    pub fn populate_cells<'b>(
        &'b mut self,
        cells: &'b mut RowCells,
    ) -> Result<RowCellIter<'b>, Error> {
        let row = self.row()?;
        cells.x = usize::MAX;
        Ok(RowCellIter {
            cells,
            row,
            styles: &self.rs.styles,
            palette: &self.rs.palette,
        })
    }
}

pub struct RowCells {
    x: usize,
}

impl RowCells {
    pub fn new() -> Result<Self, Error> {
        Ok(RowCells { x: usize::MAX })
    }
}

pub struct RowCellIter<'a> {
    cells: &'a mut RowCells,
    row: &'a RRow,
    styles: &'a [term::Style],
    palette: &'a [RgbColor; 256],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellBasicData {
    pub wide: CellWide,
    pub has_hyperlink: bool,
    pub has_styling: bool,
    pub style: CellStyle,
}

impl Default for CellBasicData {
    fn default() -> Self {
        Self {
            wide: CellWide::Narrow,
            has_hyperlink: false,
            has_styling: false,
            style: CellStyle::default(),
        }
    }
}

impl<'a> RowCellIter<'a> {
    #[inline]
    fn cell(&self) -> Result<term::Cell, Error> {
        self.row.cells.get(self.cells.x).copied().ok_or(E_INVALID)
    }

    #[inline]
    fn style_ref(&self, id: u16) -> &term::Style {
        static DEFAULT: term::Style = term::Style {
            fg: 0,
            bg: 0,
            ul: 0,
            flags: 0,
            uline: 0,
        };
        self.styles.get(id as usize).unwrap_or(&DEFAULT)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> bool {
        let n = self.cells.x.wrapping_add(1);
        if n < self.row.cells.len() {
            self.cells.x = n;
            true
        } else {
            self.cells.x = self.row.cells.len();
            false
        }
    }

    pub fn select(&mut self, x: u16) -> Result<(), Error> {
        if (x as usize) < self.row.cells.len() {
            self.cells.x = x as usize;
            Ok(())
        } else {
            Err(E_INVALID)
        }
    }

    /// Whether the current cell was never written: no text, default style,
    /// narrow, and no hyperlink.
    pub fn is_default_blank(&self) -> Result<bool, Error> {
        let c = self.cell()?;
        Ok(c.cp() == 0 && c.wide() == 0 && c.s == 0 && c.l == 0)
    }

    /// The background of a BCE fill: a blank narrow cell whose style only
    /// sets a background. Ghostty stores these as bg_color content with no
    /// style, so they report no styling and a content background.
    fn bce_bg(&self, c: term::Cell) -> Option<u32> {
        if c.cp() != 0 || c.wide() != 0 || c.s == 0 || c.l != 0 || c.pen_blank() {
            return None;
        }
        let st = self.style_ref(c.s);
        st.bg_only().then_some(st.bg)
    }

    /// The style id as Ghostty reports it (none for a BCE fill).
    fn style_id(&self, c: term::Cell) -> u16 {
        if self.bce_bg(c).is_some() {
            0
        } else {
            c.s
        }
    }

    pub fn basic_data(&self) -> Result<CellBasicData, Error> {
        let c = self.cell()?;
        let s = self.style_id(c);
        Ok(CellBasicData {
            wide: CellWide::from_raw(c.wide()),
            has_hyperlink: c.l != 0,
            has_styling: s != 0,
            style: self.style_ref(s).into(),
        })
    }

    pub fn wide(&self) -> Result<CellWide, Error> {
        Ok(CellWide::from_raw(self.cell()?.wide()))
    }

    pub fn has_hyperlink(&self) -> Result<bool, Error> {
        Ok(self.cell()?.l != 0)
    }

    pub fn style(&self) -> Result<CellStyle, Error> {
        let c = self.cell()?;
        Ok(self.style_ref(self.style_id(c)).into())
    }

    /// The background of a BCE fill, which Ghostty stores as cell content.
    pub fn content_bg_color(&self) -> Result<Option<CellColor>, Error> {
        let c = self.cell()?;
        Ok(self.bce_bg(c).and_then(cell_color))
    }

    fn resolve(&self, c: u32) -> Option<RgbColor> {
        match cell_color(c)? {
            CellColor::Palette(i) => Some(self.palette[i as usize]),
            CellColor::Rgb(rgb) => Some(rgb),
        }
    }

    pub fn fg_color(&self) -> Result<Option<RgbColor>, Error> {
        let c = self.cell()?;
        if c.s == 0 {
            return Ok(None);
        }
        Ok(self.resolve(self.style_ref(c.s).fg))
    }

    pub fn bg_color(&self) -> Result<Option<RgbColor>, Error> {
        let c = self.cell()?;
        if c.s == 0 {
            return Ok(None);
        }
        Ok(self.resolve(self.style_ref(c.s).bg))
    }

    pub fn grapheme_text(&self) -> Result<String, Error> {
        let mut bytes = Vec::new();
        let mut text = String::new();
        self.grapheme_text_into(&mut bytes, &mut text)?;
        Ok(text)
    }

    pub fn grapheme_text_into(&self, bytes: &mut Vec<u8>, text: &mut String) -> Result<(), Error> {
        text.clear();
        bytes.clear();
        let c = self.cell()?;
        let cp = c.cp();
        if cp == 0 {
            return Ok(());
        }
        text.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
        if c.has_gr() {
            if let Some(g) = &self.row.gr {
                if let Some((_, cps)) = g.iter().find(|(x, _)| *x as usize == self.cells.x) {
                    for &e in cps.iter() {
                        text.push(char::from_u32(e).unwrap_or('\u{FFFD}'));
                    }
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- input encoders

pub struct KeyEvent {
    ev: input::KeyEv,
}

impl KeyEvent {
    pub fn new() -> Result<Self, Error> {
        Ok(KeyEvent {
            ev: input::KeyEv {
                action: ffi::KEY_ACTION_PRESS,
                ..Default::default()
            },
        })
    }
    pub fn set_action(&mut self, action: ffi::RawKeyAction) {
        self.ev.action = action;
    }
    pub fn set_key(&mut self, key: ffi::RawKey) {
        self.ev.key = key;
    }
    pub fn set_mods(&mut self, mods: u16) {
        self.ev.mods = mods;
    }
    pub fn set_utf8(&mut self, text: &str) {
        self.ev.utf8 = text.into();
    }
    pub fn set_unshifted_codepoint(&mut self, codepoint: u32) {
        self.ev.unshifted = codepoint;
    }
    pub fn set_consumed_mods(&mut self, mods: u16) {
        self.ev.consumed = mods;
    }
    pub fn set_composing(&mut self, composing: bool) {
        self.ev.composing = composing;
    }
}

pub struct KeyEncoder {
    opts: input::KeyOpts,
}

impl KeyEncoder {
    pub fn new() -> Result<Self, Error> {
        Ok(KeyEncoder {
            opts: input::KeyOpts {
                ignore_keypad_numlock: true,
                alt_esc_prefix: true,
                ..Default::default()
            },
        })
    }

    pub fn set_from_terminal(&mut self, terminal: &Terminal) {
        self.opts = terminal.key_opts();
    }

    /// Whether macOS Option acts as Alt (ESC prefix) rather than a text
    /// modifier. `set_from_terminal` resets this to false.
    pub fn set_macos_option_as_alt(&mut self, enabled: bool) {
        self.opts.option_as_alt = enabled;
    }

    pub fn encode(&mut self, event: &KeyEvent) -> Result<Vec<u8>, Error> {
        Ok(input::encode_key(&event.ev, &self.opts))
    }
}

pub struct MouseEvent {
    ev: input::MouseEv,
}

impl MouseEvent {
    pub fn new() -> Result<Self, Error> {
        Ok(MouseEvent {
            ev: input::MouseEv::default(),
        })
    }
    pub fn set_action(&mut self, action: ffi::RawMouseAction) {
        self.ev.action = action;
    }
    pub fn set_button(&mut self, button: ffi::RawMouseButton) {
        self.ev.button = Some(button);
    }
    pub fn clear_button(&mut self) {
        self.ev.button = None;
    }
    pub fn set_mods(&mut self, mods: u16) {
        self.ev.mods = mods;
    }
    pub fn set_position(&mut self, x: f32, y: f32) {
        self.ev.x = x;
        self.ev.y = y;
    }
}

pub struct MouseEncoder {
    opts: input::MouseOpts,
}

impl MouseEncoder {
    pub fn new() -> Result<Self, Error> {
        Ok(MouseEncoder {
            opts: input::MouseOpts {
                cell_w: 1,
                cell_h: 1,
                ..Default::default()
            },
        })
    }

    pub fn set_from_terminal(&mut self, terminal: &Terminal) {
        self.opts.event = terminal.t.mouse_event;
        self.opts.format = terminal.t.mouse_format;
    }

    pub fn set_size(
        &mut self,
        screen_width: u32,
        screen_height: u32,
        cell_width: u32,
        cell_height: u32,
    ) {
        if cell_width == 0 || cell_height == 0 {
            return;
        }
        self.opts.screen_w = screen_width;
        self.opts.screen_h = screen_height;
        self.opts.cell_w = cell_width;
        self.opts.cell_h = cell_height;
    }

    pub fn set_format(&mut self, format: ffi::RawMouseFormat) {
        self.opts.format = input::mouse_format_from_raw(format);
    }

    pub fn encode(&mut self, event: &MouseEvent) -> Result<Vec<u8>, Error> {
        Ok(input::encode_mouse(&event.ev, &self.opts))
    }
}

#[cfg(test)]
mod test_allocations;

#[cfg(test)]
mod tests;
