//! Goat banner seeded into the terminal of every new shell tab and split pane.

use std::path::Path;

const GOAT: [&str; 4] = [
    r#"   (_(        "#,
    r#"   /_/'_____/)"#,
    r#"   "  |      |"#,
    r#"      |""""""|"#,
];

/// Columns the banner needs before it is shown at all.
const MIN_COLS: u16 = 16;

const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const GOAT_COLOR: &str = "\x1b[38;5;180m";
const RESET: &str = "\x1b[0m";

/// ANSI text for the banner, or `None` when the pane is too narrow to show it.
pub(super) fn banner_ansi(cols: u16, cwd: &Path) -> Option<String> {
    if cols < MIN_COLS {
        return None;
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let cwd = display_cwd(cwd, home.as_deref());
    let side = [
        String::new(),
        format!(
            "{BOLD}{}{RESET} {DIM}v{}{RESET}",
            crate::BIN_NAME,
            crate::build_info::version()
        ),
        format!("{DIM}{cwd}{RESET}"),
        String::new(),
    ];
    let show_side = usize::from(cols) >= GOAT[0].len() + 2 + crate::BIN_NAME.len();

    let mut out = String::from("\r\n");
    for (art, text) in GOAT.iter().zip(side.iter()) {
        out.push_str(GOAT_COLOR);
        out.push_str(art);
        out.push_str(RESET);
        if show_side && !text.is_empty() {
            out.push_str("  ");
            out.push_str(text);
        }
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    Some(out)
}

fn display_cwd(cwd: &Path, home: Option<&Path>) -> String {
    if let Some(rest) = home.and_then(|home| cwd.strip_prefix(home).ok()) {
        if rest.as_os_str().is_empty() {
            return "~".to_string();
        }
        return format!("~/{}", rest.display());
    }
    cwd.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_panes_skip_the_banner() {
        assert!(banner_ansi(MIN_COLS - 1, Path::new("/")).is_none());
    }

    #[test]
    fn banner_shows_goat_name_and_cwd() {
        let banner = banner_ansi(80, Path::new("/srv/goats")).expect("banner");
        assert!(banner.contains("/_/'_____/)"));
        assert!(banner.contains(crate::BIN_NAME));
        assert!(banner.contains("/srv/goats"));
    }

    #[test]
    fn mid_width_panes_show_only_the_goat() {
        let banner = banner_ansi(MIN_COLS, Path::new("/srv/goats")).expect("banner");
        assert!(banner.contains("/_/'_____/)"));
        assert!(!banner.contains("/srv/goats"));
    }

    #[test]
    fn cwd_under_home_is_abbreviated() {
        let home = Path::new("/home/goat");
        assert_eq!(display_cwd(Path::new("/home/goat"), Some(home)), "~");
        assert_eq!(
            display_cwd(Path::new("/home/goat/herd"), Some(home)),
            "~/herd"
        );
        assert_eq!(display_cwd(Path::new("/srv"), Some(home)), "/srv");
    }
}
