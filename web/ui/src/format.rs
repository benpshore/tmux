//! Render terminal messages without interpreting HTML or creating active links.
use crate::syntax::{detect, escape, highlight};

pub fn render(text: &str, role: &str) -> String {
    if role == "shell" {
        return highlight(text, "bash");
    }
    let mut html = String::with_capacity(text.len());
    if !matches!(role, "incoming" | "outgoing") {
        escape(&mut html, text);
        return html;
    }

    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        if let Some((marker, language)) = fence(line) {
            let mut code = String::new();
            for part in lines.by_ref() {
                let end = part.trim();
                if end.len() >= marker.len() && end.bytes().all(|b| b == marker.as_bytes()[0]) {
                    break;
                }
                code.push_str(part);
            }
            block(&mut html, &code, language);
        } else if let Some(language) = detect(line).or_else(|| {
            (line.trim() == "{" && lines.peek()?.trim_start().starts_with('"')).then_some("json")
        }) {
            let mut code = line.to_owned();
            while let Some(part) = lines.next_if(|part| continues(part, language)) {
                code.push_str(part);
            }
            block(&mut html, &code, language);
        } else {
            inline(&mut html, line);
        }
    }
    html
}

fn fence(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let ch = line.chars().next()?;
    if !matches!(ch, '`' | '~') {
        return None;
    }
    let info = line.trim_start_matches(ch);
    let marker = &line[..line.len() - info.len()];
    if marker.len() < 3 || info.contains(ch) {
        return None;
    }
    Some((marker, info.split_whitespace().next().unwrap_or("")))
}

// Keep the body of an unfenced function together without coloring the
// surrounding explanation. A new fence always starts its own block.
fn continues(line: &str, lang: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || fence(line).is_some() {
        return false;
    }
    line.starts_with([' ', '\t'])
        || trimmed.starts_with(['}', ']', ')'])
        || trimmed.ends_with([';', '{', '\\'])
        || (lang == "diff" && trimmed.starts_with(['+', '-', '@']))
        || (lang == "json" && trimmed.starts_with('"'))
        || detect(line) == Some(lang)
}

fn block(html: &mut String, code: &str, lang: &str) {
    // A <pre> supplies its own line breaks. Keep any additional blank lines.
    if html.ends_with('\n') {
        html.pop();
        if html.ends_with('\r') {
            html.pop();
        }
    }
    let code = code
        .strip_suffix("\r\n")
        .or_else(|| code.strip_suffix('\n'))
        .unwrap_or(code);
    html.push_str("<pre><code>");
    html.push_str(&highlight(code, lang));
    html.push_str("</code></pre>");
}

fn inline(html: &mut String, line: &str) {
    let mut start = 0;
    let mut open = None;
    for (i, _) in line.match_indices('`') {
        if line[..i].ends_with('`') || line[i + 1..].starts_with('`') {
            continue;
        }
        if let Some(left) = open.take() {
            escape(html, &line[start..left]);
            html.push_str("<code>");
            escape(html, &line[left + 1..i]);
            html.push_str("</code>");
            start = i + 1;
        } else {
            open = Some(i);
        }
    }
    escape(html, &line[start..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_escapes_prose_code_and_unmatched_delimiters() {
        let text = "🌱 <b> `a & b` or `<x>`\n  last `";
        let expected = "🌱 &lt;b&gt; <code>a &amp; b</code> or <code>&lt;x&gt;</code>\n  last `";
        for role in ["incoming", "outgoing"] {
            assert_eq!(render(text, role), expected);
        }
        assert_eq!(render("⏳ `a` & <b>", "notice"), "⏳ `a` &amp; &lt;b&gt;");
    }

    #[test]
    fn fenced_blocks_keep_content_and_discard_untrusted_labels() {
        let text = "Example\n  ````x\"><img>\n  <svg>\n```\n````\nDone";
        assert_eq!(
            render(text, "incoming"),
            "Example<pre><code>  &lt;svg&gt;\n```</code></pre>Done"
        );
        let html = render(
            "~~~rust\r\nfn main() {}\r\n~~~\r\n```js\nconst x = 3;",
            "incoming",
        );
        assert_eq!(html.matches("<pre><code>").count(), 2);
        assert!(html.contains("tok-keyword\">fn</span>"));
        assert!(html.contains("tok-keyword\">const</span>"));
    }

    #[test]
    fn recognizes_unfenced_source_between_paragraphs() {
        let text = "Example\nfn run() {\n    go();\n}\nDone.";
        let html = render(text, "incoming");
        assert!(html.starts_with("Example<pre><code>"));
        assert!(html.contains("\n    <span class=\"tok-function\">go</span>();"));
        assert!(html.ends_with("\n}</code></pre>Done."));
        let prose = "Let me know.\ntmux is running.\n  • One\n  • Two";
        assert_eq!(render(prose, "outgoing"), prose);
        let data = render("{\n  \"key\": 42\n}", "incoming");
        assert!(data.starts_with("<pre><code>{\n  <span class=\"tok-key\">"));
        assert!(data.ends_with("\n}</code></pre>"));
    }

    #[test]
    fn shell_keeps_whitespace_without_a_wrapper() {
        let shell = "\n  echo $USER\t # <x>\n\n";
        let html = render(shell, "shell");
        assert_eq!(html, highlight(shell, "bash"));
        assert!(html.starts_with("\n  <span"));
        assert!(html.ends_with("\n</span>\n"));
        assert!(!html.contains("<pre>"));
        assert!(!html.contains("<x>"));
    }
}
