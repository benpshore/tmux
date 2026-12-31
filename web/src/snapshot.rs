//! Keep the plain pane API and add one style hint per line. tmux carries color
//! across line endings. Only send visible text, never OSC targets or controls.
use serde_json::{Value, json};

#[derive(Default)]
struct Style {
    bg: u8,
    fg: u8,
    inverse: bool,
}

impl Style {
    fn apply(&mut self, codes: &str) {
        let mut fields = codes.split(';');
        while let Some(n) = fields.next() {
            match n {
                "" | "0" => *self = Self::default(),
                "7" => self.inverse = true,
                "27" => self.inverse = false,
                "38" | "48" => {
                    let color = match fields.next() {
                        Some("2") => match (fields.next(), fields.next(), fields.next()) {
                            (Some("43"), Some("47"), Some("54"))
                            | (Some("243"), Some("240"), Some("232")) => b'u',
                            (Some("123"), Some("127"), Some("135"))
                            | (Some("91"), Some("100"), Some("114")) => b'd',
                            (Some("155"), Some("163"), Some("178"))
                            | (Some("75"), Some("85"), Some("99")) => b't',
                            _ => 0,
                        },
                        Some("5") => match fields.next() {
                            Some("59" | "231") => b'u',
                            Some("103" | "102") => b'd',
                            Some("145" | "66" | "222" | "172" | "188" | "60") => b't',
                            _ => 0,
                        },
                        _ => 0,
                    };
                    if n == "48" {
                        self.bg = if color == b'u' { b'u' } else { b't' };
                    } else {
                        self.fg = color;
                    }
                }
                "49" => self.bg = 0,
                "39" => self.fg = 0,
                _ => {}
            }
        }
    }

    fn kind(&self) -> char {
        match (self.inverse, self.bg, self.fg) {
            (true, _, _) => 'i',
            (_, b't', _) | (_, _, b't') => 't',
            (_, b'u', _) => 'u',
            (_, _, b'd') => 'd',
            _ => ' ',
        }
    }
}

pub fn frame(raw: &str) -> Value {
    let mut style = Style::default();
    let mut text = String::with_capacity(raw.len());
    let mut kinds = String::new();
    for row in raw.split_inclusive('\n') {
        let start = text.len();
        let mut kind = None;
        let mut rest = row;
        while !rest.is_empty() {
            if let Some(csi) = rest.strip_prefix("\x1b[") {
                let Some(end) = csi.find(|ch| ('@'..='~').contains(&ch)) else {
                    break;
                };
                if csi.as_bytes()[end] == b'm' {
                    style.apply(&csi[..end]);
                }
                rest = &csi[end + 1..];
            } else if let Some(osc) = rest.strip_prefix("\x1b]") {
                let Some(end) = osc.find(['\x07', '\x1b']) else {
                    break;
                };
                rest = &osc[end + 1..];
                if osc.as_bytes()[end] == 27
                    && let Some(after) = rest.strip_prefix('\\')
                {
                    rest = after;
                }
            } else if let Some(next) = rest.strip_prefix('\x1b') {
                rest = next;
            } else {
                let end = rest.find('\x1b').unwrap_or(rest.len());
                let plain = &rest[..end];
                if kind.is_none() && !plain.trim().is_empty() {
                    kind = Some(style.kind());
                }
                text.push_str(plain);
                rest = &rest[end..];
            }
        }
        // Styled captures can paint a single blank cursor cell. Match
        // plain capture-pane for that row without trimming real output.
        if kind.is_none() && row.contains('\x1b') && &text[start..] == " \n" {
            text.replace_range(start.., "\n");
        }
        kinds.push(kind.unwrap_or_else(|| style.kind()));
    }
    json!({"text": text, "kinds": kinds})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_carries_color_across_rows_without_revealing_link_targets() {
        let raw = "\x1b[48;2;43;47;54m\n\x1b[38;2;243;238;224mhello\nworld\x1b[39m\n\
                   \x1b[49m\x1b]8;;private\x1b\\link\x1b]8;;\x1b\\\n\
                   \x1b[1;7m› choice\x1b[0m\n\x1b[38;5;103mstatus\n";
        assert_eq!(
            frame(raw),
            json!({"text":"\nhello\nworld\nlink\n› choice\nstatus\n","kinds":"uuu id"})
        );
        assert_eq!(frame("one \n\x1b[7m \x1b[0m\n")["text"], "one \n\n");
        assert_eq!(frame("one\n\n")["text"], "one\n\n");
    }
}
