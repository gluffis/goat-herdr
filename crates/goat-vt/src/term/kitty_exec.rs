//! Kitty graphics on the terminal: APC capture and command execution
//! (Ghostty's apc.zig and kitty/graphics_exec.zig).

use super::{Apc, RPos, Screen, Term};
use crate::kitty::command::{self, Command, Control, Quiet, Response};
use crate::kitty::load::LoadingImage;
use crate::kitty::{Geom, ImageError, Location, Metrics, Pin, Placement, Storage};

/// Ghostty's default kitty APC payload limit.
pub(crate) const KITTY_APC_MAX_DEFAULT: usize = 65 * 1024 * 1024;

impl Screen {
    /// Rows were removed from the front of `lines`.
    pub(super) fn rows_dropped(&mut self, n: usize, erase: bool) {
        if !self.gfx.placements.is_empty() {
            self.gfx.rows_dropped(n, erase);
        }
        if let Some(pin) = &mut self.tracked {
            crate::kitty::pin_rows_dropped(pin, n, erase);
        }
    }

    /// Placement anchors as reflow pins, in storage order, then the tracked
    /// row if there is one. Entries that are not live pins are `None` and are
    /// left alone by `put_pins`.
    pub(super) fn take_pins(&self) -> Vec<Option<RPos>> {
        let live = |pin: Pin| {
            (!pin.garbage).then_some(RPos {
                y: pin.y,
                x: pin.x as usize,
            })
        };
        let mut pins: Vec<_> = self
            .gfx
            .placements
            .values()
            .map(|p| match p.location {
                Location::Pin(pin) => live(pin),
                _ => None,
            })
            .collect();
        if let Some(pin) = self.tracked {
            pins.push(live(pin));
        }
        pins
    }

    pub(super) fn put_pins(&mut self, pins: &[Option<RPos>]) {
        let placed = self.gfx.placements.len();
        for (p, new) in self.gfx.placements.values_mut().zip(pins) {
            if let Location::Pin(pin) = &mut p.location {
                put_pin(pin, *new);
            }
        }
        if let (Some(pin), Some(new)) = (&mut self.tracked, pins.get(placed)) {
            put_pin(pin, *new);
        }
    }
}

fn put_pin(pin: &mut Pin, new: Option<RPos>) {
    if pin.garbage {
        return;
    }
    match new {
        Some(r) => {
            pin.y = r.y;
            pin.x = r.x as u16;
        }
        None => {
            pin.y = 0;
            pin.x = 0;
            pin.garbage = true;
        }
    }
}

/// A pending scroll-margin adjustment (Ghostty's ScrollMargins): pins to
/// re-anchor at an active row once the scroll's row operations are done.
pub(super) struct ScrollMargins {
    restores: Vec<(crate::kitty::PlacementKey, u16, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollOp {
    WindowShift,
    InPlace,
}

impl Term {
    pub(crate) fn kitty_metrics(&self) -> Metrics {
        Metrics {
            cols: self.cols,
            rows: self.rows,
            width_px: self.width_px,
            height_px: self.height_px,
        }
    }

    pub(crate) fn kitty_geom(&self, screen: usize) -> Geom {
        let total = self.scr[screen].lines.len();
        let base = total - self.rows as usize;
        Geom {
            m: self.kitty_metrics(),
            base,
            total,
            viewport_top: if screen == self.alt as usize {
                self.viewport_top()
            } else {
                base
            },
        }
    }

    pub(super) fn apc_put(&mut self, bytes: &[u8]) {
        let mut bytes = bytes;
        if bytes.is_empty() {
            return;
        }
        if let Apc::Identify = self.apc {
            let enabled = self.scr[self.alt as usize].gfx.enabled();
            self.apc = if bytes[0] == b'G' && enabled {
                Apc::Kitty(Box::new(command::Parser::new(self.kitty_apc_max)))
            } else {
                Apc::Ignore
            };
            bytes = &bytes[1..];
        }
        if let Apc::Kitty(p) = &mut self.apc {
            if p.feed_slice(bytes).is_err() {
                tracing::warn!("kitty graphics protocol error");
                self.apc = Apc::Ignore;
            }
        }
    }

    pub(super) fn apc_end(&mut self) {
        let Apc::Kitty(p) = std::mem::replace(&mut self.apc, Apc::Idle) else {
            return;
        };
        let cmd = match p.complete() {
            Ok(cmd) => cmd,
            Err(_) => {
                tracing::warn!("kitty graphics protocol error");
                return;
            }
        };
        if let Some(resp) = self.kitty_execute(&cmd) {
            if let Some(bytes) = resp.encode() {
                self.out.push(bytes);
            }
        }
    }

    fn gfx(&mut self) -> &mut Storage {
        &mut self.scr[self.alt as usize].gfx
    }

    pub(crate) fn kitty_execute(&mut self, cmd: &Command) -> Option<Response> {
        if !self.gfx().enabled() {
            return None;
        }
        let mut quiet = cmd.quiet;
        let ids = cmd.control.identifiers();
        if ids.image_id > 0 && ids.image_number > 0 {
            let mut resp = Response::new(ids.image_id, ids.image_number, ids.placement_id);
            resp.message = "EINVAL: image ID and number are mutually exclusive";
            return (quiet != Quiet::Failures).then_some(resp);
        }
        let resp = match &cmd.control {
            Control::Query(_) => Some(self.kitty_query(cmd)),
            Control::Display(_) => Some(self.kitty_display(cmd.display()?)),
            Control::Delete(d) => {
                self.gfx().loading = None;
                let g = self.kitty_geom(self.alt as usize);
                let c = self.screen().cur;
                let d = *d;
                self.gfx().delete(&g, (c.x, c.y), &d);
                Some(Response::default())
            }
            Control::Transmit(_) | Control::TransmitAndDisplay(..) => {
                if let Some(loading) = self.gfx().loading.as_mut() {
                    match cmd.quiet {
                        Quiet::No => quiet = loading.quiet,
                        q => loading.quiet = q,
                    }
                }
                Some(self.kitty_transmit(cmd))
            }
            // Animation is not implemented yet.
            Control::TransmitAnimationFrame(_)
            | Control::Animate(_)
            | Control::ComposeAnimation(_) => None,
        };
        let resp = resp?;
        if !resp.ok() {
            tracing::warn!(message = resp.message, "erroneous kitty graphics response");
        }
        match quiet {
            Quiet::No => (!resp.empty()).then_some(resp),
            Quiet::Ok => (!resp.ok()).then_some(resp),
            Quiet::Failures => None,
        }
    }

    fn kitty_query(&mut self, cmd: &Command) -> Response {
        let Some(t) = cmd.transmission() else {
            return Response::default();
        };
        if t.image_id == 0 {
            return Response {
                message: "EINVAL: image ID required",
                ..Response::default()
            };
        }
        let mut result = Response::new(t.image_id, t.image_number, t.placement_id);
        let limits = self.gfx().limits.clone();
        let mut loading = match LoadingImage::init(cmd, &limits) {
            Ok(l) => l,
            Err(e) => {
                result.message = e.message();
                return result;
            }
        };
        if let Err(e) = loading.complete() {
            result.message = e.message();
        }
        result
    }

    fn kitty_transmit(&mut self, cmd: &Command) -> Response {
        let Some(t) = cmd.transmission() else {
            return Response::default();
        };
        let mut result = match &self.gfx().loading {
            Some(l) => l.response.clone(),
            None => Response::new(t.image_id, t.image_number, t.placement_id),
        };
        let load = match self.kitty_load_and_add(cmd) {
            Ok(l) => l,
            Err(e) => {
                result.message = e.message();
                return result;
            }
        };
        if let Some(mut d) = load.display {
            d.image_id = load.id;
            result = self.kitty_display(d);
        }
        if load.more || load.implicit_id {
            return Response::default();
        }
        result.id = load.id;
        result
    }

    fn kitty_load_and_add(&mut self, cmd: &Command) -> Result<Loaded, ImageError> {
        let Some(t) = cmd.transmission() else {
            return Err(ImageError::InvalidData);
        };
        let mut loading = if let Some(mut loading) = self.gfx().loading.take() {
            if let Err(e) = loading.add_data(&cmd.data) {
                self.gfx().loading = Some(loading);
                return Err(e);
            }
            if t.more_chunks {
                let l = Loaded {
                    id: loading.image.id,
                    implicit_id: loading.image.implicit_id,
                    more: true,
                    display: None,
                };
                self.gfx().loading = Some(loading);
                return Ok(l);
            }
            loading
        } else {
            if t.image_id > 0 {
                let g = self.kitty_geom(self.alt as usize);
                let c = self.screen().cur;
                self.gfx().delete(
                    &g,
                    (c.x, c.y),
                    &command::Delete {
                        image_id: t.image_id,
                        image_number: 0,
                        placement_id: 0,
                        action: command::DeleteAction::Id {
                            image_id: t.image_id,
                            placement_id: 0,
                        },
                        delete: true,
                    },
                );
            }
            let limits = self.gfx().limits.clone();
            Box::new(LoadingImage::init(cmd, &limits)?)
        };
        if loading.image.id == 0 {
            if loading.image.number > 0 {
                loading.image.id = self.gfx().next_image_id(false);
            } else {
                loading.image.id = self.gfx().next_image_id(true);
                loading.image.implicit_id = true;
            }
        }
        if t.more_chunks {
            let l = Loaded {
                id: loading.image.id,
                implicit_id: loading.image.implicit_id,
                more: true,
                display: None,
            };
            self.gfx().loading = Some(loading);
            return Ok(l);
        }
        let img = loading.complete()?;
        let l = Loaded {
            id: img.id,
            implicit_id: img.implicit_id,
            more: false,
            display: loading.display,
        };
        self.gfx().add_image(img)?;
        Ok(l)
    }

    fn kitty_display(&mut self, d: command::Display) -> Response {
        if d.image_id == 0 && d.image_number == 0 {
            return Response {
                message: "EINVAL: image ID or number required",
                ..Response::default()
            };
        }
        let mut result = Response::new(d.image_id, d.image_number, d.placement_id);
        if d.virtual_placement && d.parent_id > 0 {
            result.message = "EINVAL: virtual placement cannot refer to a parent";
            return result;
        }
        let Some(img_id) = self
            .gfx()
            .image_id_by_id_or_number(d.image_id, d.image_number)
        else {
            result.message = "ENOENT: image not found";
            return result;
        };
        result.id = img_id;
        let base = self.scr[self.alt as usize].lines.len() - self.rows as usize;
        let cur = self.screen().cur;
        let location = if d.virtual_placement {
            Location::Virtual
        } else if d.parent_id == 0 {
            Location::Pin(Pin {
                y: base + cur.y as usize,
                x: cur.x,
                garbage: false,
            })
        } else {
            let child = (d.placement_id > 0).then_some(crate::kitty::PlacementKey {
                image_id: img_id,
                placement_id: crate::kitty::PlacementId {
                    external: true,
                    id: d.placement_id,
                },
            });
            match self
                .gfx()
                .resolve_parent(child, d.parent_id, d.parent_placement_id)
            {
                Ok(parent) => Location::Relative {
                    parent,
                    horizontal_offset: d.horizontal_offset,
                    vertical_offset: d.vertical_offset,
                },
                Err(e) => {
                    result.message = e.message();
                    return result;
                }
            }
        };
        let m = self.kitty_metrics();
        let mut p = Placement {
            location,
            x_offset: d.x_offset,
            y_offset: d.y_offset,
            source_x: d.x,
            source_y: d.y,
            source_width: d.width,
            source_height: d.height,
            columns: d.columns,
            rows: d.rows,
            z: d.z,
        };
        let (ox, oy) = p.cell_offset(&m);
        if m.width_px / m.cols as u32 > 0 {
            p.x_offset = ox;
        }
        if m.height_px / m.rows as u32 > 0 {
            p.y_offset = oy;
        }
        if let Err(e) = self.gfx().add_placement(img_id, result.placement_id, p) {
            result.message = e.message();
            return result;
        }
        if let Location::Pin(pin) = p.location {
            if !d.cursor_movement_none {
                let Some(img) = self.gfx().images.get(&img_id) else {
                    return result;
                };
                let (gcols, grows) = p.grid_size(img, &m);
                let target_x = (pin.x as usize).saturating_add(gcols as usize);
                let wraps = target_x >= self.cols as usize;
                let requested = (grows as usize).saturating_sub(1) + usize::from(wraps);
                let c = self.screen().cur;
                let before_scroll = if c.y >= self.top
                    && c.y <= self.bot
                    && c.x >= self.left
                    && c.x <= self.right
                {
                    (self.bot - c.y) as usize
                } else {
                    0
                };
                let n = requested.min(before_scroll + self.rows as usize);
                for _ in 0..n {
                    self.index();
                }
                let cols = self.cols;
                let c = &mut self.scr[self.alt as usize].cur;
                c.pending = false;
                c.x = if wraps {
                    0
                } else {
                    (target_x as u16).min(cols - 1)
                };
            }
        }
        result
    }

    /// Begin adjusting placements for a scroll of the scrolling region by
    /// `delta` rows (negative moves content up). Full-screen scrolls need no
    /// adjustment: placements follow their rows.
    pub(super) fn kitty_scroll_begin(
        &mut self,
        delta: isize,
        op: ScrollOp,
    ) -> Option<ScrollMargins> {
        if self.scr[self.alt as usize].gfx.placements.is_empty() {
            return None;
        }
        if self.top == 0
            && self.bot == self.rows - 1
            && self.left == 0
            && self.right == self.cols - 1
        {
            return None;
        }
        let g = self.kitty_geom(self.alt as usize);
        let (top, bottom) = (self.top as i64, self.bot as i64);
        let (left, right) = (self.left as i64, self.right as i64);
        let cols = self.cols as i64;
        let storage = &mut self.scr[self.alt as usize].gfx;
        let mut restores = Vec::new();
        let mut removed = Vec::new();
        let mut mutated = false;
        let keys: Vec<_> = storage.placements.keys().copied().collect();
        for key in &keys {
            let Some(p) = storage.placements.get(key).copied() else {
                continue;
            };
            let Location::Pin(pin) = p.location else {
                continue;
            };
            if pin.garbage {
                continue;
            }
            let Some(y) = g.active_y(&pin) else { continue };
            let y = y as i64;
            if op == ScrollOp::InPlace && (y < top || y > bottom) {
                continue;
            }
            let mut final_y = y;
            if let Some(img) = storage.images.get(&key.image_id) {
                let (gc, gr) = p.grid_size(img, &g.m);
                let x = pin.x as i64;
                let inside = gr != 0
                    && gc != 0
                    && y >= top
                    && y + gr as i64 - 1 <= bottom
                    && x >= left
                    && (x + gc as i64 - 1).min(cols - 1) <= right;
                if inside {
                    let new_y = y + delta as i64;
                    let rows = gr as i64;
                    let top_clip = (top - new_y).max(0);
                    let bottom_clip = (new_y + rows - 1 - bottom).max(0);
                    let mut np = p;
                    let visible = if top_clip >= rows || bottom_clip >= rows {
                        false
                    } else if top_clip > 0 {
                        let ok = np.clip_top(img, &g.m, top_clip as u32, gr);
                        mutated |= ok;
                        final_y = top;
                        ok
                    } else {
                        let ok = if bottom_clip > 0 {
                            let ok = np.clip_bottom(img, &g.m, bottom_clip as u32, gr);
                            mutated |= ok;
                            ok
                        } else {
                            true
                        };
                        if ok {
                            final_y = new_y;
                        }
                        ok
                    };
                    if !visible {
                        removed.push(*key);
                        mutated = true;
                        continue;
                    }
                    if let Some(slot) = storage.placements.get_mut(key) {
                        *slot = np;
                    }
                }
            }
            restores.push((*key, pin.x, final_y as usize));
        }
        for key in &removed {
            storage.remove_placement(key);
        }
        if mutated {
            storage.remove_orphans(false);
            storage.mark_mutated();
        }
        Some(ScrollMargins { restores })
    }

    pub(super) fn kitty_scroll_end(&mut self, state: Option<ScrollMargins>) {
        let Some(state) = state else { return };
        let base = self.scr[self.alt as usize].lines.len() - self.rows as usize;
        let storage = &mut self.scr[self.alt as usize].gfx;
        for (key, x, y) in state.restores {
            if let Some(p) = storage.placements.get_mut(&key) {
                if let Location::Pin(pin) = &mut p.location {
                    pin.y = base + y;
                    pin.x = x;
                }
            }
        }
    }

    /// ED 2 and scroll-complete clear visible placements.
    pub(super) fn kitty_clear_screen(&mut self) {
        if self.scr[self.alt as usize].gfx.placements.is_empty()
            && self.scr[self.alt as usize].gfx.images.is_empty()
        {
            return;
        }
        let g = self.kitty_geom(self.alt as usize);
        self.gfx().clear_screen(&g);
    }

    /// Enable kitty graphics on both screens (herdr's settings).
    pub(crate) fn kitty_enable(&mut self, limit: usize, limits: crate::kitty::load::Limits) {
        for s in &mut self.scr {
            s.gfx.limits = limits.clone();
            s.gfx.set_limit(limit);
        }
    }
}

struct Loaded {
    id: u32,
    implicit_id: bool,
    more: bool,
    display: Option<command::Display>,
}

impl Term {
    /// The scroll op Ghostty uses for IND and SU: the scrollback path shifts
    /// the active window, everything else moves rows in place.
    #[inline]
    pub(super) fn kitty_scroll_up_op(&self) -> ScrollOp {
        let no_scrollback = self.alt || self.max_bytes == 0;
        if self.top == 0
            && self.left == 0
            && self.right == self.cols - 1
            && (!no_scrollback || self.bot == self.rows - 1)
        {
            ScrollOp::WindowShift
        } else {
            ScrollOp::InPlace
        }
    }
}
