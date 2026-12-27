//! The MPX wizard above the help text. Only a person at a color terminal sees
//! him. A pipe, a file or another program gets the plain help, byte for byte.
use std::fmt::Write;
use std::io::IsTerminal;

/// For terminals that can show real pictures.
const PICTURE: &[u8] = include_bytes!("../web/wizard.png");
const COLUMNS: usize = 24;

/// For all others. One letter is one pixel and one line of text holds two rows.
// tools/icon.py writes this part.
const DRAWING: [&str; 24] = [
    "..................N.....",
    "......HH..........NN....",
    ".....qHHHh........NnN...",
    "....ddHHHhh.......N.N...",
    ".....dqHHHh.......N.n...",
    ".....HqqHHhh....NNN.....",
    ".....qqHHHHh...NNNn.....",
    "....HqqHHHHhd..NNn......",
    "...BYYBBBbbbb...........",
    "HHHHBBBBBbbbHHHh....N...",
    "...qHHHHHHHHHHh.....NN..",
    "...uWWhhhhhhhd......N...",
    "...uWWWwSSSsWu....NNn...",
    "..uWWwWwSSSsMMu...Nn....",
    "..uWwWMMMSsMMMmu........",
    "...uwMMMMMMKMMu..PEEp...",
    "...uwwMMMmwKKmu..PPPPp..",
    "....uwWmWwWvKKR..rPPPp..",
    ".....uWwWwWvu.PP.rPPPp..",
    ".....uWuWwWu...PPPPPpp..",
    "......uuWwWu.....pppp...",
    ".......uWuu.............",
    ".......uWu..............",
    "........u...............",
];
/// Each letter in full color, and the closest color older terminals have.
const INKS: [(u8, u32, u8); 23] = [
    (b'B', 0xdfe8ff, 189),
    (b'E', 0xff8a3c, 208),
    (b'H', 0x416bf8, 27),
    (b'K', 0x2a3766, 17),
    (b'M', 0xffffff, 231),
    (b'N', 0x416bf8, 27),
    (b'P', 0x5868ab, 61),
    (b'R', 0xc9d6f7, 189),
    (b'S', 0xdc9c73, 173),
    (b'W', 0xf4f0e8, 255),
    (b'Y', 0xffffff, 231),
    (b'b', 0x9fb2dd, 146),
    (b'd', 0x22388f, 18),
    (b'h', 0x2f4fcb, 26),
    (b'm', 0xcdd5f1, 189),
    (b'n', 0x2f4fcb, 26),
    (b'p', 0x3a4883, 60),
    (b'q', 0x86a3ff, 69),
    (b'r', 0x93a4dc, 104),
    (b's', 0xa9614b, 131),
    (b'u', 0x4f5fa8, 61),
    (b'v', 0x98a1cc, 146),
    (b'w', 0xc2c7e0, 189),
];
// End of that part.

#[derive(Debug, PartialEq)]
enum Show {
    Nothing,
    Picture,
    Blocks { full_color: bool },
}

fn choose(person: bool, var: impl Fn(&str) -> Option<String>) -> Show {
    let term = var("TERM").unwrap_or_default();
    if !person || var("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return Show::Nothing;
    }
    // TERM names the terminal that is really connected, over SSH and in tmux
    // too. Asking it directly could swallow keys the person has already typed.
    if term == "xterm-kitty" || term == "xterm-ghostty" {
        return Show::Picture;
    }
    let full_color = matches!(var("COLORTERM").as_deref(), Some("truecolor" | "24bit"));
    if term != "dumb" && !term.is_empty() && (full_color || term.contains("256color")) {
        Show::Blocks { full_color }
    } else {
        Show::Nothing
    }
}

fn base64(data: &[u8]) -> String {
    const CODE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for part in data.chunks(3) {
        let bits = (0..3).fold(0, |n, i| n << 8 | u32::from(*part.get(i).unwrap_or(&0)));
        for i in 0..4 {
            out.push(if i > part.len() {
                '='
            } else {
                CODE[(bits >> (18 - 6 * i) & 63) as usize] as char
            });
        }
    }
    out
}

/// The kitty picture protocol. q=2 keeps the terminal from answering, because
/// an answer would arrive as typed text once this program is gone.
fn picture() -> String {
    let data = base64(PICTURE);
    let mut out = format!("\x1b_Ga=T,f=100,q=2,c={COLUMNS},r={};", COLUMNS / 2);
    let mut rest = data.as_str();
    loop {
        let (part, next) = rest.split_at(rest.len().min(4096));
        let more = u8::from(!next.is_empty());
        // The first piece already carries its own keys.
        if out.ends_with(';') {
            out.insert_str(out.len() - 1, &format!(",m={more}"));
        } else {
            let _ = write!(out, "\x1b_Gm={more};");
        }
        out.push_str(part);
        out.push_str("\x1b\\");
        rest = next;
        if more == 0 {
            return out + "\n";
        }
    }
}

fn blocks(full_color: bool) -> String {
    let color = |row: usize, column: usize, layer: u8| {
        let letter = DRAWING[row].as_bytes()[column];
        let (_, rgb, few) = INKS.iter().find(|ink| ink.0 == letter)?;
        Some(if full_color {
            let [_, r, g, b] = rgb.to_be_bytes();
            format!("{layer}8;2;{r};{g};{b}")
        } else {
            format!("{layer}8;5;{few}")
        })
    };
    let mut out = String::new();
    for row in (0..DRAWING.len()).step_by(2) {
        for column in 0..COLUMNS {
            let _ = match (color(row, column, 3), color(row + 1, column, 3)) {
                (Some(top), Some(_)) => {
                    let under = color(row + 1, column, 4).unwrap_or_default();
                    write!(out, "\x1b[{top};{under}m\u{2580}\x1b[0m")
                }
                (Some(top), None) => write!(out, "\x1b[{top}m\u{2580}\x1b[0m"),
                (None, Some(low)) => write!(out, "\x1b[{low}m\u{2584}\x1b[0m"),
                (None, None) => write!(out, " "),
            };
        }
        out.push('\n');
    }
    out
}

/// What to print before the help: nothing at all unless a person is watching.
pub fn greeting() -> String {
    match choose(std::io::stdout().is_terminal(), |k| std::env::var(k).ok()) {
        Show::Nothing => String::new(),
        Show::Picture => picture() + "\n",
        Show::Blocks { full_color } => blocks(full_color) + "\n",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(person: bool, vars: &[(&str, &str)]) -> Show {
        choose(person, |name| {
            let found = vars.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn only_a_person_at_a_color_terminal_sees_the_wizard() {
        let kitty = [("TERM", "xterm-kitty"), ("COLORTERM", "truecolor")];
        assert_eq!(seen(true, &kitty), Show::Picture);
        assert_eq!(seen(false, &kitty), Show::Nothing);
        for vars in [
            &[("TERM", "dumb"), ("COLORTERM", "truecolor")][..],
            &[("TERM", "xterm-kitty"), ("NO_COLOR", "1")],
            &[("TERM", "vt100")],
            &[("COLORTERM", "truecolor")],
            &[],
        ] {
            assert_eq!(seen(true, vars), Show::Nothing, "{vars:?}");
        }
        let full = [("TERM", "tmux-256color"), ("COLORTERM", "truecolor")];
        assert_eq!(seen(true, &full), Show::Blocks { full_color: true });
        assert_eq!(seen(true, &full[..1]), Show::Blocks { full_color: false });
        assert_eq!(
            seen(true, &[("TERM", "xterm-kitty"), ("NO_COLOR", "")]),
            Show::Picture
        );
    }

    #[test]
    fn pictures_arrive_whole_and_in_small_pieces() {
        for (plain, coded) in [("", ""), ("M", "TQ=="), ("MP", "TVA="), ("MPX", "TVBY")] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
        let text = picture();
        let body = text.strip_suffix("\x1b\\\n").unwrap();
        let pieces: Vec<_> = body.split("\x1b\\").collect();
        assert!(pieces[0].starts_with("\x1b_Ga=T,f=100,q=2,c=24,r=12,m=1;iVBORw0KGgo"));
        let mut data = String::new();
        for (i, piece) in pieces.iter().enumerate() {
            let (keys, part) = piece.split_once(';').unwrap();
            assert!(part.len() <= 4096 && keys.starts_with("\x1b_G"));
            assert_eq!(keys.ends_with("m=0"), i + 1 == pieces.len());
            data.push_str(part);
        }
        assert_eq!(data, base64(PICTURE));
    }

    #[test]
    fn the_drawing_is_complete_and_resets_its_colors() {
        for row in DRAWING {
            assert_eq!(row.len(), COLUMNS);
            for letter in row.bytes().filter(|c| *c != b'.') {
                assert!(INKS.iter().any(|ink| ink.0 == letter));
            }
        }
        for full_color in [true, false] {
            let text = blocks(full_color);
            assert_eq!(text.lines().count(), DRAWING.len() / 2);
            assert_eq!(
                text.matches("\x1b[0m").count() * 2,
                text.matches("\x1b[").count()
            );
            assert_eq!(text.contains(";2;"), full_color);
            for line in text.lines() {
                assert!(line.ends_with(' ') || line.ends_with("\x1b[0m"));
            }
        }
    }
}
