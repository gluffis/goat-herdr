/// Build the key event the Ghostty app would build from an OS key event, so
/// the terminal engine can encode it for the pane's current keyboard modes: physical
/// key, modifiers, the layout text, the unshifted codepoint, and Shift marked
/// consumed when it produced the text. `legacy_pane` is true when the pane
/// negotiated no keyboard protocol.
///
/// Hyper and Meta have no Ghostty equivalent, so those chords are not
/// forwarded rather than typed as their bare key.
pub(super) fn vt_key_event_from_terminal_key(
    key: &crate::input::TerminalKey,
    legacy_pane: bool,
) -> Option<crate::vt::KeyEvent> {
    use crossterm::event::{KeyCode, KeyModifiers};

    if key
        .modifiers
        .intersects(KeyModifiers::HYPER | KeyModifiers::META)
    {
        return None;
    }
    let mut event = crate::vt::KeyEvent::new().ok()?;
    event.set_action(match key.kind {
        crossterm::event::KeyEventKind::Press => crate::vt::ffi::KEY_ACTION_PRESS,
        crossterm::event::KeyEventKind::Release => crate::vt::ffi::KEY_ACTION_RELEASE,
        crossterm::event::KeyEventKind::Repeat => crate::vt::ffi::KEY_ACTION_REPEAT,
    });
    let mut mods = vt_mods_from_key_modifiers(key.modifiers);
    match key.code {
        KeyCode::Char(c) => {
            // An uppercase letter's key is its lowercase letter on every layout.
            // Nothing else is inferred: Kitty reports already name the unshifted
            // key (`+` on a German layout stays `+`), and legacy input does not
            // say which key produced punctuation.
            let base = unshifted_letter(c);
            if base != c {
                mods |= crate::vt::MOD_SHIFT;
            }
            event.set_key(vt_key_from_char(base).unwrap_or(crate::vt::ffi::KEY_UNIDENTIFIED));
            event.set_unshifted_codepoint(base as u32);
            let shifted = mods & crate::vt::MOD_SHIFT != 0;
            if let Some(text) = key_text(key, base, shifted) {
                // Text the host reported with Shift held already includes Shift
                // (e.g. Shift+7 = "/" on a German layout, where `base` cannot
                // be recovered from the character alone).
                let reported_shifted_text = key.generated_text.is_some() && text != " ";
                // A non-letter given with Shift and no reported shifted character
                // is the produced character itself ("shift+?" is "?"). Kitty
                // hosts report shifted alternates, so a changed character shows
                // up there.
                let given_shifted_char =
                    key.shifted_codepoint.is_none() && !base.is_alphabetic() && text != " ";
                if shifted
                    && (!text.starts_with(base) || reported_shifted_text || given_shifted_char)
                {
                    event.set_consumed_mods(crate::vt::MOD_SHIFT);
                }
                // Legacy Alt prefixes the produced text, but the terminal engine on macOS
                // prefixes the unshifted codepoint for non-ASCII text (it
                // assumes Option translated it). Herdr already decoded Alt, so
                // the text is the key's real output: Alt+Shift+ö is ESC Ö.
                if legacy_pane
                    && key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                {
                    if let Some(produced) = single_char(&text).filter(|c| !c.is_ascii()) {
                        event.set_unshifted_codepoint(produced as u32);
                    }
                }
                event.set_utf8(&text);
            }
        }
        KeyCode::BackTab => {
            // Ghostty represents backtab as Tab with Shift rather than a distinct key.
            mods |= crate::vt::MOD_SHIFT;
            event.set_key(crate::vt::ffi::KEY_TAB);
        }
        code => event.set_key(vt_key_from_key_code(code)?),
    }
    event.set_mods(mods);
    event.set_composing(key.is_windows_dead_key());

    Some(event)
}

/// Configure `encoder` for a pane's live terminal modes. Herdr has already
/// decoded Alt from the host, so macOS Option must keep its Alt meaning (ESC
/// prefix) instead of being treated as a text modifier.
pub(super) fn configure_key_encoder(
    encoder: &mut crate::vt::KeyEncoder,
    terminal: &crate::vt::Terminal,
) {
    encoder.set_from_terminal(terminal);
    encoder.set_macos_option_as_alt(true);
}

/// Exception table for panes that negotiated no keyboard protocol. Ghostty sends
/// these chords as escape sequences that plain shells do not understand; keep
/// the classic key instead. The terminal engine still encodes the result (so Alt keeps
/// its ESC prefix).
pub(super) fn legacy_shell_key(key: crate::input::TerminalKey) -> crate::input::TerminalKey {
    use crossterm::event::{KeyCode, KeyModifiers};

    let alt = key.modifiers & KeyModifiers::ALT;
    let chord = key.modifiers - KeyModifiers::ALT;
    let classic = match (key.code, chord) {
        (KeyCode::Enter, chord) if !chord.is_empty() => KeyCode::Enter,
        (KeyCode::Char('m'), KeyModifiers::CONTROL) => KeyCode::Enter,
        (KeyCode::Char('i'), KeyModifiers::CONTROL) | (KeyCode::Tab, KeyModifiers::CONTROL) => {
            KeyCode::Tab
        }
        (KeyCode::Char('['), KeyModifiers::CONTROL) => KeyCode::Esc,
        // Ghostty reports Ctrl+Shift+letter as CSI u; every terminal sends the
        // plain control byte, which is all a shell can read.
        // WezTerm names it Ctrl plus an uppercase letter, without Shift.
        (KeyCode::Char(c), chord)
            if chord - KeyModifiers::SHIFT == KeyModifiers::CONTROL
                && c.is_ascii_alphabetic()
                && (chord.contains(KeyModifiers::SHIFT) || c.is_ascii_uppercase()) =>
        {
            // Ctrl+I and Ctrl+M then follow the rows above (Tab, Enter).
            return legacy_shell_key(
                crate::input::TerminalKey::new(
                    KeyCode::Char(c.to_ascii_lowercase()),
                    KeyModifiers::CONTROL | alt,
                )
                .with_kind(key.kind)
                .with_repeat_count(key.repeat_count),
            );
        }
        _ => return key,
    };
    crate::input::TerminalKey::new(classic, alt)
        .with_kind(key.kind)
        .with_repeat_count(key.repeat_count)
}

/// Second exception for panes that negotiated nothing: legacy encoding has no
/// Super, so these chords are not forwarded. Typing the bare key turns Cmd+C
/// into "c" (#3710), and a Kitty report prints as garbage in plain shells
/// (#4356). Ghostty on macOS sends nothing for them either.
pub(super) fn legacy_super_chord(key: &crate::input::TerminalKey) -> bool {
    key.modifiers
        .contains(crossterm::event::KeyModifiers::SUPER)
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// Text the key produced on the user's layout, before Ctrl/Alt transformations.
fn key_text(key: &crate::input::TerminalKey, base: char, shifted: bool) -> Option<String> {
    if let Some(text) = key
        .generated_text
        .as_ref()
        .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
    {
        return Some(text.clone());
    }
    // Without a reported shifted character, only a letter's Shift is known.
    let produced = match key.shifted_codepoint.and_then(char::from_u32) {
        Some(shifted_char) if shifted => shifted_char,
        _ if shifted => shifted_letter(base),
        _ => base,
    };
    (!produced.is_control()).then(|| produced.to_string())
}

fn shifted_letter(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(upper), None) if c.is_lowercase() => upper,
        _ => c,
    }
}

fn unshifted_letter(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(lower), None) if c.is_uppercase() => lower,
        _ => c,
    }
}

pub(super) fn vt_mods_from_key_modifiers(modifiers: crossterm::event::KeyModifiers) -> u16 {
    let mut vt_mods = 0u16;
    if modifiers.contains(crossterm::event::KeyModifiers::SHIFT) {
        vt_mods |= crate::vt::MOD_SHIFT;
    }
    if modifiers.contains(crossterm::event::KeyModifiers::CONTROL) {
        vt_mods |= crate::vt::MOD_CTRL;
    }
    if modifiers.contains(crossterm::event::KeyModifiers::ALT) {
        vt_mods |= crate::vt::MOD_ALT;
    }
    if modifiers.contains(crossterm::event::KeyModifiers::SUPER) {
        vt_mods |= crate::vt::MOD_SUPER;
    }
    vt_mods
}

pub(super) fn vt_mouse_encoder_for_terminal(
    terminal: &crate::vt::Terminal,
    position: crate::input::mouse::Position,
) -> Option<(crate::vt::MouseEncoder, (f32, f32))> {
    let mut encoder = crate::vt::MouseEncoder::new().ok()?;
    encoder.set_from_terminal(terminal);
    let cols = terminal.cols().ok()? as u32;
    let rows = terminal.rows().ok()? as u32;
    let sgr_pixels = terminal.mode_get(crate::vt::MODE_MOUSE_SGR_PIXELS).ok()?;
    let event_position = match position {
        crate::input::mouse::Position::Cell { column, row } if sgr_pixels => {
            let width_px = terminal.width_px().ok()?;
            let height_px = terminal.height_px().ok()?;
            let x = cell_center_px(u32::from(column), cols, width_px)?;
            let y = cell_center_px(u32::from(row), rows, height_px)?;
            encoder.set_format(crate::vt::MOUSE_FORMAT_SGR_PIXELS);
            encoder.set_size(width_px, height_px, width_px / cols, height_px / rows);
            (x as f32, y as f32)
        }
        crate::input::mouse::Position::Cell { column, row } => {
            if cols == 0 || rows == 0 {
                return None;
            }
            encoder.set_size(cols, rows, 1, 1);
            (f32::from(column), f32::from(row))
        }
        crate::input::mouse::Position::Pixels { x, y } => {
            let width_px = terminal.width_px().ok()?;
            let height_px = terminal.height_px().ok()?;
            if width_px == 0 || height_px == 0 || cols == 0 || rows == 0 {
                return None;
            }
            if sgr_pixels {
                encoder.set_format(crate::vt::MOUSE_FORMAT_SGR_PIXELS);
            }
            encoder.set_size(width_px, height_px, width_px / cols, height_px / rows);
            (x as f32, y as f32)
        }
    };
    Some((encoder, event_position))
}

fn cell_center_px(index: u32, count: u32, extent: u32) -> Option<u32> {
    if count == 0 || extent == 0 || index >= count {
        return None;
    }
    let start = u64::from(index) * u64::from(extent) / u64::from(count);
    let end = u64::from(index + 1) * u64::from(extent) / u64::from(count);
    u32::try_from(start + end.saturating_sub(start) / 2).ok()
}

pub(super) fn vt_mouse_event_from_button_kind(
    kind: crossterm::event::MouseEventKind,
    column: u16,
    row: u16,
    modifiers: crossterm::event::KeyModifiers,
) -> Option<crate::vt::MouseEvent> {
    let mut event = crate::vt::MouseEvent::new().ok()?;
    let (action, button) = match kind {
        crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left) => (
            crate::vt::MOUSE_ACTION_PRESS,
            Some(crate::vt::MOUSE_BUTTON_LEFT),
        ),
        crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Middle) => (
            crate::vt::MOUSE_ACTION_PRESS,
            Some(crate::vt::MOUSE_BUTTON_MIDDLE),
        ),
        crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Right) => (
            crate::vt::MOUSE_ACTION_PRESS,
            Some(crate::vt::MOUSE_BUTTON_RIGHT),
        ),
        crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Left) => (
            crate::vt::MOUSE_ACTION_RELEASE,
            Some(crate::vt::MOUSE_BUTTON_LEFT),
        ),
        crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Middle) => (
            crate::vt::MOUSE_ACTION_RELEASE,
            Some(crate::vt::MOUSE_BUTTON_MIDDLE),
        ),
        crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Right) => (
            crate::vt::MOUSE_ACTION_RELEASE,
            Some(crate::vt::MOUSE_BUTTON_RIGHT),
        ),
        crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left) => (
            crate::vt::MOUSE_ACTION_MOTION,
            Some(crate::vt::MOUSE_BUTTON_LEFT),
        ),
        crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Middle) => (
            crate::vt::MOUSE_ACTION_MOTION,
            Some(crate::vt::MOUSE_BUTTON_MIDDLE),
        ),
        crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Right) => (
            crate::vt::MOUSE_ACTION_MOTION,
            Some(crate::vt::MOUSE_BUTTON_RIGHT),
        ),
        _ => return None,
    };
    event.set_action(action);
    if let Some(button) = button {
        event.set_button(button);
    } else {
        event.clear_button();
    }
    event.set_mods(vt_mods_from_key_modifiers(modifiers));
    event.set_position(column as f32, row as f32);
    Some(event)
}

pub(super) fn vt_mouse_event_from_motion_kind(
    kind: crossterm::event::MouseEventKind,
    column: u16,
    row: u16,
    modifiers: crossterm::event::KeyModifiers,
) -> Option<crate::vt::MouseEvent> {
    if kind != crossterm::event::MouseEventKind::Moved {
        return None;
    }

    let mut event = crate::vt::MouseEvent::new().ok()?;
    event.set_action(crate::vt::MOUSE_ACTION_MOTION);
    event.clear_button();
    event.set_mods(vt_mods_from_key_modifiers(modifiers));
    event.set_position(column as f32, row as f32);
    Some(event)
}

pub(super) fn vt_mouse_event_from_wheel_kind(
    kind: crossterm::event::MouseEventKind,
    column: u16,
    row: u16,
    modifiers: crossterm::event::KeyModifiers,
) -> Option<crate::vt::MouseEvent> {
    let mut event = crate::vt::MouseEvent::new().ok()?;
    event.set_action(crate::vt::MOUSE_ACTION_PRESS);
    let button = match kind {
        crossterm::event::MouseEventKind::ScrollUp => crate::vt::MOUSE_BUTTON_WHEEL_UP,
        crossterm::event::MouseEventKind::ScrollDown => crate::vt::MOUSE_BUTTON_WHEEL_DOWN,
        crossterm::event::MouseEventKind::ScrollLeft => crate::vt::MOUSE_BUTTON_WHEEL_LEFT,
        crossterm::event::MouseEventKind::ScrollRight => crate::vt::MOUSE_BUTTON_WHEEL_RIGHT,
        _ => return None,
    };
    event.set_button(button);
    event.set_mods(vt_mods_from_key_modifiers(modifiers));
    event.set_position(column as f32, row as f32);
    Some(event)
}

/// Physical key for a non-character key code. Keys the terminal engine has no name for
/// (some media keys, Hyper/Meta, ISO level shifts) return None; the Ghostty app
/// cannot send them either.
fn vt_key_from_key_code(code: crossterm::event::KeyCode) -> Option<crate::vt::ffi::RawKey> {
    use crate::vt::ffi;
    use crossterm::event::{KeyCode, MediaKeyCode, ModifierKeyCode};

    match code {
        KeyCode::Backspace => Some(ffi::KEY_BACKSPACE),
        KeyCode::Enter => Some(ffi::KEY_ENTER),
        KeyCode::Left => Some(ffi::KEY_ARROW_LEFT),
        KeyCode::Right => Some(ffi::KEY_ARROW_RIGHT),
        KeyCode::Up => Some(ffi::KEY_ARROW_UP),
        KeyCode::Down => Some(ffi::KEY_ARROW_DOWN),
        KeyCode::Home => Some(ffi::KEY_HOME),
        KeyCode::End => Some(ffi::KEY_END),
        KeyCode::PageUp => Some(ffi::KEY_PAGE_UP),
        KeyCode::PageDown => Some(ffi::KEY_PAGE_DOWN),
        KeyCode::Tab | KeyCode::BackTab => Some(ffi::KEY_TAB),
        KeyCode::Delete => Some(ffi::KEY_DELETE),
        KeyCode::Insert => Some(ffi::KEY_INSERT),
        KeyCode::Esc => Some(ffi::KEY_ESCAPE),
        KeyCode::F(n) => Some(match n {
            1 => ffi::KEY_F1,
            2 => ffi::KEY_F2,
            3 => ffi::KEY_F3,
            4 => ffi::KEY_F4,
            5 => ffi::KEY_F5,
            6 => ffi::KEY_F6,
            7 => ffi::KEY_F7,
            8 => ffi::KEY_F8,
            9 => ffi::KEY_F9,
            10 => ffi::KEY_F10,
            11 => ffi::KEY_F11,
            12 => ffi::KEY_F12,
            13 => ffi::KEY_F13,
            14 => ffi::KEY_F14,
            15 => ffi::KEY_F15,
            16 => ffi::KEY_F16,
            17 => ffi::KEY_F17,
            18 => ffi::KEY_F18,
            19 => ffi::KEY_F19,
            20 => ffi::KEY_F20,
            21 => ffi::KEY_F21,
            22 => ffi::KEY_F22,
            23 => ffi::KEY_F23,
            24 => ffi::KEY_F24,
            25 => ffi::KEY_F25,
            _ => return None,
        }),
        KeyCode::CapsLock => Some(ffi::KEY_CAPS_LOCK),
        KeyCode::ScrollLock => Some(ffi::KEY_SCROLL_LOCK),
        KeyCode::NumLock => Some(ffi::KEY_NUM_LOCK),
        KeyCode::PrintScreen => Some(ffi::KEY_PRINT_SCREEN),
        KeyCode::Pause => Some(ffi::KEY_PAUSE),
        KeyCode::Menu => Some(ffi::KEY_CONTEXT_MENU),
        KeyCode::KeypadBegin => Some(ffi::KEY_NUMPAD_BEGIN),
        KeyCode::Media(MediaKeyCode::PlayPause) => Some(ffi::KEY_MEDIA_PLAY_PAUSE),
        KeyCode::Media(MediaKeyCode::Stop) => Some(ffi::KEY_MEDIA_STOP),
        KeyCode::Media(MediaKeyCode::TrackNext) => Some(ffi::KEY_MEDIA_TRACK_NEXT),
        KeyCode::Media(MediaKeyCode::TrackPrevious) => Some(ffi::KEY_MEDIA_TRACK_PREVIOUS),
        KeyCode::Media(MediaKeyCode::LowerVolume) => Some(ffi::KEY_AUDIO_VOLUME_DOWN),
        KeyCode::Media(MediaKeyCode::RaiseVolume) => Some(ffi::KEY_AUDIO_VOLUME_UP),
        KeyCode::Media(MediaKeyCode::MuteVolume) => Some(ffi::KEY_AUDIO_VOLUME_MUTE),
        KeyCode::Modifier(ModifierKeyCode::LeftShift) => Some(ffi::KEY_SHIFT_LEFT),
        KeyCode::Modifier(ModifierKeyCode::RightShift) => Some(ffi::KEY_SHIFT_RIGHT),
        KeyCode::Modifier(ModifierKeyCode::LeftControl) => Some(ffi::KEY_CONTROL_LEFT),
        KeyCode::Modifier(ModifierKeyCode::RightControl) => Some(ffi::KEY_CONTROL_RIGHT),
        KeyCode::Modifier(ModifierKeyCode::LeftAlt) => Some(ffi::KEY_ALT_LEFT),
        KeyCode::Modifier(ModifierKeyCode::RightAlt) => Some(ffi::KEY_ALT_RIGHT),
        KeyCode::Modifier(ModifierKeyCode::LeftSuper) => Some(ffi::KEY_META_LEFT),
        KeyCode::Modifier(ModifierKeyCode::RightSuper) => Some(ffi::KEY_META_RIGHT),
        _ => None,
    }
}

fn vt_key_from_char(base: char) -> Option<crate::vt::ffi::RawKey> {
    use crate::vt::ffi;

    match base {
        'a' => Some(ffi::KEY_A),
        'b' => Some(ffi::KEY_B),
        'c' => Some(ffi::KEY_C),
        'd' => Some(ffi::KEY_D),
        'e' => Some(ffi::KEY_E),
        'f' => Some(ffi::KEY_F),
        'g' => Some(ffi::KEY_G),
        'h' => Some(ffi::KEY_H),
        'i' => Some(ffi::KEY_I),
        'j' => Some(ffi::KEY_J),
        'k' => Some(ffi::KEY_K),
        'l' => Some(ffi::KEY_L),
        'm' => Some(ffi::KEY_M),
        'n' => Some(ffi::KEY_N),
        'o' => Some(ffi::KEY_O),
        'p' => Some(ffi::KEY_P),
        'q' => Some(ffi::KEY_Q),
        'r' => Some(ffi::KEY_R),
        's' => Some(ffi::KEY_S),
        't' => Some(ffi::KEY_T),
        'u' => Some(ffi::KEY_U),
        'v' => Some(ffi::KEY_V),
        'w' => Some(ffi::KEY_W),
        'x' => Some(ffi::KEY_X),
        'y' => Some(ffi::KEY_Y),
        'z' => Some(ffi::KEY_Z),
        '0' => Some(ffi::KEY_DIGIT_0),
        '1' => Some(ffi::KEY_DIGIT_1),
        '2' => Some(ffi::KEY_DIGIT_2),
        '3' => Some(ffi::KEY_DIGIT_3),
        '4' => Some(ffi::KEY_DIGIT_4),
        '5' => Some(ffi::KEY_DIGIT_5),
        '6' => Some(ffi::KEY_DIGIT_6),
        '7' => Some(ffi::KEY_DIGIT_7),
        '8' => Some(ffi::KEY_DIGIT_8),
        '9' => Some(ffi::KEY_DIGIT_9),
        '`' => Some(ffi::KEY_BACKQUOTE),
        '\\' => Some(ffi::KEY_BACKSLASH),
        '[' => Some(ffi::KEY_BRACKET_LEFT),
        ']' => Some(ffi::KEY_BRACKET_RIGHT),
        ',' => Some(ffi::KEY_COMMA),
        '=' => Some(ffi::KEY_EQUAL),
        '-' => Some(ffi::KEY_MINUS),
        '.' => Some(ffi::KEY_PERIOD),
        '\'' => Some(ffi::KEY_QUOTE),
        ';' => Some(ffi::KEY_SEMICOLON),
        '/' => Some(ffi::KEY_SLASH),
        ' ' => Some(ffi::KEY_SPACE),
        _ => None,
    }
}
