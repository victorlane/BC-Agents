//! What a native file tab shows for a path (the Tauri app's `preview.ts` / `filekind.ts`): Markdown, plain text or
//! code, an image, or a note with a button that opens the file in its own app (web pages, PDFs, Word, video,
//! spreadsheets). The web view's `preview:` protocol (`app/src-tauri/src/preview.rs`) has no counterpart: the native
//! view reads the file itself and never runs anything in it.

use std::io::Read;
use std::path::{Path, PathBuf};

/// Longer text opens in the default app instead (as `MAX_TEXT` in preview.ts).
pub const MAX_TEXT: u64 = 2 * 1024 * 1024;
/// Images are decoded on the UI side; anything bigger opens in the default app.
pub const MAX_IMAGE: u64 = 30 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Markdown,
    /// Plain text or source code: shown as is, in a monospace font.
    Text,
    Image,
    /// Word-processor documents (`textutil` reads them on macOS).
    Word,
    Html,
    Pdf,
    Media,
    /// Spreadsheets, slides, iWork and archives: no viewer and not worth reading (`cannotShow`).
    Unshown,
    /// Unknown extension: shown as text when its first bytes read as text.
    Other,
}

const MARKDOWN: [&str; 3] = ["md", "markdown", "mdown"];
const IMAGE: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"];
const WORD: [&str; 5] = ["docx", "doc", "rtf", "odt", "wordml"];
const MEDIA: [&str; 9] = ["mp4", "m4v", "mov", "webm", "mp3", "m4a", "aac", "wav", "ogg"];
const UNSHOWN: [&str; 12] = ["xlsx", "xlsm", "xls", "ods", "pptx", "ppt", "odp", "key", "pages", "numbers", "zip", "dmg"];
const TEXT: &[&str] = &[
    "txt", "log", "csv", "tsv", "json", "jsonl", "yaml", "yml", "toml", "ini", "cfg", "conf", "env", "xml", "rs", "ts",
    "tsx", "js", "jsx", "mjs", "cjs", "py", "rb", "go", "java", "kt", "swift", "c", "h", "cc", "cpp", "hpp", "cs", "m",
    "mm", "sh", "bash", "zsh", "fish", "ps1", "psm1", "bat", "cmd", "sql", "css", "scss", "less", "vue", "svelte",
    "lua", "php", "pl", "r", "dart", "scala", "zig", "nix", "gradle", "lock", "diff", "patch", "gitignore", "proto",
    "graphql", "tf", "dockerfile", "makefile", "mk", "cmake", "tex", "rst", "adoc", "org",
];

/// The lower-case extension of the file name (after the last `/` or `\`); empty for none or a dot-file's name.
pub fn extension(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// How a file tab shows `path`, by its extension alone.
pub fn kind_of(path: &str) -> Kind {
    let ext = extension(path);
    let e = ext.as_str();
    if MARKDOWN.contains(&e) {
        Kind::Markdown
    } else if IMAGE.contains(&e) {
        Kind::Image
    } else if WORD.contains(&e) {
        Kind::Word
    } else if e == "html" || e == "htm" {
        Kind::Html
    } else if e == "pdf" {
        Kind::Pdf
    } else if MEDIA.contains(&e) {
        Kind::Media
    } else if UNSHOWN.contains(&e) {
        Kind::Unshown
    } else if TEXT.contains(&e) {
        Kind::Text
    } else {
        Kind::Other
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A clicked terminal target as a path and the line it names: `file://` URLs are turned into paths and a
/// `:line[:col]` suffix (`src/main.rs:12:5`) is taken off. A Windows drive (`C:\x`) is kept.
pub fn split_location(target: &str) -> (String, Option<u32>) {
    let mut path = target.trim().to_string();
    if let Some(rest) = path.strip_prefix("file://") {
        // file:///C:/x on Windows, file:///Users/x elsewhere; a host part (file://localhost/x) is dropped.
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let rest = percent_decode(rest);
        let b = rest.as_bytes();
        path = if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' { rest[1..].to_string() } else { rest };
    }
    let mut line = None;
    // Up to two numeric `:n` parts at the end: the last one alone is a line, two are line and column.
    let mut numbers = Vec::new();
    while numbers.len() < 2 {
        let Some(colon) = path.rfind(':') else { break };
        let tail = &path[colon + 1..];
        // `C:` of a drive is never a line number.
        if colon <= 1 || tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        numbers.push(tail.parse::<u32>().ok());
        path.truncate(colon);
    }
    if let Some(first) = numbers.last() {
        line = *first;
    }
    (path, line)
}

/// What a file tab shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Preview {
    Markdown(String),
    Text(String),
    Image(PathBuf),
    /// A Word-like document as HTML (macOS `textutil`), shown as rich text.
    Html(String),
    Folder,
    /// Nothing to show here: why, for the note beside the "Open" button.
    External(String),
}

/// Whether the first bytes read as text: valid UTF-8 (a character cut at the end is fine) with no NUL bytes.
pub fn looks_like_text(head: &[u8], whole: bool) -> bool {
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => !whole && e.error_len().is_none(),
    }
}

fn read_text(path: &Path, len: u64) -> Result<Option<String>, String> {
    if len > MAX_TEXT {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(len as usize);
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_TEXT + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if bytes.contains(&0) {
        return Ok(None);
    }
    Ok(Some(match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }))
}

fn sniff(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut head = Vec::new();
    if file.take(8192).read_to_end(&mut head).is_err() {
        return false;
    }
    let whole = head.len() < 8192;
    looks_like_text(&head, whole)
}

/// Reads `path` for its tab.
pub fn load(path: &str) -> Result<Preview, String> {
    let p = Path::new(path);
    let meta = std::fs::metadata(p).map_err(|e| format!("Cannot open {path}: {e}"))?;
    if meta.is_dir() {
        return Ok(Preview::Folder);
    }
    let too_big = || Preview::External(format!("The file is {} MB, too large to show here.", meta.len() / 1024 / 1024));
    Ok(match kind_of(path) {
        Kind::Markdown => read_text(p, meta.len())?.map(Preview::Markdown).unwrap_or_else(too_big),
        Kind::Text => read_text(p, meta.len())?.map(Preview::Text).unwrap_or_else(too_big),
        Kind::Other if sniff(p) => read_text(p, meta.len())?.map(Preview::Text).unwrap_or_else(too_big),
        Kind::Other => Preview::External("BC Agents can't show this kind of file.".into()),
        Kind::Image if meta.len() > MAX_IMAGE => too_big(),
        Kind::Image => Preview::Image(p.to_path_buf()),
        Kind::Word if cfg!(target_os = "macos") => match crate::files::docx_preview(path) {
            Ok(html) => Preview::Html(html),
            Err(e) => Preview::External(e),
        },
        Kind::Word => Preview::External("Word documents open in their own app on this system.".into()),
        Kind::Html => Preview::External("Web pages open in the browser.".into()),
        Kind::Pdf => Preview::External("PDFs open in their own app.".into()),
        Kind::Media => Preview::External("Video and audio play in their own app.".into()),
        Kind::Unshown => Preview::External("BC Agents can't show this kind of file.".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_extension() {
        assert_eq!(kind_of("/a/README.md"), Kind::Markdown);
        assert_eq!(kind_of(r"C:\x\main.RS"), Kind::Text);
        assert_eq!(kind_of("shot.PNG"), Kind::Image);
        assert_eq!(kind_of("a.docx"), Kind::Word);
        assert_eq!(kind_of("index.htm"), Kind::Html);
        assert_eq!(kind_of("a.pdf"), Kind::Pdf);
        assert_eq!(kind_of("a.mov"), Kind::Media);
        assert_eq!(kind_of("a.xlsx"), Kind::Unshown);
        assert_eq!(kind_of("/a/.env"), Kind::Other);
        assert_eq!(kind_of("Makefile"), Kind::Other);
        assert_eq!(extension("/a.b/c"), "");
    }

    #[test]
    fn locations_lose_line_suffixes_but_keep_drives() {
        assert_eq!(split_location("src/main.rs:12:5"), ("src/main.rs".into(), Some(12)));
        assert_eq!(split_location("src/main.rs:7"), ("src/main.rs".into(), Some(7)));
        assert_eq!(split_location(r"C:\p\a.rs:3"), (r"C:\p\a.rs".into(), Some(3)));
        assert_eq!(split_location(r"C:\p\a.rs"), (r"C:\p\a.rs".into(), None));
        assert_eq!(split_location("file:///C:/p/a%20b.md"), ("C:/p/a b.md".into(), None));
        assert_eq!(split_location("file:///Users/v/x.txt"), ("/Users/v/x.txt".into(), None));
        assert_eq!(split_location("notes.md"), ("notes.md".into(), None));
    }

    #[test]
    fn loads_text_markdown_and_refuses_binary() {
        let dir = std::env::temp_dir().join(format!("bca-filepreview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let md = dir.join("a.md");
        std::fs::write(&md, "# Title\n\n- x\n").unwrap();
        assert_eq!(load(md.to_str().unwrap()).unwrap(), Preview::Markdown("# Title\n\n- x\n".into()));
        let other = dir.join("NOTES");
        std::fs::write(&other, "plain").unwrap();
        assert_eq!(load(other.to_str().unwrap()).unwrap(), Preview::Text("plain".into()));
        let bin = dir.join("blob.bin");
        std::fs::write(&bin, [0u8, 1, 2, 3]).unwrap();
        assert!(matches!(load(bin.to_str().unwrap()).unwrap(), Preview::External(_)));
        let big = dir.join("big.txt");
        std::fs::write(&big, vec![b'a'; MAX_TEXT as usize + 1]).unwrap();
        assert!(matches!(load(big.to_str().unwrap()).unwrap(), Preview::External(_)));
        assert_eq!(load(dir.to_str().unwrap()).unwrap(), Preview::Folder);
        assert!(load(dir.join("missing.md").to_str().unwrap()).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn text_sniffing_allows_a_cut_character_only_at_the_end_of_a_partial_read() {
        assert!(looks_like_text("héllo".as_bytes(), true));
        assert!(!looks_like_text(b"a\0b", true));
        let cut = &"é".as_bytes()[..1];
        assert!(looks_like_text(cut, false));
        assert!(!looks_like_text(cut, true));
    }
}
