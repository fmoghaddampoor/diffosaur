//! The egui application: toolbar, file sidebar, diff/commits views.
//! Everything is drawn by egui and tessellated for the wgpu renderer,
//! on desktop and in the browser alike.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use eframe::egui::{
    self, Align, Color32, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2,
};

use crate::cli::LaunchConfig;
use crate::diff::{
    parse_unified_diff, CommitInfo, DiffLine, FileDiff, FileStatus, LineKind, ParsedDiff,
};
use crate::markdown::render_markdown;
use crate::regen::{derive_display, regenerate_hunks, DiffSettings, FileContents, SourceFile};
use crate::sample::{
    sample_commit_files, sample_commits, sample_logo_pixels, SAMPLE_DIFF, SAMPLE_TITLE,
};
use crate::selection::{
    extract as extract_selection_text, word_range, CellId, CellPos, Panel as SelPanel, Selection,
    StreamEntry, WHOLE_HUNK,
};
use crate::syntax::{find_ranges, tokenize, word_diff_ranges, Language, SyntaxColors};
use crate::theme::{Palette, ThemePref};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    Local,
    GitHub,
    GitLab,
    Azure,
}

impl SourceMode {
    const ALL: [SourceMode; 4] = [
        SourceMode::Local,
        SourceMode::GitHub,
        SourceMode::GitLab,
        SourceMode::Azure,
    ];

    fn label(self) -> &'static str {
        match self {
            SourceMode::Local => "Local",
            SourceMode::GitHub => "GitHub",
            SourceMode::GitLab => "GitLab",
            SourceMode::Azure => "Azure DevOps",
        }
    }

    fn icon(self) -> Icon {
        match self {
            SourceMode::Local => Icon::Folder,
            SourceMode::GitHub => Icon::Globe,
            SourceMode::GitLab => Icon::Triangle,
            SourceMode::Azure => Icon::Cloud,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            SourceMode::Local => "local",
            SourceMode::GitHub => "github",
            SourceMode::GitLab => "gitlab",
            SourceMode::Azure => "azure",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "local" => Some(SourceMode::Local),
            "github" => Some(SourceMode::GitHub),
            "gitlab" => Some(SourceMode::GitLab),
            "azure" => Some(SourceMode::Azure),
            _ => None,
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            SourceMode::Local => "Compare branches in a git repository on this computer",
            SourceMode::GitHub => "Compare branches in a GitHub repository",
            SourceMode::GitLab => "Compare branches in a GitLab project (self-hosted supported)",
            SourceMode::Azure => "Compare branches in an Azure DevOps repository",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Unified,
    Split,
}

/// How the sidebar file list is grouped (dropdown in the sidebar
/// header, persisted with the layout state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SidebarGrouping {
    #[default]
    Tree,
    Flat,
}

impl SidebarGrouping {
    fn as_str(self) -> &'static str {
        match self {
            SidebarGrouping::Tree => "tree",
            SidebarGrouping::Flat => "flat",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "tree" => Some(SidebarGrouping::Tree),
            "flat" => Some(SidebarGrouping::Flat),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            SidebarGrouping::Tree => "Tree",
            SidebarGrouping::Flat => "Flat",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            SidebarGrouping::Tree => "Tree: group files by folder; folders collapse and expand",
            SidebarGrouping::Flat => "Flat: one row per file, full path, in diff order",
        }
    }
}

/// Which local branch field the autocomplete popup belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BranchField {
    Base,
    Head,
}

/// The last provider inputs, remembered across launches and persisted
/// with the layout state. Provider-specific fields for every provider
/// are kept, so switching providers does not lose typed values.
/// Tokens/PATs are deliberately NOT part of this struct: they stay
/// session-only and are never written to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RememberedInputs {
    provider: SourceMode,
    repo_path: String,
    local_base: String,
    local_head: String,
    fetch_first: bool,
    gh_owner_repo: String,
    gh_base: String,
    gh_head: String,
    gl_instance: String,
    gl_project: String,
    gl_base: String,
    gl_head: String,
    az_org: String,
    az_project: String,
    az_repo: String,
    az_base: String,
    az_head: String,
}

impl Default for RememberedInputs {
    fn default() -> Self {
        Self {
            provider: SourceMode::Local,
            repo_path: ".".to_owned(),
            local_base: "main".to_owned(),
            local_head: "origin/feature".to_owned(),
            fetch_first: false,
            gh_owner_repo: "emilk/egui".to_owned(),
            gh_base: "master".to_owned(),
            gh_head: "master".to_owned(),
            gl_instance: "https://gitlab.com".to_owned(),
            gl_project: "gitlab-org/gitlab".to_owned(),
            gl_base: "master".to_owned(),
            gl_head: "master".to_owned(),
            az_org: String::new(),
            az_project: String::new(),
            az_repo: String::new(),
            az_base: "main".to_owned(),
            az_head: "feature".to_owned(),
        }
    }
}

/// Cached `git branch -a` result for local branch autocomplete.
/// Refreshed only when the repo path changes and a branch field is
/// focused/opened (or the popup's refresh button is clicked), never
/// per frame or per keystroke.
#[derive(Debug, Default)]
struct BranchCache {
    /// Repo path this cache was loaded for (trimmed).
    repo: String,
    branches: Vec<String>,
    error: Option<String>,
    loaded: bool,
}

/// One flattened, fixed-height row of the virtualized sidebar list.
/// Tree mode flattens the folder hierarchy into these rows (folders
/// first-class, collapsible), so `show_rows` virtualization and
/// 10,000-file performance are preserved in both groupings.
#[derive(Debug, Clone, PartialEq)]
enum SidebarRow {
    Folder {
        /// Full folder path (collapse key; deepest path when a
        /// single-child chain is compacted into one row).
        path: String,
        /// Display name (may contain `/` for a compacted chain).
        name: String,
        depth: usize,
        collapsed: bool,
        file_count: usize,
        adds: usize,
        dels: usize,
        context: usize,
        all_viewed: bool,
    },
    File {
        idx: usize,
        depth: usize,
    },
}

/// Categories of the Settings dialog (gear / Ctrl+,), listed
/// in its left sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Appearance,
    Diff,
    Shortcuts,
}

/// A rebindable keyboard shortcut: one key plus Ctrl/Cmd, Alt and
/// Shift. `command` is egui's platform command modifier (Ctrl on
/// Windows/Linux, Cmd on macOS), shown as "Ctrl" like the rest of
/// the UI. Bindings match exactly: Shift+T is a different shortcut
/// from T.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyBinding {
    key: egui::Key,
    command: bool,
    alt: bool,
    shift: bool,
}

impl KeyBinding {
    const fn new(key: egui::Key) -> Self {
        Self {
            key,
            command: false,
            alt: false,
            shift: false,
        }
    }

    const fn command(key: egui::Key) -> Self {
        Self {
            key,
            command: true,
            alt: false,
            shift: false,
        }
    }

    /// "Ctrl+Shift+F", "T", "Ctrl+," \u{2014} the chip / search text.
    fn label(self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.command {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        let mut label = parts.join("+");
        if !label.is_empty() {
            label.push('+');
        }
        label.push_str(key_display_name(self.key));
        label
    }

    /// Was this exact combo pressed this frame? Ctrl and Cmd
    /// both count as the command modifier, so a binding recorded
    /// with either works with the other.
    fn pressed(self, ctx: &egui::Context) -> bool {
        ctx.input(|i| {
            (i.modifiers.command || i.modifiers.ctrl) == self.command
                && i.modifiers.alt == self.alt
                && i.modifiers.shift == self.shift
                && i.key_pressed(self.key)
        })
    }
}

/// Short display name for a key in a shortcut chip ("Down", ",",
/// "Esc", "F2", "PageDown", \u{2026}).
fn key_display_name(key: egui::Key) -> &'static str {
    match key {
        egui::Key::Escape => "Esc",
        egui::Key::Comma => ",",
        egui::Key::Period => ".",
        egui::Key::Slash => "/",
        egui::Key::Backslash => "\\",
        egui::Key::Semicolon => ";",
        egui::Key::Quote => "'",
        egui::Key::OpenBracket => "[",
        egui::Key::CloseBracket => "]",
        egui::Key::Backtick => "`",
        egui::Key::Minus => "-",
        egui::Key::Equals => "=",
        egui::Key::Plus => "+",
        egui::Key::Colon => ":",
        egui::Key::Pipe => "|",
        egui::Key::Questionmark => "?",
        egui::Key::Exclamationmark => "!",
        egui::Key::OpenCurlyBracket => "{",
        egui::Key::CloseCurlyBracket => "}",
        _ => key.name(),
    }
}

/// Actions whose shortcut the user can change in Settings >
/// Shortcuts (click the chip, press a key). Next/Previous keep
/// their arrow key as a second, fixed binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutAction {
    OpenSettings,
    ToggleTheme,
    Unified,
    Split,
    Next,
    Prev,
    Find,
    Compare,
}

impl ShortcutAction {
    const ALL: [ShortcutAction; 8] = [
        ShortcutAction::OpenSettings,
        ShortcutAction::ToggleTheme,
        ShortcutAction::Unified,
        ShortcutAction::Split,
        ShortcutAction::Next,
        ShortcutAction::Prev,
        ShortcutAction::Find,
        ShortcutAction::Compare,
    ];

    /// Stable persistence id (never shown).
    fn id(self) -> &'static str {
        match self {
            ShortcutAction::OpenSettings => "open_settings",
            ShortcutAction::ToggleTheme => "toggle_theme",
            ShortcutAction::Unified => "unified",
            ShortcutAction::Split => "side_by_side",
            ShortcutAction::Next => "next",
            ShortcutAction::Prev => "prev",
            ShortcutAction::Find => "find",
            ShortcutAction::Compare => "compare",
        }
    }

    fn action_label(self) -> &'static str {
        match self {
            ShortcutAction::OpenSettings => "Open Settings",
            ShortcutAction::ToggleTheme => "Toggles dark/light",
            ShortcutAction::Unified => "Unified diff view",
            ShortcutAction::Split => "Side-by-side diff view",
            ShortcutAction::Next => "Next diff (hunk), then next file",
            ShortcutAction::Prev => "Previous diff (hunk), then previous file",
            ShortcutAction::Find => "Find text in the diff",
            ShortcutAction::Compare => "Compare the current provider inputs",
        }
    }

    fn default_binding(self) -> KeyBinding {
        match self {
            ShortcutAction::OpenSettings => KeyBinding::command(egui::Key::Comma),
            ShortcutAction::ToggleTheme => KeyBinding::new(egui::Key::T),
            ShortcutAction::Unified => KeyBinding::new(egui::Key::U),
            ShortcutAction::Split => KeyBinding::new(egui::Key::S),
            ShortcutAction::Next => KeyBinding::new(egui::Key::J),
            ShortcutAction::Prev => KeyBinding::new(egui::Key::K),
            ShortcutAction::Find => KeyBinding::command(egui::Key::F),
            ShortcutAction::Compare => KeyBinding::command(egui::Key::Enter),
        }
    }

    /// Second fixed key that always works too (the arrows for
    /// Next/Previous); shown after the changeable binding.
    fn fixed_extra_key(self) -> Option<egui::Key> {
        match self {
            ShortcutAction::Next => Some(egui::Key::ArrowDown),
            ShortcutAction::Prev => Some(egui::Key::ArrowUp),
            _ => None,
        }
    }
}

/// The user's shortcut bindings (defaults unless changed in
/// Settings > Shortcuts). Persisted with the layout state; there
/// are no token fields anywhere near this, so nothing secret can
/// be written with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShortcutBindings {
    open_settings: KeyBinding,
    toggle_theme: KeyBinding,
    unified: KeyBinding,
    split: KeyBinding,
    next: KeyBinding,
    prev: KeyBinding,
    find: KeyBinding,
    compare: KeyBinding,
}

impl Default for ShortcutBindings {
    fn default() -> Self {
        Self {
            open_settings: ShortcutAction::OpenSettings.default_binding(),
            toggle_theme: ShortcutAction::ToggleTheme.default_binding(),
            unified: ShortcutAction::Unified.default_binding(),
            split: ShortcutAction::Split.default_binding(),
            next: ShortcutAction::Next.default_binding(),
            prev: ShortcutAction::Prev.default_binding(),
            find: ShortcutAction::Find.default_binding(),
            compare: ShortcutAction::Compare.default_binding(),
        }
    }
}

impl ShortcutBindings {
    fn get(&self, action: ShortcutAction) -> KeyBinding {
        match action {
            ShortcutAction::OpenSettings => self.open_settings,
            ShortcutAction::ToggleTheme => self.toggle_theme,
            ShortcutAction::Unified => self.unified,
            ShortcutAction::Split => self.split,
            ShortcutAction::Next => self.next,
            ShortcutAction::Prev => self.prev,
            ShortcutAction::Find => self.find,
            ShortcutAction::Compare => self.compare,
        }
    }

    fn set(&mut self, action: ShortcutAction, binding: KeyBinding) {
        match action {
            ShortcutAction::OpenSettings => self.open_settings = binding,
            ShortcutAction::ToggleTheme => self.toggle_theme = binding,
            ShortcutAction::Unified => self.unified = binding,
            ShortcutAction::Split => self.split = binding,
            ShortcutAction::Next => self.next = binding,
            ShortcutAction::Prev => self.prev = binding,
            ShortcutAction::Find => self.find = binding,
            ShortcutAction::Compare => self.compare = binding,
        }
    }

    fn reset(&mut self, action: ShortcutAction) {
        self.set(action, action.default_binding());
    }

    fn is_default(&self, action: ShortcutAction) -> bool {
        self.get(action) == action.default_binding()
    }

    fn any_custom(&self) -> bool {
        ShortcutAction::ALL.iter().any(|a| !self.is_default(*a))
    }

    /// Chip text for an action, e.g. "Ctrl+," or "j / Down" (the
    /// changeable binding, then the fixed arrow for Next/Prev).
    fn chip_label(&self, action: ShortcutAction) -> String {
        let binding = self.get(action);
        // j/k read lowercase, like the original list (T/U/S stay
        // capitals, and with modifiers letters are capitals:
        // Ctrl+F).
        let mut label = binding.label();
        if !binding.command
            && !binding.alt
            && !binding.shift
            && matches!(binding.key, egui::Key::J | egui::Key::K)
        {
            label = label.to_lowercase();
        }
        match action.fixed_extra_key() {
            Some(extra) if binding != KeyBinding::new(extra) => {
                format!("{label} / {}", key_display_name(extra))
            }
            _ => label,
        }
    }

    /// Why `binding` cannot be assigned to `action`, if it clashes
    /// with another shortcut (changeable or fixed). `None` = free.
    fn conflict(&self, action: ShortcutAction, binding: KeyBinding) -> Option<String> {
        // Fixed keys first: Esc closes/cancels, Tab moves focus,
        // the clipboard keys belong to the platform.
        match binding.key {
            egui::Key::Escape => {
                return Some("Esc is fixed: it cancels and closes dialogs".to_owned())
            }
            egui::Key::Tab => return Some("Tab is fixed: it moves keyboard focus".to_owned()),
            egui::Key::Space if !binding.command && !binding.alt => {
                return Some("Space is fixed: it activates the focused button".to_owned())
            }
            egui::Key::Copy | egui::Key::Cut | egui::Key::Paste => {
                return Some(format!(
                    "{} is fixed by the platform clipboard",
                    key_display_name(binding.key)
                ))
            }
            _ => {}
        }
        if binding == KeyBinding::command(egui::Key::C) {
            return Some(format!(
                "{} is already used by Copy the selected text",
                binding.label()
            ));
        }
        // Plain Enter compares in a field / jumps to the next
        // search match; Shift+Enter does the same there.
        if binding.key == egui::Key::Enter && !binding.command && !binding.alt {
            return Some(format!(
                "{} is already used by Compare (in a provider field) / next search match",
                binding.label()
            ));
        }
        // Plain Down/Up choose branch suggestions (and step the
        // diff); Shift+Down/Up does the same in the popup.
        if matches!(binding.key, egui::Key::ArrowDown | egui::Key::ArrowUp)
            && !binding.command
            && !binding.alt
        {
            let owner = if binding.key == egui::Key::ArrowDown {
                ShortcutAction::Next
            } else {
                ShortcutAction::Prev
            };
            if owner != action {
                return Some(format!(
                    "{} is already used by {}",
                    binding.label(),
                    owner.action_label()
                ));
            }
            // The action's own fixed arrow: assigning it as the
            // main binding too is harmless (chip shows it once).
            if binding.shift {
                return Some(format!(
                    "{} is already used by Choose a branch suggestion (local branch field)",
                    binding.label()
                ));
            }
            return None;
        }
        for other in ShortcutAction::ALL {
            if other != action && self.get(other) == binding {
                return Some(format!(
                    "{} is already used by {}",
                    binding.label(),
                    other.action_label()
                ));
            }
        }
        None
    }
}

/// One row of Settings > Shortcuts: a changeable shortcut, or a
/// fixed one (Enter in fields, branch-suggestion arrows, copy,
/// Esc) whose chip explains in its tooltip why it cannot change.
enum ShortcutRow {
    Changeable(ShortcutAction),
    Fixed {
        keys: &'static str,
        action: &'static str,
        why_fixed: &'static str,
    },
}

impl ShortcutRow {
    fn action_label(&self) -> &'static str {
        match self {
            ShortcutRow::Changeable(action) => action.action_label(),
            ShortcutRow::Fixed { action, .. } => action,
        }
    }

    fn keys_label(&self, bindings: &ShortcutBindings) -> String {
        match self {
            ShortcutRow::Changeable(action) => bindings.chip_label(*action),
            ShortcutRow::Fixed { keys, .. } => (*keys).to_owned(),
        }
    }
}

/// Every shortcut row, in display order: "keys \u{2014} action"
/// (e.g. "T \u{2014} Toggles dark/light"), searchable from the
/// Settings search box by the CURRENT binding text. Keep in sync
/// with the key handling in `eframe::App::ui`.
const SHORTCUT_ROWS: &[ShortcutRow] = &[
    ShortcutRow::Changeable(ShortcutAction::OpenSettings),
    ShortcutRow::Changeable(ShortcutAction::ToggleTheme),
    ShortcutRow::Changeable(ShortcutAction::Unified),
    ShortcutRow::Changeable(ShortcutAction::Split),
    ShortcutRow::Changeable(ShortcutAction::Next),
    ShortcutRow::Changeable(ShortcutAction::Prev),
    ShortcutRow::Changeable(ShortcutAction::Find),
    ShortcutRow::Fixed {
        keys: "Enter",
        action: "Compare (in a provider field) / next search match",
        why_fixed: "Enter is fixed: text fields and the search box use it to confirm",
    },
    ShortcutRow::Changeable(ShortcutAction::Compare),
    ShortcutRow::Fixed {
        keys: "Down / Up",
        action: "Choose a branch suggestion (local branch field)",
        why_fixed: "Down / Up are fixed in the branch field: they choose a suggestion",
    },
    ShortcutRow::Fixed {
        keys: "Ctrl/Cmd+C",
        action: "Copy the selected text",
        why_fixed: "Ctrl/Cmd+C is fixed: it is the platform copy shortcut",
    },
    ShortcutRow::Fixed {
        keys: "Esc",
        action: "Clear the selection / close Settings or suggestions",
        why_fixed: "Esc is fixed: it cancels and closes dialogs",
    },
];

/// A click in Settings > Shortcuts, applied after the modal
/// draws (rows borrow the bindings while drawing).
enum ShortcutUiAction {
    ToggleRecording(ShortcutAction),
    Reset(ShortcutAction),
    ResetAll,
}

impl SettingsTab {
    const ALL: [SettingsTab; 3] = [
        SettingsTab::Appearance,
        SettingsTab::Diff,
        SettingsTab::Shortcuts,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Appearance => "Appearance",
            SettingsTab::Diff => "Diff",
            SettingsTab::Shortcuts => "Shortcuts",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            SettingsTab::Appearance => "Appearance: theme light, dark or system",
            SettingsTab::Diff => "Diff: view mode, context lines, whitespace, viewed files",
            SettingsTab::Shortcuts => "Shortcuts: all keyboard shortcuts",
        }
    }
}

/// One editable/listed row of the Settings dialog; the search box
/// jumps to (and highlights) a row across categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsRowId {
    Theme,
    ViewMode,
    ContextLines,
    HideWhitespace,
    HideViewed,
    Shortcut(usize),
}

struct SettingsSearchEntry {
    id: SettingsRowId,
    tab: SettingsTab,
    /// Shown in the search results, e.g. "T \u{2014} Toggles dark/light".
    label: String,
    keywords: &'static str,
}

/// Every searchable setting, in dialog order: the editable rows of
/// Appearance/Diff, then every shortcut (so "dark", "whitespace" or
/// "Ctrl+," all find their row).
fn settings_search_entries(bindings: &ShortcutBindings) -> Vec<SettingsSearchEntry> {
    let mut entries = vec![
        SettingsSearchEntry {
            id: SettingsRowId::Theme,
            tab: SettingsTab::Appearance,
            label: "Theme".to_owned(),
            keywords: "appearance light dark system mode color colour t toggle",
        },
        SettingsSearchEntry {
            id: SettingsRowId::ViewMode,
            tab: SettingsTab::Diff,
            label: "View mode".to_owned(),
            keywords: "unified side-by-side split columns u s",
        },
        SettingsSearchEntry {
            id: SettingsRowId::ContextLines,
            tab: SettingsTab::Diff,
            label: "Context lines".to_owned(),
            keywords: "context lines unchanged around change 3 10 25",
        },
        SettingsSearchEntry {
            id: SettingsRowId::HideWhitespace,
            tab: SettingsTab::Diff,
            label: "Whitespace".to_owned(),
            keywords: "whitespace hide show ignore spaces tabs git -w",
        },
        SettingsSearchEntry {
            id: SettingsRowId::HideViewed,
            tab: SettingsTab::Diff,
            label: "Viewed files".to_owned(),
            keywords: "viewed eye seen files hide show",
        },
    ];
    for (i, row) in SHORTCUT_ROWS.iter().enumerate() {
        entries.push(SettingsSearchEntry {
            id: SettingsRowId::Shortcut(i),
            tab: SettingsTab::Shortcuts,
            // The label carries the CURRENT binding, so searching
            // the keys the user actually presses finds the row.
            label: format!(
                "{} \u{2014} {}",
                row.keys_label(bindings),
                row.action_label()
            ),
            keywords: match row {
                ShortcutRow::Changeable(_) => "shortcut keyboard key change rebind reset",
                ShortcutRow::Fixed { .. } => "shortcut keyboard key fixed",
            },
        });
    }
    entries
}

/// Case-insensitive settings search: every whitespace-separated term
/// must appear in the label, the keywords or the category name.
fn settings_search_matches(query: &str, bindings: &ShortcutBindings) -> Vec<SettingsSearchEntry> {
    let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
    if terms.is_empty() {
        return Vec::new();
    }
    settings_search_entries(bindings)
        .into_iter()
        .filter(|entry| {
            let haystack = format!(
                "{} {} {}",
                entry.label.to_lowercase(),
                entry.keywords,
                entry.tab.label().to_lowercase()
            );
            terms.iter().all(|term| haystack.contains(term.as_str()))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainTab {
    Diff,
    Commits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageViewMode {
    SideBySide,
    Slider,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Base,
    Head,
}

/// Where the currently shown diff came from; decides how image bytes
/// for changed image files can be obtained.
#[derive(Debug, Clone)]
#[allow(dead_code)] // some fields are only read on one target
enum DiffOrigin {
    Sample,
    /// A patch supplied as text/file (drag & drop, CLI `--patch`,
    /// MCP `open_diff`); it has no branches.
    Patch,
    Local {
        repo: String,
        base: String,
        head: String,
    },
    GitHub {
        owner_repo: String,
        base: String,
        head: String,
    },
    GitLab {
        instance: String,
        project: String,
        base: String,
        head: String,
    },
    Azure {
        #[allow(dead_code)]
        org: String,
        project: String,
        repo: String,
        base: String,
        head: String,
    },
}

/// The diff on screen is one commit's changes (not the whole branch
/// comparison). `branch_origin` in the app remembers where Back goes.
#[derive(Debug, Clone)]
struct CommitView {
    index: usize,
    short_hash: String,
    subject: String,
    /// Short parent hash, or "(root)" for a root commit.
    parent_label: String,
}

#[derive(Debug, Clone)]
struct DecodedImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[derive(Default)]
struct FileImages {
    base: Option<DecodedImage>,
    head: Option<DecodedImage>,
    base_tex: Option<TextureHandle>,
    head_tex: Option<TextureHandle>,
    error: Option<String>,
    loading: bool,
}

#[allow(dead_code)] // DroppedFile is only constructed on wasm
enum FetchMsg {
    Diff {
        label: String,
        origin: DiffOrigin,
        /// Effective base-side ref for content fetches: `None` while
        /// the merge-base is still unknown (GitHub/GitLab branch
        /// compare), `Some("")` for a root commit, else the ref.
        base_ref: Option<String>,
        result: Result<String, String>,
    },
    Commits(Result<Vec<CommitInfo>, String>),
    Image {
        generation: u64,
        source_index: usize,
        side: Side,
        result: Result<DecodedImage, String>,
    },
    DiffAndCommits {
        label: String,
        origin: DiffOrigin,
        base_ref: Option<String>,
        result: Result<(String, Vec<CommitInfo>), String>,
    },
    WholeFile {
        generation: u64,
        source_index: usize,
        side: Side,
        result: Result<Vec<u8>, String>,
    },
    /// One side of one file's contents, for context/whitespace
    /// regeneration (cached in the source state).
    FileContent {
        generation: u64,
        source_index: usize,
        side: Side,
        result: Result<Vec<u8>, String>,
    },
    /// Merge-base commit for a GitHub/GitLab branch compare, fetched
    /// on demand when contents are needed for regeneration.
    MergeBase {
        generation: u64,
        result: Result<String, String>,
    },
    AzureChanges {
        label: String,
        origin: DiffOrigin,
        commit: Option<CommitView>,
        result: Result<AzureChanges, String>,
    },
    CommitDiff {
        view: CommitView,
        label: String,
        origin: DiffOrigin,
        base_ref: Option<String>,
        result: Result<String, String>,
    },
    AzureFileContent {
        index: usize,
        side: Side,
        result: Result<Vec<u8>, String>,
    },
    DroppedFile {
        name: String,
        result: Result<Vec<u8>, String>,
    },
}

#[derive(Debug, Clone)]
pub struct AzureChange {
    /// Current (target-side) path, with leading `/` as Azure returns it.
    pub path: String,
    /// `originalPath` from the API: set when the item was renamed, so
    /// the base-side content must be fetched from this path instead.
    pub original_path: Option<String>,
    /// Lower-cased `changeType`. This is a flags enum, so combined
    /// values arrive comma-separated (e.g. `"rename, edit"`).
    pub change_type: String,
}

impl AzureChange {
    /// Exact flag-token match, so `undelete` is not read as `delete`
    /// and `sourceRename`/`targetRename` are not read as `rename`.
    pub fn has_change_token(&self, token: &str) -> bool {
        self.change_type
            .split(',')
            .any(|t| t.trim().eq_ignore_ascii_case(token))
    }

    pub fn is_add(&self) -> bool {
        self.has_change_token("add")
    }

    pub fn is_delete(&self) -> bool {
        self.has_change_token("delete")
    }

    /// Base-side path (original path for renames), without leading `/`.
    pub fn old_path(&self) -> &str {
        self.original_path
            .as_deref()
            .unwrap_or(&self.path)
            .trim_start_matches('/')
    }

    /// Target-side path, without leading `/`.
    pub fn new_path(&self) -> &str {
        self.path.trim_start_matches('/')
    }
}

/// Source-file metadata for one Azure change given its fetched
/// contents. Shared by the GUI assembly and the CLI summary so both
/// derive identical displays. A failed fetch must not look like a
/// whitespace-only edit (which ignore-whitespace would omit).
pub fn azure_source_file(
    change: &AzureChange,
    base_bytes: Option<&[u8]>,
    head_bytes: Option<&[u8]>,
    fetch_failed: bool,
) -> SourceFile {
    let binary = is_image_path(change.old_path())
        || is_image_path(change.new_path())
        || base_bytes.is_some_and(|b| b.contains(&0))
        || head_bytes.is_some_and(|b| b.contains(&0));
    let status = if change.is_add() {
        FileStatus::Added
    } else if change.is_delete() {
        FileStatus::Deleted
    } else if change.has_change_token("rename") {
        FileStatus::Renamed
    } else {
        FileStatus::Modified
    };
    SourceFile {
        old_path: Some(change.old_path().to_owned()),
        new_path: Some(change.new_path().to_owned()),
        status,
        binary,
        had_hunks: !binary && !fetch_failed && base_bytes != head_bytes,
    }
}

/// Parsed `diffs/commits` (branch/commit compare) or
/// `commits/{id}/changes` (root commit) response, REST 7.1.
#[derive(Debug, Clone)]
pub struct AzureChanges {
    pub changes: Vec<AzureChange>,
    /// Merge-base commit from `diffs/commits` (`commonCommit`), when
    /// present. Base-side contents are fetched at this commit so the
    /// generated diff is three-dot, like local git / GitHub.
    pub common_commit: Option<String>,
    /// True when the server returned only part of the change list
    /// (`allChangesIncluded: false`, or `changeCounts` exceeding the
    /// returned changes) despite the large `$top` we request.
    pub truncated: bool,
}

/// Accumulates Azure per-file contents until the diff can be assembled.
struct AzurePending {
    label: String,
    origin: DiffOrigin,
    commit: Option<CommitView>,
    changes: Vec<AzureChange>,
    truncated: bool,
    /// Effective base-side version contents were fetched at
    /// (merge-base `commonCommit`, parent commit, or base branch).
    base_version: String,
    base_version_type: String,
    head_version_type: String,
    base_contents: HashMap<usize, Result<Vec<u8>, String>>,
    head_contents: HashMap<usize, Result<Vec<u8>, String>>,
    remaining: usize,
}

/// The retained source of the displayed diff: the provider's file
/// list, its original hunks (stashed lazily, only once a transform
/// needs them), and the cached base/head contents fetched for
/// context expansion / ignore-whitespace regeneration. Replaced
/// wholesale on every new comparison, so cached contents can never
/// leak across provider inputs; `generation` tags async fetches so
/// stale results are dropped.
struct SourceState {
    generation: u64,
    files: Vec<SourceFile>,
    original: Option<ParsedDiff>,
    /// The displayed diff is still the untouched provider diff, so
    /// it can be stashed as `original` on the first transform.
    display_is_original: bool,
    contents: HashMap<usize, FileContents>,
    /// Effective base-side ref for content fetches (merge-base for
    /// branch compares, parent for single commits): `None` = merge
    /// base not fetched yet, `Some("")` = root commit / no base.
    base_ref: Option<String>,
    head_ref: String,
    /// Azure version types for `base_ref`/`head_ref` (`branch` or
    /// `commit`); unused by the other providers.
    base_version_type: String,
    head_version_type: String,
    contents_fetching: bool,
    merge_base_fetching: bool,
    merge_base_failed: bool,
    /// Queued content fetches (source index, side, path, ref),
    /// pumped a few at a time so expanding context on a huge
    /// comparison does not fire thousands of requests at once.
    content_queue: std::collections::VecDeque<(usize, Side, String, String)>,
    content_in_flight: usize,
}

impl Default for SourceState {
    fn default() -> Self {
        Self {
            generation: 0,
            files: Vec::new(),
            original: None,
            display_is_original: false,
            contents: HashMap::new(),
            base_ref: Some(String::new()),
            head_ref: String::new(),
            base_version_type: "branch".to_owned(),
            head_version_type: "branch".to_owned(),
            contents_fetching: false,
            merge_base_fetching: false,
            merge_base_failed: false,
            content_queue: std::collections::VecDeque::new(),
            content_in_flight: 0,
        }
    }
}

impl SourceState {
    fn has_base(&self) -> bool {
        self.base_ref.as_deref() != Some("")
    }

    /// Every file's needed contents have been fetched (or failed).
    fn contents_complete(&self) -> bool {
        self.files.iter().enumerate().all(|(i, file)| {
            self.contents
                .get(&i)
                .map(|c| c.is_complete(file, self.has_base()))
                .unwrap_or_else(|| file.needed_sides(self.has_base()) == (false, false))
        })
    }

    fn contents_failed(&self) -> usize {
        self.files
            .iter()
            .enumerate()
            .filter(|(i, file)| {
                self.contents
                    .get(i)
                    .map(|c| {
                        c.is_complete(file, self.has_base()) && !c.is_usable(file, self.has_base())
                    })
                    .unwrap_or(false)
            })
            .count()
    }
}

/// Review state carried across a local re-run of the same comparison
/// (context/whitespace toggle re-runs git), keyed by path.
struct PreservedState {
    title: String,
    selected_path: Option<String>,
    viewed_paths: HashSet<String>,
    collapsed_paths: HashSet<String>,
    md_paths: HashSet<String>,
    whole_paths: HashSet<String>,
    whole_content_by_path: HashMap<String, Result<String, String>>,
    images_by_path: HashMap<String, FileImages>,
}

/// One flattened, fixed-height row of the virtualized diff list.
#[derive(Debug, Clone, Copy)]
enum FlatRow {
    FileHeader(usize),
    HunkHeader(usize, usize),
    /// (file, hunk, line, counterpart line for word-diff)
    Unified(usize, usize, usize, Option<usize>),
    /// (file, hunk, paired row, base line, head line)
    Split(usize, usize, usize, Option<usize>, Option<usize>),
    Note(usize),
}

impl FlatRow {
    fn height(&self) -> f32 {
        match self {
            FlatRow::FileHeader(_) => 40.0,
            FlatRow::HunkHeader(..) => 20.0,
            FlatRow::Unified(..) | FlatRow::Split(..) => 18.0,
            FlatRow::Note(_) => 40.0,
        }
    }
}

/// A text-selection interaction reported by a diff cell. Cells are
/// drawn with `&self` (the diff is borrowed while drawing), so they
/// return events and the caller applies them with `&mut self`.
enum SelEvent {
    /// Drag started in a cell (`shift` extends the old selection).
    DragStart { pos: CellPos, shift: bool },
    /// The pointer moved over this cell during a selection drag.
    DragFocus { pos: CellPos },
    /// The selection drag ended; settle (copy cache + occurrences).
    DragStop,
    /// Plain click: collapse to `pos` (`shift` extends instead).
    Click { pos: CellPos, shift: bool },
    /// Double-click: select this byte range of the cell.
    Word {
        cell: CellId,
        range: std::ops::Range<usize>,
    },
    /// Triple-click: select the whole line.
    Line { cell: CellId, len: usize },
    /// Click on a hunk header: clear the selection.
    Clear,
}

pub struct DiffViewerApp {
    /// Theme choice (Dark/Light/System), persisted in Settings.
    theme: ThemePref,
    /// Resolved dark/light for the current frame (System resolved
    /// against the platform preference each frame).
    dark: bool,
    settings_open: bool,
    settings_tab: SettingsTab,
    /// Settings search box text (session-only, never persisted).
    settings_search: String,
    /// Row the settings search last jumped to; highlighted in the
    /// right pane until the dialog closes or a category is clicked.
    settings_highlight: Option<SettingsRowId>,
    /// User shortcut bindings (Settings > Shortcuts, persisted).
    shortcuts: ShortcutBindings,
    /// Shortcut currently recording a new key ("Press a key\u{2026}"
    /// chip), if any. Session-only.
    shortcut_recording: Option<ShortcutAction>,
    /// Why the last recorded key was rejected (conflict/reserved),
    /// shown under that shortcut's row. Session-only.
    shortcut_error: Option<(ShortcutAction, String)>,
    mode: SourceMode,
    view_mode: ViewMode,
    tab: MainTab,
    // Inputs
    repo_path: String,
    local_base: String,
    local_head: String,
    fetch_first: bool,
    gh_owner_repo: String,
    gh_base: String,
    gh_head: String,
    /// Session-only, never persisted.
    gh_token: String,
    gl_instance: String,
    gl_project: String,
    gl_base: String,
    gl_head: String,
    /// Session-only, never persisted.
    gl_token: String,
    az_org: String,
    az_project: String,
    az_repo: String,
    az_base: String,
    az_head: String,
    /// Session-only, never persisted.
    az_pat: String,
    // Current comparison
    title: String,
    diff: ParsedDiff,
    commits: Vec<CommitInfo>,
    selected_commit: Option<usize>,
    /// Some while the shown diff is a single commit's changes.
    commit_view: Option<CommitView>,
    /// Origin of the full branch comparison, for Back from a commit.
    branch_origin: Option<DiffOrigin>,
    origin: DiffOrigin,
    // Review state
    selected: Option<usize>,
    filter: String,
    viewed: Vec<bool>,
    hide_viewed: bool,
    md_preview: HashSet<usize>,
    collapsed_files: HashSet<usize>,
    images: HashMap<usize, FileImages>,
    image_mode: ImageViewMode,
    image_slider: f32,
    image_show_before: bool,
    ignore_whitespace: bool,
    context_lines: u32,
    search_query: String,
    /// Index into the *scoped* match list (all files in
    /// "Show all files diff" mode, the shown file otherwise).
    search_current: Option<usize>,
    search_scroll_pending: bool,
    /// (file, hunk, line) the diff should scroll to for the current
    /// search match; set on jump, consumed by the virtualized list.
    search_scroll_target: Option<(usize, usize, usize)>,
    /// Current Prev/Next navigation stop: (file, hunk) — hunk is None
    /// for single-stop files (binary/image/Markdown preview/whole file).
    nav_current: Option<(usize, Option<usize>)>,
    nav_scroll_pending: bool,
    /// Settled single-line selection text, for occurrence
    /// highlighting in the visible rows.
    selected_text: String,
    /// Custom drag selection over diff cells (see `selection`).
    selection: Option<Selection>,
    /// `diff_version` the selection was made against; a regenerated
    /// or replaced diff invalidates the row positions.
    selection_diff_version: u64,
    /// Copy text of the settled selection, for the right-click menu
    /// (the diff itself is borrowed out while cells are drawn).
    selection_cache: String,
    /// Last virtualized-diff scroll offset, for drag autoscroll.
    diff_scroll_offset: Vec2,
    /// Side-by-side split position: fraction of width for the base panel.
    split_ratio: f32,
    /// File-list sidebar width (px) and collapsed state.
    sidebar_width: f32,
    sidebar_collapsed: bool,
    sidebar_width_dirty: bool,
    /// Sidebar grouping (Tree/Flat, persisted) and collapsed tree
    /// folders (per comparison, by folder path).
    sidebar_grouping: SidebarGrouping,
    collapsed_folders: HashSet<String>,
    collapsed_folders_version: u64,
    /// Flattened sidebar rows, cached: rebuilt only when the diff,
    /// filter, hide-viewed, viewed state, grouping or collapsed
    /// folders change, never per frame.
    sidebar_rows: Vec<SidebarRow>,
    sidebar_rows_key: Option<(u64, String, bool, u64, SidebarGrouping, u64)>,
    /// Local branch autocomplete cache + open popup state.
    branch_cache: BranchCache,
    branch_popup: Option<BranchField>,
    branch_highlight: usize,
    /// Last provider inputs written to disk, for debounced
    /// persistence of typed-but-not-compared values (no tokens).
    last_persisted_inputs: RememberedInputs,
    inputs_dirty_since: Option<f64>,
    whole_file: HashSet<usize>,
    whole_file_content: HashMap<usize, Result<String, String>>,
    azure_pending: Option<AzurePending>,
    /// Retained source + content cache behind the displayed diff.
    source: SourceState,
    /// Displayed file index -> source file index (whitespace-only
    /// files are omitted from the display under ignore-whitespace).
    display_source: Vec<usize>,
    /// Viewed paths currently omitted from the display
    /// (whitespace-only files under ignore-whitespace), restored
    /// when they reappear and kept in persisted viewed state.
    viewed_omitted: HashSet<String>,
    preserve: Option<PreservedState>,
    diff_version: u64,
    flat_rows: Vec<FlatRow>,
    flat_offsets: Vec<f32>,
    flat_total_height: f32,
    flat_key: u64,
    /// Cached per-file (+adds, -dels), totals and longest line, computed
    /// once per diff instead of scanning every line every frame.
    file_stats: Vec<(usize, usize)>,
    /// Cached per-file unchanged context lines shown in the hunks
    /// (for hover tooltips; same refresh pass as `file_stats`).
    file_context_lines: Vec<usize>,
    total_additions: usize,
    total_deletions: usize,
    max_line_chars: usize,
    viewed_version: u64,
    visible_cache: Option<(u64, String, bool, u64, Vec<usize>)>,
    search_cache: Option<(u64, String, Vec<(usize, usize, usize)>)>,
    /// Cached scoped match count, keyed like `visible_cache` plus
    /// query/scope, so the per-frame label never rescans matches.
    search_count_cache: Option<(u64, String, Option<usize>, String, bool, u64, usize)>,
    md_content_cache: HashMap<usize, String>,
    launch: Option<LaunchConfig>,
    // Async / status
    status: String,
    error: Option<String>,
    pending: usize,
    tx: mpsc::Sender<FetchMsg>,
    rx: mpsc::Receiver<FetchMsg>,
    last_ctx: Option<egui::Context>,
}

impl Default for DiffViewerApp {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            theme: ThemePref::Dark,
            dark: true,
            settings_open: false,
            settings_tab: SettingsTab::Appearance,
            settings_search: String::new(),
            settings_highlight: None,
            shortcuts: ShortcutBindings::default(),
            shortcut_recording: None,
            shortcut_error: None,
            mode: SourceMode::Local,
            view_mode: ViewMode::Unified,
            tab: MainTab::Diff,
            repo_path: ".".to_owned(),
            local_base: "main".to_owned(),
            local_head: "origin/feature".to_owned(),
            fetch_first: false,
            gh_owner_repo: "emilk/egui".to_owned(),
            gh_base: "master".to_owned(),
            gh_head: "master".to_owned(),
            gh_token: String::new(),
            gl_instance: "https://gitlab.com".to_owned(),
            gl_project: "gitlab-org/gitlab".to_owned(),
            gl_base: "master".to_owned(),
            gl_head: "master".to_owned(),
            gl_token: String::new(),
            az_org: String::new(),
            az_project: String::new(),
            az_repo: String::new(),
            az_base: "main".to_owned(),
            az_head: "feature".to_owned(),
            az_pat: String::new(),
            title: String::new(),
            diff: ParsedDiff::default(),
            commits: Vec::new(),
            selected_commit: None,
            commit_view: None,
            branch_origin: None,
            origin: DiffOrigin::Sample,
            selected: None,
            filter: String::new(),
            viewed: Vec::new(),
            hide_viewed: false,
            md_preview: HashSet::new(),
            collapsed_files: HashSet::new(),
            images: HashMap::new(),
            image_mode: ImageViewMode::SideBySide,
            image_slider: 0.5,
            image_show_before: false,
            ignore_whitespace: false,
            context_lines: 3,
            search_query: String::new(),
            search_current: None,
            search_scroll_pending: false,
            search_scroll_target: None,
            nav_current: None,
            nav_scroll_pending: false,
            selected_text: String::new(),
            selection: None,
            selection_diff_version: 0,
            selection_cache: String::new(),
            diff_scroll_offset: Vec2::ZERO,
            split_ratio: 0.5,
            sidebar_width: 300.0,
            sidebar_collapsed: false,
            sidebar_width_dirty: false,
            sidebar_grouping: SidebarGrouping::Tree,
            collapsed_folders: HashSet::new(),
            collapsed_folders_version: 0,
            sidebar_rows: Vec::new(),
            sidebar_rows_key: None,
            branch_cache: BranchCache::default(),
            branch_popup: None,
            branch_highlight: 0,
            last_persisted_inputs: RememberedInputs::default(),
            inputs_dirty_since: None,
            whole_file: HashSet::new(),
            whole_file_content: HashMap::new(),
            azure_pending: None,
            source: SourceState::default(),
            display_source: Vec::new(),
            viewed_omitted: HashSet::new(),
            preserve: None,
            diff_version: 0,
            flat_rows: Vec::new(),
            flat_offsets: Vec::new(),
            flat_total_height: 0.0,
            flat_key: u64::MAX,
            file_stats: Vec::new(),
            file_context_lines: Vec::new(),
            total_additions: 0,
            total_deletions: 0,
            max_line_chars: 80,
            viewed_version: 0,
            visible_cache: None,
            search_cache: None,
            search_count_cache: None,
            md_content_cache: HashMap::new(),
            launch: None,
            status: String::new(),
            error: None,
            pending: 0,
            tx,
            rx,
            last_ctx: None,
        };
        let layout = load_layout_state();
        app.split_ratio = layout.split_ratio.clamp(0.2, 0.8);
        app.sidebar_width = layout.sidebar_width.clamp(200.0, 520.0);
        app.sidebar_collapsed = layout.sidebar_collapsed;
        app.theme = layout.theme;
        app.dark = layout.theme.resolve_dark(None);
        app.view_mode = layout.view_mode;
        app.ignore_whitespace = layout.ignore_whitespace;
        app.context_lines = layout.context_lines;
        app.hide_viewed = layout.hide_viewed;
        app.sidebar_grouping = layout.sidebar_grouping;
        app.shortcuts = layout.shortcuts;
        // Restore the last provider/repo/base/head (and every
        // provider's fields). Tokens are never persisted, so the
        // token fields always start empty. The sample diff is still
        // shown first; CLI / deep-link inputs override these fields.
        app.apply_remembered_inputs(&layout.inputs);
        app.last_persisted_inputs = layout.inputs;
        app.load_sample();
        app
    }
}

impl DiffViewerApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self::default()
    }

    pub fn with_launch_config(mut self, config: LaunchConfig) -> Self {
        // Only preferences actually given on the command line / deep
        // link override the persisted Settings.
        if let Some(theme) = config.theme {
            self.theme = theme;
            self.dark = theme.resolve_dark(None);
        }
        if let Some(ignore_whitespace) = config.ignore_whitespace {
            self.ignore_whitespace = ignore_whitespace;
        }
        if let Some(context_lines) = config.context_lines {
            self.context_lines = context_lines;
        }
        if let Some(split_view) = config.split_view {
            self.view_mode = if split_view {
                ViewMode::Split
            } else {
                ViewMode::Unified
            };
        }
        self.launch = Some(config);
        self
    }

    /// Apply CLI / deep-link launch parameters on the first frame
    /// (a Context is needed for the async providers).
    fn handle_launch_config(&mut self, ctx: &egui::Context) {
        let Some(config) = self.launch.take() else {
            return;
        };
        if let Some(patch) = config.patch_text {
            self.commits.clear();
            self.set_diff(
                patch,
                config.label.clone(),
                DiffOrigin::Patch,
                Some(String::new()),
            );
            return;
        }
        match config.provider.as_str() {
            "github" => {
                self.mode = SourceMode::GitHub;
                if let Some(repo) = config.repo {
                    self.gh_owner_repo = repo;
                }
                if let Some(base) = config.base {
                    self.gh_base = base;
                }
                if let Some(head) = config.head {
                    self.gh_head = head;
                }
                self.run_github_compare(ctx);
            }
            "gitlab" => {
                self.mode = SourceMode::GitLab;
                if let Some(instance) = config.instance {
                    self.gl_instance = instance;
                }
                if let Some(repo) = config.repo {
                    self.gl_project = repo;
                }
                if let Some(base) = config.base {
                    self.gl_base = base;
                }
                if let Some(head) = config.head {
                    self.gl_head = head;
                }
                self.run_gitlab_compare(ctx);
            }
            "azure" => {
                self.mode = SourceMode::Azure;
                if let Some(org) = config.org {
                    self.az_org = org;
                }
                if let Some(project) = config.project {
                    self.az_project = project;
                }
                if let Some(repo) = config.repo {
                    self.az_repo = repo;
                }
                if let Some(base) = config.base {
                    self.az_base = base;
                }
                if let Some(head) = config.head {
                    self.az_head = head;
                }
                self.run_azure_compare(ctx);
            }
            _ => {
                self.mode = SourceMode::Local;
                if let Some(repo) = config.repo {
                    self.repo_path = repo;
                }
                if let Some(base) = config.base {
                    self.local_base = base;
                }
                if let Some(head) = config.head {
                    self.local_head = head;
                }
                self.run_local_compare();
            }
        }
    }

    fn palette(&self) -> Palette {
        if self.dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    fn load_sample(&mut self) {
        self.commits = sample_commits();
        self.selected_commit = None;
        self.branch_origin = None;
        self.set_diff(
            SAMPLE_DIFF.to_owned(),
            SAMPLE_TITLE.to_owned(),
            DiffOrigin::Sample,
            Some(String::new()),
        );
        self.inject_sample_logo();
        self.status.clear();
    }

    /// Synthetic before/after pixels so the sample image viewer works
    /// offline (full sample diff and the logo commit's subset alike).
    fn inject_sample_logo(&mut self) {
        if let Some(idx) = self.diff.files.iter().position(FileDiff::is_image) {
            let (w, h, before, after) = sample_logo_pixels();
            self.images.insert(
                idx,
                FileImages {
                    base: Some(DecodedImage {
                        width: w,
                        height: h,
                        rgba: before,
                    }),
                    head: Some(DecodedImage {
                        width: w,
                        height: h,
                        rgba: after,
                    }),
                    ..Default::default()
                },
            );
        }
    }

    fn settings(&self) -> DiffSettings {
        DiffSettings {
            context_lines: self.context_lines as usize,
            ignore_whitespace: self.ignore_whitespace,
        }
    }

    fn set_diff(
        &mut self,
        text: String,
        title: String,
        origin: DiffOrigin,
        base_ref: Option<String>,
    ) {
        let parsed = parse_unified_diff(&text);
        self.set_parsed_diff(parsed, title, origin, base_ref);
    }

    fn set_parsed_diff(
        &mut self,
        parsed: ParsedDiff,
        title: String,
        origin: DiffOrigin,
        base_ref: Option<String>,
    ) {
        self.install_diff(parsed, title, origin, base_ref, None);
    }

    /// Install a freshly loaded comparison: retain its source (file
    /// list + effective refs, plus fetched contents when the caller
    /// already has them — Azure) and derive the displayed diff from
    /// it under the current context/whitespace settings. Local diffs
    /// arrive already generated by git with those settings; other
    /// providers are transformed from their hunks immediately and
    /// regenerated from contents once `ensure_contents` fetches them.
    fn install_diff(
        &mut self,
        parsed: ParsedDiff,
        title: String,
        origin: DiffOrigin,
        base_ref: Option<String>,
        prebuilt: Option<(SourceState, Vec<usize>)>,
    ) {
        let generation = self.source.generation.wrapping_add(1);
        let head_ref = match &origin {
            DiffOrigin::Local { head, .. }
            | DiffOrigin::GitHub { head, .. }
            | DiffOrigin::GitLab { head, .. }
            | DiffOrigin::Azure { head, .. } => head.clone(),
            DiffOrigin::Sample | DiffOrigin::Patch => String::new(),
        };
        let is_local = matches!(origin, DiffOrigin::Local { .. });
        let settings = self.settings();
        let (mut source, display, mapping) = match prebuilt {
            Some((mut source, mapping)) => {
                source.generation = generation;
                (source, parsed, mapping)
            }
            None => {
                let files: Vec<SourceFile> =
                    parsed.files.iter().map(SourceFile::from_file).collect();
                let mut source = SourceState {
                    generation,
                    files,
                    base_ref,
                    head_ref,
                    ..SourceState::default()
                };
                if is_local || settings == DiffSettings::default() {
                    // Displayed as-is: git already applied the
                    // settings, or the settings are the provider
                    // default. The original hunks are stashed lazily
                    // on the first transform, so a plain compare
                    // never clones the diff.
                    source.display_is_original = true;
                    let mapping = (0..parsed.files.len()).collect();
                    (source, parsed, mapping)
                } else {
                    let (display, mapping) = derive_display(
                        &source.files,
                        Some(&parsed),
                        &source.contents,
                        source.has_base(),
                        settings,
                    );
                    source.original = Some(parsed);
                    (source, display, mapping)
                }
            }
        };
        source.contents_fetching = false;
        source.merge_base_fetching = false;
        self.source = source;
        self.display_source = mapping;
        self.diff = display;
        // A fresh diff is the branch comparison unless the caller
        // (single-commit loading) marks it as a commit view after.
        self.commit_view = None;
        self.title = title;
        self.origin = origin;
        self.selected = None;
        self.viewed = vec![false; self.diff.files.len()];
        self.viewed_omitted.clear();
        self.md_preview.clear();
        self.collapsed_files.clear();
        self.collapsed_folders.clear();
        self.collapsed_folders_version = self.collapsed_folders_version.wrapping_add(1);
        self.whole_file.clear();
        self.whole_file_content.clear();
        self.search_current = None;
        self.nav_current = None;
        self.nav_scroll_pending = false;
        self.search_cache = None;
        self.search_count_cache = None;
        self.visible_cache = None;
        self.md_content_cache.clear();
        self.images.clear();
        self.refresh_display_stats();
        self.tab = MainTab::Diff;
        self.error = None;
        self.diff_version = self.diff_version.wrapping_add(1);
        self.status = if self.diff.files.is_empty() {
            if self.ignore_whitespace && !self.source.files.is_empty() {
                "No differences found (whitespace-only changes are hidden).".to_owned()
            } else {
                "No differences found (empty diff).".to_owned()
            }
        } else {
            String::new()
        };
        self.restore_viewed();
        self.apply_preserved_state();
        self.load_images_for_current_diff();
    }

    /// One pass over the displayed diff: per-file stats, totals and
    /// longest line, cached instead of scanning every line per frame.
    /// Stats always describe the derived (context/whitespace-applied)
    /// diff on screen.
    fn refresh_display_stats(&mut self) {
        let stats: Vec<(usize, usize, usize)> = self
            .diff
            .files
            .iter()
            .map(|f| (f.additions(), f.deletions(), f.context_lines()))
            .collect();
        self.file_context_lines = stats.iter().map(|s| s.2).collect();
        self.file_stats = stats.into_iter().map(|s| (s.0, s.1)).collect();
        self.total_additions = self.file_stats.iter().map(|s| s.0).sum();
        self.total_deletions = self.file_stats.iter().map(|s| s.1).sum();
        self.max_line_chars = self
            .diff
            .files
            .iter()
            .flat_map(|f| f.hunks.iter())
            .flat_map(|h| h.lines.iter())
            .map(|l| l.text.len())
            .max()
            .unwrap_or(80)
            .max(80);
    }

    /// Re-derive the displayed diff from the retained source under
    /// the current settings (contents when cached, provider hunks
    /// otherwise), preserving review state by source-file identity:
    /// selection, viewed, collapsed, previews, whole-file and images
    /// follow their file, and state for files the new settings omit
    /// (whitespace-only) is dropped until they reappear.
    fn derive_and_apply(&mut self) {
        let settings = self.settings();
        let stash_original = self.source.original.is_none() && self.source.display_is_original;
        let (display, mapping) = {
            let original = match &self.source.original {
                Some(original) => Some(original),
                None if self.source.display_is_original => Some(&self.diff),
                None => None,
            };
            derive_display(
                &self.source.files,
                original,
                &self.source.contents,
                self.source.has_base(),
                settings,
            )
        };
        // Old display index -> new display index, via source index.
        let new_index_of_source: HashMap<usize, usize> = mapping
            .iter()
            .enumerate()
            .map(|(new_idx, source_idx)| (*source_idx, new_idx))
            .collect();
        let remap = |old_idx: usize| -> Option<usize> {
            self.display_source
                .get(old_idx)
                .and_then(|source_idx| new_index_of_source.get(source_idx).copied())
        };
        self.selected = self.selected.and_then(remap);
        let mut viewed = vec![false; display.files.len()];
        for (old_idx, was_viewed) in self.viewed.iter().enumerate() {
            if *was_viewed {
                match remap(old_idx) {
                    Some(new_idx) => viewed[new_idx] = true,
                    None => {
                        if let Some(file) = self.diff.files.get(old_idx) {
                            self.viewed_omitted.insert(file.display_path().to_owned());
                        }
                    }
                }
            }
        }
        for (new_idx, file) in display.files.iter().enumerate() {
            if self.viewed_omitted.remove(file.display_path()) {
                viewed[new_idx] = true;
            }
        }
        self.viewed = viewed;
        self.collapsed_files = self
            .collapsed_files
            .iter()
            .filter_map(|&i| remap(i))
            .collect();
        self.md_preview = self.md_preview.iter().filter_map(|&i| remap(i)).collect();
        self.whole_file = self.whole_file.iter().filter_map(|&i| remap(i)).collect();
        self.whole_file_content = std::mem::take(&mut self.whole_file_content)
            .into_iter()
            .filter_map(|(i, content)| remap(i).map(|new_idx| (new_idx, content)))
            .collect();
        self.images = std::mem::take(&mut self.images)
            .into_iter()
            .filter_map(|(i, images)| remap(i).map(|new_idx| (new_idx, images)))
            .collect();
        self.nav_current = self
            .nav_current
            .and_then(|(file, _)| remap(file).map(|new_idx| (new_idx, None)));
        if stash_original {
            // First transform of a pristine provider diff: retain it
            // so toggling back (or a failed content fetch) can fall
            // back to the provider hunks.
            self.source.original = Some(std::mem::replace(&mut self.diff, display));
        } else {
            self.diff = display;
        }
        self.source.display_is_original = false;
        self.display_source = mapping;
        self.md_content_cache.clear();
        self.search_current = None;
        self.search_cache = None;
        self.search_count_cache = None;
        self.visible_cache = None;
        self.refresh_display_stats();
        self.diff_version = self.diff_version.wrapping_add(1);
        if let Some((file, _)) = self.nav_current {
            self.nav_current = Some(self.first_nav_stop(file));
        }
        if self.diff.files.is_empty() && !self.source.files.is_empty() && self.ignore_whitespace {
            self.status = "No differences found (whitespace-only changes are hidden).".to_owned();
        } else if !self.diff.files.is_empty() && self.status.starts_with("No differences found") {
            self.status.clear();
        }
    }

    /// Snapshot review state by path before a local re-run of the
    /// same comparison (git regenerates the diff, indices may shift).
    fn snapshot_preserved_state(&mut self) {
        let path_of = |idx: usize| {
            self.diff
                .files
                .get(idx)
                .map(|f| f.display_path().to_owned())
        };
        self.preserve = Some(PreservedState {
            title: self.title.clone(),
            selected_path: self.selected.and_then(path_of),
            viewed_paths: self
                .viewed
                .iter()
                .enumerate()
                .filter(|(_, v)| **v)
                .filter_map(|(i, _)| path_of(i))
                .chain(self.viewed_omitted.iter().cloned())
                .collect(),
            collapsed_paths: self
                .collapsed_files
                .iter()
                .filter_map(|&i| path_of(i))
                .collect(),
            md_paths: self.md_preview.iter().filter_map(|&i| path_of(i)).collect(),
            whole_paths: self.whole_file.iter().filter_map(|&i| path_of(i)).collect(),
            whole_content_by_path: std::mem::take(&mut self.whole_file_content)
                .into_iter()
                .filter_map(|(i, content)| path_of(i).map(|path| (path, content)))
                .collect(),
            images_by_path: std::mem::take(&mut self.images)
                .into_iter()
                .filter_map(|(i, images)| path_of(i).map(|path| (path, images)))
                .collect(),
        });
    }

    fn apply_preserved_state(&mut self) {
        let Some(preserved) = self.preserve.take() else {
            return;
        };
        if preserved.title != self.title {
            return;
        }
        for (idx, file) in self.diff.files.iter().enumerate() {
            let path = file.display_path();
            if preserved.selected_path.as_deref() == Some(path) {
                self.selected = Some(idx);
            }
            if preserved.viewed_paths.contains(path) {
                self.viewed[idx] = true;
            }
            if preserved.collapsed_paths.contains(path) {
                self.collapsed_files.insert(idx);
            }
            if preserved.md_paths.contains(path) {
                self.md_preview.insert(idx);
            }
            if preserved.whole_paths.contains(path) {
                self.whole_file.insert(idx);
            }
        }
        for path in &preserved.viewed_paths {
            if !self.diff.files.iter().any(|f| f.display_path() == path) {
                self.viewed_omitted.insert(path.clone());
            }
        }
        for (path, content) in preserved.whole_content_by_path {
            if let Some(idx) = self
                .diff
                .files
                .iter()
                .position(|f| f.display_path() == path)
            {
                self.whole_file_content.insert(idx, content);
            }
        }
        for (path, images) in preserved.images_by_path {
            if let Some(idx) = self
                .diff
                .files
                .iter()
                .position(|f| f.display_path() == path)
            {
                self.images.insert(idx, images);
            }
        }
    }

    /// Fetch/decode before/after bytes for every changed image file,
    /// using whatever source the current diff came from.
    fn load_images_for_current_diff(&mut self) {
        // (display index, source index, status, old path, new path);
        // files whose images survived a settings re-run are skipped.
        let image_files: Vec<(usize, usize, FileStatus, Option<String>, Option<String>)> = self
            .diff
            .files
            .iter()
            .enumerate()
            .filter(|(i, f)| f.is_image() && !self.images.contains_key(i))
            .map(|(i, f)| {
                (
                    i,
                    self.display_source.get(i).copied().unwrap_or(i),
                    f.status,
                    f.old_path.clone(),
                    f.new_path.clone(),
                )
            })
            .collect();
        if image_files.is_empty() {
            return;
        }
        match self.origin.clone() {
            DiffOrigin::Sample | DiffOrigin::Patch => {
                // Sample pixels are injected by load_sample(); a patch
                // diff carries no image bytes (placeholder is shown).
            }
            DiffOrigin::Local { repo, base, head } => {
                for (idx, _source_index, status, old_path, new_path) in image_files {
                    let mut entry = FileImages::default();
                    if status != FileStatus::Added {
                        if let Some(path) = &old_path {
                            match local_git_show(&repo, &base, path) {
                                Ok(bytes) => match decode_image(&bytes) {
                                    Ok(img) => entry.base = Some(img),
                                    Err(e) => entry.error = Some(e),
                                },
                                Err(e) => entry.error = Some(e),
                            }
                        }
                    }
                    if status != FileStatus::Deleted {
                        if let Some(path) = &new_path {
                            match local_git_show(&repo, &head, path) {
                                Ok(bytes) => match decode_image(&bytes) {
                                    Ok(img) => entry.head = Some(img),
                                    Err(e) => entry.error = Some(e),
                                },
                                Err(e) => entry.error = Some(e),
                            }
                        }
                    }
                    self.images.insert(idx, entry);
                }
            }
            DiffOrigin::GitHub { base, head, .. } | DiffOrigin::GitLab { base, head, .. } => {
                let Some(ctx) = self.last_ctx.clone() else {
                    return;
                };
                // Base side at the merge-base/parent when known.
                let base_ref = match &self.source.base_ref {
                    Some(r) if !r.is_empty() => r.clone(),
                    _ => base,
                };
                let provider = match &self.origin {
                    DiffOrigin::GitHub { .. } => "GitHub",
                    _ => "GitLab",
                };
                let generation = self.source.generation;
                for (idx, source_index, status, old_path, new_path) in image_files {
                    let mut requests = Vec::new();
                    if status != FileStatus::Added {
                        if let Some(path) = old_path {
                            requests.push((Side::Base, path, base_ref.clone()));
                        }
                    }
                    if status != FileStatus::Deleted {
                        if let Some(path) = new_path {
                            requests.push((Side::Head, path, head.clone()));
                        }
                    }
                    self.images.insert(
                        idx,
                        FileImages {
                            loading: !requests.is_empty(),
                            ..Default::default()
                        },
                    );
                    for (side, path, git_ref) in requests {
                        let Some(request) = self.content_request(&path, &git_ref, side) else {
                            continue;
                        };
                        self.pending += 1;
                        let tx = self.tx.clone();
                        let ctx = ctx.clone();
                        ehttp::fetch(request, move |result| {
                            let decoded = result
                                .map_err(|e| format!("{provider} image fetch failed: {e}"))
                                .and_then(|resp| {
                                    if resp.ok {
                                        decode_image(&resp.bytes)
                                    } else {
                                        Err(provider_http_error(provider, &resp))
                                    }
                                });
                            let _ = tx.send(FetchMsg::Image {
                                generation,
                                source_index,
                                side,
                                result: decoded,
                            });
                            ctx.request_repaint();
                        });
                    }
                }
            }
            DiffOrigin::Azure { .. } => {
                // Image bytes are fetched with the file contents and
                // injected by finish_azure_compare().
            }
        }
    }

    fn poll_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            match msg {
                FetchMsg::Diff {
                    label,
                    origin,
                    base_ref,
                    result,
                } => match result {
                    Ok(text) => self.set_diff(text, label, origin, base_ref),
                    Err(e) => self.error = Some(e),
                },
                FetchMsg::Commits(result) => match result {
                    Ok(commits) => {
                        self.commits = commits;
                        self.selected_commit = None;
                    }
                    Err(e) => {
                        self.commits.clear();
                        self.status = format!("Commits unavailable: {e}");
                    }
                },
                FetchMsg::DiffAndCommits {
                    label,
                    origin,
                    base_ref,
                    result,
                } => match result {
                    Ok((text, commits)) => {
                        self.commits = commits;
                        self.selected_commit = None;
                        self.set_diff(text, label, origin, base_ref);
                    }
                    Err(e) => self.error = Some(e),
                },
                FetchMsg::WholeFile {
                    generation,
                    source_index,
                    side,
                    result,
                } => {
                    if generation == self.source.generation {
                        // Cache the bytes for regeneration too, so a
                        // later context/whitespace toggle reuses them.
                        if let Ok(bytes) = &result {
                            let entry = self.source.contents.entry(source_index).or_default();
                            match side {
                                Side::Base => entry.base = Some(Ok(bytes.clone())),
                                Side::Head => entry.head = Some(Ok(bytes.clone())),
                            }
                        }
                        if let Some(display_idx) =
                            self.display_source.iter().position(|&i| i == source_index)
                        {
                            let text = result.and_then(|bytes| {
                                String::from_utf8(bytes)
                                    .map_err(|_| "File is not valid UTF-8 text.".to_owned())
                            });
                            self.whole_file_content.insert(display_idx, text);
                        }
                    }
                }
                FetchMsg::FileContent {
                    generation,
                    source_index,
                    side,
                    result,
                } => {
                    if generation == self.source.generation {
                        self.source.content_in_flight =
                            self.source.content_in_flight.saturating_sub(1);
                        let entry = self.source.contents.entry(source_index).or_default();
                        match side {
                            Side::Base => entry.base = Some(result),
                            Side::Head => entry.head = Some(result),
                        }
                        self.pump_content_fetches(ctx);
                        if self.source.contents_fetching
                            && self.source.content_queue.is_empty()
                            && self.source.content_in_flight == 0
                            && self.source.contents_complete()
                        {
                            self.source.contents_fetching = false;
                            // One regeneration once everything is in,
                            // not one per arriving file.
                            self.derive_and_apply();
                            let failed = self.source.contents_failed();
                            self.status = if failed > 0 {
                                format!(
                                    "Could not fetch contents for {failed} file(s); \
                                     those keep the provider diff."
                                )
                            } else {
                                String::new()
                            };
                        }
                    }
                }
                FetchMsg::MergeBase { generation, result } => {
                    if generation == self.source.generation {
                        self.source.merge_base_fetching = false;
                        match result {
                            Ok(sha) => {
                                self.source.base_ref = Some(sha);
                                self.ensure_contents(ctx);
                            }
                            Err(e) => {
                                // Keep the transformed provider diff
                                // (whitespace filtered, context as
                                // sent) rather than regenerating
                                // against the wrong base.
                                self.source.merge_base_failed = true;
                                self.status = format!(
                                    "Could not resolve the merge base, so context \
                                     expansion is unavailable for this comparison: {e}"
                                );
                            }
                        }
                    }
                }
                FetchMsg::AzureChanges {
                    label,
                    origin,
                    commit,
                    result,
                } => match result {
                    Ok(changes) => {
                        self.start_azure_content_fetches(ctx, label, origin, commit, changes)
                    }
                    Err(e) => {
                        self.status.clear();
                        self.error = Some(e);
                    }
                },
                FetchMsg::CommitDiff {
                    view,
                    label,
                    origin,
                    base_ref,
                    result,
                } => match result {
                    Ok(text) => {
                        self.selected_commit = Some(view.index);
                        self.set_diff(text, label, origin, base_ref);
                        self.commit_view = Some(view);
                    }
                    Err(e) => {
                        self.status.clear();
                        self.error = Some(e);
                    }
                },
                FetchMsg::AzureFileContent {
                    index,
                    side,
                    result,
                } => {
                    let mut done = false;
                    if let Some(pending) = self.azure_pending.as_mut() {
                        match side {
                            Side::Base => {
                                pending.base_contents.insert(index, result);
                            }
                            Side::Head => {
                                pending.head_contents.insert(index, result);
                            }
                        }
                        pending.remaining = pending.remaining.saturating_sub(1);
                        done = pending.remaining == 0;
                    }
                    if done {
                        self.finish_azure_compare();
                    }
                }
                FetchMsg::DroppedFile { name, result } => match result {
                    Ok(bytes) => self.handle_dropped_bytes(&name, bytes),
                    Err(e) => self.error = Some(format!("Could not read dropped file {name}: {e}")),
                },
                FetchMsg::Image {
                    generation,
                    source_index,
                    side,
                    result,
                } => {
                    if generation == self.source.generation {
                        if let Some(display_idx) =
                            self.display_source.iter().position(|&i| i == source_index)
                        {
                            let entry = self.images.entry(display_idx).or_default();
                            entry.loading = false;
                            match result {
                                Ok(img) => match side {
                                    Side::Base => entry.base = Some(img),
                                    Side::Head => entry.head = Some(img),
                                },
                                Err(e) => entry.error = Some(e),
                            }
                        }
                    }
                }
            }
        }
    }

    /// Fetch base/head contents for regeneration when the current
    /// settings need them and they are not cached yet. Called when
    /// settings change and once per frame (a cheap state check), so a
    /// comparison loaded with non-default settings, or a merge-base
    /// arriving late, starts fetching without extra wiring. Contents
    /// are fetched at most once per comparison: later toggles reuse
    /// the cache and only regenerate.
    fn ensure_contents(&mut self, ctx: &egui::Context) {
        if !self.settings().needs_contents()
            || self.source.contents_fetching
            || self.source.merge_base_fetching
            || self.source.merge_base_failed
        {
            return;
        }
        if !matches!(
            self.origin,
            DiffOrigin::GitHub { .. } | DiffOrigin::GitLab { .. } | DiffOrigin::Azure { .. }
        ) {
            return;
        }
        if self.source.contents_complete() {
            return;
        }
        if self.source.base_ref.is_none() {
            self.fetch_merge_base(ctx);
            return;
        }
        let base_ref = self.source.base_ref.clone().unwrap_or_default();
        let head_ref = self.source.head_ref.clone();
        let has_base = self.source.has_base();
        // Queue (source index, side, path, ref) still missing from
        // the cache; sides without a path are recorded as failed so
        // this does not repeat every frame.
        let mut queued_files = HashSet::new();
        for (index, file) in self.source.files.iter().enumerate() {
            let (need_base, need_head) = file.needed_sides(has_base);
            let (missing_base, missing_head) = match self.source.contents.get(&index) {
                Some(cached) => (cached.base.is_none(), cached.head.is_none()),
                None => (true, true),
            };
            if need_base && missing_base {
                match &file.old_path {
                    Some(path) => {
                        queued_files.insert(index);
                        self.source.content_queue.push_back((
                            index,
                            Side::Base,
                            path.clone(),
                            base_ref.clone(),
                        ));
                    }
                    None => {
                        self.source.contents.entry(index).or_default().base =
                            Some(Err("No base path for this file.".to_owned()));
                    }
                }
            }
            if need_head && missing_head {
                match &file.new_path {
                    Some(path) => {
                        queued_files.insert(index);
                        self.source.content_queue.push_back((
                            index,
                            Side::Head,
                            path.clone(),
                            head_ref.clone(),
                        ));
                    }
                    None => {
                        self.source.contents.entry(index).or_default().head =
                            Some(Err("No head path for this file.".to_owned()));
                    }
                }
            }
        }
        if self.source.content_queue.is_empty() {
            // Everything needed was already cached (e.g. via
            // whole-file fetches): just regenerate.
            self.derive_and_apply();
            return;
        }
        self.source.contents_fetching = true;
        self.status = format!(
            "Fetching file contents for context/whitespace ({} file(s))\u{2026}",
            queued_files.len()
        );
        self.pump_content_fetches(ctx);
    }

    /// Start queued content fetches, at most a few in flight, so a
    /// huge comparison does not fire thousands of requests (and hit
    /// provider rate limits) at once. Called when the queue is
    /// filled and as each fetch lands.
    fn pump_content_fetches(&mut self, ctx: &egui::Context) {
        const MAX_IN_FLIGHT: usize = 8;
        while self.source.content_in_flight < MAX_IN_FLIGHT {
            let Some((source_index, side, path, git_ref)) = self.source.content_queue.pop_front()
            else {
                break;
            };
            let Some(request) = self.content_request(&path, &git_ref, side) else {
                let entry = self.source.contents.entry(source_index).or_default();
                match side {
                    Side::Base => entry.base = Some(Err("No content source.".to_owned())),
                    Side::Head => entry.head = Some(Err("No content source.".to_owned())),
                }
                continue;
            };
            self.source.content_in_flight += 1;
            self.pending += 1;
            let generation = self.source.generation;
            let provider = match &self.origin {
                DiffOrigin::GitHub { .. } => "GitHub",
                DiffOrigin::GitLab { .. } => "GitLab",
                _ => "Azure DevOps",
            };
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            ehttp::fetch(request, move |result| {
                let bytes = result
                    .map_err(|e| format!("{provider} content fetch failed: {e}"))
                    .and_then(|resp| {
                        if resp.ok {
                            Ok(resp.bytes)
                        } else {
                            Err(provider_http_error(provider, &resp))
                        }
                    });
                let _ = tx.send(FetchMsg::FileContent {
                    generation,
                    source_index,
                    side,
                    result: bytes,
                });
                ctx.request_repaint();
            });
        }
    }

    /// Raw-content request for one file side, per provider. The one
    /// place content URLs/auth are built, shared by regeneration
    /// fetches and whole-file fetches.
    fn content_request(&self, path: &str, git_ref: &str, side: Side) -> Option<ehttp::Request> {
        match &self.origin {
            DiffOrigin::GitHub { owner_repo, .. } => {
                let url = github_content_url(owner_repo, path, git_ref);
                let mut request = ehttp::Request::get(url);
                request
                    .headers
                    .insert("Accept", "application/vnd.github.raw+json");
                request.headers.insert("User-Agent", "diffosaur");
                if !self.gh_token.trim().is_empty() {
                    request
                        .headers
                        .insert("Authorization", format!("Bearer {}", self.gh_token.trim()));
                }
                Some(request)
            }
            DiffOrigin::GitLab {
                instance, project, ..
            } => {
                let url = gitlab_content_url(instance, project, path, git_ref);
                let mut request = ehttp::Request::get(url);
                request.headers.insert("User-Agent", "diffosaur");
                if !self.gl_token.trim().is_empty() {
                    request
                        .headers
                        .insert("PRIVATE-TOKEN", self.gl_token.trim());
                }
                Some(request)
            }
            DiffOrigin::Azure {
                org, project, repo, ..
            } => {
                let version_type = match side {
                    Side::Base => &self.source.base_version_type,
                    Side::Head => &self.source.head_version_type,
                };
                let url = azure_item_url(
                    &azure_base_url(org, project, repo),
                    path,
                    git_ref,
                    version_type,
                );
                let mut request = self.azure_request(url);
                request.headers.insert("Accept", "application/octet-stream");
                Some(request)
            }
            DiffOrigin::Sample | DiffOrigin::Patch | DiffOrigin::Local { .. } => None,
        }
    }

    /// Resolve the merge-base commit for a GitHub/GitLab branch
    /// compare, so base-side contents regenerate the same three-dot
    /// diff the provider sent (fetching the base branch tip instead
    /// would reverse base-side changes into the diff).
    fn fetch_merge_base(&mut self, ctx: &egui::Context) {
        let generation = self.source.generation;
        let (url, parse): (String, fn(&[u8]) -> Result<String, String>) = match &self.origin {
            DiffOrigin::GitHub {
                owner_repo,
                base,
                head,
            } => (
                format!(
                    "https://api.github.com/repos/{}/compare/{}...{}",
                    owner_repo,
                    percent_encode(base),
                    percent_encode(head)
                ),
                parse_github_merge_base,
            ),
            DiffOrigin::GitLab {
                instance,
                project,
                base,
                head,
            } => (
                gitlab_merge_base_url(instance, project, base, head),
                parse_gitlab_merge_base,
            ),
            _ => return,
        };
        let provider = match &self.origin {
            DiffOrigin::GitHub { .. } => "GitHub",
            _ => "GitLab",
        };
        let mut request = ehttp::Request::get(url);
        request.headers.insert("Accept", "application/json");
        request.headers.insert("User-Agent", "diffosaur");
        match &self.origin {
            DiffOrigin::GitHub { .. } if !self.gh_token.trim().is_empty() => {
                request
                    .headers
                    .insert("Authorization", format!("Bearer {}", self.gh_token.trim()));
            }
            DiffOrigin::GitLab { .. } if !self.gl_token.trim().is_empty() => {
                request
                    .headers
                    .insert("PRIVATE-TOKEN", self.gl_token.trim());
            }
            _ => {}
        }
        self.source.merge_base_fetching = true;
        self.pending += 1;
        self.status = "Resolving merge base\u{2026}".to_owned();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        ehttp::fetch(request, move |result| {
            let parsed = result
                .map_err(|e| format!("{provider} request failed: {e}"))
                .and_then(|resp| {
                    if resp.ok {
                        parse(&resp.bytes)
                    } else {
                        Err(provider_http_error(provider, &resp))
                    }
                });
            let _ = tx.send(FetchMsg::MergeBase {
                generation,
                result: parsed,
            });
            ctx.request_repaint();
        });
    }

    /// Context/whitespace changed in Settings > Diff: local re-runs git
    /// with `-U`/`-w` (authoritative, preserving review state);
    /// every other provider re-derives from the retained source and
    /// fetches contents once if the new settings need them. Works
    /// the same in branch and single-commit views.
    fn on_diff_settings_changed(&mut self, ctx: &egui::Context) {
        if matches!(self.origin, DiffOrigin::Local { .. }) {
            self.snapshot_preserved_state();
            if let Some(view) = self.commit_view.clone() {
                self.open_commit_diff(ctx, view.index);
            } else {
                self.run_local_compare();
            }
        } else {
            self.derive_and_apply();
            self.ensure_contents(ctx);
        }
    }

    /// Branches of the comparison currently loaded, if it came from a
    /// two-branch source (sample/patch diffs have no branches).
    fn loaded_branches(&self) -> Option<(String, String)> {
        let (base, head) = match &self.origin {
            DiffOrigin::Local { base, head, .. }
            | DiffOrigin::GitHub { base, head, .. }
            | DiffOrigin::GitLab { base, head, .. }
            | DiffOrigin::Azure { base, head, .. } => (base, head),
            DiffOrigin::Sample | DiffOrigin::Patch => return None,
        };
        if base.trim().is_empty() || head.trim().is_empty() {
            None
        } else {
            Some((base.clone(), head.clone()))
        }
    }

    /// Whether the current provider's base/head fields are both filled,
    /// i.e. there are two branches to swap.
    fn swap_available(&self) -> bool {
        let (base, head) = match self.mode {
            SourceMode::Local => (&self.local_base, &self.local_head),
            SourceMode::GitHub => (&self.gh_base, &self.gh_head),
            SourceMode::GitLab => (&self.gl_base, &self.gl_head),
            SourceMode::Azure => (&self.az_base, &self.az_head),
        };
        !base.trim().is_empty() && !head.trim().is_empty()
    }

    /// Snapshot of the current provider inputs for persistence.
    /// Tokens/PATs are not included, by construction.
    fn remembered_inputs(&self) -> RememberedInputs {
        RememberedInputs {
            provider: self.mode,
            repo_path: self.repo_path.clone(),
            local_base: self.local_base.clone(),
            local_head: self.local_head.clone(),
            fetch_first: self.fetch_first,
            gh_owner_repo: self.gh_owner_repo.clone(),
            gh_base: self.gh_base.clone(),
            gh_head: self.gh_head.clone(),
            gl_instance: self.gl_instance.clone(),
            gl_project: self.gl_project.clone(),
            gl_base: self.gl_base.clone(),
            gl_head: self.gl_head.clone(),
            az_org: self.az_org.clone(),
            az_project: self.az_project.clone(),
            az_repo: self.az_repo.clone(),
            az_base: self.az_base.clone(),
            az_head: self.az_head.clone(),
        }
    }

    fn apply_remembered_inputs(&mut self, inputs: &RememberedInputs) {
        self.mode = inputs.provider;
        self.repo_path = inputs.repo_path.clone();
        self.local_base = inputs.local_base.clone();
        self.local_head = inputs.local_head.clone();
        self.fetch_first = inputs.fetch_first;
        self.gh_owner_repo = inputs.gh_owner_repo.clone();
        self.gh_base = inputs.gh_base.clone();
        self.gh_head = inputs.gh_head.clone();
        self.gl_instance = inputs.gl_instance.clone();
        self.gl_project = inputs.gl_project.clone();
        self.gl_base = inputs.gl_base.clone();
        self.gl_head = inputs.gl_head.clone();
        self.az_org = inputs.az_org.clone();
        self.az_project = inputs.az_project.clone();
        self.az_repo = inputs.az_repo.clone();
        self.az_base = inputs.az_base.clone();
        self.az_head = inputs.az_head.clone();
    }

    /// Why Compare is unavailable for the current provider inputs,
    /// or `None` when it can run. Mirrors the validation in the
    /// `run_*_compare` methods, which stay as the backstop for
    /// CLI/deep-link launches.
    fn compare_missing(&self) -> Option<String> {
        compare_missing(&self.remembered_inputs(), !cfg!(target_arch = "wasm32"))
    }

    fn run_current_compare(&mut self, ctx: &egui::Context) {
        match self.mode {
            SourceMode::Local => self.run_local_compare(),
            SourceMode::GitHub => self.run_github_compare(ctx),
            SourceMode::GitLab => self.run_gitlab_compare(ctx),
            SourceMode::Azure => self.run_azure_compare(ctx),
        }
    }

    /// Load the local branch list if the cache is stale (repo path
    /// changed since it was loaded) or `force` is set. Called on
    /// branch-field focus / popup open / refresh click only, so git
    /// never runs per frame or per keystroke.
    fn ensure_branches(&mut self, force: bool) {
        let repo = self.repo_path.trim().to_owned();
        if !force && self.branch_cache.loaded && self.branch_cache.repo == repo {
            return;
        }
        self.branch_cache.repo = repo.clone();
        self.branch_cache.loaded = true;
        if repo.is_empty() {
            self.branch_cache.branches.clear();
            self.branch_cache.error = Some("Enter a repository path first".to_owned());
            return;
        }
        match run_git(&repo, &["branch", "-a", "--format=%(refname:short)"]) {
            Ok(text) => {
                self.branch_cache.branches = parse_git_branches(&text);
                self.branch_cache.error = None;
            }
            Err(e) => {
                self.branch_cache.branches.clear();
                self.branch_cache.error = Some(if e.is_empty() {
                    "git branch failed for this repository".to_owned()
                } else {
                    e
                });
            }
        }
    }

    /// Swap the branches of the loaded comparison (center swap button):
    /// sync the provider fields/mode to what is on screen first, then
    /// swap and rerun, so edited-but-not-compared fields can't hijack it.
    fn swap_loaded_branches(&mut self, ctx: &egui::Context) {
        let Some((base, head)) = self.loaded_branches() else {
            return;
        };
        match &self.origin {
            DiffOrigin::Local { .. } => {
                self.mode = SourceMode::Local;
                self.local_base = base;
                self.local_head = head;
            }
            DiffOrigin::GitHub { .. } => {
                self.mode = SourceMode::GitHub;
                self.gh_base = base;
                self.gh_head = head;
            }
            DiffOrigin::GitLab { .. } => {
                self.mode = SourceMode::GitLab;
                self.gl_base = base;
                self.gl_head = head;
            }
            DiffOrigin::Azure { .. } => {
                self.mode = SourceMode::Azure;
                self.az_base = base;
                self.az_head = head;
            }
            DiffOrigin::Sample | DiffOrigin::Patch => return,
        }
        self.swap_base_head(ctx);
    }

    fn swap_base_head(&mut self, ctx: &egui::Context) {
        std::mem::swap(&mut self.local_base, &mut self.local_head);
        std::mem::swap(&mut self.gh_base, &mut self.gh_head);
        std::mem::swap(&mut self.gl_base, &mut self.gl_head);
        std::mem::swap(&mut self.az_base, &mut self.az_head);
        match self.mode {
            SourceMode::Local => self.run_local_compare(),
            SourceMode::GitHub => self.run_github_compare(ctx),
            SourceMode::GitLab => self.run_gitlab_compare(ctx),
            SourceMode::Azure => self.run_azure_compare(ctx),
        }
    }

    /// Clicking a commit loads that single commit's diff (parent ->
    /// commit) into the Diff view. The full branch comparison stays
    /// one Back click away (`branch_origin`).
    fn open_commit_diff(&mut self, ctx: &egui::Context, index: usize) {
        let Some(commit) = self.commits.get(index).cloned() else {
            return;
        };
        self.selected_commit = Some(index);
        self.error = None;
        self.status.clear();
        if self.commit_view.is_none() {
            // Remember the branch comparison we are leaving; clicking
            // another commit from inside a commit view keeps it.
            self.branch_origin = Some(self.origin.clone());
        }
        let parent = commit.parents.first().cloned().unwrap_or_default();
        let view = CommitView {
            index,
            short_hash: commit.short_hash.clone(),
            subject: commit.subject.clone(),
            parent_label: if parent.is_empty() {
                "(root)".to_owned()
            } else {
                parent.chars().take(7).collect()
            },
        };
        let label = format!("{} {}", commit.short_hash, commit.subject);
        match self.origin.clone() {
            DiffOrigin::Sample => {
                let keep = sample_commit_files(index);
                let mut parsed = parse_unified_diff(SAMPLE_DIFF);
                parsed.files.retain(|f| keep.contains(&f.display_path()));
                self.set_parsed_diff(parsed, label, DiffOrigin::Sample, Some(String::new()));
                self.commit_view = Some(view);
                self.inject_sample_logo();
            }
            DiffOrigin::Patch => {
                self.error = Some("A dropped patch has no commits to inspect.".to_owned());
            }
            DiffOrigin::Local { repo, .. } => {
                let context_arg = format!("-U{}", self.context_lines);
                let mut args = vec!["diff", "--no-color", &context_arg];
                if self.ignore_whitespace {
                    args.push("-w");
                }
                // Root commit: diff against the empty tree via show.
                let result = if parent.is_empty() {
                    let mut show_args = vec!["show", "--format=", "--no-color", &context_arg];
                    if self.ignore_whitespace {
                        show_args.push("-w");
                    }
                    show_args.push(&commit.hash);
                    run_git(&repo, &show_args)
                } else {
                    args.push(&parent);
                    args.push(&commit.hash);
                    run_git(&repo, &args)
                };
                match result {
                    Ok(text) => {
                        self.set_diff(
                            text,
                            label,
                            DiffOrigin::Local {
                                repo,
                                base: parent.clone(),
                                head: commit.hash.clone(),
                            },
                            Some(parent),
                        );
                        self.commit_view = Some(view);
                    }
                    Err(e) => self.error = Some(format!("git diff for commit failed: {e}")),
                }
            }
            DiffOrigin::GitHub { owner_repo, .. } => {
                self.pending += 1;
                self.status = format!("Loading commit {}…", commit.short_hash);
                let url = format!(
                    "https://api.github.com/repos/{}/commits/{}",
                    owner_repo,
                    percent_encode(&commit.hash)
                );
                let mut request = ehttp::Request::get(url);
                request
                    .headers
                    .insert("Accept", "application/vnd.github.diff");
                request.headers.insert("X-GitHub-Api-Version", "2022-11-28");
                request.headers.insert("User-Agent", "diffosaur");
                if !self.gh_token.trim().is_empty() {
                    request
                        .headers
                        .insert("Authorization", format!("Bearer {}", self.gh_token.trim()));
                }
                let base_ref = Some(parent.clone());
                let origin = DiffOrigin::GitHub {
                    owner_repo,
                    base: parent,
                    head: commit.hash.clone(),
                };
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                ehttp::fetch(request, move |result| {
                    let text = result
                        .map_err(|e| format!("GitHub request failed: {e}"))
                        .and_then(|resp| {
                            if resp.ok {
                                resp.text()
                                    .map(str::to_owned)
                                    .ok_or_else(|| "GitHub returned a non-UTF-8 diff".to_owned())
                            } else {
                                Err(github_error(&resp))
                            }
                        });
                    let _ = tx.send(FetchMsg::CommitDiff {
                        view,
                        label,
                        origin,
                        base_ref,
                        result: text,
                    });
                    ctx.request_repaint();
                });
            }
            DiffOrigin::GitLab {
                instance, project, ..
            } => {
                self.pending += 1;
                self.status = format!("Loading commit {}…", commit.short_hash);
                let url = format!(
                    "{}/api/v4/projects/{}/repository/commits/{}/diff",
                    instance,
                    percent_encode(&project),
                    percent_encode(&commit.hash)
                );
                let mut request = ehttp::Request::get(url);
                request.headers.insert("Accept", "application/json");
                request.headers.insert("User-Agent", "diffosaur");
                if !self.gl_token.trim().is_empty() {
                    request
                        .headers
                        .insert("PRIVATE-TOKEN", self.gl_token.trim());
                }
                let base_ref = Some(parent.clone());
                let origin = DiffOrigin::GitLab {
                    instance,
                    project,
                    base: parent,
                    head: commit.hash.clone(),
                };
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                ehttp::fetch(request, move |result| {
                    let text = result
                        .map_err(|e| format!("GitLab request failed: {e}"))
                        .and_then(|resp| {
                            if resp.ok {
                                parse_gitlab_commit_diff(&resp.bytes)
                            } else {
                                Err(provider_http_error("GitLab", &resp))
                            }
                        });
                    let _ = tx.send(FetchMsg::CommitDiff {
                        view,
                        label,
                        origin,
                        base_ref,
                        result: text,
                    });
                    ctx.request_repaint();
                });
            }
            DiffOrigin::Azure {
                org, project, repo, ..
            } => {
                self.pending += 1;
                self.status = format!("Loading commit {}…", commit.short_hash);
                let base_url = azure_base_url(&org, &project, &repo);
                let url = if parent.is_empty() {
                    // Root commit: its own change list.
                    azure_commit_changes_url(&base_url, &commit.hash)
                } else {
                    azure_diffs_url(&base_url, &parent, "commit", &commit.hash, "commit")
                };
                let request = self.azure_request(url);
                let origin = DiffOrigin::Azure {
                    org,
                    project,
                    repo,
                    base: parent,
                    head: commit.hash.clone(),
                };
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                ehttp::fetch(request, move |result| {
                    let parsed = result
                        .map_err(|e| format!("Azure DevOps request failed: {e}"))
                        .and_then(|resp| {
                            if resp.ok {
                                parse_azure_changes(&resp.bytes)
                            } else {
                                Err(provider_http_error("Azure DevOps", &resp))
                            }
                        });
                    let _ = tx.send(FetchMsg::AzureChanges {
                        label,
                        origin,
                        commit: Some(view),
                        result: parsed,
                    });
                    ctx.request_repaint();
                });
            }
        }
    }

    /// Back from a single-commit diff to the full branch comparison
    /// (re-runs that comparison from its saved origin, so edited
    /// input fields cannot hijack it).
    fn back_to_branch_compare(&mut self, ctx: &egui::Context) {
        let Some(origin) = self.branch_origin.clone() else {
            return;
        };
        match origin {
            DiffOrigin::Sample => self.load_sample(),
            DiffOrigin::Patch => {}
            DiffOrigin::Local { repo, base, head } => {
                self.mode = SourceMode::Local;
                self.repo_path = repo;
                self.local_base = base;
                self.local_head = head;
                self.run_local_compare();
            }
            DiffOrigin::GitHub {
                owner_repo,
                base,
                head,
            } => {
                self.mode = SourceMode::GitHub;
                self.gh_owner_repo = owner_repo;
                self.gh_base = base;
                self.gh_head = head;
                self.run_github_compare(ctx);
            }
            DiffOrigin::GitLab {
                instance,
                project,
                base,
                head,
            } => {
                self.mode = SourceMode::GitLab;
                self.gl_instance = instance;
                self.gl_project = project;
                self.gl_base = base;
                self.gl_head = head;
                self.run_gitlab_compare(ctx);
            }
            DiffOrigin::Azure {
                org,
                project,
                repo,
                base,
                head,
            } => {
                self.mode = SourceMode::Azure;
                self.az_org = org;
                self.az_project = project;
                self.az_repo = repo;
                self.az_base = base;
                self.az_head = head;
                self.run_azure_compare(ctx);
            }
        }
    }

    fn run_local_compare(&mut self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.error = Some(
                "Local repositories are not available in the browser build. \
                 Use GitHub/GitLab/Azure DevOps mode, or drag & drop a .patch file."
                    .to_owned(),
            );
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.error = None;
            let repo = self.repo_path.trim().to_owned();
            let base = self.local_base.trim().to_owned();
            let head = self.local_head.trim().to_owned();
            if repo.is_empty() || base.is_empty() || head.is_empty() {
                self.error = Some("Fill in repo path, base ref and head ref.".to_owned());
                return;
            }
            if self.fetch_first {
                if let Err(e) = run_git(&repo, &["fetch", "--all", "--prune"]) {
                    self.error = Some(format!("git fetch failed: {e}"));
                    return;
                }
                // Remote-tracking refs changed: reload branch
                // suggestions next time a branch field is focused.
                self.branch_cache.loaded = false;
            }
            // Three-dot diff, like GitHub: changes on head since the
            // merge-base with base. Refs may be local branches or
            // remote-tracking branches (e.g. `main` vs `origin/feature`).
            let range = format!("{base}...{head}");
            let context_arg = format!("-U{}", self.context_lines);
            let mut diff_args = vec!["diff", "--no-color", &context_arg];
            if self.ignore_whitespace {
                diff_args.push("-w");
            }
            diff_args.push(&range);
            match run_git(&repo, &diff_args) {
                Ok(text) => {
                    let label = format!("{repo}: {base} … {head}");
                    // Commits in head that are not in base (two-dot).
                    let log_range = format!("{base}..{head}");
                    match run_git(
                        &repo,
                        &[
                            "log",
                            "--date=short",
                            "--format=%H%x1f%P%x1f%h%x1f%an%x1f%ad%x1f%s",
                            &log_range,
                        ],
                    ) {
                        Ok(log) => {
                            self.commits = parse_git_log(&log);
                            self.selected_commit = None;
                        }
                        Err(e) => {
                            self.commits.clear();
                            self.status = format!("Commits unavailable: {e}");
                        }
                    }
                    self.set_diff(
                        text,
                        label,
                        DiffOrigin::Local {
                            repo,
                            base: base.clone(),
                            head,
                        },
                        Some(base),
                    );
                }
                Err(e) => self.error = Some(format!("git diff failed: {e}")),
            }
        }
    }

    fn run_github_compare(&mut self, ctx: &egui::Context) {
        self.error = None;
        let owner_repo = self.gh_owner_repo.trim().trim_matches('/').to_owned();
        let base = self.gh_base.trim().to_owned();
        let head = self.gh_head.trim().to_owned();
        if owner_repo.split('/').count() != 2 || base.is_empty() || head.is_empty() {
            self.error =
                Some("Fill in owner/repo (e.g. emilk/egui), base branch and head branch.".into());
            return;
        }
        let url = format!(
            "https://api.github.com/repos/{}/compare/{}...{}",
            owner_repo,
            percent_encode(&base),
            percent_encode(&head)
        );
        let label = format!("{owner_repo}: {base} … {head}");
        let origin = DiffOrigin::GitHub {
            owner_repo: owner_repo.clone(),
            base: base.clone(),
            head: head.clone(),
        };

        // Request 1: the unified diff.
        self.pending += 1;
        {
            let mut request = ehttp::Request::get(url.clone());
            request
                .headers
                .insert("Accept", "application/vnd.github.diff");
            request.headers.insert("X-GitHub-Api-Version", "2022-11-28");
            request.headers.insert("User-Agent", "diffosaur");
            if !self.gh_token.trim().is_empty() {
                request
                    .headers
                    .insert("Authorization", &format!("Bearer {}", self.gh_token.trim()));
            }
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            ehttp::fetch(request, move |result| {
                let text = result
                    .map_err(|e| format!("GitHub request failed: {e}"))
                    .and_then(|resp| {
                        if resp.ok {
                            resp.text()
                                .map(str::to_owned)
                                .ok_or_else(|| "GitHub returned a non-UTF-8 diff".to_owned())
                        } else {
                            Err(github_error(&resp))
                        }
                    });
                let _ = tx.send(FetchMsg::Diff {
                    label,
                    origin,
                    // Merge base resolved on demand if contents are
                    // needed for context/whitespace regeneration.
                    base_ref: None,
                    result: text,
                });
                ctx.request_repaint();
            });
        }
        // Request 2: the same compare as JSON, for the commits list.
        self.pending += 1;
        {
            let mut request = ehttp::Request::get(url);
            request
                .headers
                .insert("Accept", "application/vnd.github+json");
            request.headers.insert("X-GitHub-Api-Version", "2022-11-28");
            request.headers.insert("User-Agent", "diffosaur");
            if !self.gh_token.trim().is_empty() {
                request
                    .headers
                    .insert("Authorization", &format!("Bearer {}", self.gh_token.trim()));
            }
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            ehttp::fetch(request, move |result| {
                let commits = result
                    .map_err(|e| format!("GitHub request failed: {e}"))
                    .and_then(|resp| {
                        if resp.ok {
                            parse_github_commits(&resp.bytes)
                        } else {
                            Err(github_error(&resp))
                        }
                    });
                let _ = tx.send(FetchMsg::Commits(commits));
                ctx.request_repaint();
            });
        }
        self.status = "Fetching from GitHub…".to_owned();
    }

    /// Set the file diff mode (Options > File diff mode submenu —
    /// its only control): "Show all files diff" shows
    /// every file together in one diff, "Show single file diff"
    /// enters single-file
    /// mode on the file last navigated to, else the first visible
    /// file. Search stays enabled in both modes; only its scope
    /// changes (all files vs the shown file).
    fn set_all_files(&mut self, all_files: bool) {
        if all_files == self.selected.is_none() {
            return;
        }
        self.tab = MainTab::Diff;
        self.search_current = None;
        if all_files {
            self.selected = None;
        } else {
            let first_visible = self.visible_indices().first().copied();
            let (selected, nav) =
                single_file_selection(self.nav_current, first_visible, self.diff.files.len());
            self.selected = selected;
            if let Some(file) = selected {
                self.nav_current = Some(nav.unwrap_or_else(|| self.first_nav_stop(file)));
            }
        }
    }

    fn visible_indices(&mut self) -> Vec<usize> {
        let key = (
            self.diff_version,
            self.filter.clone(),
            self.hide_viewed,
            self.viewed_version,
        );
        if let Some((v, f, h, vv, cached)) = &self.visible_cache {
            if (*v, f.as_str(), *h, *vv) == (key.0, key.1.as_str(), key.2, key.3) {
                return cached.clone();
            }
        }
        let needle = self.filter.trim().to_ascii_lowercase();
        let out: Vec<usize> = self
            .diff
            .files
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                (needle.is_empty() || f.display_path().to_ascii_lowercase().contains(&needle))
                    && !(self.hide_viewed && self.viewed.get(*i).copied().unwrap_or(false))
            })
            .map(|(i, _)| i)
            .collect();
        self.visible_cache = Some((key.0, key.1, key.2, key.3, out.clone()));
        out
    }
    /// Navigation stops in order: one per hunk, or a single stop for
    /// binary/image/no-hunk files and files shown as Markdown preview
    /// or whole file.
    fn nav_stops(&self, visible: &[usize]) -> Vec<(usize, Option<usize>)> {
        let hunk_counts: Vec<usize> = self.diff.files.iter().map(|f| f.hunks.len()).collect();
        let single: HashSet<usize> = self
            .diff
            .files
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                f.binary
                    || f.is_image()
                    || self.md_preview.contains(i)
                    || self.whole_file.contains(i)
            })
            .map(|(i, _)| i)
            .collect();
        build_nav_stops(&hunk_counts, visible, &single)
    }

    fn first_nav_stop(&self, file: usize) -> (usize, Option<usize>) {
        self.first_nav_stop_in(&self.diff.files[file], file)
    }

    /// `first_nav_stop` for a file borrowed from a diff that was
    /// taken out of `self` while drawing (sidebar rows).
    fn first_nav_stop_in(&self, f: &FileDiff, file: usize) -> (usize, Option<usize>) {
        if f.binary
            || f.is_image()
            || f.hunks.is_empty()
            || self.md_preview.contains(&file)
            || self.whole_file.contains(&file)
        {
            (file, None)
        } else {
            (file, Some(0))
        }
    }

    /// Prev/Next: step through hunks of the current file; at the end
    /// of a file move to the next file's first hunk (Prev: previous
    /// hunk, then previous file's last hunk). In All files mode this
    /// walks hunks across files in order; in single-file mode the
    /// selection follows when hunks run out.
    fn step_diff(&mut self, delta: isize) {
        let visible = self.visible_indices();
        if visible.is_empty() {
            return;
        }
        let stops = self.nav_stops(&visible);
        let Some(target) = next_nav_stop(&stops, self.nav_current, delta) else {
            return;
        };
        self.nav_current = Some(target);
        self.nav_scroll_pending = true;
        // Make sure the target hunk is actually rendered.
        self.collapsed_files.remove(&target.0);
        if self.selected.is_some() {
            self.selected = Some(target.0);
        }
        self.tab = MainTab::Diff;
    }
}

impl DiffViewerApp {
    fn run_gitlab_compare(&mut self, ctx: &egui::Context) {
        self.error = None;
        let instance = self.gl_instance.trim().trim_end_matches('/').to_owned();
        let project = self.gl_project.trim().trim_matches('/').to_owned();
        let base = self.gl_base.trim().to_owned();
        let head = self.gl_head.trim().to_owned();
        if instance.is_empty() || project.is_empty() || base.is_empty() || head.is_empty() {
            self.error =
                Some("Fill in GitLab instance, project (group/project), base and head.".into());
            return;
        }
        let url = format!(
            "{}/api/v4/projects/{}/repository/compare?from={}&to={}",
            instance,
            percent_encode(&project),
            percent_encode(&base),
            percent_encode(&head)
        );
        let label = format!("{project}: {base} … {head}");
        let origin = DiffOrigin::GitLab {
            instance,
            project,
            base,
            head,
        };
        self.pending += 1;
        let mut request = ehttp::Request::get(url);
        request.headers.insert("Accept", "application/json");
        request.headers.insert("User-Agent", "diffosaur");
        if !self.gl_token.trim().is_empty() {
            request
                .headers
                .insert("PRIVATE-TOKEN", self.gl_token.trim());
        }
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        ehttp::fetch(request, move |result| {
            let parsed = result
                .map_err(|e| format!("GitLab request failed: {e}"))
                .and_then(|resp| {
                    if resp.ok {
                        parse_gitlab_compare(&resp.bytes)
                    } else {
                        Err(provider_http_error("GitLab", &resp))
                    }
                });
            let _ = tx.send(FetchMsg::DiffAndCommits {
                label,
                origin,
                base_ref: None,
                result: parsed,
            });
            ctx.request_repaint();
        });
        self.status = "Fetching from GitLab…".to_owned();
    }

    fn azure_base_url(&self) -> String {
        azure_base_url(
            self.az_org.trim(),
            self.az_project.trim(),
            self.az_repo.trim(),
        )
    }

    fn azure_request(&self, url: String) -> ehttp::Request {
        let mut request = ehttp::Request::get(url);
        request.headers.insert("Accept", "application/json");
        request.headers.insert("User-Agent", "diffosaur");
        if !self.az_pat.trim().is_empty() {
            // Azure DevOps PAT: HTTP Basic with empty username.
            let auth = base64_encode(format!(":{}", self.az_pat.trim()).as_bytes());
            request
                .headers
                .insert("Authorization", format!("Basic {auth}"));
        }
        request
    }

    fn run_azure_compare(&mut self, ctx: &egui::Context) {
        self.error = None;
        let base = self.az_base.trim().to_owned();
        let head = self.az_head.trim().to_owned();
        if self.az_org.trim().is_empty()
            || self.az_project.trim().is_empty()
            || self.az_repo.trim().is_empty()
            || base.is_empty()
            || head.is_empty()
        {
            self.error = Some(
                "Fill in Azure DevOps organization, project, repository, base and head.".into(),
            );
            return;
        }
        let origin = DiffOrigin::Azure {
            org: self.az_org.trim().to_owned(),
            project: self.az_project.trim().to_owned(),
            repo: self.az_repo.trim().to_owned(),
            base: base.clone(),
            head: head.clone(),
        };
        let label = format!(
            "{}/{}: {base} … {head}",
            self.az_project.trim(),
            self.az_repo.trim()
        );
        // 1) Changed files between the two branches.
        self.pending += 1;
        {
            let url = azure_diffs_url(&self.azure_base_url(), &base, "branch", &head, "branch");
            let request = self.azure_request(url);
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            ehttp::fetch(request, move |result| {
                let parsed = result
                    .map_err(|e| format!("Azure DevOps request failed: {e}"))
                    .and_then(|resp| {
                        if resp.ok {
                            parse_azure_changes(&resp.bytes)
                        } else {
                            Err(provider_http_error("Azure DevOps", &resp))
                        }
                    });
                let _ = tx.send(FetchMsg::AzureChanges {
                    label,
                    origin,
                    commit: None,
                    result: parsed,
                });
                ctx.request_repaint();
            });
        }
        // 2) Commits between the two branches.
        self.pending += 1;
        {
            let url = azure_commits_url(&self.azure_base_url(), &base, &head);
            let request = self.azure_request(url);
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            ehttp::fetch(request, move |result| {
                let commits = result
                    .map_err(|e| format!("Azure DevOps request failed: {e}"))
                    .and_then(|resp| {
                        if resp.ok {
                            parse_azure_commits(&resp.bytes)
                        } else {
                            Err(provider_http_error("Azure DevOps", &resp))
                        }
                    });
                let _ = tx.send(FetchMsg::Commits(commits));
                ctx.request_repaint();
            });
        }
        self.status = "Fetching from Azure DevOps…".to_owned();
    }

    /// After Azure tells us which files changed, fetch base/head contents
    /// for each and assemble a unified diff locally (see `similar`).
    fn start_azure_content_fetches(
        &mut self,
        ctx: &egui::Context,
        label: String,
        origin: DiffOrigin,
        commit: Option<CommitView>,
        parsed: AzureChanges,
    ) {
        let AzureChanges {
            changes,
            common_commit,
            truncated,
        } = parsed;
        let (base_url, base, head) = match &origin {
            DiffOrigin::Azure {
                org,
                project,
                repo,
                base,
                head,
            } => (
                azure_base_url(org, project, repo),
                base.clone(),
                head.clone(),
            ),
            _ => return,
        };
        // A single-commit diff addresses contents by commit id. A
        // branch comparison fetches the base side at the merge-base
        // (`commonCommit`) when Azure reported one, so the generated
        // diff is three-dot like local git / GitHub; otherwise it
        // falls back to the base branch tip. Root commit: no base.
        let (base_version, base_version_type, head_version_type) = if commit.is_some() {
            (base.clone(), "commit", "commit")
        } else if let Some(common) = &common_commit {
            (common.clone(), "commit", "branch")
        } else {
            (base.clone(), "branch", "branch")
        };
        let mut remaining = 0usize;
        for (index, change) in changes.iter().enumerate() {
            // (side, version, version type, path at that version);
            // renames fetch the base side from `originalPath`.
            let sides: &[(Side, &str, &str, &str)] = if base.is_empty() || change.is_add() {
                &[(Side::Head, &head, head_version_type, change.new_path())]
            } else if change.is_delete() {
                &[(
                    Side::Base,
                    &base_version,
                    base_version_type,
                    change.old_path(),
                )]
            } else {
                &[
                    (
                        Side::Base,
                        &base_version,
                        base_version_type,
                        change.old_path(),
                    ),
                    (Side::Head, &head, head_version_type, change.new_path()),
                ]
            };
            for (side, version, version_type, path) in sides {
                remaining += 1;
                self.pending += 1;
                let url = azure_item_url(&base_url, path, version, version_type);
                let mut request = self.azure_request(url);
                request.headers.insert("Accept", "application/octet-stream");
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                let side = *side;
                ehttp::fetch(request, move |result| {
                    let bytes = result
                        .map_err(|e| format!("Azure DevOps content fetch failed: {e}"))
                        .and_then(|resp| {
                            if resp.ok {
                                Ok(resp.bytes)
                            } else {
                                Err(provider_http_error("Azure DevOps", &resp))
                            }
                        });
                    let _ = tx.send(FetchMsg::AzureFileContent {
                        index,
                        side,
                        result: bytes,
                    });
                    ctx.request_repaint();
                });
            }
        }
        self.azure_pending = Some(AzurePending {
            label,
            origin,
            commit,
            changes,
            truncated,
            base_version: base_version.clone(),
            base_version_type: base_version_type.to_owned(),
            head_version_type: head_version_type.to_owned(),
            base_contents: HashMap::new(),
            head_contents: HashMap::new(),
            remaining,
        });
        if remaining == 0 {
            self.finish_azure_compare();
        }
    }

    fn finish_azure_compare(&mut self) {
        let Some(mut pending) = self.azure_pending.take() else {
            return;
        };
        // Azure contents are already fetched: retain them in the
        // source cache so context/whitespace toggles regenerate
        // locally with no refetch, exactly like GitHub/GitLab once
        // their contents arrive.
        let mut source_files = Vec::with_capacity(pending.changes.len());
        let mut contents: HashMap<usize, FileContents> = HashMap::new();
        let mut image_data: Vec<(usize, Option<DecodedImage>, Option<DecodedImage>)> = Vec::new();
        for (index, change) in pending.changes.iter().enumerate() {
            let base_result = pending.base_contents.remove(&index);
            let head_result = pending.head_contents.remove(&index);
            let base_bytes = base_result
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(Vec::as_slice);
            let head_bytes = head_result
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(Vec::as_slice);
            if is_image_path(change.new_path()) || is_image_path(change.old_path()) {
                image_data.push((
                    index,
                    base_bytes.and_then(|b| decode_image(b).ok()),
                    head_bytes.and_then(|b| decode_image(b).ok()),
                ));
            }
            let fetch_failed =
                matches!(base_result, Some(Err(_))) || matches!(head_result, Some(Err(_)));
            source_files.push(azure_source_file(
                change,
                base_bytes,
                head_bytes,
                fetch_failed,
            ));
            contents.insert(
                index,
                FileContents {
                    base: base_result,
                    head: head_result,
                },
            );
        }
        let head_ref = match &pending.origin {
            DiffOrigin::Azure { head, .. } => head.clone(),
            _ => String::new(),
        };
        let source = SourceState {
            files: source_files,
            contents,
            base_ref: Some(pending.base_version.clone()),
            head_ref,
            base_version_type: pending.base_version_type.clone(),
            head_version_type: pending.head_version_type.clone(),
            ..SourceState::default()
        };
        let (display, mapping) = derive_display(
            &source.files,
            None,
            &source.contents,
            source.has_base(),
            self.settings(),
        );
        let truncated = pending.truncated;
        let shown = pending.changes.len();
        let base_version = pending.base_version.clone();
        self.install_diff(
            display,
            pending.label,
            pending.origin,
            Some(base_version),
            Some((source, mapping)),
        );
        if truncated {
            self.status = format!(
                "Azure DevOps returned only the first {shown} changed files; \
                 the rest are not shown."
            );
        }
        if let Some(view) = pending.commit {
            self.selected_commit = Some(view.index);
            self.commit_view = Some(view);
        }
        for (source_index, base, head) in image_data {
            if let Some(display_idx) = self.display_source.iter().position(|&i| i == source_index) {
                self.images.insert(
                    display_idx,
                    FileImages {
                        base,
                        head,
                        ..Default::default()
                    },
                );
            }
        }
    }

    /// The provider's original file entry for a displayed file, when
    /// retained. Reconstructions (sample/patch whole file, Markdown
    /// preview) use it so context/whitespace settings applied to
    /// the display do not eat lines from the reconstruction.
    fn original_file(&self, display_idx: usize) -> Option<&FileDiff> {
        let source_index = self.display_source.get(display_idx).copied()?;
        self.source
            .original
            .as_ref()
            .and_then(|original| original.files.get(source_index))
    }

    /// Tooltip for the Whole file control. Sample/patch whole-file
    /// content is reconstructed from the hunks; that is labelled
    /// here in the tooltip only, never as visible hint text in the
    /// file body.
    fn whole_file_tooltip(&self, file: &FileDiff, whole_active: bool) -> &'static str {
        if whole_active {
            return "Back to the diff hunks";
        }
        match (&self.origin, file.status == FileStatus::Deleted) {
            (DiffOrigin::Sample | DiffOrigin::Patch, true) => {
                "View the whole base-side file, reconstructed from the diff hunks \
                 (unchanged parts outside the hunks are not available for sample/patch diffs)"
            }
            (DiffOrigin::Sample | DiffOrigin::Patch, false) => {
                "View the whole head-side file, reconstructed from the diff hunks \
                 (unchanged parts outside the hunks are not available for sample/patch diffs)"
            }
            (_, true) => "View the whole base-side file (deleted on the head side)",
            (_, false) => "View the whole head-side file",
        }
    }

    /// Load the whole head-side file (base-side for deletions), the
    /// same for every provider. Cached regeneration contents are
    /// reused, and a fetched whole file joins that cache.
    fn load_whole_file(&mut self, ctx: &egui::Context, file_idx: usize) {
        let Some(file) = self.diff.files.get(file_idx).cloned() else {
            return;
        };
        if self.whole_file_content.contains_key(&file_idx) {
            return;
        }
        let deleted = file.status == FileStatus::Deleted;
        let side = if deleted { Side::Base } else { Side::Head };
        let source_index = self
            .display_source
            .get(file_idx)
            .copied()
            .unwrap_or(file_idx);
        // Reuse contents already fetched for regeneration.
        if let Some(cached) = self.source.contents.get(&source_index) {
            let bytes = match side {
                Side::Base => &cached.base,
                Side::Head => &cached.head,
            };
            if let Some(Ok(bytes)) = bytes {
                let result = String::from_utf8(bytes.clone())
                    .map_err(|_| "File is not valid UTF-8 text.".to_owned());
                self.whole_file_content.insert(file_idx, result);
                return;
            }
        }
        let path = if deleted {
            file.old_path.clone()
        } else {
            file.new_path.clone()
        };
        let Some(path) = path else {
            self.whole_file_content
                .insert(file_idx, Err("No path for this file.".into()));
            return;
        };
        match self.origin.clone() {
            DiffOrigin::Sample | DiffOrigin::Patch => {
                // Only the hunks are known; the reconstruction is
                // labelled in the button tooltip, not in the body.
                let source_file = self.original_file(file_idx).unwrap_or(&file);
                let content = if deleted {
                    source_file.base_content_from_hunks()
                } else {
                    source_file.head_content_from_hunks()
                };
                self.whole_file_content.insert(file_idx, Ok(content));
            }
            DiffOrigin::Local { repo, base, head } => {
                let git_ref = if deleted {
                    // Branch compare: the version that was deleted is
                    // the merge-base one, like the remote providers.
                    if self.commit_view.is_none() {
                        run_git(&repo, &["merge-base", &base, &head])
                            .map(|sha| sha.trim().to_owned())
                            .unwrap_or(base)
                    } else {
                        base
                    }
                } else {
                    head
                };
                let result = local_git_show(&repo, &git_ref, &path).and_then(|bytes| {
                    String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8 text.".to_owned())
                });
                self.whole_file_content.insert(file_idx, result);
            }
            DiffOrigin::GitHub { base, head, .. }
            | DiffOrigin::GitLab { base, head, .. }
            | DiffOrigin::Azure { base, head, .. } => {
                // Base side at the merge-base/parent when known, so
                // a deleted file shows the version the diff removed.
                let git_ref = if deleted {
                    match &self.source.base_ref {
                        Some(r) if !r.is_empty() => r.clone(),
                        _ => base,
                    }
                } else {
                    head
                };
                let provider = match &self.origin {
                    DiffOrigin::GitHub { .. } => "GitHub",
                    DiffOrigin::GitLab { .. } => "GitLab",
                    _ => "Azure DevOps",
                };
                if let Some(request) = self.content_request(&path, &git_ref, side) {
                    self.spawn_whole_file_fetch(
                        ctx,
                        file_idx,
                        source_index,
                        side,
                        request,
                        provider,
                    );
                }
            }
        }
    }

    fn spawn_whole_file_fetch(
        &mut self,
        ctx: &egui::Context,
        file_idx: usize,
        source_index: usize,
        side: Side,
        request: ehttp::Request,
        provider: &'static str,
    ) {
        self.pending += 1;
        self.whole_file_content
            .insert(file_idx, Err("Loading\u{2026}".to_owned()));
        let generation = self.source.generation;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        ehttp::fetch(request, move |result| {
            let bytes = result
                .map_err(|e| format!("{provider} request failed: {e}"))
                .and_then(|resp| {
                    if resp.ok {
                        Ok(resp.bytes)
                    } else {
                        Err(provider_http_error(provider, &resp))
                    }
                });
            let _ = tx.send(FetchMsg::WholeFile {
                generation,
                source_index,
                side,
                result: bytes,
            });
            ctx.request_repaint();
        });
    }

    /// All search matches as (file, hunk, line) indices across every
    /// file, cached per (diff version, query) so typing/scrolling
    /// never rescans the diff. The All files / single-file scope is
    /// applied on top of this list (a cheap filter over matches, not
    /// over diff lines), so toggling the checkbox never rescans.
    fn ensure_search_cache(&mut self) {
        let query = self.search_query.clone();
        if let Some((v, q, _)) = &self.search_cache {
            if *v == self.diff_version && *q == query {
                return;
            }
        }
        let matches = find_search_matches(&self.diff, &query);
        self.search_cache = Some((self.diff_version, query, matches));
    }

    /// Matches in the current scope: every visible file when All
    /// files is checked (`selected` is None; the sidebar filter and
    /// hide-viewed still apply, so every counted match can actually
    /// be jumped to), only the shown file otherwise.
    fn scoped_search_matches(&mut self) -> Vec<(usize, usize, usize)> {
        self.ensure_search_cache();
        let visible = if self.selected.is_none() {
            Some(self.visible_indices())
        } else {
            None
        };
        let all = self
            .search_cache
            .as_ref()
            .map(|c| c.2.as_slice())
            .unwrap_or(&[]);
        scope_search_matches(all, self.selected, visible.as_deref())
    }

    fn search_match_count(&mut self) -> usize {
        let key = (
            self.diff_version,
            self.search_query.clone(),
            self.selected,
            self.filter.clone(),
            self.hide_viewed,
            self.viewed_version,
        );
        if let Some((v, q, sel, f, h, vv, count)) = &self.search_count_cache {
            if (*v, q.as_str(), *sel, f.as_str(), *h, *vv)
                == (key.0, key.1.as_str(), key.2, key.3.as_str(), key.4, key.5)
            {
                return *count;
            }
        }
        let count = self.scoped_search_matches().len();
        self.search_count_cache = Some((key.0, key.1, key.2, key.3, key.4, key.5, count));
        count
    }

    /// Jump to the next/previous match in scope. In All files mode
    /// this walks matches across files without leaving All files
    /// (the checkbox stays checked, the target file is uncollapsed
    /// and scrolled to); in single-file mode matches are already
    /// confined to the shown file.
    fn jump_to_search_match(&mut self, delta: isize) {
        let matches = self.scoped_search_matches();
        let Some(next) = next_search_index(self.search_current, matches.len(), delta) else {
            self.search_current = None;
            return;
        };
        let (file, hunk, line) = matches[next];
        self.search_current = Some(next);
        self.nav_current = Some((file, Some(hunk)));
        self.collapsed_files.remove(&file);
        self.tab = MainTab::Diff;
        self.search_scroll_target = Some((file, hunk, line));
        self.search_scroll_pending = true;
    }
}

impl DiffViewerApp {
    /// One local branch/ref field with autocomplete: suggestions
    /// from the cached `git branch -a` list (refreshed on focus /
    /// dropdown open / refresh button, never per frame or keystroke),
    /// filtered as you type, Down/Up to choose, Enter to select (or
    /// Compare when no suggestion is highlighted), Esc to close.
    /// Returns true when Enter asks to run Compare.
    fn local_branch_field_ui(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        field: BranchField,
    ) -> bool {
        let (id_salt, hint, tooltip) = match field {
            BranchField::Base => (
                "local_base",
                "base branch",
                "Base branch/ref (the \u{201c}before\u{201d} side), e.g. main or origin/main. \
                 Down/Up choose a suggestion, Enter selects it or compares",
            ),
            BranchField::Head => (
                "local_head",
                "head branch",
                "Head branch/ref (the \u{201c}after\u{201d} side), e.g. feature or \
                 origin/feature. Down/Up choose a suggestion, Enter selects it or compares",
            ),
        };
        let local_available = !cfg!(target_arch = "wasm32");
        icon_label(ui, palette, Icon::Branch);
        let response = {
            let value = match field {
                BranchField::Base => &mut self.local_base,
                BranchField::Head => &mut self.local_head,
            };
            ui.add(
                egui::TextEdit::singleline(value)
                    .id(egui::Id::unique(id_salt))
                    .desired_width(130.0)
                    .hint_text(hint),
            )
            .on_hover_text(tooltip)
        };
        let dropdown = dropdown_toggle_button(
            ui,
            palette,
            Icon::Branch,
            self.branch_popup == Some(field),
            local_available,
        )
        .on_hover_text(if local_available {
            "Choose a branch from this repository (git branch -a)"
        } else {
            "Branch suggestions need the desktop build (local repositories are not \
             available in the browser)"
        });
        if dropdown.clicked() {
            if self.branch_popup == Some(field) {
                self.branch_popup = None;
            } else {
                self.ensure_branches(false);
                self.branch_popup = Some(field);
                self.branch_highlight = 0;
                ui.ctx()
                    .memory_mut(|m| m.request_focus(egui::Id::unique(id_salt)));
            }
        }
        if local_available && response.gained_focus() {
            self.ensure_branches(false);
            self.branch_popup = Some(field);
            self.branch_highlight = 0;
        }
        if local_available && response.changed() {
            self.branch_popup = Some(field);
            self.branch_highlight = 0;
        }
        let query = match field {
            BranchField::Base => self.local_base.clone(),
            BranchField::Head => self.local_head.clone(),
        };
        let suggestions = if self.branch_popup == Some(field) {
            filter_branch_suggestions(&self.branch_cache.branches, &query, 50)
        } else {
            Vec::new()
        };
        if self.branch_highlight >= suggestions.len() {
            self.branch_highlight = suggestions.len().saturating_sub(1);
        }
        let mut enter_compare = false;
        let mut keyboard_moved = false;
        if self.branch_popup == Some(field) {
            // Plain (or Shift+) arrows choose a suggestion; a
            // Ctrl/Alt+arrow can be a custom shortcut instead.
            if ui.input(|i| {
                i.key_pressed(egui::Key::ArrowDown) && !i.modifiers.command && !i.modifiers.alt
            }) {
                self.branch_highlight =
                    branch_highlight_move(self.branch_highlight, suggestions.len(), 1);
                keyboard_moved = true;
            }
            if ui.input(|i| {
                i.key_pressed(egui::Key::ArrowUp) && !i.modifiers.command && !i.modifiers.alt
            }) {
                self.branch_highlight =
                    branch_highlight_move(self.branch_highlight, suggestions.len(), -1);
                keyboard_moved = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.branch_popup = None;
            }
            if enter_pressed(ui, &response) {
                if let Some(branch) = suggestions.get(self.branch_highlight) {
                    let branch = branch.clone();
                    match field {
                        BranchField::Base => self.local_base = branch,
                        BranchField::Head => self.local_head = branch,
                    }
                    self.branch_popup = None;
                    ui.ctx()
                        .memory_mut(|m| m.request_focus(egui::Id::unique(id_salt)));
                } else {
                    self.branch_popup = None;
                    enter_compare = true;
                }
            }
        } else if enter_pressed(ui, &response) {
            enter_compare = true;
        }
        if self.branch_popup == Some(field) {
            enum PopupAction {
                Select(String),
                Refresh,
                Hover(usize),
            }
            let error = self.branch_cache.error.clone();
            let highlight = self.branch_highlight;
            let current_branch = query.trim().to_owned();
            let popup = egui::Popup::from_response(&response)
                .open(true)
                .gap(4.0)
                .width(260.0)
                .show(|ui| {
                    let mut action = None;
                    if let Some(error) = &error {
                        ui.horizontal_wrapped(|ui| {
                            icon_label(ui, palette, Icon::Warning);
                            ui.colored_label(palette.error_fg, error)
                                .on_hover_text(error.clone());
                        });
                    } else if suggestions.is_empty() {
                        ui.horizontal(|ui| {
                            icon_label(ui, palette, Icon::Info);
                            ui.colored_label(
                                palette.muted,
                                if query.trim().is_empty() {
                                    "No branches found"
                                } else {
                                    "No branches match"
                                },
                            );
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (i, branch) in suggestions.iter().enumerate() {
                                    let row = dropdown_item(
                                        ui,
                                        palette,
                                        branch,
                                        i == highlight,
                                        Some(branch == &current_branch),
                                    )
                                    .on_hover_text(format!("Use branch {branch}"));
                                    if row.hovered() {
                                        action = Some(PopupAction::Hover(i));
                                    }
                                    if i == highlight && keyboard_moved {
                                        row.scroll_to_me(Some(egui::Align::Center));
                                    }
                                    if row.clicked() {
                                        action = Some(PopupAction::Select(branch.clone()));
                                    }
                                }
                            });
                    }
                    ui.separator();
                    if icon_button(ui, palette, Icon::Refresh, "Refresh branches", false)
                        .on_hover_text("Reload the branch list (git branch -a)")
                        .clicked()
                    {
                        action = Some(PopupAction::Refresh);
                    }
                    action
                });
            if let Some(popup) = popup {
                match popup.inner {
                    Some(PopupAction::Select(branch)) => {
                        match field {
                            BranchField::Base => self.local_base = branch,
                            BranchField::Head => self.local_head = branch,
                        }
                        self.branch_popup = None;
                        ui.ctx()
                            .memory_mut(|m| m.request_focus(egui::Id::unique(id_salt)));
                    }
                    Some(PopupAction::Refresh) => {
                        self.ensure_branches(true);
                        self.branch_highlight = 0;
                    }
                    Some(PopupAction::Hover(i)) => {
                        self.branch_highlight = i;
                    }
                    None => {
                        // Close on click / focus loss outside the
                        // field, its dropdown button and the popup.
                        let pointer = ui.ctx().input(|i| i.pointer.latest_pos());
                        let inside = pointer.is_some_and(|pos| {
                            response.rect.contains(pos)
                                || dropdown.rect.contains(pos)
                                || popup.response.rect.contains(pos)
                        });
                        if !inside
                            && (ui.ctx().input(|i| i.pointer.any_click()) || response.lost_focus())
                        {
                            self.branch_popup = None;
                        }
                    }
                }
            }
        }
        enter_compare
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        let palette = self.palette();
        // Cute simplified UI: ONE top bar (dinosaur logo, title,
        // Diff/Commits tabs, provider repo/branch fields, Compare,
        // search, provider dropdown, Settings gear) that wraps to a
        // second row only when the window is narrow; no duplicate
        // controls. Below it, one slim summary line. Prev/Next live
        // above the diff panels; branch names inside the panels.
        let ctx = ui.ctx().clone();
        let compare_missing = self.compare_missing();
        let compare_tooltip = match &compare_missing {
            Some(reason) => format!("Compare is unavailable \u{2014} {reason}"),
            None => format!(
                "Compare the {} base and head branches (Enter in a field, or {})",
                self.mode.label(),
                self.shortcuts.chip_label(ShortcutAction::Compare)
            ),
        };
        let mut enter_compare = false;
        ui.horizontal_wrapped(|ui| {
            dinosaur_logo(ui, &palette, 34.0);
            ui.label(RichText::new("Diffosaur").size(20.0).strong());
            if icon_button(ui, &palette, Icon::Diff, "Diff", self.tab == MainTab::Diff)
                .on_hover_text("Show the file changes")
                .clicked()
            {
                self.tab = MainTab::Diff;
            }
            if icon_button(
                ui,
                &palette,
                Icon::Commit,
                &format!("Commits ({})", self.commits.len()),
                self.tab == MainTab::Commits,
            )
            .on_hover_text("Show all commits between base and head; click a commit to see its diff")
            .clicked()
            {
                self.tab = MainTab::Commits;
            }
            if self.pending > 0 {
                ui.spinner();
                ui.label("Loading\u{2026}")
                    .on_hover_text("A comparison or file content is loading");
            }
            // No repo/branch name is repeated here: the input fields
            // below already show them, and in side-by-side each panel
            // shows its branch inside its own header.
            // Right-aligned group. In right-to-left layout the first
            // widget added is the rightmost: gear menu at the far
            // right edge, then the provider dropdown with its icon
            // just left of it.
            // Visual order: [icon Provider | chevron] | [gear]. The gear
            // opens Settings directly (a one-item menu was an extra
            // click for the same action).
        // Source inputs. One grouping per provider: identity fields
        // first, then base [swap] head, then the primary Compare
        // button, then the optional session-only token / fetch toggle.
        // Every field is icon + placeholder + tooltip (no labels);
        // Enter in any field compares; Compare is accent-primary and
        // disabled with the reason while inputs are incomplete.
        // Inputs are remembered across launches (never tokens).
        match self.mode {
            SourceMode::Local => {
                    let repo = text_field(
                        ui,
                        &palette,
                        Icon::Folder,
                        &mut self.repo_path,
                        170.0,
                        "/path/to/repo",
                        "Path to the local git repository (desktop only; in the browser use \
                         GitHub/GitLab/Azure, or drag & drop a .patch file). Refs can be local \
                         or remote-tracking branches, e.g. main vs origin/feature",
                        "repo_path",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &repo);
                    enter_compare |= self.local_branch_field_ui(ui, &palette, BranchField::Base);
                    if swap_button(ui, self.swap_available(), &palette)
                        .on_hover_text(if self.swap_available() {
                            "Swap base and head, then compare again"
                        } else {
                            "Swap is available once both base and head are filled in"
                        })
                        .clicked()
                    {
                        self.swap_base_head(&ctx);
                    }
                    enter_compare |= self.local_branch_field_ui(ui, &palette, BranchField::Head);
                    if primary_button(
                        ui,
                        &palette,
                        Icon::Play,
                        "Compare",
                        compare_missing.is_none(),
                    )
                    .on_hover_text(&compare_tooltip)
                    .clicked()
                    {
                        self.run_local_compare();
                    }
                    icon_label(ui, &palette, Icon::Cloud);
                    ui.add_enabled(
                        !cfg!(target_arch = "wasm32"),
                        egui::Checkbox::new(&mut self.fetch_first, "git fetch first"),
                    )
                    .on_hover_text(if cfg!(target_arch = "wasm32") {
                        "git fetch needs the desktop build (local repositories are not \
                         available in the browser)"
                    } else {
                        "Run git fetch before comparing, so remote-tracking branches are up to date"
                    });
            }
            SourceMode::GitHub => {
                    let repo = text_field(
                        ui,
                        &palette,
                        Icon::Globe,
                        &mut self.gh_owner_repo,
                        160.0,
                        "owner/repo",
                        "GitHub repository as owner/repo",
                        "gh_owner_repo",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &repo);
                    let base = text_field(
                        ui,
                        &palette,
                        Icon::Branch,
                        &mut self.gh_base,
                        130.0,
                        "base branch",
                        "Base branch on GitHub (the \u{201c}before\u{201d} side)",
                        "gh_base",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &base);
                    if swap_button(ui, self.swap_available(), &palette)
                        .on_hover_text(if self.swap_available() {
                            "Swap base and head, then compare again"
                        } else {
                            "Swap is available once both base and head are filled in"
                        })
                        .clicked()
                    {
                        self.swap_base_head(&ctx);
                    }
                    let head = text_field(
                        ui,
                        &palette,
                        Icon::Branch,
                        &mut self.gh_head,
                        130.0,
                        "head branch",
                        "Head branch on GitHub (the \u{201c}after\u{201d} side)",
                        "gh_head",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &head);
                    if primary_button(
                        ui,
                        &palette,
                        Icon::Play,
                        "Compare",
                        compare_missing.is_none(),
                    )
                    .on_hover_text(&compare_tooltip)
                    .clicked()
                    {
                        self.run_github_compare(&ctx);
                    }
                    let secret = text_field(
                        ui,
                        &palette,
                        Icon::Key,
                        &mut self.gh_token,
                        150.0,
                        "session only, never saved",
                        "Optional GitHub token for private repos / higher rate limits. \
                         Session only, never saved.",
                        "gh_secret",
                        true,
                    );
                    enter_compare |= enter_pressed(ui, &secret);
            }
            SourceMode::GitLab => {
                    let instance = text_field(
                        ui,
                        &palette,
                        Icon::Globe,
                        &mut self.gl_instance,
                        160.0,
                        "https://gitlab.com",
                        "GitLab instance URL (change for self-hosted GitLab)",
                        "gl_instance",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &instance);
                    let project = text_field(
                        ui,
                        &palette,
                        Icon::Files,
                        &mut self.gl_project,
                        160.0,
                        "group/project",
                        "GitLab project path, e.g. group/project",
                        "gl_project",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &project);
                    let base = text_field(
                        ui,
                        &palette,
                        Icon::Branch,
                        &mut self.gl_base,
                        130.0,
                        "base branch",
                        "Base branch on GitLab (the \u{201c}before\u{201d} side)",
                        "gl_base",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &base);
                    if swap_button(ui, self.swap_available(), &palette)
                        .on_hover_text(if self.swap_available() {
                            "Swap base and head, then compare again"
                        } else {
                            "Swap is available once both base and head are filled in"
                        })
                        .clicked()
                    {
                        self.swap_base_head(&ctx);
                    }
                    let head = text_field(
                        ui,
                        &palette,
                        Icon::Branch,
                        &mut self.gl_head,
                        130.0,
                        "head branch",
                        "Head branch on GitLab (the \u{201c}after\u{201d} side)",
                        "gl_head",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &head);
                    if primary_button(
                        ui,
                        &palette,
                        Icon::Play,
                        "Compare",
                        compare_missing.is_none(),
                    )
                    .on_hover_text(&compare_tooltip)
                    .clicked()
                    {
                        self.run_gitlab_compare(&ctx);
                    }
                    let secret = text_field(
                        ui,
                        &palette,
                        Icon::Key,
                        &mut self.gl_token,
                        150.0,
                        "session only, never saved",
                        "Optional GitLab token for private projects. Session only, never saved.",
                        "gl_secret",
                        true,
                    );
                    enter_compare |= enter_pressed(ui, &secret);
            }
            SourceMode::Azure => {
                    let org = text_field(
                        ui,
                        &palette,
                        Icon::Cloud,
                        &mut self.az_org,
                        150.0,
                        "organization",
                        "Azure DevOps organization name",
                        "az_org",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &org);
                    let project = text_field(
                        ui,
                        &palette,
                        Icon::Files,
                        &mut self.az_project,
                        150.0,
                        "project",
                        "Azure DevOps project name",
                        "az_project",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &project);
                    let repo = text_field(
                        ui,
                        &palette,
                        Icon::Folder,
                        &mut self.az_repo,
                        150.0,
                        "repository",
                        "Azure DevOps repository name",
                        "az_repo",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &repo);
                    let base = text_field(
                        ui,
                        &palette,
                        Icon::Branch,
                        &mut self.az_base,
                        130.0,
                        "base branch",
                        "Base branch in Azure DevOps (the \u{201c}before\u{201d} side)",
                        "az_base",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &base);
                    if swap_button(ui, self.swap_available(), &palette)
                        .on_hover_text(if self.swap_available() {
                            "Swap base and head, then compare again"
                        } else {
                            "Swap is available once both base and head are filled in"
                        })
                        .clicked()
                    {
                        self.swap_base_head(&ctx);
                    }
                    let head = text_field(
                        ui,
                        &palette,
                        Icon::Branch,
                        &mut self.az_head,
                        130.0,
                        "head branch",
                        "Head branch in Azure DevOps (the \u{201c}after\u{201d} side)",
                        "az_head",
                        false,
                    );
                    enter_compare |= enter_pressed(ui, &head);
                    if primary_button(
                        ui,
                        &palette,
                        Icon::Play,
                        "Compare",
                        compare_missing.is_none(),
                    )
                    .on_hover_text(&compare_tooltip)
                    .clicked()
                    {
                        self.run_azure_compare(&ctx);
                    }
                    let secret = text_field(
                        ui,
                        &palette,
                        Icon::Key,
                        &mut self.az_pat,
                        150.0,
                        "session only, never saved",
                        "Optional Azure DevOps personal access token. Session only, never saved.",
                        "az_secret",
                        true,
                    );
                    enter_compare |= enter_pressed(ui, &secret);
            }
        }
            icon_label(ui, &palette, Icon::Search);
            let search_id = egui::Id::unique("diff_search_box");
            let response = ui
                .add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .id(search_id)
                        .desired_width(170.0)
                        .hint_text(format!(
                            "text to find ({})",
                            self.shortcuts.chip_label(ShortcutAction::Find)
                        )),
                )
                .on_hover_text(format!(
                    "Find text in the diff ({}); Enter jumps to the next match. With \
                     \"Show all files diff\" (Options > File diff mode) it searches every file, otherwise the shown file",
                    self.shortcuts.chip_label(ShortcutAction::Find)
                ));
            if response.changed() {
                self.search_current = None;
            }
            if enter_pressed(ui, &response) {
                self.jump_to_search_match(1);
            }
            if !self.search_query.is_empty()
                && icon_only_button(ui, &palette, Icon::Close, false)
                    .on_hover_text("Clear the search")
                    .clicked()
            {
                self.search_query.clear();
                self.search_current = None;
            }
            if !self.search_query.trim().is_empty() {
                let match_count = self.search_match_count();
                let match_label = match self.search_current {
                    Some(current) if match_count > 0 => {
                        format!("{}/{match_count} matches", current + 1)
                    }
                    _ if match_count == 1 => "1 match".to_owned(),
                    _ => format!("{match_count} matches"),
                };
                ui.label(match_label).on_hover_text(
                    "Search matches in the current scope (all files, or the shown file)",
                );
                if icon_button_enabled(
                    ui,
                    &palette,
                    Icon::Prev,
                    "Prev match",
                    false,
                    match_count > 0,
                )
                .on_hover_text(if match_count > 0 {
                    "Jump to the previous search match"
                } else {
                    "No search matches to jump to"
                })
                .clicked()
                {
                    self.jump_to_search_match(-1);
                }
                if icon_button_enabled(
                    ui,
                    &palette,
                    Icon::Next,
                    "Next match",
                    false,
                    match_count > 0,
                )
                .on_hover_text(if match_count > 0 {
                    "Jump to the next search match (Enter in the search box)"
                } else {
                    "No search matches to jump to"
                })
                .clicked()
                {
                    self.jump_to_search_match(1);
                }
            }
            dropdown(
                ui,
                &palette,
                DropdownConfig::new(150.0)
                    .height(32.0)
                    .leading_icon(self.mode.icon())
                    .checkmark(true),
                self.mode.label(),
                "Provider: where the branches come from (Local, GitHub, GitLab, Azure DevOps)",
                &SourceMode::ALL.map(|mode| (mode, mode.label(), mode.tooltip())),
                &mut self.mode,
            );
            if icon_only_button(ui, &palette, Icon::Gear, self.settings_open)
                .on_hover_text(format!(
                    "Settings: appearance, diff, shortcuts ({})",
                    self.shortcuts.chip_label(ShortcutAction::OpenSettings)
                ))
                .clicked()
            {
                self.settings_open = true;
            }
        });
        if enter_compare {
            // Enter in a provider field compares; run_* validation
            // reports exactly what is missing when incomplete.
            self.run_current_compare(&ctx);
        }
        // Diff bar (GitHub "Files changed" style): sample/patch
        // chip when relevant, summary and search. (File diff mode
        // lives only in Options > File diff mode, not duplicated
        // here. No Load sample control: the sample is only the
        // internal first-launch diff.) View mode, whitespace and context
        // live in Settings (gear / Ctrl+,), not duplicated here;
        // u/s still switch the view.
        ui.horizontal_wrapped(|ui| {
            match self.origin {
                DiffOrigin::Sample => {
                    icon_label(ui, &palette, Icon::Sample);
                    ui.strong("Sample").on_hover_text(
                        "Built-in sample diff \u{2014} pick a provider above and Compare, \
                         or drag & drop a .patch file",
                    );
                    ui.separator();
                }
                DiffOrigin::Patch => {
                    icon_label(ui, &palette, Icon::File);
                    ui.strong("Patch").on_hover_text(
                        "Diff from a dropped / supplied patch file (no branches to compare)",
                    );
                    ui.separator();
                }
                _ => {}
            }
            let files = self.diff.files.len();
            ui.strong(format!(
                "{files} changed file{} with",
                if files == 1 { "" } else { "s" }
            ));
            ui.colored_label(
                palette.success,
                format!(
                    "+{} addition{}",
                    self.total_additions,
                    if self.total_additions == 1 { "" } else { "s" }
                ),
            );
            ui.strong("and");
            ui.colored_label(
                palette.error_fg,
                format!(
                    "-{} deletion{}",
                    self.total_deletions,
                    if self.total_deletions == 1 { "" } else { "s" }
                ),
            );
        });
        if let Some(error) = self.error.clone() {
            egui::Frame::new()
                .fill(palette.error_bg)
                .stroke(Stroke::new(1.0, palette.error_fg))
                .inner_margin(Margin::symmetric(10, 8))
                .corner_radius(10)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        icon_label_colored(ui, Icon::Warning, palette.error_fg);
                        ui.colored_label(palette.error_fg, &error)
                            .on_hover_text(error.clone());
                        if icon_only_button(ui, &palette, Icon::Close, false)
                            .on_hover_text("Dismiss this error")
                            .clicked()
                        {
                            self.error = None;
                        }
                    });
                });
        } else if !self.status.is_empty() {
            ui.horizontal_wrapped(|ui| {
                icon_label(ui, &palette, Icon::Info);
                ui.colored_label(palette.muted, &self.status);
            });
        }
    }

    /// Close Settings and reset its session-only state (search
    /// text, highlight, shortcut recording).
    fn close_settings(&mut self) {
        self.settings_open = false;
        self.settings_search.clear();
        self.settings_highlight = None;
        self.shortcut_recording = None;
        self.shortcut_error = None;
    }

    /// While a shortcut chip is recording ("Press a key\u{2026}"),
    /// the next non-modifier key press becomes its new binding:
    /// Esc cancels, a clash with another (or a fixed) shortcut
    /// keeps recording and shows why under the row, anything else
    /// is saved and persisted immediately. The key (and any text /
    /// clipboard event it produced) is consumed, so it cannot also
    /// type into the search box, close the modal, or activate the
    /// focused chip. Runs before all other shortcut handling.
    fn handle_shortcut_recording(&mut self, ctx: &egui::Context) {
        let Some(action) = self.shortcut_recording else {
            return;
        };
        if !self.settings_open {
            self.shortcut_recording = None;
            self.shortcut_error = None;
            return;
        }
        let pressed = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if !matches!(
                    key,
                    egui::Key::ShiftLeft
                        | egui::Key::ShiftRight
                        | egui::Key::ControlLeft
                        | egui::Key::ControlRight
                        | egui::Key::AltLeft
                        | egui::Key::AltRight
                        | egui::Key::SuperLeft
                        | egui::Key::SuperRight
                ) =>
                {
                    Some((*key, *modifiers))
                }
                _ => None,
            })
        });
        let Some((key, modifiers)) = pressed else {
            return;
        };
        ctx.input_mut(|i| {
            i.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Key {
                        key: pressed_key,
                        pressed: true,
                        ..
                    } if *pressed_key == key
                ) && !matches!(
                    event,
                    egui::Event::Text(_)
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                )
            });
        });
        if key == egui::Key::Escape {
            self.shortcut_recording = None;
            self.shortcut_error = None;
            return;
        }
        let binding = KeyBinding {
            key,
            command: modifiers.command || modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
        };
        if binding == self.shortcuts.get(action) {
            self.shortcut_recording = None;
            self.shortcut_error = None;
            return;
        }
        if let Some(conflict) = self.shortcuts.conflict(action, binding) {
            // Stay recording: press another key, or Esc to cancel.
            self.shortcut_error = Some((action, conflict));
            return;
        }
        self.shortcuts.set(action, binding);
        self.shortcut_recording = None;
        self.shortcut_error = None;
        self.persist_layout();
    }

    /// Settings dialog (modal, GitHub style): a search box on top,
    /// the categories (Appearance / Diff / Shortcuts) as a list in
    /// the LEFT sidebar (icon + label, selected highlighted,
    /// tooltip each), and the editable settings of the selected
    /// category in the RIGHT pane. Typing in the search box jumps
    /// to the first matching setting across categories and
    /// highlights every match; the result rows jump to their
    /// setting too. Every control has an icon, a label and a
    /// tooltip; no hint text. The dialog width follows the window
    /// (narrow windows get a narrower sidebar and wrapped rows, so
    /// nothing overflows). Changes apply immediately and persist
    /// with the layout state (never tokens, never the search text).
    fn settings_dialog_ui(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let palette = self.palette();
        let mut close = false;
        let mut prefs_changed = false;
        // Shortcut chip / reset clicks, applied after the modal
        // (the rows borrow the bindings while drawing).
        let mut shortcut_ui_action: Option<ShortcutUiAction> = None;
        let mut diff_settings_changed = false;
        let dialog_width = (ctx.content_rect().width() - 48.0).clamp(320.0, 720.0);
        let narrow = dialog_width < 540.0;
        let nav_width = if narrow { 124.0 } else { 172.0 };
        let label_width = if narrow { 104.0 } else { 132.0 };
        let pane_height = (ctx.content_rect().height() - 260.0).clamp(240.0, 460.0);
        let matches = settings_search_matches(&self.settings_search, &self.shortcuts);
        let matched_ids: Vec<SettingsRowId> = matches.iter().map(|m| m.id).collect();
        let modal = egui::Modal::new(egui::Id::unique("settings_dialog"))
            .frame(
                egui::Frame::new()
                    .fill(palette.bg)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(10)
                    .inner_margin(Margin::symmetric(16, 14)),
            )
            .show(ctx, |ui| {
                ui.set_width(dialog_width);
                ui.horizontal(|ui| {
                    ui.heading("Settings");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_only_button(ui, &palette, Icon::Close, false)
                            .on_hover_text("Close Settings (Esc)")
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
                ui.separator();
                // Search settings across all categories.
                ui.horizontal(|ui| {
                    let search_width = (dialog_width
                        - if self.settings_search.is_empty() {
                            0.0
                        } else {
                            40.0
                        })
                    .max(140.0);
                    let response = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.settings_search)
                                .id(egui::Id::unique("settings_search_box"))
                                .desired_width(search_width)
                                .hint_text("Search settings"),
                        )
                        .on_hover_text(
                            "Search settings in every category; typing jumps to the \
                             first match, Enter jumps and clears the search",
                        );
                    if response.clicked() || response.gained_focus() {
                        self.shortcut_recording = None;
                        self.shortcut_error = None;
                    }
                    if response.changed() {
                        // Typing jumps to the first matching setting.
                        let first = settings_search_matches(&self.settings_search, &self.shortcuts)
                            .into_iter()
                            .next();
                        if let Some(first) = first {
                            self.settings_tab = first.tab;
                            self.settings_highlight = Some(first.id);
                        }
                    }
                    if enter_pressed(ui, &response) {
                        if let Some(first) = matches.first() {
                            self.settings_tab = first.tab;
                            self.settings_highlight = Some(first.id);
                        }
                        self.settings_search.clear();
                    }
                    if !self.settings_search.is_empty()
                        && icon_only_button(ui, &palette, Icon::Close, false)
                            .on_hover_text("Clear the settings search")
                            .clicked()
                    {
                        self.settings_search.clear();
                        self.settings_highlight = None;
                    }
                });
                if !self.settings_search.trim().is_empty() {
                    ui.add_space(4.0);
                    if matches.is_empty() {
                        ui.label(RichText::new("No settings match").color(palette.muted))
                            .on_hover_text("No setting matches this search");
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("settings_search_results")
                            .max_height(150.0)
                            .show(ui, |ui| {
                                for entry in &matches {
                                    ui.horizontal(|ui| {
                                        if settings_nav_button(
                                            ui,
                                            &palette,
                                            &entry.label,
                                            self.settings_highlight == Some(entry.id),
                                            (dialog_width - 120.0).max(180.0),
                                        )
                                        .on_hover_text(format!(
                                            "Go to {} in {}",
                                            entry.label,
                                            entry.tab.label()
                                        ))
                                        .clicked()
                                        {
                                            self.settings_tab = entry.tab;
                                            self.settings_highlight = Some(entry.id);
                                            self.settings_search.clear();
                                            self.shortcut_recording = None;
                                            self.shortcut_error = None;
                                        }
                                        ui.label(
                                            RichText::new(entry.tab.label()).color(palette.muted),
                                        );
                                    });
                                }
                            });
                    }
                }
                ui.separator();
                // Left category list + right settings pane.
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(nav_width);
                        for tab in SettingsTab::ALL {
                            if settings_nav_button(
                                ui,
                                &palette,
                                tab.label(),
                                self.settings_tab == tab,
                                nav_width,
                            )
                            .on_hover_text(tab.tooltip())
                            .clicked()
                            {
                                self.settings_tab = tab;
                                self.settings_search.clear();
                                self.settings_highlight = None;
                                self.shortcut_recording = None;
                                self.shortcut_error = None;
                            }
                            ui.add_space(4.0);
                        }
                    });
                    ui.separator();
                    // Aligned label column for every settings row.
                    let label_col = |ui: &mut egui::Ui, label: &str| {
                        ui.add_sized(
                            [label_width, 32.0],
                            egui::Label::new(RichText::new(label).strong()),
                        );
                    };
                    // Frame of one settings row: highlighted when the
                    // search jumped to it or it matches the search.
                    let row_frame = |id: SettingsRowId| {
                        let highlighted =
                            self.settings_highlight == Some(id) || matched_ids.contains(&id);
                        egui::Frame::new()
                            .fill(if highlighted {
                                palette.selection_bg
                            } else {
                                palette.bg
                            })
                            .stroke(Stroke::new(
                                1.0,
                                if highlighted {
                                    palette.accent
                                } else {
                                    palette.bg
                                },
                            ))
                            .corner_radius(10)
                            .inner_margin(Margin::symmetric(8, 6))
                    };
                    ui.vertical(|ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("settings_pane")
                            .max_height(pane_height)
                            .show(ui, |ui| match self.settings_tab {
                                SettingsTab::Appearance => {
                                    row_frame(SettingsRowId::Theme).show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            label_col(ui, "Theme");
                                            for (pref, icon, label, tooltip) in [
                                                (
                                                    ThemePref::Light,
                                                    Icon::Sun,
                                                    "Light",
                                                    "Light theme",
                                                ),
                                                (ThemePref::Dark, Icon::Moon, "Dark", "Dark theme"),
                                                (
                                                    ThemePref::System,
                                                    Icon::Monitor,
                                                    "System",
                                                    "Follow the system light/dark preference",
                                                ),
                                            ] {
                                                if theme_button(
                                                    ui,
                                                    &palette,
                                                    icon,
                                                    label,
                                                    self.theme == pref,
                                                )
                                                .on_hover_text(tooltip)
                                                .clicked()
                                                    && self.theme != pref
                                                {
                                                    self.theme = pref;
                                                    prefs_changed = true;
                                                }
                                            }
                                        });
                                    });
                                }
                                SettingsTab::Diff => {
                                    row_frame(SettingsRowId::ViewMode).show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            label_col(ui, "View mode");
                                            let unified_key =
                                                self.shortcuts.chip_label(ShortcutAction::Unified);
                                            let split_key =
                                                self.shortcuts.chip_label(ShortcutAction::Split);
                                            let view_tooltip = format!(
                                                "View mode: Unified (one column, {unified_key}) \
                                                 or Side-by-side (two panels, {split_key})"
                                            );
                                            let unified_tooltip = format!(
                                                "One column: removals and additions together \
                                                 ({unified_key})"
                                            );
                                            let split_tooltip = format!(
                                                "Two panels: base left, head right; drag the \
                                                 divider to resize ({split_key})"
                                            );
                                            if dropdown(
                                                ui,
                                                &palette,
                                                DropdownConfig::new(190.0),
                                                match self.view_mode {
                                                    ViewMode::Unified => "Unified",
                                                    ViewMode::Split => "Side-by-side",
                                                },
                                                &view_tooltip,
                                                &[
                                                    (
                                                        ViewMode::Unified,
                                                        "Unified",
                                                        unified_tooltip.as_str(),
                                                    ),
                                                    (
                                                        ViewMode::Split,
                                                        "Side-by-side",
                                                        split_tooltip.as_str(),
                                                    ),
                                                ],
                                                &mut self.view_mode,
                                            ) {
                                                prefs_changed = true;
                                            }
                                        });
                                    });
                                    ui.add_space(4.0);
                                    row_frame(SettingsRowId::ContextLines).show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            label_col(ui, "Context lines");
                                            if dropdown(
                                                ui,
                                                &palette,
                                                DropdownConfig::new(150.0),
                                                match self.context_lines {
                                                    10 => "10 lines",
                                                    25 => "25 lines",
                                                    _ => "3 lines",
                                                },
                                                "Context lines: unchanged lines shown \
                                                 around each change (3, 10 or 25)",
                                                &[
                                                    (
                                                        3u32,
                                                        "3 lines",
                                                        "Show 3 unchanged context lines \
                                                         around each change, for every \
                                                         provider (GitHub/GitLab fetch \
                                                         file contents once and cache \
                                                         them; sample/patch diffs are \
                                                         limited to the context in the \
                                                         patch)",
                                                    ),
                                                    (
                                                        10u32,
                                                        "10 lines",
                                                        "Show 10 unchanged context lines \
                                                         around each change, for every \
                                                         provider (GitHub/GitLab fetch \
                                                         file contents once and cache \
                                                         them; sample/patch diffs are \
                                                         limited to the context in the \
                                                         patch)",
                                                    ),
                                                    (
                                                        25u32,
                                                        "25 lines",
                                                        "Show 25 unchanged context lines \
                                                         around each change, for every \
                                                         provider (GitHub/GitLab fetch \
                                                         file contents once and cache \
                                                         them; sample/patch diffs are \
                                                         limited to the context in the \
                                                         patch)",
                                                    ),
                                                ],
                                                &mut self.context_lines,
                                            ) {
                                                diff_settings_changed = true;
                                            }
                                        });
                                    });
                                    ui.add_space(4.0);
                                    row_frame(SettingsRowId::HideWhitespace).show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            label_col(ui, "Whitespace");
                                            if dropdown(
                                                ui,
                                                &palette,
                                                DropdownConfig::new(210.0),
                                                if self.ignore_whitespace {
                                                    "Hide whitespace"
                                                } else {
                                                    "Show whitespace"
                                                },
                                                "Whitespace: hide whitespace-only \
                                                 changes (like git diff -w) or show \
                                                 them",
                                                &[
                                                    (
                                                        true,
                                                        "Hide whitespace",
                                                        "Hide whitespace-only changes for \
                                                         every provider, like git diff \
                                                         -w: whitespace-only files are \
                                                         hidden and +/- counts are \
                                                         recomputed",
                                                    ),
                                                    (
                                                        false,
                                                        "Show whitespace",
                                                        "Show whitespace-only changes \
                                                         like any other change",
                                                    ),
                                                ],
                                                &mut self.ignore_whitespace,
                                            ) {
                                                diff_settings_changed = true;
                                            }
                                        });
                                    });
                                    ui.add_space(4.0);
                                    row_frame(SettingsRowId::HideViewed).show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            label_col(ui, "Viewed files");
                                            if dropdown(
                                                ui,
                                                &palette,
                                                DropdownConfig::new(210.0),
                                                if self.hide_viewed {
                                                    "Hide viewed files"
                                                } else {
                                                    "Show viewed files"
                                                },
                                                "Viewed files: hide or show files \
                                                 marked as viewed with the eye \
                                                 button",
                                                &[
                                                    (
                                                        true,
                                                        "Hide viewed files",
                                                        "Hide files you marked as viewed \
                                                         with the eye button",
                                                    ),
                                                    (
                                                        false,
                                                        "Show viewed files",
                                                        "Show files you marked as viewed \
                                                         with the eye button",
                                                    ),
                                                ],
                                                &mut self.hide_viewed,
                                            ) {
                                                prefs_changed = true;
                                            }
                                        });
                                    });
                                }
                                SettingsTab::Shortcuts => {
                                    for (i, row) in SHORTCUT_ROWS.iter().enumerate() {
                                        row_frame(SettingsRowId::Shortcut(i)).show(ui, |ui| {
                                            ui.vertical(|ui| {
                                                ui.horizontal_wrapped(|ui| {
                                                    match row {
                                                        ShortcutRow::Changeable(action) => {
                                                            let action = *action;
                                                            let recording =
                                                                self.shortcut_recording
                                                                    == Some(action);
                                                            let label = if recording {
                                                                "Press a key\u{2026}".to_owned()
                                                            } else {
                                                                self.shortcuts
                                                                    .chip_label(action)
                                                            };
                                                            let mut tooltip = if recording {
                                                                format!(
                                                                    "Press a key for {} (Esc cancels)",
                                                                    action.action_label()
                                                                )
                                                            } else {
                                                                format!(
                                                                    "Click to change the shortcut for {}",
                                                                    action.action_label()
                                                                )
                                                            };
                                                            if let Some(extra) =
                                                                action.fixed_extra_key()
                                                            {
                                                                tooltip.push_str(&format!(
                                                                    "; {} always works too",
                                                                    key_display_name(extra)
                                                                ));
                                                            }
                                                            if !self.shortcuts.is_default(action)
                                                            {
                                                                tooltip.push_str(&format!(
                                                                    "; default {}",
                                                                    ShortcutBindings::default()
                                                                        .chip_label(action)
                                                                ));
                                                            }
                                                            if shortcut_chip(
                                                                ui, &palette, &label, recording,
                                                                true,
                                                            )
                                                            .on_hover_text(tooltip)
                                                            .clicked()
                                                            {
                                                                shortcut_ui_action = Some(
                                                                    ShortcutUiAction::ToggleRecording(
                                                                        action,
                                                                    ),
                                                                );
                                                            }
                                                            // Reset sits immediately
                                                            // next to the changed
                                                            // chip (before the
                                                            // action label), so it
                                                            // clearly belongs to
                                                            // that shortcut — not
                                                            // at the row's far
                                                            // right edge.
                                                            if !self.shortcuts.is_default(action)
                                                                && ui
                                                                    .button("Reset")
                                                                    .on_hover_text(format!(
                                                                        "Reset {} to the default {}",
                                                                        action.action_label(),
                                                                        ShortcutBindings::default()
                                                                            .chip_label(action)
                                                                    ))
                                                                    .clicked()
                                                            {
                                                                shortcut_ui_action = Some(
                                                                    ShortcutUiAction::Reset(action),
                                                                );
                                                            }
                                                            ui.label("\u{2014}");
                                                            ui.label(action.action_label());
                                                        }
                                                        ShortcutRow::Fixed {
                                                            keys,
                                                            action,
                                                            why_fixed,
                                                        } => {
                                                            shortcut_chip(
                                                                ui, &palette, keys, false, false,
                                                            )
                                                            .on_hover_text(*why_fixed);
                                                            ui.label("\u{2014}");
                                                            ui.label(*action);
                                                        }
                                                    }
                                                });
                                                // Conflict / reserved-key message
                                                // under the row being recorded.
                                                if let ShortcutRow::Changeable(action) = row {
                                                    if let Some((error_action, message)) =
                                                        &self.shortcut_error
                                                    {
                                                        if error_action == action {
                                                            ui.colored_label(
                                                                palette.error_fg,
                                                                message,
                                                            )
                                                            .on_hover_text(message.clone());
                                                        }
                                                    }
                                                }
                                            });
                                        });
                                        ui.add_space(2.0);
                                    }
                                    if self.shortcuts.any_custom() {
                                        ui.add_space(6.0);
                                        if ui
                                            .button("Reset all shortcuts")
                                            .on_hover_text(
                                                "Reset every shortcut to its default key",
                                            )
                                            .clicked()
                                        {
                                            shortcut_ui_action =
                                                Some(ShortcutUiAction::ResetAll);
                                        }
                                    }
                                }
                            });
                    });
                });
            });
        match shortcut_ui_action {
            Some(ShortcutUiAction::ToggleRecording(action)) => {
                if self.shortcut_recording == Some(action) {
                    self.shortcut_recording = None;
                } else {
                    self.shortcut_recording = Some(action);
                }
                self.shortcut_error = None;
            }
            Some(ShortcutUiAction::Reset(action)) => {
                self.shortcuts.reset(action);
                self.shortcut_recording = None;
                self.shortcut_error = None;
                prefs_changed = true;
            }
            Some(ShortcutUiAction::ResetAll) => {
                self.shortcuts = ShortcutBindings::default();
                self.shortcut_recording = None;
                self.shortcut_error = None;
                prefs_changed = true;
            }
            None => {}
        }
        if close || modal.should_close() {
            self.close_settings();
        }
        if diff_settings_changed {
            self.on_diff_settings_changed(ctx);
            prefs_changed = true;
        }
        if prefs_changed {
            self.persist_layout();
        }
    }

    fn sidebar_ui(&mut self, ui: &mut egui::Ui) {
        let palette = self.palette();
        // Header strip, same system as the central diff header
        // (panel_header_ui): panel_bg fill, 1px border, 6px vertical
        // inner margin, 28px controls, so both strips share the same
        // top edge and baseline (the sidebar and central frames both
        // use a 12x8 inner margin) and the Files panel reads as part
        // of the app, not a detached card. Inside: [Files icon] Files
        // ........ [Options v] [collapse], one row always: on a
        // narrow sidebar the icon drops out instead of wrapping
        // under the heading. The Options button is the general
        // dropdown field (text left, chevron segment right); it
        // opens a menu whose "File view" item has a submenu
        // arrow to Tree / Flat, plus a "File diff mode" submenu
        // (Show all files diff / Show single file diff; its only
        // control, none in the diff bar).
        egui::Frame::new()
            .fill(palette.panel_bg)
            .stroke(Stroke::new(1.0, palette.border))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Content width inside the strip: heading (~52px) +
                    // Options field (112px) + collapse (32px) + gaps;
                    // the Files icon (20px + 8px gap) only when it
                    // all fits on one row.
                    let strip_w = ui.available_width();
                    if strip_w >= 260.0 {
                        icon_label(ui, &palette, Icon::Files);
                    }
                    ui.heading("Files");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Right-to-left: collapse at the far right edge,
                        // the Options dropdown field just left of it,
                        // integrated in the strip at the same 28px
                        // height. Its tooltip names the current
                        // modes, and the menu is "File view" with a
                        // submenu arrow opening Tree / Flat (active
                        // checkmarked/highlighted) plus "File diff
                        // mode" opening Show all files diff /
                        // Show single file diff below it.
                        if icon_only_button(ui, &palette, Icon::PanelLeftClose, false)
                            .on_hover_text(
                                "Collapse the file list (drag its right edge to resize it)",
                            )
                            .clicked()
                        {
                            self.sidebar_collapsed = true;
                            self.persist_layout();
                        }
                        let options = dropdown_field(ui, &palette, 118.0, 32.0, "Options", None)
                            .on_hover_text(format!(
                                "File options \u{2014} File view: {}; File diff mode: {}. \
                                 Choose Tree or Flat, or show all files / a single file",
                                self.sidebar_grouping.label(),
                                if self.selected.is_none() {
                                    "Show all files diff"
                                } else {
                                    "Show single file diff"
                                }
                            ));
                        let mut grouping_changed = false;
                        // Left edge exactly under the Options
                        // button's left edge: BOTTOM_START with no
                        // alternative aligns, so egui never flips
                        // or offsets it left to fit the screen.
                        egui::Popup::menu(&options)
                            .width(184.0)
                            .gap(4.0)
                            .align(egui::RectAlign::BOTTOM_START)
                            .align_alternatives(&[])
                            .show(|ui| {
                                ui.set_min_width(168.0);
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.spacing_mut().button_padding = Vec2::new(12.0, 7.0);
                                let submenu = ui.menu_button("File view", |ui| {
                                    ui.set_min_width(152.0);
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    let mut changed = false;
                                    for mode in [SidebarGrouping::Tree, SidebarGrouping::Flat] {
                                        let selected = self.sidebar_grouping == mode;
                                        if dropdown_item(
                                            ui,
                                            &palette,
                                            mode.label(),
                                            selected,
                                            Some(selected),
                                        )
                                        .on_hover_text(mode.tooltip())
                                        .clicked()
                                        {
                                            if !selected {
                                                self.sidebar_grouping = mode;
                                                changed = true;
                                            }
                                            ui.close();
                                        }
                                    }
                                    changed
                                });
                                grouping_changed = submenu.inner.unwrap_or(false);
                                ui.separator();
                                // File diff mode: one submenu with
                                // the two modes, text-only, active
                                // checkmarked + highlighted. This is
                                // its only control (none in the diff
                                // bar, no duplicate); clicking a
                                // sidebar file switches to single
                                // file. Search stays enabled either
                                // way; only its scope changes.
                                let all_files = self.selected.is_none();
                                let has_files = !self.diff.files.is_empty();
                                let chosen = ui
                                    .add_enabled_ui(has_files, |ui| {
                                        let submenu = ui.menu_button("File diff mode", |ui| {
                                            ui.set_min_width(196.0);
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            let mut chosen = None;
                                            for (label, mode_all, tip) in [
                                                (
                                                    "Show all files diff",
                                                    true,
                                                    "Show every file together in one diff; \
                                                     search covers all files",
                                                ),
                                                (
                                                    "Show single file diff",
                                                    false,
                                                    "Show a single file (click a file in the \
                                                     list to choose it); search covers that file",
                                                ),
                                            ] {
                                                let active = all_files == mode_all;
                                                if dropdown_item(
                                                    ui,
                                                    &palette,
                                                    label,
                                                    active,
                                                    Some(active),
                                                )
                                                .on_hover_text(tip)
                                                .clicked()
                                                {
                                                    chosen = Some(mode_all);
                                                    ui.close();
                                                }
                                            }
                                            chosen
                                        });
                                        submenu.response.clone().on_hover_text(if has_files {
                                            "File diff mode: show all files together, or a single file"
                                        } else {
                                            "File diff mode is unavailable \u{2014} this diff has no files"
                                        });
                                        submenu
                                    })
                                    .inner
                                    .inner
                                    .flatten();
                                if let Some(mode_all) = chosen {
                                    self.set_all_files(mode_all);
                                }
                            });
                        if grouping_changed {
                            self.persist_layout();
                        }
                    });
                });
            });
        ui.horizontal(|ui| {
            icon_label(ui, &palette, Icon::Search);
            let clear_w = if self.filter.is_empty() { 0.0 } else { 40.0 };
            let field_w = (ui.available_width() - clear_w).max(80.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .id(egui::Id::unique("jump_to_file"))
                    .desired_width(field_w)
                    .hint_text("Jump to file\u{2026}"),
            )
            .on_hover_text(
                "Jump to a file: filter the file list by path text (tree folders \
                 expand to show matches)",
            );
            if !self.filter.is_empty()
                && icon_only_button(ui, &palette, Icon::Close, false)
                    .on_hover_text("Clear the Jump to file filter")
                    .clicked()
            {
                self.filter.clear();
            }
        });
        let total = self.diff.files.len();
        let viewed_count = self.viewed.iter().filter(|v| **v).count();
        if total > 0 {
            // Viewed progress lives here only (position lives in the
            // panel header above the diff).
            ui.add(
                egui::ProgressBar::new(viewed_count as f32 / total as f32)
                    .fill(palette.accent)
                    .desired_height(12.0)
                    .corner_radius(6)
                    .text(format!("{viewed_count}/{total} files viewed")),
            )
            .on_hover_text(format!(
                "{viewed_count} of {total} files marked viewed with the eye button"
            ));
        }
        ui.separator();
        // Flattened, virtualized rows in both groupings: only visible
        // rows are drawn, so a 10,000-file diff scrolls as smoothly
        // as a 10-file one. Rows are cached and rebuilt only when
        // the diff / filter / hide-viewed / viewed / grouping /
        // collapsed folders change. Clicking a file switches to
        // single-file mode ("Show single file diff" in the
        // Options > File diff mode submenu above).
        let indices = self.visible_indices();
        if indices.is_empty() {
            ui.vertical_centered(|ui| {
                dinosaur_logo(ui, &palette, 56.0);
                ui.add_space(6.0);
            });
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    palette.muted,
                    if total == 0 {
                        "No changed files"
                    } else if !self.filter.trim().is_empty() {
                        "No files match the filter"
                    } else {
                        "All files are viewed and hidden"
                    },
                );
            });
            return;
        }
        let rows_key = (
            self.diff_version,
            self.filter.clone(),
            self.hide_viewed,
            self.viewed_version,
            self.sidebar_grouping,
            self.collapsed_folders_version,
        );
        if self.sidebar_rows_key.as_ref() != Some(&rows_key) {
            let entries: Vec<SidebarEntry<'_>> = indices
                .iter()
                .map(|&idx| {
                    let (adds, dels) = self.file_stats.get(idx).copied().unwrap_or((0, 0));
                    SidebarEntry {
                        idx,
                        path: self.diff.files[idx].display_path(),
                        adds,
                        dels,
                        context: self.file_context_lines.get(idx).copied().unwrap_or(0),
                        viewed: self.viewed.get(idx).copied().unwrap_or(false),
                    }
                })
                .collect();
            self.sidebar_rows = build_sidebar_rows(
                &entries,
                self.sidebar_grouping,
                &self.collapsed_folders,
                !self.filter.trim().is_empty(),
            );
            self.sidebar_rows_key = Some(rows_key);
        }
        let filter_active = !self.filter.trim().is_empty();
        let rows = std::mem::take(&mut self.sidebar_rows);
        let diff = std::mem::take(&mut self.diff);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 34.0, rows.len(), |ui, range| {
                for row in range {
                    match &rows[row] {
                        SidebarRow::Folder {
                            path,
                            name,
                            depth,
                            collapsed,
                            file_count,
                            adds,
                            dels,
                            context,
                            all_viewed,
                        } => {
                            let (depth, collapsed, file_count, adds, dels, context, all_viewed) = (
                                *depth,
                                *collapsed,
                                *file_count,
                                *adds,
                                *dels,
                                *context,
                                *all_viewed,
                            );
                            let path = path.clone();
                            let name = name.clone();
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                tree_indent(ui, depth, &palette);
                                let lines = lines_tooltip(adds, dels, context);
                                let toggle_tooltip = if filter_active {
                                    format!(
                                        "Folder {path} ({file_count} files)\n{lines}\nFolders stay expanded while the Jump to file filter is active"
                                    )
                                } else if collapsed {
                                    format!(
                                        "Expand folder {path} ({file_count} files)\n{lines}"
                                    )
                                } else {
                                    format!(
                                        "Collapse folder {path} ({file_count} files)\n{lines}"
                                    )
                                };
                                let mut toggle = chevron_button(ui, collapsed, &palette)
                                    .on_hover_text(&toggle_tooltip)
                                    .clicked();
                                // Proper yellow folder: closed with
                                // its tab when collapsed, open (paper
                                // peeking out, slanted front panel)
                                // when expanded.
                                folder_icon_label(ui, !collapsed);
                                // Spacer matching the file rows'
                                // status-letter column, so folder and
                                // file names align at the same depth.
                                ui.allocate_exact_size(Vec2::new(14.0, 28.0), Sense::hover());
                                // No +/- numbers on the row: they
                                // live in the hover tooltip only.
                                let name_w = ui.available_width().max(40.0);
                                let mut text = RichText::new(&name).strong();
                                if all_viewed {
                                    text = text.color(palette.muted);
                                }
                                if ui
                                    .add_sized(
                                        [name_w, 28.0],
                                        egui::Button::selectable(false, text).truncate(),
                                    )
                                    .on_hover_text(&toggle_tooltip)
                                    .clicked()
                                {
                                    toggle = true;
                                }
                                if toggle && !filter_active {
                                    if collapsed {
                                        self.collapsed_folders.remove(&path);
                                    } else {
                                        self.collapsed_folders.insert(path);
                                    }
                                    self.collapsed_folders_version =
                                        self.collapsed_folders_version.wrapping_add(1);
                                }
                            });
                        }
                        SidebarRow::File { idx, depth } => {
                            let (idx, depth) = (*idx, *depth);
                            let file = &diff.files[idx];
                            let path = file.display_path();
                            let (adds, dels) = self.file_stats.get(idx).copied().unwrap_or((0, 0));
                            let viewed = self.viewed.get(idx).copied().unwrap_or(false);
                            let (letter, status_color, status_word) =
                                status_style(file.status, &palette);
                            // Tree rows show the file name (folders
                            // give the path). Flat shows NO folders
                            // at all: each row carries its full
                            // address, directory part muted and
                            // file name in the normal text color
                            // (src/ui/ muted + app.rs), so where a
                            // file comes from is always visible;
                            // the hover tooltip repeats the full
                            // path with the line counts.
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                tree_indent(ui, depth, &palette);
                                if eye_button(ui, viewed, &palette)
                                    .on_hover_text(if viewed {
                                        "Viewed (open eye) \u{2014} click to mark unviewed"
                                    } else {
                                        "Not viewed (closed eye) \u{2014} click to mark as viewed"
                                    })
                                    .clicked()
                                {
                                    if let Some(v) = self.viewed.get_mut(idx) {
                                        *v = !*v;
                                    }
                                    self.persist_viewed();
                                }
                                // File icon in the same 24px column
                                // as the folder icon, then the status
                                // letter, both in the status color
                                // (added green, modified amber,
                                // deleted red, renamed blue).
                                let lines = if file.binary {
                                    "Binary file \u{2014} line counts not available".to_owned()
                                } else {
                                    lines_tooltip(
                                        adds,
                                        dels,
                                        self.file_context_lines.get(idx).copied().unwrap_or(0),
                                    )
                                };
                                icon_label_sized(ui, Icon::File, status_color, 24.0);
                                ui.add_sized(
                                    [14.0, 28.0],
                                    egui::Label::new(
                                        RichText::new(letter).strong().color(status_color),
                                    ),
                                )
                                .on_hover_text(format!("{status_word}: {path}\n{lines}"));
                                let text: egui::WidgetText = match self.sidebar_grouping {
                                    SidebarGrouping::Tree => {
                                        let mut text = RichText::new(
                                            path.rsplit('/').next().unwrap_or(path),
                                        );
                                        if viewed {
                                            text = text.color(palette.muted).strikethrough();
                                        }
                                        text.into()
                                    }
                                    SidebarGrouping::Flat => flat_path_job(
                                        path,
                                        ui.style()
                                            .text_styles
                                            .get(&egui::TextStyle::Body)
                                            .cloned()
                                            .unwrap_or_else(|| FontId::proportional(14.0)),
                                        &palette,
                                        viewed,
                                    )
                                    .into(),
                                };
                                // No +/- numbers on the row (hover
                                // tooltip only); long names truncate,
                                // full path on hover.
                                let name_w = ui.available_width().max(40.0);
                                if ui
                                    .add_sized(
                                        [name_w, 28.0],
                                        egui::Button::selectable(
                                            self.selected == Some(idx)
                                                || (self.selected.is_none()
                                                    && self.nav_current.map(|n| n.0) == Some(idx)),
                                            text,
                                        )
                                        .truncate()
                                        .corner_radius(16),
                                    )
                                    .on_hover_text(format!(
                                        "{status_word}: {path}\n{lines}\nClick to see only this file\u{2019}s changes"
                                    ))
                                    .clicked()
                                {
                                    self.selected = Some(idx);
                                    self.nav_current =
                                        Some(self.first_nav_stop_in(&diff.files[idx], idx));
                                    // Scope changed (All files
                                    // unchecked): the scoped match
                                    // index no longer applies.
                                    self.search_current = None;
                                    self.tab = MainTab::Diff;
                                }
                            });
                        }
                    }
                }
            });
        self.diff = diff;
        self.sidebar_rows = rows;
    }

    fn commits_ui(&mut self, ui: &mut egui::Ui) {
        let palette = self.palette();
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            icon_label(ui, &palette, Icon::Commit);
            ui.heading(format!("Commits ({})", self.commits.len()));
            if let Some(view) = self.commit_view.clone() {
                if icon_button(ui, &palette, Icon::Back, "All changes", false)
                    .on_hover_text(format!(
                        "Back to the full branch comparison (now showing commit {}: {})",
                        view.short_hash, view.subject
                    ))
                    .clicked()
                {
                    self.back_to_branch_compare(&ctx);
                }
            }
        });
        if self.commits.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                dinosaur_logo(ui, &palette, 72.0);
                ui.add_space(8.0);
            });
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(palette.muted, "No commits between base and head")
                    .on_hover_text(
                        "Run a comparison first; commits between base and head appear here",
                    );
            });
            return;
        }
        let commits = self.commits.clone();
        let mut open: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, commit) in commits.iter().enumerate() {
                    let selected = self.selected_commit == Some(i);
                    let tooltip = format!(
                        "Show the diff of commit {} ({})",
                        commit.short_hash, commit.subject
                    );
                    ui.horizontal_wrapped(|ui| {
                        icon_label(ui, &palette, Icon::Commit);
                        if ui
                            .selectable_label(
                                selected,
                                RichText::new(&commit.short_hash)
                                    .font(FontId::monospace(13.0))
                                    .color(palette.link),
                            )
                            .on_hover_text(&tooltip)
                            .clicked()
                        {
                            open = Some(i);
                        }
                        if ui
                            .selectable_label(selected, RichText::new(&commit.subject).strong())
                            .on_hover_text(&tooltip)
                            .clicked()
                        {
                            open = Some(i);
                        }
                    });
                    // Author/date aligned under the hash/subject
                    // (icon column width + spacing).
                    ui.horizontal(|ui| {
                        ui.add_space(28.0);
                        ui.colored_label(
                            palette.muted,
                            format!("{} \u{00b7} {}", commit.author, commit.date),
                        )
                        .on_hover_text(format!(
                            "Author {} \u{00b7} {}",
                            commit.author, commit.date
                        ));
                    });
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                }
            });
        if let Some(i) = open {
            self.open_commit_diff(&ctx, i);
        }
    }
}

impl DiffViewerApp {
    fn central_ui(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        self.central_content_ui(ui);
        // Draggable divider between the side-by-side panels: a narrow
        // invisible handle on the panel boundary (below the header
        // strip), highlighted on hover/drag. The swap button in the
        // header stays centered on this divider.
        if self.tab == MainTab::Diff && self.view_mode == ViewMode::Split {
            let palette = self.palette();
            let divider_x = rect.min.x + rect.width() * self.split_ratio.clamp(0.2, 0.8);
            let handle_rect = Rect::from_min_max(
                Pos2::new(divider_x - 5.0, rect.min.y),
                Pos2::new(divider_x + 5.0, rect.max.y),
            );
            let response = ui
                .interact(
                    handle_rect,
                    egui::Id::unique("split_divider_handle"),
                    Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                .on_hover_text(
                    "Drag to resize the base/head panels (double-click to reset to 50/50)",
                );
            if response.dragged() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if rect.width() > 0.0 {
                        self.split_ratio = ((pos.x - rect.min.x) / rect.width()).clamp(0.2, 0.8);
                    }
                }
            }
            if response.drag_stopped() {
                self.persist_layout();
            }
            if response.double_clicked() {
                self.split_ratio = 0.5;
                self.persist_layout();
            }
            let active = response.hovered() || response.dragged();
            ui.painter().line_segment(
                [
                    Pos2::new(divider_x, rect.min.y),
                    Pos2::new(divider_x, rect.max.y),
                ],
                Stroke::new(
                    if active { 3.0 } else { 1.0 },
                    if active { palette.link } else { palette.border },
                ),
            );
        }
    }

    fn central_content_ui(&mut self, ui: &mut egui::Ui) {
        if self.tab == MainTab::Commits {
            self.commits_ui(ui);
            return;
        }
        let palette = self.palette();
        let visible: Vec<usize> = match self.selected {
            Some(idx) if idx < self.diff.files.len() => vec![idx],
            _ => self.visible_indices(),
        };
        self.validate_selection(&visible);
        if visible.is_empty() {
            // Empty state with the actions that can fix it, each
            // icon + tooltip; no hint paragraph.
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                dinosaur_logo(ui, &palette, 72.0);
                ui.add_space(8.0);
            });
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(palette.muted, "No files to show");
                if !self.filter.trim().is_empty()
                    && icon_button(ui, &palette, Icon::Close, "Clear filter", false)
                        .on_hover_text("Clear the Jump to file filter")
                        .clicked()
                {
                    self.filter.clear();
                }
                if self.hide_viewed
                    && icon_button(ui, &palette, Icon::Preview, "Show viewed", false)
                        .on_hover_text("Show files marked as viewed (Settings \u{2192} Diff)")
                        .clicked()
                {
                    self.hide_viewed = false;
                    self.persist_layout();
                }
            });
            return;
        }
        // Header strip above the diff panel(s): Prev file at the far
        // left (before the diff), Next file at the far right (after
        // the diff), swap centered between the panels. Branch names
        // are NOT repeated in this strip: each side-by-side panel
        // shows its branch inside its own header, below the strip.
        {
            // Single-commit view: panel headers show parent -> commit
            // short hashes inside the panels (no branch names above
            // the panels, no swap: Back returns to the comparison).
            let commit_view = self.commit_view.clone();
            let branches = if self.view_mode == ViewMode::Split {
                match &commit_view {
                    Some(view) => Some((view.parent_label.clone(), view.short_hash.clone())),
                    None => self.loaded_branches(),
                }
            } else {
                None
            };
            let ctx = ui.ctx().clone();
            let center_label = commit_view
                .as_ref()
                .map(|view| format!("{} {}", view.short_hash, view.subject));
            let center_tooltip = commit_view
                .as_ref()
                .map(|view| format!("Showing commit {}: {}", view.short_hash, view.subject));
            // Current position against the sidebar-visible list, so
            // single-file mode still reads "File 3/14". Viewed
            // progress lives only in the sidebar; position only here.
            let sidebar_visible = self.visible_indices();
            let position = position_info(
                &sidebar_visible,
                self.diff.files.len(),
                self.selected,
                self.nav_current,
                |idx| self.diff.files.get(idx).map(|f| f.hunks.len()).unwrap_or(0),
                |idx| {
                    self.diff.files.get(idx).is_some_and(|f| {
                        f.binary
                            || f.is_image()
                            || self.md_preview.contains(&idx)
                            || self.whole_file.contains(&idx)
                    })
                },
            );
            let prev_key = self.shortcuts.chip_label(ShortcutAction::Prev);
            let next_key = self.shortcuts.chip_label(ShortcutAction::Next);
            let (swap_clicked, nav_delta, back_clicked) = panel_header_ui(
                ui,
                branches.is_some() && commit_view.is_none(),
                match (&center_label, &center_tooltip) {
                    (Some(label), Some(tooltip)) => Some((label.as_str(), tooltip.as_str())),
                    _ => None,
                },
                position,
                &palette,
                self.split_ratio,
                &prev_key,
                &next_key,
            );
            if back_clicked {
                self.back_to_branch_compare(&ctx);
                return;
            }
            if swap_clicked {
                self.swap_loaded_branches(&ctx);
                return;
            }
            if nav_delta != 0 {
                self.step_diff(nav_delta);
                return;
            }
            if let Some((base, head)) = &branches {
                panel_branch_headers_ui(ui, base, head, &palette, self.split_ratio);
            }
            ui.add_space(6.0);
        }
        // Special bodies (images, Markdown preview, whole file) have
        // variable height and are rendered normally; plain text diffs go
        // through the virtualized row list so huge diffs stay fluid.
        // Special bodies render non-virtualized, so only use them for
        // a handful of files; with thousands visible the virtualized
        // text list always wins (select the file to see its preview).
        let special = visible.len() <= 20
            && visible.iter().any(|&i| {
                let f = &self.diff.files[i];
                f.is_image() || self.md_preview.contains(&i) || self.whole_file.contains(&i)
            });
        // Take the diff out so file references don't fight &mut self.
        let diff = std::mem::take(&mut self.diff);
        if special {
            let mut scroll_area = egui::ScrollArea::both()
                .auto_shrink([false, false])
                .id_salt("special_diff_scroll");
            if self.nav_scroll_pending {
                // Variable-height bodies have no row offsets to jump
                // to; in single-file mode the stop is the file itself,
                // so scroll to its top.
                if self.selected.is_some() {
                    scroll_area = scroll_area.vertical_scroll_offset(0.0);
                }
                self.nav_scroll_pending = false;
            }
            let ctx = ui.ctx().clone();
            scroll_area.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for &idx in &visible {
                    let header = ui.scope(|ui| {
                        self.file_header_ui(ui, idx, &diff.files[idx], &palette);
                    });
                    // Search jump in variable-height bodies: scroll the
                    // target file's header to the top (no row offsets).
                    if self.search_scroll_pending
                        && self.search_scroll_target.map(|t| t.0) == Some(idx)
                    {
                        ui.scroll_to_rect(header.response.rect, Some(egui::Align::Min));
                    }
                    let events = self.file_body_ui(ui, idx, &diff.files[idx], &palette);
                    for event in events {
                        self.apply_selection_event(event, &diff, &ctx);
                    }
                    ui.add_space(10.0);
                }
            });
            self.search_scroll_pending = false;
            self.search_scroll_target = None;
        } else {
            self.virtual_diff_ui(ui, &diff, &visible, &palette);
        }
        self.diff = diff;
    }

    fn flat_key(&self, visible: &[usize]) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        self.diff_version.hash(&mut h);
        visible.hash(&mut h);
        (self.view_mode as u8).hash(&mut h);
        self.ignore_whitespace.hash(&mut h);
        self.viewed.hash(&mut h);
        let mut collapsed: Vec<usize> = self.collapsed_files.iter().copied().collect();
        collapsed.sort_unstable();
        collapsed.hash(&mut h);
        self.selected.hash(&mut h);
        self.nav_current.hash(&mut h);
        h.finish()
    }

    fn rebuild_flat_rows(&mut self, diff: &ParsedDiff, visible: &[usize]) {
        self.flat_rows.clear();
        for &idx in visible {
            let file = &diff.files[idx];
            self.flat_rows.push(FlatRow::FileHeader(idx));
            let viewed = self.viewed.get(idx).copied().unwrap_or(false);
            if self.collapsed_files.contains(&idx)
                || (viewed
                    && self.selected != Some(idx)
                    && self.nav_current.map(|n| n.0) != Some(idx))
            {
                continue;
            }
            if file.binary || file.hunks.is_empty() {
                self.flat_rows.push(FlatRow::Note(idx));
                continue;
            }
            for (hi, hunk) in file.hunks.iter().enumerate() {
                self.flat_rows.push(FlatRow::HunkHeader(idx, hi));
                // Pair/counterpart indices are resolved once here, so
                // drawing a visible row never rescans the hunk (a
                // 50,000-line hunk would otherwise cost O(hunk) per
                // visible row per frame).
                let pairs = pair_hunk_indices(hunk);
                match self.view_mode {
                    ViewMode::Unified => {
                        let mut counterpart: Vec<Option<usize>> = vec![None; hunk.lines.len()];
                        for &(l, r) in &pairs {
                            if let (Some(l), Some(r)) = (l, r) {
                                if l != r {
                                    counterpart[l] = Some(r);
                                    counterpart[r] = Some(l);
                                }
                            }
                        }
                        for li in 0..hunk.lines.len() {
                            self.flat_rows
                                .push(FlatRow::Unified(idx, hi, li, counterpart[li]));
                        }
                    }
                    ViewMode::Split => {
                        for (row, &(l, r)) in pairs.iter().enumerate() {
                            self.flat_rows.push(FlatRow::Split(idx, hi, row, l, r));
                        }
                    }
                }
            }
        }
        // Prefix offsets + total height, cached with the rows: the
        // scrollbar thumb reflects the full height and the viewport
        // lookup is a binary search, not a scan of every row.
        self.flat_offsets.clear();
        self.flat_offsets.reserve(self.flat_rows.len());
        let mut y = 0.0f32;
        for row in &self.flat_rows {
            self.flat_offsets.push(y);
            y += row.height();
        }
        self.flat_total_height = y;
    }

    fn virtual_diff_ui(
        &mut self,
        ui: &mut egui::Ui,
        diff: &ParsedDiff,
        visible: &[usize],
        palette: &Palette,
    ) {
        let key = self.flat_key(visible);
        if key != self.flat_key {
            self.flat_key = key;
            self.rebuild_flat_rows(diff, visible);
        }
        let total_height = self.flat_total_height;
        // Side-by-side panels fit the viewport width so the draggable
        // divider lines up with the panel boundary (long lines clip
        // inside their panel). Unified keeps horizontal scrolling;
        // content width uses the longest line, cached per diff.
        let content_width = if self.view_mode == ViewMode::Split {
            ui.available_width()
        } else {
            (self.max_line_chars as f32 * 7.8 + 140.0).max(ui.available_width())
        };

        // Scroll to the current search match if requested.
        let mut scroll_area = egui::ScrollArea::both()
            .auto_shrink([false, false])
            .id_salt("virtual_diff_scroll");
        if self.search_scroll_pending {
            if let Some((fi, hi, li)) = self.search_scroll_target {
                let mut y = 0.0f32;
                for (row, offset) in self.flat_rows.iter().zip(&self.flat_offsets) {
                    let hit = match row {
                        FlatRow::Unified(f, h, l, _) => (*f, *h, *l) == (fi, hi, li),
                        FlatRow::Split(f, h, _, l, r) => {
                            *f == fi && *h == hi && (*l == Some(li) || *r == Some(li))
                        }
                        _ => false,
                    };
                    if hit {
                        y = *offset;
                        break;
                    }
                }
                scroll_area = scroll_area.vertical_scroll_offset((y - 60.0).max(0.0));
            }
            self.search_scroll_pending = false;
            self.search_scroll_target = None;
        }
        // Scroll to the current Prev/Next navigation stop.
        if self.nav_scroll_pending {
            if let Some((fi, hi)) = self.nav_current {
                let mut y = None;
                for (row, offset) in self.flat_rows.iter().zip(&self.flat_offsets) {
                    let hit = match row {
                        FlatRow::HunkHeader(f, h) => *f == fi && Some(*h) == hi,
                        FlatRow::FileHeader(f) => *f == fi && hi.is_none(),
                        _ => false,
                    };
                    if hit {
                        y = Some(*offset);
                        break;
                    }
                }
                if let Some(y) = y {
                    scroll_area = scroll_area.vertical_scroll_offset((y - 40.0).max(0.0));
                }
            }
            self.nav_scroll_pending = false;
        }

        // Drag autoscroll: while a selection drag is held near a
        // viewport edge, scroll so new rows slide under the pointer
        // (their cells then extend the selection). Speed grows
        // towards the edge; only the virtualized view can do this
        // cheaply, special bodies rely on the wheel during a drag.
        if self.selection.is_some_and(|sel| sel.dragging) {
            let rect = ui.available_rect_before_wrap();
            let (pointer, dt) = ui
                .ctx()
                .input(|i| (i.pointer.latest_pos(), i.stable_dt.min(0.05)));
            if let Some(pointer) = pointer {
                const ZONE: f32 = 28.0;
                // Full speed at the edge, easing in across the
                // zone; a pointer dragged a little past the edge
                // keeps scrolling at full speed.
                let edge = |pos: f32, min: f32, max: f32| -> f32 {
                    if pos < min + ZONE && pos > min - 64.0 {
                        -((min + ZONE - pos) / ZONE).clamp(0.0, 1.0)
                    } else if pos > max - ZONE && pos < max + 64.0 {
                        ((pos - (max - ZONE)) / ZONE).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                };
                let delta = Vec2::new(
                    edge(pointer.x, rect.min.x, rect.max.x),
                    edge(pointer.y, rect.min.y, rect.max.y),
                ) * (900.0 * dt);
                if delta != Vec2::ZERO {
                    let target = (self.diff_scroll_offset + delta).max(Vec2::ZERO);
                    scroll_area = scroll_area
                        .horizontal_scroll_offset(target.x)
                        .vertical_scroll_offset(target.y);
                    ui.ctx().request_repaint();
                }
            }
        }

        // Take rows/offsets out instead of cloning them every frame
        // (100k+ rows); restored after drawing.
        let rows = std::mem::take(&mut self.flat_rows);
        let offsets = std::mem::take(&mut self.flat_offsets);
        let output = scroll_area.show_viewport(ui, |ui, viewport| {
            ui.set_min_size(Vec2::new(content_width, total_height));
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let origin = ui.max_rect().min;
            // Binary-search the first row intersecting the viewport
            // (with a small overscan), then draw until past it.
            let start_y = (viewport.min.y - 200.0).max(0.0);
            let first = offsets.partition_point(|&o| o < start_y).saturating_sub(1);
            for row_idx in first..rows.len() {
                let row = &rows[row_idx];
                let row_top = offsets[row_idx];
                if row_top > viewport.max.y + 200.0 {
                    break;
                }
                let rect = Rect::from_min_size(
                    Pos2::new(origin.x, origin.y + row_top),
                    Vec2::new(content_width, row.height()),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |row_ui| {
                    row_ui.skip_ahead_auto_ids(row_idx);
                    row_ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
                    self.flat_row_ui(row_ui, diff, *row, palette);
                });
            }
        });
        self.diff_scroll_offset = output.state.clamped_offset();
        self.flat_rows = rows;
        self.flat_offsets = offsets;
    }
    fn flat_row_ui(
        &mut self,
        ui: &mut egui::Ui,
        diff: &ParsedDiff,
        row: FlatRow,
        palette: &Palette,
    ) {
        match row {
            FlatRow::FileHeader(idx) => {
                self.file_header_ui(ui, idx, &diff.files[idx], palette);
            }
            FlatRow::Note(idx) => {
                let file = &diff.files[idx];
                let msg = if file.binary {
                    "Binary file changed"
                } else if self.ignore_whitespace {
                    "No textual changes (whitespace only)"
                } else {
                    "No textual changes (mode/rename only)"
                };
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    icon_label(ui, palette, Icon::Info);
                    ui.colored_label(palette.muted, msg)
                        .on_hover_text(format!("{}: {msg}", file.display_path()));
                });
            }
            FlatRow::HunkHeader(idx, hi) => {
                let hunk = &diff.files[idx].hunks[hi];
                let current = self.nav_current == Some((idx, Some(hi)));
                let response = egui::Frame::new()
                    .fill(if current {
                        palette.primary_bg
                    } else {
                        palette.hunk_bg
                    })
                    .inner_margin(Margin::symmetric(6, 1))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(hunk.header())
                                .font(FontId::monospace(12.0))
                                .color(if current {
                                    Color32::WHITE
                                } else {
                                    palette.hunk_fg
                                }),
                        );
                    })
                    .response;
                // Clicking a hunk header clears the text selection.
                if ui
                    .interact(
                        response.rect,
                        egui::Id::unique(("hunk_header", idx, hi)),
                        Sense::click(),
                    )
                    .clicked()
                {
                    self.clear_selection();
                }
            }
            FlatRow::Unified(idx, hi, li, counterpart) => {
                let file = &diff.files[idx];
                let hunk = &file.hunks[hi];
                let line = &hunk.lines[li];
                // Word-level ranges from the paired counterpart
                // (index resolved when the row list was built).
                let word_ranges = match counterpart {
                    Some(other) if hunk.lines[other].kind != line.kind => {
                        if line.kind == LineKind::Removed {
                            word_diff_ranges(&line.text, &hunk.lines[other].text).0
                        } else {
                            word_diff_ranges(&hunk.lines[other].text, &line.text).1
                        }
                    }
                    _ => Vec::new(),
                };
                let cell = CellId {
                    file: idx,
                    hunk: hi,
                    row: li,
                    panel: SelPanel::Unified,
                };
                let width = ui.available_width();
                if let Some(event) = self.diff_line_row(
                    ui,
                    cell,
                    file.display_path(),
                    line,
                    &word_ranges,
                    palette,
                    width,
                ) {
                    let ctx = ui.ctx().clone();
                    self.apply_selection_event(event, diff, &ctx);
                }
            }
            FlatRow::Split(idx, hi, row, left_i, right_i) => {
                let file = &diff.files[idx];
                let hunk = &file.hunks[hi];
                let left = left_i.map(|i| &hunk.lines[i]);
                let right = right_i.map(|i| &hunk.lines[i]);
                let (left_ranges, right_ranges) = match (left, right) {
                    (Some(a), Some(b)) if a.kind != b.kind => word_diff_ranges(&a.text, &b.text),
                    _ => (Vec::new(), Vec::new()),
                };
                let total = ui.available_width();
                let (left_w, right_w) = split_widths(total, self.split_ratio);
                let base_cell = CellId {
                    file: idx,
                    hunk: hi,
                    row,
                    panel: SelPanel::Base,
                };
                let head_cell = CellId {
                    panel: SelPanel::Head,
                    ..base_cell
                };
                let mut events = Vec::new();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let left_event = match left {
                        Some(line) => self.split_cell(
                            ui,
                            base_cell,
                            file.display_path(),
                            line,
                            &left_ranges,
                            palette,
                            left_w,
                        ),
                        None => self.empty_cell(ui, palette, left_w, base_cell),
                    };
                    let right_event = match right {
                        Some(line) => self.split_cell(
                            ui,
                            head_cell,
                            file.display_path(),
                            line,
                            &right_ranges,
                            palette,
                            right_w,
                        ),
                        None => self.empty_cell(ui, palette, right_w, head_cell),
                    };
                    events.extend(left_event);
                    events.extend(right_event);
                });
                let ctx = ui.ctx().clone();
                for event in events {
                    self.apply_selection_event(event, diff, &ctx);
                }
            }
        }
    }

    fn file_header_ui(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        file: &FileDiff,
        palette: &Palette,
    ) {
        let ctx = ui.ctx().clone();
        let (adds, dels) = self.file_stats.get(idx).copied().unwrap_or((0, 0));
        let (letter, status_color, status_word) = status_style(file.status, palette);
        let vscode_enabled = !matches!(self.origin, DiffOrigin::Sample | DiffOrigin::Patch);
        egui::Frame::new()
            .fill(palette.panel_bg)
            .stroke(Stroke::new(1.0, palette.border))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                // One row, never wrapped: the virtualized list gives
                // this header a fixed height, so the path truncates
                // (full path in its tooltip) and the editor button
                // drops its label on narrow windows instead of the
                // header spilling over the diff rows below.
                let compact = ui.available_width() < 760.0;
                ui.horizontal(|ui| {
                    let collapsed = self.collapsed_files.contains(&idx);
                    if chevron_button(ui, collapsed, palette)
                        .on_hover_text(if collapsed {
                            "Expand this file"
                        } else {
                            "Collapse this file"
                        })
                        .clicked()
                    {
                        if collapsed {
                            self.collapsed_files.remove(&idx);
                        } else {
                            self.collapsed_files.insert(idx);
                        }
                    }
                    let viewed = self.viewed.get(idx).copied().unwrap_or(false);
                    if eye_button(ui, viewed, palette)
                        .on_hover_text(if viewed {
                            "Viewed (open eye) \u{2014} click to mark unviewed"
                        } else {
                            "Not viewed (closed eye) \u{2014} click to mark this file as viewed"
                        })
                        .clicked()
                    {
                        if let Some(v) = self.viewed.get_mut(idx) {
                            *v = !*v;
                        }
                        self.persist_viewed();
                    }
                    ui.add_sized(
                        [14.0, 28.0],
                        egui::Label::new(RichText::new(letter).strong().color(status_color)),
                    )
                    .on_hover_text(format!("{status_word}: {}", file.display_path()));
                    icon_label_colored(ui, Icon::File, status_color);
                    // Reserve the fixed controls on the right; the
                    // path gets whatever is left.
                    let mut reserved = format!("+{adds} -{dels}").len() as f32 * 7.0 + 40.0;
                    if file.is_markdown() {
                        reserved += nav_button_width(ui, "Preview") + 8.0;
                    }
                    if !file.is_image() {
                        reserved += nav_button_width(ui, "Whole file") + 8.0;
                    }
                    reserved += if compact {
                        40.0
                    } else {
                        nav_button_width(ui, self.vscode_link_label()) + 8.0
                    };
                    let path_w = (ui.available_width() - reserved).max(60.0);
                    let path_tooltip = match (&file.old_path, file.status) {
                        (Some(old), FileStatus::Renamed) => {
                            format!(
                                "{status_word}: {} (renamed from {old})",
                                file.display_path()
                            )
                        }
                        _ => format!("{status_word}: {}", file.display_path()),
                    };
                    ui.add_sized(
                        [path_w, 28.0],
                        egui::Label::new(RichText::new(file.display_path()).strong()).truncate(),
                    )
                    .on_hover_text(path_tooltip);
                    ui.colored_label(palette.success, format!("+{adds}"))
                        .on_hover_text(format!(
                            "{adds} addition{}, {dels} deletion{}",
                            if adds == 1 { "" } else { "s" },
                            if dels == 1 { "" } else { "s" }
                        ));
                    ui.colored_label(palette.error_fg, format!("-{dels}"));
                    if file.is_markdown() {
                        let preview = self.md_preview.contains(&idx);
                        if icon_button(
                            ui,
                            palette,
                            if preview { Icon::Diff } else { Icon::Preview },
                            if preview { "Diff" } else { "Preview" },
                            preview,
                        )
                        .on_hover_text(if preview {
                            "Show the Markdown diff"
                        } else {
                            "Show the rendered Markdown preview \
                             (head content reconstructed from the diff hunks)"
                        })
                        .clicked()
                        {
                            if preview {
                                self.md_preview.remove(&idx);
                            } else {
                                self.md_preview.insert(idx);
                            }
                        }
                    }
                    if !file.is_image() {
                        let whole = self.whole_file.contains(&idx);
                        if icon_button(ui, palette, Icon::Page, "Whole file", whole)
                            .on_hover_text(self.whole_file_tooltip(file, whole))
                            .clicked()
                        {
                            if whole {
                                self.whole_file.remove(&idx);
                            } else {
                                self.whole_file.insert(idx);
                                self.load_whole_file(&ctx, idx);
                            }
                        }
                    }
                    let vscode_clicked = if compact {
                        icon_only_button_enabled(ui, palette, Icon::Code, false, vscode_enabled)
                            .on_hover_text(self.vscode_link_tooltip())
                            .clicked()
                    } else {
                        icon_button_enabled(
                            ui,
                            palette,
                            Icon::Code,
                            self.vscode_link_label(),
                            false,
                            vscode_enabled,
                        )
                        .on_hover_text(self.vscode_link_tooltip())
                        .clicked()
                    };
                    if vscode_clicked {
                        self.open_in_vscode(&ctx, file);
                    }
                    // GitHub-style per-file "..." actions menu.
                    let path = file.display_path().to_owned();
                    let dots_btn = icon_only_button(ui, palette, Icon::Dots, false)
                        .on_hover_text("More actions for this file");
                    egui::Popup::menu(&dots_btn).show(|ui| {
                        if icon_button(ui, palette, Icon::Copy, "Copy path", false)
                            .on_hover_text("Copy this file's path to the clipboard")
                            .clicked()
                        {
                            ui.ctx().copy_text(path.clone());
                            ui.close();
                        }
                        if icon_button_enabled(
                            ui,
                            palette,
                            Icon::Code,
                            self.vscode_link_label(),
                            false,
                            vscode_enabled,
                        )
                        .on_hover_text(self.vscode_link_tooltip())
                        .clicked()
                        {
                            ui.close();
                            self.open_in_vscode(&ctx, file);
                        }
                        if !file.is_image()
                            && icon_button(ui, palette, Icon::Page, "View whole file", false)
                                .on_hover_text(self.whole_file_tooltip(file, false))
                                .clicked()
                        {
                            self.whole_file.insert(idx);
                            self.load_whole_file(&ctx, idx);
                            ui.close();
                        }
                        if icon_button(
                            ui,
                            palette,
                            Icon::Check,
                            if viewed {
                                "Mark as unviewed"
                            } else {
                                "Mark as viewed"
                            },
                            viewed,
                        )
                        .on_hover_text("Toggle the viewed state of this file")
                        .clicked()
                        {
                            if let Some(v) = self.viewed.get_mut(idx) {
                                *v = !*v;
                            }
                            self.persist_viewed();
                            ui.close();
                        }
                    });
                });
            });
    }

    /// Label for the per-file editor button, naming the actual
    /// destination (GitLab has no vscode.dev route; its Web IDE is
    /// the VS Code-based editor, and a single-commit view links to
    /// the file view at that commit instead).
    fn vscode_link_label(&self) -> &'static str {
        match &self.origin {
            DiffOrigin::GitLab { .. } if self.commit_view.is_some() => "Open in GitLab",
            DiffOrigin::GitLab { .. } => "Open in GitLab Web IDE",
            _ => "Open in VS Code",
        }
    }

    fn vscode_link_tooltip(&self) -> &'static str {
        match &self.origin {
            DiffOrigin::Local { .. } => {
                "Open this file in VS Code on this computer (code -g path:line; desktop build)"
            }
            DiffOrigin::GitHub { .. } => {
                "Open this file in VS Code for the Web (github.dev link, at the head branch and line)"
            }
            DiffOrigin::GitLab { .. } if self.commit_view.is_some() => {
                "Open this file in GitLab at this commit (the Web IDE edits a branch, not a commit)"
            }
            DiffOrigin::GitLab { .. } => {
                "Open this file in the GitLab Web IDE, GitLab's VS Code-based editor on your instance (head branch)"
            }
            DiffOrigin::Azure { .. } => {
                "Open this file in VS Code for the Web (vscode.dev link to the Azure Repos file)"
            }
            DiffOrigin::Sample | DiffOrigin::Patch => {
                "Open in VS Code needs a Local, GitHub, GitLab or Azure DevOps comparison"
            }
        }
    }

    fn open_in_vscode(&mut self, ctx: &egui::Context, file: &FileDiff) {
        let line_no = file
            .hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .find_map(|l| l.new_no)
            .unwrap_or(1);
        let path = file.display_path().to_owned();
        match self.origin.clone() {
            DiffOrigin::Local { repo, .. } => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let full = std::path::Path::new(&repo).join(&path);
                    match std::process::Command::new("code")
                        .arg("-g")
                        .arg(format!("{}:{}", full.display(), line_no))
                        .spawn()
                    {
                        Ok(_) => {
                            self.status =
                                format!("Opening {}:{line_no} in VS Code…", full.display())
                        }
                        Err(e) => {
                            self.error =
                                Some(format!("Could not launch VS Code (`code` on PATH?): {e}"))
                        }
                    }
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (repo, line_no);
                    self.status = "VS Code launch needs the desktop build (local mode).".to_owned();
                }
            }
            DiffOrigin::GitHub {
                owner_repo, head, ..
            } => {
                let url = format!(
                    "https://github.dev/{owner_repo}/blob/{}/{}#L{line_no}",
                    percent_encode(&head),
                    encode_path(&path)
                );
                ctx.open_url(egui::OpenUrl { url, new_tab: true });
            }
            DiffOrigin::GitLab {
                instance,
                project,
                base,
                head,
            } => {
                // A deleted file only exists on the base side.
                let (git_ref, file_path) = if file.status == FileStatus::Deleted {
                    (base, file.old_path.clone().unwrap_or(path))
                } else {
                    (head, path)
                };
                let url = if self.commit_view.is_some() {
                    gitlab_blob_url(&instance, &project, &git_ref, &file_path, line_no)
                } else {
                    gitlab_web_ide_url(&instance, &project, &git_ref, &file_path)
                };
                ctx.open_url(egui::OpenUrl { url, new_tab: true });
            }
            DiffOrigin::Azure {
                org,
                project,
                repo,
                base,
                head,
            } => {
                let (git_ref, file_path) = if file.status == FileStatus::Deleted {
                    (base, file.old_path.clone().unwrap_or(path))
                } else {
                    (head, path)
                };
                let url = azure_vscode_url(
                    &org,
                    &project,
                    &repo,
                    &git_ref,
                    self.commit_view.is_some(),
                    &file_path,
                );
                ctx.open_url(egui::OpenUrl { url, new_tab: true });
            }
            DiffOrigin::Sample | DiffOrigin::Patch => {
                self.status =
                    "Open in VS Code needs a Local, GitHub, GitLab or Azure DevOps comparison."
                        .to_owned();
            }
        }
    }

    /// Non-virtualized body: images, Markdown preview, whole file, or
    /// plain hunks (used when a special view is active). Returns the
    /// text-selection events its cells reported; the caller applies
    /// them against the full diff.
    fn file_body_ui(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        file: &FileDiff,
        palette: &Palette,
    ) -> Vec<SelEvent> {
        let mut events = Vec::new();
        if self.collapsed_files.contains(&idx) {
            return events;
        }
        let viewed = self.viewed.get(idx).copied().unwrap_or(false);
        // Viewed files collapse, except the shown / navigated-to file
        // (same rule as the virtualized list, so search jumps land).
        if viewed && self.selected != Some(idx) && self.nav_current.map(|n| n.0) != Some(idx) {
            return events;
        }
        if file.is_image() {
            self.image_ui(ui, idx, file, palette);
            return events;
        }
        if self.whole_file.contains(&idx) {
            match self.whole_file_content.get(&idx) {
                Some(Ok(content)) => {
                    let lang = Language::from_path(file.display_path());
                    let lines: Vec<&str> = content.lines().collect();
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .max_height(ui.available_height())
                        .show_rows(ui, 18.0, lines.len(), |ui, range| {
                            for i in range {
                                let cell = CellId {
                                    file: idx,
                                    hunk: WHOLE_HUNK,
                                    row: i,
                                    panel: SelPanel::Whole,
                                };
                                let width = ui.available_width();
                                let event = self.code_cell(
                                    ui,
                                    cell,
                                    format!("{:>5}", i + 1),
                                    palette.panel_bg,
                                    palette.bg,
                                    lines[i],
                                    lang,
                                    palette,
                                    &[],
                                    false,
                                    width,
                                    false,
                                );
                                events.extend(event);
                            }
                        });
                }
                Some(Err(e)) => {
                    ui.horizontal_wrapped(|ui| {
                        icon_label_colored(ui, Icon::Warning, palette.error_fg);
                        ui.colored_label(palette.error_fg, e)
                            .on_hover_text(e.clone());
                    });
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading whole file\u{2026}")
                            .on_hover_text("Fetching the whole file contents");
                    });
                }
            }
            return events;
        }
        if file.is_markdown() && self.md_preview.contains(&idx) {
            if file.status == FileStatus::Deleted {
                ui.horizontal(|ui| {
                    icon_label_colored(ui, Icon::File, palette.error_fg);
                    ui.colored_label(palette.muted, "File deleted")
                        .on_hover_text(format!("Deleted: {}", file.display_path()));
                });
                return events;
            }
            let content = match self.md_content_cache.get(&idx) {
                Some(content) => content.clone(),
                None => {
                    let content = self
                        .original_file(idx)
                        .unwrap_or(file)
                        .head_content_from_hunks();
                    self.md_content_cache.insert(idx, content.clone());
                    content
                }
            };
            egui::Frame::new()
                .fill(palette.bg)
                .stroke(Stroke::new(1.0, palette.border))
                .inner_margin(12)
                .show(ui, |ui| {
                    render_markdown(ui, &content, palette);
                });
            return events;
        }
        if file.binary {
            ui.horizontal(|ui| {
                icon_label(ui, palette, Icon::Info);
                ui.colored_label(palette.muted, "Binary file changed")
                    .on_hover_text(format!("Binary file: {}", file.display_path()));
            });
            return events;
        }
        if file.hunks.is_empty() {
            let msg = if self.ignore_whitespace {
                "No textual changes (whitespace only)"
            } else {
                "No textual changes (mode/rename only)"
            };
            ui.horizontal(|ui| {
                icon_label(ui, palette, Icon::Info);
                ui.colored_label(palette.muted, msg)
                    .on_hover_text(format!("{}: {msg}", file.display_path()));
            });
            return events;
        }
        // Plain hunks, same row rendering as the virtualized list.
        for (hi, hunk) in file.hunks.iter().enumerate() {
            let header = egui::Frame::new()
                .fill(palette.hunk_bg)
                .inner_margin(Margin::symmetric(6, 1))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(hunk.header())
                            .font(FontId::monospace(12.0))
                            .color(palette.hunk_fg),
                    );
                })
                .response;
            if ui
                .interact(
                    header.rect,
                    egui::Id::unique(("hunk_header", idx, hi)),
                    Sense::click(),
                )
                .clicked()
            {
                events.push(SelEvent::Clear);
            }
            let pairs = pair_hunk_indices(hunk);
            match self.view_mode {
                ViewMode::Unified => {
                    let mut counterpart: Vec<Option<usize>> = vec![None; hunk.lines.len()];
                    for &(l, r) in &pairs {
                        if let (Some(l), Some(r)) = (l, r) {
                            if l != r {
                                counterpart[l] = Some(r);
                                counterpart[r] = Some(l);
                            }
                        }
                    }
                    for li in 0..hunk.lines.len() {
                        let line = &hunk.lines[li];
                        let ranges = match counterpart[li] {
                            Some(other) if hunk.lines[other].kind != line.kind => {
                                if line.kind == LineKind::Removed {
                                    word_diff_ranges(&line.text, &hunk.lines[other].text).0
                                } else {
                                    word_diff_ranges(&hunk.lines[other].text, &line.text).1
                                }
                            }
                            _ => Vec::new(),
                        };
                        let cell = CellId {
                            file: idx,
                            hunk: hi,
                            row: li,
                            panel: SelPanel::Unified,
                        };
                        let width = ui.available_width();
                        let event = self.diff_line_row(
                            ui,
                            cell,
                            file.display_path(),
                            line,
                            &ranges,
                            palette,
                            width,
                        );
                        events.extend(event);
                    }
                }
                ViewMode::Split => {
                    for (row, &(l, r)) in pairs.iter().enumerate() {
                        let left = l.map(|i| &hunk.lines[i]);
                        let right = r.map(|i| &hunk.lines[i]);
                        let (lr, rr) = match (left, right) {
                            (Some(a), Some(b)) if a.kind != b.kind => {
                                word_diff_ranges(&a.text, &b.text)
                            }
                            _ => (Vec::new(), Vec::new()),
                        };
                        let total = ui.available_width();
                        let (left_w, right_w) = split_widths(total, self.split_ratio);
                        let base_cell = CellId {
                            file: idx,
                            hunk: hi,
                            row,
                            panel: SelPanel::Base,
                        };
                        let head_cell = CellId {
                            panel: SelPanel::Head,
                            ..base_cell
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let left_event = match left {
                                Some(line) => self.split_cell(
                                    ui,
                                    base_cell,
                                    file.display_path(),
                                    line,
                                    &lr,
                                    palette,
                                    left_w,
                                ),
                                None => self.empty_cell(ui, palette, left_w, base_cell),
                            };
                            let right_event = match right {
                                Some(line) => self.split_cell(
                                    ui,
                                    head_cell,
                                    file.display_path(),
                                    line,
                                    &rr,
                                    palette,
                                    right_w,
                                ),
                                None => self.empty_cell(ui, palette, right_w, head_cell),
                            };
                            events.extend(left_event);
                            events.extend(right_event);
                        });
                    }
                }
            }
        }
        events
    }

    fn image_ui(&mut self, ui: &mut egui::Ui, idx: usize, file: &FileDiff, palette: &Palette) {
        // Ensure textures exist.
        {
            let entry = self.images.entry(idx).or_default();
            if entry.base_tex.is_none() {
                if let Some(img) = &entry.base {
                    entry.base_tex = Some(ui.ctx().load_texture(
                        format!("img-{idx}-base"),
                        egui::ColorImage::from_rgba_unmultiplied(
                            [img.width as usize, img.height as usize],
                            &img.rgba,
                        ),
                        TextureOptions::LINEAR,
                    ));
                }
            }
            if entry.head_tex.is_none() {
                if let Some(img) = &entry.head {
                    entry.head_tex = Some(ui.ctx().load_texture(
                        format!("img-{idx}-head"),
                        egui::ColorImage::from_rgba_unmultiplied(
                            [img.width as usize, img.height as usize],
                            &img.rgba,
                        ),
                        TextureOptions::LINEAR,
                    ));
                }
            }
        }
        let (base_tex, head_tex, base_size, head_size, error, loading) = {
            let entry = self.images.get(&idx).unwrap();
            (
                entry.base_tex.clone(),
                entry.head_tex.clone(),
                entry
                    .base
                    .as_ref()
                    .map(|i| Vec2::new(i.width as f32, i.height as f32)),
                entry
                    .head
                    .as_ref()
                    .map(|i| Vec2::new(i.width as f32, i.height as f32)),
                entry.error.clone(),
                entry.loading,
            )
        };
        let both_sides = base_tex.is_some() && head_tex.is_some();
        ui.horizontal_wrapped(|ui| {
            for (mode, label, tip, icon) in [
                (
                    ImageViewMode::SideBySide,
                    "Side-by-side",
                    "Show before (base) and after (head) images next to each other",
                    Icon::Split,
                ),
                (
                    ImageViewMode::Slider,
                    "Before/after slider",
                    "Overlay before/after and drag the slider to compare",
                    Icon::Prev,
                ),
                (
                    ImageViewMode::Toggle,
                    "Toggle before/after",
                    "Show one image at a time and flip between before and after",
                    Icon::Preview,
                ),
            ] {
                let enabled = mode == ImageViewMode::SideBySide || both_sides;
                if icon_button_enabled(ui, palette, icon, label, self.image_mode == mode, enabled)
                    .on_hover_text(if enabled {
                        tip
                    } else {
                        "Needs both a before and an after image (this file was added or deleted)"
                    })
                    .clicked()
                {
                    self.image_mode = mode;
                }
            }
            if file.status == FileStatus::Added {
                ui.colored_label(palette.success, "Added image");
            }
            if file.status == FileStatus::Deleted {
                ui.colored_label(palette.error_fg, "Deleted image");
            }
        });
        if loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading image bytes\u{2026}")
                    .on_hover_text("Fetching the before/after image bytes");
            });
        }
        if let Some(error) = error {
            ui.horizontal_wrapped(|ui| {
                icon_label_colored(ui, Icon::Warning, palette.error_fg);
                ui.colored_label(palette.error_fg, &error)
                    .on_hover_text(error.clone());
            });
        }
        if base_tex.is_none() && head_tex.is_none() {
            if !loading {
                ui.horizontal(|ui| {
                    icon_label(ui, palette, Icon::Info);
                    ui.colored_label(palette.muted, "Binary image changed")
                        .on_hover_text(
                            "Image bytes are not available from this source (e.g. a dropped patch)",
                        );
                });
            }
            return;
        }
        let (left_w, right_w) = split_widths(ui.available_width(), self.split_ratio);
        let max_w_left = (left_w - 12.0).max(80.0);
        let max_w_right = (right_w - 12.0).max(80.0);
        match self.image_mode {
            ImageViewMode::SideBySide => {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.strong("Before (base)");
                        match (&base_tex, base_size) {
                            (Some(tex), Some(size)) => {
                                draw_texture(ui, tex, fit_size(size, max_w_left, 520.0));
                                ui.colored_label(
                                    palette.muted,
                                    format!("{}×{}", size.x as u32, size.y as u32),
                                );
                            }
                            _ => {
                                ui.colored_label(palette.muted, "(no base image)");
                            }
                        }
                    });
                    ui.vertical(|ui| {
                        ui.strong("After (head)");
                        match (&head_tex, head_size) {
                            (Some(tex), Some(size)) => {
                                draw_texture(ui, tex, fit_size(size, max_w_right, 520.0));
                                ui.colored_label(
                                    palette.muted,
                                    format!("{}×{}", size.x as u32, size.y as u32),
                                );
                            }
                            _ => {
                                ui.colored_label(palette.muted, "(no head image)");
                            }
                        }
                    });
                });
            }
            ImageViewMode::Slider => {
                if let (Some(base), Some(head), Some(size)) = (&base_tex, &head_tex, head_size) {
                    ui.horizontal(|ui| {
                        icon_label(ui, palette, Icon::Preview);
                        ui.add(
                            egui::Slider::new(&mut self.image_slider, 0.0..=1.0)
                                .text("Before / After"),
                        )
                        .on_hover_text(
                            "Drag to reveal more of the before (left) or after (right) image",
                        );
                    });
                    let display = fit_size(size, ui.available_width().min(900.0), 560.0);
                    let (rect, _) = ui.allocate_exact_size(display, Sense::hover());
                    let painter = ui.painter_at(rect);
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                    painter.image(head.id(), rect, uv, Color32::WHITE);
                    let split_x = rect.min.x + rect.width() * self.image_slider;
                    let clip = Rect::from_min_max(rect.min, Pos2::new(split_x, rect.max.y));
                    painter
                        .with_clip_rect(clip)
                        .image(base.id(), rect, uv, Color32::WHITE);
                    painter.line_segment(
                        [
                            Pos2::new(split_x, rect.min.y),
                            Pos2::new(split_x, rect.max.y),
                        ],
                        Stroke::new(2.0, palette.accent),
                    );
                } else {
                    self.image_mode = ImageViewMode::SideBySide;
                }
            }
            ImageViewMode::Toggle => {
                if icon_button(
                    ui,
                    palette,
                    Icon::Preview,
                    if self.image_show_before {
                        "Show after"
                    } else {
                        "Show before"
                    },
                    false,
                )
                .on_hover_text(if self.image_show_before {
                    "Show the after (head) image"
                } else {
                    "Show the before (base) image"
                })
                .clicked()
                {
                    self.image_show_before = !self.image_show_before;
                }
                let (tex, size, label) = if self.image_show_before {
                    (&base_tex, base_size, "Before (base)")
                } else {
                    (&head_tex, head_size, "After (head)")
                };
                ui.strong(label);
                match (tex, size) {
                    (Some(tex), Some(size)) => {
                        draw_texture(
                            ui,
                            tex,
                            fit_size(size, ui.available_width().min(900.0), 560.0),
                        );
                    }
                    _ => {
                        ui.colored_label(palette.muted, "(image not available on this side)");
                    }
                }
            }
        }
    }
}

impl DiffViewerApp {
    fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_cache.clear();
        self.selected_text.clear();
    }

    /// Drop the selection when what it points at is no longer on
    /// screen: a replaced/regenerated diff, the other view mode, a
    /// file filtered/collapsed/previewed/whole-file toggled away.
    /// O(1) per frame (visible indices are sorted).
    fn validate_selection(&mut self, visible: &[usize]) {
        let Some(sel) = self.selection else {
            return;
        };
        let valid = self.selection_diff_version == self.diff_version
            && [sel.anchor, sel.focus].iter().all(|pos| {
                let file = pos.cell.file;
                file < self.diff.files.len()
                    && visible.binary_search(&file).is_ok()
                    && !self.collapsed_files.contains(&file)
                    && !self.md_preview.contains(&file)
                    && (pos.cell.panel == SelPanel::Whole) == self.whole_file.contains(&file)
                    && match pos.cell.panel {
                        SelPanel::Unified => self.view_mode == ViewMode::Unified,
                        SelPanel::Base | SelPanel::Head => self.view_mode == ViewMode::Split,
                        SelPanel::Whole => true,
                    }
            });
        if !valid {
            self.clear_selection();
        }
    }

    fn apply_selection_event(&mut self, event: SelEvent, diff: &ParsedDiff, ctx: &egui::Context) {
        // Clicking/dragging in the diff takes keyboard focus away
        // from any text field, so Ctrl/Cmd+C and the letter
        // shortcuts act on the diff afterwards.
        if !matches!(event, SelEvent::DragFocus { .. } | SelEvent::DragStop) {
            ctx.memory_mut(|m| {
                if let Some(focused) = m.focused() {
                    m.surrender_focus(focused);
                }
            });
        }
        match event {
            SelEvent::DragStart { pos, shift } => {
                if shift {
                    if let Some(sel) = &mut self.selection {
                        sel.focus = pos;
                        sel.dragging = true;
                    } else {
                        self.selection = Some(Selection {
                            dragging: true,
                            ..Selection::new(pos)
                        });
                    }
                } else {
                    self.selection = Some(Selection {
                        dragging: true,
                        ..Selection::new(pos)
                    });
                    self.selection_cache.clear();
                    self.selected_text.clear();
                }
                self.selection_diff_version = self.diff_version;
            }
            SelEvent::DragFocus { pos } => {
                if let Some(sel) = &mut self.selection {
                    if sel.dragging && sel.focus != pos {
                        sel.focus = pos;
                        // The focus cell may already be drawn this
                        // frame; repaint so the highlight catches up
                        // even if the pointer then stays still.
                        ctx.request_repaint();
                    }
                }
            }
            SelEvent::DragStop => {
                if let Some(sel) = &mut self.selection {
                    sel.dragging = false;
                }
                self.settle_selection(diff);
            }
            SelEvent::Click { pos, shift } => {
                if shift && self.selection.is_some() {
                    if let Some(sel) = &mut self.selection {
                        sel.focus = pos;
                        sel.dragging = false;
                    }
                    self.settle_selection(diff);
                } else {
                    // Collapsed selection: no highlight, but kept as
                    // the anchor for a later shift-click.
                    self.selection = Some(Selection::new(pos));
                    self.selection_diff_version = self.diff_version;
                    self.selection_cache.clear();
                    self.selected_text.clear();
                }
            }
            SelEvent::Word { cell, range } => {
                self.selection = Some(Selection {
                    anchor: CellPos {
                        cell,
                        col: range.start,
                    },
                    focus: CellPos {
                        cell,
                        col: range.end,
                    },
                    dragging: false,
                });
                self.selection_diff_version = self.diff_version;
                self.settle_selection(diff);
            }
            SelEvent::Line { cell, len } => {
                self.selection = Some(Selection {
                    anchor: CellPos { cell, col: 0 },
                    focus: CellPos { cell, col: len },
                    dragging: false,
                });
                self.selection_diff_version = self.diff_version;
                self.settle_selection(diff);
            }
            SelEvent::Clear => self.clear_selection(),
        }
    }

    /// Selection settled (drag released, word/line/shift-click):
    /// cache its copy text for the right-click menu and, for a
    /// single-cell selection, arm occurrence highlighting.
    fn settle_selection(&mut self, diff: &ParsedDiff) {
        match self.selection {
            Some(sel) if !sel.is_empty() => {
                self.selection_cache = self.selection_copy_text(diff);
                self.selected_text =
                    if sel.anchor.cell == sel.focus.cell && self.selection_cache.len() <= 200 {
                        self.selection_cache.clone()
                    } else {
                        String::new()
                    };
            }
            _ => {
                self.selection_cache.clear();
                self.selected_text.clear();
            }
        }
    }

    /// The text the current selection copies. Builds the visual
    /// cell stream for just the files/hunks the selection touches;
    /// called on settle and on Ctrl/Cmd+C, never per frame.
    fn selection_copy_text(&self, diff: &ParsedDiff) -> String {
        let Some(sel) = self.selection else {
            return String::new();
        };
        if sel.is_empty() || diff.files.is_empty() {
            return String::new();
        }
        let (start, end) = sel.normalized();
        let last_file = end.cell.file.min(diff.files.len() - 1);
        let mut entries: Vec<StreamEntry> = Vec::new();
        for idx in start.cell.file..=last_file {
            let file = &diff.files[idx];
            // Files the user cannot see (collapsed, or viewed and
            // de-emphasized in All files) contribute nothing, except
            // the endpoint files the selection was made in.
            let hidden = self.collapsed_files.contains(&idx)
                || (self.viewed.get(idx).copied().unwrap_or(false)
                    && self.selected != Some(idx)
                    && self.nav_current.map(|n| n.0) != Some(idx));
            if hidden && idx != start.cell.file && idx != end.cell.file {
                continue;
            }
            if idx != start.cell.file {
                entries.push(StreamEntry::Header {
                    file: idx,
                    hunk: 0,
                    row: 0,
                    text: std::borrow::Cow::Borrowed(file.display_path()),
                });
            }
            if self.whole_file.contains(&idx) {
                if let Some(Ok(content)) = self.whole_file_content.get(&idx) {
                    let row_lo = if idx == start.cell.file && start.cell.hunk == WHOLE_HUNK {
                        start.cell.row
                    } else {
                        0
                    };
                    let row_hi = if idx == end.cell.file && end.cell.hunk == WHOLE_HUNK {
                        end.cell.row
                    } else {
                        usize::MAX
                    };
                    for (row, line) in content.lines().enumerate() {
                        if row < row_lo {
                            continue;
                        }
                        if row > row_hi {
                            break;
                        }
                        entries.push(StreamEntry::Cell {
                            cell: CellId {
                                file: idx,
                                hunk: WHOLE_HUNK,
                                row,
                                panel: SelPanel::Whole,
                            },
                            text: line,
                            placeholder: false,
                        });
                    }
                }
                continue;
            }
            if self.md_preview.contains(&idx) || file.is_image() {
                continue;
            }
            // A stale whole-file endpoint in a file no longer shown
            // whole contributes no diff cells (validation clears
            // such selections before they can be copied).
            if (idx == start.cell.file && start.cell.hunk == WHOLE_HUNK)
                || (idx == end.cell.file && end.cell.hunk == WHOLE_HUNK)
            {
                continue;
            }
            let hunk_lo = if idx == start.cell.file {
                start.cell.hunk
            } else {
                0
            };
            let hunk_hi = if idx == end.cell.file {
                end.cell.hunk
            } else {
                usize::MAX
            };
            for (hi, hunk) in file.hunks.iter().enumerate() {
                if hi < hunk_lo || hi > hunk_hi {
                    continue;
                }
                if !(idx == start.cell.file && hi == start.cell.hunk) {
                    entries.push(StreamEntry::Header {
                        file: idx,
                        hunk: hi,
                        row: 0,
                        text: std::borrow::Cow::Owned(hunk.header()),
                    });
                }
                let row_lo = if idx == start.cell.file && hi == start.cell.hunk {
                    start.cell.row
                } else {
                    0
                };
                let row_hi = if idx == end.cell.file && hi == end.cell.hunk {
                    end.cell.row
                } else {
                    usize::MAX
                };
                match self.view_mode {
                    ViewMode::Unified => {
                        for (row, line) in hunk.lines.iter().enumerate() {
                            if row < row_lo {
                                continue;
                            }
                            if row > row_hi {
                                break;
                            }
                            entries.push(StreamEntry::Cell {
                                cell: CellId {
                                    file: idx,
                                    hunk: hi,
                                    row,
                                    panel: SelPanel::Unified,
                                },
                                text: &line.text,
                                placeholder: false,
                            });
                        }
                    }
                    ViewMode::Split => {
                        for (row, (left, right)) in pair_hunk_indices(hunk).into_iter().enumerate()
                        {
                            if row < row_lo {
                                continue;
                            }
                            if row > row_hi {
                                break;
                            }
                            for (panel, line_idx) in
                                [(SelPanel::Base, left), (SelPanel::Head, right)]
                            {
                                entries.push(StreamEntry::Cell {
                                    cell: CellId {
                                        file: idx,
                                        hunk: hi,
                                        row,
                                        panel,
                                    },
                                    text: line_idx
                                        .map(|i| hunk.lines[i].text.as_str())
                                        .unwrap_or(""),
                                    placeholder: line_idx.is_none(),
                                });
                            }
                        }
                    }
                }
            }
        }
        extract_selection_text(&entries, &sel)
    }
}

impl DiffViewerApp {
    /// A syntax-highlighted code cell with custom drag selection.
    /// `word_ranges` get a stronger background; search matches and
    /// occurrences of the current text selection are highlighted on
    /// top, and the selection itself above all.
    fn code_cell(
        &self,
        ui: &mut egui::Ui,
        cell: CellId,
        gutter: String,
        gutter_bg: Color32,
        bg: Color32,
        text: &str,
        lang: Language,
        palette: &Palette,
        word_ranges: &[std::ops::Range<usize>],
        added: bool,
        width: f32,
        clip: bool,
    ) -> Option<SelEvent> {
        let colors = SyntaxColors::for_dark(palette.dark);
        // GitHub-style stronger word highlight, green for additions
        // and red for deletions.
        let word_bg = if added {
            palette.added_word_bg
        } else {
            palette.removed_word_bg
        };
        let search_bg = if palette.dark {
            Color32::from_rgb(140, 110, 20)
        } else {
            Color32::from_rgb(255, 235, 150)
        };
        let occurrence_bg = if palette.dark {
            Color32::from_rgba_unmultiplied(80, 120, 200, 90)
        } else {
            Color32::from_rgba_unmultiplied(120, 170, 255, 90)
        };
        // This cell's share of the drag selection, if any (O(1)).
        let cell_selection = self
            .selection
            .and_then(|sel| sel.cell_range(cell, text.len(), false));

        // Highlight ranges in priority order (first match wins):
        // selection above search above occurrences above word-diff.
        let mut highlights: Vec<(std::ops::Range<usize>, Color32)> = Vec::new();
        if let Some(sel) = &cell_selection {
            if !sel.range.is_empty() {
                highlights.push((sel.range.clone(), palette.selection_bg));
            }
        }
        // Search highlighting in both scopes: All files highlights
        // matches in every shown file, single-file in the shown file
        // (the only one rendered).
        for range in find_ranges(text, self.search_query.trim()) {
            highlights.push((range, search_bg));
        }
        let selected = self.selected_text.trim();
        if selected.len() >= 2 && !selected.contains('\n') {
            for range in find_ranges(text, selected) {
                highlights.push((range, occurrence_bg));
            }
        }
        for range in word_ranges {
            highlights.push((range.clone(), word_bg));
        }

        let tokens = tokenize(text, lang);
        // Segment boundaries from tokens + highlights.
        let mut points: Vec<usize> = vec![0, text.len()];
        for t in &tokens {
            points.push(t.range.start);
            points.push(t.range.end);
        }
        for (r, _) in &highlights {
            points.push(r.start.min(text.len()));
            points.push(r.end.min(text.len()));
        }
        points.sort_unstable();
        points.dedup();

        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        if text.is_empty() {
            job.append(
                " ",
                0.0,
                egui::TextFormat {
                    font_id: FontId::monospace(13.0),
                    color: palette.text,
                    ..Default::default()
                },
            );
        }
        for window in points.windows(2) {
            let (start, end) = (window[0], window[1]);
            if start >= end || end > text.len() {
                continue;
            }
            if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                continue;
            }
            let kind = tokens
                .iter()
                .find(|t| t.range.start <= start && start < t.range.end)
                .map(|t| t.kind)
                .unwrap_or(crate::syntax::TokenKind::Plain);
            let background = highlights
                .iter()
                .find(|(r, _)| r.start <= start && start < r.end)
                .map(|(_, c)| *c)
                .unwrap_or(Color32::TRANSPARENT);
            job.append(
                &text[start..end],
                0.0,
                egui::TextFormat {
                    font_id: FontId::monospace(13.0),
                    color: colors.color(kind, palette.text),
                    background,
                    ..Default::default()
                },
            );
        }
        // Lay the line out ourselves (instead of a selectable
        // Label) so pointer x maps to an exact column through the
        // galley, tabs and wide glyphs included. The galley cache
        // makes this the same cost the Label paid.
        let galley = ui.painter().layout_job(job);
        let gutter_galley =
            ui.painter()
                .layout_no_wrap(gutter, FontId::monospace(12.0), palette.gutter_fg);
        let gutter_w = gutter_galley.size().x + 8.0;
        let text_w = if text.is_empty() {
            0.0
        } else {
            galley.size().x
        };
        // Side-by-side cells clip at the panel edge; unified and
        // whole-file cells grow past the hint so long lines stay
        // reachable by horizontal scrolling.
        let cell_w = if clip {
            width
        } else {
            width.max(gutter_w + 12.0 + text_w)
        };
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(cell_w, 18.0), Sense::click_and_drag());
        let response = response.on_hover_cursor(egui::CursorIcon::Text);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
        let text_origin = Pos2::new(
            rect.min.x + gutter_w + 6.0,
            rect.center().y - galley.size().y / 2.0,
        );

        let painter = if clip {
            ui.painter_at(rect)
        } else {
            ui.painter().clone()
        };
        painter.rect_filled(rect, 0.0, bg);
        painter.rect_filled(
            Rect::from_min_max(rect.min, Pos2::new(rect.min.x + gutter_w, rect.max.y)),
            0.0,
            gutter_bg,
        );
        if let Some(sel) = &cell_selection {
            // Selection block behind the text: the selected slice,
            // extended to the cell edges where the selection
            // continues into neighbouring cells. An empty selected
            // line still gets a visible block.
            let char_at = |byte: usize| text[..byte.min(text.len())].chars().count();
            let x_start = if sel.extends_before {
                rect.min.x
            } else {
                text_origin.x
                    + galley
                        .pos_from_cursor(egui::text::CCursor::new(char_at(sel.range.start)))
                        .min
                        .x
            };
            let mut x_end = if sel.extends_after {
                rect.max.x
            } else {
                text_origin.x
                    + galley
                        .pos_from_cursor(egui::text::CCursor::new(char_at(sel.range.end)))
                        .min
                        .x
            };
            if x_end - x_start < 3.0 {
                x_end = x_start + 3.0;
            }
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x_start, rect.min.y),
                    Pos2::new(x_end.min(rect.max.x), rect.max.y),
                ),
                0.0,
                palette.selection_bg,
            );
        }
        painter.galley(
            Pos2::new(
                rect.min.x + 4.0,
                rect.center().y - gutter_galley.size().y / 2.0,
            ),
            gutter_galley,
            palette.gutter_fg,
        );
        if !text.is_empty() {
            painter.galley(text_origin, galley.clone(), palette.text);
        }

        // Pointer x -> byte column, through the galley so it stays
        // exact for tabs and wide glyphs. The gutter maps to
        // column 0 and past-the-end to the line length.
        let col_at = |pos: Pos2| -> usize {
            if pos.x <= text_origin.x || text.is_empty() {
                return 0;
            }
            let cursor =
                galley.cursor_from_pos(Vec2::new(pos.x - text_origin.x, galley.size().y / 2.0));
            text.char_indices()
                .nth(cursor.index.0)
                .map(|(i, _)| i)
                .unwrap_or(text.len())
        };
        let event = self.cell_selection_event(ui, &response, rect, cell, text, &col_at);
        self.cell_context_menu(&response, palette, text, false);
        event
    }

    /// The empty side of a side-by-side row: no line, but still a
    /// selectable cell so a drag can cross it (and a single-panel
    /// copy keeps it as a blank line).
    fn empty_cell(
        &self,
        ui: &mut egui::Ui,
        palette: &Palette,
        width: f32,
        cell: CellId,
    ) -> Option<SelEvent> {
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::click_and_drag());
        let response = response.on_hover_cursor(egui::CursorIcon::Text);
        ui.painter_at(rect).rect_filled(rect, 0.0, palette.panel_bg);
        if self
            .selection
            .and_then(|sel| sel.cell_range(cell, 0, true))
            .is_some()
        {
            ui.painter_at(rect)
                .rect_filled(rect, 0.0, palette.selection_bg);
        }
        let event = self.cell_selection_event(ui, &response, rect, cell, "", &|_| 0);
        self.cell_context_menu(&response, palette, "", true);
        event
    }

    /// Translate a cell's pointer interaction into a selection
    /// event. Drag focus is reported by whichever visible cell is
    /// under the pointer, which is what lets a drag cross rows,
    /// files and the side-by-side divider even though egui captures
    /// the drag on the starting cell.
    fn cell_selection_event(
        &self,
        ui: &egui::Ui,
        response: &egui::Response,
        rect: Rect,
        cell: CellId,
        text: &str,
        col_at: &dyn Fn(Pos2) -> usize,
    ) -> Option<SelEvent> {
        let pos_at = |pointer: Pos2| CellPos {
            cell,
            col: col_at(pointer),
        };
        let pointer = response
            .interact_pointer_pos()
            .or_else(|| ui.input(|i| i.pointer.latest_pos()))
            .unwrap_or(rect.center());
        let shift = ui.input(|i| i.modifiers.shift);
        if response.triple_clicked() {
            return Some(SelEvent::Line {
                cell,
                len: text.len(),
            });
        }
        if response.double_clicked() {
            return Some(SelEvent::Word {
                cell,
                range: word_range(text, col_at(pointer)),
            });
        }
        if response.clicked() {
            return Some(SelEvent::Click {
                pos: pos_at(pointer),
                shift,
            });
        }
        if response.drag_started() {
            // Anchor where the press began, not where the drag
            // threshold was crossed.
            let origin = ui
                .input(|i| i.pointer.press_origin())
                .filter(|p| rect.contains(*p))
                .unwrap_or(pointer);
            return Some(SelEvent::DragStart {
                pos: pos_at(origin),
                shift,
            });
        }
        if response.drag_stopped() {
            return Some(SelEvent::DragStop);
        }
        if self.selection.is_some_and(|sel| sel.dragging) {
            let (down, latest) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos()));
            if down {
                if let Some(latest) = latest {
                    if rect.contains(latest) {
                        return Some(SelEvent::DragFocus {
                            pos: pos_at(latest),
                        });
                    }
                }
            }
        }
        None
    }

    /// Right-click menu for a diff cell: Copy selection (the
    /// settled drag/word/line selection) and Copy line (this cell's
    /// whole line). Both icon + tooltip, GitHub style.
    fn cell_context_menu(
        &self,
        response: &egui::Response,
        palette: &Palette,
        text: &str,
        placeholder: bool,
    ) {
        // Borrowed, not cloned: the menu closure only runs while
        // the menu is open, so visible rows pay nothing for it
        // (the cache can hold a whole 50k-line selection).
        let selection_text = &self.selection_cache;
        let line_text = text;
        let palette = *palette;
        response.context_menu(|ui| {
            let has_selection = !selection_text.is_empty();
            let copy_selection = icon_button_enabled(
                ui,
                &palette,
                Icon::Copy,
                "Copy selection",
                false,
                has_selection,
            )
            .on_hover_text(if has_selection {
                "Copy the selected text to the clipboard (Ctrl/Cmd+C)"
            } else {
                "Drag, double-click a word, or triple-click a line to select text first"
            });
            if copy_selection.clicked() {
                ui.ctx().copy_text(selection_text.clone());
                ui.close();
            }
            let copy_line =
                icon_button_enabled(ui, &palette, Icon::Copy, "Copy line", false, !placeholder)
                    .on_hover_text(if placeholder {
                        "No line on this side of the diff"
                    } else {
                        "Copy this whole line to the clipboard"
                    });
            if copy_line.clicked() {
                ui.ctx().copy_text(line_text.to_owned());
                ui.close();
            }
        });
    }

    fn diff_line_row(
        &self,
        ui: &mut egui::Ui,
        cell: CellId,
        path: &str,
        line: &DiffLine,
        word_ranges: &[std::ops::Range<usize>],
        palette: &Palette,
        width: f32,
    ) -> Option<SelEvent> {
        let (bg, gutter_bg, sign) = match line.kind {
            LineKind::Added => (palette.added_bg, palette.added_gutter, "+"),
            LineKind::Removed => (palette.removed_bg, palette.removed_gutter, "-"),
            LineKind::Context => (palette.bg, palette.panel_bg, " "),
        };
        let gutter = format!(
            "{:>5} {:>5} {}",
            line.old_no.map(|n| n.to_string()).unwrap_or_default(),
            line.new_no.map(|n| n.to_string()).unwrap_or_default(),
            sign
        );
        self.code_cell(
            ui,
            cell,
            gutter,
            gutter_bg,
            bg,
            &line.text,
            Language::from_path(path),
            palette,
            word_ranges,
            line.kind == LineKind::Added,
            width,
            false,
        )
    }

    fn split_cell(
        &self,
        ui: &mut egui::Ui,
        cell: CellId,
        path: &str,
        line: &DiffLine,
        word_ranges: &[std::ops::Range<usize>],
        palette: &Palette,
        width: f32,
    ) -> Option<SelEvent> {
        let (bg, gutter_bg, sign) = match line.kind {
            LineKind::Added => (palette.added_bg, palette.added_gutter, "+"),
            LineKind::Removed => (palette.removed_bg, palette.removed_gutter, "-"),
            LineKind::Context => (palette.bg, palette.panel_bg, " "),
        };
        let gutter = format!(
            "{:>5} {}",
            line.old_no
                .or(line.new_no)
                .map(|n| n.to_string())
                .unwrap_or_default(),
            sign
        );
        // Long lines clip inside their own panel instead of
        // spilling across the divider into the other branch.
        self.code_cell(
            ui,
            cell,
            gutter,
            gutter_bg,
            bg,
            &line.text,
            Language::from_path(path),
            palette,
            word_ranges,
            line.kind == LineKind::Added,
            width,
            true,
        )
    }

    fn handle_dropped_bytes(&mut self, name: &str, bytes: Vec<u8>) {
        let lower = name.to_ascii_lowercase();
        if [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
            .iter()
            .any(|ext| lower.ends_with(ext))
        {
            match decode_image(&bytes) {
                Ok(img) => {
                    // Show it as a one-file "added image" diff.
                    let text = format!(
                        "diff --git a/{name} b/{name}\nnew file mode 100644\nBinary files /dev/null and b/{name} differ\n"
                    );
                    self.commits.clear();
                    self.set_diff(
                        text,
                        format!("Dropped image: {name}"),
                        DiffOrigin::Patch,
                        Some(String::new()),
                    );
                    if let Some(file) = self.diff.files.first_mut() {
                        file.status = FileStatus::Added;
                        file.old_path = None;
                    }
                    self.images.insert(
                        0,
                        FileImages {
                            head: Some(img),
                            ..Default::default()
                        },
                    );
                    self.selected = Some(0);
                }
                Err(e) => self.error = Some(e),
            }
            return;
        }
        match String::from_utf8(bytes) {
            Ok(text) => {
                let parsed = parse_unified_diff(&text);
                if parsed.files.is_empty() {
                    self.error = Some(format!(
                        "Dropped file {name} does not look like a unified diff."
                    ));
                } else {
                    self.commits.clear();
                    self.set_diff(
                        text,
                        format!("Dropped: {name}"),
                        DiffOrigin::Patch,
                        Some(String::new()),
                    );
                }
            }
            Err(_) => {
                self.error = Some(format!(
                    "Dropped file {name} is not UTF-8 text or a supported image."
                ));
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let path = file.path().to_path_buf();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            #[cfg(not(target_arch = "wasm32"))]
            {
                if path.is_dir() {
                    self.repo_path = path.display().to_string();
                    self.mode = SourceMode::Local;
                    self.status = format!(
                        "Local repo set to {}. Pick base/head and Compare.",
                        path.display()
                    );
                    continue;
                }
                match file.bytes() {
                    Ok(bytes) => self.handle_dropped_bytes(&name, bytes),
                    Err(e) => self.error = Some(format!("Could not read {name}: {e}")),
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let result = file.bytes_async().await;
                    let _ = tx.send(FetchMsg::DroppedFile { name, result });
                    ctx.request_repaint();
                });
            }
        }
    }

    /// Persist layout + Settings preferences + sidebar grouping +
    /// last provider inputs. Tokens are session-only and never part
    /// of this state (`RememberedInputs` has no token fields).
    fn persist_layout(&mut self) {
        let inputs = self.remembered_inputs();
        save_layout_state(&LayoutState {
            split_ratio: self.split_ratio,
            sidebar_width: self.sidebar_width,
            sidebar_collapsed: self.sidebar_collapsed,
            theme: self.theme,
            view_mode: self.view_mode,
            ignore_whitespace: self.ignore_whitespace,
            context_lines: self.context_lines,
            hide_viewed: self.hide_viewed,
            sidebar_grouping: self.sidebar_grouping,
            shortcuts: self.shortcuts,
            inputs: inputs.clone(),
        });
        self.last_persisted_inputs = inputs;
        self.inputs_dirty_since = None;
    }

    /// Remember typed-but-not-compared provider inputs without
    /// writing the state file on every keystroke: persist once the
    /// user leaves the text fields, or after a short pause while
    /// still typing. Called once per frame; the snapshot compare is
    /// a handful of short strings.
    fn persist_inputs_if_dirty(&mut self, ctx: &egui::Context) {
        if self.remembered_inputs() == self.last_persisted_inputs {
            self.inputs_dirty_since = None;
            return;
        }
        let now = ctx.input(|i| i.time);
        let since = *self.inputs_dirty_since.get_or_insert(now);
        if !is_text_input_focused(ctx) || now - since >= 1.0 {
            self.persist_layout();
        } else {
            // Wake up to flush even if no further input arrives.
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    fn persist_viewed(&mut self) {
        self.viewed_version = self.viewed_version.wrapping_add(1);
        let viewed_paths: Vec<String> = self
            .diff
            .files
            .iter()
            .enumerate()
            .filter(|(i, _)| self.viewed.get(*i).copied().unwrap_or(false))
            .map(|(_, f)| f.display_path().to_owned())
            .chain(self.viewed_omitted.iter().cloned())
            .collect();
        save_viewed_state(&self.title, &viewed_paths);
    }

    fn restore_viewed(&mut self) {
        let viewed_paths = load_viewed_state(&self.title);
        if viewed_paths.is_empty() {
            return;
        }
        for (i, file) in self.diff.files.iter().enumerate() {
            if viewed_paths.iter().any(|p| p == file.display_path()) {
                if let Some(v) = self.viewed.get_mut(i) {
                    *v = true;
                }
            }
        }
        // Viewed files the current settings omit (whitespace-only)
        // stay viewed for when they reappear.
        for path in viewed_paths {
            if !self.diff.files.iter().any(|f| f.display_path() == path) {
                self.viewed_omitted.insert(path);
            }
        }
    }
}

impl eframe::App for DiffViewerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.last_ctx = Some(ctx.clone());
        // Resolve the theme choice (System follows the platform)
        // before anything is drawn this frame.
        let system_dark = ctx.system_theme().map(|theme| theme == egui::Theme::Dark);
        self.dark = self.theme.resolve_dark(system_dark);
        ctx.set_theme(match self.theme {
            ThemePref::Dark => egui::ThemePreference::Dark,
            ThemePref::Light => egui::ThemePreference::Light,
            ThemePref::System => egui::ThemePreference::System,
        });
        self.palette().apply(&ctx);
        self.poll_messages(&ctx);
        self.handle_dropped_files(&ctx);
        self.handle_launch_config(&ctx);
        self.ensure_contents(&ctx);

        // Keyboard shortcuts (when not typing in a text field). A
        // focused button is not typing, so the letter shortcuts
        // keep working after clicking a control. Every binding
        // below is the user's (Settings > Shortcuts); only copy
        // and Esc are fixed.
        let typing = is_text_input_focused(&ctx);
        // A recording shortcut chip eats the next key press first.
        self.handle_shortcut_recording(&ctx);
        let recording = self.shortcut_recording.is_some();
        // Open Settings toggles even while typing / already open,
        // unless it was rebound to a plain key (then typing wins).
        let open_settings = self.shortcuts.get(ShortcutAction::OpenSettings);
        if !recording
            && open_settings.pressed(&ctx)
            && (!typing || open_settings.command || open_settings.alt)
        {
            if self.settings_open {
                self.close_settings();
            } else {
                self.settings_open = true;
            }
        }
        // Search works in both scopes, so Find always focuses it
        // (but not from behind the Settings modal, and a plain-key
        // binding does not steal typing).
        let find = self.shortcuts.get(ShortcutAction::Find);
        if !recording
            && !self.settings_open
            && find.pressed(&ctx)
            && (!typing || find.command || find.alt)
        {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("diff_search_box")));
        }
        // Compare from anywhere (but not from behind the Settings
        // modal, and a plain-key binding does not steal typing).
        let compare = self.shortcuts.get(ShortcutAction::Compare);
        if !recording
            && !self.settings_open
            && compare.pressed(&ctx)
            && (!typing || compare.command || compare.alt)
        {
            self.branch_popup = None;
            self.run_current_compare(&ctx);
        }
        // Ctrl/Cmd+C copies the drag selection (fixed). A focused
        // text field keeps its own copy behavior; the browser's
        // copy event and the key press are both accepted (same
        // text).
        if !typing && !self.settings_open && self.tab == MainTab::Diff {
            let copy_pressed = ctx.input(|i| {
                i.events.iter().any(|e| matches!(e, egui::Event::Copy))
                    || ((i.modifiers.command || i.modifiers.ctrl)
                        && !i.modifiers.alt
                        && !i.modifiers.shift
                        && i.key_pressed(egui::Key::C))
            });
            if copy_pressed
                && self.selection_diff_version == self.diff_version
                && self.selection.is_some_and(|sel| !sel.is_empty())
            {
                let text = self.selection_copy_text(&self.diff);
                if !text.is_empty() {
                    ctx.copy_text(text);
                }
            }
            if self.branch_popup.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.clear_selection();
            }
        }
        if !typing && !self.settings_open && self.branch_popup.is_none() {
            // Next/Previous: the changeable binding, plus the
            // fixed plain arrow key.
            if self.shortcuts.get(ShortcutAction::Next).pressed(&ctx)
                || KeyBinding::new(egui::Key::ArrowDown).pressed(&ctx)
            {
                self.step_diff(1);
            }
            if self.shortcuts.get(ShortcutAction::Prev).pressed(&ctx)
                || KeyBinding::new(egui::Key::ArrowUp).pressed(&ctx)
            {
                self.step_diff(-1);
            }
            if self.shortcuts.get(ShortcutAction::Unified).pressed(&ctx) {
                self.view_mode = ViewMode::Unified;
                self.persist_layout();
            }
            if self.shortcuts.get(ShortcutAction::Split).pressed(&ctx) {
                self.view_mode = ViewMode::Split;
                self.persist_layout();
            }
            if self
                .shortcuts
                .get(ShortcutAction::ToggleTheme)
                .pressed(&ctx)
            {
                self.theme = self.theme.toggled(system_dark);
                self.dark = self.theme.resolve_dark(system_dark);
                self.persist_layout();
            }
        }

        let palette = self.palette();
        // One integrated layout system (GitHub-like): the toolbar is
        // the subtle panel_bg band with a 1px border separator under
        // it; the Files sidebar and the central diff share the same
        // canvas background (palette.bg) and the same 12x8 inner
        // margin, joined by the sidebar's 1px right separator (also
        // its resize handle, accent on hover/drag). No floating
        // cards, no mismatched gaps: the sidebar header strip and
        // the central Prev/Next strip align on the same baseline.
        egui::Panel::top("toolbar")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(palette.panel_bg)
                    .inner_margin(Margin::symmetric(12, 10)),
            )
            .show(ui, |ui| {
                self.toolbar_ui(ui);
            });
        if self.sidebar_collapsed {
            // Slim strip on the same canvas as the diff, with the
            // same right separator: diff gets the full width, one
            // button to expand, centered on the header-strip
            // baseline (14px top margin + 28px button = center of
            // the 8 + 40px header strips).
            egui::Panel::left("files_collapsed")
                .exact_size(44.0)
                .resizable(false)
                .show_separator_line(true)
                .frame(
                    egui::Frame::new()
                        .fill(palette.bg)
                        .inner_margin(Margin {
                            left: 6,
                            right: 6,
                            top: 14,
                            bottom: 8,
                        }),
                )
                .show(ui, |ui| {
                    if icon_only_button(ui, &palette, Icon::PanelLeftOpen, false)
                        .on_hover_text("Expand the file list")
                        .clicked()
                    {
                        self.sidebar_collapsed = false;
                        self.persist_layout();
                    }
                    ui.add_space(8.0);
                    icon_label(ui, &palette, Icon::Files);
                    // Viewed progress in the collapsed strip only;
                    // expanded, it is the sidebar progress bar.
                    let total = self.diff.files.len();
                    if total > 0 {
                        let viewed = self.viewed.iter().filter(|v| **v).count();
                        ui.add_space(4.0);
                        icon_label(ui, &palette, Icon::Preview);
                        ui.colored_label(palette.muted, format!("{viewed}/{total}"))
                            .on_hover_text(format!(
                                "{viewed} of {total} files viewed \u{2014} expand the file                                  list for the progress bar"
                            ));
                    }
                });
        } else {
            // Narrow windows: cap the sidebar at 45% of the width so
            // the diff always keeps the majority; the stored width
            // is left untouched while the cap is what shrank it.
            let max_sidebar = (ui.available_width() * 0.45).clamp(200.0, 520.0);
            let panel = egui::Panel::left("files")
                .default_size(self.sidebar_width)
                .size_range(200.0..=max_sidebar)
                .resizable(true)
                .show_separator_line(true)
                .frame(
                    egui::Frame::new()
                        .fill(palette.bg)
                        .inner_margin(Margin::symmetric(12, 8)),
                )
                .show(ui, |ui| {
                    self.sidebar_ui(ui);
                });
            // Dragging the panel edge resizes it; remember the width
            // (unless the narrow-window cap above is holding it).
            let width = panel.response.rect.width();
            let capped = max_sidebar < 520.0 && width >= max_sidebar - 0.5;
            if !capped && (width - self.sidebar_width).abs() > 0.5 {
                self.sidebar_width = width.clamp(200.0, 520.0);
                self.sidebar_width_dirty = true;
            }
            if self.sidebar_width_dirty && !ui.ctx().input(|i| i.pointer.any_down()) {
                self.sidebar_width_dirty = false;
                self.persist_layout();
            }
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.bg)
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                self.central_ui(ui);
            });

        // Settings modal (gear / Ctrl+,), above everything else.
        self.settings_dialog_ui(&ctx);

        // Remember provider inputs typed this frame (debounced;
        // tokens are never part of the persisted state).
        self.persist_inputs_if_dirty(&ctx);

        // Drag & drop overlay hint.
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering {
            let rect = ui.ctx().content_rect();
            let painter = ui.painter();
            painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(20, 60, 120, 160));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop a .patch/.diff file, an image, or a repo folder",
                FontId::proportional((rect.width() / 28.0).clamp(14.0, 24.0)),
                Color32::WHITE,
            );
        }
    }

    fn on_exit(&mut self) {
        // Flush the last provider inputs / layout even if the
        // debounce had not fired yet (never tokens).
        self.persist_layout();
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        // Settled selections from egui's own widgets (text fields)
        // also arm occurrence highlighting, but never override a
        // live diff-cell selection.
        if self.selection.is_some_and(|sel| !sel.is_empty()) {
            return;
        }
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::TextSelectionSettled(text) = command {
                self.selected_text = text.clone();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Painter-drawn swap (two opposing arrows) icon button. When
/// `enabled` is false it renders muted and ignores clicks, so the
/// control can stay between the branch fields without being usable
/// until both branches are present.
/// Panel widths for a total width and split ratio (clamped 20%-80%).
fn split_widths(total: f32, ratio: f32) -> (f32, f32) {
    let left = (total * ratio.clamp(0.2, 0.8)).max(0.0);
    (left, (total - left).max(0.0))
}

/// Small consistent icons for every button/dropdown/menu, drawn with
/// painter shapes (no emoji/glyph dependence). 16px box, stroke style
/// like GitHub's Octicons.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    Diff,
    Commit,
    Prev,
    Next,
    Play,
    Gear,
    Sun,
    Moon,
    Monitor,
    Close,
    Split,
    Search,
    Files,
    Sample,
    Code,
    Page,
    Preview,
    Copy,
    Check,
    Folder,
    Globe,
    Triangle,
    Cloud,
    Dots,
    Branch,
    Key,
    Back,
    File,
    PanelLeftClose,
    PanelLeftOpen,
    Info,
    Warning,
    Refresh,
}

fn draw_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let st = Stroke::new(2.2, color);
    let (l, r, t, b) = (c.x - 8.0, c.x + 8.0, c.y - 8.0, c.y + 8.0);
    match icon {
        Icon::Diff => {
            for (i, w) in [12.0f32, 8.0, 10.0].iter().enumerate() {
                let y = t + 2.0 + i as f32 * 4.5;
                painter.line_segment([Pos2::new(l, y), Pos2::new(l + w, y)], st);
            }
        }
        Icon::Commit => {
            painter.line_segment([Pos2::new(l, c.y), Pos2::new(r, c.y)], st);
            painter.circle_stroke(c, 3.5, st);
            painter.circle_filled(c, 1.5, color);
        }
        Icon::Prev => {
            painter.line_segment([Pos2::new(c.x + 3.0, t), Pos2::new(c.x - 3.0, c.y)], st);
            painter.line_segment([Pos2::new(c.x - 3.0, c.y), Pos2::new(c.x + 3.0, b)], st);
        }
        Icon::Next => {
            painter.line_segment([Pos2::new(c.x - 3.0, t), Pos2::new(c.x + 3.0, c.y)], st);
            painter.line_segment([Pos2::new(c.x + 3.0, c.y), Pos2::new(c.x - 3.0, b)], st);
        }
        Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(c.x - 4.0, t),
                    Pos2::new(c.x + 6.0, c.y),
                    Pos2::new(c.x - 4.0, b),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Gear => {
            painter.circle_stroke(c, 3.0, st);
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                let d = Vec2::new(a.cos(), a.sin());
                painter.line_segment([c + d * 4.5, c + d * 6.5], st);
            }
        }
        Icon::Sun => {
            painter.circle_stroke(c, 3.5, st);
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                let d = Vec2::new(a.cos(), a.sin());
                painter.line_segment([c + d * 5.0, c + d * 7.0], st);
            }
        }
        Icon::Moon => {
            // Crescent: two arcs (outer circle minus offset circle),
            // approximated with the outer arc plus an inner arc.
            let mut outer = Vec::new();
            let mut inner = Vec::new();
            for i in 0..=16 {
                let a = std::f32::consts::PI * (0.35 + 1.3 * i as f32 / 16.0);
                outer.push(c + Vec2::new(a.cos(), a.sin()) * 6.0);
                let b = std::f32::consts::PI * (0.35 + 1.3 * i as f32 / 16.0);
                inner.push(c + Vec2::new(2.5, -1.0) + Vec2::new(b.cos(), b.sin()) * 4.8);
            }
            for pair in outer.windows(2).chain(inner.windows(2)) {
                painter.line_segment([pair[0], pair[1]], st);
            }
        }
        Icon::Monitor => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l, t + 1.0), Pos2::new(r, b - 3.0)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([Pos2::new(c.x, b - 3.0), Pos2::new(c.x, b)], st);
            painter.line_segment([Pos2::new(c.x - 3.5, b), Pos2::new(c.x + 3.5, b)], st);
        }
        Icon::Close => {
            painter.line_segment(
                [Pos2::new(l + 1.0, t + 1.0), Pos2::new(r - 1.0, b - 1.0)],
                st,
            );
            painter.line_segment(
                [Pos2::new(r - 1.0, t + 1.0), Pos2::new(l + 1.0, b - 1.0)],
                st,
            );
        }
        Icon::Split => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l, t), Pos2::new(r, b)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([Pos2::new(c.x, t), Pos2::new(c.x, b)], st);
        }
        Icon::Search => {
            painter.circle_stroke(Pos2::new(c.x - 1.5, c.y - 1.5), 4.5, st);
            painter.line_segment(
                [Pos2::new(c.x + 2.0, c.y + 2.0), Pos2::new(r, b)],
                Stroke::new(2.0, color),
            );
        }
        Icon::Files => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l + 3.0, t), Pos2::new(r, b - 3.0)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l, t + 3.0), Pos2::new(r - 3.0, b)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Sample => {
            // Flask
            painter.line_segment([Pos2::new(c.x - 2.0, t), Pos2::new(c.x + 2.0, t)], st);
            painter.line_segment([Pos2::new(c.x - 2.0, t), Pos2::new(l, b)], st);
            painter.line_segment([Pos2::new(c.x + 2.0, t), Pos2::new(r, b)], st);
            painter.line_segment([Pos2::new(l, b), Pos2::new(r, b)], st);
        }
        Icon::Code => {
            painter.line_segment([Pos2::new(c.x - 2.0, t), Pos2::new(l, c.y)], st);
            painter.line_segment([Pos2::new(l, c.y), Pos2::new(c.x - 2.0, b)], st);
            painter.line_segment([Pos2::new(c.x + 2.0, t), Pos2::new(r, c.y)], st);
            painter.line_segment([Pos2::new(r, c.y), Pos2::new(c.x + 2.0, b)], st);
        }
        Icon::Page => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l + 2.0, t), Pos2::new(r - 2.0, b)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [Pos2::new(l + 4.0, c.y - 2.0), Pos2::new(r - 4.0, c.y - 2.0)],
                st,
            );
            painter.line_segment(
                [Pos2::new(l + 4.0, c.y + 2.0), Pos2::new(r - 4.0, c.y + 2.0)],
                st,
            );
        }
        Icon::Preview => {
            painter.circle_stroke(c, 5.5, st);
            painter.circle_filled(c, 2.0, color);
        }
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l + 3.0, t + 3.0), Pos2::new(r, b)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([Pos2::new(l, t + 3.0), Pos2::new(l, t)], st);
            painter.line_segment([Pos2::new(l, t), Pos2::new(r - 3.0, t)], st);
        }
        Icon::Check => {
            painter.line_segment([Pos2::new(l, c.y), Pos2::new(c.x - 1.0, b - 2.0)], st);
            painter.line_segment([Pos2::new(c.x - 1.0, b - 2.0), Pos2::new(r, t + 1.0)], st);
        }
        Icon::Folder => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l, t + 2.0), Pos2::new(r, b)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([Pos2::new(l, t + 2.0), Pos2::new(c.x - 1.0, t + 2.0)], st);
            painter.line_segment(
                [
                    Pos2::new(c.x - 1.0, t + 2.0),
                    Pos2::new(c.x + 1.0, c.y - 1.0),
                ],
                st,
            );
        }
        Icon::Globe => {
            painter.circle_stroke(c, 6.0, st);
            painter.line_segment([Pos2::new(l, c.y), Pos2::new(r, c.y)], st);
            painter.line_segment([Pos2::new(c.x, t), Pos2::new(c.x, b)], st);
        }
        Icon::Triangle => {
            painter.line_segment([Pos2::new(c.x, t), Pos2::new(r, b)], st);
            painter.line_segment([Pos2::new(r, b), Pos2::new(l, b)], st);
            painter.line_segment([Pos2::new(l, b), Pos2::new(c.x, t)], st);
        }
        Icon::Cloud => {
            painter.circle_stroke(Pos2::new(c.x - 2.0, c.y + 1.0), 3.5, st);
            painter.circle_stroke(Pos2::new(c.x + 2.5, c.y - 1.0), 4.0, st);
            painter.line_segment(
                [Pos2::new(l + 1.0, b - 1.0), Pos2::new(r - 1.0, b - 1.0)],
                st,
            );
        }
        Icon::Dots => {
            // Options dots: three bold, evenly spaced filled dots.
            for dx in [-5.5f32, 0.0, 5.5] {
                painter.circle_filled(Pos2::new(c.x + dx, c.y), 1.8, color);
            }
        }
        Icon::Branch => {
            // Git branch: trunk with two commits, fork to a third.
            painter.line_segment(
                [Pos2::new(l + 2.0, t + 2.0), Pos2::new(l + 2.0, b - 2.0)],
                st,
            );
            painter.line_segment([Pos2::new(l + 2.0, c.y), Pos2::new(r - 2.0, c.y - 3.0)], st);
            painter.line_segment(
                [Pos2::new(r - 2.0, c.y - 3.0), Pos2::new(r - 2.0, t + 2.0)],
                st,
            );
            for pos in [
                Pos2::new(l + 2.0, t + 2.0),
                Pos2::new(l + 2.0, b - 2.0),
                Pos2::new(r - 2.0, t + 2.0),
            ] {
                painter.circle_filled(pos, 2.0, color);
            }
        }
        Icon::Back => {
            // Arrow returning left, with a short stem.
            painter.line_segment(
                [Pos2::new(r, c.y), Pos2::new(l + 2.0, c.y)],
                Stroke::new(2.0, color),
            );
            painter.line_segment([Pos2::new(l + 2.0, c.y), Pos2::new(l + 7.0, t + 1.0)], st);
            painter.line_segment([Pos2::new(l + 2.0, c.y), Pos2::new(l + 7.0, b - 1.0)], st);
        }
        Icon::File => {
            // Page with a folded top-right corner.
            painter.line_segment([Pos2::new(l + 2.0, t), Pos2::new(r - 4.0, t)], st);
            painter.line_segment([Pos2::new(r - 4.0, t), Pos2::new(r - 2.0, t + 4.0)], st);
            painter.line_segment([Pos2::new(r - 2.0, t + 4.0), Pos2::new(r - 2.0, b)], st);
            painter.line_segment([Pos2::new(r - 2.0, b), Pos2::new(l + 2.0, b)], st);
            painter.line_segment([Pos2::new(l + 2.0, b), Pos2::new(l + 2.0, t)], st);
            painter.line_segment([Pos2::new(r - 4.0, t), Pos2::new(r - 4.0, t + 4.0)], st);
            painter.line_segment(
                [Pos2::new(r - 4.0, t + 4.0), Pos2::new(r - 2.0, t + 4.0)],
                st,
            );
        }
        Icon::PanelLeftClose | Icon::PanelLeftOpen => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l, t), Pos2::new(r, b)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([Pos2::new(l + 4.0, t), Pos2::new(l + 4.0, b)], st);
            let dir = if icon == Icon::PanelLeftClose {
                -1.0
            } else {
                1.0
            };
            let cx = c.x + 2.5;
            painter.line_segment(
                [
                    Pos2::new(cx - 2.0 * dir, c.y - 3.5),
                    Pos2::new(cx + 2.0 * dir, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(cx + 2.0 * dir, c.y),
                    Pos2::new(cx - 2.0 * dir, c.y + 3.5),
                ],
                st,
            );
        }
        Icon::Info => {
            painter.circle_stroke(c, 6.0, st);
            painter.circle_filled(Pos2::new(c.x, c.y - 3.0), 1.3, color);
            painter.line_segment(
                [Pos2::new(c.x, c.y - 0.5), Pos2::new(c.x, c.y + 3.5)],
                Stroke::new(2.0, color),
            );
        }
        Icon::Warning => {
            painter.line_segment([Pos2::new(c.x, t), Pos2::new(r, b)], st);
            painter.line_segment([Pos2::new(r, b), Pos2::new(l, b)], st);
            painter.line_segment([Pos2::new(l, b), Pos2::new(c.x, t)], st);
            painter.line_segment(
                [Pos2::new(c.x, c.y - 1.0), Pos2::new(c.x, c.y + 2.0)],
                Stroke::new(2.0, color),
            );
            painter.circle_filled(Pos2::new(c.x, b - 2.0), 1.2, color);
        }
        Icon::Refresh => {
            // Circular arrow: arc plus arrowhead at the top right.
            let mut points = Vec::new();
            for i in 0..=14 {
                let a = -0.4 + (std::f32::consts::TAU - 1.1) * i as f32 / 14.0;
                points.push(c + Vec2::new(a.cos(), a.sin()) * 5.5);
            }
            for pair in points.windows(2) {
                painter.line_segment([pair[0], pair[1]], st);
            }
            let tip = points[0];
            painter.line_segment([tip, tip + Vec2::new(0.5, -4.5)], st);
            painter.line_segment([tip, tip + Vec2::new(4.5, -0.5)], st);
        }
        Icon::Key => {
            painter.circle_stroke(Pos2::new(c.x - 2.5, c.y - 2.5), 3.5, st);
            painter.line_segment(
                [Pos2::new(c.x, c.y), Pos2::new(r, b)],
                Stroke::new(2.0, color),
            );
            painter.line_segment([Pos2::new(r - 3.0, b), Pos2::new(r - 3.0, b - 3.0)], st);
        }
    }
}

/// Cute Diffosaur logo: a smiling green dinosaur in a rounded
/// green tile, painter-drawn (no emoji/image asset), used in the
/// top bar and the empty states.
fn dinosaur_logo(ui: &mut egui::Ui, palette: &Palette, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, size * 0.28, palette.primary_bg);
    let u = size / 34.0;
    let at = |x: f32, y: f32| Pos2::new(rect.min.x + x * u, rect.min.y + y * u);
    let body = Color32::from_rgb(126, 211, 33);
    let dark = Color32::from_rgb(46, 125, 50);
    // Tail + body + head as one soft silhouette.
    painter.add(egui::Shape::Path(egui::epaint::PathShape {
        points: vec![
            at(4.0, 26.0),
            at(10.0, 20.0),
            at(12.0, 13.0),
            at(16.0, 8.0),
            at(23.0, 6.0),
            at(29.0, 9.0),
            at(29.0, 14.0),
            at(24.0, 16.0),
            at(25.0, 24.0),
            at(27.0, 28.0),
            at(20.0, 28.0),
            at(19.0, 24.0),
            at(14.0, 28.0),
            at(8.0, 28.0),
        ],
        closed: true,
        fill: body,
        stroke: Stroke::NONE.into(),
    }));
    // Back spikes.
    for (x, y) in [(13.0, 11.0), (17.0, 7.5), (21.0, 6.5)] {
        painter.add(egui::Shape::convex_polygon(
            vec![at(x - 2.0, y + 2.0), at(x, y - 2.5), at(x + 2.5, y + 2.0)],
            dark,
            Stroke::NONE,
        ));
    }
    // Belly, eye, cheek, smile.
    painter.circle_filled(at(19.0, 22.0), 4.5 * u, Color32::from_rgb(220, 252, 190));
    painter.circle_filled(at(24.5, 11.0), 1.8 * u, Color32::WHITE);
    painter.circle_filled(at(25.0, 11.0), 1.0 * u, Color32::from_rgb(27, 67, 50));
    painter.circle_filled(at(27.0, 14.0), 1.6 * u, Color32::from_rgb(255, 183, 197));
    painter.line_segment([at(24.0, 14.5), at(27.5, 14.0)], Stroke::new(1.4 * u, dark));
    response.on_hover_text("Diffosaur")
}

/// Icon + label button (GitHub style), optionally selected/highlighted.
fn icon_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    selected: bool,
) -> egui::Response {
    icon_button_full(ui, palette, icon, label, selected, true, false, None)
}

/// Theme choice button (Settings > Appearance): taller than a
/// normal button with a large, bold, high-contrast icon so
/// Light/Dark/System are unmistakable at a glance. Selected is
/// accent-filled with a white icon/label (highlighting only, no
/// radio circle); unselected is panel-filled with full-strength
/// text color icon/label in both themes.
fn theme_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    selected: bool,
) -> egui::Response {
    let font = FontId::proportional(15.0);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), palette.text)
        .size()
        .x;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(text_w + 58.0, 38.0), Sense::click());
    let painter = ui.painter_at(rect);
    let (fill, fg, border) = if selected {
        (palette.primary_bg, Color32::WHITE, palette.primary_bg)
    } else if response.hovered() {
        (palette.border, palette.text, palette.border)
    } else {
        (palette.panel_bg, palette.text, palette.border)
    };
    painter.rect(
        rect,
        10.0,
        fill,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    draw_theme_icon(
        &painter,
        Rect::from_center_size(
            Pos2::new(rect.min.x + 22.0, rect.center().y),
            Vec2::splat(26.0),
        ),
        icon,
        fg,
    );
    painter.text(
        Pos2::new(rect.min.x + 40.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    response
}

/// Large polished theme icons (GitHub Octicon quality, drawn at
/// ~26px with thick strokes/fills): Light is a proper sun — a
/// filled disc with eight rounded rays; Dark is a filled crescent
/// moon (outer arc meeting an offset inner arc at two sharp
/// horns); System is a bold monitor. `color` is white on the
/// selected accent fill and full text color otherwise, so both
/// states stay high-contrast in light and dark themes.
fn draw_theme_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width() / 26.0;
    match icon {
        Icon::Sun => {
            // Eight rounded rays around a filled disc.
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                let d = Vec2::new(a.cos(), a.sin());
                let (p1, p2) = (c + d * 7.2 * s, c + d * 10.8 * s);
                painter.line_segment([p1, p2], Stroke::new(2.8 * s, color));
                painter.circle_filled(p1, 1.4 * s, color);
                painter.circle_filled(p2, 1.4 * s, color);
            }
            painter.circle_filled(c, 4.6 * s, color);
        }
        Icon::Moon => {
            // Filled crescent, Octicon-style: the outer arc sweeps
            // the long way around the left from the upper horn to
            // the lower horn; the inner arc (a circle offset to
            // the right, passing through both horns) returns
            // through its leftmost point, carving the crescent.
            // The whole moon is tilted slightly, horns to the
            // upper/lower right. Concave polygon, so it is filled
            // as a closed path, not a convex polygon.
            let steps = 36;
            let horn = 0.96f32; // horn angle from the +x axis
            let r_out = 10.5 * s;
            let inner_c = Vec2::new(3.0 * s, 0.0);
            let horn_pt = Vec2::new(horn.cos(), horn.sin()) * r_out;
            let r_in = (horn_pt - inner_c).length();
            let inner_horn = (horn_pt - inner_c).angle();
            let tilt = -0.22f32;
            let rotate = |p: Vec2| {
                c + Vec2::new(
                    p.x * tilt.cos() - p.y * tilt.sin(),
                    p.x * tilt.sin() + p.y * tilt.cos(),
                )
            };
            let mut points = Vec::new();
            // Outer arc: upper horn (-horn) around the left to the
            // lower horn (+horn), sweeping through pi.
            for i in 0..=steps {
                let a = -horn - (std::f32::consts::TAU - 2.0 * horn) * i as f32 / steps as f32;
                points.push(rotate(Vec2::new(a.cos(), a.sin()) * r_out));
            }
            // Inner arc: lower horn back to the upper horn through
            // the inner circle's leftmost point.
            for i in 1..steps {
                let a = inner_horn
                    + (std::f32::consts::TAU - 2.0 * inner_horn) * i as f32 / steps as f32;
                points.push(rotate(inner_c + Vec2::new(a.cos(), a.sin()) * r_in));
            }
            painter.add(egui::Shape::Path(egui::epaint::PathShape {
                points,
                closed: true,
                fill: color,
                stroke: Stroke::NONE.into(),
            }));
        }
        Icon::Monitor => {
            let screen = Rect::from_min_max(
                Pos2::new(c.x - 10.5 * s, c.y - 9.0 * s),
                Pos2::new(c.x + 10.5 * s, c.y + 5.0 * s),
            );
            painter.rect_stroke(
                screen,
                2.5 * s,
                Stroke::new(2.8 * s, color),
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [Pos2::new(c.x, c.y + 5.0 * s), Pos2::new(c.x, c.y + 9.5 * s)],
                Stroke::new(2.8 * s, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - 5.5 * s, c.y + 10.5 * s),
                    Pos2::new(c.x + 5.5 * s, c.y + 10.5 * s),
                ],
                Stroke::new(2.8 * s, color),
            );
            painter.circle_filled(Pos2::new(c.x - 5.5 * s, c.y + 10.5 * s), 1.4 * s, color);
            painter.circle_filled(Pos2::new(c.x + 5.5 * s, c.y + 10.5 * s), 1.4 * s, color);
        }
        _ => draw_icon(painter, rect, icon, color),
    }
}

/// Icon + label button that can be disabled. A disabled button keeps
/// hover sensing (not click), so its tooltip still explains why it
/// is unavailable, and it renders muted in both themes.
fn icon_button_enabled(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    icon_button_full(ui, palette, icon, label, selected, enabled, false, None)
}

/// The one visually primary action (Compare): accent fill, white
/// icon/label, darker on hover; muted with an explanatory tooltip
/// while the inputs are incomplete.
fn primary_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    enabled: bool,
) -> egui::Response {
    icon_button_full(ui, palette, icon, label, false, enabled, true, None)
}

/// Full-width text-only row of the Settings left sidebar list
/// (also used for search results); the selected category/result
/// is highlighted like a selected button.
fn settings_nav_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 40.0), Sense::click());
    let painter = ui.painter_at(rect);
    let (fill, fg, border) = if selected {
        (palette.primary_bg, Color32::WHITE, palette.primary_bg)
    } else if response.hovered() {
        (palette.border, palette.text, palette.border)
    } else {
        (palette.panel_bg, palette.text, palette.border)
    };
    painter.rect(
        rect,
        10.0,
        fill,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    painter.text(
        Pos2::new(rect.min.x + 14.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(15.0),
        fg,
    );
    response
}

/// Blend two colors (`t` = 0 gives `a`, 1 gives `b`).
fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Polished GitHub Primer-style chevron for the general
/// dropdown component: a smooth 12x7px chevron-down (flipped up while the
/// popup is open) drawn as two thick strokes with round caps and
/// a round join at the vertex, centered in `center`.
fn draw_dropdown_chevron(painter: &egui::Painter, center: Pos2, color: Color32, open: bool) {
    let dir = if open { -1.0 } else { 1.0 };
    let left = Pos2::new(center.x - 6.0, center.y - 3.5 * dir);
    let vertex = Pos2::new(center.x, center.y + 3.5 * dir);
    let right = Pos2::new(center.x + 6.0, center.y - 3.5 * dir);
    let stroke = Stroke::new(2.2, color);
    painter.line_segment([left, vertex], stroke);
    painter.line_segment([vertex, right], stroke);
    for point in [left, vertex, right] {
        painter.circle_filled(point, 1.1, color);
    }
}

/// Configuration for the one general dropdown component used by
/// every value dropdown in the app (Settings > Diff and the
/// toolbar provider picker; the sidebar File view choice reuses
/// the same field as an "Options" button opening a menu with a
/// submenu instead of a value popup):
/// value text on the left (optional leading icon for the provider),
/// a subtle right-side segment separated by a divider holding the
/// polished chevron (flipped up while open, accent border while
/// open), and a popup of text-only options with the selected one
/// highlighted (optionally checkmarked). egui's ComboBox draws its
/// own small chevron and cannot do this layout, so this is custom.
/// Keyboard: Tab/arrows move focus, Space/Enter opens and selects,
/// Esc closes (egui popup behavior).
#[derive(Clone, Copy)]
struct DropdownConfig {
    width: f32,
    height: f32,
    checkmark: bool,
    leading_icon: Option<Icon>,
}

impl DropdownConfig {
    fn new(width: f32) -> Self {
        Self {
            width,
            height: 36.0,
            checkmark: false,
            leading_icon: None,
        }
    }

    fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    fn checkmark(mut self, checkmark: bool) -> Self {
        self.checkmark = checkmark;
        self
    }

    fn leading_icon(mut self, icon: Icon) -> Self {
        self.leading_icon = Some(icon);
        self
    }
}

/// One text-only row of an open dropdown popup: highlighted when
/// selected (selection fill; hover is a subtle fill), no icons.
/// `checked` reserves a checkmark gutter when `Some` (the mark is
/// drawn when true), so checkmarked menus keep labels aligned.
fn dropdown_item(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    selected: bool,
    checked: Option<bool>,
) -> egui::Response {
    let width = ui.available_width().max(120.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::click());
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 10.0, palette.selection_bg);
    } else if response.hovered() {
        painter.rect_filled(rect, 10.0, palette.border);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            6.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Inside,
        );
    }
    let mut text_x = rect.min.x + 12.0;
    if let Some(checked) = checked {
        if checked {
            let c = Pos2::new(rect.min.x + 17.0, rect.center().y);
            let stroke = Stroke::new(2.2, palette.accent);
            painter.line_segment(
                [
                    Pos2::new(c.x - 5.0, c.y + 0.5),
                    Pos2::new(c.x - 1.5, c.y + 4.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - 1.5, c.y + 4.0),
                    Pos2::new(c.x + 5.5, c.y - 4.5),
                ],
                stroke,
            );
            for point in [
                Pos2::new(c.x - 5.0, c.y + 0.5),
                Pos2::new(c.x - 1.5, c.y + 4.0),
                Pos2::new(c.x + 5.5, c.y - 4.5),
            ] {
                painter.circle_filled(point, 1.1, palette.accent);
            }
        }
        text_x = rect.min.x + 34.0;
    }
    painter.text(
        Pos2::new(text_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        palette.text,
    );
    response
}

/// The general dropdown: closed field showing `current`, open
/// popup listing `options` (value, label, tooltip). Returns true
/// when the value changed.
/// The closed field of the general dropdown (also the sidebar
/// "Options" button): label text left (optional leading icon),
/// subtle right-side segment with divider holding the polished
/// chevron, flipped up and accent-bordered while its popup is
/// open. The caller attaches the popup/menu to the response.
fn dropdown_field(
    ui: &mut egui::Ui,
    palette: &Palette,
    width: f32,
    height: f32,
    current: &str,
    leading_icon: Option<Icon>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    // The popup toggles on this frame's click (pointer or
    // Space/Enter on the focused field), so the drawn open state
    // is the stored state flipped by a click.
    let open = egui::Popup::is_id_open(ui.ctx(), response.id.with("popup")) != response.clicked();
    let painter = ui.painter_at(rect);
    let fill = if response.hovered() && !open {
        blend_color(palette.panel_bg, palette.border, 0.35)
    } else {
        palette.panel_bg
    };
    painter.rect_filled(rect, 10.0, fill);
    // Subtle right-side segment with a divider, holding the
    // chevron at the right edge of the field.
    let segment_width = 34.0;
    let segment = Rect::from_min_max(Pos2::new(rect.max.x - segment_width, rect.min.y), rect.max);
    painter.rect_filled(
        segment,
        egui::CornerRadius {
            nw: 0,
            ne: 10,
            sw: 0,
            se: 10,
        },
        blend_color(
            palette.panel_bg,
            palette.border,
            if open || response.hovered() {
                0.7
            } else {
                0.45
            },
        ),
    );
    painter.line_segment(
        [
            Pos2::new(segment.min.x, rect.min.y + 1.0),
            Pos2::new(segment.min.x, rect.max.y - 1.0),
        ],
        Stroke::new(1.0, palette.border),
    );
    // Outer border last, so the segment fill does not cover it.
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(
            if open { 1.5 } else { 1.0 },
            if open { palette.accent } else { palette.border },
        ),
        egui::StrokeKind::Inside,
    );
    draw_dropdown_chevron(
        &painter,
        segment.center(),
        if open || response.hovered() {
            palette.text
        } else {
            blend_color(palette.muted, palette.text, 0.45)
        },
        open,
    );
    let mut text_x = rect.min.x + 12.0;
    if let Some(icon) = leading_icon {
        draw_icon(
            &painter,
            Rect::from_center_size(
                Pos2::new(rect.min.x + 18.0, rect.center().y),
                Vec2::splat(18.0),
            ),
            icon,
            palette.text,
        );
        text_x = rect.min.x + 34.0;
    }
    painter.text(
        Pos2::new(text_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        current,
        FontId::proportional(14.0),
        palette.text,
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    response
}

fn dropdown<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    palette: &Palette,
    config: DropdownConfig,
    current: &str,
    tooltip: &str,
    options: &[(T, &str, &str)],
    value: &mut T,
) -> bool {
    let response = dropdown_field(
        ui,
        palette,
        config.width,
        config.height,
        current,
        config.leading_icon,
    )
    .on_hover_text(tooltip);
    let mut changed = false;
    egui::Popup::menu(&response)
        .width(config.width)
        .gap(4.0)
        .show(|ui| {
            for (option, label, option_tooltip) in options {
                let selected = *value == *option;
                if dropdown_item(
                    ui,
                    palette,
                    label,
                    selected,
                    config.checkmark.then_some(selected),
                )
                .on_hover_text(*option_tooltip)
                .clicked()
                {
                    if !selected {
                        *value = *option;
                        changed = true;
                    }
                    ui.close();
                }
            }
        });
    changed
}

fn icon_button_full(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    selected: bool,
    enabled: bool,
    primary: bool,
    fixed_width: Option<f32>,
) -> egui::Response {
    let font = FontId::proportional(14.0);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), palette.text)
        .size()
        .x;
    let width = fixed_width.unwrap_or(text_w + 16.0 + 22.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 32.0), sense);
    let painter = ui.painter_at(rect);
    let (fill, fg, border) = if !enabled {
        (palette.panel_bg, palette.muted, palette.border)
    } else if primary {
        (
            if response.hovered() {
                palette.primary_hover_bg
            } else {
                palette.primary_bg
            },
            Color32::WHITE,
            palette.primary_bg,
        )
    } else if selected {
        (palette.primary_bg, Color32::WHITE, palette.primary_bg)
    } else if response.hovered() {
        (palette.border, palette.text, palette.border)
    } else {
        (palette.panel_bg, palette.text, palette.border)
    };
    painter.rect(
        rect,
        10.0,
        fill,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    if enabled && response.has_focus() {
        // Visible keyboard focus ring on custom-drawn buttons.
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    draw_icon(
        &painter,
        Rect::from_center_size(
            Pos2::new(rect.min.x + 15.0, rect.center().y),
            Vec2::splat(18.0),
        ),
        icon,
        fg,
    );
    painter.text(
        Pos2::new(rect.min.x + 27.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    response
}

/// Standalone 16px icon (e.g. in front of a dropdown or search field),
/// in the muted color unless a status color is given.
fn icon_label(ui: &mut egui::Ui, palette: &Palette, icon: Icon) {
    icon_label_colored(ui, icon, palette.muted);
}

fn icon_label_colored(ui: &mut egui::Ui, icon: Icon, color: Color32) {
    icon_label_sized(ui, icon, color, 20.0);
}

/// Standalone icon in a fixed-width column (sidebar file icons use
/// the same 24px column as the yellow folder icons, so names align).
fn icon_label_sized(ui: &mut egui::Ui, icon: Icon, color: Color32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());
    draw_icon(&ui.painter_at(rect), rect, icon, color);
}

/// Split a path into its directory part (including the trailing
/// slash, empty for a root file) and the file name.
fn split_dir_file(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(pos) => (&path[..=pos], &path[pos + 1..]),
        None => ("", path),
    }
}

/// Flat-mode row label: the file's full address with the directory
/// part muted and the file name in the normal text color, e.g.
/// `src/ui/` (muted) + `app.rs`. Viewed files are muted and struck
/// through, as in tree mode. No folder rows exist in flat mode, so
/// this address is how the user knows where each file comes from.
fn flat_path_job(
    path: &str,
    font_id: FontId,
    palette: &Palette,
    viewed: bool,
) -> egui::text::LayoutJob {
    let (dir, file) = split_dir_file(path);
    let strikethrough = if viewed {
        Stroke::new(1.0, palette.muted)
    } else {
        Stroke::NONE
    };
    let mut job = egui::text::LayoutJob::default();
    if !dir.is_empty() {
        job.append(
            dir,
            0.0,
            egui::TextFormat {
                font_id: font_id.clone(),
                color: palette.muted,
                strikethrough,
                ..Default::default()
            },
        );
    }
    job.append(
        file,
        0.0,
        egui::TextFormat {
            font_id,
            color: if viewed { palette.muted } else { palette.text },
            strikethrough,
            ..Default::default()
        },
    );
    job
}

/// Hover text with the line counts (the sidebar rows themselves
/// stay clean, without +/- numbers): additions, deletions, total
/// changed, and the unchanged context lines shown in the diff.
fn lines_tooltip(adds: usize, dels: usize, context: usize) -> String {
    format!(
        "+{adds} added \u{b7} -{dels} deleted \u{b7} {} changed lines \u{b7} {context} unchanged context lines shown",
        adds + dels
    )
}

/// Tree indentation: a fixed 20px per depth level, with a faint
/// vertical guide under each ancestor folder's chevron column and
/// a short horizontal elbow into this row. Folder chevrons and
/// file eyes share the same 28px column after the indent, and
/// folder/file icons share the next 24px column, so every column
/// (guides, eyes, icons, names) aligns cleanly at each depth.
fn tree_indent(ui: &mut egui::Ui, depth: usize, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(depth as f32 * 20.0, 28.0), Sense::hover());
    if depth == 0 {
        return;
    }
    let painter = ui.painter_at(rect);
    let guide = Stroke::new(1.0, palette.border);
    for level in 0..depth {
        // Ancestor chevron/eye column center, relative to this
        // row's left edge (4px item spacing + 14px half-column).
        let x = rect.min.x + level as f32 * 20.0 + 18.0;
        painter.line_segment(
            [
                Pos2::new(x, rect.min.y - 3.0),
                Pos2::new(x, rect.max.y + 3.0),
            ],
            guide,
        );
    }
    // Elbow from the parent guide into this row's first column.
    let parent_x = rect.min.x + (depth - 1) as f32 * 20.0 + 18.0;
    painter.line_segment(
        [
            Pos2::new(parent_x, rect.center().y),
            Pos2::new(rect.max.x + 4.0, rect.center().y),
        ],
        guide,
    );
}

/// Yellow folder icon for tree rows, in the same 24px column as
/// file icons: a filled folder with a tab on the back panel.
/// Closed (collapsed): bright front panel covering the body.
/// Open (expanded): paper peeking out over a slanted front panel.
fn folder_icon_label(ui: &mut egui::Ui, open: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(24.0, 28.0), Sense::hover());
    draw_folder_icon(&ui.painter_at(rect), rect, open);
}

fn draw_folder_icon(painter: &egui::Painter, rect: Rect, open: bool) {
    let c = rect.center();
    let (l, r) = (c.x - 10.0, c.x + 10.0);
    let (top, bottom) = (c.y - 7.5, c.y + 7.5);
    let back_fill = Color32::from_rgb(217, 154, 22);
    let front_fill = Color32::from_rgb(255, 201, 60);
    let edge = Stroke::new(1.0, Color32::from_rgb(154, 107, 15));
    // Back panel with the raised tab on the left.
    let back = vec![
        Pos2::new(l + 1.0, bottom - 1.0),
        Pos2::new(l + 1.0, top + 2.0),
        Pos2::new(l + 8.0, top + 2.0),
        Pos2::new(l + 11.0, top + 5.0),
        Pos2::new(r - 1.0, top + 5.0),
        Pos2::new(r - 1.0, bottom - 1.0),
    ];
    painter.add(egui::Shape::Path(egui::epaint::PathShape {
        points: back,
        closed: true,
        fill: back_fill,
        stroke: edge.into(),
    }));
    if open {
        // Paper sheet peeking out of the open folder.
        painter.rect(
            Rect::from_min_max(Pos2::new(l + 4.0, top + 3.5), Pos2::new(r - 4.0, top + 7.0)),
            1.0,
            Color32::from_rgb(255, 248, 225),
            Stroke::new(1.0, Color32::from_rgb(214, 190, 130)),
            egui::StrokeKind::Inside,
        );
        // Slanted front panel, wider at the top.
        let front = vec![
            Pos2::new(l, top + 6.5),
            Pos2::new(r, top + 6.5),
            Pos2::new(r - 2.5, bottom),
            Pos2::new(l + 2.5, bottom),
        ];
        painter.add(egui::Shape::Path(egui::epaint::PathShape {
            points: front,
            closed: true,
            fill: front_fill,
            stroke: edge.into(),
        }));
    } else {
        // Closed front panel with a soft highlight near its top.
        painter.rect(
            Rect::from_min_max(Pos2::new(l, top + 4.5), Pos2::new(r, bottom)),
            2.0,
            front_fill,
            edge,
            egui::StrokeKind::Inside,
        );
        painter.line_segment(
            [Pos2::new(l + 2.5, top + 7.0), Pos2::new(r - 2.5, top + 7.0)],
            Stroke::new(1.4, Color32::from_rgb(255, 224, 130)),
        );
    }
}

/// Icon-only framed button (gear, dialog close, sidebar collapse),
/// same height and styling as `icon_button`.
fn icon_only_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    selected: bool,
) -> egui::Response {
    icon_only_button_enabled(ui, palette, icon, selected, true)
}

fn icon_only_button_enabled(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(36.0, 32.0), sense);
    let painter = ui.painter_at(rect);
    let (fill, fg) = if !enabled {
        (palette.panel_bg, palette.muted)
    } else if selected {
        (palette.primary_bg, Color32::WHITE)
    } else if response.hovered() {
        (palette.border, palette.text)
    } else {
        (palette.panel_bg, palette.text)
    };
    painter.rect(
        rect,
        10.0,
        fill,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
    if enabled && response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    draw_icon(
        &painter,
        Rect::from_center_size(rect.center(), Vec2::splat(18.0)),
        icon,
        fg,
    );
    response
}

/// Compact dropdown toggle for the branch-suggestion fields,
/// sharing the general dropdown's look: icon on the left, subtle
/// right-side segment with divider holding the same polished
/// chevron (flipped up while the suggestion popup is open, accent
/// border while open). The popup itself is the autocomplete list,
/// whose rows are the same text-only `dropdown_item`s.
fn dropdown_toggle_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    open: bool,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(58.0, 28.0), sense);
    let painter = ui.painter_at(rect);
    let fill = if enabled && response.hovered() && !open {
        blend_color(palette.panel_bg, palette.border, 0.35)
    } else {
        palette.panel_bg
    };
    painter.rect_filled(rect, 10.0, fill);
    let segment_width = 30.0;
    let segment = Rect::from_min_max(Pos2::new(rect.max.x - segment_width, rect.min.y), rect.max);
    painter.rect_filled(
        segment,
        egui::CornerRadius {
            nw: 0,
            ne: 10,
            sw: 0,
            se: 10,
        },
        blend_color(
            palette.panel_bg,
            palette.border,
            if enabled && (open || response.hovered()) {
                0.7
            } else {
                0.45
            },
        ),
    );
    painter.line_segment(
        [
            Pos2::new(segment.min.x, rect.min.y + 1.0),
            Pos2::new(segment.min.x, rect.max.y - 1.0),
        ],
        Stroke::new(1.0, palette.border),
    );
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(
            if open && enabled { 1.5 } else { 1.0 },
            if open && enabled {
                palette.accent
            } else {
                palette.border
            },
        ),
        egui::StrokeKind::Inside,
    );
    let fg = if enabled { palette.text } else { palette.muted };
    draw_icon(
        &painter,
        Rect::from_center_size(
            Pos2::new(rect.min.x + 14.0, rect.center().y),
            Vec2::splat(18.0),
        ),
        icon,
        fg,
    );
    draw_dropdown_chevron(
        &painter,
        segment.center(),
        if !enabled {
            palette.muted
        } else if open || response.hovered() {
            palette.text
        } else {
            blend_color(palette.muted, palette.text, 0.45)
        },
        open && enabled,
    );
    if enabled && response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    response
}

/// Stable ids of every text field, so keyboard shortcuts can tell
/// "typing in a field" apart from "a button has keyboard focus"
/// (the latter must not block j/k/u/s/t).
const TEXT_FIELD_IDS: &[&str] = &[
    "repo_path",
    "local_base",
    "local_head",
    "gh_owner_repo",
    "gh_base",
    "gh_head",
    "gh_secret",
    "gl_instance",
    "gl_project",
    "gl_base",
    "gl_head",
    "gl_secret",
    "az_org",
    "az_project",
    "az_repo",
    "az_base",
    "az_head",
    "az_secret",
    "diff_search_box",
    "jump_to_file",
    "settings_search_box",
];

fn is_text_input_focused(ctx: &egui::Context) -> bool {
    match ctx.memory(|m| m.focused()) {
        Some(focused) => TEXT_FIELD_IDS
            .iter()
            .any(|salt| egui::Id::unique(*salt) == focused),
        None => false,
    }
}

/// One provider input: leading icon, single-line field with
/// placeholder + tooltip, stable id. No visible label text.
/// Returns the field response; Enter in the field is reported via
/// `enter_pressed` so the caller can run Compare.
#[allow(clippy::too_many_arguments)]
fn text_field(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    value: &mut String,
    width: f32,
    hint: &str,
    tooltip: &str,
    id_salt: &str,
    password: bool,
) -> egui::Response {
    icon_label(ui, palette, icon);
    ui.add(
        egui::TextEdit::singleline(value)
            .id(egui::Id::unique(id_salt))
            .desired_width(width)
            .hint_text(hint)
            .password(password),
    )
    .on_hover_text(tooltip)
}

/// Enter was pressed while this field had focus (single-line fields
/// surrender focus on Enter).
fn enter_pressed(ui: &egui::Ui, response: &egui::Response) -> bool {
    // Plain Enter only: a modified Enter is the global Compare
    // shortcut (Ctrl+Enter by default, changeable in Settings).
    response.lost_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.command && !i.modifiers.alt)
}

/// Keyboard-shortcut chip (GitHub `<kbd>` style) for Settings:
/// a fixed-width key button. Changeable shortcuts are clickable
/// (click, then press a key); while recording it shows
/// "Press a key\u{2026}" accent-filled. Fixed shortcuts render
/// the same chip without click sense.
fn shortcut_chip(
    ui: &mut egui::Ui,
    palette: &Palette,
    keys: &str,
    recording: bool,
    clickable: bool,
) -> egui::Response {
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(150.0, 28.0), sense);
    let painter = ui.painter_at(rect);
    let fill = if recording {
        palette.primary_bg
    } else if clickable && response.hovered() {
        palette.border
    } else {
        palette.panel_bg
    };
    painter.rect(
        rect,
        10.0,
        fill,
        Stroke::new(
            1.0,
            if recording {
                palette.accent
            } else {
                palette.border
            },
        ),
        egui::StrokeKind::Inside,
    );
    if clickable && response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        keys,
        FontId::monospace(12.0),
        if recording {
            Color32::WHITE
        } else {
            palette.text
        },
    );
    response
}

fn swap_button(ui: &mut egui::Ui, enabled: bool, palette: &Palette) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(36.0, 28.0), sense);
    let painter = ui.painter_at(rect);
    // Subtle framed background so the button stands out from the
    // branch names next to it, in both light and dark themes.
    painter.rect(
        rect,
        10.0,
        if enabled && response.hovered() {
            palette.border
        } else {
            palette.bg
        },
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
    if enabled && response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    let color = if enabled {
        palette.accent
    } else {
        palette.muted
    };
    let c = rect.center();
    // Top arrow pointing right, bottom arrow pointing left.
    for (y, dir) in [(c.y - 5.0, 1.0f32), (c.y + 5.0, -1.0f32)] {
        let tail = Pos2::new(c.x - 9.0 * dir, y);
        let tip = Pos2::new(c.x + 9.0 * dir, y);
        painter.line_segment([tail, tip], Stroke::new(2.0, color));
        painter.line_segment(
            [tip, Pos2::new(tip.x - 5.0 * dir, y - 4.0)],
            Stroke::new(2.0, color),
        );
        painter.line_segment(
            [tip, Pos2::new(tip.x - 5.0 * dir, y + 4.0)],
            Stroke::new(2.0, color),
        );
    }
    response
}

/// Prev/Next file buttons, right-aligned. In right-to-left layout
/// the first widget added is the rightmost, so Next is added first
/// and Prev ends up to its left. Returns -1, 0 or +1.
/// Width of an icon+label nav button, matching `icon_button`.
fn nav_button_width(ui: &egui::Ui, label: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(14.0), Color32::WHITE)
        .size()
        .x
        + 38.0
}

/// Header strip above the diff panel(s). Prev sits at the far LEFT
/// (before the diff), Next at the far RIGHT (after the diff), the
/// current position (file x/y, hunk x/y) just left of Next, and with
/// a loaded side-by-side comparison the swap button centered between
/// the two panels (on the divider), with margin on both sides.
/// Branch names are not shown in this strip: each panel shows its
/// branch inside its own header (see `panel_branch_headers_ui`).
/// Prev/Next disable at the first/last stop, with tooltips saying
/// so. Returns (swap_clicked, nav_delta, back_clicked).
fn panel_header_ui(
    ui: &mut egui::Ui,
    has_branches: bool,
    center_label: Option<(&str, &str)>,
    position: Option<PositionInfo>,
    palette: &Palette,
    split_ratio: f32,
    prev_key: &str,
    next_key: &str,
) -> (bool, isize, bool) {
    const SWAP_W: f32 = 36.0;
    const EDGE: f32 = 10.0;
    let mut swap_clicked = false;
    let mut nav_delta = 0;
    let mut back_clicked = false;
    let (can_prev, can_next) = position
        .map(|pos| (pos.can_prev, pos.can_next))
        .unwrap_or((true, true));
    egui::Frame::new()
        .fill(palette.panel_bg)
        .stroke(Stroke::new(1.0, palette.border))
        // No horizontal frame margin: the header spans the full panel
        // width so the swap button aligns with the divider below.
        .inner_margin(Margin::symmetric(0, 6))
        .show(ui, |ui| {
            let total = ui.available_width();
            // Narrow windows: Prev/Next drop their labels (tooltips
            // keep the meaning) so position/swap never overflow.
            let compact_nav = total < 520.0;
            let prev_w = if compact_nav {
                32.0
            } else {
                nav_button_width(ui, "Prev file")
            };
            let next_w = if compact_nav {
                32.0
            } else {
                nav_button_width(ui, "Next file")
            };
            // Position text, shortened on narrow windows so Prev,
            // swap and Next never crowd each other out.
            let position_text = position.map(|pos| {
                if total >= 640.0 {
                    match pos.hunk {
                        Some((hunk, hunks)) => format!(
                            "File {}/{} \u{00b7} Hunk {hunk}/{hunks}",
                            pos.file_pos, pos.file_total
                        ),
                        None => format!("File {}/{}", pos.file_pos, pos.file_total),
                    }
                } else if total >= 460.0 {
                    match pos.hunk {
                        Some((hunk, hunks)) => {
                            format!(
                                "{}/{} \u{00b7} {hunk}/{hunks}",
                                pos.file_pos, pos.file_total
                            )
                        }
                        None => format!("{}/{}", pos.file_pos, pos.file_total),
                    }
                } else {
                    format!("{}/{}", pos.file_pos, pos.file_total)
                }
            });
            let position_w = position_text
                .as_deref()
                .map(|text| {
                    ui.painter()
                        .layout_no_wrap(text.to_owned(), FontId::proportional(14.0), palette.text)
                        .size()
                        .x
                })
                .unwrap_or(0.0);
            let right_w = EDGE
                + next_w
                + if position_w > 0.0 {
                    10.0 + position_w
                } else {
                    0.0
                };
            let divider = total * split_ratio.clamp(0.2, 0.8);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // Prev: far left, before the diff.
                ui.add_space(EDGE);
                let prev_clicked = if compact_nav {
                    icon_only_button_enabled(ui, palette, Icon::Prev, false, can_prev)
                } else {
                    icon_button_enabled(ui, palette, Icon::Prev, "Prev file", false, can_prev)
                }
                .on_hover_text(if can_prev {
                    format!("Previous diff (hunk), then previous file ({prev_key})")
                } else {
                    "Already at the first diff".to_owned()
                })
                .clicked();
                if prev_clicked {
                    nav_delta = -1;
                }
                let mut left_end = EDGE + prev_w;
                // Single-commit view: Back to the full branch
                // comparison, then which commit this is (truncated
                // to the space before the swap / right group, full
                // subject in the tooltip).
                if let Some((label, tooltip)) = center_label {
                    ui.add_space(8.0);
                    if icon_button(ui, palette, Icon::Back, "All changes", false)
                        .on_hover_text("Back to the full branch comparison")
                        .clicked()
                    {
                        back_clicked = true;
                    }
                    left_end += 8.0 + nav_button_width(ui, "All changes") + 10.0;
                    ui.add_space(10.0);
                    let limit = if has_branches {
                        divider - SWAP_W / 2.0 - 12.0
                    } else {
                        total - right_w - 12.0
                    };
                    let label_w = (limit - left_end).clamp(0.0, 320.0);
                    if label_w >= 40.0 {
                        ui.add_sized(
                            [label_w, 28.0],
                            egui::Label::new(RichText::new(label).color(palette.muted)).truncate(),
                        )
                        .on_hover_text(tooltip.to_owned());
                        left_end += label_w;
                    }
                }
                if has_branches {
                    // Swap centered exactly on the panel divider, with
                    // breathing room on both sides.
                    let spacer = (divider - SWAP_W / 2.0 - left_end).max(12.0);
                    ui.add_space(spacer);
                    if swap_button(ui, true, palette)
                        .on_hover_text(
                            "Swap base and head (only shown when both branches are loaded)",
                        )
                        .clicked()
                    {
                        swap_clicked = true;
                    }
                }
                // Position + Next: far right, after the diff. In
                // right-to-left layout Next is added first so it
                // lands at the edge, position just left of it.
                let remaining = ui.available_width();
                ui.allocate_ui_with_layout(
                    Vec2::new(remaining, 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(EDGE);
                        let next_clicked = if compact_nav {
                            icon_only_button_enabled(ui, palette, Icon::Next, false, can_next)
                        } else {
                            icon_button_enabled(
                                ui,
                                palette,
                                Icon::Next,
                                "Next file",
                                false,
                                can_next,
                            )
                        }
                        .on_hover_text(if can_next {
                            format!("Next diff (hunk), then next file ({next_key})")
                        } else {
                            "Already at the last diff".to_owned()
                        })
                        .clicked();
                        if next_clicked {
                            nav_delta = 1;
                        }
                        if let (Some(text), Some(pos)) = (&position_text, position) {
                            ui.add_space(10.0);
                            let tooltip = match pos.hunk {
                                Some((hunk, hunks)) => format!(
                                    "Current position: file {} of {}, hunk {hunk} of {hunks}",
                                    pos.file_pos, pos.file_total
                                ),
                                None => format!(
                                    "Current position: file {} of {}",
                                    pos.file_pos, pos.file_total
                                ),
                            };
                            ui.label(RichText::new(text).color(palette.muted))
                                .on_hover_text(tooltip);
                        }
                    },
                );
            });
        });
    (swap_clicked, nav_delta, back_clicked)
}

/// Branch name inside each side-by-side panel, at the top of the
/// panel frame: left panel shows the base branch, right panel the
/// head branch (branch icon + name, truncated, full name in the
/// tooltip). Widths follow the draggable split ratio so each header
/// sits over its own panel.
fn panel_branch_headers_ui(
    ui: &mut egui::Ui,
    base: &str,
    head: &str,
    palette: &Palette,
    split_ratio: f32,
) {
    let total = ui.available_width();
    let divider = total * split_ratio.clamp(0.2, 0.8);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, 32.0), Sense::hover());
    let panels = [
        (
            Rect::from_min_max(rect.min, Pos2::new(rect.min.x + divider - 1.0, rect.max.y)),
            base,
            "Base",
        ),
        (
            Rect::from_min_max(Pos2::new(rect.min.x + divider + 1.0, rect.min.y), rect.max),
            head,
            "Head",
        ),
    ];
    for (i, (panel, branch, role)) in panels.into_iter().enumerate() {
        let response = ui.interact(
            panel,
            ui.scope_id().with(("panel_branch", i)),
            Sense::hover(),
        );
        response.on_hover_text(format!("{role}: {branch}"));
        let painter = ui.painter_at(panel);
        painter.rect(
            panel,
            0.0,
            palette.panel_bg,
            Stroke::new(1.0, palette.border),
            egui::StrokeKind::Inside,
        );
        draw_icon(
            &painter,
            Rect::from_center_size(
                Pos2::new(panel.min.x + 18.0, panel.center().y),
                Vec2::splat(18.0),
            ),
            Icon::Branch,
            palette.muted,
        );
        // Clip so a long branch name truncates inside its own panel
        // instead of spilling across the divider.
        let text_rect = Rect::from_min_max(
            Pos2::new(panel.min.x + 32.0, panel.min.y),
            Pos2::new(panel.max.x - 10.0, panel.max.y),
        );
        painter.with_clip_rect(text_rect).text(
            Pos2::new(text_rect.min.x, panel.center().y),
            egui::Align2::LEFT_CENTER,
            branch,
            FontId::proportional(14.0),
            palette.text,
        );
    }
}
/// Painter-drawn collapse/expand chevron (down = expanded, right = collapsed).
fn chevron_button(ui: &mut egui::Ui, collapsed: bool, palette: &Palette) -> egui::Response {
    // Same 28px column as the eye button, so tree chevrons and
    // file eyes align in one column at every depth.
    let (rect, response) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 10.0, palette.border);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.0),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    let c = rect.center();
    let pts = if collapsed {
        [
            Pos2::new(c.x - 3.0, c.y - 6.0),
            Pos2::new(c.x + 4.0, c.y),
            Pos2::new(c.x - 3.0, c.y + 6.0),
        ]
    } else {
        [
            Pos2::new(c.x - 6.0, c.y - 3.0),
            Pos2::new(c.x, c.y + 4.0),
            Pos2::new(c.x + 6.0, c.y - 3.0),
        ]
    };
    painter.line_segment([pts[0], pts[1]], Stroke::new(2.0, palette.muted));
    painter.line_segment([pts[1], pts[2]], Stroke::new(2.0, palette.muted));
    response
}

/// Viewed toggle: a proper open eye when viewed (almond outline,
/// iris ring, filled pupil with a highlight, accent color) and a
/// clearly closed eye when not viewed (curved eyelid bowing down
/// with three lashes and a faint crease above, muted). Clicking
/// toggles the viewed state.
fn eye_button(ui: &mut egui::Ui, viewed: bool, palette: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 10.0, palette.border);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.0),
            7.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }
    let center = rect.center();
    if viewed {
        let color = palette.accent;
        // Almond outline: upper and lower arcs meeting at the
        // corners (round caps via small filled circles there).
        let (w, h) = (10.5, 6.2);
        let mut top = Vec::new();
        let mut bottom = Vec::new();
        for i in 0..=16 {
            let t = i as f32 / 16.0;
            let x = center.x - w + 2.0 * w * t;
            let bulge = (std::f32::consts::PI * t).sin() * h;
            top.push(Pos2::new(x, center.y - bulge));
            bottom.push(Pos2::new(x, center.y + bulge));
        }
        for pair in top.windows(2).chain(bottom.windows(2)) {
            painter.line_segment([pair[0], pair[1]], Stroke::new(1.9, color));
        }
        for corner in [top[0], top[16]] {
            painter.circle_filled(corner, 0.95, color);
        }
        // Iris ring + pupil + highlight.
        painter.circle_stroke(center, 3.6, Stroke::new(1.8, color));
        painter.circle_filled(center, 2.1, color);
        painter.circle_filled(Pos2::new(center.x - 1.1, center.y - 1.1), 0.8, palette.bg);
    } else {
        let color = if response.hovered() {
            palette.text
        } else {
            palette.muted
        };
        // Faint eyelid crease above the closed eye.
        let mut crease = Vec::new();
        for i in 0..=16 {
            let t = i as f32 / 16.0;
            let x = center.x - 8.0 + 16.0 * t;
            let y = center.y - 5.5 + (std::f32::consts::PI * t).sin() * 2.0;
            crease.push(Pos2::new(x, y));
        }
        let crease_color = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 130);
        for pair in crease.windows(2) {
            painter.line_segment([pair[0], pair[1]], Stroke::new(1.2, crease_color));
        }
        // Closed eyelid: one smooth curve bowing downward.
        let mut lid = Vec::new();
        for i in 0..=16 {
            let t = i as f32 / 16.0;
            let x = center.x - 10.0 + 20.0 * t;
            let y = center.y - 2.0 + (std::f32::consts::PI * t).sin() * 5.5;
            lid.push(Pos2::new(x, y));
        }
        for pair in lid.windows(2) {
            painter.line_segment([pair[0], pair[1]], Stroke::new(2.0, color));
        }
        for end in [lid[0], lid[16]] {
            painter.circle_filled(end, 1.0, color);
        }
        // Three lashes hanging from the lid.
        for (t, dx) in [(0.25f32, -2.0f32), (0.5, 0.0), (0.75, 2.0)] {
            let x = center.x - 10.0 + 20.0 * t;
            let y = center.y - 2.0 + (std::f32::consts::PI * t).sin() * 5.5;
            let start = Pos2::new(x, y);
            let end = Pos2::new(x + dx, y + 3.4);
            painter.line_segment([start, end], Stroke::new(1.8, color));
            painter.circle_filled(end, 0.9, color);
        }
    }
    response
}

fn fit_size(size: Vec2, max_w: f32, max_h: f32) -> Vec2 {
    if size.x <= 0.0 || size.y <= 0.0 {
        return Vec2::new(max_w, max_h);
    }
    let scale = (max_w / size.x).min(max_h / size.y).min(1.0);
    size * scale
}

fn draw_texture(ui: &mut egui::Ui, tex: &TextureHandle, size: Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter_at(rect).image(
        tex.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Index version of `pair_hunk_lines`: (base line, head line) pairs.
fn pair_hunk_indices(hunk: &crate::diff::Hunk) -> Vec<(Option<usize>, Option<usize>)> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < hunk.lines.len() {
        match hunk.lines[i].kind {
            LineKind::Context => {
                rows.push((Some(i), Some(i)));
                i += 1;
            }
            LineKind::Removed | LineKind::Added => {
                let start = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Removed {
                    i += 1;
                }
                let removed = start..i;
                let add_start = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Added {
                    i += 1;
                }
                let added = add_start..i;
                for j in 0..removed.len().max(added.len()) {
                    rows.push((removed.clone().nth(j), added.clone().nth(j)));
                }
            }
        }
    }
    rows
}

/// GitHub raw file contents at a ref (branch, tag or commit SHA):
/// `GET /repos/:owner/:repo/contents/:path?ref=…` with
/// `Accept: application/vnd.github.raw+json`.
pub fn github_content_url(owner_repo: &str, path: &str, git_ref: &str) -> String {
    format!(
        "https://api.github.com/repos/{}/contents/{}?ref={}",
        owner_repo,
        encode_path(path),
        percent_encode(git_ref)
    )
}

/// GitLab raw file contents at a ref (branch, tag or commit SHA):
/// `GET /projects/:id/repository/files/:path/raw?ref=…`.
pub fn gitlab_content_url(instance: &str, project: &str, path: &str, git_ref: &str) -> String {
    format!(
        "{}/api/v4/projects/{}/repository/files/{}/raw?ref={}",
        instance.trim_end_matches('/'),
        percent_encode(project),
        percent_encode(path),
        percent_encode(git_ref)
    )
}

/// GitLab merge-base commit of two refs:
/// `GET /projects/:id/repository/merge_base?refs[]=…&refs[]=…`.
pub fn gitlab_merge_base_url(instance: &str, project: &str, base: &str, head: &str) -> String {
    format!(
        "{}/api/v4/projects/{}/repository/merge_base?refs%5B%5D={}&refs%5B%5D={}",
        instance.trim_end_matches('/'),
        percent_encode(project),
        percent_encode(base),
        percent_encode(head)
    )
}

pub fn azure_base_url(org: &str, project: &str, repo: &str) -> String {
    format!(
        "https://dev.azure.com/{}/{}/_apis/git/repositories/{}",
        percent_encode(org),
        percent_encode(project),
        percent_encode(repo)
    )
}

/// Changes requested per Azure call. `diffs/commits` defaults to
/// `$top=100`, which would silently truncate larger comparisons;
/// ask for far more and surface `allChangesIncluded: false` (see
/// `AzureChanges::truncated`) if the server still caps the list.
pub const AZURE_CHANGES_TOP: u32 = 10_000;

/// `GET diffs/commits` (REST 7.1): changed files between two
/// versions. `diffCommonCommit=true` diffs merge-base → target
/// (three-dot, like local git / GitHub); the response's
/// `commonCommit` is where base-side contents are then fetched.
pub fn azure_diffs_url(
    base_url: &str,
    base: &str,
    base_version_type: &str,
    target: &str,
    target_version_type: &str,
) -> String {
    format!(
        "{base_url}/diffs/commits?baseVersion={}&baseVersionType={base_version_type}\
         &targetVersion={}&targetVersionType={target_version_type}\
         &diffCommonCommit=true&$top={AZURE_CHANGES_TOP}&api-version=7.1",
        percent_encode(base),
        percent_encode(target)
    )
}

/// `GET commits/{commitId}/changes` (REST 7.1): a root commit's own
/// change list (note `top`, not `$top`, on this endpoint).
pub fn azure_commit_changes_url(base_url: &str, commit_id: &str) -> String {
    format!(
        "{base_url}/commits/{}/changes?top={AZURE_CHANGES_TOP}&api-version=7.1",
        percent_encode(commit_id)
    )
}

/// `GET commits` (REST 7.1) with compare/item versions: commits on
/// `head` that are not on `base`.
pub fn azure_commits_url(base_url: &str, base: &str, head: &str) -> String {
    format!(
        "{base_url}/commits?searchCriteria.compareVersion.version={}\
         &searchCriteria.compareVersion.versionType=branch\
         &searchCriteria.itemVersion.version={}\
         &searchCriteria.itemVersion.versionType=branch\
         &searchCriteria.$top=1000&api-version=7.1",
        percent_encode(base),
        percent_encode(head)
    )
}

/// `GET items` (REST 7.1) for one file's raw contents. Callers must
/// send `Accept: application/octet-stream` to get bytes instead of
/// the GitItem JSON wrapper (`$format` only accepts `json`/`zip`,
/// and `includeContent` only applies to the JSON form).
/// `resolveLfs=true` returns real LFS contents, not pointer files.
pub fn azure_item_url(base_url: &str, path: &str, version: &str, version_type: &str) -> String {
    format!(
        "{base_url}/items?path={}&versionDescriptor.version={}\
         &versionDescriptor.versionType={version_type}&resolveLfs=true&api-version=7.1",
        percent_encode(&format!("/{}", path.trim_start_matches('/'))),
        percent_encode(version)
    )
}

/// GitLab Web IDE (its VS Code-based editor) URL for one file on a
/// branch: `{instance}/-/ide/project/{project}/edit/{ref}/-/{path}`.
/// GitLab has no vscode.dev route, so this is the web-editor link;
/// it works on self-hosted instances too.
pub fn gitlab_web_ide_url(instance: &str, project: &str, git_ref: &str, path: &str) -> String {
    format!(
        "{}/-/ide/project/{}/edit/{}/-/{}",
        instance.trim_end_matches('/'),
        encode_path(project.trim_matches('/')),
        encode_path(git_ref),
        encode_path(path.trim_start_matches('/'))
    )
}

/// GitLab file-view URL at a ref (used for single-commit views,
/// where the Web IDE's branch-edit route does not apply).
pub fn gitlab_blob_url(
    instance: &str,
    project: &str,
    git_ref: &str,
    path: &str,
    line_no: u32,
) -> String {
    format!(
        "{}/{}/-/blob/{}/{}#L{line_no}",
        instance.trim_end_matches('/'),
        encode_path(project.trim_matches('/')),
        encode_path(git_ref),
        encode_path(path.trim_start_matches('/'))
    )
}

/// VS Code for the Web link to an Azure Repos file. The documented
/// routes are `vscode.dev/azurerepos/{org}/{project}/{repo}` and
/// prefixing `vscode.dev/` to an Azure Repos URL to open a specific
/// repository/branch/tag; this uses the prefix form of the file URL
/// (`_git/{repo}?path=/…&version=GB{branch}` / `GC{commit}`) so the
/// branch/commit and file carry over. (`vscode.dev/azure` is the
/// Cloud Shell environment, not Azure Repos.)
pub fn azure_vscode_url(
    org: &str,
    project: &str,
    repo: &str,
    git_ref: &str,
    is_commit: bool,
    path: &str,
) -> String {
    format!(
        "https://vscode.dev/dev.azure.com/{}/{}/_git/{}?path=/{}&version={}{}",
        percent_encode(org),
        percent_encode(project),
        percent_encode(repo),
        encode_path(path.trim_start_matches('/')),
        if is_commit { "GC" } else { "GB" },
        percent_encode(git_ref)
    )
}

pub fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Encode a repo path segment-by-segment, keeping `/` separators.
pub fn encode_path(path: &str) -> String {
    path.split('/')
        .map(percent_encode)
        .collect::<Vec<_>>()
        .join("/")
}

pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0] as u32,
            *chunk.get(1).unwrap_or(&0) as u32,
            *chunk.get(2).unwrap_or(&0) as u32,
        ];
        let n = (b[0] << 16) | (b[1] << 8) | b[2];
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Distinct, actionable message per HTTP status, shared by the GUI
/// and the headless CLI/MCP summary. The provider's own `message`
/// field (GitHub/GitLab/Azure error JSON) is shown when present
/// instead of a raw body dump.
pub fn http_error_message(provider: &str, status: u16, status_text: &str, body: &str) -> String {
    let hint = match (provider, status) {
        ("Azure DevOps", 401) => {
            " — authentication failed: check the organization name and that the PAT is valid and not expired (private projects need a PAT with Code: Read)."
        }
        ("Azure DevOps", 403) => {
            " — forbidden: the PAT may lack the Code: Read scope, or the account has no access to this project/repository."
        }
        ("Azure DevOps", 404) => {
            " — not found: check the organization, project, repository and branch names (Azure also returns 404 when the account/PAT cannot see the project)."
        }
        (_, 401) => " — authentication failed: check your token/PAT.",
        (_, 403) => " — forbidden: token may lack permission, or rate limit hit.",
        (_, 404) => {
            " — not found: check the repo/project and branch names (private repos also return 404 without a valid token)."
        }
        _ => "",
    };
    let detail = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message").and_then(|m| match m {
                serde_json::Value::String(s) => Some(s.clone()),
                // GitLab sometimes nests field errors in an object.
                other => Some(other.to_string()),
            })
        })
        .unwrap_or_else(|| body.chars().take(300).collect());
    let detail = detail.trim();
    if detail.is_empty() {
        format!("{provider} returned {status} {status_text}{hint}")
    } else {
        format!("{provider} returned {status} {status_text}{hint}\n{detail}")
    }
}

fn provider_http_error(provider: &str, resp: &ehttp::Response) -> String {
    http_error_message(
        provider,
        resp.status,
        &resp.status_text,
        resp.text().unwrap_or(""),
    )
}

fn github_error(resp: &ehttp::Response) -> String {
    provider_http_error("GitHub", resp)
}

fn decode_image(bytes: &[u8]) -> Result<DecodedImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("Could not decode image: {e}"))?;
    // Cap texture size for very large images.
    let img = if img.width() > 2048 || img.height() > 2048 {
        img.thumbnail(2048, 2048)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok(DecodedImage {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run_git(repo: &str, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

#[cfg(target_arch = "wasm32")]
pub fn run_git(_repo: &str, _args: &[&str]) -> Result<String, String> {
    Err("git is not available in the browser".into())
}

fn local_git_show(repo: &str, git_ref: &str, path: &str) -> Result<Vec<u8>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .arg("show")
            .arg(format!("{git_ref}:{path}"))
            .output()
            .map_err(|e| format!("could not run git: {e}"))?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (repo, git_ref, path);
        Err("git is not available in the browser".into())
    }
}

pub fn parse_git_log(text: &str) -> Vec<CommitInfo> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\u{1f}');
            Some(CommitInfo {
                hash: parts.next()?.to_owned(),
                parents: parts
                    .next()?
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect(),
                short_hash: parts.next()?.to_owned(),
                author: parts.next()?.to_owned(),
                date: parts.next()?.to_owned(),
                subject: parts.next().unwrap_or("").to_owned(),
            })
        })
        .collect()
}

pub fn parse_github_commits(bytes: &[u8]) -> Result<Vec<CommitInfo>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
    let commits = value
        .get("commits")
        .and_then(|c| c.as_array())
        .ok_or("GitHub compare response has no commits array")?;
    Ok(commits
        .iter()
        .map(|c| {
            let sha = c.get("sha").and_then(|s| s.as_str()).unwrap_or("");
            let commit = c.get("commit");
            let author = commit
                .and_then(|c| c.get("author"))
                .and_then(|a| a.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_owned();
            let date = commit
                .and_then(|c| c.get("author"))
                .and_then(|a| a.get("date"))
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .chars()
                .take(10)
                .collect();
            let subject = commit
                .and_then(|c| c.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
                .to_owned();
            CommitInfo {
                hash: sha.to_owned(),
                short_hash: sha.chars().take(7).collect(),
                parents: c
                    .get("parents")
                    .and_then(|p| p.as_array())
                    .map(|parents| {
                        parents
                            .iter()
                            .filter_map(|p| p.get("sha").and_then(|s| s.as_str()))
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                author,
                date,
                subject,
            }
        })
        .collect())
}

/// Merge-base commit SHA from a GitHub compare JSON response
/// (`merge_base_commit.sha`): the base side of the three-dot diff.
pub fn parse_github_merge_base(bytes: &[u8]) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
    value
        .get("merge_base_commit")
        .and_then(|c| c.get("sha"))
        .and_then(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "GitHub compare response has no merge_base_commit".to_owned())
}

/// Merge-base commit id from a GitLab `repository/merge_base`
/// response (a commit object with `id`).
pub fn parse_gitlab_merge_base(bytes: &[u8]) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid GitLab JSON: {e}"))?;
    value
        .get("id")
        .and_then(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "GitLab merge_base response has no commit id".to_owned())
}

/// GitLab diff objects (compare `diffs` array, or the commit-diff
/// endpoint's top-level array) -> unified diff text.
fn gitlab_diffs_to_text(diffs: &[serde_json::Value]) -> String {
    let mut text = String::new();
    for diff in diffs {
        let old_path = diff.get("old_path").and_then(|p| p.as_str()).unwrap_or("");
        let new_path = diff
            .get("new_path")
            .and_then(|p| p.as_str())
            .unwrap_or(old_path);
        let new_file = diff
            .get("new_file")
            .and_then(|b| b.as_bool())
            .unwrap_or(false);
        let deleted = diff
            .get("deleted_file")
            .and_then(|b| b.as_bool())
            .unwrap_or(false);
        let renamed = diff
            .get("renamed_file")
            .and_then(|b| b.as_bool())
            .unwrap_or(false);
        text.push_str(&format!("diff --git a/{old_path} b/{new_path}\n"));
        if new_file {
            text.push_str("new file mode 100644\n");
        }
        if deleted {
            text.push_str("deleted file mode 100644\n");
        }
        if renamed {
            text.push_str(&format!("rename from {old_path}\nrename to {new_path}\n"));
        }
        let body = diff.get("diff").and_then(|d| d.as_str()).unwrap_or("");
        if body.is_empty() {
            // Binary or mode-only change.
            text.push_str(&format!(
                "Binary files a/{old_path} and b/{new_path} differ\n"
            ));
        } else {
            text.push_str(&format!(
                "--- {}\n+++ {}\n",
                if new_file {
                    "/dev/null".to_owned()
                } else {
                    format!("a/{old_path}")
                },
                if deleted {
                    "/dev/null".to_owned()
                } else {
                    format!("b/{new_path}")
                }
            ));
            text.push_str(body);
            if !body.ends_with('\n') {
                text.push('\n');
            }
        }
    }
    text
}

/// GitLab single-commit diff API (`repository/commits/:sha/diff`,
/// a top-level array of diff objects) -> unified diff text.
pub fn parse_gitlab_commit_diff(bytes: &[u8]) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid GitLab JSON: {e}"))?;
    let diffs = value
        .as_array()
        .ok_or("GitLab commit diff response is not an array")?;
    Ok(gitlab_diffs_to_text(diffs))
}

/// GitLab compare API -> (unified diff text, commits).
pub fn parse_gitlab_compare(bytes: &[u8]) -> Result<(String, Vec<CommitInfo>), String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid GitLab JSON: {e}"))?;
    let text = value
        .get("diffs")
        .and_then(|d| d.as_array())
        .map(|diffs| gitlab_diffs_to_text(diffs))
        .unwrap_or_default();
    let commits = value
        .get("commits")
        .and_then(|c| c.as_array())
        .map(|commits| {
            commits
                .iter()
                .map(|c| CommitInfo {
                    hash: c
                        .get("id")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    short_hash: c
                        .get("short_id")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    parents: c
                        .get("parent_ids")
                        .and_then(|p| p.as_array())
                        .map(|parents| {
                            parents
                                .iter()
                                .filter_map(|p| p.as_str())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    author: c
                        .get("author_name")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    date: c
                        .get("authored_date")
                        .or_else(|| c.get("created_at"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(10)
                        .collect(),
                    subject: c
                        .get("title")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((text, commits))
}

/// Parse a `diffs/commits` or `commits/{id}/changes` response
/// (REST 7.1): `changes[]` of `{item: {path, isFolder, …},
/// changeType, originalPath?}`, plus `commonCommit`,
/// `allChangesIncluded` and `changeCounts` on the diffs form.
pub fn parse_azure_changes(bytes: &[u8]) -> Result<AzureChanges, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid Azure DevOps JSON: {e}"))?;
    let raw_changes = value
        .get("changes")
        .and_then(|c| c.as_array())
        .ok_or("Azure DevOps diff response has no changes array")?;
    // Truncation: explicit flag when present; otherwise compare
    // `changeCounts` (which counts folders too) with the raw list.
    let truncated = match value.get("allChangesIncluded").and_then(|b| b.as_bool()) {
        Some(all) => !all,
        None => value
            .get("changeCounts")
            .and_then(|c| c.as_object())
            .map(|counts| {
                counts.values().filter_map(|n| n.as_u64()).sum::<u64>() > raw_changes.len() as u64
            })
            .unwrap_or(false),
    };
    let changes = raw_changes
        .iter()
        .filter(|c| {
            !c.get("item")
                .and_then(|i| i.get("isFolder"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false)
        })
        .filter_map(|c| {
            let path = c
                .get("item")
                .and_then(|i| i.get("path"))
                .and_then(|p| p.as_str())?
                .to_owned();
            let original_path = c
                .get("originalPath")
                .and_then(|p| p.as_str())
                .filter(|p| !p.is_empty())
                .map(str::to_owned);
            let change_type = c
                .get("changeType")
                .and_then(|t| t.as_str())
                .unwrap_or("edit")
                .to_ascii_lowercase();
            Some(AzureChange {
                path,
                original_path,
                change_type,
            })
        })
        .collect();
    Ok(AzureChanges {
        changes,
        common_commit: value
            .get("commonCommit")
            .and_then(|c| c.as_str())
            .filter(|c| !c.is_empty())
            .map(str::to_owned),
        truncated,
    })
}

pub fn parse_azure_commits(bytes: &[u8]) -> Result<Vec<CommitInfo>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid Azure DevOps JSON: {e}"))?;
    let commits = value
        .get("value")
        .and_then(|c| c.as_array())
        .ok_or("Azure DevOps commits response has no value array")?;
    Ok(commits
        .iter()
        .map(|c| {
            let id = c.get("commitId").and_then(|s| s.as_str()).unwrap_or("");
            CommitInfo {
                hash: id.to_owned(),
                short_hash: id.chars().take(7).collect(),
                parents: c
                    .get("parents")
                    .and_then(|p| p.as_array())
                    .map(|parents| {
                        parents
                            .iter()
                            .filter_map(|p| p.as_str())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                author: c
                    .get("author")
                    .and_then(|a| a.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_owned(),
                date: c
                    .get("author")
                    .and_then(|a| a.get("date"))
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(10)
                    .collect(),
                subject: c
                    .get("comment")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned(),
            }
        })
        .collect())
}

/// Generate a git-style unified diff for one file from its base /
/// head contents, through the shared regeneration engine (context
/// radius + ignore-whitespace), so text consumers (CLI summary)
/// agree with the GUI derivation. `old_path` differs from
/// `new_path` for renames.
pub fn make_unified_diff(
    old_path: &str,
    new_path: &str,
    base: &str,
    head: &str,
    settings: DiffSettings,
    added: bool,
    deleted: bool,
) -> String {
    let hunks = regenerate_hunks(base, head, settings);
    let mut out = format!("diff --git a/{old_path} b/{new_path}\n");
    if added {
        out.push_str("new file mode 100644\n");
    }
    if deleted {
        out.push_str("deleted file mode 100644\n");
    }
    if old_path != new_path && !added && !deleted {
        out.push_str(&format!("rename from {old_path}\nrename to {new_path}\n"));
    }
    if !hunks.is_empty() {
        out.push_str(&format!(
            "--- {}\n+++ {}\n",
            if added {
                "/dev/null".to_owned()
            } else {
                format!("a/{old_path}")
            },
            if deleted {
                "/dev/null".to_owned()
            } else {
                format!("b/{new_path}")
            }
        ));
        for hunk in &hunks {
            out.push_str(&hunk.header());
            out.push('\n');
            for line in &hunk.lines {
                out.push(match line.kind {
                    LineKind::Context => ' ',
                    LineKind::Added => '+',
                    LineKind::Removed => '-',
                });
                out.push_str(&line.text);
                out.push('\n');
            }
        }
    }
    out
}

/// Unified-diff text for one Azure change given its fetched base /
/// head contents (`None` = side not fetched: added/deleted file, or
/// a failed fetch). Images and other binary contents become a
/// `Binary files \u{2026} differ` entry, like git. The GUI derives
/// its display from the same contents via `crate::regen`; this text
/// form serves the CLI `--summary` counts.
pub fn azure_change_diff_text(
    change: &AzureChange,
    base: Option<&[u8]>,
    head: Option<&[u8]>,
    settings: DiffSettings,
) -> String {
    let old_path = change.old_path();
    let new_path = change.new_path();
    let binary = is_image_path(old_path)
        || is_image_path(new_path)
        || base.is_some_and(|b| b.contains(&0))
        || head.is_some_and(|b| b.contains(&0));
    if binary {
        let mut out = format!("diff --git a/{old_path} b/{new_path}\n");
        if change.is_add() {
            out.push_str("new file mode 100644\n");
        }
        if change.is_delete() {
            out.push_str("deleted file mode 100644\n");
        }
        if old_path != new_path && !change.is_add() && !change.is_delete() {
            out.push_str(&format!("rename from {old_path}\nrename to {new_path}\n"));
        }
        out.push_str(&format!(
            "Binary files a/{old_path} and b/{new_path} differ\n"
        ));
        return out;
    }
    let base_text = base
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let head_text = head
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    make_unified_diff(
        old_path,
        new_path,
        &base_text,
        &head_text,
        settings,
        change.is_add(),
        change.is_delete(),
    )
}

// --- Viewed-state persistence (native file / web localStorage) ---

#[cfg(target_arch = "wasm32")]
fn viewed_state_key(title: &str) -> String {
    format!("diffosaur:viewed:{title}")
}

fn save_viewed_state(title: &str, paths: &[String]) {
    let Ok(_json) = serde_json::to_string(paths) else {
        return;
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let dir = std::path::Path::new(&home).join(".diffosaur");
            if std::fs::create_dir_all(&dir).is_ok() {
                // One JSON object: title -> [viewed paths]. Tokens are
                // never stored here.
                let file = dir.join("viewed.json");
                let mut map: serde_json::Map<String, serde_json::Value> = std::fs::read(&file)
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default();
                map.insert(
                    title.to_owned(),
                    serde_json::Value::Array(
                        paths
                            .iter()
                            .map(|p| serde_json::Value::String(p.clone()))
                            .collect(),
                    ),
                );
                if let Ok(text) = serde_json::to_string(&map) {
                    let _ = std::fs::write(file, text);
                }
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = eframe::web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                let _ = storage.set_item(&viewed_state_key(title), &_json);
            }
        }
    }
}

fn load_viewed_state(title: &str) -> Vec<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let file = std::path::Path::new(&home)
                .join(".diffosaur")
                .join("viewed.json");
            if let Ok(bytes) = std::fs::read(file) {
                if let Ok(map) =
                    serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes)
                {
                    if let Some(paths) = map.get(title).and_then(|v| v.as_array()) {
                        return paths
                            .iter()
                            .filter_map(|p| p.as_str().map(str::to_owned))
                            .collect();
                    }
                }
            }
        }
        Vec::new()
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = eframe::web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                if let Ok(Some(json)) = storage.get_item(&viewed_state_key(title)) {
                    if let Ok(paths) = serde_json::from_str::<Vec<String>>(&json) {
                        return paths;
                    }
                }
            }
        }
        Vec::new()
    }
}

// --- Layout + Settings persistence (native file / web localStorage) ---
//
// One JSON object: panel layout, the Settings preferences (theme,
// view mode, hide whitespace, context lines, hide viewed), the
// sidebar grouping, and the last provider inputs (provider, repo,
// base/head and provider-specific fields) so they are restored on
// launch. Tokens/PATs are session-only and never part of this state:
// `RememberedInputs` has no token fields, so they cannot be written
// here even by accident. Older files without the newer keys load
// with defaults for the missing keys.

#[derive(Debug, Clone, PartialEq)]
struct LayoutState {
    split_ratio: f32,
    sidebar_width: f32,
    sidebar_collapsed: bool,
    theme: ThemePref,
    view_mode: ViewMode,
    ignore_whitespace: bool,
    context_lines: u32,
    hide_viewed: bool,
    sidebar_grouping: SidebarGrouping,
    shortcuts: ShortcutBindings,
    inputs: RememberedInputs,
}

impl Default for LayoutState {
    fn default() -> Self {
        Self {
            split_ratio: 0.5,
            sidebar_width: 300.0,
            sidebar_collapsed: false,
            theme: ThemePref::Dark,
            view_mode: ViewMode::Unified,
            ignore_whitespace: false,
            context_lines: 3,
            hide_viewed: false,
            sidebar_grouping: SidebarGrouping::Tree,
            shortcuts: ShortcutBindings::default(),
            inputs: RememberedInputs::default(),
        }
    }
}

fn remembered_inputs_json(inputs: &RememberedInputs) -> serde_json::Value {
    serde_json::json!({
        "provider": inputs.provider.as_str(),
        "repo_path": inputs.repo_path,
        "local_base": inputs.local_base,
        "local_head": inputs.local_head,
        "fetch_first": inputs.fetch_first,
        "github_repo": inputs.gh_owner_repo,
        "github_base": inputs.gh_base,
        "github_head": inputs.gh_head,
        "gitlab_instance": inputs.gl_instance,
        "gitlab_project": inputs.gl_project,
        "gitlab_base": inputs.gl_base,
        "gitlab_head": inputs.gl_head,
        "azure_org": inputs.az_org,
        "azure_project": inputs.az_project,
        "azure_repo": inputs.az_repo,
        "azure_base": inputs.az_base,
        "azure_head": inputs.az_head,
    })
}

fn parse_remembered_inputs(value: Option<&serde_json::Value>) -> RememberedInputs {
    let default = RememberedInputs::default();
    let Some(value) = value else {
        return default;
    };
    // Cap restored strings so a corrupt/hand-edited state file cannot
    // slow startup or break field layout with megabyte values.
    let text = |key: &str, fallback: &str| -> String {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .map(|v| v.chars().take(4096).collect())
            .unwrap_or_else(|| fallback.to_owned())
    };
    RememberedInputs {
        provider: value
            .get("provider")
            .and_then(|v| v.as_str())
            .and_then(SourceMode::parse)
            .unwrap_or(default.provider),
        repo_path: text("repo_path", &default.repo_path),
        local_base: text("local_base", &default.local_base),
        local_head: text("local_head", &default.local_head),
        fetch_first: value
            .get("fetch_first")
            .and_then(|v| v.as_bool())
            .unwrap_or(default.fetch_first),
        gh_owner_repo: text("github_repo", &default.gh_owner_repo),
        gh_base: text("github_base", &default.gh_base),
        gh_head: text("github_head", &default.gh_head),
        gl_instance: text("gitlab_instance", &default.gl_instance),
        gl_project: text("gitlab_project", &default.gl_project),
        gl_base: text("gitlab_base", &default.gl_base),
        gl_head: text("gitlab_head", &default.gl_head),
        az_org: text("azure_org", &default.az_org),
        az_project: text("azure_project", &default.az_project),
        az_repo: text("azure_repo", &default.az_repo),
        az_base: text("azure_base", &default.az_base),
        az_head: text("azure_head", &default.az_head),
    }
}

/// Custom shortcut bindings as JSON: only actions changed from
/// their default are written, e.g.
/// `{"toggle_theme": {"key": "D", "command": true}}`.
fn shortcuts_json(bindings: &ShortcutBindings) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for action in ShortcutAction::ALL {
        if bindings.is_default(action) {
            continue;
        }
        let binding = bindings.get(action);
        map.insert(
            action.id().to_owned(),
            serde_json::json!({
                "key": binding.key.name(),
                "command": binding.command,
                "alt": binding.alt,
                "shift": binding.shift,
            }),
        );
    }
    serde_json::Value::Object(map)
}

/// Restore custom bindings over the defaults. Unknown actions,
/// unparseable keys and bindings that would clash with another
/// (or a fixed) shortcut are ignored, so a hand-edited state
/// file can never leave two actions on one key.
fn parse_shortcuts(value: Option<&serde_json::Value>) -> ShortcutBindings {
    let mut bindings = ShortcutBindings::default();
    let Some(value) = value else {
        return bindings;
    };
    for action in ShortcutAction::ALL {
        let Some(entry) = value.get(action.id()) else {
            continue;
        };
        let Some(key) = entry
            .get("key")
            .and_then(|v| v.as_str())
            .and_then(egui::Key::from_name)
        else {
            continue;
        };
        let flag = |name: &str| entry.get(name).and_then(|v| v.as_bool()).unwrap_or(false);
        let binding = KeyBinding {
            key,
            command: flag("command"),
            alt: flag("alt"),
            shift: flag("shift"),
        };
        if bindings.conflict(action, binding).is_none() {
            bindings.set(action, binding);
        }
    }
    bindings
}

fn layout_state_json(state: &LayoutState) -> serde_json::Value {
    serde_json::json!({
        "split_ratio": state.split_ratio.clamp(0.2, 0.8),
        "sidebar_width": state.sidebar_width.clamp(200.0, 520.0),
        "sidebar_collapsed": state.sidebar_collapsed,
        "theme": state.theme.as_str(),
        "view_mode": match state.view_mode {
            ViewMode::Unified => "unified",
            ViewMode::Split => "split",
        },
        "ignore_whitespace": state.ignore_whitespace,
        "context_lines": state.context_lines,
        "hide_viewed": state.hide_viewed,
        "sidebar_grouping": state.sidebar_grouping.as_str(),
        "shortcuts": shortcuts_json(&state.shortcuts),
        "inputs": remembered_inputs_json(&state.inputs),
    })
}

fn parse_layout_state(value: &serde_json::Value) -> LayoutState {
    let default = LayoutState::default();
    LayoutState {
        split_ratio: value
            .get("split_ratio")
            .and_then(|v| v.as_f64())
            .map(|v| (v as f32).clamp(0.2, 0.8))
            .unwrap_or(default.split_ratio),
        sidebar_width: value
            .get("sidebar_width")
            .and_then(|v| v.as_f64())
            .map(|v| (v as f32).clamp(200.0, 520.0))
            .unwrap_or(default.sidebar_width),
        sidebar_collapsed: value
            .get("sidebar_collapsed")
            .and_then(|v| v.as_bool())
            .unwrap_or(default.sidebar_collapsed),
        theme: value
            .get("theme")
            .and_then(|v| v.as_str())
            .and_then(ThemePref::parse)
            .unwrap_or(default.theme),
        view_mode: match value.get("view_mode").and_then(|v| v.as_str()) {
            Some("split") => ViewMode::Split,
            _ => ViewMode::Unified,
        },
        ignore_whitespace: value
            .get("ignore_whitespace")
            .and_then(|v| v.as_bool())
            .unwrap_or(default.ignore_whitespace),
        context_lines: match value.get("context_lines").and_then(|v| v.as_u64()) {
            Some(n @ (3 | 10 | 25)) => n as u32,
            _ => default.context_lines,
        },
        hide_viewed: value
            .get("hide_viewed")
            .and_then(|v| v.as_bool())
            .unwrap_or(default.hide_viewed),
        sidebar_grouping: value
            .get("sidebar_grouping")
            .and_then(|v| v.as_str())
            .and_then(SidebarGrouping::parse)
            .unwrap_or(default.sidebar_grouping),
        shortcuts: parse_shortcuts(value.get("shortcuts")),
        inputs: parse_remembered_inputs(value.get("inputs")),
    }
}

fn load_layout_state() -> LayoutState {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let file = std::path::Path::new(&home)
                .join(".diffosaur")
                .join("layout.json");
            if let Ok(bytes) = std::fs::read(file) {
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    return parse_layout_state(&value);
                }
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = eframe::web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                if let Ok(Some(json)) = storage.get_item("diffosaur:layout") {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) {
                        return parse_layout_state(&value);
                    }
                }
            }
        }
    }
    LayoutState::default()
}

fn save_layout_state(state: &LayoutState) {
    let value = layout_state_json(state);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let dir = std::path::Path::new(&home).join(".diffosaur");
            if std::fs::create_dir_all(&dir).is_ok() {
                let _ = std::fs::write(dir.join("layout.json"), value.to_string());
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = eframe::web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                let _ = storage.set_item("diffosaur:layout", &value.to_string());
            }
        }
    }
}

/// Every search match as (file, hunk, line), case-insensitive,
/// across all files. Allocation-free per line (the needle is
/// lowercased once), so a 10,000-file diff scans without churn.
fn find_search_matches(diff: &ParsedDiff, query: &str) -> Vec<(usize, usize, usize)> {
    let needle = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    for (fi, file) in diff.files.iter().enumerate() {
        for (hi, hunk) in file.hunks.iter().enumerate() {
            for (li, line) in hunk.lines.iter().enumerate() {
                if contains_ascii_case_insensitive(&line.text, &needle) {
                    out.push((fi, hi, li));
                }
            }
        }
    }
    out
}

/// ASCII case-insensitive substring test; `needle_lower` must already
/// be ASCII-lowercased. Byte-window compare, no allocation.
fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    let (hay, needle) = (haystack.as_bytes(), needle_lower.as_bytes());
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|window| {
        window
            .iter()
            .zip(needle)
            .all(|(h, n)| h.to_ascii_lowercase() == *n)
    })
}

/// Apply the All files / single-file scope to the all-files match
/// list. `selected` is the shown file in single-file mode; in All
/// files mode `visible` (sorted, from the sidebar filter) limits
/// matches to files actually shown.
fn scope_search_matches(
    matches: &[(usize, usize, usize)],
    selected: Option<usize>,
    visible: Option<&[usize]>,
) -> Vec<(usize, usize, usize)> {
    matches
        .iter()
        .copied()
        .filter(|m| match selected {
            Some(file) => m.0 == file,
            None => visible.is_none_or(|v| v.binary_search(&m.0).is_ok()),
        })
        .collect()
}

/// Next/previous scoped match index, wrapping at both ends. With no
/// current match, Next goes to the first and Prev to the last.
fn next_search_index(current: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match current {
        Some(cur) if cur < len => (cur as isize + delta).rem_euclid(len as isize) as usize,
        _ if delta >= 0 => 0,
        _ => len - 1,
    })
}

/// Turning All files off: enter single-file mode on the file last
/// navigated to (keeping its nav stop), else the first visible file.
/// Returns (selected, nav stop to keep, if any).
fn single_file_selection(
    nav_current: Option<(usize, Option<usize>)>,
    first_visible: Option<usize>,
    file_count: usize,
) -> (Option<usize>, Option<(usize, Option<usize>)>) {
    if let Some((file, _)) = nav_current {
        if file < file_count {
            return (Some(file), nav_current);
        }
    }
    (first_visible.filter(|f| *f < file_count), None)
}

/// Ordered Prev/Next stops: one per hunk of each visible file, or a
/// single `(file, None)` stop for files in `single` (binary/image/
/// Markdown preview/whole file) and files without hunks.
fn build_nav_stops(
    hunk_counts: &[usize],
    visible: &[usize],
    single: &HashSet<usize>,
) -> Vec<(usize, Option<usize>)> {
    let mut stops = Vec::new();
    for &file in visible {
        let hunks = hunk_counts.get(file).copied().unwrap_or(0);
        if hunks == 0 || single.contains(&file) {
            stops.push((file, None));
        } else {
            stops.extend((0..hunks).map(|h| (file, Some(h))));
        }
    }
    stops
}

/// Next/previous stop from `current`, clamped at both ends (no wrap).
/// With no current stop, Next goes to the first stop and Prev to the
/// last. A stale current stop (filter/mode changed) resolves to the
/// nearest stop in the requested direction.
fn next_nav_stop(
    stops: &[(usize, Option<usize>)],
    current: Option<(usize, Option<usize>)>,
    delta: isize,
) -> Option<(usize, Option<usize>)> {
    if stops.is_empty() {
        return None;
    }
    let Some(current) = current else {
        return Some(if delta >= 0 {
            stops[0]
        } else {
            *stops.last().unwrap()
        });
    };
    if let Some(pos) = stops.iter().position(|s| *s == current) {
        let next = (pos as isize + delta).clamp(0, stops.len() as isize - 1);
        return Some(stops[next as usize]);
    }
    // Stale stop: order by (file, hunk) and take the nearest in the
    // requested direction, clamped to the ends.
    let key = |s: &(usize, Option<usize>)| (s.0, s.1.unwrap_or(0));
    if delta >= 0 {
        stops
            .iter()
            .find(|s| key(s) > key(&current))
            .copied()
            .or_else(|| stops.last().copied())
    } else {
        stops
            .iter()
            .rev()
            .find(|s| key(s) < key(&current))
            .copied()
            .or_else(|| stops.first().copied())
    }
}

/// Why Compare cannot run for these inputs, or `None` when it can.
/// Pure, so the disabled-Compare tooltip and the `run_*_compare`
/// validation cannot drift apart. `local_available` is false in the
/// browser build, where local repositories cannot be read.
fn compare_missing(inputs: &RememberedInputs, local_available: bool) -> Option<String> {
    let mut missing: Vec<&str> = Vec::new();
    match inputs.provider {
        SourceMode::Local => {
            if !local_available {
                return Some(
                    "Local repositories are not available in the browser build \u{2014} \
                     use GitHub, GitLab or Azure DevOps, or drag & drop a .patch file"
                        .to_owned(),
                );
            }
            if inputs.repo_path.trim().is_empty() {
                missing.push("repository path");
            }
            if inputs.local_base.trim().is_empty() {
                missing.push("base branch");
            }
            if inputs.local_head.trim().is_empty() {
                missing.push("head branch");
            }
        }
        SourceMode::GitHub => {
            let parts: Vec<&str> = inputs
                .gh_owner_repo
                .trim()
                .trim_matches('/')
                .split('/')
                .collect();
            if parts.len() != 2 || parts.iter().any(|part| part.trim().is_empty()) {
                missing.push("repository as owner/repo");
            }
            if inputs.gh_base.trim().is_empty() {
                missing.push("base branch");
            }
            if inputs.gh_head.trim().is_empty() {
                missing.push("head branch");
            }
        }
        SourceMode::GitLab => {
            let instance = inputs.gl_instance.trim();
            if instance.is_empty() {
                missing.push("instance URL");
            } else if !instance.starts_with("https://") && !instance.starts_with("http://") {
                missing.push("instance URL starting with https://");
            }
            if inputs.gl_project.trim().trim_matches('/').is_empty() {
                missing.push("project as group/project");
            }
            if inputs.gl_base.trim().is_empty() {
                missing.push("base branch");
            }
            if inputs.gl_head.trim().is_empty() {
                missing.push("head branch");
            }
        }
        SourceMode::Azure => {
            if inputs.az_org.trim().is_empty() {
                missing.push("organization");
            }
            if inputs.az_project.trim().is_empty() {
                missing.push("project");
            }
            if inputs.az_repo.trim().is_empty() {
                missing.push("repository");
            }
            if inputs.az_base.trim().is_empty() {
                missing.push("base branch");
            }
            if inputs.az_head.trim().is_empty() {
                missing.push("head branch");
            }
        }
    }
    if missing.is_empty() {
        None
    } else {
        Some(format!("Fill in: {}", missing.join(", ")))
    }
}

/// Parse `git branch -a` output (plain or `--format=%(refname:short)`)
/// into suggestion names: current/worktree markers stripped,
/// `remotes/` prefix dropped so remote-tracking branches read as
/// `origin/feature`, the `origin/HEAD -> origin/main` pointer line
/// and `*/HEAD` aliases skipped, duplicates removed, order kept.
fn parse_git_branches(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let mut name = line.trim();
        if name.is_empty() || name.contains(" -> ") {
            continue;
        }
        if let Some(rest) = name.strip_prefix("* ").or_else(|| name.strip_prefix("+ ")) {
            name = rest.trim();
        }
        if let Some(rest) = name.strip_prefix("remotes/") {
            name = rest;
        }
        if name.is_empty() || name.ends_with("/HEAD") {
            continue;
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    out
}

/// Branch suggestions for a typed query: prefix matches first, then
/// other substring matches (both case-insensitive, list order kept),
/// capped so the popup stays small even with thousands of branches.
fn filter_branch_suggestions(branches: &[String], query: &str, limit: usize) -> Vec<String> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return branches.iter().take(limit).cloned().collect();
    }
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for branch in branches {
        let lower = branch.to_ascii_lowercase();
        if lower.starts_with(&needle) {
            prefix.push(branch.clone());
        } else if lower.contains(&needle) {
            contains.push(branch.clone());
        }
        if prefix.len() >= limit {
            break;
        }
    }
    prefix.extend(contains);
    prefix.truncate(limit);
    prefix
}

/// Move the highlighted suggestion by `delta`, wrapping at both ends.
fn branch_highlight_move(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        0
    } else {
        (current.min(len - 1) as isize + delta).rem_euclid(len as isize) as usize
    }
}

/// One visible file as input to sidebar row building.
struct SidebarEntry<'a> {
    idx: usize,
    path: &'a str,
    adds: usize,
    dels: usize,
    context: usize,
    viewed: bool,
}

/// Flatten the visible files into virtualized sidebar rows. Flat is
/// one row per file in diff order. Tree builds a folder trie in one
/// pass (hash map from folder path to node, so 10,000 files stay
/// linear), keeps first-appearance order at every level (the same
/// order Prev/Next walks), compacts single-child folder chains into
/// one row (`src/main/java`), aggregates +/- and viewed state per
/// folder, and omits children of collapsed folders. `force_expand`
/// (a jump-to-file filter is active) ignores collapsed folders so
/// matches are never hidden inside a closed folder; folders with no
/// visible files never appear, which is what makes the filter and
/// hide-viewed work unchanged in tree mode.
fn build_sidebar_rows(
    entries: &[SidebarEntry<'_>],
    grouping: SidebarGrouping,
    collapsed: &HashSet<String>,
    force_expand: bool,
) -> Vec<SidebarRow> {
    if grouping == SidebarGrouping::Flat {
        return entries
            .iter()
            .map(|entry| SidebarRow::File {
                idx: entry.idx,
                depth: 0,
            })
            .collect();
    }
    struct Node {
        name: String,
        path: String,
        children: Vec<Child>,
        file_count: usize,
        adds: usize,
        dels: usize,
        context: usize,
        all_viewed: bool,
    }
    enum Child {
        Folder(usize),
        File(usize),
    }
    let mut nodes: Vec<Node> = vec![Node {
        name: String::new(),
        path: String::new(),
        children: Vec::new(),
        file_count: 0,
        adds: 0,
        dels: 0,
        context: 0,
        all_viewed: true,
    }];
    let mut folder_node: HashMap<String, usize> = HashMap::new();
    for entry in entries {
        let components: Vec<&str> = entry.path.split('/').filter(|c| !c.is_empty()).collect();
        let (folders, _file) = match components.split_last() {
            Some((file, folders)) => (folders, *file),
            None => (&[][..], entry.path),
        };
        let mut parent = 0usize;
        let mut path = String::new();
        // Root aggregates are unused; ancestors below it are updated.
        for component in folders {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(component);
            let node_idx = match folder_node.get(&path) {
                Some(&idx) => idx,
                None => {
                    let idx = nodes.len();
                    nodes.push(Node {
                        name: (*component).to_owned(),
                        path: path.clone(),
                        children: Vec::new(),
                        file_count: 0,
                        adds: 0,
                        dels: 0,
                        context: 0,
                        all_viewed: true,
                    });
                    folder_node.insert(path.clone(), idx);
                    nodes[parent].children.push(Child::Folder(idx));
                    idx
                }
            };
            parent = node_idx;
            let node = &mut nodes[parent];
            node.file_count += 1;
            node.adds += entry.adds;
            node.dels += entry.dels;
            node.context += entry.context;
            node.all_viewed &= entry.viewed;
        }
        nodes[parent].children.push(Child::File(entry.idx));
    }
    fn flatten(
        nodes: &[Node],
        node_idx: usize,
        depth: usize,
        collapsed: &HashSet<String>,
        force_expand: bool,
        out: &mut Vec<SidebarRow>,
    ) {
        for child in &nodes[node_idx].children {
            match child {
                Child::File(idx) => out.push(SidebarRow::File { idx: *idx, depth }),
                Child::Folder(mut folder_idx) => {
                    // Compact a chain of folders that each contain
                    // only the next folder into a single row.
                    let mut name = nodes[folder_idx].name.clone();
                    loop {
                        let node = &nodes[folder_idx];
                        if node.children.len() == 1 {
                            if let Child::Folder(next) = node.children[0] {
                                name.push('/');
                                name.push_str(&nodes[next].name);
                                folder_idx = next;
                                continue;
                            }
                        }
                        break;
                    }
                    let node = &nodes[folder_idx];
                    let is_collapsed = !force_expand && collapsed.contains(&node.path);
                    out.push(SidebarRow::Folder {
                        path: node.path.clone(),
                        name,
                        depth,
                        collapsed: is_collapsed,
                        file_count: node.file_count,
                        adds: node.adds,
                        dels: node.dels,
                        context: node.context,
                        all_viewed: node.all_viewed,
                    });
                    if !is_collapsed {
                        flatten(nodes, folder_idx, depth + 1, collapsed, force_expand, out);
                    }
                }
            }
        }
    }
    let mut rows = Vec::with_capacity(entries.len());
    flatten(&nodes, 0, 0, collapsed, force_expand, &mut rows);
    rows
}

/// Current review position for the panel header: file x/y, hunk x/y
/// (when the current stop is a hunk), and whether Prev/Next can move.
/// The denominator is the sidebar-visible file list, so single-file
/// mode still reads "File 3/14"; a current file filtered out of the
/// sidebar falls back to its position among all files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PositionInfo {
    file_pos: usize,
    file_total: usize,
    hunk: Option<(usize, usize)>,
    can_prev: bool,
    can_next: bool,
}

fn position_info(
    visible: &[usize],
    all_count: usize,
    selected: Option<usize>,
    nav: Option<(usize, Option<usize>)>,
    hunk_count: impl Fn(usize) -> usize,
    is_single_stop: impl Fn(usize) -> bool,
) -> Option<PositionInfo> {
    let current = nav
        .map(|n| n.0)
        .or(selected)
        .or_else(|| visible.first().copied())?;
    if current >= all_count && !visible.contains(&current) {
        return None;
    }
    let (file_pos, file_total) = match visible.iter().position(|&idx| idx == current) {
        Some(pos) => (pos + 1, visible.len()),
        None => (current + 1, all_count),
    };
    let hunks = hunk_count(current);
    let hunk = nav
        .and_then(|(_, h)| h)
        .filter(|&h| h < hunks)
        .map(|h| (h + 1, hunks));
    let stop = |file: usize, last: bool| -> (usize, Option<usize>) {
        let count = hunk_count(file);
        if count == 0 || is_single_stop(file) {
            (file, None)
        } else if last {
            (file, Some(count - 1))
        } else {
            (file, Some(0))
        }
    };
    let (can_prev, can_next) = match (nav, visible.first(), visible.last()) {
        (Some(current_stop), Some(&first), Some(&last)) => (
            current_stop != stop(first, false),
            current_stop != stop(last, true),
        ),
        // No stop yet: Next goes to the first, Prev to the last.
        (None, Some(_), Some(_)) => (true, true),
        _ => (true, true),
    };
    Some(PositionInfo {
        file_pos,
        file_total,
        hunk,
        can_prev,
        can_next,
    })
}

/// Status letter, color and word, shared by the sidebar (both
/// groupings) and the diff file header: added green, modified amber,
/// deleted red, renamed blue.
fn status_style(status: FileStatus, palette: &Palette) -> (&'static str, Color32, &'static str) {
    match status {
        FileStatus::Added => ("A", palette.success, "Added"),
        FileStatus::Modified => ("M", palette.warning, "Modified"),
        FileStatus::Deleted => ("D", palette.error_fg, "Deleted"),
        FileStatus::Renamed => ("R", palette.link, "Renamed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitlab_compare_fixture() {
        let json = br#"{
            "commits": [{"id":"abc1234full","short_id":"abc1234","parent_ids":["parentfull"],"author_name":"Farzad","authored_date":"2026-12-12T10:00:00+01:00","title":"Fix thing"}],
            "diffs": [{"old_path":"src/a.rs","new_path":"src/a.rs","new_file":false,"deleted_file":false,"renamed_file":false,
                       "diff":"@@ -1 +1 @@\n-old\n+new\n"}]
        }"#;
        let (text, commits) = parse_gitlab_compare(json).unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].subject, "Fix thing");
        assert_eq!(commits[0].hash, "abc1234full");
        assert_eq!(commits[0].parents, vec!["parentfull".to_owned()]);
        let parsed = parse_unified_diff(&text);
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].additions(), 1);
    }

    #[test]
    fn azure_diffs_fixture() {
        // Documented `diffs/commits` shape (REST 7.1): changeCounts,
        // allChangesIncluded, commonCommit/ahead/behind, folder
        // entries, combined changeType flags, rename originalPath.
        let parsed = parse_azure_changes(
            br#"{
              "allChangesIncluded": true,
              "changeCounts": {"Add": 2, "Edit": 2, "Delete": 1},
              "commonCommit": "be67f8871a4d2c75f13a51c1d3c30ac0d74d4ef4",
              "aheadCount": 3, "behindCount": 1,
              "changes": [
                {"item":{"gitObjectType":"tree","path":"/src","isFolder":true},"changeType":"add"},
                {"item":{"gitObjectType":"blob","path":"/src/a.rs"},"changeType":"edit"},
                {"item":{"gitObjectType":"blob","path":"/src/new.rs"},"changeType":"add"},
                {"item":{"gitObjectType":"blob","path":"/src/gone.rs"},"changeType":"delete"},
                {"item":{"gitObjectType":"blob","path":"/src/renamed.rs"},
                 "changeType":"rename, edit","originalPath":"/src/old.rs"},
                {"item":{"gitObjectType":"blob","path":"/src/back.rs"},"changeType":"undelete"}
              ]}"#,
        )
        .unwrap();
        assert!(!parsed.truncated);
        assert_eq!(
            parsed.common_commit.as_deref(),
            Some("be67f8871a4d2c75f13a51c1d3c30ac0d74d4ef4")
        );
        // Folder entry filtered out.
        assert_eq!(parsed.changes.len(), 5);
        let by_path = |p: &str| parsed.changes.iter().find(|c| c.new_path() == p).unwrap();
        assert!(by_path("src/new.rs").is_add());
        assert!(by_path("src/gone.rs").is_delete());
        // `undelete` must not be read as `delete`.
        assert!(!by_path("src/back.rs").is_delete());
        let renamed = by_path("src/renamed.rs");
        assert_eq!(renamed.old_path(), "src/old.rs");
        assert!(renamed.has_change_token("rename"));
        assert!(!renamed.is_add() && !renamed.is_delete());
    }

    #[test]
    fn azure_changes_truncation_fixtures() {
        // Explicit flag (diffs/commits capped by $top).
        let parsed = parse_azure_changes(
            br#"{"allChangesIncluded":false,"changeCounts":{"Add":24,"Edit":6},
                 "changes":[{"item":{"path":"/a.rs"},"changeType":"add"}]}"#,
        )
        .unwrap();
        assert!(parsed.truncated);
        // No flag (commits/{id}/changes): changeCounts vs raw list.
        let parsed = parse_azure_changes(
            br#"{"changeCounts":{"Add":456},
                 "changes":[{"item":{"path":"/favicon.ico"},"changeType":"add"},
                            {"item":{"path":"/fonts","isFolder":true},"changeType":"add"}]}"#,
        )
        .unwrap();
        assert!(parsed.truncated);
        assert_eq!(parsed.changes.len(), 1);
        assert!(parsed.common_commit.is_none());
        // Counts matching the raw list (folders included): complete.
        let parsed = parse_azure_changes(
            br#"{"changeCounts":{"Add":2},
                 "changes":[{"item":{"path":"/a.rs"},"changeType":"add"},
                            {"item":{"path":"/dir","isFolder":true},"changeType":"add"}]}"#,
        )
        .unwrap();
        assert!(!parsed.truncated);
        // Error-shaped / malformed bodies are errors, not empty diffs.
        assert!(parse_azure_changes(br#"{"message":"TF401019: not found"}"#).is_err());
        assert!(parse_azure_changes(b"not json").is_err());
        assert!(parse_azure_commits(br#"{"message":"nope"}"#).is_err());
    }

    #[test]
    fn azure_commits_fixture() {
        // Documented `commits` shape: value[] of GitCommitRef.
        let commits = parse_azure_commits(
            br#"{"count":2,"value":[
              {"commitId":"1234567890abcdef","parents":["0987654321"],
               "author":{"name":"Farzad","email":"f@example.com","date":"2026-12-12T10:00:00Z"},
               "committer":{"name":"Farzad","date":"2026-12-12T10:00:00Z"},
               "comment":"Subject line\n\nBody"},
              {"commitId":"aaaa1111bbbb","parents":[],
               "author":{"name":"Root","date":"2026-12-01T09:00:00Z"},
               "comment":"Root commit"}]}"#,
        )
        .unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short_hash, "1234567");
        assert_eq!(commits[0].hash, "1234567890abcdef");
        assert_eq!(commits[0].parents, vec!["0987654321".to_owned()]);
        assert_eq!(commits[0].author, "Farzad");
        assert_eq!(commits[0].date, "2026-12-12");
        assert_eq!(commits[0].subject, "Subject line");
        assert!(commits[1].parents.is_empty(), "root commit has no parents");
    }

    #[test]
    fn azure_diff_text_fixtures() {
        let change = |path: &str, original: Option<&str>, kind: &str| AzureChange {
            path: path.to_owned(),
            original_path: original.map(str::to_owned),
            change_type: kind.to_owned(),
        };
        // Edit: +/- counts come from the generated unified diff.
        let text = azure_change_diff_text(
            &change("/src/a.rs", None, "edit"),
            Some(b"old\nkeep\n"),
            Some(b"new\nkeep\n"),
            DiffSettings::default(),
        );
        let parsed = parse_unified_diff(&text);
        assert_eq!(parsed.files[0].additions(), 1);
        assert_eq!(parsed.files[0].deletions(), 1);
        // Add / delete.
        let text = azure_change_diff_text(
            &change("/a.rs", None, "add"),
            None,
            Some(b"x\ny\n"),
            DiffSettings::default(),
        );
        let parsed = parse_unified_diff(&text);
        assert_eq!(parsed.files[0].status, FileStatus::Added);
        assert_eq!(parsed.files[0].additions(), 2);
        let text = azure_change_diff_text(
            &change("/a.rs", None, "delete"),
            Some(b"x\n"),
            None,
            DiffSettings::default(),
        );
        let parsed = parse_unified_diff(&text);
        assert_eq!(parsed.files[0].status, FileStatus::Deleted);
        assert_eq!(parsed.files[0].deletions(), 1);
        // Rename with edit keeps old/new paths and status.
        let text = azure_change_diff_text(
            &change("/src/new.rs", Some("/src/old.rs"), "rename, edit"),
            Some(b"old\n"),
            Some(b"new\n"),
            DiffSettings::default(),
        );
        let parsed = parse_unified_diff(&text);
        assert_eq!(parsed.files[0].status, FileStatus::Renamed);
        assert_eq!(parsed.files[0].old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(parsed.files[0].new_path.as_deref(), Some("src/new.rs"));
        // Images and NUL-containing contents are binary, no counts.
        for (c, base, head) in [
            (
                change("/logo.png", None, "edit"),
                Some(&b"\x89PNG"[..]),
                Some(&b"\x89PNG2"[..]),
            ),
            (
                change("/data.bin", None, "edit"),
                Some(&b"a\0b"[..]),
                Some(&b"a\0c"[..]),
            ),
        ] {
            let parsed = parse_unified_diff(&azure_change_diff_text(
                &c,
                base,
                head,
                DiffSettings::default(),
            ));
            assert!(parsed.files[0].binary);
            assert_eq!(parsed.total_additions(), 0);
        }
    }

    #[test]
    fn azure_url_builders() {
        let base = azure_base_url("my org", "My Project", "repo");
        assert_eq!(
            base,
            "https://dev.azure.com/my%20org/My%20Project/_apis/git/repositories/repo"
        );
        let diffs = azure_diffs_url(&base, "main", "branch", "feature/login", "branch");
        assert!(diffs.contains("/diffs/commits?"), "{diffs}");
        assert!(
            diffs.contains("baseVersion=main&baseVersionType=branch"),
            "{diffs}"
        );
        assert!(
            diffs.contains("targetVersion=feature%2Flogin&targetVersionType=branch"),
            "{diffs}"
        );
        // $top must override the documented default of 100.
        assert!(diffs.contains("$top=10000"), "{diffs}");
        assert!(diffs.contains("diffCommonCommit=true"), "{diffs}");
        assert!(diffs.ends_with("api-version=7.1"), "{diffs}");
        let commit_diffs = azure_diffs_url(&base, "abc123", "commit", "def456", "commit");
        assert!(
            commit_diffs.contains("baseVersionType=commit"),
            "{commit_diffs}"
        );
        let root = azure_commit_changes_url(&base, "abc123");
        assert_eq!(
            root,
            format!("{base}/commits/abc123/changes?top=10000&api-version=7.1")
        );
        let commits = azure_commits_url(&base, "main", "feature");
        assert!(
            commits.contains("searchCriteria.compareVersion.version=main"),
            "{commits}"
        );
        assert!(
            commits.contains("searchCriteria.itemVersion.version=feature"),
            "{commits}"
        );
        // Whole-file / image / content fetch: raw item at a version.
        let item = azure_item_url(&base, "src/my file.rs", "feature/login", "branch");
        assert!(item.contains("/items?path=%2Fsrc%2Fmy%20file.rs"), "{item}");
        assert!(
            item.contains("versionDescriptor.version=feature%2Flogin"),
            "{item}"
        );
        assert!(
            item.contains("versionDescriptor.versionType=branch"),
            "{item}"
        );
        assert!(!item.contains("$format"), "{item}");
        let item = azure_item_url(&base, "/src/a.rs", "abc123", "commit");
        assert!(item.contains("path=%2Fsrc%2Fa.rs"), "{item}");
        assert!(
            item.contains("versionDescriptor.versionType=commit"),
            "{item}"
        );
    }

    #[test]
    fn provider_error_messages_are_distinct() {
        // Azure error JSON carries a `message` field.
        let body = r#"{"$id":"1","message":"TF400813: Resource not available for anonymous access.","typeName":"Microsoft.TeamFoundation.Framework.Server.UnauthorizedRequestException"}"#;
        let e401 = http_error_message("Azure DevOps", 401, "Unauthorized", body);
        let e403 = http_error_message("Azure DevOps", 403, "Forbidden", body);
        let e404 = http_error_message("Azure DevOps", 404, "Not Found", body);
        assert!(
            e401.contains("401") && e401.contains("PAT is valid"),
            "{e401}"
        );
        assert!(
            e403.contains("403") && e403.contains("Code: Read"),
            "{e403}"
        );
        assert!(
            e404.contains("404") && e404.contains("organization, project"),
            "{e404}"
        );
        assert!(e401.contains("TF400813"), "provider message kept: {e401}");
        assert_ne!(e401, e403);
        assert_ne!(e403, e404);
        // Non-JSON bodies fall back to a truncated dump; empty is fine.
        assert!(http_error_message("GitLab", 404, "Not Found", "").contains("not found"));
        assert!(
            http_error_message("GitHub", 403, "Forbidden", "rate limited").contains("rate limited")
        );
    }

    #[test]
    fn content_and_merge_base_url_builders() {
        assert_eq!(
            github_content_url("owner/repo", "src/a b.rs", "feature/x"),
            "https://api.github.com/repos/owner/repo/contents/src/a%20b.rs?ref=feature%2Fx"
        );
        assert_eq!(
            gitlab_content_url("https://gitlab.example.com/", "group/proj", "src/a.rs", "abc123"),
            "https://gitlab.example.com/api/v4/projects/group%2Fproj/repository/files/src%2Fa.rs/raw?ref=abc123"
        );
        assert_eq!(
            gitlab_merge_base_url("https://gitlab.com", "group/proj", "main", "feature/x"),
            "https://gitlab.com/api/v4/projects/group%2Fproj/repository/merge_base?refs%5B%5D=main&refs%5B%5D=feature%2Fx"
        );
    }

    #[test]
    fn merge_base_parsers() {
        assert_eq!(
            parse_github_merge_base(br#"{"merge_base_commit":{"sha":"abc123"},"commits":[]}"#)
                .unwrap(),
            "abc123"
        );
        assert!(parse_github_merge_base(br#"{"commits":[]}"#).is_err());
        assert_eq!(
            parse_gitlab_merge_base(br#"{"id":"def456","short_id":"def456"}"#).unwrap(),
            "def456"
        );
        assert!(parse_gitlab_merge_base(br#"{}"#).is_err());
    }

    #[test]
    fn whole_file_tooltip_labels_reconstruction() {
        let mut app = DiffViewerApp::default();
        let file = |status| FileDiff {
            old_path: Some("a.txt".into()),
            new_path: Some("a.txt".into()),
            status,
            binary: false,
            hunks: Vec::new(),
        };
        app.origin = DiffOrigin::Patch;
        assert!(app
            .whole_file_tooltip(&file(FileStatus::Modified), false)
            .contains("reconstructed from the diff hunks"));
        assert!(app
            .whole_file_tooltip(&file(FileStatus::Deleted), false)
            .contains("base-side"));
        app.origin = DiffOrigin::GitHub {
            owner_repo: "o/r".into(),
            base: "main".into(),
            head: "feature".into(),
        };
        assert_eq!(
            app.whole_file_tooltip(&file(FileStatus::Modified), false),
            "View the whole head-side file"
        );
        assert!(app
            .whole_file_tooltip(&file(FileStatus::Deleted), false)
            .contains("base-side"));
        assert_eq!(
            app.whole_file_tooltip(&file(FileStatus::Modified), true),
            "Back to the diff hunks"
        );
    }

    #[test]
    fn web_editor_url_builders() {
        // GitLab Web IDE (no vscode.dev route for GitLab).
        assert_eq!(
            gitlab_web_ide_url(
                "https://gitlab.com/",
                "group/sub/project",
                "feature/login",
                "src/my file.rs"
            ),
            "https://gitlab.com/-/ide/project/group/sub/project/edit/feature/login/-/src/my%20file.rs"
        );
        // Self-hosted instance with a sub-path.
        assert_eq!(
            gitlab_web_ide_url("https://example.com/gitlab", "g/p", "main", "a.rs"),
            "https://example.com/gitlab/-/ide/project/g/p/edit/main/-/a.rs"
        );
        assert_eq!(
            gitlab_blob_url("https://gitlab.com", "g/p", "abc123", "src/a.rs", 42),
            "https://gitlab.com/g/p/-/blob/abc123/src/a.rs#L42"
        );
        // Azure: vscode.dev prefix form of the Azure Repos file URL
        // (vscode.dev/azure is Cloud Shell, not Azure Repos).
        assert_eq!(
            azure_vscode_url("my org", "My Project", "repo", "feature/login", false, "src/a.rs"),
            "https://vscode.dev/dev.azure.com/my%20org/My%20Project/_git/repo?path=/src/a.rs&version=GBfeature%2Flogin"
        );
        assert_eq!(
            azure_vscode_url("org", "proj", "repo", "abc123", true, "src/a.rs"),
            "https://vscode.dev/dev.azure.com/org/proj/_git/repo?path=/src/a.rs&version=GCabc123"
        );
    }

    #[test]
    fn git_log_and_github_commits_carry_hash_and_parents() {
        let log = "aaaa1111\u{1f}bbbb2222 cccc3333\u{1f}aaaa111\u{1f}Farzad\u{1f}2026-12-12\u{1f}Merge thing\n\
                   dddd4444\u{1f}\u{1f}dddd444\u{1f}Farzad\u{1f}2026-12-11\u{1f}Root commit\n";
        let commits = parse_git_log(log);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].hash, "aaaa1111");
        assert_eq!(
            commits[0].parents,
            vec!["bbbb2222".to_owned(), "cccc3333".to_owned()]
        );
        assert!(commits[1].parents.is_empty(), "root commit has no parents");

        let json = br#"{"commits":[{"sha":"deadbeefcafe","parents":[{"sha":"parentone"}],
            "commit":{"author":{"name":"Farzad","date":"2026-12-12T10:00:00Z"},"message":"Subject\n\nBody"}}]}"#;
        let commits = parse_github_commits(json).unwrap();
        assert_eq!(commits[0].hash, "deadbeefcafe");
        assert_eq!(commits[0].short_hash, "deadbee");
        assert_eq!(commits[0].parents, vec!["parentone".to_owned()]);
        assert_eq!(commits[0].subject, "Subject");
    }

    #[test]
    fn gitlab_commit_diff_fixture() {
        // Top-level array, like repository/commits/:sha/diff.
        let json = br#"[{"old_path":"src/a.rs","new_path":"src/a.rs","new_file":false,"deleted_file":false,"renamed_file":false,
                         "diff":"@@ -1 +1 @@\n-old\n+new\n"},
                        {"old_path":"logo.png","new_path":"logo.png","new_file":false,"deleted_file":false,"renamed_file":false,
                         "diff":""}]"#;
        let text = parse_gitlab_commit_diff(json).unwrap();
        let parsed = parse_unified_diff(&text);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].additions(), 1);
        assert_eq!(parsed.files[0].deletions(), 1);
        assert!(parsed.files[1].binary);
        assert!(parse_gitlab_commit_diff(br#"{"message":"404"}"#).is_err());
    }

    #[test]
    fn sample_commits_load_file_subsets() {
        let commits = sample_commits();
        assert_eq!(commits.len(), 3);
        // Parent chain matches the sample order (newest first).
        assert_eq!(commits[0].parents, vec![commits[1].hash.clone()]);
        assert_eq!(commits[1].parents, vec![commits[2].hash.clone()]);
        assert!(commits[2].parents.is_empty());
        let full = parse_unified_diff(SAMPLE_DIFF);
        for (i, _) in commits.iter().enumerate() {
            let keep = sample_commit_files(i);
            let subset: Vec<&str> = full
                .files
                .iter()
                .map(|f| f.display_path())
                .filter(|path| keep.contains(path))
                .collect();
            assert_eq!(subset.len(), keep.len(), "commit {i} subset is not empty");
        }
    }

    #[test]
    fn split_widths_clamp_ratio() {
        assert_eq!(split_widths(1000.0, 0.5), (500.0, 500.0));
        assert_eq!(split_widths(1000.0, 0.1), (200.0, 800.0));
        assert_eq!(split_widths(1000.0, 0.95), (800.0, 200.0));
        assert_eq!(split_widths(0.0, 0.5), (0.0, 0.0));
    }

    #[test]
    fn encoding_and_base64() {
        assert_eq!(percent_encode("group/project"), "group%2Fproject");
        assert_eq!(encode_path("a b/c.rs"), "a%20b/c.rs");
        assert_eq!(base64_encode(b":pat"), "OnBhdA==");
    }

    #[test]
    fn nav_stops_walk_hunks_then_files() {
        // File 0: 2 hunks, file 1: single stop (binary), file 2: 3 hunks.
        let single: HashSet<usize> = [1].into_iter().collect();
        let stops = build_nav_stops(&[2, 5, 3], &[0, 1, 2], &single);
        assert_eq!(
            stops,
            vec![
                (0, Some(0)),
                (0, Some(1)),
                (1, None),
                (2, Some(0)),
                (2, Some(1)),
                (2, Some(2)),
            ]
        );
        // No current: Next = first, Prev = last.
        assert_eq!(next_nav_stop(&stops, None, 1), Some((0, Some(0))));
        assert_eq!(next_nav_stop(&stops, None, -1), Some((2, Some(2))));
        // Within a file, then across the file boundary.
        assert_eq!(
            next_nav_stop(&stops, Some((0, Some(0))), 1),
            Some((0, Some(1)))
        );
        assert_eq!(
            next_nav_stop(&stops, Some((0, Some(1))), 1),
            Some((1, None))
        );
        assert_eq!(
            next_nav_stop(&stops, Some((1, None)), 1),
            Some((2, Some(0)))
        );
        // Prev reverses, landing on the previous file's last hunk.
        assert_eq!(
            next_nav_stop(&stops, Some((2, Some(0))), -1),
            Some((1, None))
        );
        assert_eq!(
            next_nav_stop(&stops, Some((1, None)), -1),
            Some((0, Some(1)))
        );
        // Clamped at both ends, no wrap.
        assert_eq!(
            next_nav_stop(&stops, Some((2, Some(2))), 1),
            Some((2, Some(2)))
        );
        assert_eq!(
            next_nav_stop(&stops, Some((0, Some(0))), -1),
            Some((0, Some(0)))
        );
        // Empty and stale-current handling.
        assert_eq!(next_nav_stop(&[], None, 1), None);
        assert_eq!(
            next_nav_stop(&stops, Some((1, Some(3))), 1),
            Some((2, Some(0)))
        );
        assert_eq!(
            next_nav_stop(&stops, Some((1, Some(3))), -1),
            Some((1, None))
        );
    }

    #[test]
    fn pair_indices_for_huge_hunk() {
        // 50k removed + 50k added in one hunk: pairing is linear and
        // indices line up 1:1 (rendering uses these, never rescans).
        let mut text = String::from(
            "diff --git a/big.rs b/big.rs\n--- a/big.rs\n+++ b/big.rs\n@@ -1,50000 +1,50000 @@\n",
        );
        for i in 0..50_000 {
            text.push_str(&format!("-old {i}\n"));
        }
        for i in 0..50_000 {
            text.push_str(&format!("+new {i}\n"));
        }
        let diff = parse_unified_diff(&text);
        let pairs = pair_hunk_indices(&diff.files[0].hunks[0]);
        assert_eq!(pairs.len(), 50_000);
        assert_eq!(pairs[0], (Some(0), Some(50_000)));
        assert_eq!(pairs[49_999], (Some(49_999), Some(99_999)));
    }

    #[test]
    fn layout_state_roundtrips_settings_without_tokens() {
        let inputs = RememberedInputs {
            provider: SourceMode::GitLab,
            repo_path: "/home/user/code/app".to_owned(),
            local_base: "main".to_owned(),
            local_head: "origin/feature/login".to_owned(),
            fetch_first: true,
            gh_owner_repo: "owner/repo".to_owned(),
            gh_base: "develop".to_owned(),
            gh_head: "feature/x".to_owned(),
            gl_instance: "https://gitlab.example.com".to_owned(),
            gl_project: "group/sub/project".to_owned(),
            gl_base: "main".to_owned(),
            gl_head: "fix/y".to_owned(),
            az_org: "my-org".to_owned(),
            az_project: "My Project".to_owned(),
            az_repo: "repo".to_owned(),
            az_base: "main".to_owned(),
            az_head: "feature/z".to_owned(),
        };
        let state = LayoutState {
            split_ratio: 0.35,
            sidebar_width: 420.0,
            sidebar_collapsed: true,
            theme: ThemePref::System,
            view_mode: ViewMode::Split,
            ignore_whitespace: true,
            context_lines: 25,
            hide_viewed: true,
            sidebar_grouping: SidebarGrouping::Flat,
            shortcuts: {
                let mut bindings = ShortcutBindings::default();
                bindings.set(
                    ShortcutAction::ToggleTheme,
                    KeyBinding {
                        key: egui::Key::D,
                        command: true,
                        alt: false,
                        shift: true,
                    },
                );
                bindings.set(ShortcutAction::Next, KeyBinding::new(egui::Key::N));
                bindings
            },
            inputs,
        };
        let json = layout_state_json(&state);
        // Persisted state is layout + preferences + last provider
        // inputs only, never tokens: no token keys, and a token typed
        // in the app cannot appear because RememberedInputs has no
        // token fields.
        fn assert_no_secret_keys(value: &serde_json::Value) {
            if let serde_json::Value::Object(map) = value {
                for (key, nested) in map {
                    let key = key.to_ascii_lowercase();
                    for forbidden in ["token", "password", "secret"] {
                        assert!(!key.contains(forbidden), "secret key {key}");
                    }
                    assert_ne!(key, "pat");
                    assert!(!key.ends_with("_pat"), "secret key {key}");
                    assert_no_secret_keys(nested);
                }
            }
        }
        assert_no_secret_keys(&json);
        assert_eq!(parse_layout_state(&json), state);
        // Old layout files (pre-Settings / pre-inputs) load with
        // preference and input defaults.
        let old = serde_json::json!({
            "split_ratio": 0.6, "sidebar_width": 260.0, "sidebar_collapsed": true
        });
        let parsed = parse_layout_state(&old);
        assert_eq!(parsed.split_ratio, 0.6);
        assert_eq!(parsed.theme, ThemePref::Dark);
        assert_eq!(parsed.view_mode, ViewMode::Unified);
        assert_eq!(parsed.context_lines, 3);
        assert!(!parsed.ignore_whitespace && !parsed.hide_viewed);
        assert_eq!(parsed.sidebar_grouping, SidebarGrouping::Tree);
        assert_eq!(parsed.shortcuts, ShortcutBindings::default());
        assert_eq!(parsed.inputs, RememberedInputs::default());
        // Invalid values fall back / clamp instead of breaking startup.
        let bad = serde_json::json!({
            "split_ratio": 9.0, "sidebar_width": 1.0, "theme": "sepia",
            "view_mode": "diagonal", "context_lines": 7,
            "sidebar_grouping": "spiral",
            "shortcuts": {
                "toggle_theme": {"key": "Nope", "command": true},
                "unified": {"key": "S"},
                "find": {"key": "C", "command": true},
                "next": {"key": "Down"},
                "bogus_action": {"key": "Q"}
            },
            "inputs": {"provider": "bitbucket", "repo_path": 42}
        });
        let parsed = parse_layout_state(&bad);
        assert_eq!(parsed.split_ratio, 0.8);
        assert_eq!(parsed.sidebar_width, 200.0);
        assert_eq!(parsed.theme, ThemePref::Dark);
        assert_eq!(parsed.context_lines, 3);
        assert_eq!(parsed.sidebar_grouping, SidebarGrouping::Tree);
        // Unparseable / clashing custom shortcuts are ignored
        // (S is Side-by-side, Ctrl+C is copy); Next = Down is its
        // own fixed arrow, so it is kept.
        assert_eq!(
            parsed.shortcuts.get(ShortcutAction::ToggleTheme),
            ShortcutAction::ToggleTheme.default_binding()
        );
        assert_eq!(
            parsed.shortcuts.get(ShortcutAction::Unified),
            ShortcutAction::Unified.default_binding()
        );
        assert_eq!(
            parsed.shortcuts.get(ShortcutAction::Find),
            ShortcutAction::Find.default_binding()
        );
        assert_eq!(
            parsed.shortcuts.get(ShortcutAction::Next),
            KeyBinding::new(egui::Key::ArrowDown)
        );
        assert_eq!(parsed.inputs.provider, SourceMode::Local);
        assert_eq!(
            parsed.inputs.repo_path,
            RememberedInputs::default().repo_path
        );
        // Restored strings are capped.
        let huge = serde_json::json!({
            "inputs": {"provider": "azure", "azure_org": "x".repeat(10_000)}
        });
        let parsed = parse_layout_state(&huge);
        assert_eq!(parsed.inputs.provider, SourceMode::Azure);
        assert_eq!(parsed.inputs.az_org.chars().count(), 4096);
    }

    #[test]
    fn search_matches_scope_all_files_vs_single_file() {
        let diff = parse_unified_diff(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n needle one\n-Needle two\n\
             diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n+needle three\n\
             diff --git a/c.rs b/c.rs\n--- a/c.rs\n+++ b/c.rs\n@@ -1 +1 @@\n+other\n",
        );
        let all = find_search_matches(&diff, "NEEDLE");
        assert_eq!(all, vec![(0, 0, 0), (0, 0, 1), (1, 0, 0)]);
        assert!(find_search_matches(&diff, "  ").is_empty());
        // All files on: matches across files (visible ones only).
        assert_eq!(scope_search_matches(&all, None, None), all);
        assert_eq!(
            scope_search_matches(&all, None, Some(&[1, 2])),
            vec![(1, 0, 0)],
            "sidebar filter / hide-viewed limit All-files search to shown files"
        );
        // Unchecked: only the shown file.
        assert_eq!(
            scope_search_matches(&all, Some(0), None),
            vec![(0, 0, 0), (0, 0, 1)]
        );
        assert!(scope_search_matches(&all, Some(2), None).is_empty());
        // Prev/next wraps across files; no current -> first/last.
        assert_eq!(next_search_index(None, 3, 1), Some(0));
        assert_eq!(next_search_index(None, 3, -1), Some(2));
        assert_eq!(next_search_index(Some(2), 3, 1), Some(0));
        assert_eq!(next_search_index(Some(0), 3, -1), Some(2));
        assert_eq!(next_search_index(Some(0), 0, 1), None);
        assert_eq!(next_search_index(Some(9), 3, 1), Some(0));
    }

    #[test]
    fn all_files_uncheck_selects_nav_or_first_visible() {
        // Last navigated file wins, keeping its nav stop.
        assert_eq!(
            single_file_selection(Some((2, Some(1))), Some(0), 5),
            (Some(2), Some((2, Some(1))))
        );
        // No / stale nav: first visible file.
        assert_eq!(single_file_selection(None, Some(3), 5), (Some(3), None));
        assert_eq!(
            single_file_selection(Some((9, None)), Some(1), 5),
            (Some(1), None)
        );
        assert_eq!(single_file_selection(None, None, 0), (None, None));
    }

    #[test]
    fn shortcuts_cover_settings_theme_search_and_copy() {
        let bindings = ShortcutBindings::default();
        let keys: Vec<String> = SHORTCUT_ROWS
            .iter()
            .map(|row| row.keys_label(&bindings))
            .collect();
        for expected in [
            "Ctrl+,",
            "T",
            "U",
            "S",
            "j / Down",
            "k / Up",
            "Ctrl+F",
            "Enter",
            "Ctrl+Enter",
            "Down / Up",
            "Ctrl/Cmd+C",
            "Esc",
        ] {
            assert!(keys.iter().any(|k| k == expected), "{keys:?}");
        }
        assert!(SHORTCUT_ROWS
            .iter()
            .all(|row| !row.action_label().is_empty()));
        // Defaults are not custom; changing one marks only it.
        assert!(!bindings.any_custom());
        let mut custom = bindings;
        custom.set(ShortcutAction::ToggleTheme, KeyBinding::new(egui::Key::D));
        assert!(custom.any_custom());
        assert!(!custom.is_default(ShortcutAction::ToggleTheme));
        assert!(custom.is_default(ShortcutAction::Unified));
        assert_eq!(custom.chip_label(ShortcutAction::ToggleTheme), "D");
        // Reset per shortcut and reset all (back to defaults).
        custom.reset(ShortcutAction::ToggleTheme);
        assert_eq!(custom, bindings);
        custom.set(
            ShortcutAction::Find,
            KeyBinding {
                key: egui::Key::G,
                command: true,
                alt: true,
                shift: true,
            },
        );
        assert_eq!(custom.chip_label(ShortcutAction::Find), "Ctrl+Alt+Shift+G");
        assert_eq!(ShortcutBindings::default(), bindings);
    }

    #[test]
    fn shortcut_conflicts_cover_other_and_fixed_keys() {
        let bindings = ShortcutBindings::default();
        // Another changeable shortcut.
        let clash = bindings.conflict(
            ShortcutAction::ToggleTheme,
            KeyBinding::command(egui::Key::F),
        );
        assert!(clash.unwrap().contains("Find text in the diff"));
        // Fixed: copy, Enter, branch arrows, Esc, Tab.
        assert!(bindings
            .conflict(ShortcutAction::Find, KeyBinding::command(egui::Key::C))
            .unwrap()
            .contains("Copy the selected text"));
        assert!(bindings
            .conflict(ShortcutAction::Compare, KeyBinding::new(egui::Key::Enter))
            .is_some());
        assert!(bindings
            .conflict(
                ShortcutAction::Unified,
                KeyBinding::new(egui::Key::ArrowDown)
            )
            .unwrap()
            .contains("Next diff"));
        assert!(bindings
            .conflict(ShortcutAction::Unified, KeyBinding::new(egui::Key::Escape))
            .unwrap()
            .contains("fixed"));
        assert!(bindings
            .conflict(ShortcutAction::Unified, KeyBinding::new(egui::Key::Tab))
            .unwrap()
            .contains("fixed"));
        assert!(bindings
            .conflict(ShortcutAction::Unified, KeyBinding::new(egui::Key::Space))
            .unwrap()
            .contains("fixed"));
        // Free combos, incl. modified arrows / Enter, and Next's
        // own fixed arrow as its main binding.
        assert!(bindings
            .conflict(ShortcutAction::ToggleTheme, KeyBinding::new(egui::Key::D))
            .is_none());
        assert!(bindings
            .conflict(
                ShortcutAction::Next,
                KeyBinding::command(egui::Key::ArrowDown)
            )
            .is_none());
        assert!(bindings
            .conflict(ShortcutAction::Next, KeyBinding::new(egui::Key::ArrowDown))
            .is_none());
        assert!(bindings
            .conflict(
                ShortcutAction::Compare,
                KeyBinding {
                    key: egui::Key::Enter,
                    command: false,
                    alt: true,
                    shift: false,
                }
            )
            .is_none());
        // A custom binding then blocks the same key for others.
        let mut custom = bindings;
        custom.set(ShortcutAction::ToggleTheme, KeyBinding::new(egui::Key::D));
        assert!(custom
            .conflict(ShortcutAction::Unified, KeyBinding::new(egui::Key::D))
            .unwrap()
            .contains("Toggles dark/light"));
    }

    #[test]
    fn settings_search_finds_rows_across_categories() {
        let bindings = ShortcutBindings::default();
        // Shortcut rows read exactly "keys \u{2014} action".
        let labels: Vec<String> = settings_search_entries(&bindings)
            .into_iter()
            .map(|e| e.label)
            .collect();
        assert!(labels.iter().any(|l| l == "T \u{2014} Toggles dark/light"));
        assert!(labels.iter().any(|l| l == "Ctrl+, \u{2014} Open Settings"));
        // Typing jumps across categories: theme, diff, shortcuts.
        let dark = settings_search_matches("dark", &bindings);
        assert_eq!(dark.first().map(|e| e.id), Some(SettingsRowId::Theme));
        assert!(dark.iter().any(|e| e.tab == SettingsTab::Shortcuts));
        let ws = settings_search_matches("whitespace", &bindings);
        assert_eq!(
            ws.first().map(|e| e.id),
            Some(SettingsRowId::HideWhitespace)
        );
        assert_eq!(ws.first().map(|e| e.tab), Some(SettingsTab::Diff));
        let ctrl = settings_search_matches("ctrl+,", &bindings);
        assert!(ctrl.iter().any(|e| e.tab == SettingsTab::Shortcuts));
        // Multi-term, case-insensitive; empty/no match find nothing.
        assert_eq!(settings_search_matches("HIDE viewed", &bindings).len(), 1);
        assert_eq!(
            settings_search_matches("show whitespace", &bindings).len(),
            1
        );
        assert_eq!(settings_search_matches("show viewed", &bindings).len(), 1);
        assert!(settings_search_matches("", &bindings).is_empty());
        assert!(settings_search_matches("zzzz", &bindings).is_empty());
        // Search finds the CURRENT binding text after a rebind,
        // and no longer the old default keys for that action.
        let mut custom = bindings;
        custom.set(
            ShortcutAction::OpenSettings,
            KeyBinding::command(egui::Key::Semicolon),
        );
        let found = settings_search_matches("ctrl+;", &custom);
        assert!(found
            .iter()
            .any(|e| e.label == "Ctrl+; \u{2014} Open Settings"));
        assert!(settings_search_matches("ctrl+,", &custom)
            .iter()
            .all(|e| e.tab != SettingsTab::Shortcuts));
    }

    #[test]
    fn compare_missing_explains_incomplete_inputs() {
        let mut inputs = RememberedInputs::default();
        assert_eq!(compare_missing(&inputs, true), None);
        // Browser build: local compare explains itself.
        assert!(compare_missing(&inputs, false)
            .unwrap()
            .contains("not available in the browser"));
        inputs.local_base = "  ".to_owned();
        inputs.repo_path.clear();
        assert_eq!(
            compare_missing(&inputs, true).unwrap(),
            "Fill in: repository path, base branch"
        );
        // GitHub needs exactly owner/repo.
        inputs.provider = SourceMode::GitHub;
        inputs.gh_owner_repo = "just-owner".to_owned();
        assert!(compare_missing(&inputs, true)
            .unwrap()
            .contains("owner/repo"));
        inputs.gh_owner_repo = "owner/repo".to_owned();
        assert_eq!(compare_missing(&inputs, true), None);
        // GitLab instance must be a URL; Azure lists every field.
        inputs.provider = SourceMode::GitLab;
        inputs.gl_instance = "gitlab.example.com".to_owned();
        assert!(compare_missing(&inputs, true).unwrap().contains("https://"));
        inputs.provider = SourceMode::Azure;
        assert_eq!(
            compare_missing(&inputs, true).unwrap(),
            "Fill in: organization, project, repository"
        );
        inputs.az_org = "org".to_owned();
        inputs.az_project = "proj".to_owned();
        inputs.az_repo = "repo".to_owned();
        assert_eq!(compare_missing(&inputs, true), None);
    }

    #[test]
    fn git_branch_parsing_and_suggestions() {
        // Plain `git branch -a` output.
        let plain = "* main
  feature/login
+ worktree-branch
                     remotes/origin/HEAD -> origin/main
                     remotes/origin/main
  remotes/origin/feature/login
";
        assert_eq!(
            parse_git_branches(plain),
            vec![
                "main",
                "feature/login",
                "worktree-branch",
                "origin/main",
                "origin/feature/login"
            ]
        );
        // `--format=%(refname:short)` output, with duplicates/HEAD.
        let formatted = "main\norigin/HEAD\norigin/main\nmain\n\n";
        assert_eq!(parse_git_branches(formatted), vec!["main", "origin/main"]);
        assert!(parse_git_branches("").is_empty());
        // Suggestions: prefix matches first, then substring, capped.
        let branches: Vec<String> = ["origin/main", "main", "feature/main-fix", "develop"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            filter_branch_suggestions(&branches, "MAIN", 10),
            vec!["main", "origin/main", "feature/main-fix"]
        );
        assert_eq!(filter_branch_suggestions(&branches, "", 2).len(), 2);
        assert!(filter_branch_suggestions(&branches, "zzz", 10).is_empty());
        // Highlight wraps.
        assert_eq!(branch_highlight_move(0, 3, -1), 2);
        assert_eq!(branch_highlight_move(2, 3, 1), 0);
        assert_eq!(branch_highlight_move(9, 0, 1), 0);
    }

    #[test]
    fn flat_path_splits_directory_from_file_name() {
        assert_eq!(split_dir_file("src/ui/app.rs"), ("src/ui/", "app.rs"));
        assert_eq!(split_dir_file("README.md"), ("", "README.md"));
        assert_eq!(split_dir_file("a/b"), ("a/", "b"));
    }

    #[test]
    fn sidebar_tree_flatten_filter_and_collapse() {
        let entries = vec![
            SidebarEntry {
                idx: 0,
                path: "README.md",
                adds: 1,
                dels: 0,
                context: 10,
                viewed: true,
            },
            SidebarEntry {
                idx: 1,
                path: "src/main.rs",
                adds: 2,
                dels: 1,
                context: 20,
                viewed: false,
            },
            SidebarEntry {
                idx: 2,
                path: "src/ui/app.rs",
                adds: 3,
                dels: 0,
                context: 30,
                viewed: true,
            },
            SidebarEntry {
                idx: 3,
                path: "src/ui/theme.rs",
                adds: 0,
                dels: 4,
                context: 40,
                viewed: true,
            },
            SidebarEntry {
                idx: 4,
                path: "assets/logo.png",
                adds: 0,
                dels: 0,
                context: 0,
                viewed: false,
            },
        ];
        // Flat: diff order, depth 0.
        let flat = build_sidebar_rows(&entries, SidebarGrouping::Flat, &HashSet::new(), false);
        assert_eq!(flat.len(), 5);
        assert!(flat
            .iter()
            .all(|row| matches!(row, SidebarRow::File { depth: 0, .. })));
        // Tree: root file first (diff order), then src/ (not
        // compacted: it has a direct file), src/ui nested, assets/.
        let tree = build_sidebar_rows(&entries, SidebarGrouping::Tree, &HashSet::new(), false);
        let summary: Vec<String> = tree
            .iter()
            .map(|row| match row {
                SidebarRow::Folder {
                    name,
                    depth,
                    file_count,
                    adds,
                    dels,
                    context,
                    ..
                } => {
                    format!("F{depth}:{name}({file_count},+{adds},-{dels},ctx{context})")
                }
                SidebarRow::File { idx, depth } => format!("{depth}:file{idx}"),
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                "0:file0",
                "F0:src(3,+5,-5,ctx90)",
                "1:file1",
                "F1:ui(2,+3,-4,ctx70)",
                "2:file2",
                "2:file3",
                "F0:assets(1,+0,-0,ctx0)",
                "1:file4",
            ]
        );
        // src/ui is all-viewed; src is not.
        let all_viewed: Vec<bool> = tree
            .iter()
            .filter_map(|row| match row {
                SidebarRow::Folder { all_viewed, .. } => Some(*all_viewed),
                _ => None,
            })
            .collect();
        assert_eq!(all_viewed, vec![false, true, false]);
        // Collapsed folder hides its children but keeps aggregates.
        let collapsed: HashSet<String> = ["src".to_owned()].into_iter().collect();
        let rows = build_sidebar_rows(&entries, SidebarGrouping::Tree, &collapsed, false);
        // README, collapsed src, assets, logo.
        assert_eq!(rows.len(), 4);
        assert!(matches!(
            &rows[1],
            SidebarRow::Folder {
                collapsed: true,
                file_count: 3,
                ..
            }
        ));
        // Force-expand (jump filter active) ignores collapsed folders.
        let rows = build_sidebar_rows(&entries, SidebarGrouping::Tree, &collapsed, true);
        assert_eq!(rows.len(), tree.len());
        // Filtered entries prune empty folders entirely.
        let filtered = vec![SidebarEntry {
            idx: 2,
            path: "src/ui/app.rs",
            adds: 3,
            dels: 0,
            context: 30,
            viewed: false,
        }];
        let rows = build_sidebar_rows(&filtered, SidebarGrouping::Tree, &HashSet::new(), true);
        // Single-child chain src/ui compacts into one folder row.
        assert_eq!(rows.len(), 2);
        assert!(matches!(
            &rows[0],
            SidebarRow::Folder { name, path, .. } if name == "src/ui" && path == "src/ui"
        ));
        assert!(matches!(&rows[1], SidebarRow::File { idx: 2, depth: 1 }));
        // 10,000 files flatten to files + their folders, linearly.
        let paths: Vec<String> = (0..10_000)
            .map(|i| format!("dir{:03}/file{:03}.txt", i / 100, i % 100))
            .collect();
        let many: Vec<SidebarEntry<'_>> = paths
            .iter()
            .enumerate()
            .map(|(idx, path)| SidebarEntry {
                idx,
                path,
                adds: 1,
                dels: 1,
                context: 2,
                viewed: false,
            })
            .collect();
        let rows = build_sidebar_rows(&many, SidebarGrouping::Tree, &HashSet::new(), false);
        assert_eq!(rows.len(), 10_100);
    }

    #[test]
    fn lines_tooltip_counts_changed_and_context() {
        assert_eq!(
            lines_tooltip(12, 3, 40),
            "+12 added \u{b7} -3 deleted \u{b7} 15 changed lines \u{b7} 40 unchanged context lines shown"
        );
        assert_eq!(
            lines_tooltip(0, 0, 0),
            "+0 added \u{b7} -0 deleted \u{b7} 0 changed lines \u{b7} 0 unchanged context lines shown"
        );
    }

    #[test]
    fn position_info_file_hunk_and_bounds() {
        let visible: Vec<usize> = (0..14).collect();
        let hunks = |idx: usize| if idx == 2 { 5 } else { 1 };
        let single = |idx: usize| idx == 13;
        // File 3/14, hunk 2/5.
        let pos = position_info(&visible, 14, Some(2), Some((2, Some(1))), hunks, single).unwrap();
        assert_eq!((pos.file_pos, pos.file_total), (3, 14));
        assert_eq!(pos.hunk, Some((2, 5)));
        assert!(pos.can_prev && pos.can_next);
        // First / last stops disable Prev / Next.
        let pos = position_info(&visible, 14, None, Some((0, Some(0))), hunks, single).unwrap();
        assert!(!pos.can_prev && pos.can_next);
        let pos = position_info(&visible, 14, None, Some((13, None)), hunks, single).unwrap();
        assert!(pos.can_prev && !pos.can_next);
        assert_eq!(pos.hunk, None, "single-stop files have no hunk position");
        // No nav yet: first file, both directions available.
        let pos = position_info(&visible, 14, None, None, hunks, single).unwrap();
        assert_eq!((pos.file_pos, pos.hunk), (1, None));
        assert!(pos.can_prev && pos.can_next);
        // Filtered sidebar: denominator is the visible list; a
        // current file filtered out falls back to all files.
        let filtered = vec![2, 5, 9];
        let pos = position_info(&filtered, 14, Some(5), Some((5, Some(0))), hunks, single).unwrap();
        assert_eq!((pos.file_pos, pos.file_total), (2, 3));
        let pos = position_info(&filtered, 14, Some(3), Some((3, Some(0))), hunks, single).unwrap();
        assert_eq!((pos.file_pos, pos.file_total), (4, 14));
        assert!(position_info(&[], 0, None, None, hunks, single).is_none());
    }

    #[test]
    fn status_colors_added_modified_deleted() {
        for palette in [Palette::light(), Palette::dark()] {
            assert_eq!(status_style(FileStatus::Added, &palette).1, palette.success);
            assert_eq!(
                status_style(FileStatus::Modified, &palette).1,
                palette.warning
            );
            assert_eq!(
                status_style(FileStatus::Deleted, &palette).1,
                palette.error_fg
            );
            assert_eq!(status_style(FileStatus::Renamed, &palette).1, palette.link);
            assert_ne!(palette.warning, palette.success);
            assert_ne!(palette.warning, palette.error_fg);
        }
    }
}
