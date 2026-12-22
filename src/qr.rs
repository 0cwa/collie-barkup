//! Pairing codes drawn in a terminal, by CollieSocket's rules (`src/qrcode.rs`
//! there), so that Collie's codes look and scan alike.

use qrcodegen::{QrCode, QrCodeEcc};

/// Black on white, set on every line, so a dark theme cannot invert the code.
/// The 256-colour codes name fixed colours that themes leave alone; the basic
/// pair before them serves terminals without 256 colours.
const COLOURS: &str = "\x1b[30;47;38;5;16;48;5;231m";
const RESET: &str = "\x1b[0m";
/// Assumed when the width cannot be read, as under `compose exec -T`.
const DEFAULT_COLUMNS: usize = 80;
/// The standard quiet zone, then a narrower one scanners still accept.
const BORDERS: [i32; 2] = [4, 2];

pub struct Terminal {
    pub columns: Option<usize>,
    pub rows: Option<usize>,
}

impl Terminal {
    /// The size of the terminal that standard error goes to. `COLUMNS` and
    /// `LINES` override it.
    pub fn stderr() -> Self {
        let (columns, rows) = window_size();
        let from_env = |name| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse().ok())
                .filter(|&size| size > 0)
        };
        Self {
            columns: from_env("COLUMNS").or(columns),
            rows: from_env("LINES").or(rows),
        }
    }
}

#[cfg(unix)]
fn window_size() -> (Option<usize>, Option<usize>) {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ only writes a `winsize` through the pointer, which is
    // valid for the whole call. A descriptor that is not a terminal fails.
    if unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut size) } != 0 {
        return (None, None);
    }
    let known = |value: u16| (value > 0).then_some(usize::from(value));
    (known(size.ws_col), known(size.ws_row))
}

#[cfg(not(unix))]
fn window_size() -> (Option<usize>, Option<usize>) {
    (None, None)
}

/// Draw `text` as a QR code that fits the terminal. When it cannot, say so
/// instead of drawing a broken picture; `instead` names what the user can use
/// and is already on screen.
pub fn printable_qr(text: &str, terminal: &Terminal, instead: &str) -> String {
    let Ok(code) = QrCode::encode_text(text, QrCodeEcc::Low) else {
        return format!("This is too long for a QR code. Use {instead} instead.\n");
    };
    let columns = terminal.columns.unwrap_or(DEFAULT_COLUMNS);
    let width = |border: i32| (code.size() + 2 * border) as usize;
    // One row stays free for the cursor under the picture.
    let fits_height = |border: i32| {
        terminal
            .rows
            .is_none_or(|rows| width(border).div_ceil(2) < rows)
    };
    // A narrower border is the last resort.
    let fits = || {
        BORDERS
            .into_iter()
            .filter(|&border| width(border) <= columns)
    };
    let best = fits()
        .find(|&border| fits_height(border))
        .or_else(|| fits().next());
    let Some(border) = best else {
        let have = match terminal.columns {
            Some(columns) => format!("this terminal has {columns}"),
            None => format!(
                "the terminal width is unknown, so {DEFAULT_COLUMNS} is assumed (set COLUMNS if it is wider)"
            ),
        };
        return format!(
            "No QR code: it needs {} columns and {have}. Use {instead} instead, \
             or widen the window or zoom out and run the command again.\n",
            width(BORDERS[1])
        );
    };
    let mut result = draw(&code, border);
    if !fits_height(border) {
        result += &format!(
            "The code is {} rows tall. Zoom out or make the window taller until all of it shows.\n",
            width(border).div_ceil(2)
        );
    }
    result
}

/// Two rows of modules per line, drawn with half blocks.
fn draw(qr: &QrCode, border: i32) -> String {
    let mut result = String::new();
    for y in (-border..qr.size() + border).step_by(2) {
        result.push_str(COLOURS);
        for x in -border..qr.size() + border {
            result.push(match (qr.get_module(x, y), qr.get_module(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        result.push_str(RESET);
        result.push('\n');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(columns: Option<usize>, rows: Option<usize>) -> Terminal {
        Terminal { columns, rows }
    }

    /// The modules a picture shows, one `Vec` per module row.
    fn modules(picture: &str) -> Vec<Vec<bool>> {
        let mut rows = Vec::new();
        for line in picture.lines() {
            let Some(line) = line.strip_prefix(COLOURS) else {
                continue;
            };
            let line = line.strip_suffix(RESET).expect("colours are reset");
            rows.push(line.chars().map(|c| "█▀".contains(c)).collect());
            rows.push(line.chars().map(|c| "█▄".contains(c)).collect());
        }
        rows
    }

    fn assert_draws(picture: &str, text: &str, border: i32) {
        let code = QrCode::encode_text(text, QrCodeEcc::Low).unwrap();
        let shown = modules(picture);
        let side = (code.size() + 2 * border) as usize;
        assert_eq!(shown.len(), side.div_ceil(2) * 2);
        for (y, row) in shown.iter().enumerate() {
            assert_eq!(row.len(), side);
            for (x, &dark) in row.iter().enumerate() {
                assert_eq!(dark, code.get_module(x as i32 - border, y as i32 - border));
            }
        }
    }

    fn side(text: &str) -> usize {
        QrCode::encode_text(text, QrCodeEcc::Low).unwrap().size() as usize
    }

    #[test]
    fn narrows_the_border_only_as_a_last_resort() {
        let text = "x".repeat(200);
        let shown = |columns| printable_qr(&text, &terminal(columns, None), "the text");
        assert_draws(&shown(Some(side(&text) + 8)), &text, 4);
        assert_draws(&shown(Some(side(&text) + 7)), &text, 2);
        assert_draws(&shown(Some(side(&text) + 4)), &text, 2);
        assert!(modules(&shown(Some(side(&text) + 3))).is_empty());
        // An unknown width counts as 80 columns.
        assert_draws(&shown(None), &text, 4);
    }

    #[test]
    fn a_short_window_gets_the_narrow_border_or_is_told_to_zoom_out() {
        let text = "x".repeat(200);
        let tall = (side(&text) + 8).div_ceil(2);
        let picture = printable_qr(&text, &terminal(Some(200), Some(tall)), "it");
        assert_draws(&picture, &text, 2);
        assert!(!picture.contains("Zoom out"));
        let picture = printable_qr(&text, &terminal(Some(200), Some(10)), "it");
        assert_draws(&picture, &text, 4);
        assert!(picture.contains("Zoom out"));
    }

    #[test]
    fn explains_instead_of_drawing_a_broken_picture() {
        let narrow = printable_qr("hello", &terminal(Some(20), None), "the line above");
        assert!(modules(&narrow).is_empty());
        assert!(narrow.contains("needs 25 columns and this terminal has 20"));
        assert!(narrow.contains("the line above"));
        let unknown = printable_qr(&"x".repeat(1000), &terminal(None, None), "it");
        assert!(unknown.contains("set COLUMNS if it is wider"));
        let oversized = printable_qr(&"x".repeat(4000), &terminal(Some(200), None), "it");
        assert!(oversized.starts_with("This is too long for a QR code."));
    }
}
