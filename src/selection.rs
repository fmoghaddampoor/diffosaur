//! Custom text-selection model for the diff views.
//!
//! egui's built-in label selection cannot span the virtualized row
//! list (only visible rows exist as widgets) or the two side-by-side
//! panels, so Diffosaur keeps its own selection: an anchor and a
//! focus, each a `(file, hunk, row, panel, column)` position. `row`
//! is the line index inside the hunk in unified view and the paired
//! row index in side-by-side view; `column` is a byte offset into
//! the line text. The model is O(1) per visible row to highlight
//! (one range comparison) and only walks the selected range when
//! the selection settles or is copied, so virtualization and the
//! 50k-line / 10k-file budgets are preserved.
//!
//! Scope rule: while a drag stays inside one panel, only that
//! panel's cells are selected (dragging down the base side does not
//! pull in the head side). As soon as the focus crosses into the
//! other panel the selection becomes a linear cross-panel range in
//! visual order (base cell, then head cell, row by row), which is
//! also how it is copied. Extraction mirrors highlighting exactly:
//! the same [`Selection::cell_range`] decision decides both what is
//! painted and what is copied.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ops::Range;

/// Hunk index used for whole-file rows (they have no hunk).
pub const WHOLE_HUNK: usize = usize::MAX;

/// Which column of the diff a cell belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Panel {
    Unified,
    Base,
    Head,
    Whole,
}

impl Panel {
    /// Order within one visual row: the base cell comes before the
    /// head cell. The other panels never share a row.
    fn order(self) -> u8 {
        match self {
            Panel::Base | Panel::Unified | Panel::Whole => 0,
            Panel::Head => 1,
        }
    }
}

/// Identity of one selectable cell (one line in one panel).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CellId {
    pub file: usize,
    pub hunk: usize,
    pub row: usize,
    pub panel: Panel,
}

impl CellId {
    fn key(self) -> (usize, usize, usize, u8) {
        (self.file, self.hunk, self.row, self.panel.order())
    }

    /// `(file, hunk, row)` ignoring the panel: where headers sit.
    fn row_key(self) -> (usize, usize, usize) {
        (self.file, self.hunk, self.row)
    }
}

/// A position inside a cell: `col` is a byte offset into the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellPos {
    pub cell: CellId,
    pub col: usize,
}

impl Ord for CellPos {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cell
            .key()
            .cmp(&other.cell.key())
            .then(self.col.cmp(&other.col))
    }
}

impl PartialOrd for CellPos {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The selected part of one cell, for painting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellRange {
    /// Byte range of the line text that is selected.
    pub range: Range<usize>,
    /// The selection started in an earlier cell, so the highlight
    /// extends to the cell's left edge (gutter included).
    pub extends_before: bool,
    /// The selection continues into a later cell, so the highlight
    /// extends to the cell's right edge.
    pub extends_after: bool,
}

/// An anchor/focus selection over diff cells. A collapsed selection
/// (`anchor == focus`) highlights nothing but is kept as the anchor
/// for shift-click extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: CellPos,
    pub focus: CellPos,
    /// A drag is in progress (focus follows the pointer).
    pub dragging: bool,
}

impl Selection {
    pub fn new(pos: CellPos) -> Self {
        Self {
            anchor: pos,
            focus: pos,
            dragging: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    /// `(start, end)` in visual order, whichever way the user dragged.
    pub fn normalized(&self) -> (CellPos, CellPos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    /// `Some(panel)` while both ends are in the same panel (only
    /// that panel is selected); `None` for a cross-panel range.
    pub fn scope(&self) -> Option<Panel> {
        (self.anchor.cell.panel == self.focus.cell.panel).then_some(self.anchor.cell.panel)
    }

    /// The selected byte range of `cell`, or `None` if the cell is
    /// not part of the selection. `placeholder` marks the empty
    /// side of a side-by-side row with no line on that side: it is
    /// part of a single-panel selection (copied as a blank line, so
    /// line alignment is kept) but skipped by a cross-panel one
    /// (it has no text to copy). O(1).
    pub fn cell_range(
        &self,
        cell: CellId,
        text_len: usize,
        placeholder: bool,
    ) -> Option<CellRange> {
        if self.is_empty() {
            return None;
        }
        if let Some(panel) = self.scope() {
            if cell.panel != panel {
                return None;
            }
        } else if placeholder {
            return None;
        }
        let (start, end) = self.normalized();
        if cell.key() < start.cell.key() || cell.key() > end.cell.key() {
            return None;
        }
        // Ending exactly at the start of a later cell selects up to
        // the previous line's end; that cell itself contributes
        // nothing (no highlight, no trailing blank line when copied).
        if cell == end.cell && end.col == 0 && start.cell != end.cell {
            return None;
        }
        let range_start = if cell == start.cell {
            start.col.min(text_len)
        } else {
            0
        };
        let range_end = if cell == end.cell {
            end.col.min(text_len)
        } else {
            text_len
        };
        Some(CellRange {
            range: range_start..range_end.max(range_start),
            extends_before: cell.key() > start.cell.key(),
            extends_after: cell.key() < end.cell.key(),
        })
    }
}

/// Byte range of the word at `col` (double-click selection).
/// Word characters are alphanumeric plus `_`; a click on whitespace
/// or punctuation selects the run of that class, like an editor.
/// `col` is clamped into the line and onto a char boundary.
pub fn word_range(text: &str, col: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    #[derive(PartialEq)]
    enum Class {
        Word,
        Space,
        Other,
    }
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            Class::Word
        } else if c.is_whitespace() {
            Class::Space
        } else {
            Class::Other
        }
    };
    // Char containing `col` (the last char when `col` is at the end).
    let mut at = text.len();
    for (i, c) in text.char_indices() {
        if col < i + c.len_utf8() {
            at = i;
            break;
        }
    }
    if at == text.len() {
        at = text.char_indices().last().map(|(i, _)| i).unwrap_or(0);
    }
    let wanted = class(text[at..].chars().next().unwrap_or(' '));
    let mut start = at;
    for (i, c) in text[..at].char_indices().rev() {
        if class(c) != wanted {
            break;
        }
        start = i;
    }
    let mut end = text.len();
    for (i, c) in text[at..].char_indices() {
        if class(c) != wanted {
            end = at + i;
            break;
        }
    }
    start..end
}

/// One entry of the visual cell stream a selection is extracted
/// from, in visual order. The app builds this only for the files
/// and hunks the selection touches, and only when the selection
/// settles or is copied — never per frame.
pub enum StreamEntry<'a> {
    /// A file-path or hunk header sitting before the cell at
    /// `(file, hunk, row)`. Copied when it lies strictly between
    /// the selection ends, so multi-hunk / multi-file copies stay
    /// readable; a header above the first selected cell is not.
    Header {
        file: usize,
        hunk: usize,
        row: usize,
        text: Cow<'a, str>,
    },
    Cell {
        cell: CellId,
        text: &'a str,
        placeholder: bool,
    },
}

/// The text a selection copies: selected cell slices joined by
/// newlines, with intervening headers as their own lines. Mirrors
/// [`Selection::cell_range`], so what is highlighted is what is
/// copied. No trailing newline.
pub fn extract(entries: &[StreamEntry], selection: &Selection) -> String {
    if selection.is_empty() {
        return String::new();
    }
    let (start, end) = selection.normalized();
    // Included cells, and the last one: headers after it (e.g. the
    // next file's path when the selection ends at a boundary) are
    // not copied.
    let mut included: Vec<Option<Range<usize>>> = Vec::with_capacity(entries.len());
    let mut last_included = None;
    for (i, entry) in entries.iter().enumerate() {
        let range = match entry {
            StreamEntry::Cell {
                cell,
                text,
                placeholder,
            } => selection
                .cell_range(*cell, text.len(), *placeholder)
                .map(|r| floor_boundary(text, r.range.start)..floor_boundary(text, r.range.end)),
            StreamEntry::Header { .. } => None,
        };
        if range.is_some() {
            last_included = Some(i);
        }
        included.push(range);
    }
    let Some(last_included) = last_included else {
        return String::new();
    };
    let mut segments: Vec<&str> = Vec::new();
    for (i, entry) in entries.iter().enumerate().take(last_included + 1) {
        match entry {
            StreamEntry::Header {
                file,
                hunk,
                row,
                text,
            } => {
                let key = (*file, *hunk, *row);
                if start.cell.row_key() < key && key <= end.cell.row_key() {
                    segments.push(text);
                }
            }
            StreamEntry::Cell { text, .. } => {
                if let Some(range) = &included[i] {
                    segments.push(&text[range.clone()]);
                }
            }
        }
    }
    segments.join("\n")
}

/// Largest char boundary at or below `col` (columns come from the
/// text layout and word selection, so they are boundaries already;
/// this only guards against a stale selection).
fn floor_boundary(text: &str, col: usize) -> usize {
    let mut col = col.min(text.len());
    while col > 0 && !text.is_char_boundary(col) {
        col -= 1;
    }
    col
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(file: usize, hunk: usize, row: usize, panel: Panel) -> CellId {
        CellId {
            file,
            hunk,
            row,
            panel,
        }
    }

    fn pos(file: usize, hunk: usize, row: usize, panel: Panel, col: usize) -> CellPos {
        CellPos {
            cell: cell(file, hunk, row, panel),
            col,
        }
    }

    fn sel(anchor: CellPos, focus: CellPos) -> Selection {
        Selection {
            anchor,
            focus,
            dragging: false,
        }
    }

    /// Unified stream: one file, one hunk, the given lines.
    fn unified(lines: &[&'static str]) -> Vec<StreamEntry<'static>> {
        lines
            .iter()
            .enumerate()
            .map(|(row, text)| StreamEntry::Cell {
                cell: cell(0, 0, row, Panel::Unified),
                text,
                placeholder: false,
            })
            .collect()
    }

    #[test]
    fn extract_partial_first_and_last_rows() {
        let entries = unified(&["alpha one", "beta two", "gamma three"]);
        let s = sel(
            pos(0, 0, 0, Panel::Unified, 6),
            pos(0, 0, 2, Panel::Unified, 5),
        );
        assert_eq!(extract(&entries, &s), "one\nbeta two\ngamma");
    }

    #[test]
    fn extract_reverse_drag_is_normalized() {
        let entries = unified(&["alpha one", "beta two", "gamma three"]);
        let s = sel(
            pos(0, 0, 2, Panel::Unified, 5),
            pos(0, 0, 0, Panel::Unified, 6),
        );
        assert_eq!(extract(&entries, &s), "one\nbeta two\ngamma");
    }

    #[test]
    fn extract_single_cell_slice_and_empty_selection() {
        let entries = unified(&["hello world"]);
        let s = sel(
            pos(0, 0, 0, Panel::Unified, 6),
            pos(0, 0, 0, Panel::Unified, 11),
        );
        assert_eq!(extract(&entries, &s), "world");
        let empty = Selection::new(pos(0, 0, 0, Panel::Unified, 3));
        assert_eq!(extract(&entries, &empty), "");
        assert!(empty
            .cell_range(cell(0, 0, 0, Panel::Unified), 11, false)
            .is_none());
    }

    #[test]
    fn extract_ending_at_line_start_adds_no_trailing_blank() {
        let entries = unified(&["first", "second"]);
        let s = sel(
            pos(0, 0, 0, Panel::Unified, 2),
            pos(0, 0, 1, Panel::Unified, 0),
        );
        assert_eq!(extract(&entries, &s), "rst");
        assert!(s
            .cell_range(cell(0, 0, 1, Panel::Unified), 6, false)
            .is_none());
    }

    #[test]
    fn extract_keeps_blank_lines_inside_the_range() {
        let entries = unified(&["first", "", "third"]);
        let s = sel(
            pos(0, 0, 0, Panel::Unified, 0),
            pos(0, 0, 2, Panel::Unified, 5),
        );
        assert_eq!(extract(&entries, &s), "first\n\nthird");
        // The blank middle row still highlights (a block).
        let range = s
            .cell_range(cell(0, 0, 1, Panel::Unified), 0, false)
            .unwrap();
        assert_eq!(range.range, 0..0);
        assert!(range.extends_before && range.extends_after);
    }

    /// Side-by-side stream for a hunk: context, a changed pair, an
    /// added-only row (base placeholder), context.
    fn split() -> Vec<StreamEntry<'static>> {
        let rows: [(Option<&str>, Option<&str>); 4] = [
            (Some("ctx a"), Some("ctx a")),
            (Some("old b"), Some("new b")),
            (None, Some("added c")),
            (Some("ctx d"), Some("ctx d")),
        ];
        let mut entries = Vec::new();
        for (row, (base, head)) in rows.into_iter().enumerate() {
            entries.push(StreamEntry::Cell {
                cell: cell(0, 0, row, Panel::Base),
                text: base.unwrap_or(""),
                placeholder: base.is_none(),
            });
            entries.push(StreamEntry::Cell {
                cell: cell(0, 0, row, Panel::Head),
                text: head.unwrap_or(""),
                placeholder: head.is_none(),
            });
        }
        entries
    }

    #[test]
    fn single_panel_drag_copies_only_that_panel() {
        let entries = split();
        // Down the base side: head cells (including the duplicated
        // context) stay out; the placeholder row is a blank line so
        // alignment with the head side is kept.
        let s = sel(pos(0, 0, 0, Panel::Base, 0), pos(0, 0, 3, Panel::Base, 5));
        assert_eq!(s.scope(), Some(Panel::Base));
        assert_eq!(extract(&entries, &s), "ctx a\nold b\n\nctx d");
        assert!(s.cell_range(cell(0, 0, 1, Panel::Head), 5, false).is_none());
    }

    #[test]
    fn cross_panel_drag_copies_in_visual_order() {
        let entries = split();
        // From the base side of row 1 to the head side of row 3:
        // both cells of the rows in between, context duplicated as
        // shown, the base placeholder skipped (no text).
        let s = sel(pos(0, 0, 1, Panel::Base, 4), pos(0, 0, 3, Panel::Head, 3));
        assert_eq!(s.scope(), None);
        assert_eq!(extract(&entries, &s), "b\nnew b\nadded c\nctx d\nctx");
    }

    #[test]
    fn extract_includes_headers_between_hunks_and_files() {
        let entries = vec![
            StreamEntry::Cell {
                cell: cell(0, 0, 0, Panel::Unified),
                text: "a1",
                placeholder: false,
            },
            StreamEntry::Header {
                file: 0,
                hunk: 1,
                row: 0,
                text: Cow::Borrowed("@@ -10,1 +10,1 @@"),
            },
            StreamEntry::Cell {
                cell: cell(0, 1, 0, Panel::Unified),
                text: "a2",
                placeholder: false,
            },
            StreamEntry::Header {
                file: 1,
                hunk: 0,
                row: 0,
                text: Cow::Borrowed("src/other.rs"),
            },
            StreamEntry::Cell {
                cell: cell(1, 0, 0, Panel::Unified),
                text: "b1",
                placeholder: false,
            },
        ];
        let s = sel(
            pos(0, 0, 0, Panel::Unified, 0),
            pos(1, 0, 0, Panel::Unified, 2),
        );
        assert_eq!(
            extract(&entries, &s),
            "a1\n@@ -10,1 +10,1 @@\na2\nsrc/other.rs\nb1"
        );
        // Starting at the first cell of the second hunk: its header
        // is above the selection and is not copied.
        let s = sel(
            pos(0, 1, 0, Panel::Unified, 0),
            pos(0, 1, 0, Panel::Unified, 2),
        );
        assert_eq!(extract(&entries, &s), "a2");
    }

    #[test]
    fn word_range_selects_identifiers_and_runs() {
        let text = "let total_count = compute(x);";
        assert_eq!(&text[word_range(text, 6)], "total_count");
        assert_eq!(&text[word_range(text, 4)], "total_count");
        assert_eq!(&text[word_range(text, 0)], "let");
        // Punctuation run and whitespace run.
        assert_eq!(&text[word_range(text, 27)], ");");
        assert_eq!(&text[word_range(text, 3)], " ");
        // At the very end: the last word/run.
        assert_eq!(&text[word_range(text, text.len())], ");");
        assert_eq!(word_range("", 0), 0..0);
        // Unicode word characters, byte offsets stay on boundaries.
        let text = "café = 1";
        assert_eq!(&text[word_range(text, 4)], "café");
    }

    #[test]
    fn cell_range_endpoints_and_extension_flags() {
        let s = sel(
            pos(0, 0, 1, Panel::Unified, 3),
            pos(0, 0, 3, Panel::Unified, 2),
        );
        let first = s
            .cell_range(cell(0, 0, 1, Panel::Unified), 10, false)
            .unwrap();
        assert_eq!(first.range, 3..10);
        assert!(!first.extends_before && first.extends_after);
        let middle = s
            .cell_range(cell(0, 0, 2, Panel::Unified), 7, false)
            .unwrap();
        assert_eq!(middle.range, 0..7);
        assert!(middle.extends_before && middle.extends_after);
        let last = s
            .cell_range(cell(0, 0, 3, Panel::Unified), 9, false)
            .unwrap();
        assert_eq!(last.range, 0..2);
        assert!(last.extends_before && !last.extends_after);
        assert!(s
            .cell_range(cell(0, 0, 0, Panel::Unified), 9, false)
            .is_none());
        assert!(s
            .cell_range(cell(0, 0, 4, Panel::Unified), 9, false)
            .is_none());
        // A stale column past the line end is clamped, not a panic.
        let s = sel(
            pos(0, 0, 0, Panel::Unified, 0),
            pos(0, 0, 0, Panel::Unified, 999),
        );
        assert_eq!(
            s.cell_range(cell(0, 0, 0, Panel::Unified), 5, false)
                .unwrap()
                .range,
            0..5
        );
    }
}
