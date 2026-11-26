use super::*;
use std::sync::{Arc, Mutex};

fn write_numbered_lines(terminal: &mut Terminal, count: usize) {
    for i in 0..count {
        terminal.write(format!("{i:06}\r\n").as_bytes());
    }
}

fn write_padded_lines(terminal: &mut Terminal, count: usize, width: usize) {
    let line = format!("{}\r\n", "x".repeat(width));
    terminal.write(line.repeat(count).as_bytes());
}

fn first_rendered_row_text(terminal: &Terminal) -> String {
    let mut render_state = RenderState::new().unwrap();
    render_state.update(terminal).unwrap();
    let mut row_iterator = RowIterator::new().unwrap();
    let mut rows = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    let mut row_cells = RowCells::new().unwrap();
    let mut bytes = Vec::new();
    let mut cell_text = String::new();
    let mut row_text = String::new();

    assert!(rows.next());
    let mut cells = rows.populate_cells(&mut row_cells).unwrap();
    while cells.next() {
        cells
            .grapheme_text_into(&mut bytes, &mut cell_text)
            .unwrap();
        row_text.push_str(&cell_text);
    }
    row_text.trim_end().to_owned()
}

#[test]
fn incremental_compression_preserves_cold_scrollback() {
    let mut terminal = Terminal::new(80, 24, 20_000_000).unwrap();
    let initial_activity = terminal.compression_activity().unwrap();
    let suffix = "x".repeat(66);
    for line in 1..=10_000 {
        terminal.write(format!("{line:05} {suffix}\r\n").as_bytes());
    }
    assert_ne!(terminal.compression_activity().unwrap(), initial_activity);

    let mut complete = false;
    for _ in 0..10_000 {
        match terminal.compress_incremental().unwrap() {
            TerminalCompressionResult::Unsupported => return,
            TerminalCompressionResult::Pending => {}
            TerminalCompressionResult::Complete => {
                complete = true;
                break;
            }
        }
    }
    assert!(complete, "incremental compression did not converge");

    let oldest = terminal.read_text_screen((0, 0), (79, 0), false).unwrap();
    assert!(oldest.starts_with("00001 "));
    let last_row = terminal.total_rows().unwrap() as u32 - 1;
    let newest = terminal
        .read_text_screen((0, last_row - 1), (79, last_row), false)
        .unwrap();
    assert!(newest.contains("10000"));
}

#[test]
fn kitty_png_replacement_rejects_invalid_payload_without_placing_it() {
    use base64::Engine as _;
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[255, 0, 0, 255, 0, 0, 255, 255])
            .unwrap();
    }
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.enable_kitty_graphics().unwrap();
    let upload = |payload: &[u8]| {
        format!(
            "\x1b[H\x1b_Ga=T,f=100,i=7,p=3,c=2,r=1,q=2;{}\x1b\\",
            base64::engine::general_purpose::STANDARD.encode(payload)
        )
    };
    terminal.write(upload(&png).as_bytes());
    let before = terminal.kitty_image_placements().unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!((before[0].image_width, before[0].image_height), (2, 1));
    assert_eq!(before[0].data, [255, 0, 0, 255, 0, 0, 255, 255]);
    // The parser retires the old placement, but never places corrupt data.
    terminal.write(upload(&png[..png.len() / 2]).as_bytes());
    assert!(terminal.kitty_image_placements().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn kitty_file_image_survives_source_mutation_and_unlink() {
    use base64::Engine as _;
    let path = std::path::PathBuf::from(format!(
        "/var/tmp/herdr-kitty-source-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(&path, [255, 0, 0, 255]).unwrap();
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.enable_kitty_graphics().unwrap();
    terminal.write(
        format!(
            "\x1b_Ga=T,f=32,t=f,i=7,p=3,s=1,v=1,c=1,r=1,q=2;{}\x1b\\",
            base64::engine::general_purpose::STANDARD.encode(path.to_str().unwrap())
        )
        .as_bytes(),
    );
    std::fs::write(&path, [0, 0, 255, 255]).unwrap();
    std::fs::remove_file(&path).unwrap();
    let placements = terminal.kitty_image_placements().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].data, [255, 0, 0, 255]);
}

#[test]
fn kitty_graphics_direct_rgba_placement_is_queryable() {
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.enable_kitty_graphics().unwrap();
    terminal.resize(10, 5, 8, 16).unwrap();
    terminal.write(b"\x1b_Ga=T,f=32,t=d,i=7,p=3,s=1,v=1,c=10,r=5,q=2;/wAA/w==\x1b\\");

    let placements = terminal.kitty_image_placements().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].image_id, 7);
    assert_eq!(placements[0].placement_id, 3);
    assert_eq!(placements[0].image_width, 1);
    assert_eq!(placements[0].image_height, 1);
    assert_eq!(placements[0].format, KittyImageFormat::Rgba);
    assert_eq!(placements[0].data, [255, 0, 0, 255]);
    assert_eq!(placements[0].render.grid_cols, 10);
    assert_eq!(placements[0].render.grid_rows, 5);
}

#[test]
fn kitty_graphics_queries_require_explicit_enablement() {
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    let responses = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let sink = responses.clone();
    terminal
        .set_write_pty_callback(move |bytes| sink.lock().unwrap().extend_from_slice(bytes))
        .unwrap();
    // The reporter's direct, compressed RGBA capability probe followed by DA1.
    let query = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=32,o=z;eAFjYGBgAAAABAAB\x1b\\\x1b[c";

    for enabled in [false, true] {
        if enabled {
            terminal.enable_kitty_graphics().unwrap();
        }
        for reset in [false, true] {
            if reset {
                terminal.write(b"\x1bc");
            }
            responses.lock().unwrap().clear();
            terminal.write(query);
            let expected: &[u8] = if enabled {
                b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22c"
            } else {
                b"\x1b[?62;22c"
            };
            assert_eq!(
                responses.lock().unwrap().as_slice(),
                expected,
                "enabled={enabled}, reset={reset}"
            );
        }
    }
}

#[test]
fn disabled_kitty_graphics_discards_uploads_across_screen_changes() {
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    for sequence in [b"".as_slice(), b"\x1b[?1049h", b"\x1b[?1049l"] {
        terminal.write(sequence);
        terminal.resize(12, 6, 8, 16).unwrap();
        terminal.write(b"\x1b_Ga=T,f=32,t=d,i=7,p=3,s=1,v=1,c=1,r=1;/wAA/w==\x1b\\");
        assert!(terminal.kitty_image_placements().unwrap().is_empty());
    }
}

#[test]
fn kitty_graphics_file_medium_rgba_placement_is_queryable() {
    use base64::Engine;

    let dir = std::env::temp_dir().join(format!(
        "herdr-kitty-file-medium-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pixel.rgba");
    std::fs::write(&path, [255, 0, 0, 255]).unwrap();

    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.enable_kitty_graphics().unwrap();
    terminal.resize(10, 5, 8, 16).unwrap();
    let encoded_path =
        base64::engine::general_purpose::STANDARD.encode(path.as_os_str().as_encoded_bytes());
    let command = format!("\x1b_Ga=T,f=32,t=f,i=9,p=4,s=1,v=1,c=10,r=5,q=2;{encoded_path}\x1b\\");
    terminal.write(command.as_bytes());
    terminal.write(b"\x1b_Ga=p,U=1,i=9,c=10,r=5\x1b\\");

    let placements = terminal.kitty_image_placements().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].image_id, 9);
    assert_eq!(placements[0].placement_id, 4);
    assert_eq!(placements[0].image_width, 1);
    assert_eq!(placements[0].image_height, 1);
    assert_eq!(placements[0].format, KittyImageFormat::Rgba);
    assert_eq!(placements[0].data, [255, 0, 0, 255]);
    assert_eq!(placements[0].render.grid_cols, 10);
    assert_eq!(placements[0].render.grid_rows, 5);

    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn kitty_graphics_file_upload_can_be_placed_later() {
    use base64::Engine as _;

    let dir = std::env::temp_dir().join(format!(
        "herdr-kitty-file-upload-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pixel.rgba");
    std::fs::write(&path, [255, 0, 0, 255]).unwrap();

    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.enable_kitty_graphics().unwrap();
    terminal.resize(10, 5, 8, 16).unwrap();
    let payload =
        base64::engine::general_purpose::STANDARD.encode(path.to_str().unwrap().as_bytes());
    let upload = format!("\x1b7\x1b_Ga=t,f=32,s=1,v=1,i=10,q=0,t=f;{payload}\x1b\\\x1b8");
    terminal.write(upload.as_bytes());
    assert!(terminal.kitty_image_placements().unwrap().is_empty());

    terminal.write(b"\x1b_Ga=p,i=10,p=5,c=10,r=5,C=1,q=2\x1b\\");
    let placements = terminal.kitty_image_placements().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].image_id, 10);
    assert_eq!(placements[0].placement_id, 5);
    assert_eq!(placements[0].image_width, 1);
    assert_eq!(placements[0].image_height, 1);
    assert_eq!(placements[0].format, KittyImageFormat::Rgba);
    assert_eq!(placements[0].data, [255, 0, 0, 255]);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn kitty_graphics_unicode_placeholder_placement_is_queryable() {
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.enable_kitty_graphics().unwrap();
    terminal.resize(10, 5, 8, 16).unwrap();
    terminal.write(b"\x1b_Gq=2,a=t,t=d,f=32,s=1,v=1,i=1193046,m=0;/wAA/w==\x1b\\");
    terminal.write(b"\x1b_Gq=2,a=p,U=1,i=1193046,c=2,r=1\x1b\\");
    terminal.write(
        "\x1b[2;3H\x1b[38;2;18;52;86m\u{10eeee}\u{0305}\u{0305}\u{10eeee}\u{0305}\u{030d}\x1b[0m"
            .as_bytes(),
    );

    let placements = terminal.kitty_image_placements().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].image_id, 1193046);
    assert_ne!(placements[0].placement_id, 0);
    assert_eq!(placements[0].image_width, 1);
    assert_eq!(placements[0].image_height, 1);
    assert_eq!(placements[0].format, KittyImageFormat::Rgba);
    assert_eq!(placements[0].data, [255, 0, 0, 255]);
    assert_eq!(placements[0].render.viewport_col, 2);
    assert_eq!(placements[0].render.viewport_row, 1);
    assert_eq!(placements[0].render.grid_cols, 2);
    assert_eq!(placements[0].render.grid_rows, 1);
}

#[test]
fn unicode_width_helpers_match_terminal_layout_rules() {
    assert_eq!(unicode_codepoint_width('A' as u32), 1);
    assert_eq!(unicode_codepoint_width('\u{301}' as u32), 0);
    assert_eq!(unicode_codepoint_width('界' as u32), 2);
    assert_eq!(unicode_codepoint_width(0x11_0000), 1);

    let cases: &[(&[u32], usize, u8)] = &[
        (&[], 0, 0),
        (&['e' as u32, '\u{301}' as u32], 2, 1),
        (&['⚠' as u32, '\u{fe0f}' as u32], 2, 2),
        (&['⚠' as u32, '\u{fe0e}' as u32], 2, 1),
        (&['🇧' as u32, '🇷' as u32], 2, 2),
        (&['👍' as u32, '🏽' as u32], 2, 2),
        (
            &[
                '👨' as u32,
                '\u{200d}' as u32,
                '👩' as u32,
                '\u{200d}' as u32,
                '👧' as u32,
            ],
            5,
            2,
        ),
        (&[0x11_0000, 'A' as u32], 1, 1),
    ];
    for &(codepoints, consumed, width) in cases {
        assert_eq!(unicode_grapheme_width(codepoints), (consumed, width));
    }
}

#[test]
fn focus_encoding_matches_expected_sequences() {
    assert_eq!(encode_focus(FocusEvent::Gained).unwrap(), b"\x1b[I");
    assert_eq!(encode_focus(FocusEvent::Lost).unwrap(), b"\x1b[O");
}

#[test]
fn terminal_callbacks_report_pty_responses_and_pwd_changes() {
    let mut terminal = Terminal::new(8, 3, 100).unwrap();
    let responses = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let sink = responses.clone();
    terminal
        .set_write_pty_callback(move |bytes| sink.lock().unwrap().extend_from_slice(bytes))
        .unwrap();

    terminal.write(b"\x1b[6n\x1b]7;file:///tmp/herdr\x07");

    let output = responses.lock().unwrap().clone();
    assert!(!output.is_empty());
    assert!(String::from_utf8_lossy(&output).contains("R"));
    assert_eq!(terminal.take_pwd_changes(), [b"file:///tmp/herdr".to_vec()]);
}

#[test]
fn key_and_mouse_encoders_follow_terminal_state() {
    let mut terminal = Terminal::new(80, 24, 0).unwrap();
    terminal.mode_set(1, true).unwrap();
    terminal.write(b"\x1b[>1u\x1b[?1000h\x1b[?1006h");

    assert!(terminal.mode_get(1).unwrap());
    assert_eq!(terminal.kitty_keyboard_flags().unwrap(), 1);
    assert!(terminal.mouse_tracking_enabled().unwrap());

    let mut key_encoder = KeyEncoder::new().unwrap();
    key_encoder.set_from_terminal(&terminal);
    let mut key_event = KeyEvent::new().unwrap();
    key_event.set_action(ffi::KEY_ACTION_PRESS);
    key_event.set_key(KEY_A);
    key_event.set_mods(MOD_CTRL | MOD_SHIFT);
    key_event.set_utf8("A");
    key_event.set_unshifted_codepoint('a' as u32);
    let encoded_key = key_encoder.encode(&key_event).unwrap();
    assert_eq!(encoded_key, b"\x1b[97;6u");

    let mut mouse_encoder = MouseEncoder::new().unwrap();
    mouse_encoder.set_from_terminal(&terminal);
    mouse_encoder.set_size(80, 24, 1, 1);
    let mut mouse_event = MouseEvent::new().unwrap();
    mouse_event.set_action(ffi::MOUSE_ACTION_PRESS);
    mouse_event.set_button(ffi::MOUSE_BUTTON_LEFT);
    mouse_event.set_position(0.0, 0.0);
    let encoded_mouse = mouse_encoder.encode(&mouse_event).unwrap();
    assert_eq!(encoded_mouse, b"\x1b[<0;1;1M");
}

#[test]
fn modify_other_keys_query_tracks_mode_two() {
    let mut terminal = Terminal::new(80, 24, 0).unwrap();

    assert!(!terminal.modify_other_keys_enabled().unwrap());
    terminal.write(b"\x1b[>4;2m");
    assert!(terminal.modify_other_keys_enabled().unwrap());
    terminal.write(b"\x1b[>4;0m");
    assert!(!terminal.modify_other_keys_enabled().unwrap());
}

#[test]
fn link_target_includes_offscreen_wrapped_rows() {
    let url = "https://example.com/abcdefghijklmnopqrstuv";
    let mut terminal = Terminal::new(20, 2, 1024 * 1024).unwrap();
    terminal.write(url.as_bytes());
    let expected = LinkTarget::Text {
        text: url.to_owned(),
        clicked_byte: 20,
    };
    assert_eq!(terminal.viewport_link_target(0, 0).unwrap(), Some(expected));
    terminal.scroll_viewport_row(0);
    assert_eq!(
        terminal.viewport_link_target(0, 0).unwrap(),
        Some(LinkTarget::Text {
            text: url.to_owned(),
            clicked_byte: 0
        })
    );
}

#[test]
fn link_target_prefers_explicit_uri_and_does_not_join_hard_lines() {
    let mut terminal = Terminal::new(20, 4, 1024).unwrap();
    terminal.write(b"\x1b]8;;https://example.com/real\x1b\\label\x1b]8;;\x1b\\\r\nhttps://example.com/\r\ntail");
    assert_eq!(
        terminal.viewport_link_target(2, 0).unwrap(),
        Some(LinkTarget::Uri("https://example.com/real".into()))
    );
    assert_eq!(
        terminal.viewport_link_target(1, 2).unwrap(),
        Some(LinkTarget::Text {
            text: "tail".into(),
            clicked_byte: 1
        })
    );
}

#[test]
fn link_target_stops_at_hard_line_when_clicking_last_column() {
    let mut terminal = Terminal::new(20, 3, 1024).unwrap();
    terminal.write(b"https://example.com/x\r\nnot-part-of-url");
    assert_eq!(
        terminal.viewport_link_target(19, 0).unwrap(),
        Some(LinkTarget::Text {
            text: "https://example.com/x".into(),
            clicked_byte: 19
        })
    );
}

#[test]
fn link_target_wide_explicit_label_works_on_both_cell_halves() {
    let mut terminal = Terminal::new(20, 2, 1024).unwrap();
    terminal.write("\x1b]8;;https://example.com/\x1b\\路径\x1b]8;;\x1b\\".as_bytes());
    for col in 0..4 {
        assert_eq!(
            terminal.viewport_link_target(col, 0).unwrap(),
            Some(LinkTarget::Uri("https://example.com/".into()))
        );
    }
}

#[test]
fn link_target_rejects_oversized_token_without_returning_a_prefix() {
    let mut terminal = Terminal::new(100, 4, 16 * 1024 * 1024).unwrap();
    let text = format!("https://example.com/{}", "a".repeat(1_000_000));
    terminal.write(text.as_bytes());
    let started = std::time::Instant::now();
    let target = terminal.viewport_link_target(0, 0).unwrap();
    eprintln!("million-byte token lookup: {:?}", started.elapsed());
    assert!(target.is_none());
}

#[test]
fn terminal_read_text_viewport_unwraps_soft_wrapped_selection() {
    let mut terminal = Terminal::new(5, 3, 0).unwrap();
    terminal.write("1ABCD2EFGH3IJKL".as_bytes());

    let text = terminal.read_text_viewport((0, 1), (2, 2), false).unwrap();
    assert_eq!(text, "2EFGH3IJ");
}

#[test]
fn terminal_extracts_viewport_hyperlink_uri() {
    let mut terminal = Terminal::new(20, 3, 0).unwrap();
    terminal.write(b"\x1b]8;;https://example.com\x1b\\Link\x1b]8;;\x1b\\");

    assert_eq!(
        terminal.viewport_hyperlink_uri(0, 0).unwrap().as_deref(),
        Some("https://example.com")
    );
    assert_eq!(terminal.viewport_hyperlink_uri(4, 0).unwrap(), None);
}

#[test]
fn terminal_read_text_viewport_handles_wide_chars() {
    let mut terminal = Terminal::new(5, 3, 0).unwrap();
    terminal.write("1A⚡".as_bytes());

    let full = terminal.read_text_viewport((0, 0), (3, 0), false).unwrap();
    assert_eq!(full, "1A⚡");

    let through_wide_head = terminal.read_text_viewport((0, 0), (2, 0), false).unwrap();
    assert_eq!(through_wide_head, "1A⚡");

    let wide_only = terminal.read_text_viewport((3, 0), (3, 0), false).unwrap();
    assert_eq!(wide_only, "⚡");
}

#[test]
fn zero_max_scrollback_disables_history() {
    let mut terminal = Terminal::new(80, 3, 0).unwrap();
    write_numbered_lines(&mut terminal, 3000);
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
}

#[test]
fn max_scrollback_limit_bytes_retains_more_history_for_larger_limits() {
    let mut small = Terminal::new(80, 3, 1_000_000).unwrap();
    let mut large = Terminal::new(80, 3, 10_000_000).unwrap();

    // The Rust engine stores scrollback rows trimmed (~8 bytes per cell),
    // so it needs more lines than a page-based store would to fill 1 MB.
    write_padded_lines(&mut small, 5_000, 70);
    write_padded_lines(&mut large, 5_000, 70);

    let small_scrollback = small.scrollback_rows().unwrap();
    let large_scrollback = large.scrollback_rows().unwrap();

    assert!(
            large_scrollback > small_scrollback,
            "expected larger byte limit to retain more history, got small={small_scrollback}, large={large_scrollback}"
        );
}

#[test]
fn large_negative_scroll_delta_reaches_top_of_scrollback() {
    let mut terminal = Terminal::new(80, 3, 1_000_000).unwrap();
    write_numbered_lines(&mut terminal, 1000);

    let before = terminal.scrollbar().unwrap();
    assert!(before.total > before.len);

    terminal.scroll_viewport_bottom();
    terminal.scroll_viewport_delta(-10_000);

    let after = terminal.scrollbar().unwrap();
    assert_eq!(after.offset, 0);
    assert_eq!(after.len, before.len);
}

#[test]
fn absolute_scroll_row_round_trips_and_clamps() {
    let mut terminal = Terminal::new(80, 3, 1_000_000).unwrap();
    write_numbered_lines(&mut terminal, 1000);

    let before = terminal.scrollbar().unwrap();
    let max_row = before.total.saturating_sub(before.len);
    assert!(max_row > 0);

    for row in [0, max_row / 2, max_row, usize::MAX] {
        terminal.scroll_viewport_row(row);
        let after = terminal.scrollbar().unwrap();
        assert_eq!(after.offset, row.min(max_row));
        assert_eq!(after.len, before.len);
    }
}

#[test]
fn deep_scrollback_resize_preserves_unicode_and_hyperlinks() {
    use std::fmt::Write as _;

    let mut terminal = Terminal::new(20, 5, 100_000_000).unwrap();
    let mut input = String::from("\x1b]8;;https://example.com\x1b\\FIRST 🇧🇷\x1b]8;;\x1b\\\r\n");
    for line in 0..70_000 {
        writeln!(input, "{line:05} 👨‍👩‍👧").unwrap();
    }
    terminal.write(input.as_bytes());

    assert!(terminal.scrollback_rows().unwrap() > u16::MAX as usize);
    terminal.scroll_viewport_delta(-100_000);
    assert_eq!(terminal.scrollbar().unwrap().offset, 0);
    assert!(terminal
        .read_text_viewport((0, 0), (19, 0), false)
        .unwrap()
        .starts_with("FIRST 🇧🇷"));
    assert_eq!(
        terminal.viewport_hyperlink_uri(0, 0).unwrap().as_deref(),
        Some("https://example.com")
    );

    terminal.resize(10, 5, 8, 16).unwrap();
    // Compact rows keep the whole reflowed history within the byte limit.
    terminal.scroll_viewport_delta(-10_000_000);
    let metrics = terminal.scrollbar().unwrap();
    assert_eq!(metrics.offset, 0);
    assert_eq!(metrics.len, 5);
    assert!(terminal
        .read_text_viewport((0, 0), (9, 0), false)
        .unwrap()
        .starts_with("FIRST 🇧🇷"));
    assert_eq!(
        terminal.viewport_hyperlink_uri(0, 0).unwrap().as_deref(),
        Some("https://example.com")
    );
}

#[test]
fn raw_resize_preserves_content_without_replaying_terminal_effects() {
    let mut terminal = Terminal::new(20, 6, 100_000).unwrap();
    terminal.write(b"header\r\n\x1b[6;1Htail\x1b[6;18H");
    for (cols, rows) in [(10, 3), (30, 8), (8, 4), (20, 6)] {
        terminal.resize(cols, rows, 8, 16).unwrap();
        terminal.write(b"X");
        let text = terminal
            .read_text_screen(
                (0, 0),
                (cols - 1, terminal.total_rows().unwrap() as u32 - 1),
                false,
            )
            .unwrap();
        assert!(
            text.contains("tail"),
            "lost tail after {cols}x{rows}: {text:?}"
        );
        assert_eq!(text.matches("tail").count(), 1);
        assert!(terminal.cursor_y().unwrap() < rows);
    }
    terminal.write(b"\x1b[2J\x1b[H");
    terminal.resize(12, 3, 8, 16).unwrap();
    assert!(terminal
        .read_text_viewport((0, 0), (11, 2), false)
        .unwrap()
        .trim()
        .is_empty());
}

#[test]
fn clipboard_queries_never_disclose_contents_and_split_writes_complete_once() {
    for suffix in [b"\x07".as_slice(), b"\x1b\\".as_slice()] {
        let bytes = [b"\x1b]52;c;YQBi".as_slice(), suffix].concat();
        for split in 0..=bytes.len() {
            let mut terminal = Terminal::new(10, 3, 0).unwrap();
            let replies = Arc::new(Mutex::new(Vec::new()));
            let captured = Arc::clone(&replies);
            terminal
                .set_write_pty_callback(move |bytes| {
                    captured.lock().unwrap().extend_from_slice(bytes)
                })
                .unwrap();
            terminal.write(&bytes[..split]);
            terminal.write(&bytes[split..]);
            assert_eq!(terminal.take_clipboard_writes(), vec![b"a\0b".to_vec()]);
            terminal.write(b"\x1b]52;c;?\x07\x1b]52;p;YQBi\x07");
            assert!(terminal.take_clipboard_writes().is_empty());
            assert!(replies.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn active_screen_and_cursor_visibility_contract() {
    let mut terminal = Terminal::new(12, 3, 0).unwrap();
    let mut render_state = RenderState::new().unwrap();

    terminal.write(b"primary");
    assert_eq!(terminal.active_screen().unwrap(), ActiveScreen::Primary);
    assert_eq!(
        terminal.read_text_viewport((0, 0), (6, 0), false).unwrap(),
        "primary"
    );

    render_state.update(&terminal).unwrap();
    assert!(render_state.cursor().unwrap().visible);
    terminal.write(b"\x1b[?25l");
    render_state.update(&terminal).unwrap();
    assert!(!render_state.cursor().unwrap().visible);

    terminal.write(b"\x1b[?1049h\x1b[HALT");
    assert_eq!(terminal.active_screen().unwrap(), ActiveScreen::Alternate);
    assert_eq!(
        terminal.read_text_viewport((0, 0), (2, 0), false).unwrap(),
        "ALT"
    );

    terminal.write(b"\x1b[?1049l");
    assert_eq!(terminal.active_screen().unwrap(), ActiveScreen::Primary);
    assert_eq!(
        terminal.read_text_viewport((0, 0), (6, 0), false).unwrap(),
        "primary"
    );
}

#[test]
fn terminal_and_render_state_smoke_test() {
    let mut terminal = Terminal::new(8, 3, 100).unwrap();
    assert_eq!(terminal.cols().unwrap(), 8);
    assert_eq!(terminal.rows().unwrap(), 3);

    terminal.write(b"hello\r\nworld");

    let mut render_state = RenderState::new().unwrap();
    render_state.update(&terminal).unwrap();
    assert_eq!(render_state.cols().unwrap(), 8);
    assert_eq!(render_state.rows().unwrap(), 3);
    assert_ne!(render_state.dirty().unwrap(), Dirty::Clean);

    let mut row_iterator = RowIterator::new().unwrap();
    let mut row_iter = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    let mut row_cells = RowCells::new().unwrap();

    let mut found_hello = false;
    let mut found_world = false;
    let mut row_index = 0usize;
    while row_iter.next() {
        let _ = row_iter.dirty().unwrap();
        let mut cells = row_iter.populate_cells(&mut row_cells).unwrap();
        let mut line = String::new();
        while cells.next() {
            let text = cells.grapheme_text().unwrap();
            if text.is_empty() {
                line.push(' ');
            } else {
                line.push_str(&text);
            }
        }
        let trimmed = line.trim_end().to_string();
        if row_index == 0 {
            found_hello = trimmed.starts_with("hello");
        }
        if row_index == 1 {
            found_world = trimmed.starts_with("world");
        }
        row_index += 1;
    }

    assert!(found_hello);
    assert!(found_world);

    render_state.set_dirty(Dirty::Clean).unwrap();
    assert_eq!(render_state.dirty().unwrap(), Dirty::Clean);
}

#[test]
fn render_cells_preserve_issue_453_unicode_payload_exactly() {
    const PAYLOAD: &str = "README 👨‍👩‍👧‍👦 🧑‍💻 ✅ ⚡ 漢字 café é 🏳️‍🌈 🚀";
    let mut terminal = Terminal::new(80, 3, 100).unwrap();
    assert!(terminal.mode_get(MODE_GRAPHEME_CLUSTER).unwrap());
    terminal.write(format!("{PAYLOAD}\r\n").as_bytes());

    assert_eq!(first_rendered_row_text(&terminal), PAYLOAD);
}

#[test]
fn grapheme_cluster_mode_is_default_and_survives_full_reset() {
    let mut terminal = Terminal::new(80, 3, 100).unwrap();
    assert!(terminal.mode_get(MODE_GRAPHEME_CLUSTER).unwrap());
    terminal.mode_set(MODE_GRAPHEME_CLUSTER, false).unwrap();
    assert!(!terminal.mode_get(MODE_GRAPHEME_CLUSTER).unwrap());

    terminal.write(b"\x1bc");

    assert!(terminal.mode_get(MODE_GRAPHEME_CLUSTER).unwrap());
}

#[test]
fn screen_text_rows_preserve_wrap_and_grapheme_cells() {
    let mut terminal = Terminal::new(5, 3, 100).unwrap();
    terminal.write("abcdef\r\n界e\u{301}".as_bytes());

    let rows = terminal.screen_text_rows().unwrap();

    assert_eq!(rows.len(), 3);
    assert!(rows[0].soft_wrapped);
    assert!(!rows[0].wrap_continuation);
    assert!(!rows[1].soft_wrapped);
    assert!(rows[1].wrap_continuation);
    assert!(!rows[2].wrap_continuation);
    assert_eq!(rows[2].cells[0].wide, CellWide::Wide);
    assert_eq!(rows[2].cells[0].graphemes, vec!['界' as u32]);
    assert_eq!(rows[2].cells[1].wide, CellWide::SpacerTail);
    assert_eq!(rows[2].cells[2].graphemes, vec!['e' as u32, 0x301]);
}

#[test]
fn owned_cell_graphemes_keep_tight_capacity() {
    let mut terminal = Terminal::new(8, 1, 100).unwrap();
    terminal.write("xe\u{301}".as_bytes());

    let rows = terminal.screen_text_rows().unwrap();
    assert_eq!(rows[0].cells[0].graphemes, vec!['x' as u32]);
    assert_eq!(rows[0].cells[1].graphemes, vec!['e' as u32, 0x301]);
    for cell in &rows[0].cells {
        assert_eq!(cell.graphemes.capacity(), cell.graphemes.len());
    }
}

#[test]
fn borrowed_screen_row_cells_match_owned_cells() {
    let mut terminal = Terminal::new(12, 4, 100).unwrap();
    let content = format!(
        "abcdefghi界Z\r\ne{} X\r\n{}\r\n",
        "\u{301}".repeat(40),
        char::from_u32(KITTY_UNICODE_PLACEHOLDER).unwrap()
    );
    for screen in ["", "\x1b[?1049h"] {
        terminal.write(screen.as_bytes());
        terminal.write(content.as_bytes());
        let expected = terminal.screen_text_rows().unwrap();
        assert!(expected
            .iter()
            .flat_map(|row| &row.cells)
            .any(|cell| cell.graphemes.len() > 4));
        for (y, row) in expected.iter().enumerate() {
            let mut actual = Vec::new();
            terminal
                .for_each_screen_row_cell(y as u32, |wide, graphemes| {
                    actual.push((wide, graphemes.to_vec()));
                })
                .unwrap();
            let expected: Vec<_> = row
                .cells
                .iter()
                .map(|cell| (cell.wide, cell.graphemes.clone()))
                .collect();
            assert_eq!(actual, expected);
        }
        terminal
            .for_each_screen_row_cell(u32::MAX, |_, _| panic!("out-of-range row"))
            .unwrap();
    }
}

#[test]
fn borrowed_screen_row_allocations_do_not_scale_with_cell_count() {
    for cols in [80, 330] {
        let mut terminal = Terminal::new(cols, 1, 100).unwrap();
        terminal.write("x".repeat(usize::from(cols)).as_bytes());
        let mut cells = 0;
        let (result, allocations) = crate::test_allocations::count(|| {
            terminal.for_each_screen_row_cell(0, |_, graphemes| {
                std::hint::black_box(graphemes);
                cells += 1;
            })
        });
        result.unwrap();
        assert_eq!(cells, cols);
        assert!(
                allocations <= 1,
                "one reusable grapheme buffer per ASCII row, got {allocations} allocations for {cols} cells"
            );
    }
}

#[test]
fn render_state_row_dirty_can_be_cleared_independently() {
    let mut terminal = Terminal::new(8, 3, 100).unwrap();
    let mut render_state = RenderState::new().unwrap();

    render_state.update(&terminal).unwrap();
    {
        let mut row_iterator = RowIterator::new().unwrap();
        let mut rows = render_state
            .populate_row_iterator(&mut row_iterator)
            .unwrap();
        while rows.next() {
            rows.clear_dirty().unwrap();
            assert!(!rows.dirty().unwrap());
        }
    }
    {
        let mut iterator = RowIterator::new().unwrap();
        let mut rows = render_state.populate_row_iterator(&mut iterator).unwrap();
        assert_eq!(rows.next_dirty(), Some(0));
        assert_eq!(rows.next_dirty(), Some(1));
        assert_eq!(rows.next_dirty(), Some(2));
        assert_eq!(rows.next_dirty(), None);
    }
    render_state.set_dirty(Dirty::Clean).unwrap();
    assert_eq!(render_state.dirty().unwrap(), Dirty::Clean);
    {
        let mut iterator = RowIterator::new().unwrap();
        let mut rows = render_state.populate_row_iterator(&mut iterator).unwrap();
        assert_eq!(rows.next_dirty(), None);
    }

    terminal.write(b"A");
    render_state.update(&terminal).unwrap();
    assert_eq!(render_state.dirty().unwrap(), Dirty::Partial);

    let mut dirty_rows = 0usize;
    {
        let mut row_iterator = RowIterator::new().unwrap();
        let mut rows = render_state
            .populate_row_iterator(&mut row_iterator)
            .unwrap();
        while let Some(y) = rows.next_dirty() {
            assert_eq!(y, 0);
            assert!(rows.dirty().unwrap());
            dirty_rows += 1;
            rows.clear_dirty().unwrap();
            assert!(!rows.dirty().unwrap());
        }
    }
    assert_eq!(dirty_rows, 1);
    assert_eq!(render_state.dirty().unwrap(), Dirty::Partial);

    render_state.set_dirty(Dirty::Clean).unwrap();
    assert_eq!(render_state.dirty().unwrap(), Dirty::Clean);
}

#[test]
fn row_selection_returns_none_without_selection() {
    let terminal = Terminal::new(8, 3, 100).unwrap();
    let mut render_state = RenderState::new().unwrap();
    render_state.update(&terminal).unwrap();

    let mut row_iterator = RowIterator::new().unwrap();
    let mut rows = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    assert!(rows.next());
    assert_eq!(rows.selection().unwrap(), None);
}

#[test]
fn engine_completes_osc52_writes_for_bel_and_st_without_queries() {
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.write(b"\x1b]52;c;aGVs");
    assert!(terminal.take_clipboard_writes().is_empty());
    terminal.write(b"bG8=\x07");
    assert_eq!(terminal.take_clipboard_writes(), vec![b"hello".to_vec()]);

    terminal.write(b"\x1b]52;c;d29ybGQ=\x1b\\");
    assert_eq!(terminal.take_clipboard_writes(), vec![b"world".to_vec()]);

    terminal.write(b"\x1b]52;c;?\x07");
    assert!(terminal.take_clipboard_writes().is_empty());

    terminal.write(b"\x1b]52;c;\x07");
    assert!(terminal.take_clipboard_writes().is_empty());
}

#[test]
fn row_cell_basic_data_uses_batched_vendor_reads() {
    let mut terminal = Terminal::new(8, 3, 100).unwrap();
    terminal.write(b"\x1b[31mA\x1b[0m");

    let mut render_state = RenderState::new().unwrap();
    render_state.update(&terminal).unwrap();

    let mut row_iterator = RowIterator::new().unwrap();
    let mut rows = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    assert!(rows.next());

    let mut row_cells = RowCells::new().unwrap();
    let mut cells = rows.populate_cells(&mut row_cells).unwrap();
    assert!(cells.next());

    let basic = cells.basic_data().unwrap();
    assert_eq!(basic.wide, CellWide::Narrow);
    assert!(basic.has_styling);
    assert_eq!(basic.style.fg_color, Some(CellColor::Palette(1)));
    assert!(!basic.has_hyperlink);
}

#[test]
fn link_target_selection_budget_is_shared_across_both_directions() {
    let mut terminal = Terminal::new(20, 2, 1024).unwrap();
    terminal.write(b" abc ");
    let boundaries = [u32::from(b' ')];
    for budget in 0..=5 {
        let sel = crate::format::select_word(&terminal.t, 2, 0, &boundaries, budget);
        if budget < 5 {
            assert!(sel.is_none(), "budget={budget}");
        } else {
            let sel = sel.unwrap();
            assert_eq!(
                crate::format::format(&terminal.t, sel, false, true, false),
                "abc"
            );
        }
    }
}

/// Throughput/memory smoke check: `cargo test --release -p goat-vt bench_ -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn bench_throughput_and_memory() {
    let mut data = Vec::new();
    for i in 0..200_000u32 {
        data.extend_from_slice(
            format!(
                "\x1b[3{}m{i:08} lorem ipsum dolor sit amet 漢字 ✅\x1b[0m\r\n",
                i % 8
            )
            .as_bytes(),
        );
    }
    let mut t = Terminal::new(120, 40, 10_000_000).unwrap();
    let start = std::time::Instant::now();
    t.write(&data);
    let dt = start.elapsed();
    eprintln!(
        "parsed {:.1} MiB in {:?} = {:.0} MiB/s; history rows {} ({} bytes accounted)",
        data.len() as f64 / 1048576.0,
        dt,
        data.len() as f64 / 1048576.0 / dt.as_secs_f64(),
        t.scrollback_rows().unwrap(),
        t.t.hist_bytes
    );
    while t.compress_incremental().unwrap() == TerminalCompressionResult::Pending {}
    eprintln!(
        "after compaction: {} bytes for {} rows",
        t.t.hist_bytes,
        t.scrollback_rows().unwrap()
    );
}

// ---------------------------------------------------------------------------
// Behaviors pinned against upstream libghostty-vt with the Phase 0 differential
// oracle (.local/oracle). Each test names the oracle repro it covers.

/// Active-screen rows as (text, soft_wrapped, wrap_continuation).
fn active_rows(terminal: &Terminal) -> Vec<(String, bool, bool)> {
    let rows = terminal.screen_text_rows().unwrap();
    let active = terminal.rows().unwrap() as usize;
    rows[rows.len() - active..]
        .iter()
        .map(|row| {
            let text: String = row
                .cells
                .iter()
                .flat_map(|c| c.graphemes.iter().copied())
                .filter_map(char::from_u32)
                .collect();
            (
                text.trim_end().to_owned(),
                row.soft_wrapped,
                row.wrap_continuation,
            )
        })
        .collect()
}

fn render_cursor(terminal: &Terminal) -> RenderCursor {
    let mut state = RenderState::new().unwrap();
    state.update(terminal).unwrap();
    state.cursor().unwrap()
}

fn replies_for(input: &[u8]) -> Vec<Vec<u8>> {
    let mut terminal = Terminal::new(20, 4, 0).unwrap();
    let replies = Arc::new(Mutex::new(Vec::new()));
    let sink = replies.clone();
    terminal
        .set_write_pty_callback(move |bytes| sink.lock().unwrap().push(bytes.to_vec()))
        .unwrap();
    terminal.write(input);
    let out = replies.lock().unwrap().clone();
    out
}

#[test]
fn backspace_from_pending_wrap_moves_one_column_left() {
    // F01
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    terminal.write(b"0123456789\x08X");
    assert_eq!(active_rows(&terminal)[0].0, "01234567X9");
}

#[test]
fn prompt_start_mark_begins_a_fresh_line() {
    // F02: OSC 133 A, N and L do a fresh line; other marks don't move.
    let mut terminal = Terminal::new(10, 4, 0).unwrap();
    terminal.write(b"abc\x1b]133;A\x07$ ");
    assert_eq!(terminal.cursor_y().unwrap(), 1);
    assert_eq!(active_rows(&terminal)[1].0, "$");

    let mut terminal = Terminal::new(10, 4, 0).unwrap();
    terminal.write(b"\x1b]133;A\x07$ ");
    assert_eq!(terminal.cursor_y().unwrap(), 0);

    let mut terminal = Terminal::new(10, 4, 0).unwrap();
    terminal.write(b"abc\x1b]133;B\x07");
    assert_eq!(terminal.cursor_y().unwrap(), 0);

    // A pending wrap counts as not being at column 0, and is a hard break.
    let mut terminal = Terminal::new(10, 4, 0).unwrap();
    terminal.write(b"0123456789\x1b]133;A\x07X");
    let rows = active_rows(&terminal);
    assert_eq!(rows[1].0, "X");
    assert!(!rows[0].1 && !rows[1].2);
}

#[test]
fn scroll_up_from_top_anchored_region_feeds_scrollback() {
    // F03: CSI S on the full screen keeps the scrolled rows in history.
    let mut terminal = Terminal::new(10, 3, 1 << 20).unwrap();
    terminal.write(b"a\r\nb\r\nc\x1b[S");
    assert_eq!(terminal.scrollback_rows().unwrap(), 1);

    // A full-width region at the top row also feeds history; rows below stay.
    let mut terminal = Terminal::new(10, 6, 1 << 20).unwrap();
    terminal.write(b"\x1b[6;1Hbelow\x1b[1;4r\x1b[1;1H1\r\n2\r\n3\r\n4\n\n");
    assert_eq!(terminal.scrollback_rows().unwrap(), 2);
    assert_eq!(active_rows(&terminal)[5].0, "below");

    // A region below the top row discards.
    let mut terminal = Terminal::new(10, 6, 1 << 20).unwrap();
    terminal.write(b"\x1b[2;5r\x1b[2;1Hx\x1b[S");
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
}

#[test]
fn cursor_style_zero_is_a_steady_block() {
    // F04
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    terminal.write(b"\x1b[5 q\x1b[0 q");
    let cursor = render_cursor(&terminal);
    assert_eq!(cursor.visual_style, CursorVisualStyle::Block);
    assert!(!cursor.blinking);
}

#[test]
fn reflowing_column_shrink_appends_rows_instead_of_pulling_history() {
    // F17
    let mut terminal = Terminal::new(10, 3, 1 << 20).unwrap();
    terminal.write(b"1\r\n2\r\n3\r\n4\r\n5");
    terminal.resize(8, 6, 8, 16).unwrap();
    assert_eq!(terminal.scrollback_rows().unwrap(), 2);
    assert_eq!(terminal.cursor_y().unwrap(), 2);

    // Growing columns (or keeping them) still pulls history back into view.
    let mut terminal = Terminal::new(10, 3, 1 << 20).unwrap();
    terminal.write(b"1\r\n2\r\n3\r\n4\r\n5");
    terminal.resize(12, 6, 8, 16).unwrap();
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
    assert_eq!(terminal.cursor_y().unwrap(), 4);
}

#[test]
fn shifting_lines_clears_wrap_flags_but_index_scrolling_keeps_them() {
    // F19: IL, DL, SD and reverse index clear the moved rows' wrap state.
    for input in [
        &b"abcdefghijklmn\x1b[1;1H\x1b[L"[..],
        b"x\r\nabcdefghijklmn\x1b[1;1H\x1b[M",
        b"abcdefghijklmn\x1b[T",
        b"abcdefghijklmn\x1b[H\x1bM",
    ] {
        let terminal = {
            let mut t = Terminal::new(10, 6, 0).unwrap();
            t.write(input);
            t
        };
        assert!(
            active_rows(&terminal).iter().all(|(_, w, c)| !w && !c),
            "{:?}",
            String::from_utf8_lossy(input)
        );
    }
    // Rows that don't move keep their flags.
    let mut terminal = Terminal::new(10, 6, 0).unwrap();
    terminal.write(b"abcdefghijklmn\x1b[2;1H\x1b[L");
    let rows = active_rows(&terminal);
    assert!(rows[0].1);
    assert!(!rows[2].2);

    // LF scrolling inside a region keeps them.
    let mut terminal = Terminal::new(10, 6, 0).unwrap();
    terminal.write(b"\x1b[2;5r\x1b[2;1Habcdefghijklmnopqrstuvw\r\n\n\n");
    assert!(active_rows(&terminal)[1].2);
}

#[test]
fn erasing_through_the_row_end_ends_the_soft_wrap() {
    // EL 0/2, ECH and DCH unwrap the row and the next row's continuation.
    for erase in [&b"\x1b[K"[..], b"\x1b[2K", b"\x1b[3X", b"\x1b[2P"] {
        let mut terminal = Terminal::new(10, 4, 0).unwrap();
        terminal.write(b"abcdefghijklmnopqrstuvwxyz\x1b[A\x1b[3G");
        terminal.write(erase);
        let rows = active_rows(&terminal);
        assert!(rows[0].1, "{:?}", String::from_utf8_lossy(erase));
        assert!(
            !rows[1].1 && !rows[2].2,
            "{:?}",
            String::from_utf8_lossy(erase)
        );
    }
    // EL 1 and ICH keep the wrap.
    for edit in [&b"\x1b[1K"[..], b"\x1b[2@"] {
        let mut terminal = Terminal::new(10, 4, 0).unwrap();
        terminal.write(b"abcdefghijklmnopqrstuvwxyz\x1b[A\x1b[3G");
        terminal.write(edit);
        let rows = active_rows(&terminal);
        assert!(
            rows[1].1 && rows[2].2,
            "{:?}",
            String::from_utf8_lossy(edit)
        );
    }
}

#[test]
fn csi_parameters_after_an_intermediate_are_ignored() {
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    let before = render_cursor(&terminal);
    terminal.write(b"\x1b[ 5q");
    assert_eq!(render_cursor(&terminal), before);
}

#[test]
fn device_attribute_and_mode_queries_match_ghostty() {
    // F05: DA1 answers whatever its parameters are.
    for query in [&b"\x1b[c"[..], b"\x1b[0c", b"\x1b[4c", b"\x1b[0;1c"] {
        assert_eq!(replies_for(query), vec![b"\x1b[?62;22c".to_vec()]);
    }
    // F06: DECRQM answers only the DEC form with exactly one parameter.
    assert_eq!(
        replies_for(b"\x1b[?2004$p"),
        vec![b"\x1b[?2004;2$y".to_vec()]
    );
    assert_eq!(
        replies_for(b"\x1b[?9999$p"),
        vec![b"\x1b[?9999;0$y".to_vec()]
    );
    for query in [&b"\x1b[$p"[..], b"\x1b[?$p", b"\x1b[4$p", b"\x1b[?1;2$p"] {
        assert!(
            replies_for(query).is_empty(),
            "{:?}",
            String::from_utf8_lossy(query)
        );
    }
}

fn row_cells(terminal: &Terminal, y: usize) -> Vec<(CellWide, String)> {
    let rows = terminal.screen_text_rows().unwrap();
    let active = terminal.rows().unwrap() as usize;
    rows[rows.len() - active + y]
        .cells
        .iter()
        .map(|c| {
            let text = c
                .graphemes
                .iter()
                .copied()
                .filter_map(char::from_u32)
                .collect();
            (c.wide, text)
        })
        .collect()
}

fn cursor_x_after(input: &str) -> u16 {
    let mut terminal = Terminal::new(20, 2, 0).unwrap();
    terminal.write(input.as_bytes());
    render_cursor(&terminal).viewport.unwrap().x
}

#[test]
fn alternate_screen_1049_clears_alt_and_restores_cursor() {
    // F11: entering 1049 while already on the alternate screen clears it.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"ab\x1b[?47hjunk\x1b[?1049hx");
    assert_eq!(terminal.active_screen().unwrap(), ActiveScreen::Alternate);
    let cells = row_cells(&terminal, 0);
    assert!(cells[..6].iter().all(|(_, text)| text.trim().is_empty()));
    assert_eq!(cells[6].1, "x");

    // Leaving 1049 restores the saved cursor, even from the primary screen.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"\x1b[2;2H\x1b7\x1b[3;4H\x1b[?1049l");
    let cursor = render_cursor(&terminal).viewport.unwrap();
    assert_eq!((cursor.x, cursor.y), (1, 1));
}

#[test]
fn screen_alignment_resets_origin_mode() {
    let mut terminal = Terminal::new(10, 4, 0).unwrap();
    terminal.write(b"\x1b[2;3r\x1b[?6h\x1b#8\x1b[Hx");
    let cursor = render_cursor(&terminal).viewport.unwrap();
    assert_eq!((cursor.x, cursor.y), (1, 0));
}

#[test]
fn reverse_index_keeps_pending_wrap_at_the_top_margin() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"abcdefghij\x1bMx");
    // The row scrolls down, the wrap stays pending, and `x` wraps onto the
    // shifted row's first cell.
    let rows = active_rows(&terminal);
    assert_eq!(rows[0], (String::new(), true, false));
    assert_eq!(rows[1], ("xbcdefghij".to_owned(), false, true));
}

#[test]
fn mouse_tracking_includes_x10_mode() {
    for mode in [9, 1000, 1002, 1003] {
        let mut terminal = Terminal::new(10, 2, 0).unwrap();
        assert!(!terminal.mouse_tracking_enabled().unwrap());
        terminal.write(format!("\x1b[?{mode}h").as_bytes());
        assert!(terminal.mouse_tracking_enabled().unwrap(), "mode {mode}");
    }
}

#[test]
fn skin_tone_modifier_joins_only_an_emoji_modifier_base() {
    // Joins a modifier base; a text-presentation base stays narrow.
    assert_eq!(cursor_x_after("👍🏽"), 2);
    assert_eq!(cursor_x_after("☝🏽"), 1);
    // Anywhere else it is its own wide swatch.
    for base in ["a", "😀", "漢", " "] {
        let base_width = cursor_x_after(base);
        assert_eq!(
            cursor_x_after(&format!("{base}🏽")),
            base_width + 2,
            "{base}"
        );
    }
    assert_eq!(unicode_grapheme_width(&[0x61, 0x1F3FD]), (1, 1));
    assert_eq!(unicode_grapheme_width(&[0x1F44D, 0x1F3FD]), (2, 2));
}

#[test]
fn regional_indicators_are_wide_alone_and_pair_up() {
    assert_eq!(cursor_x_after("🇷"), 2);
    assert_eq!(cursor_x_after("🇸🇪"), 2);
    assert_eq!(cursor_x_after("🇸🇪🇷"), 4);
}

#[test]
fn breaking_a_wrapped_wide_char_clears_the_spacer_head() {
    for edit in [&b"\rX"[..], b"\r\x1b[CX", b"\r\x1b[X", b"\r\x1b[P"] {
        let mut terminal = Terminal::new(10, 3, 0).unwrap();
        terminal.write("123456789界".as_bytes());
        assert_eq!(row_cells(&terminal, 0)[9].0, CellWide::SpacerHead);
        terminal.write(edit);
        assert_eq!(
            row_cells(&terminal, 0)[9].0,
            CellWide::Narrow,
            "{:?}",
            String::from_utf8_lossy(edit)
        );
    }
    // Replacing it with another wide char keeps the head.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write("123456789界\r漢".as_bytes());
    assert_eq!(row_cells(&terminal, 0)[9].0, CellWide::SpacerHead);
}

#[test]
fn high_bytes_inside_escape_sequences_follow_the_c1_table() {
    // A UTF-8 lead byte after ESC is ignored; the next byte ends the escape.
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    terminal.write(b"a\x1b\xc3\xa9bc");
    assert_eq!(active_rows(&terminal)[0].0, "ac");
    // 0x9A acts as a C1 control and ends the escape, then 0xA0 is invalid UTF-8.
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    terminal.write(b"a\x1b\xe2\x9a\xa0b");
    assert_eq!(active_rows(&terminal)[0].0, "a\u{FFFD}b");
    // 8-bit CSI is honored inside an escape.
    assert_eq!(replies_for(b"\x1b\x9b6n"), vec![b"\x1b[1;1R".to_vec()]);
}

fn cursor_after(cols: u16, rows: u16, input: &[u8]) -> (u16, u16) {
    let mut terminal = Terminal::new(cols, rows, 0).unwrap();
    terminal.write(input);
    let c = render_cursor(&terminal).viewport.unwrap();
    (c.x, c.y)
}

fn sgr_report_after(input: &[u8]) -> String {
    let mut bytes = input.to_vec();
    bytes.extend_from_slice(b"\x1bP$qm\x1b\\");
    let replies = replies_for(&bytes);
    String::from_utf8(replies.concat()).unwrap()
}

#[test]
fn csi_parameter_counts_follow_ghostty() {
    let start = b"\x1b[3;5H";
    let moved = |seq: &[u8]| cursor_after(10, 6, &[&start[..], seq].concat());
    // Single-parameter commands ignore a second parameter, and colons are
    // only valid in SGR. A trailing empty parameter does not count.
    for seq in [&b"\x1b[;2A"[..], b"\x1b[2;3C", b"\x1b[2:3B", b"\x1b[1;1d"] {
        assert_eq!(moved(seq), (4, 2), "{:?}", String::from_utf8_lossy(seq));
    }
    assert_eq!(moved(b"\x1b[2;A"), (4, 0));
    // HPB and VPB move like CUB and CUU.
    assert_eq!(moved(b"\x1b[2j"), (2, 2));
    assert_eq!(moved(b"\x1b[2k"), (4, 0));
    // Device status needs exactly one parameter.
    assert!(replies_for(b"\x1b[6;2n").is_empty());
    // DECSTBM with three parameters is ignored; `CSI n s` never saves.
    assert_eq!(cursor_after(10, 6, b"\x1b[3;5H\x1b[2;;4r"), (4, 2));
    assert_eq!(cursor_after(10, 6, b"\x1b[3;5H\x1b[2s\x1b[H\x1b[u"), (0, 0));
}

#[test]
fn explicit_zero_counts_are_no_ops() {
    for seq in [
        &b"\x1b[0L"[..],
        b"\x1b[0M",
        b"\x1b[0P",
        b"\x1b[0S",
        b"\x1b[0T",
    ] {
        let mut terminal = Terminal::new(10, 3, 0).unwrap();
        terminal.write(b"ab\r\ncd\x1b[H");
        terminal.write(seq);
        let rows = active_rows(&terminal);
        assert_eq!(
            (rows[0].0.as_str(), rows[1].0.as_str()),
            ("ab", "cd"),
            "{:?}",
            String::from_utf8_lossy(seq)
        );
    }
    // HPR/VPR 0 stay put but end a pending wrap.
    assert_eq!(cursor_after(10, 3, b"abcdefghij\x1b[0aX"), (9, 0));
    assert_eq!(cursor_after(20, 3, b"\x1b[0Ix"), (1, 0));
}

#[test]
fn vertical_position_relative_ignores_scroll_margins() {
    assert_eq!(cursor_after(10, 6, b"\x1b[1;2r\x1b[4e"), (0, 4));
    assert_eq!(cursor_after(10, 6, b"\x1b[1;2r\x1b[4B"), (0, 1));
}

#[test]
fn scroll_clear_moves_content_and_cursor_into_history() {
    let mut terminal = Terminal::new(10, 4, 100).unwrap();
    terminal.write(b"ab\r\n\x1b[22Jx");
    assert_eq!(active_rows(&terminal)[0].0, "x");
    let rows = terminal.screen_text_rows().unwrap();
    assert_eq!(rows.len(), 5);
    // When the cursor's own row scrolls away it lands at the top-left.
    assert_eq!(cursor_after(10, 4, b"ab\r\ncd\x1b[22J"), (0, 0));
}

#[test]
fn back_tab_keeps_pending_wrap_and_only_edge_wraps_are_soft() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"0123456789\x1b[Z123");
    let rows = active_rows(&terminal);
    assert_eq!(rows[0], ("0123456789".to_owned(), false, false));
    assert_eq!(rows[1], ("123".to_owned(), false, false));
}

#[test]
fn tab_clear_needs_its_parameter() {
    // A bare `CSI g` is ignored, so the stop at column 8 survives.
    assert_eq!(cursor_after(20, 2, b"\x1b[9G\x1b[g\r\t"), (8, 0));
    assert_eq!(cursor_after(20, 2, b"\x1b[9G\x1b[0g\r\t"), (16, 0));
}

#[test]
fn erase_only_unwraps_wrapped_rows_and_ignores_unknown_modes() {
    // EL on an unwrapped row leaves the next row's continuation flag alone.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"\x1b[2r\x1b[e\t89x\n\x1b[r\x1b[X");
    assert!(active_rows(&terminal)[1].2);
    // EL with an unknown mode keeps the pending wrap.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"0123456789\x1b[4Kx");
    let rows = active_rows(&terminal);
    assert_eq!(rows[0], ("0123456789".to_owned(), true, false));
    assert_eq!(rows[1].0, "x");
}

#[test]
fn sgr_parameters_follow_ghostty() {
    assert_eq!(sgr_report_after(b"\x1b[48;5;m"), "\x1bP1$r0;5m\x1b\\");
    assert_eq!(sgr_report_after(b"\x1b[1;m"), "\x1bP1$r0;1m\x1b\\");
    assert_eq!(sgr_report_after(b"\x1b[38;7m"), "\x1bP1$r0;7m\x1b\\");
    assert_eq!(sgr_report_after(b"\x1b[1;8:2;9m"), "\x1bP1$r0;1;9m\x1b\\");
    assert_eq!(sgr_report_after(b"\x1b[4:m"), "\x1bP1$r0m\x1b\\");
    assert_eq!(sgr_report_after(b"\x1b[4:2:3;1m"), "\x1bP1$r0;1m\x1b\\");
}

#[test]
fn decrqss_reports_sgr_and_ignores_long_requests() {
    assert_eq!(
        sgr_report_after(b"\x1b[1;2;3;4;5;7;8;9;53m"),
        "\x1bP1$r0;1;2;3;4;53;5;7;8;9m\x1b\\"
    );
    assert_eq!(
        sgr_report_after(b"\x1b[4:3;31;102m"),
        "\x1bP1$r0;4:3;31;102m\x1b\\"
    );
    assert_eq!(
        sgr_report_after(b"\x1b[38;2;1;2;3;48;5;200m"),
        "\x1bP1$r0;38:2::1:2:3;48:5:200m\x1b\\"
    );
    assert!(replies_for(b"\x1bP$qmmm\x1b\\").is_empty());
    assert_eq!(
        replies_for(b"\x1bP$qmm\x1b\\"),
        vec![b"\x1bP0$r\x1b\\".to_vec()]
    );
}

#[test]
fn screen_alignment_keeps_only_pen_colors() {
    assert_eq!(
        sgr_report_after(b"\x1b[1;4;91;42m\x1b#8"),
        "\x1bP1$r0;91;42m\x1b\\"
    );
}

#[test]
fn hyperlinks_end_on_screen_switch_and_are_not_saved_with_the_cursor() {
    let link_at = |input: &[u8], x: u16| {
        let mut terminal = Terminal::new(6, 2, 0).unwrap();
        terminal.write(input);
        terminal.viewport_hyperlink_uri(x, 0).unwrap()
    };
    assert_eq!(link_at(b"\x1b]8;;h\x07\x1b[?47hX", 0), None);
    assert_eq!(link_at(b"\x1b]8;;h\x07\x1b[?47hX\x1b[?47lY", 1), None);
    // Restoring the cursor keeps whatever hyperlink is active now.
    assert_eq!(
        link_at(b"\x1b7\x1b]8;;h\x07\x1b8X", 0).as_deref(),
        Some("h")
    );
    assert_eq!(link_at(b"\x1b]8;;h\x07\x1b7\x1b]8;;\x07\x1b8X", 0), None);
}

#[test]
fn variation_selectors_without_clustering_need_an_extended_pictographic_base() {
    let graphemes = |input: &str| {
        let mut terminal = Terminal::new(10, 2, 0).unwrap();
        terminal.write(b"\x1b[?2027l");
        terminal.write(input.as_bytes());
        let rows = terminal.screen_text_rows().unwrap();
        rows[0].cells[0].graphemes.clone()
    };
    assert_eq!(graphemes("😀\u{FE0F}"), vec![0x1F600, 0xFE0F]);
    assert_eq!(graphemes("⚠\u{FE0F}"), vec![0x26A0, 0xFE0F]);
    // Not Extended_Pictographic, or a modifier base (its own break class).
    assert_eq!(graphemes("#\u{FE0F}"), vec![0x23]);
    assert_eq!(graphemes("👍\u{FE0F}"), vec![0x1F44D]);
}

#[test]
fn extended_colors_follow_ghostty_sub_parameter_rules() {
    // An unknown sub-type skips only the 38/48/58, so `7` sets inverse.
    assert_eq!(sgr_report_after(b"\x1b[58:7m"), "\x1bP1$r0;7m\x1b\\");
    assert_eq!(
        sgr_report_after(b"\x1b[38:5:200:1m"),
        "\x1bP1$r0;1;38:5:200m\x1b\\"
    );
    assert_eq!(
        sgr_report_after(b"\x1b[38:2:1:2:3m"),
        "\x1bP1$r0;38:2::1:2:3m\x1b\\"
    );
    assert_eq!(
        sgr_report_after(b"\x1b[38:2::1:2:3m"),
        "\x1bP1$r0;38:2::1:2:3m\x1b\\"
    );
    assert_eq!(sgr_report_after(b"\x1b[38:2:1m"), "\x1bP1$r0m\x1b\\");
}

#[test]
fn splitting_a_wide_char_clears_its_other_half_with_the_background() {
    let mut terminal = Terminal::new(6, 2, 0).unwrap();
    terminal.write("\x1b[42m😀😀\x1b[DX".as_bytes());
    let mut render_state = RenderState::new().unwrap();
    render_state.update(&terminal).unwrap();
    let mut row_iterator = RowIterator::new().unwrap();
    let mut rows = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    let mut row_cells = RowCells::new().unwrap();
    assert!(rows.next());
    let mut cells = rows.populate_cells(&mut row_cells).unwrap();
    let mut backgrounds = Vec::new();
    while cells.next() {
        let bg = cells
            .content_bg_color()
            .unwrap()
            .or(cells.style().unwrap().bg_color);
        backgrounds.push(bg.is_some());
    }
    // The first emoji, the cleared head of the second, X, then the default.
    assert_eq!(backgrounds, vec![true, true, true, true, false, false]);
}

#[test]
fn reflow_keeps_wrapped_widths_pending_wrap_and_the_cursor_row() {
    // Trailing blanks of a wrapped row survive a trip through history.
    let mut terminal = Terminal::new(20, 24, 1000).unwrap();
    terminal.write(b"23456789\tl\x0b\nx\n9\x0b");
    terminal.resize(12, 8, 8, 16).unwrap();
    terminal.resize(40, 4, 8, 16).unwrap();
    let rows = terminal.screen_text_rows().unwrap();
    let first: String = rows[0]
        .cells
        .iter()
        .map(|c| {
            c.graphemes
                .first()
                .copied()
                .and_then(char::from_u32)
                .unwrap_or(' ')
        })
        .collect();
    assert_eq!(first.trim_end(), "23456789        l");

    // The pending wrap survives a resize: the next print starts a new row.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b" xyzworld ");
    terminal.resize(12, 8, 8, 16).unwrap();
    terminal.write(b"orld");
    let rows = active_rows(&terminal);
    assert_eq!(rows[0].0, " xyzworld");
    assert_eq!(rows[1].0, "orld");

    // The cursor's row reflowed into history leaves it at the top-left.
    let mut terminal = Terminal::new(80, 3, 1000).unwrap();
    terminal.write(b"\x1b[1;80HE\x1b[H\t");
    terminal.resize(20, 3, 8, 16).unwrap();
    let c = render_cursor(&terminal).viewport.unwrap();
    assert_eq!((c.x, c.y), (0, 0));
}

#[test]
fn growing_rows_with_the_cursor_on_the_last_row_reveals_history() {
    let mut terminal = Terminal::new(20, 3, 1000).unwrap();
    terminal.write(b"fghijklmnopqrstuvwxyz\x0c\n\n");
    terminal.resize(8, 8, 8, 16).unwrap();
    assert_eq!(terminal.screen_text_rows().unwrap().len(), 10);
    let c = render_cursor(&terminal).viewport.unwrap();
    assert_eq!(c.y, 3);
}

#[test]
fn row_only_resize_keeps_soft_wrap_flags() {
    let mut terminal = Terminal::new(80, 24, 1000).unwrap();
    terminal.write("helloxyz😀─│┼".as_bytes());
    terminal.resize(8, 20, 8, 16).unwrap();
    terminal.resize(8, 8, 8, 16).unwrap();
    let rows = active_rows(&terminal);
    assert!(rows[0].1 && rows[1].2);
}

#[test]
fn reverse_wrap_moves_the_cursor_onto_previous_rows() {
    // Without reverse wrap, backspace stops at column 0 and ignores the left margin.
    assert_eq!(cursor_after(10, 4, b"\r\nAB\x1b[5D"), (0, 1));
    assert_eq!(
        cursor_after(20, 3, b"\x1b[?69h\x1b[5;10s\x1b[8G\x1b[10D"),
        (0, 0)
    );
    // Mode 45 follows soft wraps only; a pending wrap absorbs one step.
    assert_eq!(
        cursor_after(10, 4, b"\x1b[?45hABCDEFGHIJKL\x08\x08\x08"),
        (9, 0)
    );
    assert_eq!(cursor_after(10, 4, b"\x1b[?45hABCDEFGHIJ\x1b[3D"), (7, 0));
    assert_eq!(cursor_after(10, 4, b"\x1b[?45hAB\r\nCD\x1b[4D"), (0, 1));
    assert_eq!(
        cursor_after(10, 4, b"\x1b[?45hABCDEFGHIJKL\x1b[30D"),
        (0, 0)
    );
    // It needs wraparound.
    assert_eq!(
        cursor_after(10, 4, b"\x1b[?45h\x1b[?7lABCDEFGHIJKL\x1b[5D"),
        (4, 0)
    );
    // Mode 1045 crosses hard line breaks and wraps from the top margin to the bottom.
    assert_eq!(cursor_after(10, 4, b"\x1b[?1045hAB\r\nCD\x1b[4D"), (8, 0));
    assert_eq!(
        cursor_after(10, 4, b"\x1b[?1045h\x1b[2;3r\x1b[2;1H\x1b[3D"),
        (7, 2)
    );
}

#[test]
fn reentering_1049_from_the_alt_screen_drops_the_pending_wrap() {
    assert_eq!(
        cursor_after(10, 3, b"\x1b[?47h0123456789\x1b[?1049hl"),
        (9, 0)
    );
    assert_eq!(cursor_after(10, 3, b"0123456789\x1b[?1049hl"), (1, 1));
}

fn cursor_of(terminal: &Terminal) -> (u16, u16) {
    let c = render_cursor(terminal).viewport.unwrap();
    (c.x, c.y)
}

#[test]
fn reflow_joins_the_row_after_a_blank_continuation_row() {
    // The blank continuation row is dropped without ending the logical line.
    let mut terminal = Terminal::new(33, 3, 0).unwrap();
    terminal.write(b"\t");
    terminal.resize(8, 8, 8, 16).unwrap();
    terminal.write(b"\n");
    terminal.resize(12, 8, 8, 16).unwrap();
    assert_eq!(cursor_of(&terminal), (8, 0));
}

#[test]
fn growing_rows_after_reflow_uses_the_cursor_row_from_before_the_resize() {
    let mut terminal = Terminal::new(10, 3, 1000).unwrap();
    terminal.write(b"\tyzabcdefghijklmnopqrstuvwxyza\r");
    terminal.resize(12, 4, 8, 16).unwrap();
    assert_eq!(cursor_of(&terminal), (6, 2));
    assert_eq!(active_rows(&terminal)[3].0, "a");
}

#[test]
fn reflow_leaves_the_cursor_on_the_spacer_head_of_a_wrapped_wide_char() {
    let mut terminal = Terminal::new(12, 4, 0).unwrap();
    terminal.write("abcdefghijk漢\x1b[2;1H".as_bytes());
    terminal.resize(20, 4, 8, 16).unwrap();
    terminal.resize(12, 4, 8, 16).unwrap();
    assert_eq!(cursor_of(&terminal), (11, 0));
    assert_eq!(row_cells(&terminal, 0)[11].0, CellWide::SpacerHead);
}

#[test]
fn reflow_does_not_add_a_spacer_head_to_a_full_row() {
    let mut terminal = Terminal::new(33, 3, 0).unwrap();
    terminal.write("abcdefgh漢\r".as_bytes());
    terminal.resize(8, 3, 8, 16).unwrap();
    assert_eq!(row_cells(&terminal, 0).len(), 8);
    terminal.write("\x1b[8G界".as_bytes());
    terminal.resize(16, 3, 8, 16).unwrap();
    assert_eq!(active_rows(&terminal)[0].0, "abcdefg界");
    assert!(row_cells(&terminal, 0)
        .iter()
        .all(|(w, _)| *w != CellWide::SpacerHead));
}

#[test]
fn replacing_a_wide_char_in_column_one_clears_the_spacer_head_above() {
    let mut terminal = Terminal::new(12, 3, 0).unwrap();
    terminal.write("\r\na漢\x1b[1;12H#\u{fe0f}".as_bytes());
    assert_eq!(row_cells(&terminal, 0)[11].0, CellWide::Narrow);
    assert_eq!(row_cells(&terminal, 1)[0].0, CellWide::Wide);
}

#[test]
fn leaving_1047_from_the_alt_screen_drops_the_pending_wrap() {
    assert_eq!(
        cursor_after(10, 3, b"\x1b[?47h0123456789\x1b[?1047lb"),
        (9, 0)
    );
}

/// Whether each cell of the first row has a background color.
fn first_row_backgrounds(terminal: &Terminal) -> Vec<bool> {
    let mut render_state = RenderState::new().unwrap();
    render_state.update(terminal).unwrap();
    let mut row_iterator = RowIterator::new().unwrap();
    let mut rows = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    let mut row_cells = RowCells::new().unwrap();
    assert!(rows.next());
    let mut cells = rows.populate_cells(&mut row_cells).unwrap();
    let mut backgrounds = Vec::new();
    while cells.next() {
        let bg = cells
            .content_bg_color()
            .unwrap()
            .or(cells.style().unwrap().bg_color);
        backgrounds.push(bg.is_some());
    }
    backgrounds
}

#[test]
fn resize_tracks_the_cursors_and_resets_them_when_they_leave_the_screen() {
    // A row shrink that pushes the cursor row into history homes the cursor.
    let mut terminal = Terminal::new(80, 12, 1000).unwrap();
    terminal.write(b"\x1b[5Bo\x1b[1;5HX");
    terminal.resize(80, 3, 8, 16).unwrap();
    assert_eq!(cursor_of(&terminal), (0, 0));
    // The saved cursor reflows; past the content it stays on its row.
    let mut terminal = Terminal::new(20, 3, 1000).unwrap();
    terminal.write(b"0123456789abcdef\x1b7\x1b[H");
    terminal.resize(10, 3, 8, 16).unwrap();
    terminal.write(b"\x1b8");
    assert_eq!(cursor_of(&terminal), (9, 0));
}

#[test]
fn ed_22_on_the_alt_screen_scrolls_the_cursor_row_away() {
    assert_eq!(cursor_after(20, 3, b"\x1b[?1049ha\x1b[22Jb"), (1, 0));
}

#[test]
fn moving_or_unwrapping_a_row_drops_its_spacer_head() {
    // SD moves the row; ECH and DCH end its soft wrap.
    for edit in ["\x1b[T", "\x1b[H\x1b[X", "\x1b[H\x1b[P"] {
        let mut terminal = Terminal::new(10, 4, 0).unwrap();
        terminal.write(format!("abcdefghi👽{edit}").as_bytes());
        let row = if edit == "\x1b[T" { 1 } else { 0 };
        assert!(
            row_cells(&terminal, row)
                .iter()
                .all(|(w, _)| *w != CellWide::SpacerHead),
            "{edit:?}"
        );
    }
}

#[test]
fn widths_follow_ghostty_tables() {
    // Line/paragraph separators are zero width, the two- and three-em dashes
    // wide, prepended concatenation marks narrow.
    assert_eq!(cursor_after(10, 2, "a\u{2028}b".as_bytes()), (2, 0));
    assert_eq!(cursor_after(10, 2, "a\u{2E3A}b".as_bytes()), (4, 0));
    assert_eq!(cursor_after(10, 2, "a\u{0605}b".as_bytes()), (3, 0));
    // C1 controls that arrive UTF-8 encoded are ignored.
    assert_eq!(cursor_after(10, 2, "a\u{85}b".as_bytes()), (2, 0));
}

#[test]
fn growing_columns_without_reflow_drops_soft_wraps() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write("abcdefghi漢\x1b[?7l".as_bytes());
    terminal.resize(20, 3, 8, 16).unwrap();
    let rows = active_rows(&terminal);
    assert!(!rows[0].1 && !rows[1].2);
    assert_eq!(row_cells(&terminal, 0)[9].0, CellWide::Narrow);
}

#[test]
fn insert_lines_outside_the_left_right_margins_is_ignored() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write("\x1b[?69h#\u{fe0f}\x1b[2s\x1b[L".as_bytes());
    assert_eq!(row_cells(&terminal, 0)[0].0, CellWide::Wide);
    assert_eq!(row_cells(&terminal, 0)[1].0, CellWide::SpacerTail);
}

#[test]
fn edits_and_alt_screen_clears_use_the_background_color() {
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    terminal.write("漢\r\x1b[42m\x1b[P".as_bytes());
    assert!(first_row_backgrounds(&terminal)[0]);
    let mut terminal = Terminal::new(20, 3, 0).unwrap();
    terminal.write(b"\x1b[?47h\x1b[42m\x1b[?1049h");
    assert!(first_row_backgrounds(&terminal)[0]);
}

#[test]
fn each_screen_keeps_its_cursor_shape_across_1049() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"\x1b[?47h\x1b[5 q\x1b[?1049l");
    assert_eq!(
        render_cursor(&terminal).visual_style,
        CursorVisualStyle::Block
    );
}

fn scrollback_after(cols: u16, rows: u16, input: &[u8]) -> usize {
    let mut terminal = Terminal::new(cols, rows, 1000).unwrap();
    terminal.write(input);
    terminal.scrollback_rows().unwrap()
}

#[test]
fn rows_after_a_prompt_are_continuations_for_the_ed_2_heuristic() {
    // The new line at a prompt is a continuation, so ED 2 scrolls.
    assert_eq!(
        scrollback_after(10, 2, b"\x1b]133;A\x07$\r\nmore\x1b[H\x1b[2J"),
        2
    );
    // B starts input without marking the row.
    assert_eq!(
        scrollback_after(10, 3, b"\x1b[3;1H\x1b]133;B\x07x\x1b[2J"),
        0
    );
    // Input that ends at the end of the line turns into output.
    assert_eq!(
        scrollback_after(10, 3, b"\x1b]133;A\x07$\x1b]133;I\x07ls\r\n\r\n\r\n\x1b[2J"),
        1
    );
    // Rows filled with a background color count as content.
    assert_eq!(
        scrollback_after(10, 3, b"\x1b]133;A\x07\x1b[42m\x1b[3H\n\x1b[2J"),
        4
    );
}

#[test]
fn malformed_osc_133_is_ignored() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"ab\x1b]133;AX\x07c");
    assert_eq!(active_rows(&terminal)[0].0.trim_end(), "abc");
}

#[test]
fn resize_clears_the_prompt_only_when_the_shell_redraws_it() {
    let rows = |input: &[u8]| {
        let mut terminal = Terminal::new(20, 3, 1000).unwrap();
        terminal.write(input);
        terminal.resize(30, 3, 8, 16).unwrap();
        active_rows(&terminal)
            .into_iter()
            .map(|r| r.0.trim_end().to_string())
            .collect::<Vec<_>>()
    };
    // Embedders start without redraw, like Ghostty's C API.
    assert_eq!(rows(b"\x1b]133;A\x07abc\r\n>d")[..2], ["abc", ">d"]);
    assert_eq!(rows(b"\x1b]133;A;redraw=1\x07abc\r\n>d")[..2], ["", ""]);
    assert_eq!(
        rows(b"\x1b]133;A;redraw=last\x07abc\r\n>d")[..2],
        ["abc", ""]
    );
    // A full reset restores Ghostty's default of redrawing.
    assert_eq!(rows(b"\x1bc\x1b]133;A\x07abc\r\n>d")[..2], ["", ""]);
    // Output is left alone.
    assert_eq!(
        rows(b"\x1b]133;A;redraw=1\x07$\x1b]133;C\x07\r\nout")[..2],
        ["$", "out"]
    );
}

#[test]
fn non_reflow_shrink_only_clears_the_cut_off_cells() {
    // A wide char in the new last column keeps its width.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write("\x1b[?1049habcdefg漢".as_bytes());
    terminal.resize(8, 3, 8, 16).unwrap();
    assert_eq!(row_cells(&terminal, 0)[7].0, CellWide::Wide);
    // Columns shrink before rows, so a row whose content was cut off is
    // trimmed instead of pushing the cursor row out.
    let mut terminal = Terminal::new(10, 6, 0).unwrap();
    terminal.write(b"\x1b[?1049h\x1b[6;9Hx\x1b[Ho");
    terminal.resize(5, 2, 8, 16).unwrap();
    assert_eq!(active_rows(&terminal)[0].0.trim_end(), "o");
}

#[test]
fn the_alt_screen_is_sized_when_first_entered() {
    // Created at 10 columns, growing to 15 rebuilds its rows.
    let mut terminal = Terminal::new(20, 3, 0).unwrap();
    terminal.resize(10, 3, 8, 16).unwrap();
    terminal.write(b"\x1b[?1049habcdefghijk");
    terminal.resize(15, 3, 8, 16).unwrap();
    assert!(!active_rows(&terminal)[0].1);
}

#[test]
fn prompt_redraw_starts_at_the_cursor_row_without_a_prompt_above() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write("\x1bc0123456789\x1b]133;B\x07#\u{fe0f}\u{20e3}".as_bytes());
    terminal.resize(12, 3, 8, 16).unwrap();
    assert!(active_rows(&terminal)[0].0.starts_with("0123456789"));
}

#[test]
fn reflow_trims_styled_empty_cells_but_keeps_spacer_tails_and_heads() {
    // A faint spacer head narrowed by SD is empty, so the row stays short.
    let mut terminal = Terminal::new(20, 24, 1000).unwrap();
    terminal.write("\x1b[2m\x1b[26C🇷\x1b[T".as_bytes());
    terminal.resize(8, 4, 8, 16).unwrap();
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
    assert_eq!(cursor_of(&terminal), (2, 1));
    // So is a narrowed head with a background-only pen (not a BCE fill).
    let mut terminal = Terminal::new(10, 24, 1000).unwrap();
    terminal.write("\x1b0123456789\x1b[e\x1b[48;5;2m漢字\x1b[f\x1b[2L".as_bytes());
    terminal.resize(8, 8, 8, 16).unwrap();
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
    // A dropped spacer head reached with a full row still wraps.
    let mut terminal = Terminal::new(33, 3, 1000).unwrap();
    terminal.write("\x1b[;31H漢字\x1b[M\x1b\x0b".as_bytes());
    terminal.resize(8, 20, 8, 16).unwrap();
    assert_eq!(cursor_of(&terminal), (0, 5));
    // The spacer tail keeps its own pen.
    let mut terminal = Terminal::new(80, 3, 1000).unwrap();
    terminal.write("9\x1b[42m\u{fe0f}".as_bytes());
    terminal.resize(12, 8, 8, 16).unwrap();
    assert_eq!(first_row_backgrounds(&terminal)[..3], [false, true, false]);
}

#[test]
fn reflow_clamps_saved_cursors_against_the_previous_rows_end() {
    // Ghostty clamps before starting the new row, using the column where
    // the previous row ended.
    let mut terminal = Terminal::new(80, 5, 1000).unwrap();
    terminal.write(b"xyz\r\nabcdefghijk\x1b7");
    terminal.resize(12, 5, 8, 16).unwrap();
    terminal.write(b"\x1b8");
    assert_eq!(cursor_of(&terminal), (8, 1));
    // The first row always counts as written (the viewport pin).
    let mut terminal = Terminal::new(80, 5, 1000).unwrap();
    terminal.write(b"\x1b[4;1Habcdefghijk\x1b7");
    terminal.resize(12, 5, 8, 16).unwrap();
    terminal.write(b"\x1b8");
    assert_eq!(cursor_of(&terminal), (10, 3));
}

#[test]
fn ed_22_scrolls_in_plain_rows() {
    // One row, so the row scrolled in is the one checked.
    let mut terminal = Terminal::new(10, 1, 1000).unwrap();
    terminal.write(b"\x1b[42mx\x1b[22J");
    assert!(first_row_backgrounds(&terminal).iter().all(|bg| !bg));
}

#[test]
fn margin_line_moves_keep_graphemes_and_wrap_flags() {
    let mut terminal = Terminal::new(20, 3, 0).unwrap();
    terminal.write("\x1b[?69h\x1b[8s\x1b[1;9H⚠\u{fe0f}\x1b[T".as_bytes());
    assert_eq!(row_cells(&terminal, 1)[8].1, "⚠\u{fe0f}");
    let mut terminal = Terminal::new(20, 5, 0).unwrap();
    terminal.write(b"\x1b[?69h\x1b[8s\x1b[1;1H01234567890123456789abc\x1b[2;1H\x1b[L");
    let rows = active_rows(&terminal);
    assert!(rows[0].1 && rows[1].2);
}

#[test]
fn absolute_column_and_row_moves_add_the_origin_offset_again() {
    // Ghostty passes the absolute row (or column) of the cursor to
    // setCursorPos, which applies the origin-mode margins once more.
    assert_eq!(
        cursor_after(20, 12, b"\x1b[3r\x1b[?6h\x1b[2;1H\x1b[5G"),
        (4, 5)
    );
    assert_eq!(
        cursor_after(20, 12, b"\x1b[?69h\x1b[3;10s\x1b[?6h\x1b[1;2H\x1b[5d"),
        (5, 4)
    );
}

#[test]
fn scroll_up_without_scrollback_above_the_last_row_deletes_lines() {
    let mut terminal = Terminal::new(33, 5, 0).unwrap();
    terminal.write(b"\x1b[?1049h\x1b[1;30Habcdef\x1b[;3r\x1b[S");
    assert!(!active_rows(&terminal)[0].2);
}

#[test]
fn bce_fills_report_a_content_background_without_styling() {
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    terminal.write(b"\x1b[42mx\x1b[K");
    let mut render_state = RenderState::new().unwrap();
    render_state.update(&terminal).unwrap();
    let mut row_iterator = RowIterator::new().unwrap();
    let mut rows = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    let mut row_cells = RowCells::new().unwrap();
    assert!(rows.next());
    let mut cells = rows.populate_cells(&mut row_cells).unwrap();
    // The printed cell is styled.
    assert!(cells.next());
    let basic = cells.basic_data().unwrap();
    assert!(basic.has_styling && basic.style.bg_color.is_some());
    assert_eq!(cells.content_bg_color().unwrap(), None);
    // The erased cells carry the background as content, like Ghostty.
    assert!(cells.next());
    let basic = cells.basic_data().unwrap();
    assert!(!basic.has_styling && basic.style.bg_color.is_none());
    assert!(cells.content_bg_color().unwrap().is_some());
    assert!(!cells.is_default_blank().unwrap());
}

#[test]
fn ed_22_on_the_alt_screen_keeps_rows_until_a_resize_or_ed_3() {
    // Growing the rows with the cursor on the last row pulls them back.
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.write(b"\x1b[?1049ha\x1b[22Jb\x1b[22J\x1b[5;1H");
    assert_eq!(terminal.scrollback_rows().unwrap(), 2);
    terminal.resize(10, 7, 8, 16).unwrap();
    let rows = active_rows(&terminal);
    assert_eq!(rows[0].0.trim_end(), "a");
    assert_eq!(rows[1].0.trim_end(), "b");
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
    // Otherwise the resize erases them.
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.write(b"\x1b[?1049ha\x1b[22J");
    terminal.resize(10, 6, 8, 16).unwrap();
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
    assert!(active_rows(&terminal).iter().all(|r| r.0.trim().is_empty()));
    // ED 3 erases them too.
    let mut terminal = Terminal::new(10, 5, 0).unwrap();
    terminal.write(b"\x1b[?1049ha\x1b[22J\x1b[3J");
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
}

#[test]
fn ed_22_without_scrollback_keeps_rows_until_a_resize_or_ed_3() {
    // Growing the rows with the cursor on the last row pulls them back.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"a\r\nb\x1b[22J\x1b[3;1H");
    assert_eq!(terminal.scrollback_rows().unwrap(), 2);
    terminal.resize(10, 5, 8, 16).unwrap();
    let rows = active_rows(&terminal);
    assert_eq!(rows[0].0.trim_end(), "a");
    assert_eq!(rows[1].0.trim_end(), "b");
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
    // Otherwise the resize erases them.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"a\r\nb\x1b[22J");
    terminal.resize(10, 5, 8, 16).unwrap();
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
    assert!(active_rows(&terminal).iter().all(|r| r.0.trim().is_empty()));
    // ED 3 erases them too.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"a\r\nb\x1b[22J\x1b[3J");
    assert_eq!(terminal.scrollback_rows().unwrap(), 0);
}

#[test]
fn reflow_keeps_a_blank_continuation_row_at_the_top_of_the_screen() {
    // Without scrollback, SU drops the wrapped row and leaves a blank
    // continuation row on top. Ghostty's viewport pin keeps that row.
    let mut terminal = Terminal::new(80, 24, 0).unwrap();
    terminal.resize(40, 4, 8, 16).unwrap();
    terminal.write(b"\t");
    terminal.resize(8, 3, 8, 16).unwrap();
    terminal.write(b"\x1b[Sab");
    terminal.resize(40, 4, 8, 16).unwrap();
    let rows = active_rows(&terminal);
    assert!(rows[0].0.trim().is_empty());
    assert_eq!(rows[1].0.trim_end(), "ab");
    assert_eq!(terminal.cursor_y().unwrap(), 1);
}

#[test]
fn saved_cursor_in_erased_history_keeps_its_pending_wrap_step() {
    // Erasing history moves the saved cursor to the top-left of the screen;
    // a pending wrap then steps it one column right, like Ghostty.
    let mut terminal = Terminal::new(10, 12, 0).unwrap();
    terminal.write(b"\x1b#8\x1b[Habcdefghij\x1b[s");
    terminal.resize(80, 4, 8, 16).unwrap();
    terminal.write(b"\x1b[u");
    let cursor = render_cursor(&terminal).viewport.unwrap();
    assert_eq!((cursor.x, cursor.y), (1, 0));
}

#[test]
fn tabs_follow_ghostty_margin_limits() {
    // Back-tab stops at the left margin only in origin mode.
    assert_eq!(cursor_x_after("\x1b[?69h\x1b[8s\x1b[1;9H\x1b[Z"), 0);
    assert_eq!(cursor_x_after("\x1b[?69h\x1b[8s\x1b[?6h\x1b[1;2H\x1b[Z"), 7);
    // Tab does not move a cursor that is past the right margin.
    assert_eq!(cursor_x_after("\x1b[?69h\x1b[1;5s\x1b[1;8H\t"), 7);
    assert_eq!(cursor_x_after("\x1b[?69h\x1b[1;5s\x1b[1;8H\x1b[I"), 7);
}

#[test]
fn reflow_writes_a_cell_for_a_blank_prompt_row() {
    // The blank continuation row holding the cursor after the first reflow
    // keeps its prompt mark, so the next reflow writes it and the wrapped
    // input spills onto a new row.
    let mut terminal = Terminal::new(33, 5, 0).unwrap();
    terminal.write(b"\x1b]133;B\x1b\\abcdefghijklmnopqrstuvwxyzabcdefghijklmn");
    terminal.resize(20, 20, 8, 16).unwrap();
    terminal.write(b"\x0b");
    terminal.resize(8, 20, 8, 16).unwrap();
    assert_eq!(terminal.cursor_y().unwrap(), 6);
}

#[test]
fn reflow_clamps_a_pin_past_the_content_from_the_real_column() {
    // The saved cursor sits past the content on the row after a wide char
    // wrapped; its clamp uses where that row starts after the wrap.
    let mut terminal = Terminal::new(10, 3, 4 << 20).unwrap();
    terminal.write("x\x1b[3d\x1b[M?hello\x1b7a漢字".as_bytes());
    terminal.resize(8, 3, 8, 16).unwrap();
    assert_eq!(terminal.scrollback_rows().unwrap(), 1);
    assert_eq!(terminal.cursor_y().unwrap(), 2);
}

#[test]
fn row_shifts_clear_a_tailless_wide_char_in_the_last_column() {
    // A non-reflow shrink leaves a wide char in the new last column; moving
    // the row with IL clears it, like Ghostty.
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write("\x1b[?7labcdefg漢".as_bytes());
    terminal.resize(8, 3, 8, 16).unwrap();
    terminal.write(b"\x1b[L");
    assert_eq!(active_rows(&terminal)[1].0.trim_end(), "abcdefg");
}

#[test]
fn vs16_widening_keeps_a_pending_wrap() {
    // The resize keeps the pending wrap of the full row; widening the last
    // char keeps it too, so the next print wraps.
    let mut terminal = Terminal::new(10, 24, 0).unwrap();
    terminal.write(b"0123456789");
    terminal.resize(20, 20, 8, 16).unwrap();
    terminal.write("\u{fe0f}ü".as_bytes());
    let rows = active_rows(&terminal);
    assert_eq!(rows[1].0.trim_end(), "ü");
    assert_eq!(terminal.cursor_y().unwrap(), 1);
}

/// Basic data of cell (x, y) of the screen.
fn cell_at(terminal: &Terminal, x: usize, y: usize) -> (bool, Option<CellColor>, bool) {
    let mut render_state = RenderState::new().unwrap();
    render_state.update(terminal).unwrap();
    let mut row_iterator = RowIterator::new().unwrap();
    let mut rows = render_state
        .populate_row_iterator(&mut row_iterator)
        .unwrap();
    let mut row_cells = RowCells::new().unwrap();
    for _ in 0..=y {
        assert!(rows.next());
    }
    let mut cells = rows.populate_cells(&mut row_cells).unwrap();
    for _ in 0..=x {
        assert!(cells.next());
    }
    let basic = cells.basic_data().unwrap();
    (
        basic.has_styling,
        cells.content_bg_color().unwrap(),
        basic.style.italic,
    )
}

#[test]
fn reflow_copies_the_first_cell_of_the_first_row() {
    // SU inside a left margin clears the wide char at column 0 but keeps its
    // style; Ghostty's viewport pin copies that cell through the reflow.
    let mut terminal = Terminal::new(33, 3, 0).unwrap();
    terminal.write("\x1b[?69h\x1b[3m\x1b[2s漢\n\x1b[S".as_bytes());
    terminal.resize(40, 3, 8, 16).unwrap();
    let (styled, _, italic) = cell_at(&terminal, 0, 0);
    assert!(styled && italic);
}

#[test]
fn carriage_return_in_origin_mode_goes_to_the_left_margin() {
    // The scroll-clear ED 2 (prompt on the bottom row) moves the cursor to
    // column 0, left of the margin; with origin mode on, CR still returns to
    // the left margin.
    let mut terminal = Terminal::new(20, 3, 4 << 20).unwrap();
    terminal.write(b"\x1b[3;1H\x1b]133;A\x1b\\x\x1b[?69h\x1b[8s\x1b[?6h\x1b[2J\r");
    let cursor = render_cursor(&terminal).viewport.unwrap();
    assert_eq!((cursor.x, cursor.y), (7, 0));
}

#[test]
fn cursor_wide_tail_follows_the_cell_to_its_left() {
    // A non-reflow shrink leaves a tailless wide char; after growing back,
    // a cursor right of it still reports wide_tail like Ghostty.
    let mut terminal = Terminal::new(80, 3, 0).unwrap();
    terminal.write("\x1b[?1049habcdefg漢".as_bytes());
    terminal.resize(8, 4, 8, 16).unwrap();
    terminal.resize(80, 3, 8, 16).unwrap();
    terminal.write(b"\x1b[1;9H");
    let cursor = render_cursor(&terminal).viewport.unwrap();
    assert_eq!(cursor.x, 8);
    assert!(cursor.wide_tail);
}

#[test]
fn wide_wrap_inside_a_right_margin_leaves_a_styled_blank() {
    // The blank left at the margin when a wide char wraps carries the pen's
    // style, not a BCE background.
    for input in [
        "\x1b[?69h\x1b[42m\x1b[;7s\x1b[1;7H🇷",
        "\x1b[?69h\x1b[42m\x1b[;7s\x1b[1;7H⚠\u{fe0f}",
    ] {
        let mut terminal = Terminal::new(20, 3, 0).unwrap();
        terminal.write(input.as_bytes());
        let (styled, content_bg, _) = cell_at(&terminal, 6, 0);
        assert!(styled, "{input:?}");
        assert_eq!(content_bg, None, "{input:?}");
    }
}

fn kitty_terminal(cols: u16, rows: u16) -> Terminal {
    let mut terminal = Terminal::new(cols, rows, 1 << 20).unwrap();
    terminal.enable_kitty_graphics().unwrap();
    terminal.resize(cols, rows, 8, 16).unwrap();
    terminal
}

#[test]
fn apc_strings_end_on_string_terminators_not_bel() {
    let mut terminal = Terminal::new(20, 3, 0).unwrap();
    terminal.write(b"\x1b_Gabc\x07xyz\x1b\\Q");
    let text = terminal.read_text_viewport((0, 0), (19, 0), false).unwrap();
    assert_eq!(text.trim_end(), "Q");
}

#[test]
fn kitty_placement_follows_its_row_as_the_screen_scrolls() {
    let mut terminal = kitty_terminal(10, 4);
    terminal.write(b"\nab\x1b_Ga=T,f=32,s=1,v=1,i=1,c=2,r=1,C=1,q=2;/wAA/w==\x1b\\\n\n\n");
    let placements = terminal.kitty_image_placements().unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(
        (
            placements[0].render.viewport_col,
            placements[0].render.viewport_row
        ),
        (2, 0)
    );
    // One more line moves it into history, out of the viewport.
    terminal.write(b"\n");
    assert!(terminal.kitty_image_placements().unwrap().is_empty());
}

#[test]
fn kitty_erase_display_clears_visible_placements() {
    let mut terminal = kitty_terminal(10, 4);
    terminal.write(b"\x1b_Ga=T,f=32,s=1,v=1,i=1,q=2;/wAA/w==\x1b\\");
    assert_eq!(terminal.kitty_image_placements().unwrap().len(), 1);
    terminal.write(b"\x1b[2J");
    assert!(terminal.kitty_image_placements().unwrap().is_empty());
}

#[test]
fn kitty_region_scroll_moves_and_clips_placements_inside_it() {
    let place = b"\x1b[2;5r\x1b[3;1H\x1b_Ga=T,f=32,s=2,v=2,i=1,c=2,r=2,C=1,q=2;AAECAwQFBgcICQoLDA0ODw==\x1b\\";
    let mut terminal = kitty_terminal(10, 6);
    terminal.write(place);
    terminal.write(b"\x1b[1S");
    let r = terminal.kitty_image_placements().unwrap()[0].render;
    assert_eq!(
        (r.viewport_row, r.grid_rows, r.source_y, r.source_height),
        (1, 2, 0, 2)
    );
    // Scrolling past the region's top margin crops the image's top row.
    let mut terminal = kitty_terminal(10, 6);
    terminal.write(place);
    terminal.write(b"\x1b[2S");
    let r = terminal.kitty_image_placements().unwrap()[0].render;
    assert_eq!(
        (r.viewport_row, r.grid_rows, r.source_y, r.source_height),
        (1, 1, 1, 1)
    );
}

#[test]
fn kitty_placement_anchor_reflows_with_its_text() {
    let mut terminal = kitty_terminal(10, 4);
    terminal.write(b"abcdefghijklmn\x1b_Ga=T,f=32,s=1,v=1,i=1,C=1,q=2;/wAA/w==\x1b\\");
    terminal.resize(20, 4, 8, 16).unwrap();
    let r = terminal.kitty_image_placements().unwrap()[0].render;
    assert_eq!((r.viewport_col, r.viewport_row), (14, 0));
}

fn first_row_after(input: &[u8]) -> String {
    let mut terminal = Terminal::new(10, 2, 0).unwrap();
    terminal.write(input);
    terminal
        .read_text_viewport((0, 0), (9, 0), false)
        .unwrap()
        .trim_end()
        .to_string()
}

#[test]
fn dec_protection_holds_only_against_selective_erase() {
    // DECSCA 1 protects CD; DECSED and DECSEL skip it, ED and EL do not.
    assert_eq!(first_row_after(b"AB\x1b[1\"qCD\x1b[0\"qEF\x1b[?2J"), "  CD");
    assert_eq!(
        first_row_after(b"AB\x1b[1\"qCD\x1b[0\"qEF\x1b[1;1H\x1b[?K"),
        "  CD"
    );
    assert_eq!(first_row_after(b"AB\x1b[1\"qCD\x1b[0\"qEF\x1b[2J"), "");
    // ECH ignores DEC protection.
    assert_eq!(
        first_row_after(b"AB\x1b[1\"qCD\x1b[0\"qEF\x1b[1;1H\x1b[6X"),
        ""
    );
}

#[test]
fn iso_protection_holds_against_every_erase() {
    // SPA/EPA protection is honored by ED, EL and ECH as well.
    assert_eq!(first_row_after(b"AB\x1bVCD\x1bWEF\x1b[2J"), "  CD");
    assert_eq!(first_row_after(b"AB\x1bVCD\x1bWEF\x1b[1;1H\x1b[K"), "  CD");
    assert_eq!(first_row_after(b"AB\x1bVCD\x1bWEF\x1b[1;1H\x1b[6X"), "  CD");
    // A protected wide char is never split by ECH.
    assert_eq!(
        first_row_after("\x1bV界\x1bW\x1b[1;1H\x1b[X".as_bytes()),
        "界"
    );
}

#[test]
fn soft_reset_is_ignored_like_ghostty() {
    // DECSTR keeps the charset and the saved cursor.
    assert_eq!(first_row_after(b"\x1b(0\x1b[!pq"), "\u{2500}");
    assert_eq!(
        cursor_after(10, 3, b"\x1b[2;3H\x1b7\x1b[!p\x1b[H\x1b8"),
        (2, 1)
    );
}

fn reply_strings(input: &[u8]) -> Vec<String> {
    replies_for(input)
        .into_iter()
        .map(|r| String::from_utf8(r).unwrap())
        .collect()
}

fn palette_3_after(spec: &str) -> Vec<String> {
    reply_strings(format!("\x1b]4;3;{spec}\x1b\\\x1b]4;3;?\x1b\\").as_bytes())
}

#[test]
fn osc_colors_accept_x11_names_and_ghostty_spec_forms() {
    let red = vec!["\x1b]4;3;rgb:ffff/0000/0000\x1b\\".to_string()];
    for spec in [
        "red",
        "RED",
        " red\t",
        "#f00",
        "#fff000000",
        "f00",
        "rgb:f/0/0",
        "rgbi:1/0/-0",
    ] {
        assert_eq!(palette_3_after(spec), red, "{spec:?}");
    }
    assert_eq!(
        palette_3_after("light goldenrod yellow"),
        vec!["\x1b]4;3;rgb:fafa/fafa/d2d2\x1b\\".to_string()]
    );
    // Components are scaled by truncating division, like Ghostty.
    assert_eq!(
        palette_3_after("rgb:800/0/0"),
        vec!["\x1b]4;3;rgb:7f7f/0000/0000\x1b\\".to_string()]
    );
    // Unknown names and malformed specs leave the color alone.
    let default = palette_3_after("nosuch");
    for spec in ["rgb:+1/0/0", "rgbi:1.5/0/0", "#ffff", "rgb:1/2/3/4"] {
        assert_eq!(palette_3_after(spec), default, "{spec:?}");
    }
}

#[test]
fn osc_color_lists_skip_empty_fields_and_stop_at_bad_specs() {
    // Empty fields are skipped; a bad spec ends the list.
    assert_eq!(
        reply_strings(b"\x1b]4;;3;red;;4;nope;5;blue\x1b\\\x1b]4;3;?;5;?\x1b\\")[0],
        "\x1b]4;3;rgb:ffff/0000/0000\x1b\\\x1b]4;5;rgb:b2b2/9494/bbbb\x1b\\"
    );
    // A reset with arguments is ignored, and OSC 104 without a valid index
    // resets the whole palette.
    assert_eq!(
        reply_strings(b"\x1b]11;red\x1b\\\x1b]111;5\x1b\\\x1b]11;?\x1b\\"),
        vec!["\x1b]11;rgb:ffff/0000/0000\x1b\\".to_string()]
    );
    assert_eq!(
        reply_strings(b"\x1b]4;3;red\x1b\\\x1b]104;x\x1b\\\x1b]4;3;?\x1b\\"),
        reply_strings(b"\x1b]4;3;?\x1b\\")
    );
    // OSC numbers are plain decimals.
    assert!(reply_strings(b"\x1b]04;3;?\x1b\\").is_empty());
}

#[test]
fn full_reset_keeps_palette_and_dynamic_colors() {
    assert_eq!(
        reply_strings(b"\x1b]4;3;red\x1b\\\x1b]11;blue\x1b\\\x1bc\x1b]4;3;?\x1b\\\x1b]11;?\x1b\\"),
        vec![
            "\x1b]4;3;rgb:ffff/0000/0000\x1b\\".to_string(),
            "\x1b]11;rgb:0000/0000/ffff\x1b\\".to_string(),
        ]
    );
}

#[test]
fn deccolm_resizes_only_when_mode_40_allows_it() {
    let mut terminal = Terminal::new(10, 3, 0).unwrap();
    terminal.write(b"AB\x1b[?3h");
    assert_eq!(terminal.cols().unwrap(), 10);
    assert_eq!(first_row_after(b"AB\x1b[?3h"), "AB");
    terminal.write(b"\x1b[?40h\x1b[?3h");
    assert_eq!(terminal.cols().unwrap(), 132);
    assert!(terminal
        .read_text_viewport((0, 0), (131, 0), false)
        .unwrap()
        .trim()
        .is_empty());
    terminal.write(b"\x1b[?3l");
    assert_eq!(terminal.cols().unwrap(), 80);
    assert_eq!(
        reply_strings(b"\x1b[?3h\x1b[?3$p"),
        vec!["\x1b[?3;2$y".to_string()]
    );
}

#[test]
fn visibility_reports_answer_mode_2033_and_dsr_998() {
    let report = "\x1b[?999;1n".to_string();
    assert_eq!(reply_strings(b"\x1b[?2033h"), vec![report.clone()]);
    assert_eq!(reply_strings(b"\x1b[?998n"), vec![report.clone()]);
    assert_eq!(reply_strings(b"\x1b[?998;n"), vec![report]);
    assert!(reply_strings(b"\x1b[?2033l\x1b[?998;1n").is_empty());
}

#[test]
fn device_status_reports_follow_ghostty() {
    // No DECXCPR, and a trailing separator adds no parameter.
    assert!(reply_strings(b"\x1b[?6n").is_empty());
    assert_eq!(reply_strings(b"\x1b[6;n"), vec!["\x1b[1;1R".to_string()]);
    assert_eq!(reply_strings(b"\x1b[?;$p"), vec!["\x1b[?0;0$y".to_string()]);
}

#[test]
fn osc_strings_drop_c0_controls() {
    assert_eq!(
        palette_3_after("re\nd\x01"),
        vec!["\x1b]4;3;rgb:ffff/0000/0000\x1b\\".to_string()]
    );
}

/// Mixed scrollback content: styles, hyperlinks, wide chars at the edge,
/// graphemes, protected cells, tabs, soft wraps, blank lines and prompts.
fn varied_output(lines: usize, seed: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..lines as u32 {
        let k = i.wrapping_mul(2654435761).wrapping_add(seed) >> 7;
        let line = match k % 9 {
            0 => format!("\x1b[3{}m{i} plain \x1b[1;4mbold\x1b[0m tail", k % 8),
            1 => format!(
                "\x1b]8;id=x{};https://e.example/{i}\x1b\\link {i}\x1b]8;;\x1b\\ after",
                k % 5
            ),
            2 => format!("wide 漢字🇸🇪 e\u{301} 👨\u{200d}👩\u{200d}👧 👍🏽 ❤\u{fe0f} {i}"),
            3 => format!("{}漢", "x".repeat(19 + (k as usize % 3))),
            4 => String::new(),
            5 => format!("\x1b]133;A\x1b\\$ cmd {i}\x1b]133;B\x1b\\ arg\x1b]133;C\x1b\\"),
            6 => format!("{} wraps {i}", "long ".repeat(9)),
            7 => format!(
                "a\tb\tc \x1b[1\"qprot\x1b[0\"q \x1b[48;5;{}mbg\x1b[49m",
                k % 256
            ),
            _ => format!(
                "\x1b[38;2;{};2;3m{i}\x1b[m \u{0915}\u{094d}\u{0937}",
                k % 256
            ),
        };
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn full_snapshot(t: &mut Terminal) -> String {
    use std::fmt::Write as _;
    let total = t.total_rows().unwrap();
    let cols = t.cols().unwrap();
    let mut s = format!(
        "total={total} history={} {:?}\n",
        t.scrollback_rows().unwrap(),
        t.scrollbar().unwrap()
    );
    let last = (cols - 1, total as u32 - 1);
    let _ = writeln!(s, "{:?}", t.screen_text_rows().unwrap());
    let _ = writeln!(
        s,
        "{}",
        t.read_ansi_screen((0, 0), last, false, false).unwrap()
    );
    let _ = writeln!(
        s,
        "{}",
        t.read_ansi_screen((0, 0), last, false, true).unwrap()
    );
    let _ = writeln!(s, "{}", t.read_text_screen((0, 0), last, false).unwrap());
    let rows = t.rows().unwrap();
    for top in [0, total / 3, total / 2] {
        t.scroll_viewport_row(top);
        let mut rs = RenderState::new().unwrap();
        rs.update(t).unwrap();
        let _ = writeln!(
            s,
            "top={top} {}",
            t.read_ansi_viewport((0, 0), (cols - 1, u32::from(rows) - 1), false)
                .unwrap()
        );
        for y in 0..u32::from(rows) {
            for x in 0..cols {
                if let Some(uri) = t.viewport_hyperlink_uri(x, y).unwrap() {
                    let _ = write!(s, "({x},{y})={uri} ");
                }
            }
        }
    }
    t.scroll_viewport_bottom();
    s
}

#[test]
fn packed_scrollback_reads_like_unpacked_scrollback() {
    let mut packed = Terminal::new(24, 6, 400_000).unwrap();
    let mut plain = Terminal::new(24, 6, 400_000).unwrap();
    plain.t.no_pack = true;
    let step = |data: &[u8], packed: &mut Terminal, plain: &mut Terminal| {
        packed.write(data);
        plain.write(data);
        while packed.compress_incremental().unwrap() == TerminalCompressionResult::Pending {}
        while plain.compress_incremental().unwrap() == TerminalCompressionResult::Pending {}
        assert_eq!(plain.t.packed_rows(), 0);
        assert_eq!(packed.t.hist_bytes, plain.t.hist_bytes);
        assert_eq!(full_snapshot(packed), full_snapshot(plain));
    };
    step(&varied_output(1500, 1), &mut packed, &mut plain);
    assert!(packed.t.packed_rows() > 1000, "{}", packed.t.packed_rows());
    // Eviction at the byte budget drops packed rows from the front.
    step(&varied_output(3000, 2), &mut packed, &mut plain);
    assert!(packed.t.packed_rows() > 1000);
    // A resize unpacks and reflows; compaction packs again.
    packed.resize(17, 5, 8, 16).unwrap();
    plain.resize(17, 5, 8, 16).unwrap();
    step(&varied_output(700, 3), &mut packed, &mut plain);
    packed.resize(31, 7, 8, 16).unwrap();
    plain.resize(31, 7, 8, 16).unwrap();
    step(b"\x1b]133;A\x1b\\prompt", &mut packed, &mut plain);
    // ED 3 drops everything.
    step(b"\x1b[3J", &mut packed, &mut plain);
    assert_eq!(packed.t.packed_rows(), 0);
}

#[test]
#[ignore = "benchmark"]
fn bench_packed_scrollback_memory() {
    use std::fmt::Write as _;
    // A build log, then mixed TUI-ish output, into a 10 MB budget.
    let mut log = Vec::new();
    for i in 0..60_000u32 {
        log.extend_from_slice(
            format!(
                "\x1b[32m[{:>5}]\x1b[0m Compiling crate-{} v0.{}.{} (/home/user/src/project/crates/c{})\r\n",
                i,
                i % 97,
                i % 13,
                i % 7,
                i % 31
            )
            .as_bytes(),
        );
    }
    for (name, data) in [("build log", log), ("mixed", varied_output(60_000, 9))] {
        for no_pack in [true, false] {
            let (t, bytes) = crate::test_allocations::net_bytes(|| {
                let mut t = Terminal::new(120, 40, 10_000_000).unwrap();
                t.t.no_pack = no_pack;
                t.write(&data);
                while t.compress_incremental().unwrap() == TerminalCompressionResult::Pending {}
                t
            });
            let rows = t.scrollback_rows().unwrap();
            let hist_bytes = t.t.hist_bytes;
            let mut timing = String::new();
            let total = t.total_rows().unwrap() as u32;
            let mut best = std::time::Duration::MAX;
            let mut kib = 0;
            for _ in 0..5 {
                let start = std::time::Instant::now();
                let text = t
                    .read_ansi_screen((0, 0), (119, total - 1), false, false)
                    .unwrap();
                best = best.min(start.elapsed());
                kib = text.len() / 1024;
            }
            let _ = write!(timing, "; full ansi read {best:?} ({kib} KiB)");
            let mut t = t;
            let start = std::time::Instant::now();
            t.resize(100, 40, 8, 16).unwrap();
            let first = start.elapsed();
            let start = std::time::Instant::now();
            t.resize(120, 40, 8, 16).unwrap();
            let _ = write!(timing, "; resize {first:?} then {:?}", start.elapsed());
            eprintln!(
                "{name:9} {}: {rows} history rows, {} accounted bytes, heap {:.2} MiB ({:.0} B/row){timing}",
                if no_pack { "trimmed" } else { "packed " },
                hist_bytes,
                bytes as f64 / 1048576.0,
                bytes as f64 / rows as f64
            );
        }
    }
}

fn screen_row_text(terminal: &Terminal, y: usize) -> String {
    let rows = terminal.screen_text_rows_range(y, y + 1).unwrap();
    let text: String = rows
        .iter()
        .flat_map(|row| &row.cells)
        .flat_map(|cell| &cell.graphemes)
        .filter_map(|&cp| char::from_u32(cp))
        .collect();
    text.trim_end().to_owned()
}

#[test]
fn tracked_row_follows_scrolling_and_history_pruning() {
    let mut terminal = Terminal::new(200, 3, 1).unwrap();
    terminal.write(b"a\r\nb\r\nline-0000");
    assert_eq!(terminal.track_row(2), None);
    let mut prunes = 0;
    for n in 1..3000 {
        let before = terminal.scrollbar().unwrap().total;
        terminal.write(format!("\r\nline-{n:04}").as_bytes());
        if terminal.scrollbar().unwrap().total <= before {
            prunes += 1;
        }
        let row = terminal.track_row(2).expect("tracked row survives");
        assert_eq!(
            screen_row_text(&terminal, row),
            format!("line-{:04}", n - 1)
        );
    }
    assert!(prunes > 0, "history was never pruned");
}

#[test]
fn tracked_row_is_lost_when_its_row_is_pruned() {
    let mut terminal = Terminal::new(200, 3, 1).unwrap();
    terminal.write(b"first\r\n\r\n");
    assert_eq!(terminal.track_row(0), None);
    let start = terminal.scrollbar().unwrap().total;
    let mut n = 0;
    while terminal.scrollbar().unwrap().total >= start + n {
        n += 1;
        assert!(n < 5000, "history was never pruned");
        terminal.write(format!("\r\nline-{n:04}").as_bytes());
    }
    assert_eq!(terminal.track_row(0), None);
}

#[test]
fn tracked_row_follows_reflow() {
    let mut terminal = Terminal::new(10, 4, 1_000_000).unwrap();
    terminal.write(b"aaaaaaaaaaBB\r\nmark");
    assert_eq!(screen_row_text(&terminal, 2), "mark");
    assert_eq!(terminal.track_row(2), None);
    terminal.resize(20, 4, 8, 16).unwrap();
    let row = terminal.track_row(0).expect("tracked row survives reflow");
    assert_eq!(row, 1);
    assert_eq!(screen_row_text(&terminal, row), "mark");
}

#[test]
fn tracked_row_uses_the_scrolled_viewport_and_survives_the_alt_screen() {
    let mut terminal = Terminal::new(20, 3, 1_000_000).unwrap();
    write_numbered_lines(&mut terminal, 50);
    terminal.scroll_viewport_delta(-10);
    let top = first_rendered_row_text(&terminal);
    terminal.track_row(0);
    terminal.scroll_viewport_bottom();
    terminal.write(b"\x1b[?1049h");
    write_numbered_lines(&mut terminal, 20);
    terminal.write(b"\x1b[?1049l");
    write_numbered_lines(&mut terminal, 5);
    let row = terminal.track_row(0).expect("tracked row survives");
    assert_eq!(screen_row_text(&terminal, row), top);
}

#[test]
fn tracked_row_is_erased_with_history_and_lost_on_reset() {
    let mut terminal = Terminal::new(20, 3, 1_000_000).unwrap();
    terminal.write(b"mark");
    terminal.track_row(0);
    write_numbered_lines(&mut terminal, 10);
    terminal.write(b"\x1b[3J");
    assert_eq!(terminal.track_row(0), Some(0));
    terminal.write(b"\x1bc");
    assert_eq!(terminal.track_row(0), None);
}

/// Animation tests ported from Ghostty's graphics_exec.zig. Most start from
/// a 1x1 RGB red image with id 1 ("/wAA" is FF0000); composition converts
/// it to RGBA, so after the first frame command its data is FF0000FF.
mod kitty_animation {
    use super::*;

    struct Kitty {
        terminal: Terminal,
        replies: Arc<Mutex<Vec<u8>>>,
    }

    impl Kitty {
        fn new() -> Kitty {
            Kitty::with_image("a=t,f=24,s=1,v=1,i=1;/wAA")
        }

        fn with_image(upload: &str) -> Kitty {
            let mut terminal = kitty_terminal(5, 5);
            let replies = Arc::new(Mutex::new(Vec::new()));
            let sink = replies.clone();
            terminal
                .set_write_pty_callback(move |bytes| sink.lock().unwrap().extend_from_slice(bytes))
                .unwrap();
            let mut k = Kitty { terminal, replies };
            assert_eq!(k.cmd(upload), "\x1b_Gi=1;OK\x1b\\", "{upload}");
            k
        }

        /// Run one APC command and return its reply ("" for none).
        fn cmd(&mut self, body: &str) -> String {
            self.replies.lock().unwrap().clear();
            self.terminal
                .write(format!("\x1b_G{body}\x1b\\").as_bytes());
            String::from_utf8(self.replies.lock().unwrap().clone()).unwrap()
        }

        fn ok(&mut self, body: &str) {
            let reply = self.cmd(body);
            assert!(reply.ends_with(";OK\x1b\\"), "{body}: {reply:?}");
        }

        fn silent(&mut self, body: &str) {
            assert_eq!(self.cmd(body), "", "{body}");
        }

        fn gfx(&self) -> &crate::kitty::Storage {
            &self.terminal.t.screen().gfx
        }

        fn image(&self) -> &crate::kitty::Image {
            self.gfx().images.get(&1).expect("image 1")
        }

        fn anim(&self) -> &crate::kitty::animation::Animation {
            self.image().animation.as_deref().expect("animation state")
        }

        fn frame(&self, number: u32) -> Vec<u8> {
            self.image().frame_data(number).expect("frame").to_vec()
        }

        /// The displayed pixels and fingerprint renderers receive.
        fn shown(&self) -> (Vec<u8>, u64) {
            let placements = self.terminal.kitty_image_placements().unwrap();
            let p = placements.first().expect("a visible placement");
            (p.data.clone(), p.data_fingerprint)
        }
    }

    #[test]
    fn new_frame_with_default_gap_responds_with_frame_number() {
        let mut k = Kitty::new();
        // A 1x1 RGB blue frame ("AAD/" is 0000FF).
        assert_eq!(k.cmd("a=f,i=1,f=24,s=1,v=1;AAD/"), "\x1b_Gi=1,r=2;OK\x1b\\");
        assert_eq!(k.image().format, crate::kitty::command::Format::Rgba);
        assert_eq!(k.frame(1), [255, 0, 0, 255]);
        assert_eq!(k.anim().frame_count(), 2);
        assert_eq!(k.anim().root_gap_ms, 0);
        assert_eq!(k.anim().frames[0].gap_ms, 40);
        assert_eq!(k.frame(2), [0, 0, 255, 255]);
        // The root frame is still the one shown.
        assert!(k.image().shown_frame().is_none());
        // Frame bytes count against the storage total.
        assert_eq!(k.gfx().total_bytes, 8);
    }

    #[test]
    fn frame_gap_normalization_on_create() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1,z=100;AAD/");
        k.ok("a=f,i=1,f=24,s=1,v=1,z=-5;AAD/");
        assert_eq!(k.anim().frames[0].gap_ms, 100);
        assert_eq!(k.anim().frames[1].gap_ms, 0);
    }

    #[test]
    fn background_fill_and_offset_composition() {
        let mut k = Kitty::with_image("a=t,f=24,s=2,v=1,i=1;////////");
        // 1x1 white at x=1 over opaque red (Y is 0xRRGGBBAA).
        k.ok("a=f,i=1,f=24,s=1,v=1,x=1,Y=4278190335;////");
        assert_eq!(k.frame(2), [255, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn create_from_base_frame_with_overwrite() {
        let mut k = Kitty::new();
        // Semi-transparent blue replaces the canvas pixel, alpha included.
        k.ok("a=f,i=1,f=32,s=1,v=1,c=1,X=1;AAD/gA==");
        assert_eq!(k.frame(2), [0, 0, 255, 128]);
    }

    #[test]
    fn alpha_blend_composes_over_base_frame() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=32,s=1,v=1,c=1;AAD//w==");
        k.ok("a=f,i=1,f=32,s=1,v=1,c=1;AAD/AA==");
        assert_eq!(k.frame(2), [0, 0, 255, 255]);
        assert_eq!(k.frame(3), [255, 0, 0, 255]);
    }

    #[test]
    fn edit_root_frame_bumps_generation() {
        let mut k = Kitty::new();
        let gen1 = k.image().generation;
        assert_eq!(
            k.cmd("a=f,i=1,f=24,s=1,v=1,r=1;AAD/"),
            "\x1b_Gi=1,r=1;OK\x1b\\"
        );
        assert_eq!(k.frame(1), [0, 0, 255, 255]);
        assert!(k.image().generation > gen1);
    }

    #[test]
    fn edit_frame_gap_without_data_change() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1,z=77;AAD/");
        // z omitted on an edit keeps the gap (no 40 ms default).
        k.ok("a=f,i=1,f=24,s=1,v=1,r=2;/wAA");
        assert_eq!(k.anim().frames[0].gap_ms, 77);
        k.ok("a=f,i=1,f=24,s=1,v=1,r=2,z=-1;/wAA");
        assert_eq!(k.anim().frames[0].gap_ms, 0);
    }

    #[test]
    fn frame_errors() {
        let mut k = Kitty::new();
        for (input, message) in [
            ("a=f,i=9,f=24,s=1,v=1;AAD/", "ENOENT: image not found"),
            (
                "a=f,i=1,f=24,s=2,v=1;////////",
                "EINVAL: frame dimensions exceed image",
            ),
            (
                "a=f,i=1,f=24,s=1,v=1,c=5;AAD/",
                "EINVAL: base frame not found",
            ),
            ("a=f,i=1,f=24,s=1,v=1;AA==", "ENODATA: insufficient data"),
        ] {
            let reply = k.cmd(input);
            assert!(
                reply.ends_with(&format!(";{message}\x1b\\")),
                "{input}: {reply:?}"
            );
        }
        // Without an image id or number the error reply has nothing to address.
        k.silent("a=f,f=24,s=1,v=1;AAD/");
        assert!(k
            .image()
            .animation
            .as_ref()
            .is_none_or(|a| a.frames.is_empty()));
    }

    #[test]
    fn excess_frame_data_is_truncated() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1;AAD/////");
        assert_eq!(k.frame(2), [0, 0, 255, 255]);
    }

    #[test]
    fn chunked_frame_transmission() {
        let mut k = Kitty::with_image("a=t,f=24,s=2,v=1,i=1;////////");
        k.silent("a=f,i=1,f=24,s=2,v=1,z=60,m=1;/wAA");
        assert!(k.gfx().loading.is_some());
        assert_eq!(k.cmd("a=f,m=0;AAD/"), "\x1b_Gi=1,r=2;OK\x1b\\");
        assert!(k.gfx().loading.is_none());
        assert_eq!(k.anim().frames[0].gap_ms, 60);
        assert_eq!(k.frame(2), [255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn chunked_frame_continuation_without_a_f() {
        let mut k = Kitty::with_image("a=t,f=24,s=2,v=1,i=1;////////");
        k.silent("a=f,i=1,f=24,s=2,v=1,m=1;/wAA");
        // A bare continuation still finishes the frame, not a new image.
        assert_eq!(k.cmd("m=0;AAD/"), "\x1b_Gi=1,r=2;OK\x1b\\");
        assert_eq!(k.anim().frames.len(), 1);
        assert_eq!(k.gfx().images.len(), 1);
    }

    #[test]
    fn control_command_sets_gap_current_state_and_loops() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1;AAD/");
        let gen1 = k.image().generation;
        k.silent("a=a,i=1,r=1,z=50,c=2,s=3,v=3");
        let anim = k.anim();
        assert_eq!(anim.root_gap_ms, 50);
        assert_eq!(anim.current_index, 1);
        assert_eq!(anim.state, crate::kitty::animation::State::Running);
        assert_eq!(anim.max_loops, 2);
        assert!(k.image().generation > gen1);
        assert_eq!(k.image().shown_frame(), Some([0, 0, 255, 255].as_slice()));
    }

    #[test]
    fn control_command_ignores_invalid_values() {
        let mut k = Kitty::new();
        k.silent("a=a,i=1,r=9,z=50,c=9,s=7");
        let anim = k.anim();
        assert_eq!(anim.root_gap_ms, 0);
        assert_eq!(anim.current_index, 0);
        assert_eq!(anim.state, crate::kitty::animation::State::Stopped);
    }

    #[test]
    fn control_command_missing_image_responds_enoent() {
        let mut k = Kitty::new();
        assert_eq!(
            k.cmd("a=a,i=9,s=3"),
            "\x1b_Gi=9;ENOENT: image not found\x1b\\"
        );
    }

    #[test]
    fn control_negative_gap_makes_frame_gapless() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1,z=30;AAD/");
        k.silent("a=a,i=1,r=2,z=-1");
        assert_eq!(k.anim().frames[0].gap_ms, 0);
    }

    #[test]
    fn compose_frames() {
        // Red then blue ("/wAAAAD/" is FF0000 0000FF).
        let mut k = Kitty::with_image("a=t,f=24,s=2,v=1,i=1;/wAAAAD/");
        k.ok("a=f,i=1,f=24,s=1,v=1;////");
        // r is the source frame, c the destination, X/Y source offsets.
        assert_eq!(
            k.cmd("a=c,i=1,r=1,c=2,w=1,h=1,X=1,x=0"),
            "\x1b_Gi=1;OK\x1b\\"
        );
        assert_eq!(k.frame(2), [0, 0, 255, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn compose_current_frame_bumps_generation() {
        let mut k = Kitty::with_image("a=t,f=24,s=2,v=1,i=1;/wAAAAD/");
        let gen1 = k.image().generation;
        // Works without animation state: both frames are the root.
        k.ok("a=c,i=1,r=1,c=1,w=1,h=1,x=1");
        assert!(k.image().generation > gen1);
        assert_eq!(k.frame(1), [255, 0, 0, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn compose_errors() {
        let mut k = Kitty::new();
        for (input, message) in [
            ("a=c,i=9,r=1,c=1", "ENOENT: image not found"),
            ("a=c,i=1,r=2,c=1", "ENOENT: source frame not found"),
            ("a=c,i=1,r=1,c=2", "ENOENT: destination frame not found"),
            (
                "a=c,i=1,r=1,c=1,x=1",
                "EINVAL: destination rectangle out of bounds",
            ),
            (
                "a=c,i=1,r=1,c=1,X=1",
                "EINVAL: source rectangle out of bounds",
            ),
            (
                "a=c,i=1,r=1,c=1",
                "EINVAL: source and destination rectangles overlap",
            ),
        ] {
            let reply = k.cmd(input);
            assert!(
                reply.ends_with(&format!(";{message}\x1b\\")),
                "{input}: {reply:?}"
            );
        }
    }

    #[test]
    fn delete_frame_promotes_root_and_clamps() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1,z=10;AAD/");
        k.ok("a=f,i=1,f=24,s=1,v=1,z=20;////");
        let total = k.gfx().total_bytes;
        // r omitted selects the root: frame 2 becomes the root, gap included.
        k.silent("a=d,d=f,i=1");
        assert_eq!(k.anim().frame_count(), 2);
        assert_eq!(k.anim().root_gap_ms, 10);
        assert_eq!(k.frame(1), [0, 0, 255, 255]);
        assert_eq!(k.gfx().total_bytes, total - 4);
        // Past the end clamps to the last frame.
        k.silent("a=d,d=f,i=1,r=9");
        assert_eq!(k.anim().frame_count(), 1);
        assert_eq!(k.gfx().total_bytes, total - 8);
        // One frame left: d=f does nothing and the image survives.
        k.silent("a=d,d=f,i=1");
        assert!(k.gfx().images.contains_key(&1));
    }

    #[test]
    fn uppercase_frame_delete_removes_non_animated_image() {
        let mut k = Kitty::with_image("a=T,f=24,s=1,v=1,i=1,C=1;/wAA");
        assert_eq!(k.gfx().placements.len(), 1);
        k.silent("a=d,d=F,i=1");
        assert!(k.gfx().images.is_empty());
        assert!(k.gfx().placements.is_empty());
        assert_eq!(k.gfx().total_bytes, 0);
    }

    #[test]
    fn deleting_current_frame_refreshes_display() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1;AAD/");
        k.ok("a=f,i=1,f=24,s=1,v=1;////");
        k.silent("a=a,i=1,c=3");
        assert_eq!(k.anim().current_index, 2);
        let gen1 = k.image().generation;
        k.silent("a=d,d=f,i=1,r=3");
        assert_eq!(k.anim().current_index, 1);
        assert!(k.image().generation > gen1);
        assert_eq!(k.image().shown_frame(), Some([0, 0, 255, 255].as_slice()));
    }

    #[test]
    fn retransmitting_base_image_resets_animation() {
        let mut k = Kitty::new();
        k.ok("a=f,i=1,f=24,s=1,v=1;AAD/");
        assert_eq!(k.gfx().total_bytes, 8);
        k.ok("a=t,f=24,s=1,v=1,i=1;/wAA");
        assert!(k.image().animation.is_none());
        assert_eq!(k.gfx().total_bytes, 3);
    }

    #[test]
    fn frame_load_fails_when_the_image_changes_mid_transmission() {
        let mut k = Kitty::with_image("a=t,f=24,s=2,v=1,i=1;////////");
        k.ok("a=f,i=1,f=24,s=1,v=1;////");
        k.silent("a=f,i=1,f=24,s=2,v=1,m=1;/wAA");
        // Showing another frame stamps a new image generation.
        k.silent("a=a,i=1,c=2");
        assert_eq!(
            k.cmd("a=f,m=0;AAD/"),
            "\x1b_Gi=1;ENOENT: image not found\x1b\\"
        );
        assert_eq!(k.anim().frames.len(), 1);
    }

    #[test]
    fn new_frames_evict_other_images_when_storage_is_full() {
        let mut k = Kitty::new();
        let alt = k.terminal.t.alt as usize;
        k.terminal.t.scr[alt].gfx.set_limit(8);
        k.ok("a=t,f=24,s=1,v=1,i=2;/wAA");
        // Image 1 converts to 4 bytes; its frame needs 4 more, so image 2
        // has to go.
        k.ok("a=f,i=1,f=24,s=1,v=1;AAD/");
        assert!(!k.gfx().images.contains_key(&2));
        assert_eq!(k.gfx().total_bytes, 8);
        // Nothing left to evict: the frame does not fit.
        let reply = k.cmd("a=f,i=1,f=24,s=1,v=1;AAD/");
        assert_eq!(
            reply,
            "\x1b_Gi=1,r=3;ENOSPC: animation frame storage full\x1b\\"
        );
    }

    #[test]
    fn renderers_get_the_client_selected_frame() {
        let mut k = Kitty::with_image("a=T,f=24,s=1,v=1,i=1,C=1;/wAA");
        k.ok("a=f,i=1,f=24,s=1,v=1;AAD/");
        let (root, root_fp) = k.shown();
        assert_eq!(root, [255, 0, 0, 255]);
        k.silent("a=a,i=1,c=2");
        let (frame, frame_fp) = k.shown();
        assert_eq!(frame, [0, 0, 255, 255]);
        assert_ne!(frame_fp, root_fp);
        k.silent("a=a,i=1,c=1");
        assert_eq!(k.shown(), (root, root_fp));
        // Deleting the shown frame 2 falls back to the root.
        k.silent("a=a,i=1,c=2");
        k.silent("a=d,d=f,i=1,r=2");
        assert_eq!(k.shown().1, root_fp);
    }
}
