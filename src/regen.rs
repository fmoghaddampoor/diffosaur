//! Uniform context expansion and ignore-whitespace for every provider.
//!
//! The displayed diff is *derived* from a retained source (the file list
//! a provider reported, plus its original hunks when known) and, when
//! available, the fetched base/head file contents:
//!
//! - With contents, hunks are regenerated locally with `similar` at the
//!   chosen context radius, and with `WhitespaceMode::IgnoreAll`
//!   (git `-w` semantics) when whitespace is hidden. This is the one
//!   regeneration path shared by GitHub, GitLab and Azure DevOps (and
//!   the CLI/MCP summary), so context 3/10/25 and whitespace behave the
//!   same everywhere, including single-commit views.
//! - Without contents (sample/patch diffs, or while contents are still
//!   loading / a fetch failed), the provider hunks themselves are
//!   transformed: each hunk's old/new line sequences are re-diffed with
//!   the same settings. That trims context and hides whitespace-only
//!   changes with correct `+`/`-` stats, but it cannot invent context
//!   lines the provider never sent.
//!
//! Derivation runs only when the source, the settings or the fetched
//! contents change — never per frame — and the virtualized row list is
//! rebuilt from the derived diff exactly as before.

use std::collections::HashMap;

use crate::diff::{DiffLine, FileDiff, FileStatus, Hunk, LineKind, ParsedDiff};

/// Context lines + hide-whitespace, as chosen in Settings > Diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffSettings {
    pub context_lines: usize,
    pub ignore_whitespace: bool,
}

impl Default for DiffSettings {
    fn default() -> Self {
        Self {
            context_lines: 3,
            ignore_whitespace: false,
        }
    }
}

impl DiffSettings {
    /// Whether these settings need base/head contents to be honoured
    /// exactly. The provider default (3 context lines, whitespace
    /// shown) is served straight from the provider diff, so a plain
    /// compare never pays for per-file content fetches; expanding
    /// context or hiding whitespace fetches contents once and caches
    /// them for every later toggle.
    pub fn needs_contents(&self) -> bool {
        self.context_lines > 3 || self.ignore_whitespace
    }
}

/// One changed file as the provider reported it, without its hunks.
/// Retained (cheap: paths + status) so the display can be re-derived
/// when settings change or contents arrive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub status: FileStatus,
    pub binary: bool,
    /// The provider diff carried hunks for this file. Distinguishes a
    /// whitespace-only edit (hidden under ignore-whitespace, like
    /// `git diff -w`) from a mode-only change (kept, no hunks).
    pub had_hunks: bool,
}

impl SourceFile {
    pub fn from_file(file: &FileDiff) -> Self {
        Self {
            old_path: file.old_path.clone(),
            new_path: file.new_path.clone(),
            status: file.status,
            binary: file.binary,
            had_hunks: !file.hunks.is_empty(),
        }
    }

    pub fn display_path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("(unknown)")
    }

    pub fn is_image(&self) -> bool {
        let p = self.display_path().to_ascii_lowercase();
        [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
            .iter()
            .any(|ext| p.ends_with(ext))
    }

    /// Which sides' contents regeneration needs. Binary/image files
    /// keep their provider entry; added files have no base side,
    /// deleted files no head side, and a root commit (`has_base`
    /// false) has no base side at all.
    pub fn needed_sides(&self, has_base: bool) -> (bool, bool) {
        if self.binary || self.is_image() {
            return (false, false);
        }
        match self.status {
            FileStatus::Added => (false, true),
            FileStatus::Deleted => (has_base, false),
            FileStatus::Modified | FileStatus::Renamed => (has_base, true),
        }
    }
}

/// Fetched base/head contents for one source file. `None` = not
/// fetched (yet, or not needed); `Some(Err(..))` = fetch failed, so
/// derivation falls back to the provider hunks for this file and the
/// failure is not retried on every toggle.
#[derive(Debug, Clone, Default)]
pub struct FileContents {
    pub base: Option<Result<Vec<u8>, String>>,
    pub head: Option<Result<Vec<u8>, String>>,
}

impl FileContents {
    /// Every needed side has been fetched (successfully or not).
    pub fn is_complete(&self, file: &SourceFile, has_base: bool) -> bool {
        let (need_base, need_head) = file.needed_sides(has_base);
        (!need_base || self.base.is_some()) && (!need_head || self.head.is_some())
    }

    /// Every needed side fetched successfully: regeneration can run.
    /// Files needing no contents (binary/image) are trivially usable.
    pub fn is_usable(&self, file: &SourceFile, has_base: bool) -> bool {
        let (need_base, need_head) = file.needed_sides(has_base);
        (!need_base || matches!(self.base, Some(Ok(_))))
            && (!need_head || matches!(self.head, Some(Ok(_))))
    }

    fn side_text(side: &Option<Result<Vec<u8>, String>>) -> String {
        match side {
            Some(Ok(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
            _ => String::new(),
        }
    }
}

/// Derive the displayed diff (and, for each displayed file, its index
/// in `source`) from the source file list, the original provider diff
/// when known, and whatever contents have been fetched so far.
///
/// Files whose changes are whitespace-only disappear under
/// ignore-whitespace when they are plain modifications — exactly like
/// `git diff -w` omitting them — while added/deleted/renamed/binary
/// files stay (renames and mode changes show as no-textual-change).
/// Stats are whatever the derived hunks say, so `+`/`-` counts always
/// match what is on screen.
pub fn derive_display(
    source: &[SourceFile],
    original: Option<&ParsedDiff>,
    contents: &HashMap<usize, FileContents>,
    has_base: bool,
    settings: DiffSettings,
) -> (ParsedDiff, Vec<usize>) {
    let mut files = Vec::with_capacity(source.len());
    let mut mapping = Vec::with_capacity(source.len());
    for (index, file) in source.iter().enumerate() {
        let fetched = contents.get(&index);
        let mut binary = file.binary;
        let hunks = if file.binary || file.is_image() {
            Vec::new()
        } else if let Some(fetched) = fetched.filter(|c| c.is_usable(file, has_base)) {
            let base = FileContents::side_text(&fetched.base);
            let head = FileContents::side_text(&fetched.head);
            if base.contains('\0') || head.contains('\0') {
                // Provider called it text, contents say binary.
                binary = true;
                Vec::new()
            } else {
                regenerate_hunks(&base, &head, settings)
            }
        } else if let Some(original_file) = original.and_then(|o| o.files.get(index)) {
            transform_hunks(original_file, settings)
        } else {
            Vec::new()
        };
        if settings.ignore_whitespace
            && file.status == FileStatus::Modified
            && file.had_hunks
            && hunks.is_empty()
            && !binary
        {
            continue;
        }
        mapping.push(index);
        files.push(FileDiff {
            old_path: file.old_path.clone(),
            new_path: file.new_path.clone(),
            status: file.status,
            binary,
            hunks,
        });
    }
    (ParsedDiff { files }, mapping)
}

/// Transform a whole parsed diff (sample/patch, CLI `--patch`) with
/// the given settings, using only the hunks it already carries.
pub fn transform_parsed(parsed: &ParsedDiff, settings: DiffSettings) -> ParsedDiff {
    let source: Vec<SourceFile> = parsed.files.iter().map(SourceFile::from_file).collect();
    derive_display(&source, Some(parsed), &HashMap::new(), true, settings).0
}

/// Regenerate hunks from full base/head contents at the chosen
/// context radius. With ignore-whitespace this is `similar`'s
/// `WhitespaceMode::IgnoreAll`: lines compare with all spaces, tabs
/// and line endings removed, like `git diff -w` (so `a b` → `ab` and
/// CRLF → LF are hidden, but an added blank line still shows, also
/// like `git -w`). Context lines carry the head-side text, as git
/// prints them.
pub fn regenerate_hunks(base: &str, head: &str, settings: DiffSettings) -> Vec<Hunk> {
    let diff = similar::TextDiff::configure()
        .whitespace_mode(if settings.ignore_whitespace {
            similar::WhitespaceMode::IgnoreAll
        } else {
            similar::WhitespaceMode::Exact
        })
        .diff_lines(base, head);
    let old_lines = split_lines(base);
    let new_lines = split_lines(head);
    let old_nos: Vec<u32> = (1..=old_lines.len() as u32).collect();
    let new_nos: Vec<u32> = (1..=new_lines.len() as u32).collect();
    build_hunks(
        diff.grouped_ops(settings.context_lines),
        &old_lines,
        &new_lines,
        &old_nos,
        &new_nos,
        "",
    )
}

/// Re-diff one provider file's hunks with the given settings. Each
/// hunk's old sequence (context + removed) and new sequence (context
/// + added) are diffed separately — hunks are never merged across the
/// unchanged gap between them — preserving original line numbers and
/// the first hunk's section header. Context can only shrink here:
/// lines outside the provider hunks are unknown.
pub fn transform_hunks(file: &FileDiff, settings: DiffSettings) -> Vec<Hunk> {
    let mut out = Vec::new();
    for hunk in &file.hunks {
        let old_seq: Vec<(&str, u32)> = hunk
            .lines
            .iter()
            .filter(|l| l.kind != LineKind::Added)
            .map(|l| (l.text.as_str(), l.old_no.unwrap_or(0)))
            .collect();
        let new_seq: Vec<(&str, u32)> = hunk
            .lines
            .iter()
            .filter(|l| l.kind != LineKind::Removed)
            .map(|l| (l.text.as_str(), l.new_no.unwrap_or(0)))
            .collect();
        let old_text = join_lines(&old_seq);
        let new_text = join_lines(&new_seq);
        let old_lines: Vec<&str> = old_seq.iter().map(|(t, _)| *t).collect();
        let new_lines: Vec<&str> = new_seq.iter().map(|(t, _)| *t).collect();
        let old_nos: Vec<u32> = old_seq.iter().map(|(_, n)| *n).collect();
        let new_nos: Vec<u32> = new_seq.iter().map(|(_, n)| *n).collect();
        let diff = similar::TextDiff::configure()
            .whitespace_mode(if settings.ignore_whitespace {
                similar::WhitespaceMode::IgnoreAll
            } else {
                similar::WhitespaceMode::Exact
            })
            .diff_lines(&old_text, &new_text);
        out.extend(build_hunks(
            diff.grouped_ops(settings.context_lines),
            &old_lines,
            &new_lines,
            &old_nos,
            &new_nos,
            &hunk.section,
        ));
    }
    out
}

fn join_lines(seq: &[(&str, u32)]) -> String {
    let mut text = String::new();
    for (line, _) in seq {
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// Split into display lines (no terminators), matching the line
/// tokenisation `similar`'s `diff_lines` uses for op indices: a
/// trailing newline does not create an extra empty line, and a final
/// unterminated line still counts.
fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n')
        .map(|line| {
            let line = line.strip_suffix('\n').unwrap_or(line);
            line.strip_suffix('\r').unwrap_or(line)
        })
        .collect()
}

fn build_hunks(
    groups: Vec<Vec<similar::DiffOp>>,
    old_lines: &[&str],
    new_lines: &[&str],
    old_nos: &[u32],
    new_nos: &[u32],
    section: &str,
) -> Vec<Hunk> {
    let mut hunks = Vec::with_capacity(groups.len());
    for (group_index, group) in groups.iter().enumerate() {
        let mut lines = Vec::new();
        for op in group {
            match *op {
                similar::DiffOp::Equal {
                    old_index,
                    new_index,
                    len,
                } => {
                    for k in 0..len {
                        lines.push(DiffLine {
                            kind: LineKind::Context,
                            old_no: old_nos.get(old_index + k).copied(),
                            new_no: new_nos.get(new_index + k).copied(),
                            // Head-side text, like git prints context
                            // under -w when only whitespace changed.
                            text: new_lines
                                .get(new_index + k)
                                .copied()
                                .unwrap_or("")
                                .to_owned(),
                        });
                    }
                }
                similar::DiffOp::Delete {
                    old_index, old_len, ..
                } => {
                    for k in 0..old_len {
                        lines.push(DiffLine {
                            kind: LineKind::Removed,
                            old_no: old_nos.get(old_index + k).copied(),
                            new_no: None,
                            text: old_lines
                                .get(old_index + k)
                                .copied()
                                .unwrap_or("")
                                .to_owned(),
                        });
                    }
                }
                similar::DiffOp::Insert {
                    new_index, new_len, ..
                } => {
                    for k in 0..new_len {
                        lines.push(DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: new_nos.get(new_index + k).copied(),
                            text: new_lines
                                .get(new_index + k)
                                .copied()
                                .unwrap_or("")
                                .to_owned(),
                        });
                    }
                }
                similar::DiffOp::Replace {
                    old_index,
                    old_len,
                    new_index,
                    new_len,
                } => {
                    for k in 0..old_len {
                        lines.push(DiffLine {
                            kind: LineKind::Removed,
                            old_no: old_nos.get(old_index + k).copied(),
                            new_no: None,
                            text: old_lines
                                .get(old_index + k)
                                .copied()
                                .unwrap_or("")
                                .to_owned(),
                        });
                    }
                    for k in 0..new_len {
                        lines.push(DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: new_nos.get(new_index + k).copied(),
                            text: new_lines
                                .get(new_index + k)
                                .copied()
                                .unwrap_or("")
                                .to_owned(),
                        });
                    }
                }
            }
        }
        let old_range = group.first().map(|op| op.old_range().start).unwrap_or(0)
            ..group.last().map(|op| op.old_range().end).unwrap_or(0);
        let new_range = group.first().map(|op| op.new_range().start).unwrap_or(0)
            ..group.last().map(|op| op.new_range().end).unwrap_or(0);
        // git hunk-header convention: a zero-count side starts at the
        // line before the hunk (0 at the start of the file).
        let start = |range: &std::ops::Range<usize>, nos: &[u32]| -> u32 {
            if range.is_empty() {
                if range.start == 0 {
                    0
                } else {
                    nos.get(range.start - 1).copied().unwrap_or(0)
                }
            } else {
                nos.get(range.start).copied().unwrap_or(0)
            }
        };
        hunks.push(Hunk {
            old_start: start(&old_range, old_nos),
            old_count: old_range.len() as u32,
            new_start: start(&new_range, new_nos),
            new_count: new_range.len() as u32,
            section: if group_index == 0 {
                section.to_owned()
            } else {
                String::new()
            },
            lines,
        });
    }
    hunks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse_unified_diff;

    fn settings(context_lines: usize, ignore_whitespace: bool) -> DiffSettings {
        DiffSettings {
            context_lines,
            ignore_whitespace,
        }
    }

    fn numbered(n: usize, changed: &[(usize, &str)]) -> String {
        let mut text = String::new();
        for i in 1..=n {
            match changed.iter().find(|(line, _)| *line == i) {
                Some((_, replacement)) => text.push_str(replacement),
                None => text.push_str(&format!("line {i}")),
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn context_expansion_3_10_25_from_contents() {
        let base = numbered(60, &[]);
        let head = numbered(60, &[(30, "CHANGED")]);
        for (context, expected_lines) in [(3, 8), (10, 22), (25, 52)] {
            let hunks = regenerate_hunks(&base, &head, settings(context, false));
            assert_eq!(hunks.len(), 1, "context {context}");
            assert_eq!(hunks[0].lines.len(), expected_lines, "context {context}");
            assert_eq!(
                hunks[0]
                    .lines
                    .iter()
                    .filter(|l| l.kind == LineKind::Added)
                    .count(),
                1
            );
            assert_eq!(
                hunks[0]
                    .lines
                    .iter()
                    .filter(|l| l.kind == LineKind::Removed)
                    .count(),
                1
            );
        }
        let hunks = regenerate_hunks(&base, &head, settings(10, false));
        assert_eq!(hunks[0].header(), "@@ -20,21 +20,21 @@");
        assert_eq!(hunks[0].lines[0].old_no, Some(20));
        assert_eq!(hunks[0].lines[10].text, "line 30");
        assert_eq!(hunks[0].lines[11].text, "CHANGED");
    }

    #[test]
    fn context_merges_nearby_hunks() {
        let base = numbered(60, &[]);
        let head = numbered(60, &[(20, "A"), (40, "B")]);
        assert_eq!(regenerate_hunks(&base, &head, settings(3, false)).len(), 2);
        assert_eq!(regenerate_hunks(&base, &head, settings(10, false)).len(), 1);
        assert_eq!(regenerate_hunks(&base, &head, settings(25, false)).len(), 1);
    }

    #[test]
    fn whitespace_only_changes_regenerate_to_no_hunks() {
        // Reindent + internal spacing + trailing space + CRLF, like git -w.
        let base = "fn main() {\n    println!(\"a b\");\r\n}\n";
        let head = "fn main() {\n\tprintln!(\"ab\");   \n}\n";
        assert!(regenerate_hunks(base, head, settings(3, true)).is_empty());
        assert!(!regenerate_hunks(base, head, settings(3, false)).is_empty());
        // Final-newline-only change is whitespace too.
        assert!(regenerate_hunks("x", "x\n", settings(3, true)).is_empty());
        assert!(!regenerate_hunks("x", "x\n", settings(3, false)).is_empty());
    }

    #[test]
    fn whitespace_mixed_with_real_change_recomputes_stats() {
        let base = "a\n  b\nc\nd\n";
        let head = "a\nb\nC\nd\n";
        let hunks = regenerate_hunks(base, head, settings(3, true));
        assert_eq!(hunks.len(), 1);
        let added: Vec<&str> = hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .map(|l| l.text.as_str())
            .collect();
        let removed: Vec<&str> = hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Removed)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(added, ["C"]);
        assert_eq!(removed, ["c"]);
        // The whitespace-only line stays as context, head-side text.
        let context: Vec<&str> = hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Context)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(context, ["a", "b", "d"]);
    }

    #[test]
    fn added_blank_line_still_shows_under_whitespace() {
        // git -w does not hide blank-line additions (that is
        // --ignore-blank-lines); regeneration must match.
        let hunks = regenerate_hunks("x\n", "x\n\n", settings(3, true));
        assert_eq!(hunks.len(), 1);
        assert_eq!(
            hunks[0]
                .lines
                .iter()
                .filter(|l| l.kind == LineKind::Added)
                .count(),
            1
        );
        // But a whitespace-only line becoming empty is hidden.
        assert!(regenerate_hunks("x\n  \n", "x\n\n", settings(3, true)).is_empty());
    }

    #[test]
    fn reindented_block_with_insert_hides_only_whitespace() {
        // The old pair-by-position filter failed here: every line is
        // reindented and one line is inserted in the middle.
        let base = "<foo>\n  <bar/>\n  <baz/>\n</foo>\n";
        let head = "<foo>\n  <wrap>\n    <bar/>\n    <baz/>\n  </wrap>\n</foo>\n";
        let hunks = regenerate_hunks(base, head, settings(3, true));
        let added: Vec<&str> = hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == LineKind::Added)
            .map(|l| l.text.trim())
            .collect();
        assert_eq!(added, ["<wrap>", "</wrap>"]);
        assert_eq!(
            hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(|l| l.kind == LineKind::Removed)
                .count(),
            0
        );
    }

    const PROVIDER_DIFF: &str = "\
diff --git a/ws.txt b/ws.txt
--- a/ws.txt
+++ b/ws.txt
@@ -1,3 +1,3 @@
 keep
-  indented
+indented
 tail
diff --git a/real.txt b/real.txt
--- a/real.txt
+++ b/real.txt
@@ -1,3 +1,3 @@
 keep
-old
+new
 tail
diff --git a/new.txt b/new.txt
new file mode 100644
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+   
diff --git a/moved.txt b/moved2.txt
similarity index 90%
rename from moved.txt
rename to moved2.txt
--- a/moved.txt
+++ b/moved2.txt
@@ -1 +1 @@
-  same
+same
";

    #[test]
    fn transform_hides_whitespace_files_and_recomputes_stats() {
        let parsed = parse_unified_diff(PROVIDER_DIFF);
        assert_eq!(parsed.files.len(), 4);
        let shown = transform_parsed(&parsed, settings(3, true));
        let paths: Vec<&str> = shown.files.iter().map(|f| f.display_path()).collect();
        // ws.txt (whitespace-only modification) is omitted like git -w;
        // the added whitespace-only file and the rename stay.
        assert_eq!(paths, ["real.txt", "new.txt", "moved2.txt"]);
        assert_eq!(shown.total_additions(), 2);
        assert_eq!(shown.total_deletions(), 1);
        assert!(shown.files[2].hunks.is_empty());
        // Toggling back off restores everything from the source.
        let restored = transform_parsed(&parsed, settings(3, false));
        assert_eq!(restored.files.len(), 4);
        assert_eq!(restored.total_additions(), 4);
        assert_eq!(restored.total_deletions(), 3);
    }

    #[test]
    fn transform_trims_context_but_cannot_invent_it() {
        let base = numbered(30, &[]);
        let head = numbered(30, &[(15, "CHANGED")]);
        // A patch generated with 10 context lines.
        let hunks = regenerate_hunks(&base, &head, settings(10, false));
        let file = FileDiff {
            old_path: Some("f.txt".into()),
            new_path: Some("f.txt".into()),
            status: FileStatus::Modified,
            binary: false,
            hunks,
        };
        let trimmed = transform_hunks(&file, settings(3, false));
        assert_eq!(trimmed.len(), 1);
        assert_eq!(trimmed[0].lines.len(), 8);
        assert_eq!(trimmed[0].header(), "@@ -12,7 +12,7 @@");
        // Asking a 3-context patch for 25 lines keeps what exists.
        let small = FileDiff {
            hunks: regenerate_hunks(&base, &head, settings(3, false)),
            ..file.clone()
        };
        let asked = transform_hunks(&small, settings(25, false));
        assert_eq!(asked[0].lines.len(), 8);
    }

    #[test]
    fn derive_prefers_contents_and_falls_back_per_file() {
        let parsed = parse_unified_diff(PROVIDER_DIFF);
        let source: Vec<SourceFile> = parsed.files.iter().map(SourceFile::from_file).collect();
        let mut contents = HashMap::new();
        // ws.txt contents have more context available than the patch.
        contents.insert(
            0,
            FileContents {
                base: Some(Ok(b"l1\nl2\nl3\nl4\nl5\nkeep\n  indented\ntail\n".to_vec())),
                head: Some(Ok(b"l1\nl2\nl3\nl4\nl5\nkeep\nindented\ntail\n".to_vec())),
            },
        );
        // real.txt fetch failed: provider hunks are the fallback.
        contents.insert(
            1,
            FileContents {
                base: Some(Err("boom".into())),
                head: Some(Err("boom".into())),
            },
        );
        let (shown, mapping) =
            derive_display(&source, Some(&parsed), &contents, true, settings(25, false));
        assert_eq!(mapping, [0, 1, 2, 3]);
        // Expanded context from contents (8 lines, not the patch's 4).
        assert_eq!(shown.files[0].hunks[0].lines.len(), 9);
        // Fallback file keeps its provider hunk.
        assert_eq!(shown.files[1].additions(), 1);
        // Under ignore-whitespace the contents file disappears too.
        let (shown, mapping) =
            derive_display(&source, Some(&parsed), &contents, true, settings(25, true));
        assert_eq!(mapping, [1, 2, 3]);
        assert_eq!(shown.total_additions(), 2);
    }

    #[test]
    fn needed_sides_by_status() {
        let mk = |status, binary| SourceFile {
            old_path: Some("a.txt".into()),
            new_path: Some("a.txt".into()),
            status,
            binary,
            had_hunks: true,
        };
        assert_eq!(
            mk(FileStatus::Modified, false).needed_sides(true),
            (true, true)
        );
        assert_eq!(
            mk(FileStatus::Added, false).needed_sides(true),
            (false, true)
        );
        assert_eq!(
            mk(FileStatus::Deleted, false).needed_sides(true),
            (true, false)
        );
        assert_eq!(
            mk(FileStatus::Renamed, false).needed_sides(true),
            (true, true)
        );
        // Root commit: no base side.
        assert_eq!(
            mk(FileStatus::Modified, false).needed_sides(false),
            (false, true)
        );
        assert_eq!(
            mk(FileStatus::Modified, true).needed_sides(true),
            (false, false)
        );
        assert!(settings(3, false).needs_contents() == false);
        assert!(settings(10, false).needs_contents());
        assert!(settings(3, true).needs_contents());
    }

    #[test]
    fn regenerate_large_file_stays_one_hunk() {
        let base = numbered(20_000, &[]);
        let head = numbered(20_000, &[(10_000, "CHANGED")]);
        let hunks = regenerate_hunks(&base, &head, settings(25, true));
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines.len(), 52);
    }
}
