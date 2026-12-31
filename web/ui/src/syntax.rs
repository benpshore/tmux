//! Small, dependency-free lexer for fenced code in chat. Input and fence
//! labels are untrusted. Only this module's fixed span tags become markup.

#[derive(Clone, Copy, PartialEq)]
enum Language {
    Code,
    Shell,
    Python,
    Sql,
    Css,
    Data,
    Json,
    Markup,
    Diff,
}

use Language::*;

fn language(label: &str, text: &str) -> Option<Language> {
    if label.len() > 48 || text.len() > 32 * 1024 {
        return None;
    }
    let label = label.trim().to_ascii_lowercase();
    Some(match label.strip_prefix("language-").unwrap_or(&label) {
        "rust" | "rs" | "go" | "golang" | "swift" | "c" | "cpp" | "c++" | "csharp" | "cs"
        | "c#" | "java" | "kotlin" | "js" | "javascript" | "jsx" | "ts" | "tsx" | "typescript"
        | "dart" | "zig" => Code,
        "css" | "scss" => Css,
        "bash" | "shell" | "sh" | "zsh" | "fish" | "console" => Shell,
        "python" | "py" | "python3" | "ruby" | "rb" => Python,
        "sql" | "postgresql" | "mysql" | "sqlite" => Sql,
        "yaml" | "yml" | "toml" | "ini" => Data,
        "json" => Json,
        "html" | "xml" | "svg" => Markup,
        "diff" | "patch" => Diff,
        "" if text.len() <= 4096 => return language(detect(text.trim_start())?, text),
        _ => return None,
    })
}

// Some terminal UIs render Markdown before we see it, removing code fences.
// Prefer plain text when the first source line could easily be prose.
pub(crate) fn detect(text: &str) -> Option<&'static str> {
    let text = text.trim_start_matches([' ', '\t']);
    let line = text.lines().next()?.trim_end();
    if line.is_empty() || line.len() > 4096 {
        return None;
    }
    let starts = |prefixes: &[&str]| prefixes.iter().any(|s| line.starts_with(s));
    let lang = if starts(&["#!/bin/", "#!/usr/bin/"]) && line.contains("python") {
        "py"
    } else if starts(&["#!/bin/", "#!/usr/bin/", "$ ", "curl -", "tmux -"])
        || (line.starts_with("export ") && line.contains('='))
        || command(line)
    {
        "bash"
    } else if starts(&["print(", "if __name__"])
        || (starts(&["def ", "async def "]) && line.contains('('))
        || (line.starts_with("from ") && line.contains(" import "))
    {
        "py"
    } else if line.starts_with("diff --git ") {
        "diff"
    } else if line.starts_with("SELECT ") && line.contains(" FROM ") {
        "sql"
    } else if line.starts_with('{') && text[1..].trim_start().starts_with('"') {
        "json"
    } else if starts(&[
        "#include ",
        "#[derive(",
        "console.log(",
        "println!(",
        "package main",
        "use std::",
    ]) || (starts(&[
        "fn ",
        "pub fn ",
        "async fn ",
        "pub async fn ",
        "func ",
        "function ",
        "async function ",
    ]) && line.contains('('))
        || (starts(&["let ", "const ", "var ", "pub const "]) && line.contains('='))
        || (starts(&["struct ", "class ", "impl ", "enum ", "interface "]) && line.ends_with('{'))
    {
        "rs"
    } else {
        return None;
    };
    Some(lang)
}

fn command(line: &str) -> bool {
    let mut words = line.split_ascii_whitespace();
    matches!(
        (words.next(), words.next()),
        (
            Some("cargo"),
            Some("build" | "test" | "add" | "install" | "run" | "check" | "fmt" | "clippy")
        ) | (
            Some("tmux"),
            Some("attach" | "new" | "new-session" | "ls" | "list-sessions")
        ) | (
            Some("git"),
            Some("clone" | "status" | "add" | "commit" | "push" | "pull" | "checkout")
        ) | (Some("npm"), Some("run" | "ci" | "install"))
            | (Some("just"), Some("tmux"))
    )
}

pub(crate) fn escape(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}

/// Returns HTML suitable for the contents of a `<code>` element.
pub fn highlight(mut text: &str, label: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let Some(lang) = language(label, text) else {
        escape(&mut out, text);
        return out;
    };

    // Bound the number of DOM nodes a single pathological block can create.
    let mut spans = 0;
    while !text.is_empty() {
        if spans == 2048 {
            escape(&mut out, text);
            break;
        }
        let (len, class) = token(text, lang);
        let (part, rest) = text.split_at(len);
        if class.is_empty() {
            escape(&mut out, part);
        } else {
            spans += 1;
            out.push_str("<span class=\"tok-");
            out.push_str(class);
            out.push_str("\">");
            escape(&mut out, part);
            out.push_str("</span>");
        }
        text = rest;
    }
    out
}

fn word_len(s: &str) -> usize {
    s.bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count()
}

fn quoted_len(s: &str, quote: u8) -> usize {
    let mut escaped = false;
    for (i, b) in s.bytes().enumerate().skip(1) {
        if escaped {
            escaped = false;
        } else if b == quote {
            return i + 1;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'\n' && quote != b'`' {
            return i;
        }
    }
    s.len()
}

// Consume a nonempty prefix ending on a UTF-8 boundary. No backtracking,
// no recursion, and no scanning past the current token except for whitespace.
fn token(s: &str, lang: Language) -> (usize, &'static str) {
    let first = s.as_bytes()[0];
    let line = || s.find('\n').map_or(s.len(), |i| i + 1);
    if lang == Diff {
        let class = match first {
            b'+' => "added",
            b'-' => "removed",
            b'@' => "keyword",
            _ => "",
        };
        return (line(), class);
    }
    if match lang {
        Shell | Python | Data => first == b'#',
        Code => s.starts_with("//"),
        Sql => s.starts_with("--"),
        _ => false,
    } {
        return (line(), "comment");
    }
    if matches!(lang, Code | Sql | Css) && s.starts_with("/*") {
        return (s[2..].find("*/").map_or(s.len(), |i| i + 4), "comment");
    }
    if lang == Markup && first == b'<' {
        if let Some(rest) = s.strip_prefix("<!--") {
            return (rest.find("-->").map_or(s.len(), |i| i + 7), "comment");
        }
        let prefix = if s.starts_with("</") { 2 } else { 1 };
        return (prefix + word_len(&s[prefix..]), "keyword");
    }
    if matches!(first, b'"' | b'\'' | b'`') {
        let n = quoted_len(s, first);
        if lang == Json && s[n..].trim_start().starts_with(':') {
            return (n, "key");
        }
        return (n, "string");
    }
    if lang == Shell && first == b'$' {
        let n = word_len(&s[1..]);
        if n > 0 {
            return (1 + n, "literal");
        }
    }
    if first.is_ascii_digit() {
        let n = s
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
            .count();
        return (n, "literal");
    }
    let n = word_len(s);
    if n == 0 {
        return (s.chars().next().unwrap().len_utf8(), "");
    }
    let (word, rest) = s.split_at(n);
    let class = match lang {
        Data | Markup | Css if rest.trim_start().starts_with([':', '=']) => "key",
        Sql if SQL
            .binary_search(&word.to_ascii_lowercase().as_str())
            .is_ok() =>
        {
            "keyword"
        }
        Shell if SHELL.binary_search(&word).is_ok() => "keyword",
        Code | Python if CODE.binary_search(&word).is_ok() => "keyword",
        _ if matches!(
            word,
            "true" | "false" | "null" | "nil" | "None" | "True" | "False" | "undefined"
        ) =>
        {
            "literal"
        }
        Code | Python | Sql if rest.starts_with(['(', '!']) => "function",
        _ => "",
    };
    (n, class)
}

// Keep sorted for binary search.
const SQL: &[&str] = &[
    "and", "as", "asc", "by", "create", "delete", "desc", "distinct", "drop", "from", "group",
    "having", "index", "inner", "insert", "into", "is", "join", "left", "limit", "not", "null",
    "offset", "on", "or", "order", "outer", "right", "select", "set", "table", "update", "values",
    "where", "with",
];
const SHELL: &[&str] = &[
    "case", "cd", "do", "done", "echo", "elif", "else", "esac", "exec", "exit", "export", "fi",
    "for", "function", "if", "in", "local", "printf", "return", "set", "source", "sudo", "then",
    "while",
];
const CODE: &[&str] = &[
    "and",
    "as",
    "async",
    "auto",
    "await",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "crate",
    "def",
    "default",
    "defer",
    "double",
    "dyn",
    "elif",
    "else",
    "enum",
    "except",
    "export",
    "extends",
    "extension",
    "extern",
    "final",
    "finally",
    "float",
    "fn",
    "for",
    "from",
    "func",
    "function",
    "guard",
    "if",
    "impl",
    "import",
    "in",
    "include",
    "int",
    "interface",
    "is",
    "lambda",
    "let",
    "long",
    "loop",
    "match",
    "mod",
    "move",
    "mut",
    "namespace",
    "new",
    "not",
    "or",
    "override",
    "package",
    "pass",
    "private",
    "protocol",
    "pub",
    "public",
    "raise",
    "ref",
    "return",
    "self",
    "short",
    "static",
    "struct",
    "super",
    "switch",
    "template",
    "this",
    "throw",
    "throws",
    "trait",
    "try",
    "type",
    "typealias",
    "typedef",
    "unsafe",
    "use",
    "using",
    "var",
    "void",
    "where",
    "while",
    "with",
    "yield",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_languages() {
        for keywords in [SQL, SHELL, CODE] {
            assert!(keywords.is_sorted());
        }
        for (lang, source, expected) in [
            ("Rust", "pub fn run() { println!(\"ok\") }", "function"),
            ("language-js", "const x = 42", "literal"),
            ("ts", "export interface User {}", "keyword"),
            ("sh", "echo $HOME # ok", "comment"),
            ("py", "def greet(): return 'Hi!'", "string"),
            ("go", "func main() {}", "keyword"),
            ("swift", "let ok = true", "literal"),
            ("html", "<b>hi</b>", "keyword"),
            ("json", r#"{"value":42}"#, "key"),
            ("toml", "answer = true", "key"),
            ("sql", "SELECT COUNT(*) FROM data", "keyword"),
            ("diff", "-before\n+after", "added"),
            ("", "fn example() {}", "keyword"),
        ] {
            assert!(
                highlight(source, lang).contains(&format!("tok-{expected}")),
                "{lang}"
            );
        }
    }

    #[test]
    fn bounded_plain_fallback() {
        let code = "fn f() {} <&>";
        for label in ["text", "plaintext", "unknown", "js\" onclick=\"alert(1)"] {
            assert_eq!(highlight(code, label), "fn f() {} &lt;&amp;&gt;");
        }
        assert_eq!(highlight("A & B", ""), "A &amp; B");
        let dense = highlight(&"<".repeat(4096), "html");
        assert_eq!(dense.matches("<span").count(), 2048);
        assert_eq!(dense.matches("&lt;").count(), 4096);
        for (label, size) in [("", 4096), ("rs", 32 * 1024)] {
            let long = format!("fn a() {{}}{}<", " ".repeat(size));
            assert_eq!(highlight(&long, label), long.replace('<', "&lt;"));
        }
    }

    #[test]
    fn preserves_source_and_never_allows_input_markup() {
        let hostile = " /*♥*/\r\n😀\t</span><img src=x onerror='x'>\n\"\\\"&amp;\"\n<!--<script>\n";
        for lang in ["rs", "json", "diff", "html", "bash", "sql", "python"] {
            let mut rendered = highlight(hostile, lang);
            for class in [
                "keyword", "string", "literal", "key", "function", "comment", "added", "removed",
            ] {
                rendered = rendered.replace(&format!("<span class=\"tok-{class}\">"), "");
            }
            rendered = rendered.replace("</span>", "");
            assert_eq!(
                rendered,
                " /*♥*/\r\n😀\t&lt;/span&gt;&lt;img src=x onerror=&#39;x&#39;&gt;\n&quot;\\&quot;&amp;amp;&quot;\n&lt;!--&lt;script&gt;\n",
                "{lang}"
            );
        }
    }
}
