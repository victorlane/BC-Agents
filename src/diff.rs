//! A small parser for the unified diffs `git diff` prints: files, their hunks and each line with its old and new
//! line number. `changes` reads turn and branch diffs with it (attribution, review quotes); the app draws diffs with
//! gpui-component's own viewer.

/// What a line of a hunk is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    /// Without its `+`/`-`/` ` marker and line ending.
    pub text: String,
    /// 1-based line number in the old file; `None` for an added line.
    pub old: Option<u32>,
    /// 1-based line number in the new file; `None` for a removed line.
    pub new: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    pub lines: Vec<Line>,
}

impl Hunk {
    /// The texts of its lines of `kind`.
    pub fn texts(&self, kind: Kind) -> impl Iterator<Item = &str> {
        self.lines.iter().filter(move |l| l.kind == kind).map(|l| l.text.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct File {
    /// `None` for an added file.
    pub old_path: Option<String>,
    /// `None` for a deleted file.
    pub new_path: Option<String>,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

impl File {
    /// The path to show: the new one, or the old one of a deleted file.
    pub fn path(&self) -> &str {
        self.new_path.as_deref().or(self.old_path.as_deref()).unwrap_or_default()
    }

    pub fn added(&self) -> u32 {
        self.hunks.iter().map(|h| h.texts(Kind::Added).count() as u32).sum()
    }

    pub fn removed(&self) -> u32 {
        self.hunks.iter().map(|h| h.texts(Kind::Removed).count() as u32).sum()
    }
}

/// A path as git writes it: C-quoted (`"a/\303\244 b"`) when it has unusual characters.
fn unquote(raw: &str) -> String {
    let Some(inner) = raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) else { return raw.to_string() };
    let mut bytes = Vec::with_capacity(inner.len());
    let mut chars = inner.bytes().peekable();
    while let Some(b) = chars.next() {
        if b != b'\\' {
            bytes.push(b);
            continue;
        }
        match chars.next() {
            Some(b'n') => bytes.push(b'\n'),
            Some(b't') => bytes.push(b'\t'),
            Some(b'r') => bytes.push(b'\r'),
            Some(b'a') => bytes.push(7),
            Some(b'b') => bytes.push(8),
            Some(b'f') => bytes.push(12),
            Some(b'v') => bytes.push(11),
            Some(d @ b'0'..=b'7') => {
                let mut value = u32::from(d - b'0');
                for _ in 0..2 {
                    match chars.peek() {
                        Some(&n @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(n - b'0');
                            chars.next();
                        }
                        _ => break,
                    }
                }
                bytes.push(value as u8);
            }
            Some(other) => bytes.push(other),
            None => bytes.push(b'\\'),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A `---`/`+++` path without its `a/`/`b/` prefix; `None` for `/dev/null`.
fn side_path(raw: &str) -> Option<String> {
    let raw = raw.split('\t').next().unwrap_or(raw);
    let path = unquote(raw);
    if path == "/dev/null" {
        return None;
    }
    Some(path.strip_prefix("a/").or_else(|| path.strip_prefix("b/")).unwrap_or(&path).to_string())
}

/// The two paths of `diff --git a/X b/Y` when they are the same (the only case that splits without doubt).
fn git_line_paths(rest: &str) -> Option<String> {
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find("\" ")? + 1;
        return side_path(&rest[..=end]);
    }
    let half = rest.len().checked_sub(1)? / 2;
    let (a, b) = (rest.get(..half)?, rest.get(half + 1..)?);
    (rest.as_bytes().get(half) == Some(&b' ') && a.strip_prefix("a/")? == b.strip_prefix("b/")?).then(|| a[2..].to_string())
}

/// `-a,b +c,d` of a hunk header; a missing count is 1.
fn hunk_header(line: &str) -> Option<Hunk> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |r: &str| -> Option<(u32, u32)> {
        match r.split_once(',') {
            Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let ((old_start, old_len), (new_start, new_len)) = (range(old)?, range(new)?);
    Some(Hunk { old_start, old_len, new_start, new_len, lines: Vec::new() })
}

/// Every file of `patch`, in order. Lines that fit no file or hunk are skipped.
pub fn parse(patch: &str) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    // Lines the current hunk still has on each side.
    let (mut old_left, mut new_left) = (0u32, 0u32);
    let (mut old_no, mut new_no) = (0u32, 0u32);
    for line in patch.lines() {
        let in_hunk = old_left > 0 || new_left > 0;
        let content = match line.as_bytes().first() {
            _ if !in_hunk => None,
            Some(b'+') => Some((Kind::Added, &line[1..])),
            Some(b'-') => Some((Kind::Removed, &line[1..])),
            Some(b' ') => Some((Kind::Context, &line[1..])),
            // An empty context line some tools write without its space.
            None => Some((Kind::Context, "")),
            Some(b'\\') => continue,
            // The hunk was shorter than its header said: this line starts what follows.
            _ => {
                (old_left, new_left) = (0, 0);
                None
            }
        };
        if let Some((kind, text)) = content {
            let Some(hunk) = files.last_mut().and_then(|f| f.hunks.last_mut()) else { continue };
            let (old, new) = match kind {
                Kind::Added => (None, Some(new_no)),
                Kind::Removed => (Some(old_no), None),
                Kind::Context => (Some(old_no), Some(new_no)),
            };
            if old.is_some() {
                old_no += 1;
                old_left = old_left.saturating_sub(1);
            }
            if new.is_some() {
                new_no += 1;
                new_left = new_left.saturating_sub(1);
            }
            hunk.lines.push(Line { kind, text: text.to_string(), old, new });
            continue;
        }
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = git_line_paths(rest);
            files.push(File { old_path: path.clone(), new_path: path, ..File::default() });
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        if let Some(hunk) = hunk_header(line) {
            (old_left, new_left) = (hunk.old_len, hunk.new_len);
            // A side of length 0 names the line before the change.
            old_no = if hunk.old_len == 0 { hunk.old_start + 1 } else { hunk.old_start };
            new_no = if hunk.new_len == 0 { hunk.new_start + 1 } else { hunk.new_start };
            file.hunks.push(hunk);
        } else if let Some(p) = line.strip_prefix("--- ") {
            file.old_path = side_path(p);
        } else if let Some(p) = line.strip_prefix("+++ ") {
            file.new_path = side_path(p);
        } else if let Some(p) = line.strip_prefix("rename from ").or_else(|| line.strip_prefix("copy from ")) {
            file.old_path = Some(unquote(p));
        } else if let Some(p) = line.strip_prefix("rename to ").or_else(|| line.strip_prefix("copy to ")) {
            file.new_path = Some(unquote(p));
        } else if line.starts_with("new file mode") {
            file.old_path = None;
        } else if line.starts_with("deleted file mode") {
            file.new_path = None;
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.binary = true;
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,4 +1,5 @@ fn top() {
 fn a() {}
-fn b() {}
+fn b() { c() }
+fn c() {}

 fn d() {}
@@ -10,2 +11,0 @@
-gone
-too
diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+hello
\\ No newline at end of file
diff --git a/old.txt b/old.txt
deleted file mode 100644
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/img.png b/img.png
index 4444444..5555555 100644
Binary files a/img.png and b/img.png differ
diff --git a/from.rs b/to.rs
similarity index 90%
rename from from.rs
rename to to.rs
diff --git \"a/\\303\\244 x.txt\" \"b/\\303\\244 x.txt\"
--- \"a/\\303\\244 x.txt\"
+++ \"b/\\303\\244 x.txt\"
@@ -1 +1 @@
-a
+b
";

    #[test]
    fn files_hunks_and_line_numbers() {
        let files = parse(PATCH);
        let paths: Vec<_> = files.iter().map(|f| (f.old_path.as_deref(), f.new_path.as_deref())).collect();
        assert_eq!(
            paths,
            [
                (Some("src/lib.rs"), Some("src/lib.rs")),
                (None, Some("new.txt")),
                (Some("old.txt"), None),
                (Some("img.png"), Some("img.png")),
                (Some("from.rs"), Some("to.rs")),
                (Some("ä x.txt"), Some("ä x.txt")),
            ]
        );
        let lib = &files[0];
        assert_eq!((lib.added(), lib.removed()), (2, 3));
        assert_eq!(lib.hunks.len(), 2);
        let first = &lib.hunks[0];
        assert_eq!((first.old_start, first.old_len, first.new_start, first.new_len), (1, 4, 1, 5));
        let numbered: Vec<_> = first.lines.iter().map(|l| (l.kind, l.old, l.new, l.text.as_str())).collect();
        assert_eq!(
            numbered,
            [
                (Kind::Context, Some(1), Some(1), "fn a() {}"),
                (Kind::Removed, Some(2), None, "fn b() {}"),
                (Kind::Added, None, Some(2), "fn b() { c() }"),
                (Kind::Added, None, Some(3), "fn c() {}"),
                (Kind::Context, Some(3), Some(4), ""),
                (Kind::Context, Some(4), Some(5), "fn d() {}"),
            ]
        );
        let removed: Vec<_> = lib.hunks[1].lines.iter().map(|l| (l.old, l.new)).collect();
        assert_eq!(removed, [(Some(10), None), (Some(11), None)]);
        assert_eq!(files[1].hunks[0].lines, [Line { kind: Kind::Added, text: "hello".into(), old: None, new: Some(1) }]);
        assert_eq!(files[2].removed(), 1);
        assert!(files[3].binary && files[3].hunks.is_empty());
        assert_eq!(files[4].path(), "to.rs");
    }

    #[test]
    fn a_content_line_that_looks_like_a_header_stays_content() {
        let patch = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n--- a/y\n+diff --git a/z b/z\n context\n";
        let files = parse(patch);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path(), "x");
        let texts: Vec<_> = files[0].hunks[0].lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["-- a/y", "diff --git a/z b/z", "context"]);
    }

    #[test]
    fn paths_with_spaces_split_only_when_both_sides_agree() {
        assert_eq!(git_line_paths("a/one two b/one two").as_deref(), Some("one two"));
        assert_eq!(git_line_paths("a/x b/y"), None);
        assert_eq!(unquote("\"tab\\there\""), "tab\there");
    }

    #[test]
    fn empty_input_has_no_files() {
        assert!(parse("").is_empty());
        assert!(parse("not a diff\n").is_empty());
    }
}
