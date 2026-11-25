//! Kitty graphics protocol command parsing (Ghostty's graphics_command.zig).

use base64::Engine as _;

/// The control keys of one command: single ASCII letters mapped to either a
/// printable character code or a 32-bit integer.
#[derive(Clone, Copy)]
struct Kv {
    values: [u32; 52],
    present: u64,
}

impl Kv {
    fn index(key: u8) -> Option<usize> {
        match key {
            b'a'..=b'z' => Some((key - b'a') as usize),
            b'A'..=b'Z' => Some(26 + (key - b'A') as usize),
            _ => None,
        }
    }

    fn get(&self, key: u8) -> Option<u32> {
        let i = Self::index(key)?;
        (self.present & (1u64 << i) != 0).then(|| self.values[i])
    }

    fn put(&mut self, key: u8, value: u32) {
        if let Some(i) = Self::index(key) {
            self.values[i] = value;
            self.present |= 1u64 << i;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    ControlKey,
    ControlKeyIgnore,
    ControlValue,
    ControlValueIgnore,
    Data,
}

#[derive(Debug)]
pub(crate) struct ParseError;

/// Incremental parser fed with the bytes after the `G` of `ESC _ G`.
pub(crate) struct Parser {
    kv: Kv,
    temp: [u8; 11],
    temp_len: usize,
    current: u8,
    data: Vec<u8>,
    max_bytes: usize,
    state: State,
}

impl Parser {
    pub(crate) fn new(max_bytes: usize) -> Parser {
        Parser {
            kv: Kv {
                values: [0; 52],
                present: 0,
            },
            temp: [0; 11],
            temp_len: 0,
            current: 0,
            data: Vec::new(),
            max_bytes,
            state: State::ControlKey,
        }
    }

    pub(crate) fn feed(&mut self, c: u8) -> Result<(), ParseError> {
        match self.state {
            State::ControlKey => match c {
                b'=' => {
                    if self.temp_len != 1 {
                        self.state = State::ControlValueIgnore;
                    } else {
                        self.current = self.temp[0];
                        self.state = State::ControlValue;
                    }
                    self.temp_len = 0;
                }
                b';' => self.state = State::Data,
                _ => self.accumulate(c, State::ControlKeyIgnore),
            },
            State::ControlKeyIgnore => {
                if c == b'=' {
                    self.state = State::ControlValueIgnore;
                }
            }
            State::ControlValue => match c {
                b',' => self.finish_value(State::ControlKey)?,
                b';' => self.finish_value(State::Data)?,
                _ => self.accumulate(c, State::ControlValueIgnore),
            },
            State::ControlValueIgnore => match c {
                b',' => self.state = State::ControlKeyIgnore,
                b';' => self.state = State::Data,
                _ => {}
            },
            State::Data => {
                if self.data.len() >= self.max_bytes {
                    return Err(ParseError);
                }
                self.data.push(c);
            }
        }
        Ok(())
    }

    pub(crate) fn feed_slice(&mut self, mut bytes: &[u8]) -> Result<(), ParseError> {
        while let Some((&c, rest)) = bytes.split_first() {
            if self.state == State::Data {
                if self.data.len() + bytes.len() > self.max_bytes {
                    return Err(ParseError);
                }
                self.data.extend_from_slice(bytes);
                return Ok(());
            }
            self.feed(c)?;
            bytes = rest;
        }
        Ok(())
    }

    fn accumulate(&mut self, c: u8, overflow: State) {
        if self.temp_len >= self.temp.len() {
            self.state = overflow;
            self.temp_len = 0;
            return;
        }
        self.temp[self.temp_len] = c;
        self.temp_len += 1;
    }

    fn finish_value(&mut self, next: State) -> Result<(), ParseError> {
        self.state = next;
        let s = &self.temp[..self.temp_len];
        self.temp_len = 0;
        if s.len() == 1 && !s[0].is_ascii_digit() {
            self.kv.put(self.current, s[0] as u32);
            return Ok(());
        }
        let text = std::str::from_utf8(s).map_err(|_| ParseError)?;
        let v = match self.current {
            b'z' | b'H' | b'V' => parse_int::<i32>(text)? as u32,
            _ => parse_int::<u32>(text)?,
        };
        self.kv.put(self.current, v);
        Ok(())
    }

    pub(crate) fn complete(mut self) -> Result<Command, ParseError> {
        match self.state {
            State::ControlKey | State::ControlKeyIgnore => return Err(ParseError),
            State::ControlValue => self.finish_value(State::Data)?,
            State::ControlValueIgnore | State::Data => {}
        }
        let kv = self.kv;
        let action = match kv.get(b'a') {
            None => b't',
            Some(v) => u8::try_from(v).map_err(|_| ParseError)?,
        };
        let control = match action {
            b'q' => Control::Query(Transmission::parse(&kv)?),
            b't' => Control::Transmit(Transmission::parse(&kv)?),
            b'T' => Control::TransmitAndDisplay(Transmission::parse(&kv)?, Display::parse(&kv)),
            b'p' => Control::Display(Display::parse(&kv)),
            b'd' => Control::Delete(Delete::parse(&kv)?),
            b'f' => Control::TransmitAnimationFrame(AnimationFrameLoading::parse(&kv)?),
            b'a' => Control::Animate(AnimationControl::parse(&kv)),
            b'c' => Control::ComposeAnimation(AnimationFrameComposition::parse(&kv)),
            _ => return Err(ParseError),
        };
        let quiet = match kv.get(b'q') {
            None | Some(0) => Quiet::No,
            Some(1) => Quiet::Ok,
            Some(_) => Quiet::Failures,
        };
        let data = decode_base64(&mut self.data)?;
        Ok(Command {
            control,
            quiet,
            data,
        })
    }
}

/// Zig's std.fmt.parseInt: an optional sign, digits, and `_` separators
/// between digits.
fn parse_int<T: TryFrom<i64>>(s: &str) -> Result<T, ParseError> {
    let b = s.as_bytes();
    let (neg, digits) = match b.first() {
        Some(b'-') => (true, &b[1..]),
        Some(b'+') => (false, &b[1..]),
        _ => (false, b),
    };
    if digits.is_empty() || digits[0] == b'_' || digits[digits.len() - 1] == b'_' {
        return Err(ParseError);
    }
    let mut v: i64 = 0;
    let mut prev_us = false;
    for &d in digits {
        if d == b'_' {
            if prev_us {
                return Err(ParseError);
            }
            prev_us = true;
            continue;
        }
        prev_us = false;
        if !d.is_ascii_digit() {
            return Err(ParseError);
        }
        v = v
            .checked_mul(10)
            .and_then(|v| v.checked_add((d - b'0') as i64))
            .ok_or(ParseError)?;
        if v > u32::MAX as i64 + 1 {
            return Err(ParseError);
        }
    }
    if neg {
        v = -v;
    }
    T::try_from(v).map_err(|_| ParseError)
}

/// Ghostty decodes with simdutf's default (loose) mode: the standard
/// alphabet, optional padding, and ASCII whitespace ignored.
fn decode_base64(data: &mut Vec<u8>) -> Result<Vec<u8>, ParseError> {
    data.retain(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c));
    if data.is_empty() {
        return Ok(Vec::new());
    }
    // Padding, when present, must complete the last quantum.
    let pad = data.iter().rev().take_while(|b| **b == b'=').count();
    if (pad > 0 && !data.len().is_multiple_of(4)) || (pad == 0 && data.len() % 4 == 1) {
        return Err(ParseError);
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    engine.decode(&data[..]).map_err(|_| ParseError)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quiet {
    No,
    Ok,
    Failures,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Rgb,
    Rgba,
    Png,
    GrayAlpha,
    Gray,
}

impl Format {
    pub(crate) fn bpp(self) -> usize {
        match self {
            Format::Gray => 1,
            Format::GrayAlpha => 2,
            Format::Rgb => 3,
            Format::Rgba | Format::Png => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Medium {
    Direct,
    File,
    TemporaryFile,
    SharedMemory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Compression {
    None,
    Zlib,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Transmission {
    pub format: Format,
    pub format_unknown: bool,
    pub medium: Medium,
    pub width: u32,
    pub height: u32,
    pub size: u32,
    pub offset: u32,
    pub image_id: u32,
    pub image_number: u32,
    pub placement_id: u32,
    pub compression: Compression,
    pub more_chunks: bool,
    pub transient: bool,
}

impl Transmission {
    fn parse(kv: &Kv) -> Result<Transmission, ParseError> {
        let mut t = Transmission {
            format: Format::Rgba,
            format_unknown: false,
            medium: Medium::Direct,
            width: kv.get(b's').unwrap_or(0),
            height: kv.get(b'v').unwrap_or(0),
            size: kv.get(b'S').unwrap_or(0),
            offset: kv.get(b'O').unwrap_or(0),
            image_id: kv.get(b'i').unwrap_or(0),
            image_number: kv.get(b'I').unwrap_or(0),
            placement_id: kv.get(b'p').unwrap_or(0),
            compression: Compression::None,
            more_chunks: false,
            transient: kv.get(b'N').is_some_and(|v| v & 1 != 0),
        };
        if let Some(v) = kv.get(b'f') {
            t.format = match v {
                24 => Format::Rgb,
                0 | 32 => Format::Rgba,
                100 => Format::Png,
                _ => {
                    t.format_unknown = true;
                    Format::Rgba
                }
            };
        }
        if let Some(v) = kv.get(b't') {
            t.medium = match u8::try_from(v).map_err(|_| ParseError)? {
                b'd' => Medium::Direct,
                b'f' => Medium::File,
                b't' => Medium::TemporaryFile,
                b's' => Medium::SharedMemory,
                _ => return Err(ParseError),
            };
        }
        if let Some(v) = kv.get(b'o') {
            t.compression = match u8::try_from(v).map_err(|_| ParseError)? {
                b'z' => Compression::Zlib,
                _ => return Err(ParseError),
            };
        }
        // Local media ignore `m` (Kitty; mpv relies on it).
        if t.medium == Medium::Direct {
            t.more_chunks = kv.get(b'm').is_some_and(|v| v > 0);
        }
        Ok(t)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Display {
    pub image_id: u32,
    pub image_number: u32,
    pub placement_id: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub x_offset: u32,
    pub y_offset: u32,
    pub columns: u32,
    pub rows: u32,
    pub cursor_movement_none: bool,
    pub virtual_placement: bool,
    pub parent_id: u32,
    pub parent_placement_id: u32,
    pub horizontal_offset: i32,
    pub vertical_offset: i32,
    pub z: i32,
}

impl Display {
    fn parse(kv: &Kv) -> Display {
        Display {
            image_id: kv.get(b'i').unwrap_or(0),
            image_number: kv.get(b'I').unwrap_or(0),
            placement_id: kv.get(b'p').unwrap_or(0),
            x: kv.get(b'x').unwrap_or(0),
            y: kv.get(b'y').unwrap_or(0),
            width: kv.get(b'w').unwrap_or(0),
            height: kv.get(b'h').unwrap_or(0),
            x_offset: kv.get(b'X').unwrap_or(0),
            y_offset: kv.get(b'Y').unwrap_or(0),
            columns: kv.get(b'c').unwrap_or(0),
            rows: kv.get(b'r').unwrap_or(0),
            cursor_movement_none: kv.get(b'C') == Some(1),
            virtual_placement: kv.get(b'U').is_some_and(|v| v != 0),
            parent_id: kv.get(b'P').unwrap_or(0),
            parent_placement_id: kv.get(b'Q').unwrap_or(0),
            horizontal_offset: kv.get(b'H').unwrap_or(0) as i32,
            vertical_offset: kv.get(b'V').unwrap_or(0) as i32,
            z: kv.get(b'z').unwrap_or(0) as i32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Composition {
    AlphaBlend,
    Overwrite,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AnimationFrameLoading {
    pub transmission: Transmission,
    pub x: u32,
    pub y: u32,
    pub create_frame: u32,
    pub edit_frame: u32,
    pub gap_ms: i32,
    pub composition: Composition,
    /// 0xRRGGBBAA.
    pub background: u32,
}

impl AnimationFrameLoading {
    fn parse(kv: &Kv) -> Result<AnimationFrameLoading, ParseError> {
        Ok(AnimationFrameLoading {
            transmission: Transmission::parse(kv)?,
            x: kv.get(b'x').unwrap_or(0),
            y: kv.get(b'y').unwrap_or(0),
            create_frame: kv.get(b'c').unwrap_or(0),
            edit_frame: kv.get(b'r').unwrap_or(0),
            gap_ms: kv.get(b'z').unwrap_or(0) as i32,
            composition: if kv.get(b'X') == Some(1) {
                Composition::Overwrite
            } else {
                Composition::AlphaBlend
            },
            background: kv.get(b'Y').unwrap_or(0),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AnimationFrameComposition {
    pub image_id: u32,
    pub image_number: u32,
    pub placement_id: u32,
    pub dest_frame: u32,
    pub source_frame: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub left_edge: u32,
    pub top_edge: u32,
    pub composition: Composition,
}

impl AnimationFrameComposition {
    fn parse(kv: &Kv) -> AnimationFrameComposition {
        AnimationFrameComposition {
            image_id: kv.get(b'i').unwrap_or(0),
            image_number: kv.get(b'I').unwrap_or(0),
            placement_id: kv.get(b'p').unwrap_or(0),
            dest_frame: kv.get(b'c').unwrap_or(0),
            source_frame: kv.get(b'r').unwrap_or(0),
            x: kv.get(b'x').unwrap_or(0),
            y: kv.get(b'y').unwrap_or(0),
            width: kv.get(b'w').unwrap_or(0),
            height: kv.get(b'h').unwrap_or(0),
            left_edge: kv.get(b'X').unwrap_or(0),
            top_edge: kv.get(b'Y').unwrap_or(0),
            composition: if kv.get(b'C').is_some_and(|v| v != 0) {
                Composition::Overwrite
            } else {
                Composition::AlphaBlend
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnimationAction {
    Invalid,
    Stop,
    RunWait,
    Run,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AnimationControl {
    pub image_id: u32,
    pub image_number: u32,
    pub placement_id: u32,
    pub action: AnimationAction,
    pub frame: u32,
    pub gap_ms: i32,
    pub current_frame: u32,
    pub loops: u32,
}

impl AnimationControl {
    fn parse(kv: &Kv) -> AnimationControl {
        AnimationControl {
            image_id: kv.get(b'i').unwrap_or(0),
            image_number: kv.get(b'I').unwrap_or(0),
            placement_id: kv.get(b'p').unwrap_or(0),
            action: match kv.get(b's') {
                Some(1) => AnimationAction::Stop,
                Some(2) => AnimationAction::RunWait,
                Some(3) => AnimationAction::Run,
                _ => AnimationAction::Invalid,
            },
            frame: kv.get(b'r').unwrap_or(0),
            gap_ms: kv.get(b'z').unwrap_or(0) as i32,
            current_frame: kv.get(b'c').unwrap_or(0),
            loops: kv.get(b'v').unwrap_or(0),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum DeleteAction {
    All,
    Id {
        image_id: u32,
        placement_id: u32,
    },
    Newest {
        image_number: u32,
        placement_id: u32,
    },
    IntersectCursor,
    AnimationFrames {
        image_id: u32,
        image_number: u32,
        frame: u32,
    },
    IntersectCell {
        x: u32,
        y: u32,
    },
    IntersectCellZ {
        x: u32,
        y: u32,
        z: i32,
    },
    Range {
        first: u32,
        last: u32,
    },
    Column {
        x: u32,
    },
    Row {
        y: u32,
    },
    Z {
        z: i32,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Delete {
    pub image_id: u32,
    pub image_number: u32,
    pub placement_id: u32,
    pub action: DeleteAction,
    /// Uppercase: also delete images that end up unused.
    pub delete: bool,
}

impl Delete {
    fn parse(kv: &Kv) -> Result<Delete, ParseError> {
        let what = match kv.get(b'd') {
            None => b'a',
            Some(v) => u8::try_from(v).map_err(|_| ParseError)?,
        };
        let g = |k: u8| kv.get(k).unwrap_or(0);
        let action = match what.to_ascii_lowercase() {
            b'a' => DeleteAction::All,
            b'i' => DeleteAction::Id {
                image_id: g(b'i'),
                placement_id: g(b'p'),
            },
            b'n' => DeleteAction::Newest {
                image_number: g(b'I'),
                placement_id: g(b'p'),
            },
            b'c' => DeleteAction::IntersectCursor,
            b'f' => DeleteAction::AnimationFrames {
                image_id: g(b'i'),
                image_number: g(b'I'),
                frame: g(b'r'),
            },
            b'p' => DeleteAction::IntersectCell {
                x: g(b'x'),
                y: g(b'y'),
            },
            b'q' => DeleteAction::IntersectCellZ {
                x: g(b'x'),
                y: g(b'y'),
                z: g(b'z') as i32,
            },
            b'r' => DeleteAction::Range {
                first: g(b'x'),
                last: g(b'y'),
            },
            b'x' => DeleteAction::Column { x: g(b'x') },
            b'y' => DeleteAction::Row { y: g(b'y') },
            b'z' => DeleteAction::Z { z: g(b'z') as i32 },
            _ => return Err(ParseError),
        };
        if !what.is_ascii_alphabetic() {
            return Err(ParseError);
        }
        Ok(Delete {
            image_id: g(b'i'),
            image_number: g(b'I'),
            placement_id: g(b'p'),
            action,
            delete: what.is_ascii_uppercase(),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Control {
    Query(Transmission),
    Transmit(Transmission),
    TransmitAndDisplay(Transmission, Display),
    Display(Display),
    Delete(Delete),
    TransmitAnimationFrame(AnimationFrameLoading),
    Animate(AnimationControl),
    ComposeAnimation(AnimationFrameComposition),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Identifiers {
    pub image_id: u32,
    pub image_number: u32,
    pub placement_id: u32,
}

impl Control {
    pub(crate) fn identifiers(&self) -> Identifiers {
        let t = |t: &Transmission| Identifiers {
            image_id: t.image_id,
            image_number: t.image_number,
            placement_id: t.placement_id,
        };
        match self {
            Control::Query(x) | Control::Transmit(x) | Control::TransmitAndDisplay(x, _) => t(x),
            Control::TransmitAnimationFrame(f) => t(&f.transmission),
            Control::Display(d) => Identifiers {
                image_id: d.image_id,
                image_number: d.image_number,
                placement_id: d.placement_id,
            },
            Control::Delete(d) => Identifiers {
                image_id: d.image_id,
                image_number: d.image_number,
                placement_id: d.placement_id,
            },
            Control::Animate(a) => Identifiers {
                image_id: a.image_id,
                image_number: a.image_number,
                placement_id: a.placement_id,
            },
            Control::ComposeAnimation(c) => Identifiers {
                image_id: c.image_id,
                image_number: c.image_number,
                placement_id: c.placement_id,
            },
        }
    }
}

#[derive(Debug)]
pub(crate) struct Command {
    pub control: Control,
    pub quiet: Quiet,
    pub data: Vec<u8>,
}

impl Command {
    pub(crate) fn transmission(&self) -> Option<Transmission> {
        match &self.control {
            Control::Query(t) | Control::Transmit(t) | Control::TransmitAndDisplay(t, _) => {
                Some(*t)
            }
            Control::TransmitAnimationFrame(f) => Some(f.transmission),
            _ => None,
        }
    }

    pub(crate) fn display(&self) -> Option<Display> {
        match &self.control {
            Control::Display(d) | Control::TransmitAndDisplay(_, d) => Some(*d),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Response {
    pub id: u32,
    pub image_number: u32,
    pub placement_id: u32,
    pub frame: u32,
    pub message: &'static str,
}

impl Response {
    pub(crate) fn new(id: u32, image_number: u32, placement_id: u32) -> Response {
        Response {
            id,
            image_number,
            placement_id,
            frame: 0,
            message: "OK",
        }
    }

    pub(crate) fn ok(&self) -> bool {
        self.message == "OK"
    }

    pub(crate) fn empty(&self) -> bool {
        self.id == 0 && self.image_number == 0
    }

    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        if self.empty() {
            return None;
        }
        let mut out = String::from("\x1b_G");
        let mut prior = false;
        let mut kv = |k: &str, v: u32| {
            if v == 0 {
                return;
            }
            if prior {
                out.push(',');
            }
            prior = true;
            out.push_str(k);
            out.push('=');
            out.push_str(&v.to_string());
        };
        kv("i", self.id);
        kv("I", self.image_number);
        kv("p", self.placement_id);
        kv("r", self.frame);
        out.push(';');
        out.push_str(self.message);
        out.push_str("\x1b\\");
        Some(out.into_bytes())
    }
}
