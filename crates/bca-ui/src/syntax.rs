//! Syntax colours for code in the file preview and the Changes tab's diff: a small lexical highlighter (comments,
//! strings, numbers, keywords) for the common languages, cheap enough to run on every visible line. It knows no
//! grammar: a construct that spans lines is only seen when the text it gets holds all of it (a diff hunk does, a
//! single preview line does not).

use gpui::{HighlightStyle, Hsla, rgb};
use std::ops::Range;

/// The colours of each kind of token.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    keyword: Hsla,
    string: Hsla,
    comment: Hsla,
    number: Hsla,
}

impl Palette {
    pub fn new(dark: bool) -> Self {
        if dark {
            Palette { keyword: rgb(0xff7ab2).into(), string: rgb(0xfc6a5d).into(), comment: rgb(0x7f8c98).into(), number: rgb(0xd9c97c).into() }
        } else {
            Palette { keyword: rgb(0x9b2393).into(), string: rgb(0xc41a16).into(), comment: rgb(0x5d6c79).into(), number: rgb(0x1c00cf).into() }
        }
    }
}

/// How a language writes comments and strings, and its keywords.
struct Rules {
    line_comment: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    quotes: &'static [char],
    keywords: &'static [&'static str],
}

const C_LIKE: &[&str] = &[
    "if", "else", "for", "while", "do", "return", "break", "continue", "switch", "case", "default", "struct", "enum", "union",
    "typedef", "const", "static", "void", "int", "char", "float", "double", "long", "short", "unsigned", "signed", "bool",
    "true", "false", "sizeof", "goto", "extern", "inline", "class", "public", "private", "protected", "virtual", "new",
    "delete", "this", "namespace", "using", "template", "typename", "nullptr", "null", "try", "catch", "throw", "import",
    "package", "interface", "extends", "implements", "final", "abstract", "override", "var", "val", "fun", "func", "let",
    "go", "defer", "chan", "map", "range", "type", "select", "fallthrough", "nil", "async", "await", "function", "export",
    "from", "of", "in", "instanceof", "typeof", "yield", "undefined", "super", "readonly", "string", "number", "boolean",
    "object", "any", "void", "as", "is", "where", "self", "Self", "init", "guard", "struct", "protocol", "extension",
    "internal", "open", "when", "object", "companion", "data", "sealed", "lateinit", "suspend", "foreach", "lock", "out", "ref",
];
const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static",
    "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while", "Some", "None", "Ok", "Err",
];
const PYTHON: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False",
    "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass",
    "raise", "return", "True", "try", "while", "with", "yield", "self", "match", "case",
];
const RUBY: &[&str] = &[
    "def", "end", "if", "elsif", "else", "unless", "while", "until", "for", "in", "do", "return", "class", "module", "self",
    "nil", "true", "false", "and", "or", "not", "then", "yield", "begin", "rescue", "ensure", "case", "when", "require",
    "attr_reader", "attr_accessor", "private", "public", "lambda", "proc",
];
const SHELL: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case", "esac", "function", "return",
    "local", "export", "readonly", "set", "unset", "exit", "echo", "source", "true", "false",
];
const SQL: &[&str] = &[
    "select", "from", "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "drop", "alter",
    "index", "join", "left", "right", "inner", "outer", "on", "and", "or", "not", "null", "is", "as", "order", "by", "group",
    "having", "limit", "primary", "key", "foreign", "references", "default", "unique", "distinct", "union", "case", "when",
    "then", "else", "end", "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE",
    "TABLE", "DROP", "ALTER", "INDEX", "JOIN", "LEFT", "RIGHT", "INNER", "ON", "AND", "OR", "NOT", "NULL", "IS", "AS",
    "ORDER", "BY", "GROUP", "HAVING", "LIMIT", "PRIMARY", "KEY", "DEFAULT", "UNIQUE", "DISTINCT", "CASE", "WHEN", "THEN",
    "ELSE", "END",
];
const LUA: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or",
    "repeat", "return", "then", "true", "until", "while",
];
const DATA: &[&str] = &["true", "false", "null", "yes", "no", "on", "off"];
const NONE: &[&str] = &[];

fn rules(language: &str) -> Option<Rules> {
    let c = |keywords| Rules { line_comment: &["//"], block_comment: Some(("/*", "*/")), quotes: &['"', '\''], keywords };
    let hash = |keywords| Rules { line_comment: &["#"], block_comment: None, quotes: &['"', '\''], keywords };
    Some(match language {
        "rust" => Rules { line_comment: &["//"], block_comment: Some(("/*", "*/")), quotes: &['"'], keywords: RUST },
        "javascript" | "typescript" | "tsx" | "jsx" | "go" | "astro" | "svelte" => {
            Rules { line_comment: &["//"], block_comment: Some(("/*", "*/")), quotes: &['"', '\'', '`'], keywords: C_LIKE }
        }
        "c" | "cpp" | "csharp" | "java" | "kotlin" | "swift" | "scala" | "zig" | "dart" | "objc" | "proto" | "groovy" => c(C_LIKE),
        "php" => Rules { line_comment: &["//", "#"], block_comment: Some(("/*", "*/")), quotes: &['"', '\''], keywords: C_LIKE },
        "css" | "scss" | "less" => Rules { line_comment: &[], block_comment: Some(("/*", "*/")), quotes: &['"', '\''], keywords: NONE },
        "python" => hash(PYTHON),
        "ruby" | "elixir" | "crystal" => hash(RUBY),
        "bash" | "sh" | "zsh" | "fish" | "make" | "cmake" | "dockerfile" | "powershell" => hash(SHELL),
        "toml" | "yaml" | "ini" | "conf" => hash(DATA),
        "json" => Rules { line_comment: &[], block_comment: None, quotes: &['"'], keywords: DATA },
        "sql" => Rules { line_comment: &["--"], block_comment: Some(("/*", "*/")), quotes: &['\'', '"'], keywords: SQL },
        "lua" => Rules { line_comment: &["--"], block_comment: Some(("--[[", "]]")), quotes: &['"', '\''], keywords: LUA },
        "haskell" => Rules { line_comment: &["--"], block_comment: Some(("{-", "-}")), quotes: &['"'], keywords: NONE },
        "html" | "xml" | "vue" => Rules { line_comment: &[], block_comment: Some(("<!--", "-->")), quotes: &['"', '\''], keywords: NONE },
        _ => return None,
    })
}

/// The language of a file, by its name, as the diff viewer names languages.
pub fn language_of(path: &str) -> &'static str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    match name.as_str() {
        "makefile" | "gnumakefile" => return "make",
        "dockerfile" => return "dockerfile",
        "cmakelists.txt" => return "cmake",
        _ => {}
    }
    match name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or_default() {
        "rs" => "rust",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hxx" | "mm" | "m" => "cpp",
        "cs" => "csharp",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "swift" => "swift",
        "scala" => "scala",
        "zig" => "zig",
        "dart" => "dart",
        "php" => "php",
        "css" | "scss" | "less" => "css",
        "py" | "pyi" => "python",
        "rb" => "ruby",
        "ex" | "exs" => "elixir",
        "sh" | "bash" | "zsh" | "fish" => "bash",
        "ps1" => "powershell",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "ini" | "cfg" | "conf" => "ini",
        "json" | "jsonc" => "json",
        "sql" => "sql",
        "lua" => "lua",
        "hs" => "haskell",
        "html" | "htm" | "xml" | "svg" | "plist" => "html",
        "vue" => "vue",
        "svelte" => "svelte",
        "proto" => "proto",
        _ => "text",
    }
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Coloured byte ranges of `text`, written in `language` (a name from [`language_of`] or the diff viewer's).
pub fn highlight(language: &str, text: &str, palette: &Palette) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(rules) = rules(language) else { return Vec::new() };
    let style = |color| HighlightStyle { color: Some(color), ..HighlightStyle::default() };
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        if let Some(prefix) = rules.line_comment.iter().find(|p| rest.starts_with(**p)) {
            // A `#` inside a word (`a#b`) or right after `$` (`$#`) is no comment.
            let glued = *prefix == "#" && text[..i].chars().next_back().is_some_and(|p| word_char(p) || p == '$');
            if !glued {
                let end = rest.find('\n').map_or(text.len(), |n| i + n);
                out.push((i..end, style(palette.comment)));
                i = end;
                continue;
            }
        }
        if let Some((open, close)) = rules.block_comment.filter(|(open, _)| rest.starts_with(open)) {
            let end = rest[open.len()..].find(close).map_or(text.len(), |n| i + open.len() + n + close.len());
            out.push((i..end, style(palette.comment)));
            i = end;
            continue;
        }
        if rules.quotes.contains(&c) {
            let mut end = i + 1;
            let mut escaped = false;
            for (offset, ch) in text[i + 1..].char_indices() {
                end = i + 1 + offset + ch.len_utf8();
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == c || (ch == '\n' && c != '`') {
                    break;
                }
            }
            out.push((i..end, style(palette.string)));
            i = end;
            continue;
        }
        if word_char(c) {
            let len = rest.find(|ch: char| !word_char(ch)).unwrap_or(rest.len());
            let word = &rest[..len];
            let after_word = text[..i].chars().next_back().is_some_and(word_char);
            if !after_word && word.starts_with(|ch: char| ch.is_ascii_digit()) {
                out.push((i..i + len, style(palette.number)));
            } else if rules.keywords.contains(&word) {
                out.push((i..i + len, style(palette.keyword)));
            }
            i += len;
            continue;
        }
        i += c.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(language: &str, text: &str) -> Vec<(&'static str, String)> {
        let palette = Palette::new(false);
        highlight(language, text, &palette)
            .into_iter()
            .map(|(range, style)| {
                let color = style.color.unwrap();
                let kind = if color == palette.keyword {
                    "keyword"
                } else if color == palette.string {
                    "string"
                } else if color == palette.comment {
                    "comment"
                } else {
                    "number"
                };
                (kind, text[range].to_string())
            })
            .collect()
    }

    #[test]
    fn rust_keywords_strings_numbers_and_comments() {
        assert_eq!(
            kinds("rust", "let x = \"a\\\"b\"; // done\nfn f() -> u8 { 42 }"),
            [
                ("keyword", "let".to_string()),
                ("string", "\"a\\\"b\"".into()),
                ("comment", "// done".into()),
                ("keyword", "fn".into()),
                ("number", "42".into()),
            ]
        );
        assert_eq!(kinds("rust", "'a: loop {}"), [("keyword", "loop".to_string())], "a lifetime is not a string");
    }

    #[test]
    fn block_comments_span_lines_and_hash_comments_need_a_word_break() {
        assert_eq!(kinds("javascript", "/* a\nb */ x"), [("comment", "/* a\nb */".to_string())]);
        assert_eq!(kinds("bash", "echo $# # count"), [("keyword", "echo".to_string()), ("comment", "# count".into())]);
        assert_eq!(kinds("python", "x1 = 2"), [("number", "2".to_string())], "digits inside a name are not a number");
        assert!(kinds("text", "if x").is_empty());
        assert_eq!(kinds("python", "s = 'ünï'"), [("string", "'ünï'".to_string())]);
    }

    #[test]
    fn languages_come_from_the_file_name() {
        assert_eq!(language_of("src/main.rs"), "rust");
        assert_eq!(language_of("/a/Makefile"), "make");
        assert_eq!(language_of("C:\\x\\App.TSX"), "tsx");
        assert_eq!(language_of("notes"), "text");
    }
}
