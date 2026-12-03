//! Paths clicked in a terminal: which exist, open them in their default app, read one for the in-app viewer.

use bca::platform::Canonical;
use serde::Serialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// Big enough for screenshots and PDFs, small enough not to stall the window.
const MAX_READ: u64 = 30 * 1024 * 1024;
const MAX_EDIT: usize = 2 * 1024 * 1024;
const MAX_DOCX_PREVIEW: usize = 8 * 1024 * 1024;
/// A dropped file is copied into BC Agents' home, so a stray drag of a disk image does not fill the disk.
const MAX_DROP: usize = 100 * 1024 * 1024;
/// How many names to try before giving up on a temp file or a dropped copy.
const NAME_TRIES: u64 = 1000;

/// Numbers each save's temp file, so saves running at once in this process never share one.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// One lock per real document, held from the "unchanged since loaded" check through the rename, so of two edits
/// made from the same text one lands and the other is told the file changed, rather than both reporting success.
static SAVE_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);

fn save_lock(target: &Path) -> Arc<Mutex<()>> {
    let mut locks = SAVE_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.entry(target.to_path_buf()).or_default().clone()
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Resolved {
    pub path: String,
    pub is_dir: bool,
}

/// `~/x` against `home`, `x` and `./x` against `cwd`; `None` when nothing is there.
pub fn resolve(written: &str, cwd: &str, home: &str) -> Option<Resolved> {
    let full: PathBuf = if written == "~" {
        PathBuf::from(home)
    } else if let Some(rest) = written.strip_prefix("~/") {
        Path::new(home).join(rest)
    } else if written.starts_with('/') {
        PathBuf::from(written)
    } else {
        Path::new(cwd).join(written)
    };
    let real = full.canonical().ok()?;
    let is_dir = real.is_dir();
    Some(Resolved { path: real.to_string_lossy().into_owned(), is_dir })
}

/// A web link, or an existing absolute path, in its default app (`open` decides which).
pub fn open(target: &str) -> Result<(), String> {
    let web = target.starts_with("https://") || target.starts_with("http://");
    if !web && !(Path::new(target).is_absolute() && Path::new(target).exists()) {
        return Err(format!("Cannot open: {target}"));
    }
    let Err(first) = bca::platform::open_target(target) else { return Ok(()) };
    // No app claims this file type (e.g. a .csr, .pem or .log): open text in the default text editor, and show
    // anything else in Finder, rather than leaving the click with LaunchServices' error.
    let path = Path::new(target);
    if web || path.is_dir() {
        return Err(first);
    }
    let fallback = if looks_like_text(path) { bca::platform::open_as_text(target) } else { bca::platform::reveal(target) };
    fallback.map_err(|_| first)
}

/// Whether the start of `path` reads as text: valid UTF-8 (a character cut at the end is fine) with no NUL bytes.
fn looks_like_text(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut head = Vec::new();
    if file.take(8192).read_to_end(&mut head).is_err() || head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(&head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && head.len() == 8192,
    }
}

pub fn read(path: &str) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Cannot read {path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a file"));
    }
    if meta.len() > MAX_READ {
        return Err(format!("The file is {} MB, too large; open it with the default app", meta.len() / 1024 / 1024));
    }
    std::fs::read(path).map_err(|e| format!("Cannot read {path}: {e}"))
}

/// Whether this system previews `path` as a Word document here: macOS every word-processor format (`textutil`),
/// Windows `.docx` (read by `docx_preview`); anything else opens in its own app.
pub fn word_previewable(path: &Path) -> bool {
    match word_format(path) {
        Some(_) if cfg!(target_os = "macos") => true,
        Some("docx") => cfg!(windows),
        _ => false,
    }
}

/// The `textutil -format` name for a word-processor file, by extension (`.rtfd` is a folder, so it is left out).
fn word_format(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    ["docx", "doc", "rtf", "odt", "wordml"].into_iter().find(|f| *f == ext)
}

/// macOS reads Word, RTF and OpenDocument text without launching an editor or writing a converted file beside the source.
pub fn docx_preview(path: &str) -> Result<String, String> {
    let written = Path::new(path);
    let format = match word_format(written) {
        Some(format) if written.is_absolute() => format,
        _ => return Err("Choose a Word, RTF or ODT file by its full path to preview".into()),
    };
    let meta = std::fs::metadata(written).map_err(|e| format!("Cannot read {path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a file"));
    }
    if meta.len() > MAX_READ {
        return Err("The file is over 30 MB; open it with the default app".into());
    }
    if cfg!(windows) {
        return docx_preview_windows(written, format);
    }
    let mut child = bca::platform::command("/usr/bin/textutil")
        .args(["-format", format, "-convert", "html", "-encoding", "UTF-8", "-strip", "-noload", "-nostore", "-stdout", "--"])
        .arg(written)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not build a document preview; open it with the default app: {e}"))?;
    let mut bytes = Vec::new();
    let read = child.stdout.take().unwrap().take((MAX_DOCX_PREVIEW + 1) as u64).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > MAX_DOCX_PREVIEW {
        let _ = child.kill();
        let _ = child.wait();
        return Err(if bytes.len() > MAX_DOCX_PREVIEW {
            "The document preview is too large; open it with the default app".into()
        } else { "Could not read the document preview; open it with the default app".into() });
    }
    let status = child.wait().map_err(|e| format!("Could not build a document preview; open it with the default app: {e}"))?;
    // textutil can report a corrupt document on stderr while returning success with empty stdout.
    if !status.success() || bytes.is_empty() {
        return Err("Cannot preview this document; open it with the default app".into());
    }
    let html = String::from_utf8(bytes).map_err(|_| "Could not decode the document preview text; open it with the default app".to_string())?;
    if !html.contains("<html") || !html.contains("<body") || !html.contains("</html>") {
        return Err("Cannot preview this document; open it with the default app".into());
    }
    Ok(html)
}

/// Windows has no `textutil`: a `.docx` is a zip, and the `tar.exe` Windows 10 and later carry reads zips, so its
/// `word/document.xml` is read to stdout (nothing is written beside the source) and turned into HTML here. Other
/// formats open in their own app.
fn docx_preview_windows(written: &Path, format: &str) -> Result<String, String> {
    if format != "docx" {
        return Err("Only .docx documents are previewed on Windows; open this one with the default app".into());
    }
    let tar = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join(r"System32\tar.exe")).filter(|t| t.is_file());
    let tar = tar.ok_or("Windows' tar.exe is missing; open the document with the default app")?;
    let out = bca::platform::command(&tar)
        .args(["-xOf"])
        .arg(written)
        .arg("word/document.xml")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not build a document preview; open it with the default app: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err("Cannot preview this document; open it with the default app".into());
    }
    if out.stdout.len() > MAX_DOCX_PREVIEW * 4 {
        return Err("The document preview is too large; open it with the default app".into());
    }
    let xml = String::from_utf8(out.stdout).map_err(|_| "Could not decode the document; open it with the default app".to_string())?;
    if !xml.contains("<w:body") {
        return Err("Cannot preview this document; open it with the default app".into());
    }
    let html = docx_xml_html(&xml);
    if html.len() > MAX_DOCX_PREVIEW {
        return Err("The document preview is too large; open it with the default app".into());
    }
    Ok(html)
}

/// A Word document body (`word/document.xml`) as plain HTML: paragraphs, line breaks, tabs and tables with their
/// text, as much as a preview needs. Styling, images and fields are left out.
pub fn docx_xml_html(xml: &str) -> String {
    let mut html = String::from("<html><head><meta charset=\"utf-8\"></head><body>");
    let mut rest = xml;
    let mut in_text = false;
    let mut paragraph = String::new();
    while let Some(start) = rest.find('<') {
        if in_text {
            paragraph.push_str(&xml_text(&rest[..start]));
        }
        let Some(end) = rest[start..].find('>') else { break };
        let tag = &rest[start + 1..start + end];
        rest = &rest[start + end + 1..];
        let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or("");
        let closing = tag.starts_with('/');
        let empty = tag.ends_with('/');
        match (name, closing) {
            ("w:t", false) => in_text = !empty,
            ("w:t", true) => in_text = false,
            ("w:tab", _) => paragraph.push('\t'),
            ("w:br" | "w:cr", _) => paragraph.push_str("<br>"),
            ("w:p", false) if empty => html.push_str("<p></p>"),
            ("w:p", false) => paragraph.clear(),
            ("w:p", true) => {
                html.push_str("<p>");
                html.push_str(&paragraph);
                html.push_str("</p>");
                paragraph.clear();
            }
            ("w:tbl", false) => html.push_str("<table border=\"1\" cellspacing=\"0\" cellpadding=\"4\">"),
            ("w:tbl", true) => html.push_str("</table>"),
            ("w:tr", false) => html.push_str("<tr>"),
            ("w:tr", true) => html.push_str("</tr>"),
            ("w:tc", false) => html.push_str("<td>"),
            ("w:tc", true) => html.push_str("</td>"),
            _ => {}
        }
    }
    html.push_str("</body></html>");
    html
}

/// XML character data as HTML text: entities decoded, then `<`, `>` and `&` escaped again for the page.
fn xml_text(raw: &str) -> String {
    let decoded = raw.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    decoded.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn save_markdown(path: &str, expected: &str, text: &str) -> Result<(), String> {
    let written = Path::new(path);
    if !written.is_absolute() || !is_markdown(written) {
        return Err("Only an open Markdown file can be saved".into());
    }
    if expected.len() > MAX_EDIT || text.len() > MAX_EDIT {
        return Err("The file is over 2 MB; edit it with the default app".into());
    }
    // Follow a link to its target, so an atomic save does not replace the symlink itself.
    let target = written.canonical().map_err(|e| format!("Cannot read {path}: {e}"))?;
    // A link named `.md` must not let the editor overwrite whatever it points at.
    if !is_markdown(&target) {
        return Err("Only an open Markdown file can be saved".into());
    }
    let lock = save_lock(&target);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let meta = std::fs::metadata(&target).map_err(|e| format!("Cannot read {path}: {e}"))?;
    if !meta.is_file() || meta.permissions().readonly() {
        return Err(format!("The file is not writable: {path}"));
    }
    if meta.len() > MAX_EDIT as u64 {
        return Err("The file is over 2 MB; edit it with the default app".into());
    }
    let current = std::fs::read(&target).map_err(|e| format!("Cannot read {path}: {e}"))?;
    if current != expected.as_bytes() {
        return Err("Another program changed the file. Your edits are kept: copy what you need, reload, and merge.".into());
    }
    let (mut file, tmp) = open_temp(&target, TEMP_SEQ.fetch_add(1, Ordering::Relaxed))
        .map_err(|e| format!("Cannot save {path}: {e}"))?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.set_permissions(meta.permissions())?;
        drop(file);
        std::fs::rename(&tmp, &target)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result.map_err(|e| format!("Cannot save {path}: {e}"))
}

fn is_markdown(path: &Path) -> bool {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "md" | "markdown" | "mdown")
}

/// A fresh temp file beside `target`, named by pid and `seq`. A name already taken (another save, or one left by a
/// crash under a reused pid) is skipped for the next number rather than failing the save.
fn open_temp(target: &Path, seq: u64) -> std::io::Result<(std::fs::File, PathBuf)> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut last = None;
    for n in 0..NAME_TRIES {
        let tmp = target.with_file_name(format!(".{name}.bca-{}-{}.tmp", std::process::id(), seq.wrapping_add(n)));
        match options.open(&tmp) {
            Ok(file) => return Ok((file, tmp)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::ErrorKind::AlreadyExists.into()))
}

/// A file dropped onto a terminal: the webview gets its bytes but not its path, so keep a copy in `dir` and hand
/// back that path. The name keeps its stem and extension; spaces and shell characters become `-`, so the path can be
/// typed into a prompt as is.
pub fn save_drop(dir: &Path, name: &str, bytes: &[u8], stamp: u64) -> Result<String, String> {
    if bytes.len() > MAX_DROP {
        return Err(format!("The dropped file is {} MB, over the {} MB limit", bytes.len() / 1024 / 1024, MAX_DROP / 1024 / 1024));
    }
    let base = Path::new(name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let clean: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' })
        .collect();
    let clean = if clean.trim_matches(|c| c == '-' || c == '.').is_empty() { "dropped".to_string() } else { clean };
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    // Two drops of the same name in one second get `{stamp}-{clean}`, then `{stamp}-2-{clean}`, and so on.
    for n in 1..=NAME_TRIES {
        let path = if n == 1 { dir.join(format!("{stamp}-{clean}")) } else { dir.join(format!("{stamp}-{n}-{clean}")) };
        let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Cannot save {}: {e}", path.display())),
        };
        if let Err(e) = file.write_all(bytes) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(format!("Cannot save {}: {e}", path.display()));
        }
        return Ok(path.to_string_lossy().into_owned());
    }
    Err(format!("Cannot save {}: too many files with this name", dir.join(format!("{stamp}-{clean}")).display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_files_are_told_from_binary_ones_for_the_open_fallback() {
        let dir = std::env::temp_dir().join(format!("bca-files-text-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csr = dir.join("developer-id.csr");
        std::fs::write(&csr, "-----BEGIN CERTIFICATE REQUEST-----\nMIIC\n-----END CERTIFICATE REQUEST-----\n").unwrap();
        let bin = dir.join("blob.bin");
        std::fs::write(&bin, [0u8, 1, 2, 255, 0]).unwrap();
        let utf = dir.join("中文.log");
        std::fs::write(&utf, "日志：正常\n").unwrap();
        assert!(looks_like_text(&csr));
        assert!(looks_like_text(&utf));
        assert!(!looks_like_text(&bin));
        assert!(!looks_like_text(&dir.join("missing")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn docx_preview_keeps_chinese_and_tables_without_modifying_the_document() {
        let dir = std::env::temp_dir().join(format!("bca-word-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let package = dir.join("package");
        std::fs::create_dir_all(package.join("word")).unwrap();
        std::fs::create_dir_all(package.join("_rels")).unwrap();
        std::fs::write(package.join("[Content_Types].xml"), r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#).unwrap();
        std::fs::write(package.join("_rels/.rels"), r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#).unwrap();
        std::fs::write(package.join("word/document.xml"), r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>中文报告</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>客户</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>项目</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>甲公司</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>验证结果</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:sectPr/></w:body></w:document>"#).unwrap();
        let document = dir.join("中文 报告（预览）.DOCX");
        let result = bca::platform::command("/usr/bin/zip").args(["-q", "-r"])
            .arg(&document).arg(".").current_dir(&package).output().unwrap();
        assert!(result.status.success() && document.is_file());
        let original = std::fs::read(&document).unwrap();
        let preview = docx_preview(document.to_str().unwrap()).unwrap();
        for text in ["中文报告", "客户", "项目", "甲公司", "验证结果", "<table"] {
            assert!(preview.contains(text), "missing {text}");
        }
        assert_eq!(std::fs::read(&document).unwrap(), original);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_docx_body_becomes_paragraphs_and_tables() {
        let xml = r#"<?xml version="1.0"?><w:document xmlns:w="x"><w:body><w:p><w:r><w:t>中文报告 &amp; plan</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve"> a&lt;b</w:t></w:r></w:p><w:p/><w:tbl><w:tr><w:tc><w:p><w:r><w:t>客户</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:br/><w:t>项目</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:sectPr/></w:body></w:document>"#;
        let html = docx_xml_html(xml);
        assert!(html.starts_with("<html>") && html.ends_with("</body></html>"), "{html}");
        assert!(html.contains("<p>中文报告 &amp; plan\t a&lt;b</p><p></p>"), "{html}");
        assert!(html.contains("<table border=\"1\" cellspacing=\"0\" cellpadding=\"4\"><tr><td><p>客户</p></td><td><p><br>项目</p></td></tr></table>"), "{html}");
    }

    #[test]
    fn word_documents_previewed_here_depend_on_the_system() {
        assert!(word_previewable(Path::new("/a/b.DOCX")) == cfg!(any(target_os = "macos", windows)));
        assert_eq!(word_previewable(Path::new("/a/b.rtf")), cfg!(target_os = "macos"));
        assert!(!word_previewable(Path::new("/a/b.txt")));
    }

    /// A real .docx made with Windows' tar (zip format), previewed without changing it.
    #[cfg(windows)]
    #[test]
    fn windows_previews_a_docx_through_tar() {
        let dir = std::env::temp_dir().join(format!("bca-word-win-{}", std::process::id()));
        let package = dir.join("package");
        std::fs::create_dir_all(package.join("word")).unwrap();
        std::fs::write(package.join("word/document.xml"), r#"<w:document xmlns:w="x"><w:body><w:p><w:r><w:t>Hallo Windows</w:t></w:r></w:p></w:body></w:document>"#).unwrap();
        let document = dir.join("rapport (1).docx");
        let made = bca::platform::command("tar.exe").args(["-a", "-c", "-f"]).arg(&document).arg("word").current_dir(&package).output().unwrap();
        assert!(made.status.success() && document.is_file(), "{}", String::from_utf8_lossy(&made.stderr));
        let original = std::fs::read(&document).unwrap();
        let preview = docx_preview(document.to_str().unwrap()).unwrap();
        assert!(preview.contains("<p>Hallo Windows</p>"), "{preview}");
        assert_eq!(std::fs::read(&document).unwrap(), original);
        let doc = dir.join("old.doc");
        std::fs::write(&doc, "x").unwrap();
        assert!(docx_preview(doc.to_str().unwrap()).unwrap_err().contains("default app"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn docx_preview_rejects_wrong_paths_directories_and_oversized_files() {
        let dir = std::env::temp_dir().join(format!("bca-word-invalid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(docx_preview("relative.docx").is_err());
        assert!(docx_preview(dir.join("missing.docx").to_str().unwrap()).is_err());
        let text = dir.join("document.txt");
        std::fs::write(&text, "plain text").unwrap();
        assert!(docx_preview(text.to_str().unwrap()).is_err());
        let folder = dir.join("directory.docx");
        std::fs::create_dir(&folder).unwrap();
        assert!(docx_preview(folder.to_str().unwrap()).is_err());
        let large = dir.join("large.docx");
        std::fs::File::create(&large).unwrap().set_len(MAX_READ + 1).unwrap();
        assert!(docx_preview(large.to_str().unwrap()).unwrap_err().contains("default app"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn word_preview_reads_rtf_and_doc_through_their_own_textutil_format() {
        let dir = std::env::temp_dir().join(format!("bca-word-formats-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.txt");
        std::fs::write(&source, "旧版文档正文\n第二段").unwrap();
        for format in ["rtf", "doc", "odt"] {
            let document = dir.join(format!("旧 版.{}", format.to_uppercase()));
            let made = bca::platform::command("/usr/bin/textutil").args(["-convert", format, "-output"]).arg(&document).arg(&source).output().unwrap();
            assert!(made.status.success() && document.is_file(), "textutil could not make {format}");
            let original = std::fs::read(&document).unwrap();
            let preview = docx_preview(document.to_str().unwrap()).unwrap();
            assert!(preview.contains("旧版文档正文") && preview.contains("第二段"), "{format}: {preview}");
            assert_eq!(std::fs::read(&document).unwrap(), original);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn word_preview_accepts_only_word_processor_extensions() {
        for (path, format) in [("/a/b.docx", Some("docx")), ("/a/b.DOC", Some("doc")), ("/a/b.rtf", Some("rtf")), ("/a/b.odt", Some("odt")), ("/a/b.wordml", Some("wordml")), ("/a/b.rtfd", None), ("/a/b.xlsx", None), ("/a/doc", None)] {
            assert_eq!(word_format(Path::new(path)), format, "{path}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn docx_preview_rejects_a_corrupt_document_even_when_textutil_exits_successfully() {
        let path = std::env::temp_dir().join(format!("bca-corrupt-word-{}.docx", std::process::id()));
        std::fs::write(&path, b"This is not a Word document.").unwrap();
        assert!(docx_preview(path.to_str().unwrap()).unwrap_err().contains("default app"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn saves_markdown_without_overwriting_a_newer_file() {
        let dir = std::env::temp_dir().join(format!("bca-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notes.MD");
        std::fs::write(&path, "# Original\r\n").unwrap();
        save_markdown(path.to_str().unwrap(), "# Original\r\n", "# Edited\r\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Edited\r\n");
        assert!(save_markdown(path.to_str().unwrap(), "# Original\r\n", "stale edit").unwrap_err().contains("Another program"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Edited\r\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn markdown_save_rejects_partial_oversized_or_non_markdown_files() {
        let dir = std::env::temp_dir().join(format!("bca-edit-limits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("large.md");
        let original = "x".repeat(2 * 1024 * 1024 + 1);
        std::fs::write(&path, &original).unwrap();
        assert!(save_markdown(path.to_str().unwrap(), "x", "partial").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::write(&path, "small").unwrap();
        assert!(save_markdown(path.to_str().unwrap(), "small", &original).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "small");
        let text = dir.join("plain.txt");
        std::fs::write(&text, "text").unwrap();
        assert!(save_markdown(text.to_str().unwrap(), "text", "changed").is_err());
        assert!(save_markdown(dir.join("missing.md").to_str().unwrap(), "", "new").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn markdown_save_preserves_permissions_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("bca-edit-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("real.md");
        std::fs::write(&target, "old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join("link.md");
        symlink(&target, &link).unwrap();
        save_markdown(link.to_str().unwrap(), "old", "new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert!(save_markdown(link.to_str().unwrap(), "new", "no").is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]

    #[cfg_attr(windows, ignore = "expects forward-slash paths")]
    fn dropped_file_keeps_a_typeable_name() {
        let dir = std::env::temp_dir().join(format!("bca-drops-{}", std::process::id()));
        let path = save_drop(&dir, "截屏2026-11-07 23.10.11 (2).png", b"png", 7).unwrap();
        assert_eq!(path, dir.join("7-截屏2026-11-07-23.10.11--2-.png").to_string_lossy());
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
        assert!(save_drop(&dir, "../../etc/x y.txt", b"", 8).unwrap().ends_with("/8-x-y.txt"));
        assert!(save_drop(&dir, "", b"", 9).unwrap().ends_with("/9-dropped"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn markdown_save_refuses_a_md_link_to_a_non_markdown_file() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("bca-edit-link-ext-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("secret.txt");
        std::fs::write(&target, "keep").unwrap();
        let link = dir.join("notes.md");
        symlink(&target, &link).unwrap();
        assert!(save_markdown(link.to_str().unwrap(), "keep", "overwritten").unwrap_err().contains("Markdown"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn markdown_saves_at_once_each_get_their_own_temp_file() {
        let dir = std::env::temp_dir().join(format!("bca-edit-concurrent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.md");
        std::fs::write(&path, "same").unwrap();
        let path = path.to_str().unwrap().to_string();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8).map(|_| {
            let (path, barrier) = (path.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                (0..50).map(|_| save_markdown(&path, "same", "same")).collect::<Vec<_>>()
            })
        }).collect();
        for thread in threads {
            for result in thread.join().unwrap() {
                result.unwrap();
            }
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "same");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp file is left behind");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn different_edits_saved_at_once_never_both_succeed() {
        let dir = std::env::temp_dir().join(format!("bca-edit-race-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("race.md");
        for round in 0..50 {
            std::fs::write(&path, "base").unwrap();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let threads: Vec<_> = ["edit A", "edit B"].into_iter().map(|text| {
                let (path, barrier) = (path.to_str().unwrap().to_string(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    (text, save_markdown(&path, "base", text))
                })
            }).collect();
            let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
            let saved: Vec<_> = results.iter().filter(|(_, r)| r.is_ok()).map(|(t, _)| *t).collect();
            assert_eq!(saved.len(), 1, "round {round}: exactly one edit lands, got {results:?}");
            let refused = results.iter().find(|(_, r)| r.is_err()).unwrap();
            assert!(refused.1.as_ref().unwrap_err().contains("Another program"), "round {round}: {:?}", refused.1);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), saved[0], "round {round}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn markdown_save_steps_past_a_temp_file_left_by_a_crash() {
        let dir = std::env::temp_dir().join(format!("bca-edit-stale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.md");
        std::fs::write(&path, "old").unwrap();
        let target = path.canonical().unwrap();
        let pid = std::process::id();
        // The old fixed name, and the next names this save could pick.
        std::fs::write(target.with_file_name(format!(".doc.md.bca-{pid}.tmp")), "stale").unwrap();
        let next = TEMP_SEQ.load(Ordering::Relaxed);
        for n in next..next + 3 {
            std::fs::write(target.with_file_name(format!(".doc.md.bca-{pid}-{n}.tmp")), "stale").unwrap();
        }
        save_markdown(path.to_str().unwrap(), "old", "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let (_, tmp) = open_temp(&target, next).unwrap();
        assert_eq!(tmp.file_name().unwrap().to_string_lossy(), format!(".doc.md.bca-{pid}-{}.tmp", next + 3));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]

    #[cfg_attr(windows, ignore = "expects forward-slash paths")]
    fn dropped_files_are_size_capped_and_never_overwrite_each_other() {
        let dir = std::env::temp_dir().join(format!("bca-drops-limits-{}", std::process::id()));
        let big = vec![0u8; MAX_DROP + 1];
        assert!(save_drop(&dir, "huge.mov", &big, 1).unwrap_err().contains("MB"));
        assert!(!dir.join("1-huge.mov").exists());
        let first = save_drop(&dir, "a b.txt", b"first", 5).unwrap();
        let second = save_drop(&dir, "a?b.txt", b"second", 5).unwrap();
        assert_ne!(first, second);
        assert!(second.ends_with("/5-2-a-b.txt"), "{second}");
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]

    #[cfg_attr(windows, ignore = "expects forward-slash paths")]
    fn resolves_home_relative_and_absolute_and_drops_missing() {
        let dir = std::env::temp_dir().join(format!("bca-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a.md"), "x").unwrap();
        let real = dir.canonical().unwrap();
        let base = real.to_string_lossy().to_string();
        let file = format!("{base}/sub/a.md");

        assert_eq!(resolve("sub/a.md", &base, "/nowhere"), Some(Resolved { path: file.clone(), is_dir: false }));
        assert_eq!(resolve("./sub/../sub/a.md", &base, "/nowhere"), Some(Resolved { path: file.clone(), is_dir: false }));
        assert_eq!(resolve("~/sub/a.md", "/nowhere", &base), Some(Resolved { path: file.clone(), is_dir: false }));
        assert_eq!(resolve(&file, "/nowhere", "/nowhere"), Some(Resolved { path: file, is_dir: false }));
        assert_eq!(resolve("sub", &base, "/nowhere").map(|r| r.is_dir), Some(true));
        assert_eq!(resolve("sub/missing.md", &base, "/nowhere"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_refuses_relative_missing_and_option_like_targets() {
        assert!(open("relative/a.md").is_err());
        assert!(open("/definitely/not/here.md").is_err());
        assert!(open("-a Calculator").is_err());
    }
}
