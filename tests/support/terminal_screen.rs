// Test observer: parse output with the terminal engine and read the screen back as text.
use ghostty_vt::Terminal;

pub fn text(output: &[u8], cols: u16, rows: u16) -> String {
    let mut terminal = Terminal::new(cols, rows, 64 * 1024 * 1024).expect("terminal");
    terminal.write(output);
    let last = terminal.total_rows().expect("rows").saturating_sub(1) as u32;
    terminal
        .read_text_screen((0, 0), (cols - 1, last), false)
        .expect("screen text")
}

#[test]
fn screen_text_reconstructs_partial_redraws() {
    let output = b"REMOTE_SURVIVED\x1b[1;8HSTILL_SELECTED";
    assert!(!output
        .windows(b"REMOTE_STILL_SELECTED".len())
        .any(|part| part == b"REMOTE_STILL_SELECTED"));
    assert!(text(output, 80, 24).contains("REMOTE_STILL_SELECTED"));
}
