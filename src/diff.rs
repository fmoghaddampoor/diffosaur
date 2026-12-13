//! A small, dependency-free unified-diff parser.
//!
//! Handles the output of `git diff` and of the GitHub compare API with
//! `Accept: application/vnd.github.diff`: multiple files, hunks, added /
//! removed / context lines, `\ No newline at end of file`, new/deleted/
//! renamed files, mode changes and binary files.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// 1-based line number in the base (old) version, if any.
    pub old_no: Option<u32>,
    /// 1-based line number in the head (new) version, if any.
    pub new_no: Option<u32>,
    /// Line content without the leading `+`/`-`/` ` marker.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    /// Text after the closing `@@` (usually the enclosing function/context).
    pub section: String,
    pub lines: Vec<DiffLine>,
}

impl Hunk {
    pub fn header(&self) -> String {
        let mut s = format!(
            "@@ -{},{} +{},{} @@",
            self.old_start, self.old_count, self.new_start, self.new_count
        );
        if !self.section.is_empty() {
            s.push(' ');
            s.push_str(&self.section);
        }
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub status: FileStatus,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    /// Path to display (new path unless the file was deleted).
    pub fn display_path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("(unknown)")
    }

    pub fn additions(&self) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == LineKind::Added)
            .count()
    }

    pub fn deletions(&self) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == LineKind::Removed)
            .count()
    }

    /// Unchanged lines shown as context inside the hunks. (Lines
    /// outside the hunks are not in the diff, so this is not the
    /// file's total unchanged count.)
    pub fn context_lines(&self) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == LineKind::Context)
            .count()
    }

    pub fn is_markdown(&self) -> bool {
        let p = self.display_path().to_ascii_lowercase();
        p.ends_with(".md") || p.ends_with(".markdown")
    }

    pub fn is_image(&self) -> bool {
        let p = self.display_path().to_ascii_lowercase();
        [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
            .iter()
            .any(|ext| p.ends_with(ext))
    }

    /// Reconstruct the head-side content visible in the hunks
    /// (context + added lines). Parts of the file outside the hunks are
    /// not present in a diff, so callers must label this accordingly.
    /// Hunks are separated by a `…` marker line.
    /// Reconstruct the base-side content visible in the hunks
    /// (context + removed lines), for whole-file view of a deleted
    /// file in a sample/patch diff. Same caveat as
    /// `head_content_from_hunks`: outside the hunks is unknown.
    pub fn base_content_from_hunks(&self) -> String {
        let mut out = String::new();
        for (i, hunk) in self.hunks.iter().enumerate() {
            if i > 0 {
                out.push_str("\n\u{2026}\n");
            }
            for line in &hunk.lines {
                if line.kind != LineKind::Added {
                    out.push_str(&line.text);
                    out.push('\n');
                }
            }
        }
        out
    }

    pub fn head_content_from_hunks(&self) -> String {
        let mut out = String::new();
        for (i, hunk) in self.hunks.iter().enumerate() {
            if i > 0 {
                out.push_str("\n…\n");
            }
            for line in &hunk.lines {
                if line.kind != LineKind::Removed {
                    out.push_str(&line.text);
                    out.push('\n');
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDiff {
    pub files: Vec<FileDiff>,
}

impl ParsedDiff {
    pub fn total_additions(&self) -> usize {
        self.files.iter().map(FileDiff::additions).sum()
    }
    pub fn total_deletions(&self) -> usize {
        self.files.iter().map(FileDiff::deletions).sum()
    }
}

/// One commit between base and head (like Azure DevOps' commits tab).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    /// Full commit hash/id (used to load the single-commit diff).
    pub hash: String,
    pub short_hash: String,
    /// Parent commit hashes, first parent first (empty = root commit).
    pub parents: Vec<String>,
    pub author: String,
    /// ISO-ish date string (`YYYY-MM-DD` locally, full timestamp from GitHub).
    pub date: String,
    pub subject: String,
}

/// Strip a leading `a/` or `b/` prefix and surrounding quotes from a
/// diff path; `/dev/null` becomes `None`.
fn clean_path(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw == "/dev/null" {
        return None;
    }
    let unquoted = raw
        .strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .unwrap_or(raw);
    let stripped = unquoted
        .strip_prefix("a/")
        .or_else(|| unquoted.strip_prefix("b/"))
        .unwrap_or(unquoted);
    Some(stripped.to_owned())
}

/// Parse `@@ -a,b +c,d @@ section` (counts optional, default 1).
fn parse_hunk_header(line: &str) -> Option<Hunk> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, section) = match rest.split_once(" @@") {
        Some((r, s)) => (r, s.trim().to_owned()),
        None => (rest.trim_end_matches("@@").trim(), String::new()),
    };
    let mut old = None;
    let mut new = None;
    for part in ranges.split_whitespace() {
        let (sign, nums) = part.split_at(1);
        let (start, count) = match nums.split_once(',') {
            Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
            None => (nums.parse().ok()?, 1),
        };
        match sign {
            "-" => old = Some((start, count)),
            "+" => new = Some((start, count)),
            _ => return None,
        }
    }
    let (old_start, old_count) = old?;
    let (new_start, new_count) = new?;
    Some(Hunk {
        old_start,
        old_count,
        new_start,
        new_count,
        section,
        lines: Vec::new(),
    })
}

pub fn parse_unified_diff(input: &str) -> ParsedDiff {
    let mut parsed = ParsedDiff::default();
    let mut current: Option<FileDiff> = None;
    // Next old/new line numbers inside the current hunk.
    let mut old_no = 0u32;
    let mut new_no = 0u32;
    let mut in_hunk = false;

    let finish_file = |parsed: &mut ParsedDiff, current: &mut Option<FileDiff>| {
        if let Some(f) = current.take() {
            parsed.files.push(f);
        }
    };

    for raw_line in input.lines() {
        if let Some(rest) = raw_line.strip_prefix("diff --git ") {
            finish_file(&mut parsed, &mut current);
            in_hunk = false;
            // `diff --git a/path b/path` — paths may contain spaces, so this
            // is only a fallback; `---`/`+++` lines below are authoritative.
            let mut old_path = None;
            let mut new_path = None;
            if let Some(idx) = rest.find(" b/") {
                old_path = clean_path(&rest[..idx]);
                new_path = clean_path(&rest[idx + 1..]);
            }
            current = Some(FileDiff {
                old_path,
                new_path,
                status: FileStatus::Modified,
                binary: false,
                hunks: Vec::new(),
            });
            continue;
        }

        // A diff without `diff --git` headers (plain `diff -u` output).
        if current.is_none() && raw_line.starts_with("--- ") {
            current = Some(FileDiff {
                old_path: None,
                new_path: None,
                status: FileStatus::Modified,
                binary: false,
                hunks: Vec::new(),
            });
        }
        let Some(file) = current.as_mut() else {
            continue;
        };

        if !in_hunk {
            if let Some(p) = raw_line.strip_prefix("--- ") {
                // `--- a/path\t<timestamp>` in plain diffs: drop the tab part.
                let p = p.split('\t').next().unwrap_or(p);
                file.old_path = clean_path(p);
                if file.old_path.is_none() {
                    file.status = FileStatus::Added;
                }
                continue;
            }
            if let Some(p) = raw_line.strip_prefix("+++ ") {
                let p = p.split('\t').next().unwrap_or(p);
                file.new_path = clean_path(p);
                if file.new_path.is_none() {
                    file.status = FileStatus::Deleted;
                }
                continue;
            }
            if raw_line.starts_with("new file") {
                file.status = FileStatus::Added;
                continue;
            }
            if raw_line.starts_with("deleted file") {
                file.status = FileStatus::Deleted;
                continue;
            }
            if let Some(p) = raw_line.strip_prefix("rename from ") {
                file.status = FileStatus::Renamed;
                file.old_path = Some(p.trim().to_owned());
                continue;
            }
            if let Some(p) = raw_line.strip_prefix("rename to ") {
                file.status = FileStatus::Renamed;
                file.new_path = Some(p.trim().to_owned());
                continue;
            }
            if raw_line.starts_with("Binary files ") || raw_line.starts_with("GIT binary patch") {
                file.binary = true;
                continue;
            }
            if raw_line.starts_with("@@ ") || raw_line == "@@" {
                if let Some(hunk) = parse_hunk_header(raw_line) {
                    old_no = hunk.old_start;
                    new_no = hunk.new_start;
                    file.hunks.push(hunk);
                    in_hunk = true;
                }
                continue;
            }
            // index / old mode / new mode / similarity / etc.: ignore.
            continue;
        }

        // Inside a hunk.
        if raw_line.starts_with("@@ ") {
            if let Some(hunk) = parse_hunk_header(raw_line) {
                old_no = hunk.old_start;
                new_no = hunk.new_start;
                file.hunks.push(hunk);
            }
            continue;
        }
        if raw_line.starts_with('\\') {
            // `\ No newline at end of file`
            continue;
        }
        let (kind, text) = if let Some(t) = raw_line.strip_prefix('+') {
            (LineKind::Added, t)
        } else if let Some(t) = raw_line.strip_prefix('-') {
            (LineKind::Removed, t)
        } else if let Some(t) = raw_line.strip_prefix(' ') {
            (LineKind::Context, t)
        } else if raw_line.is_empty() {
            // Some tools emit a bare empty line for an empty context line.
            (LineKind::Context, "")
        } else {
            // Unexpected line: the hunk is over (e.g. next file header
            // without `diff --git`, handled on the next iterations).
            in_hunk = false;
            if raw_line.starts_with("--- ") {
                finish_file(&mut parsed, &mut current);
                current = Some(FileDiff {
                    old_path: clean_path(raw_line[4..].split('\t').next().unwrap_or("")),
                    new_path: None,
                    status: FileStatus::Modified,
                    binary: false,
                    hunks: Vec::new(),
                });
            }
            continue;
        };

        let line = DiffLine {
            kind,
            old_no: (kind != LineKind::Added).then_some(old_no),
            new_no: (kind != LineKind::Removed).then_some(new_no),
            text: text.to_owned(),
        };
        if kind != LineKind::Added {
            old_no += 1;
        }
        if kind != LineKind::Removed {
            new_no += 1;
        }
        if let Some(hunk) = file.hunks.last_mut() {
            hunk.lines.push(line);
        }
    }
    finish_file(&mut parsed, &mut current);
    parsed
}

/// Pair lines of a hunk for side-by-side rendering: context lines appear on
/// both sides; a run of removed lines is zipped with the following run of
/// added lines (the shorter side is padded with `None`).
pub fn pair_hunk_lines(hunk: &Hunk) -> Vec<(Option<&DiffLine>, Option<&DiffLine>)> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < hunk.lines.len() {
        match hunk.lines[i].kind {
            LineKind::Context => {
                rows.push((Some(&hunk.lines[i]), Some(&hunk.lines[i])));
                i += 1;
            }
            LineKind::Removed | LineKind::Added => {
                let start = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Removed {
                    i += 1;
                }
                let removed = &hunk.lines[start..i];
                let add_start = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Added {
                    i += 1;
                }
                let added = &hunk.lines[add_start..i];
                for j in 0..removed.len().max(added.len()) {
                    rows.push((removed.get(j), added.get(j)));
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,4 +1,5 @@ fn main() {
 fn main() {
-    println!(\"hello\");
+    println!(\"hello, world\");
+    println!(\"again\");
 }
 // end
diff --git a/README.md b/README.md
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/README.md
@@ -0,0 +1,2 @@
+# Title
+Some **bold** text.
diff --git a/old.txt b/old.txt
deleted file mode 100644
index 4444444..0000000
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-gone
\\ No newline at end of file
diff --git a/assets/logo.png b/assets/logo.png
index 5555555..6666666 100644
Binary files a/assets/logo.png and b/assets/logo.png differ
";

    #[test]
    fn parses_files_hunks_and_line_numbers() {
        let diff = parse_unified_diff(SAMPLE);
        assert_eq!(diff.files.len(), 4);

        let main = &diff.files[0];
        assert_eq!(main.display_path(), "src/main.rs");
        assert_eq!(main.status, FileStatus::Modified);
        assert_eq!(main.additions(), 2);
        assert_eq!(main.deletions(), 1);
        let lines = &main.hunks[0].lines;
        assert_eq!(lines[0].kind, LineKind::Context);
        assert_eq!((lines[0].old_no, lines[0].new_no), (Some(1), Some(1)));
        assert_eq!(lines[1].kind, LineKind::Removed);
        assert_eq!((lines[1].old_no, lines[1].new_no), (Some(2), None));
        assert_eq!(lines[2].kind, LineKind::Added);
        assert_eq!((lines[2].old_no, lines[2].new_no), (None, Some(2)));
        assert_eq!(lines[3].new_no, Some(3));
        assert_eq!(lines[4].old_no, Some(3));
        assert_eq!(lines[4].new_no, Some(4));
        assert_eq!(main.hunks[0].section, "fn main() {");
    }

    #[test]
    fn parses_added_deleted_and_binary_files() {
        let diff = parse_unified_diff(SAMPLE);
        assert_eq!(diff.files[1].status, FileStatus::Added);
        assert!(diff.files[1].is_markdown());
        assert_eq!(diff.files[1].old_path, None);
        assert_eq!(diff.files[2].status, FileStatus::Deleted);
        assert_eq!(diff.files[2].display_path(), "old.txt");
        assert!(diff.files[3].binary);
        assert!(diff.files[3].is_image());
        assert_eq!(diff.total_additions(), 4);
        assert_eq!(diff.total_deletions(), 2);
    }

    #[test]
    fn reconstructs_head_content() {
        let diff = parse_unified_diff(SAMPLE);
        assert_eq!(
            diff.files[1].head_content_from_hunks(),
            "# Title\nSome **bold** text.\n"
        );
        assert!(!diff.files[0]
            .head_content_from_hunks()
            .contains("println!(\"hello\");"));
    }

    #[test]
    fn reconstructs_base_content_for_deleted_file() {
        let diff = parse_unified_diff(SAMPLE);
        assert_eq!(diff.files[2].base_content_from_hunks(), "gone\n");
        assert_eq!(diff.files[2].head_content_from_hunks(), "");
    }

    #[test]
    fn pairs_lines_for_split_view() {
        let diff = parse_unified_diff(SAMPLE);
        let rows = pair_hunk_lines(&diff.files[0].hunks[0]);
        // context, (removed,added), (None,added), context, context
        assert_eq!(rows.len(), 5);
        assert!(rows[1].0.is_some() && rows[1].1.is_some());
        assert!(rows[2].0.is_none() && rows[2].1.is_some());
    }

    #[test]
    fn empty_and_garbage_input() {
        assert!(parse_unified_diff("").files.is_empty());
        assert!(parse_unified_diff("not a diff\nat all\n").files.is_empty());
    }

    #[test]
    fn plain_unified_diff_without_git_headers() {
        let text = "--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-old\n+new\n";
        let diff = parse_unified_diff(text);
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].display_path(), "x.txt");
        assert_eq!(diff.files[0].additions(), 1);
    }

    #[test]
    fn parses_two_files_with_50k_changed_lines_each() {
        // Stress: 2 files, every one of 50,000 lines changed.
        let mut text = String::new();
        for name in ["big_a.rs", "big_b.rs"] {
            text.push_str(&format!(
                "diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1,50000 +1,50000 @@\n"
            ));
            for i in 0..50_000 {
                text.push_str(&format!("-fn line_{i}() {{ println!(\"old {i}\"); }}\n"));
            }
            for i in 0..50_000 {
                text.push_str(&format!("+fn line_{i}() {{ println!(\"new {i}\"); }}\n"));
            }
        }
        let diff = parse_unified_diff(&text);
        assert_eq!(diff.files.len(), 2);
        assert_eq!(diff.total_additions(), 100_000);
        assert_eq!(diff.total_deletions(), 100_000);
        assert_eq!(diff.files[0].hunks[0].lines.len(), 100_000);
    }

    #[test]
    fn parses_10k_changed_files() {
        // Stress: 10,000 files with a one-line change each.
        let mut text = String::new();
        for i in 0..10_000 {
            text.push_str(&format!(
                "diff --git a/dir{:03}/file{:03}.txt b/dir{:03}/file{:03}.txt\n--- a/dir{:03}/file{:03}.txt\n+++ b/dir{:03}/file{:03}.txt\n@@ -1,2 +1,2 @@\n hello\n-world\n+Diffosaur\n",
                i / 100, i % 100, i / 100, i % 100, i / 100, i % 100, i / 100, i % 100
            ));
        }
        let diff = parse_unified_diff(&text);
        assert_eq!(diff.files.len(), 10_000);
        assert_eq!(diff.total_additions(), 10_000);
        assert_eq!(diff.total_deletions(), 10_000);
        assert_eq!(diff.files[9_999].display_path(), "dir099/file099.txt");
    }
}
