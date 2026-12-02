//! Finding the URL or file path under the mouse in plain terminal text (OSC 8 hyperlinks are read from the cells).

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Url,
    /// A file path, possibly with a `:line[:col]` suffix (`src/main.rs:12:5`), left for the host to interpret.
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundLink {
    /// Char indices of the link in the searched text.
    pub range: Range<usize>,
    pub target: String,
    pub kind: LinkKind,
}

const SCHEMES: [&str; 8] = ["https://", "http://", "file://", "ftp://", "ssh://", "git://", "mailto:", "vscode://"];

fn is_delimiter(c: char) -> bool {
    c.is_whitespace()
        || c == '\0'
        || matches!(c, '"' | '\'' | '`' | '<' | '>' | '{' | '}' | '|' | '^')
        // Box drawing and block elements: TUI borders right next to text.
        || ('\u{2500}'..='\u{259f}').contains(&c)
}

fn starts_with_ci(chars: &[char], prefix: &str) -> bool {
    let mut i = 0;
    for p in prefix.chars() {
        match chars.get(i) {
            Some(c) if c.to_ascii_lowercase() == p => i += 1,
            _ => return false,
        }
    }
    true
}

/// Drops trailing punctuation that ends a sentence rather than the link, and closing brackets without an opener.
fn trim_end(chars: &[char], start: usize, mut end: usize) -> usize {
    while end > start {
        let last = chars[end - 1];
        let unbalanced = |open: char, close: char| {
            let s = &chars[start..end];
            s.iter().filter(|&&c| c == close).count() > s.iter().filter(|&&c| c == open).count()
        };
        let drop = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => unbalanced('(', ')'),
            ']' => unbalanced('[', ']'),
            _ => false,
        };
        if !drop {
            break;
        }
        end -= 1;
    }
    end
}

fn looks_like_path(s: &[char]) -> bool {
    let text: String = s.iter().collect();
    if text.contains("://") || !s.iter().any(|c| c.is_alphabetic()) {
        return false;
    }
    let drive = s.len() > 2 && s[0].is_ascii_alphabetic() && s[1] == ':' && (s[2] == '\\' || s[2] == '/');
    if drive || text.starts_with("\\\\") || text.starts_with("~/") || text.starts_with("./") || text.starts_with("../")
    {
        return true;
    }
    if text.starts_with(".\\") || text.starts_with("..\\") {
        return true;
    }
    if text.starts_with('/') && s.len() > 1 && s[1] != '/' {
        return true;
    }
    // A relative path needs a separator and a file extension: `src/main.rs`, `docs\a.md:3` (not `and/or`).
    if !s.iter().any(|&c| c == '/' || c == '\\') {
        return false;
    }
    let last = text.rsplit(['/', '\\']).next().unwrap_or("");
    let name = last.split(':').next().unwrap_or("");
    match name.rsplit_once('.') {
        Some((stem, ext)) => !stem.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()),
        None => false,
    }
}

/// The URL or path covering char `index` of `chars`, if any.
pub fn link_at(chars: &[char], index: usize) -> Option<FoundLink> {
    if index >= chars.len() || is_delimiter(chars[index]) {
        return None;
    }
    let mut start = index;
    while start > 0 && !is_delimiter(chars[start - 1]) {
        start -= 1;
    }
    let mut end = index + 1;
    while end < chars.len() && !is_delimiter(chars[end]) {
        end += 1;
    }

    // URLs: the last scheme at or before the index that starts a word.
    let mut url_start = None;
    for p in start..=index {
        let word_start = p == start || !chars[p - 1].is_alphanumeric();
        if word_start && SCHEMES.iter().any(|s| starts_with_ci(&chars[p..end], s)) {
            url_start = Some(p);
        }
    }
    if let Some(s) = url_start {
        let e = trim_end(chars, s, end);
        let scheme_len = SCHEMES.iter().find(|sc| starts_with_ci(&chars[s..end], sc)).map_or(0, |sc| sc.len());
        if index < e && e - s > scheme_len {
            return Some(FoundLink { range: s..e, target: chars[s..e].iter().collect(), kind: LinkKind::Url });
        }
    }

    // Paths: strip wrapping brackets/quotes, then decide.
    let mut s = start;
    while s < end && matches!(chars[s], '(' | '[') {
        s += 1;
    }
    let e = trim_end(chars, s, end);
    if s <= index && index < e && looks_like_path(&chars[s..e]) {
        return Some(FoundLink { range: s..e, target: chars[s..e].iter().collect(), kind: LinkKind::Path });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The link at the first occurrence of `at` in `text`.
    fn find(text: &str, at: &str) -> Option<(String, LinkKind)> {
        let chars: Vec<char> = text.chars().collect();
        let byte = text.find(at).expect("marker in text");
        let index = text[..byte].chars().count();
        link_at(&chars, index).map(|l| {
            assert_eq!(l.target, chars[l.range.clone()].iter().collect::<String>());
            (l.target, l.kind)
        })
    }

    fn url(s: &str) -> Option<(String, LinkKind)> {
        Some((s.to_string(), LinkKind::Url))
    }

    fn path(s: &str) -> Option<(String, LinkKind)> {
        Some((s.to_string(), LinkKind::Path))
    }

    #[test]
    fn urls() {
        assert_eq!(find("see https://example.com/a?b=c#d now", "example"), url("https://example.com/a?b=c#d"));
        assert_eq!(find("see https://example.com/a now", "https"), url("https://example.com/a"));
        assert_eq!(find("visit https://x.io/docs.", "docs"), url("https://x.io/docs"));
        assert_eq!(find("(https://x.io/z)", "x.io"), url("https://x.io/z"));
        assert_eq!(
            find("https://en.wikipedia.org/wiki/Rust_(language) ok", "wiki/"),
            url("https://en.wikipedia.org/wiki/Rust_(language)")
        );
        assert_eq!(find("<http://a.b/c>", "a.b"), url("http://a.b/c"));
        assert_eq!(find("'https://q.uo/te'", "q.uo"), url("https://q.uo/te"));
        assert_eq!(find("mail mailto:me@x.org,", "me@"), url("mailto:me@x.org"));
        assert_eq!(find("│https://boxed.dev│", "boxed"), url("https://boxed.dev"));
        assert_eq!(find("HTTPS://UP.CASE", "UP"), url("HTTPS://UP.CASE"));
        assert_eq!(find("https:// nothing", "https"), None);
        assert_eq!(find("see https://example.com now", "see"), None);
        assert_eq!(find("see https://example.com now", " now"), None);
    }

    #[test]
    fn paths() {
        assert_eq!(find("error: src/main.rs:12:5: boom", "main"), path("src/main.rs:12:5"));
        assert_eq!(find("at /usr/local/bin/tool now", "local"), path("/usr/local/bin/tool"));
        assert_eq!(find("open ~/notes/todo.md.", "todo"), path("~/notes/todo.md"));
        assert_eq!(find("run ./build.sh", "build"), path("./build.sh"));
        assert_eq!(find(r"C:\Users\me\file.txt", "Users"), path(r"C:\Users\me\file.txt"));
        assert_eq!(find("D:/work/x", "work"), path("D:/work/x"));
        assert_eq!(find(r"\\server\share\f.txt", "server"), path(r"\\server\share\f.txt"));
        assert_eq!(find("(crates/bca-term/src/lib.rs)", "bca"), path("crates/bca-term/src/lib.rs"));
        assert_eq!(find("black and/or white", "and"), None);
        assert_eq!(find("ratio 1/2.5 here", "1/"), None);
        assert_eq!(find("just words", "words"), None);
        assert_eq!(find("// comment", "//"), None);
    }

    #[test]
    fn wide_text_around_links() {
        assert_eq!(find("日本 https://例え.jp/パス 語", "例"), url("https://例え.jp/パス"));
    }
}
