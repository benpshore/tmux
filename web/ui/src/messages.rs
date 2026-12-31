//! Turn a plain terminal capture and its per-row styling into chat turns.
//! Never reconstruct missing text or include the TUI's editable draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub role: &'static str,
    pub text: String,
}

#[derive(Clone, Copy)]
struct Row<'a> {
    line: &'a str,
    kind: u8,
}

fn rule(row: &Row<'_>) -> bool {
    let line = row.line.trim();
    line.starts_with("──") && line.chars().all(|c| c == '─')
}

fn turn(line: &str) -> Option<(&'static str, &str)> {
    let line = line.strip_prefix(' ').unwrap_or(line);
    if let Some(rest) = line.strip_prefix("› ") {
        Some(("outgoing", rest))
    } else {
        line.strip_prefix("• ").map(|rest| ("incoming", rest))
    }
}

// A selected row can be the only inverse row in a whole menu. Preserve the
// adjacent choices and the selection marker, including in a slash-command menu.
fn mark_menus(rows: &mut [Row<'_>]) {
    for group in rows.split_mut(|r| r.line.is_empty() || rule(r)) {
        let Some(selection) = group.iter().position(|r| r.kind == b'i') else {
            continue;
        };
        let start = group[..selection]
            .iter()
            .rposition(|r| turn(r.line).is_some())
            .map_or(0, |n| n + 1);
        for row in &mut group[start..] {
            if row.kind != b'i' && turn(row.line).is_some() {
                break;
            }
            row.kind = b'i';
        }
    }
}

fn remove_chrome(rows: &mut Vec<Row<'_>>, name: &str) {
    if name == "clw" {
        let top = rows
            .iter()
            .take_while(|r| {
                let s = r.line.trim_start();
                s.is_empty() || s.starts_with("openclaw tui -") || s.starts_with("🦞 OpenClaw")
            })
            .count();
        rows.drain(..top);
    } else {
        // The Codex welcome banner includes the local working directory. The
        // folder disclosure is the only place the chat UI needs to show it.
        if let Some(first) = rows.iter().position(|r| !r.line.is_empty())
            && rows[first].line.trim_start().starts_with(">_ OpenAI Codex")
        {
            let mut end = first + 1;
            while end < rows.len()
                && !rows[end].line.is_empty()
                && rows[end].line.starts_with("   ")
            {
                end += 1;
            }
            rows.drain(..end);
        }
        mark_menus(rows);
        if let Some(selected) = rows.iter().rposition(|r| r.kind == b'i') {
            // A terminal picker and its help belong together, as a status
            // block. Never display its choices as a user's sent messages.
            let start = rows[..selected]
                .iter()
                .rposition(|r| turn(r.line).is_some() && r.kind != b'i')
                .map_or(0, |n| n + 1);
            for r in &mut rows[start..] {
                if rule(r) {
                    break;
                }
                if r.kind != b'i' {
                    r.kind = b't';
                }
            }
        }
        rows.retain(|r| {
            let s = r.line.trim();
            !(s.starts_with("Local ")
                && s.ends_with("b cycle")
                && (s.contains('⌃') || s.contains('^')))
        });
    }
    let mut rules = rows.iter().enumerate().rev().filter(|(_, r)| rule(r));
    if let Some((mut start, _)) = rules.nth(1) {
        while start > 0 && (rows[start - 1].line.is_empty() || rows[start - 1].kind == b'd') {
            start -= 1;
        }
        // A menu can overlap the editor or follow its lower border.
        let mut n = 0;
        rows.retain(|r| {
            n += 1;
            n <= start || r.kind == b'i'
        });
    }
}

fn structured(line: &str) -> bool {
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    line.starts_with([' ', '\t', '>', '|', '#', '─'])
        || ["- ", "* ", "+ ", "• ", "› ", "```", "~~~", "---"]
            .iter()
            .any(|s| line.starts_with(s))
        || (rest.len() != line.len() && (rest.starts_with(". ") || rest.starts_with(") ")))
}

// Approximate the terminal cell count, including wide text and combining marks.
fn cells(text: &str) -> usize {
    text.chars()
        .map(|c| match c as u32 {
            0x300..=0x36f | 0x200d | 0xfe00..=0xfe0f => 0,
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xff01..=0xff60
            | 0x1f300..=0x1faff
            | 0x20000..=0x3fffd => 2,
            _ => 1,
        })
        .sum()
}

fn wraps(columns: usize, previous: usize, next: &str) -> bool {
    // Allow for a narrow right gutter.
    if columns == 0 || previous > columns || previous < columns / 2 {
        return false;
    }
    let space = columns - previous;
    let word = cells(next.split_whitespace().next().unwrap_or(""));
    space <= 2 || word + 1 >= space
}

/// Read the live status above the composer without consuming any chat rows.
/// A narrow viewport can hide the clock, so never start a local timer here.
pub fn activity(name: &str, text: &str) -> Option<(String, Option<u64>)> {
    if !matches!(name, "cdx" | "clw") {
        return None;
    }
    let tail: Vec<_> = text
        .lines()
        .rev()
        .map(str::trim_end)
        .filter(|s| !s.is_empty())
        .take(16)
        .collect();
    let bar = |s: &str| {
        rule(&Row {
            line: s,
            kind: b' ',
        })
    };
    let top = tail.iter().position(|s| bar(s)).and_then(|first| {
        tail.iter()
            .enumerate()
            .skip(first + 1)
            .find(|(_, s)| bar(s))
            .map(|(i, _)| i)
    });
    // Codex also renders a borderless › composer. Ignore the editable text
    // between rules, and never scan back through completed turns for a match.
    let start = if let Some(i) = top {
        i + 1
    } else if name == "cdx"
        && let Some(i) = tail
            .iter()
            .take(5)
            .position(|s| s.trim_start() == "›" || s.trim_start().starts_with("› "))
    {
        i + 1
    } else if tail.len() == 1 {
        0
    } else {
        return None;
    };
    let mut rows = tail[start..].iter().take(5).copied();
    if name == "clw" {
        let status =
            rows.find(|s| !(s.trim_start().starts_with("agent ") && s.contains(" | session ")))?;
        return claw_activity(status.trim());
    }
    let line = rows.find(|s| {
        !(s.trim_start().starts_with("└ ")
            || s.starts_with("    ")
            || (s.trim_start().starts_with("Local ") && s.ends_with("b cycle")))
    })?;
    let line = line.strip_prefix(' ').unwrap_or(line);
    let (label, rest) = line.strip_prefix("• ").unwrap_or(line).rsplit_once(" (")?;
    if !line.starts_with("• ") && label != "Working" {
        return None;
    }
    let (detail, suffix) = rest.split_once(')')?;
    if label.is_empty() || (!suffix.is_empty() && !suffix.starts_with(" ·")) {
        return None;
    }
    let (time, hint) = match detail.split_once(" • ") {
        Some((duration, hint)) => (Some(elapsed(duration)?), hint),
        None => (None, detail),
    };
    let key = hint
        .strip_suffix(" to interrupt")
        .or_else(|| hint.strip_suffix(" to stop"))?;
    let key = key.strip_suffix(" twice").unwrap_or(key);
    if key != "esc"
        && !key
            .strip_prefix('f')
            .and_then(|s| s.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n))
    {
        return None;
    }
    Some((label.to_owned(), time))
}

fn claw_activity(line: &str) -> Option<(String, Option<u64>)> {
    let (left, right) = line.split_once(" | ")?;
    let status = match (left, right) {
        ("connected" | "gateway connected" | "gateway reconnected", status)
        | (status, "connected" | "gateway connected" | "gateway reconnected") => status,
        _ => return None,
    };
    let status = status
        .strip_prefix(|c: char| ('\u{2800}'..='\u{28ff}').contains(&c))
        .unwrap_or(status)
        .trim_start();
    let (label, time) = match status.rsplit_once(" • ") {
        Some((label, duration)) => (label, Some(elapsed(duration)?)),
        None => (status, None),
    };
    let word = label.trim_end_matches('…');
    match word {
        "working" | "waiting" | "running" | "thinking" | "streaming" | "sending"
        | "finishing context" => {}
        "" | "idle" | "disconnected" | "error" | "aborted" | "done" => return None,
        // OpenClaw rotates the waiting phrase, retaining its ellipsis and clock.
        _ if label.ends_with('…') && time.is_some() && !label.starts_with(['›', '•']) => {}
        _ => return None,
    }
    Some((label.to_owned(), time))
}

fn elapsed(mut value: &str) -> Option<u64> {
    let mut seconds = 0u64;
    let mut last = u64::MAX;
    while !value.is_empty() {
        let i = value.find(|c: char| !c.is_ascii_digit())?;
        let amount = value[..i].parse::<u64>().ok()?;
        let scale = match value.as_bytes()[i] {
            b'h' => 3600,
            b'm' => 60,
            b's' => 1,
            _ => return None,
        };
        if scale >= last {
            return None;
        }
        last = scale;
        seconds = seconds.checked_add(amount.checked_mul(scale)?)?;
        value = value[i + 1..].trim_start();
    }
    (last != u64::MAX).then_some(seconds)
}

pub fn parse(name: &str, text: &str, kinds: &str, width: usize) -> Vec<Message> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    if !matches!(name, "clw" | "cdx") {
        return vec![Message {
            role: "shell",
            text: text.into(),
        }];
    }
    let mut kinds = kinds.bytes();
    let mut rows: Vec<_> = text
        .lines()
        .map(|line| Row {
            line: line.trim_end(),
            kind: kinds.next().unwrap_or(b' '),
        })
        .collect();
    // Show the live status once, in the header. Only remove a recognized
    // status row at the tail of the TUI. Never suppress an earlier turn.
    if let Some((label, _)) = activity(name, text) {
        let boundary = rows
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, r)| rule(r))
            .nth(1)
            .map(|(i, _)| i)
            .or_else(|| {
                rows.iter()
                    .rposition(|r| r.line.trim_start().starts_with('›'))
            })
            .unwrap_or(rows.len());
        if let Some(i) = rows[..boundary].iter().rposition(|r| {
            let line = r.line.trim();
            if name == "clw" {
                claw_activity(line).is_some()
            } else {
                line.strip_prefix("• ")
                    .unwrap_or(line)
                    .strip_prefix(&label)
                    .is_some_and(|rest| rest.starts_with(" (") && rest.ends_with(')'))
            }
        }) {
            rows.remove(i);
        }
    }
    remove_chrome(&mut rows, name);

    let mut result: Vec<Message> = Vec::new();
    let mut margin = 0;
    let mut blanks = 0;
    let mut previous = 0;
    let mut fence: Option<&str> = None;
    for row in rows {
        if fence.is_none() && rule(&row) {
            continue;
        }
        if row.line.is_empty() {
            blanks += 1;
            continue;
        }
        let current = result.last().map_or("incoming", |m| m.role);
        let marker = if name == "cdx"
            && fence.is_none()
            && (row.kind == b' ' || (row.kind != b'i' && row.line.trim_start().starts_with("› ")))
        {
            turn(row.line)
        } else {
            None
        };
        let role = match (marker, row.kind) {
            // A Codex user message can span multiple rows of background color.
            (None, b't')
                if name == "cdx"
                    && current == "outgoing"
                    && blanks == 0
                    && row.line.starts_with("  ") =>
            {
                "outgoing"
            }
            _ if fence.is_some() => current,
            (Some((who, _)), _) => who,
            (_, b'u') if name == "clw" => "outgoing",
            (_, b'i' | b'd' | b't') => "notice",
            _ if name == "cdx" && current == "outgoing" => "outgoing",
            _ => "incoming",
        };
        let new = result.is_empty() || current != role || marker.is_some();
        if new {
            result.push(Message {
                role,
                text: String::new(),
            });
            margin = match marker {
                Some((_, body)) => row.line.chars().count() - body.chars().count(),
                None if role == "notice" => 0,
                None if row.line.starts_with("   ") => 0,
                None => row.line.chars().take_while(|&c| c == ' ').count(),
            };
        }
        let body = if let Some((_, body)) = marker {
            body
        } else if row
            .line
            .as_bytes()
            .get(..margin)
            .is_some_and(|s| s.iter().all(|&b| b == b' '))
        {
            &row.line[margin..]
        } else {
            row.line
        };
        let message = &mut result.last_mut().unwrap().text;
        let prose = role != "notice" && fence.is_none() && !structured(body);
        if !new {
            if blanks == 0 && prose && previous != 0 && wraps(width, previous, body) {
                // A long URL may be broken mid-token at the physical edge.
                let split_url = previous == width
                    && message
                        .split_whitespace()
                        .next_back()
                        .is_some_and(|s| s.contains("://"));
                if !split_url {
                    message.push(' ');
                }
            } else {
                message.extend(std::iter::repeat_n(
                    '\n',
                    if fence.is_some() {
                        blanks + 1
                    } else {
                        blanks.min(1) + 1
                    },
                ));
            }
        }
        message.push_str(body);
        blanks = 0;
        previous = if prose { cells(row.line) } else { 0 };
        let left = body.trim_start();
        if let Some(delimiter) = fence {
            if left.starts_with(delimiter) {
                fence = None;
            }
        } else {
            fence = ["```", "~~~"].into_iter().find(|s| left.starts_with(s));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(messages: &[Message]) -> Vec<(&str, &str)> {
        messages.iter().map(|m| (m.role, m.text.as_str())).collect()
    }

    #[test]
    fn codex_activity_keeps_dynamic_headings_and_optional_clocks() {
        let screen = "› hello\n• Checking for updates (1m 07s • esc to interrupt) · 1 background terminal running\n  └ details\n────\n› draft\n────\nmodel";
        assert_eq!(
            activity("cdx", screen),
            Some(("Checking for updates".into(), Some(67)))
        );
        assert_eq!(
            activity(
                "cdx",
                "• Wor… (esc to stop)\n\n› Ask anything\n  ? for shortcuts"
            ),
            Some(("Wor…".into(), None))
        );
        assert_eq!(
            activity("cdx", "• Working (0s • esc twice to interrupt)"),
            Some(("Working".into(), Some(0)))
        );
        assert_eq!(
            activity("cdx", "Working (1h2m3s • f12 to interrupt)"),
            Some(("Working".into(), Some(3723)))
        );
    }

    #[test]
    fn claw_activity_keeps_rotating_waiting_text() {
        let screen = "Reply\n ⠹ looking around… • 3s | connected\n agent main | session main\n────\ndraft\n────";
        assert_eq!(
            activity("clw", screen),
            Some(("looking around…".into(), Some(3)))
        );
        assert_eq!(
            activity("clw", "gateway connected | working\n────\n\n────"),
            Some(("working".into(), None))
        );
    }

    #[test]
    fn no_activity_from_idle_turns_stale_snapshots_or_drafts() {
        for raw in [
            "› Working (3s • esc to interrupt)\n────\n› draft\n────",
            "• Working (3s • esc to interrupt)\n• Finished.\n────\n› draft\n────",
            "• Done\n────\n› draft\n• Working (3s • esc to interrupt)\n────",
            "• Working (18446744073709551615h • esc to interrupt)",
            "• Working (10s)",
            "• I saw (3s • esc to interrupt) in the terminal.",
            "idle",
            "working",
            "gateway connected | idle",
            "thinking… • 1s | disconnected",
            "working • 2s | connected\nconnected | idle\n────\n\n────",
            "› waiting… • 1s | connected\n────\n\n────",
        ] {
            for name in ["cdx", "clw", "docs"] {
                assert_eq!(activity(name, raw), None, "{name}: {raw}");
            }
        }
        assert_eq!(activity("docs", "• Working (3s • esc to interrupt)"), None);
    }

    #[test]
    fn openclaw_uses_background_not_prompt_characters() {
        let text = "openclaw tui - local\n\n  hello\n  there\n\n  Good morning!\n  Next paragraph.\n  status\n────\nprivate draft\n────\nfooter";
        let chat = parse("clw", text, "  uu   d    ", 60);
        assert_eq!(
            parts(&chat),
            [
                ("outgoing", "hello\nthere"),
                ("incoming", "Good morning!\nNext paragraph.")
            ]
        );
        let text = "  hi\n working\n  reply\n\n  another paragraph";
        assert_eq!(
            parts(&parse("clw", text, "ut   ", 80)),
            [
                ("outgoing", "hi"),
                ("notice", " working"),
                ("incoming", "reply\n\nanother paragraph")
            ]
        );
    }

    #[test]
    fn codex_preserves_menu_and_removes_composer() {
        let text = "› Ask a question\n• I need a choice.\n\n  1. Yes\n› 2. No\n  3. Other\n\n────\n› unsent\n────\nfooter";
        assert_eq!(
            parts(&parse("cdx", text, "    i", 80)),
            [
                ("outgoing", "Ask a question"),
                ("incoming", "I need a choice."),
                ("notice", "  1. Yes\n› 2. No\n  3. Other")
            ]
        );
        assert_eq!(
            parts(&parse(
                "cdx",
                "────\n› draft\n────\n› Choose\n  Other",
                "   i ",
                80
            )),
            [("notice", "› Choose\n  Other")]
        );
    }

    #[test]
    fn wraps_prose_but_preserves_code_lists_and_paragraphs() {
        let text = "› What now?\n• First line of text\n  continues here.\n\n  - one\n  - two\n\n  ```rust\n  fn main() {\n      sample();\n  }\n  ```\n\n  Done.";
        let chat = parse("cdx", text, "", 20);
        assert_eq!(
            parts(&chat),
            [
                ("outgoing", "What now?"),
                (
                    "incoming",
                    "First line of text continues here.\n\n- one\n- two\n\n```rust\nfn main() {\n    sample();\n}\n```\n\nDone."
                )
            ]
        );
    }

    #[test]
    fn wide_text_colored_tools_and_split_urls() {
        assert_eq!(
            parts(&parse(
                "cdx",
                "• 🌍 Hello\n  there!\n• Ran a tool",
                "  t",
                10
            )),
            [("incoming", "🌍 Hello there!"), ("notice", "• Ran a tool")]
        );
        assert_eq!(
            parts(&parse("cdx", "• https://ex\n  ample.test", "", 12)),
            [("incoming", "https://example.test")]
        );
    }

    #[test]
    fn background_on_a_codex_turn_is_not_a_tool_or_menu() {
        let raw = "› two lines\n  of input\n\n• Output\n";
        assert_eq!(
            parts(&parse("cdx", raw, "tt  ", 80)),
            [("outgoing", "two lines\nof input"), ("incoming", "Output")]
        );
    }

    #[test]
    fn no_banner_directory_editor_or_cycle_control_in_idle_chat() {
        let raw = "\n  >_ OpenAI Codex (v1)\n     ~/project\n\n  Local ⌃x b cycle\n\n──────\n› Type here\n──────\n  model";
        assert!(parse("cdx", raw, "", 60).is_empty());
        let raw =
            "  >_ OpenAI Codex (v1)\n     ~/project\n\n› Hello\n• Response\n────\n› Draft\n────";
        assert_eq!(
            parts(&parse("cdx", raw, "", 60)),
            [("outgoing", "Hello"), ("incoming", "Response")]
        );
    }

    #[test]
    fn live_activity_is_not_a_second_reply() {
        let raw = "• Working (1s • esc to interrupt)\n• Finished.\n• Working (4s • esc to interrupt)\n────\n› draft\n────";
        assert_eq!(
            parts(&parse("cdx", raw, "", 80)),
            [
                ("incoming", "Working (1s • esc to interrupt)"),
                ("incoming", "Finished.")
            ]
        );
        let raw = "First\n ⠹ thinking… • 3s | connected\n────\ninput\n────";
        assert_eq!(parts(&parse("clw", raw, "", 80)), [("incoming", "First")]);
    }

    #[test]
    fn empty_and_shell_are_literal() {
        for w in ["docs", "clw", "cdx", "cc", "pi2"] {
            assert!(parse(w, "   \n", "", 10).is_empty());
        }
        assert!(parse("clw", "────\nprompt\n────\nstatus", "", 20).is_empty());
        let raw = "  shell\n› literal\n";
        assert_eq!(parts(&parse("docs", raw, "uid", 40)), [("shell", raw)]);
    }
}
