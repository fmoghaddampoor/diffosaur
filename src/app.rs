//! The egui application: toolbar, file sidebar, diff/commits views.
//! Everything is drawn by egui and tessellated for the wgpu renderer,
//! on desktop and in the browser alike.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use eframe::egui::{
    self, Align, Color32, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    TextWrapMode, TextureHandle, TextureOptions, Vec2,
};

use crate::cli::LaunchConfig;
use crate::diff::{
    parse_unified_diff, CommitInfo, DiffLine, FileDiff, FileStatus, LineKind, ParsedDiff,
};
use crate::markdown::render_markdown;
use crate::sample::{
    sample_commit_files, sample_commits, sample_logo_pixels, SAMPLE_DIFF, SAMPLE_TITLE,
};
use crate::syntax::{find_ranges, tokenize, word_diff_ranges, Language, SyntaxColors};
use crate::theme::Palette;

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
        result: Result<String, String>,
    },
    Commits(Result<Vec<CommitInfo>, String>),
    Image {
        file: usize,
        side: Side,
        result: Result<DecodedImage, String>,
    },
    DiffAndCommits {
        label: String,
        origin: DiffOrigin,
        result: Result<(String, Vec<CommitInfo>), String>,
    },
    WholeFile {
        file: usize,
        result: Result<String, String>,
    },
    AzureChanges {
        label: String,
        origin: DiffOrigin,
        commit: Option<CommitView>,
        result: Result<Vec<AzureChange>, String>,
    },
    CommitDiff {
        view: CommitView,
        label: String,
        origin: DiffOrigin,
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
    pub path: String,
    pub change_type: String,
}

/// Accumulates Azure per-file contents until the diff can be assembled.
struct AzurePending {
    label: String,
    origin: DiffOrigin,
    commit: Option<CommitView>,
    changes: Vec<AzureChange>,
    base_contents: HashMap<usize, Result<Vec<u8>, String>>,
    head_contents: HashMap<usize, Result<Vec<u8>, String>>,
    remaining: usize,
}

/// One flattened, fixed-height row of the virtualized diff list.
#[derive(Debug, Clone, Copy)]
enum FlatRow {
    FileHeader(usize),
    HunkHeader(usize, usize),
    /// (file, hunk, line, counterpart line for word-diff)
    Unified(usize, usize, usize, Option<usize>),
    /// (file, hunk, base line, head line)
    Split(usize, usize, Option<usize>, Option<usize>),
    Note(usize),
}

impl FlatRow {
    fn height(&self) -> f32 {
        match self {
            FlatRow::FileHeader(_) => 32.0,
            FlatRow::HunkHeader(..) => 20.0,
            FlatRow::Unified(..) | FlatRow::Split(..) => 18.0,
            FlatRow::Note(_) => 40.0,
        }
    }
}

pub struct DiffViewerApp {
    dark: bool,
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
    search_current: Option<usize>,
    search_scroll_pending: bool,
    /// Current Prev/Next navigation stop: (file, hunk) — hunk is None
    /// for single-stop files (binary/image/Markdown preview/whole file).
    nav_current: Option<(usize, Option<usize>)>,
    nav_scroll_pending: bool,
    selected_text: String,
    /// Side-by-side split position: fraction of width for the base panel.
    split_ratio: f32,
    /// File-list sidebar width (px) and collapsed state.
    sidebar_width: f32,
    sidebar_collapsed: bool,
    sidebar_width_dirty: bool,
    whole_file: HashSet<usize>,
    whole_file_content: HashMap<usize, Result<String, String>>,
    azure_pending: Option<AzurePending>,
    diff_version: u64,
    flat_rows: Vec<FlatRow>,
    flat_offsets: Vec<f32>,
    flat_total_height: f32,
    flat_key: u64,
    /// Cached per-file (+adds, -dels), totals and longest line, computed
    /// once per diff instead of scanning every line every frame.
    file_stats: Vec<(usize, usize)>,
    total_additions: usize,
    total_deletions: usize,
    max_line_chars: usize,
    viewed_version: u64,
    visible_cache: Option<(u64, String, bool, u64, Vec<usize>)>,
    search_cache: Option<(u64, String, Vec<(usize, usize, usize)>)>,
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
            dark: true,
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
            nav_current: None,
            nav_scroll_pending: false,
            selected_text: String::new(),
            split_ratio: 0.5,
            sidebar_width: 300.0,
            sidebar_collapsed: false,
            sidebar_width_dirty: false,
            whole_file: HashSet::new(),
            whole_file_content: HashMap::new(),
            azure_pending: None,
            diff_version: 0,
            flat_rows: Vec::new(),
            flat_offsets: Vec::new(),
            flat_total_height: 0.0,
            flat_key: u64::MAX,
            file_stats: Vec::new(),
            total_additions: 0,
            total_deletions: 0,
            max_line_chars: 80,
            viewed_version: 0,
            visible_cache: None,
            search_cache: None,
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
        app.split_ratio = layout.0.clamp(0.2, 0.8);
        app.sidebar_width = layout.1.clamp(200.0, 520.0);
        app.sidebar_collapsed = layout.2;
        app.load_sample();
        app
    }
}

impl DiffViewerApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self::default()
    }

    pub fn with_launch_config(mut self, config: LaunchConfig) -> Self {
        self.dark = config.dark;
        if config.split_view {
            self.view_mode = ViewMode::Split;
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
            self.set_diff(patch, config.label.clone(), DiffOrigin::Patch);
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

    fn set_diff(&mut self, text: String, title: String, origin: DiffOrigin) {
        let parsed = parse_unified_diff(&text);
        self.set_parsed_diff(parsed, title, origin);
    }

    fn set_parsed_diff(&mut self, parsed: ParsedDiff, title: String, origin: DiffOrigin) {
        self.diff = parsed;
        // A fresh diff is the branch comparison unless the caller
        // (single-commit loading) marks it as a commit view after.
        self.commit_view = None;
        self.title = title;
        self.origin = origin;
        self.selected = None;
        self.viewed = vec![false; self.diff.files.len()];
        self.md_preview.clear();
        self.collapsed_files.clear();
        self.whole_file.clear();
        self.whole_file_content.clear();
        self.search_current = None;
        self.nav_current = None;
        self.nav_scroll_pending = false;
        self.search_cache = None;
        self.visible_cache = None;
        self.md_content_cache.clear();
        self.images.clear();
        // One pass over the diff: per-file stats, totals, longest line.
        self.file_stats = self
            .diff
            .files
            .iter()
            .map(|f| (f.additions(), f.deletions()))
            .collect();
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
        self.tab = MainTab::Diff;
        self.error = None;
        self.diff_version = self.diff_version.wrapping_add(1);
        self.status = if self.diff.files.is_empty() {
            "No differences found (empty diff).".to_owned()
        } else {
            String::new()
        };
        self.restore_viewed();
        self.load_images_for_current_diff();
    }

    /// Fetch/decode before/after bytes for every changed image file,
    /// using whatever source the current diff came from.
    fn load_images_for_current_diff(&mut self) {
        let image_files: Vec<(usize, FileStatus, Option<String>, Option<String>)> = self
            .diff
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.is_image())
            .map(|(i, f)| (i, f.status, f.old_path.clone(), f.new_path.clone()))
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
                for (idx, status, old_path, new_path) in image_files {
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
            DiffOrigin::GitHub {
                owner_repo,
                base,
                head,
            } => {
                let Some(ctx) = self.last_ctx.clone() else {
                    return;
                };
                for (idx, status, old_path, new_path) in image_files {
                    let mut entry = FileImages {
                        loading: true,
                        ..Default::default()
                    };
                    let mut requests = Vec::new();
                    if status != FileStatus::Added {
                        if let Some(path) = old_path {
                            requests.push((Side::Base, path, base.clone()));
                        }
                    }
                    if status != FileStatus::Deleted {
                        if let Some(path) = new_path {
                            requests.push((Side::Head, path, head.clone()));
                        }
                    }
                    if requests.is_empty() {
                        entry.loading = false;
                    }
                    self.images.insert(idx, entry);
                    for (side, path, git_ref) in requests {
                        self.pending += 1;
                        let url = format!(
                            "https://api.github.com/repos/{}/contents/{}?ref={}",
                            owner_repo,
                            encode_path(&path),
                            percent_encode(&git_ref)
                        );
                        let mut request = ehttp::Request::get(url);
                        request
                            .headers
                            .insert("Accept", "application/vnd.github.raw+json");
                        request.headers.insert("X-GitHub-Api-Version", "2022-11-28");
                        request.headers.insert("User-Agent", "diffosaur");
                        if !self.gh_token.trim().is_empty() {
                            request.headers.insert(
                                "Authorization",
                                &format!("Bearer {}", self.gh_token.trim()),
                            );
                        }
                        let tx = self.tx.clone();
                        let ctx = ctx.clone();
                        ehttp::fetch(request, move |result| {
                            let decoded = result
                                .map_err(|e| format!("GitHub image fetch failed: {e}"))
                                .and_then(|resp| {
                                    if resp.ok {
                                        decode_image(&resp.bytes)
                                    } else {
                                        Err(format!(
                                            "GitHub returned {} {} for image",
                                            resp.status, resp.status_text
                                        ))
                                    }
                                });
                            let _ = tx.send(FetchMsg::Image {
                                file: idx,
                                side,
                                result: decoded,
                            });
                            ctx.request_repaint();
                        });
                    }
                }
            }
            DiffOrigin::GitLab {
                instance,
                project,
                base,
                head,
            } => {
                let Some(ctx) = self.last_ctx.clone() else {
                    return;
                };
                for (idx, status, old_path, new_path) in image_files {
                    let mut requests = Vec::new();
                    if status != FileStatus::Added {
                        if let Some(path) = old_path {
                            requests.push((Side::Base, path, base.clone()));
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
                        self.pending += 1;
                        let url = format!(
                            "{}/api/v4/projects/{}/repository/files/{}/raw?ref={}",
                            instance,
                            percent_encode(&project),
                            percent_encode(&path),
                            percent_encode(&git_ref)
                        );
                        let mut request = ehttp::Request::get(url);
                        request.headers.insert("User-Agent", "diffosaur");
                        if !self.gl_token.trim().is_empty() {
                            request
                                .headers
                                .insert("PRIVATE-TOKEN", self.gl_token.trim());
                        }
                        let tx = self.tx.clone();
                        let ctx = ctx.clone();
                        ehttp::fetch(request, move |result| {
                            let decoded = result
                                .map_err(|e| format!("GitLab image fetch failed: {e}"))
                                .and_then(|resp| {
                                    if resp.ok {
                                        decode_image(&resp.bytes)
                                    } else {
                                        Err(provider_http_error("GitLab", &resp))
                                    }
                                });
                            let _ = tx.send(FetchMsg::Image {
                                file: idx,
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
                    result,
                } => match result {
                    Ok(text) => self.set_diff(text, label, origin),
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
                    result,
                } => match result {
                    Ok((text, commits)) => {
                        self.commits = commits;
                        self.selected_commit = None;
                        self.set_diff(text, label, origin);
                    }
                    Err(e) => self.error = Some(e),
                },
                FetchMsg::WholeFile { file, result } => {
                    self.whole_file_content.insert(file, result);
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
                    result,
                } => match result {
                    Ok(text) => {
                        self.selected_commit = Some(view.index);
                        self.set_diff(text, label, origin);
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
                FetchMsg::Image { file, side, result } => {
                    let entry = self.images.entry(file).or_default();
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
                self.set_parsed_diff(parsed, label, DiffOrigin::Sample);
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
                                base: parent,
                                head: commit.hash.clone(),
                            },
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
                    format!(
                        "{}/commits/{}/changes?api-version=7.1",
                        base_url,
                        percent_encode(&commit.hash)
                    )
                } else {
                    format!(
                        "{}/diffs/commits?baseVersion={}&baseVersionType=commit&targetVersion={}&targetVersionType=commit&api-version=7.1",
                        base_url,
                        percent_encode(&parent),
                        percent_encode(&commit.hash)
                    )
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
                    self.set_diff(text, label, DiffOrigin::Local { repo, base, head });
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
        let f = &self.diff.files[file];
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
    /// walks hunks across files in order; in Single file mode the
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
            let url = format!(
                "{}/diffs/commits?baseVersion={}&baseVersionType=branch&targetVersion={}&targetVersionType=branch&api-version=7.1",
                self.azure_base_url(),
                percent_encode(&base),
                percent_encode(&head)
            );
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
            let url = format!(
                "{}/commits?searchCriteria.compareVersion.version={}&searchCriteria.compareVersion.versionType=branch&searchCriteria.itemVersion.version={}&searchCriteria.itemVersion.versionType=branch&api-version=7.1",
                self.azure_base_url(),
                percent_encode(&base),
                percent_encode(&head)
            );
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
        changes: Vec<AzureChange>,
    ) {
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
        // A single-commit diff addresses contents by commit id; the
        // branch comparison by branch name. Root commit: no base side.
        let (base_version_type, head_version_type) = if commit.is_some() {
            ("commit", "commit")
        } else {
            ("branch", "branch")
        };
        let mut remaining = 0usize;
        for (index, change) in changes.iter().enumerate() {
            let sides: &[(Side, &str, &str)] =
                if base.is_empty() || change.change_type.contains("add") {
                    &[(Side::Head, &head, head_version_type)]
                } else if change.change_type.contains("delete") {
                    &[(Side::Base, &base, base_version_type)]
                } else {
                    &[
                        (Side::Base, &base, base_version_type),
                        (Side::Head, &head, head_version_type),
                    ]
                };
            for (side, branch, version_type) in sides {
                remaining += 1;
                self.pending += 1;
                let url = format!(
                    "{}/items?path={}&versionDescriptor.version={}&versionDescriptor.versionType={}&includeContent=true&$format=octetStream&api-version=7.1",
                    base_url,
                    percent_encode(&change.path),
                    percent_encode(branch),
                    version_type
                );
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
            base_contents: HashMap::new(),
            head_contents: HashMap::new(),
            remaining,
        });
        if remaining == 0 {
            self.finish_azure_compare();
        }
    }

    fn finish_azure_compare(&mut self) {
        let Some(pending) = self.azure_pending.take() else {
            return;
        };
        let mut text = String::new();
        let mut image_data: Vec<(usize, Option<DecodedImage>, Option<DecodedImage>)> = Vec::new();
        for (index, change) in pending.changes.iter().enumerate() {
            let path = change.path.trim_start_matches('/');
            let base_bytes = pending
                .base_contents
                .get(&index)
                .and_then(|r| r.as_ref().ok());
            let head_bytes = pending
                .head_contents
                .get(&index)
                .and_then(|r| r.as_ref().ok());
            let is_image = [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
                .iter()
                .any(|ext| path.to_ascii_lowercase().ends_with(ext));
            if is_image {
                text.push_str(&format!(
                    "diff --git a/{path} b/{path}\nBinary files a/{path} and b/{path} differ\n"
                ));
                image_data.push((
                    index,
                    base_bytes.and_then(|b| decode_image(b).ok()),
                    head_bytes.and_then(|b| decode_image(b).ok()),
                ));
                continue;
            }
            let base_text = base_bytes
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let head_text = head_bytes
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            text.push_str(&make_unified_diff(
                path,
                &base_text,
                &head_text,
                self.context_lines as usize,
                change.change_type.contains("add"),
                change.change_type.contains("delete"),
            ));
        }
        self.set_diff(text, pending.label, pending.origin);
        if let Some(view) = pending.commit {
            self.selected_commit = Some(view.index);
            self.commit_view = Some(view);
        }
        for (index, base, head) in image_data {
            self.images.insert(
                index,
                FileImages {
                    base,
                    head,
                    ..Default::default()
                },
            );
        }
    }

    /// Load the whole head-side file (or base-side for deletions).
    fn load_whole_file(&mut self, ctx: &egui::Context, file_idx: usize) {
        let Some(file) = self.diff.files.get(file_idx).cloned() else {
            return;
        };
        if self.whole_file_content.contains_key(&file_idx) {
            return;
        }
        let deleted = file.status == FileStatus::Deleted;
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
                // Only the hunks are known: reconstruct and label it.
                let content = file.head_content_from_hunks();
                self.whole_file_content.insert(
                    file_idx,
                    Ok(format!(
                        "(reconstructed from diff hunks only — unchanged parts outside the hunks are not available for sample/patch diffs)\n{content}"
                    )),
                );
            }
            DiffOrigin::Local { repo, base, head } => {
                let git_ref = if deleted { base } else { head };
                let result = local_git_show(&repo, &git_ref, &path).and_then(|bytes| {
                    String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8 text.".to_owned())
                });
                self.whole_file_content.insert(file_idx, result);
            }
            DiffOrigin::GitHub {
                owner_repo,
                base,
                head,
            } => {
                let git_ref = if deleted { base } else { head };
                let url = format!(
                    "https://api.github.com/repos/{}/contents/{}?ref={}",
                    owner_repo,
                    encode_path(&path),
                    percent_encode(&git_ref)
                );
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
                self.spawn_text_fetch(ctx, file_idx, request, "GitHub");
            }
            DiffOrigin::GitLab {
                instance,
                project,
                base,
                head,
            } => {
                let git_ref = if deleted { base } else { head };
                let url = format!(
                    "{}/api/v4/projects/{}/repository/files/{}/raw?ref={}",
                    instance,
                    percent_encode(&project),
                    percent_encode(&path),
                    percent_encode(&git_ref)
                );
                let mut request = ehttp::Request::get(url);
                request.headers.insert("User-Agent", "diffosaur");
                if !self.gl_token.trim().is_empty() {
                    request
                        .headers
                        .insert("PRIVATE-TOKEN", self.gl_token.trim());
                }
                self.spawn_text_fetch(ctx, file_idx, request, "GitLab");
            }
            DiffOrigin::Azure {
                org,
                project,
                repo,
                base,
                head,
            } => {
                let branch = if deleted { base } else { head };
                let version_type = if self.commit_view.is_some() {
                    "commit"
                } else {
                    "branch"
                };
                let url = format!(
                    "{}/items?path={}&versionDescriptor.version={}&versionDescriptor.versionType={}&includeContent=true&$format=octetStream&api-version=7.1",
                    azure_base_url(&org, &project, &repo),
                    percent_encode(&format!("/{path}")),
                    percent_encode(&branch),
                    version_type
                );
                let request = self.azure_request(url);
                self.spawn_text_fetch(ctx, file_idx, request, "Azure DevOps");
            }
        }
    }

    fn spawn_text_fetch(
        &mut self,
        ctx: &egui::Context,
        file_idx: usize,
        request: ehttp::Request,
        provider: &'static str,
    ) {
        self.pending += 1;
        self.whole_file_content
            .insert(file_idx, Err("Loading…".to_owned()));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        ehttp::fetch(request, move |result| {
            let text = result
                .map_err(|e| format!("{provider} request failed: {e}"))
                .and_then(|resp| {
                    if resp.ok {
                        String::from_utf8(resp.bytes)
                            .map_err(|_| "File is not valid UTF-8 text.".to_owned())
                    } else {
                        Err(provider_http_error(provider, &resp))
                    }
                });
            let _ = tx.send(FetchMsg::WholeFile {
                file: file_idx,
                result: text,
            });
            ctx.request_repaint();
        });
    }

    /// All search matches as (file, hunk, line) indices, cached per
    /// (diff version, query) so typing/scrolling never rescans the diff.
    fn ensure_search_cache(&mut self) {
        let query = self.search_query.clone();
        if let Some((v, q, _)) = &self.search_cache {
            if *v == self.diff_version && *q == query {
                return;
            }
        }
        let needle = query.trim().to_ascii_lowercase();
        let mut out = Vec::new();
        if !needle.is_empty() {
            for (fi, file) in self.diff.files.iter().enumerate() {
                for (hi, hunk) in file.hunks.iter().enumerate() {
                    for (li, line) in hunk.lines.iter().enumerate() {
                        if line.text.to_ascii_lowercase().contains(&needle) {
                            out.push((fi, hi, li));
                        }
                    }
                }
            }
        }
        self.search_cache = Some((self.diff_version, query, out));
    }

    fn search_match_count(&mut self) -> usize {
        self.ensure_search_cache();
        self.search_cache.as_ref().map(|c| c.2.len()).unwrap_or(0)
    }
    fn jump_to_search_match(&mut self, delta: isize) {
        self.ensure_search_cache();
        let matches = self
            .search_cache
            .as_ref()
            .map(|c| c.2.clone())
            .unwrap_or_default();
        if matches.is_empty() {
            self.search_current = None;
            return;
        }
        let cur = self.search_current.unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(matches.len() as isize) as usize;
        self.search_current = Some(next);
        self.selected = Some(matches[next].0);
        self.nav_current = Some((matches[next].0, Some(matches[next].1)));
        self.tab = MainTab::Diff;
        self.search_scroll_pending = true;
    }
}

impl DiffViewerApp {
    fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        let palette = self.palette();
        // GitHub-like grouping, row 1: app title and Diff/Commits tabs
        // on the left (Prev/Next file live above the diff panels:
        // Prev at the far left, Next at the far right); theme icon
        // and the provider
        // dropdown right-aligned. The provider lives in ONE dropdown
        // (no separate provider button row), so the top stays tight.
        ui.horizontal_wrapped(|ui| {
            ui.heading("Diffosaur");
            ui.separator();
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
                ui.label("Loading\u{2026}");
            }
            // No repo/branch name is repeated here: the input fields
            // below already show them, and in side-by-side each panel
            // shows its branch inside its own header.
            // Right-aligned group. In right-to-left layout the first
            // widget added is the rightmost: provider dropdown at the
            // far right edge, its icon just left of it, then the theme
            // icon. Visual order: [sun/moon] | [icon][Provider v].
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                egui::ComboBox::from_id_salt("provider")
                    .selected_text(self.mode.label())
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for mode in SourceMode::ALL {
                            ui.horizontal(|ui| {
                                icon_label(ui, &palette, mode.icon());
                                ui.selectable_value(&mut self.mode, mode, mode.label())
                                    .on_hover_text(mode.tooltip());
                            });
                        }
                    })
                    .response
                    .on_hover_text(
                        "Provider: where the branches come from (Local, GitHub, GitLab, Azure DevOps)",
                    );
                icon_label(ui, &palette, self.mode.icon());
                ui.separator();
                // Icon-only theme toggle: sun in dark mode (tap for
                // light), moon in light mode (tap for dark).
                // Painter-drawn, so it renders identically on desktop
                // and wasm.
                if theme_toggle_button(ui, self.dark, &palette)
                    .on_hover_text(if self.dark {
                        "Switch to light theme (t)"
                    } else {
                        "Switch to dark theme (t)"
                    })
                    .clicked()
                {
                    self.dark = !self.dark;
                }
            });
        });
        // Source inputs
        let ctx = ui.ctx().clone();
        match self.mode {
            SourceMode::Local => {
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, &palette, Icon::Folder);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.repo_path)
                            .desired_width(260.0)
                            .hint_text("/path/to/repo"),
                    ).on_hover_text("Path to the local git repository (desktop only; in the browser use GitHub/GitLab/Azure, or drag & drop a .patch file). Refs can be local or remote-tracking branches, e.g. main vs origin/feature");
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(egui::TextEdit::singleline(&mut self.local_base).desired_width(180.0).hint_text("base branch")).on_hover_text("Base branch/ref (the \u{201c}before\u{201d} side), e.g. main or origin/main");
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
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(egui::TextEdit::singleline(&mut self.local_head).desired_width(180.0).hint_text("head branch")).on_hover_text("Head branch/ref (the \u{201c}after\u{201d} side), e.g. feature or origin/feature");
                    icon_label(ui, &palette, Icon::Cloud);
                    ui.checkbox(&mut self.fetch_first, "git fetch first")
                        .on_hover_text("Run git fetch before comparing, so remote-tracking branches are up to date");
                    if icon_button(ui, &palette, Icon::Play, "Compare", false)
                        .on_hover_text("Compare the local base and head branches")
                        .clicked()
                    {
                        self.run_local_compare();
                    }
                });
            }
            SourceMode::GitHub => {
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, &palette, Icon::Globe);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gh_owner_repo)
                            .desired_width(220.0)
                            .hint_text("owner/repo"),
                    )
                    .on_hover_text("GitHub repository as owner/repo");
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gh_base)
                            .desired_width(180.0)
                            .hint_text("base branch"),
                    )
                    .on_hover_text("Base branch on GitHub (the \u{201c}before\u{201d} side)");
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
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gh_head)
                            .desired_width(180.0)
                            .hint_text("head branch"),
                    )
                    .on_hover_text("Head branch on GitHub (the \u{201c}after\u{201d} side)");
                    if icon_button(ui, &palette, Icon::Play, "Compare", false)
                        .on_hover_text("Compare the GitHub base and head branches")
                        .clicked()
                    {
                        self.run_github_compare(&ctx);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, &palette, Icon::Key);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gh_token)
                            .password(true)
                            .desired_width(220.0)
                            .hint_text("session only, never saved"),
                    ).on_hover_text("Optional GitHub token for private repos / higher rate limits. Session only, never saved.");
                });
            }
            SourceMode::GitLab => {
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, &palette, Icon::Globe);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gl_instance)
                            .desired_width(200.0)
                            .hint_text("https://gitlab.com"),
                    )
                    .on_hover_text("GitLab instance URL (change for self-hosted GitLab)");
                    icon_label(ui, &palette, Icon::Files);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gl_project)
                            .desired_width(200.0)
                            .hint_text("group/project"),
                    )
                    .on_hover_text("GitLab project path, e.g. group/project");
                });
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gl_base)
                            .desired_width(180.0)
                            .hint_text("base branch"),
                    )
                    .on_hover_text("Base branch on GitLab (the \u{201c}before\u{201d} side)");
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
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gl_head)
                            .desired_width(180.0)
                            .hint_text("head branch"),
                    )
                    .on_hover_text("Head branch on GitLab (the \u{201c}after\u{201d} side)");
                    if icon_button(ui, &palette, Icon::Play, "Compare", false)
                        .on_hover_text("Compare the GitLab base and head branches")
                        .clicked()
                    {
                        self.run_gitlab_compare(&ctx);
                    }
                    icon_label(ui, &palette, Icon::Key);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gl_token)
                            .password(true)
                            .desired_width(180.0)
                            .hint_text("session only, never saved"),
                    )
                    .on_hover_text(
                        "Optional GitLab token for private projects. Session only, never saved.",
                    );
                });
            }
            SourceMode::Azure => {
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, &palette, Icon::Cloud);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.az_org)
                            .desired_width(140.0)
                            .hint_text("organization"),
                    )
                    .on_hover_text("Azure DevOps organization name");
                    icon_label(ui, &palette, Icon::Files);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.az_project)
                            .desired_width(140.0)
                            .hint_text("project"),
                    )
                    .on_hover_text("Azure DevOps project name");
                    icon_label(ui, &palette, Icon::Folder);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.az_repo)
                            .desired_width(140.0)
                            .hint_text("repository"),
                    )
                    .on_hover_text("Azure DevOps repository name");
                });
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.az_base)
                            .desired_width(180.0)
                            .hint_text("base branch"),
                    )
                    .on_hover_text("Base branch in Azure DevOps (the \u{201c}before\u{201d} side)");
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
                    icon_label(ui, &palette, Icon::Branch);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.az_head)
                            .desired_width(180.0)
                            .hint_text("head branch"),
                    )
                    .on_hover_text("Head branch in Azure DevOps (the \u{201c}after\u{201d} side)");
                    if icon_button(ui, &palette, Icon::Play, "Compare", false)
                        .on_hover_text("Compare the Azure DevOps base and head branches")
                        .clicked()
                    {
                        self.run_azure_compare(&ctx);
                    }
                    icon_label(ui, &palette, Icon::Key);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.az_pat)
                            .password(true)
                            .desired_width(180.0)
                            .hint_text("session only, never saved"),
                    )
                    .on_hover_text(
                        "Optional Azure DevOps personal access token. Session only, never saved.",
                    );
                });
            }
        }
        // Diff settings bar (GitHub "Files changed" style): summary,
        // view dropdown, diff-settings menu, expand/collapse all, search.
        ui.horizontal_wrapped(|ui| {
            let files = self.diff.files.len();
            ui.strong(format!(
                "{files} changed file{} with ",
                if files == 1 { "" } else { "s" }
            ));
            ui.colored_label(
                palette.success,
                format!("+{} additions", self.total_additions),
            );
            ui.strong("and");
            ui.colored_label(
                palette.error_fg,
                format!("-{} deletions", self.total_deletions),
            );
            ui.separator();
            // View mode dropdown (u / s shortcuts stay in sync: the
            // ComboBox label is derived from self.view_mode every frame),
            // with a split/unified icon in front of it.
            icon_label(
                ui,
                &palette,
                match self.view_mode {
                    ViewMode::Unified => Icon::Unified,
                    ViewMode::Split => Icon::Split,
                },
            );
            egui::ComboBox::from_id_salt("view_mode")
                .selected_text(match self.view_mode {
                    ViewMode::Unified => "Unified",
                    ViewMode::Split => "Side-by-side",
                })
                .width(140.0)
                .show_ui(ui, |ui| {
                    ui.horizontal(|ui| {
                        icon_label(ui, &palette, Icon::Unified);
                        ui.selectable_value(&mut self.view_mode, ViewMode::Unified, "Unified")
                            .on_hover_text("One column: removals and additions together (u)");
                    });
                    ui.horizontal(|ui| {
                        icon_label(ui, &palette, Icon::Split);
                        ui.selectable_value(&mut self.view_mode, ViewMode::Split, "Side-by-side")
                            .on_hover_text(
                                "Two panels: base left, head right; drag the divider to resize (s)",
                            );
                    });
                })
                .response
                .on_hover_text("Diff view mode (u = Unified, s = Side-by-side)");
            // Diff settings menu: whitespace + context, like GitHub's gear.
            let mut context_changed = false;
            let settings_btn = icon_button(ui, &palette, Icon::Gear, "Diff settings", false)
                .on_hover_text("Diff settings: hide whitespace, context lines, view mode");
            egui::Popup::menu(&settings_btn).show(|ui| {
                ui.horizontal(|ui| {
                    icon_label(ui, &palette, Icon::EyeOff);
                    ui.checkbox(&mut self.ignore_whitespace, "Hide whitespace")
                        .on_hover_text(
                            "Local: git diff -w. Other providers: whitespace-only line pairs are hidden.",
                        );
                });
                ui.separator();
                ui.horizontal(|ui| {
                    icon_label(ui, &palette, Icon::Page);
                    ui.label("Context lines:");
                });
                ui.horizontal(|ui| {
                    for n in [3u32, 10, 25] {
                        if ui
                            .selectable_label(self.context_lines == n, n.to_string())
                            .on_hover_text(format!(
                                "Show {n} unchanged context lines around each change (local git / Azure)"
                            ))
                            .clicked()
                        {
                            self.context_lines = n;
                            context_changed = true;
                        }
                    }
                });
                ui.separator();
                ui.label("View:");
                ui.horizontal(|ui| {
                    icon_label(ui, &palette, Icon::Unified);
                    ui.selectable_value(&mut self.view_mode, ViewMode::Unified, "Unified")
                        .on_hover_text("One column: removals and additions together (u)");
                });
                ui.horizontal(|ui| {
                    icon_label(ui, &palette, Icon::Split);
                    ui.selectable_value(&mut self.view_mode, ViewMode::Split, "Side-by-side")
                        .on_hover_text("Two panels: base left, head right (s)");
                });
            });
            if context_changed {
                if self.mode == SourceMode::Local {
                    if let Some(view) = self.commit_view.clone() {
                        self.open_commit_diff(&ctx, view.index);
                    } else {
                        self.run_local_compare();
                    }
                } else {
                    self.status =
                        "Context lines apply to local git diff (and Azure diff generation); \
                         GitHub/GitLab compare APIs return fixed context."
                            .to_owned();
                }
            }
            if icon_button(ui, &palette, Icon::Expand, "Expand all", false)
                .on_hover_text("Expand every file in the diff")
                .clicked()
            {
                self.collapsed_files.clear();
            }
            if icon_button(ui, &palette, Icon::Collapse, "Collapse all", false)
                .on_hover_text("Collapse every file to its header bar")
                .clicked()
            {
                self.collapsed_files = (0..self.diff.files.len()).collect();
            }
            ui.separator();
            // File-scope dropdown (icon + label), right next to the search
            // bar: "All files" shows every file together in one diff and
            // disables search; "Single file" shows one file and enables it.
            // This is the only All-files control (none in the sidebar).
            let all_files = self.selected.is_none();
            icon_label(
                ui,
                &palette,
                if all_files { Icon::Files } else { Icon::Page },
            );
            let mut scope_choice: Option<bool> = None; // Some(true)=All, Some(false)=Single
            egui::ComboBox::from_id_salt("file_scope")
                .selected_text(if all_files {
                    format!("All files ({files})")
                } else {
                    "Single file".to_owned()
                })
                .width(150.0)
                .show_ui(ui, |ui| {
                    ui.horizontal(|ui| {
                        icon_label(ui, &palette, Icon::Files);
                        if ui
                            .selectable_label(all_files, format!("All files ({files})"))
                            .on_hover_text(
                                "Show all files together in the same diff (search disabled)",
                            )
                            .clicked()
                        {
                            scope_choice = Some(true);
                        }
                    });
                    ui.horizontal(|ui| {
                        icon_label(ui, &palette, Icon::Page);
                        if ui
                            .selectable_label(!all_files, "Single file")
                            .on_hover_text(
                                "Show one file at a time (click a file in the list); search enabled",
                            )
                            .clicked()
                        {
                            scope_choice = Some(false);
                        }
                    });
                })
                .response
                .on_hover_text("File scope: All files together, or a single file");
            if let Some(want_all) = scope_choice {
                self.tab = MainTab::Diff;
                if want_all {
                    self.selected = None;
                    self.search_current = None;
                    self.nav_current = None;
                } else if self.selected.is_none() {
                    // Enter single-file mode on the first visible file.
                    self.selected = self.visible_indices().first().copied();
                    self.nav_current = self.selected.map(|i| self.first_nav_stop(i));
                }
            }
            let search_enabled = self.selected.is_some();
            icon_label(ui, &palette, Icon::Search);
            let search_id = egui::Id::unique("diff_search_box");
            let response = ui
                .add_enabled(
                    search_enabled,
                    egui::TextEdit::singleline(&mut self.search_query)
                        .id(search_id)
                        .desired_width(220.0)
                        .hint_text("text to find (Ctrl+F)"),
                )
                .on_hover_text(if search_enabled {
                    "Find text in the diff (Ctrl+F); Enter jumps to the next match"
                } else {
                    "Search is disabled while All files is active \u{2014} switch to Single file to search"
                });
            if response.changed() {
                self.search_current = None;
            }
            if search_enabled
                && response.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                self.jump_to_search_match(1);
            }
            let match_count = if search_enabled {
                self.search_match_count()
            } else {
                0
            };
            if search_enabled && !self.search_query.trim().is_empty() {
                ui.label(format!(
                    "{} match(es){}",
                    match_count,
                    self.search_current
                        .map(|c| format!(", showing {}", c + 1))
                        .unwrap_or_default()
                ));
                if icon_button(ui, &palette, Icon::Prev, "Prev match", false).on_hover_text("Jump to the previous search match").clicked() {
                    self.jump_to_search_match(-1);
                }
                if icon_button(ui, &palette, Icon::Next, "Next match", false).on_hover_text("Jump to the next search match (Enter in the search box)").clicked() {
                    self.jump_to_search_match(1);
                }
            }
            ui.separator();
            if icon_button(ui, &palette, Icon::Sample, "Load sample", false).on_hover_text("Load the built-in sample diff (code, Markdown, image, deleted file)").clicked() {
                self.load_sample();
            }
        });
        if let Some(error) = self.error.clone() {
            egui::Frame::new()
                .fill(palette.error_bg)
                .inner_margin(Margin::symmetric(10, 8))
                .corner_radius(6)
                .show(ui, |ui| {
                    ui.colored_label(palette.error_fg, error);
                });
        } else if !self.status.is_empty() {
            ui.colored_label(palette.muted, &self.status);
        }
    }

    fn sidebar_ui(&mut self, ui: &mut egui::Ui) {
        let palette = self.palette();
        ui.horizontal(|ui| {
            icon_label(ui, &palette, Icon::Files);
            ui.heading("Files");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("\u{00ab}")
                    .on_hover_text("Collapse the file list (drag its right edge to resize it)")
                    .clicked()
                {
                    self.sidebar_collapsed = true;
                    self.persist_layout();
                }
            });
        });
        ui.horizontal(|ui| {
            icon_label(ui, &palette, Icon::Search);
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .desired_width(f32::INFINITY)
                    .hint_text("Jump to file…"),
            )
            .on_hover_text("Jump to a file: filter the file list by path text");
        });
        ui.horizontal(|ui| {
            icon_label(ui, &palette, Icon::EyeOff);
            ui.checkbox(&mut self.hide_viewed, "Hide viewed files")
                .on_hover_text("Hide files you marked as viewed with the eye button");
        });
        let total = self.diff.files.len();
        let viewed_count = self.viewed.iter().filter(|v| **v).count();
        if total > 0 {
            ui.add(
                egui::ProgressBar::new(viewed_count as f32 / total as f32)
                    .text(format!("{viewed_count}/{total} files viewed")),
            );
        }
        ui.separator();
        // Virtualized file list: only visible rows are drawn, so a
        // 10,000-file diff scrolls as smoothly as a 10-file one.
        // Clicking a file switches to Single file mode (the All files /
        // Single file dropdown lives next to the search bar, not here).
        let indices = self.visible_indices();
        let diff = std::mem::take(&mut self.diff);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 34.0, indices.len(), |ui, range| {
                for row in range {
                    let idx = indices[row];
                    let file = &diff.files[idx];
                    let path = file.display_path();
                    let (adds, dels) = self.file_stats.get(idx).copied().unwrap_or((0, 0));
                    let viewed = self.viewed.get(idx).copied().unwrap_or(false);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if eye_button(ui, viewed, &palette)
                            .on_hover_text(if viewed {
                                "Viewed \u{2014} click to mark unviewed"
                            } else {
                                "Mark as viewed"
                            })
                            .clicked()
                        {
                            if let Some(v) = self.viewed.get_mut(idx) {
                                *v = !*v;
                            }
                            self.persist_viewed();
                        }
                        let letter = match file.status {
                            FileStatus::Added => "A",
                            FileStatus::Deleted => "D",
                            FileStatus::Renamed => "R",
                            FileStatus::Modified => "M",
                        };
                        ui.add_sized(
                            [14.0, 28.0],
                            egui::Label::new(RichText::new(letter).color(palette.muted)),
                        );
                        let mut text = RichText::new(path);
                        if viewed {
                            text = text.color(palette.muted).strikethrough();
                        }
                        // Reserve room for the +/- stats; long paths truncate
                        // (full path on hover) instead of crowding the row.
                        let path_width = (ui.available_width() - 76.0).max(60.0);
                        if ui
                            .add_sized(
                                [path_width, 28.0],
                                egui::Button::selectable(
                                    self.selected == Some(idx)
                                        || (self.selected.is_none()
                                            && self.nav_current.map(|n| n.0) == Some(idx)),
                                    text,
                                )
                                .truncate(),
                            )
                            .on_hover_text(format!(
                                "{path}\nClick to see only this file\u{2019}s changes"
                            ))
                            .clicked()
                        {
                            self.selected = Some(idx);
                            self.nav_current = Some(self.first_nav_stop(idx));
                            self.tab = MainTab::Diff;
                        }
                        ui.colored_label(palette.success, format!("+{adds}"));
                        ui.colored_label(palette.error_fg, format!("-{dels}"));
                    });
                }
            });
        self.diff = diff;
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
            ui.colored_label(palette.muted, "No commits");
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
                    ui.colored_label(
                        palette.muted,
                        format!("{} · {}", commit.author, commit.date),
                    );
                    ui.separator();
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
        if visible.is_empty() {
            ui.colored_label(
                palette.muted,
                "No files to show. Load a comparison, clear the filter, or unhide viewed files.",
            );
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
            let center_label = commit_view.as_ref().map(|view| {
                let subject: String = view.subject.chars().take(60).collect();
                if view.subject.chars().count() > 60 {
                    format!("{} {subject}…", view.short_hash)
                } else {
                    format!("{} {subject}", view.short_hash)
                }
            });
            let (swap_clicked, nav_delta, back_clicked) = panel_header_ui(
                ui,
                branches.is_some() && commit_view.is_none(),
                center_label.as_deref(),
                &palette,
                self.split_ratio,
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
                // to; in Single file mode the stop is the file itself,
                // so scroll to its top.
                if self.selected.is_some() {
                    scroll_area = scroll_area.vertical_scroll_offset(0.0);
                }
                self.nav_scroll_pending = false;
            }
            scroll_area.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for &idx in &visible {
                    self.file_header_ui(ui, idx, &diff.files[idx], &palette);
                    self.file_body_ui(ui, idx, &diff.files[idx], &palette);
                    ui.add_space(10.0);
                }
            });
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
                        let hidden = whitespace_hidden_lines(hunk, self.ignore_whitespace);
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
                            if !hidden.contains(&li) {
                                self.flat_rows
                                    .push(FlatRow::Unified(idx, hi, li, counterpart[li]));
                            }
                        }
                    }
                    ViewMode::Split => {
                        for &(l, r) in &pairs {
                            if self.ignore_whitespace {
                                if let (Some(a), Some(b)) = (l, r) {
                                    let (a, b) = (&hunk.lines[a], &hunk.lines[b]);
                                    if normalize_ws(&a.text) == normalize_ws(&b.text)
                                        && a.kind != b.kind
                                    {
                                        continue;
                                    }
                                }
                            }
                            self.flat_rows.push(FlatRow::Split(idx, hi, l, r));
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
            if let Some(current) = self.search_current {
                self.ensure_search_cache();
                let target = self
                    .search_cache
                    .as_ref()
                    .and_then(|c| c.2.get(current).copied());
                if let Some((fi, hi, li)) = target {
                    let mut y = 0.0f32;
                    for (row, offset) in self.flat_rows.iter().zip(&self.flat_offsets) {
                        let hit = match row {
                            FlatRow::Unified(f, h, l, _) => (*f, *h, *l) == (fi, hi, li),
                            FlatRow::Split(f, h, l, r) => {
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
            }
            self.search_scroll_pending = false;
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

        // Take rows/offsets out instead of cloning them every frame
        // (100k+ rows); restored after drawing.
        let rows = std::mem::take(&mut self.flat_rows);
        let offsets = std::mem::take(&mut self.flat_offsets);
        scroll_area.show_viewport(ui, |ui, viewport| {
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
                } else {
                    "No textual changes (mode/rename only)"
                };
                ui.colored_label(palette.muted, msg);
            }
            FlatRow::HunkHeader(idx, hi) => {
                let hunk = &diff.files[idx].hunks[hi];
                let current = self.nav_current == Some((idx, Some(hi)));
                egui::Frame::new()
                    .fill(if current {
                        palette.accent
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
                    });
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
                self.diff_line_row(
                    ui,
                    file.display_path(),
                    line,
                    &word_ranges,
                    palette,
                    ui.available_width(),
                );
            }
            FlatRow::Split(idx, hi, left_i, right_i) => {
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
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    match left {
                        Some(line) => self.split_cell(
                            ui,
                            file.display_path(),
                            line,
                            true,
                            &left_ranges,
                            palette,
                            left_w,
                        ),
                        None => empty_cell(ui, palette, left_w),
                    }
                    match right {
                        Some(line) => self.split_cell(
                            ui,
                            file.display_path(),
                            line,
                            false,
                            &right_ranges,
                            palette,
                            right_w,
                        ),
                        None => empty_cell(ui, palette, right_w),
                    }
                });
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
        egui::Frame::new()
            .fill(palette.panel_bg)
            .stroke(Stroke::new(1.0, palette.border))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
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
                        .on_hover_text(if viewed { "Viewed \u{2014} click to mark unviewed" } else { "Mark this file as viewed" })
                        .clicked()
                    {
                        if let Some(v) = self.viewed.get_mut(idx) {
                            *v = !*v;
                        }
                        self.persist_viewed();
                    }
                    ui.strong(file.display_path());
                    if file.status == FileStatus::Renamed {
                        if let Some(old) = &file.old_path {
                            ui.colored_label(palette.muted, format!("(renamed from {old})"));
                        }
                    }
                    let (adds, dels) = self.file_stats.get(idx).copied().unwrap_or((0, 0));
                    ui.colored_label(palette.success, format!("+{adds}"));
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
                            .on_hover_text(if preview { "Show the Markdown diff" } else { "Show the rendered Markdown preview" })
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
                            .on_hover_text(if whole { "Back to the diff hunks" } else { "View the whole head-side file" })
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
                    if icon_button(ui, palette, Icon::Code, "Open in VS Code", false)
                        .on_hover_text(
                            "Open this file in VS Code (local desktop: code -g path:line; GitHub: github.dev link; other providers unsupported)",
                        )
                        .clicked()
                    {
                        self.open_in_vscode(&ctx, file);
                    }
                    if viewed {
                        ui.colored_label(palette.success, "Viewed");
                    }
                    // GitHub-style per-file "..." actions menu.
                    let path = file.display_path().to_owned();
                    let dots_btn = icon_button(ui, palette, Icon::Dots, "", false)
                        .on_hover_text("More actions for this file");
                    egui::Popup::menu(&dots_btn).show(|ui| {
                        if icon_button(ui, palette, Icon::Copy, "Copy path", false)
                            .on_hover_text("Copy this file's path to the clipboard")
                            .clicked()
                        {
                            ui.ctx().copy_text(path.clone());
                            ui.close();
                        }
                        if icon_button(ui, palette, Icon::Code, "Open in VS Code", false)
                            .on_hover_text("Open this file in VS Code (local desktop or github.dev)")
                            .clicked()
                        {
                            ui.close();
                            self.open_in_vscode(&ctx, file);
                        }
                        if !file.is_image()
                            && icon_button(ui, palette, Icon::Page, "View whole file", false)
                                .on_hover_text("View the whole head-side file")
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
            _ => {
                self.status =
                    "Open in VS Code is available in local mode (desktop) and GitHub mode (github.dev link)."
                        .to_owned();
            }
        }
    }

    /// Non-virtualized body: images, Markdown preview, whole file, or
    /// plain hunks (used when a special view is active).
    fn file_body_ui(&mut self, ui: &mut egui::Ui, idx: usize, file: &FileDiff, palette: &Palette) {
        if self.collapsed_files.contains(&idx) {
            return;
        }
        let viewed = self.viewed.get(idx).copied().unwrap_or(false);
        if viewed && self.selected != Some(idx) {
            return;
        }
        if file.is_image() {
            self.image_ui(ui, idx, file, palette);
            return;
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
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        RichText::new(format!("{:>5}", i + 1))
                                            .font(FontId::monospace(12.0))
                                            .color(palette.gutter_fg),
                                    );
                                    self.code_label(ui, lines[i], lang, palette, &[], false);
                                });
                            }
                        });
                }
                Some(Err(e)) => {
                    ui.colored_label(palette.muted, e);
                }
                None => {
                    ui.spinner();
                }
            }
            return;
        }
        if file.is_markdown() && self.md_preview.contains(&idx) {
            if file.status == FileStatus::Deleted {
                ui.colored_label(palette.muted, "File deleted");
                return;
            }
            let content = self
                .md_content_cache
                .entry(idx)
                .or_insert_with(|| file.head_content_from_hunks())
                .clone();
            egui::Frame::new()
                .fill(palette.bg)
                .stroke(Stroke::new(1.0, palette.border))
                .inner_margin(12)
                .show(ui, |ui| {
                    render_markdown(ui, &content, palette);
                });
            return;
        }
        if file.binary {
            ui.colored_label(palette.muted, "Binary file changed");
            return;
        }
        if file.hunks.is_empty() {
            ui.colored_label(palette.muted, "No textual changes (mode/rename only)");
            return;
        }
        // Plain hunks, same row rendering as the virtualized list.
        for hunk in &file.hunks {
            egui::Frame::new()
                .fill(palette.hunk_bg)
                .inner_margin(Margin::symmetric(6, 1))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(hunk.header())
                            .font(FontId::monospace(12.0))
                            .color(palette.hunk_fg),
                    );
                });
            let pairs = pair_hunk_indices(hunk);
            match self.view_mode {
                ViewMode::Unified => {
                    let hidden = whitespace_hidden_lines(hunk, self.ignore_whitespace);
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
                        if hidden.contains(&li) {
                            continue;
                        }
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
                        self.diff_line_row(
                            ui,
                            file.display_path(),
                            line,
                            &ranges,
                            palette,
                            ui.available_width(),
                        );
                    }
                }
                ViewMode::Split => {
                    for &(l, r) in &pairs {
                        let left = l.map(|i| &hunk.lines[i]);
                        let right = r.map(|i| &hunk.lines[i]);
                        if self.ignore_whitespace {
                            if let (Some(a), Some(b)) = (left, right) {
                                if a.kind != b.kind
                                    && normalize_ws(&a.text) == normalize_ws(&b.text)
                                {
                                    continue;
                                }
                            }
                        }
                        let (lr, rr) = match (left, right) {
                            (Some(a), Some(b)) if a.kind != b.kind => {
                                word_diff_ranges(&a.text, &b.text)
                            }
                            _ => (Vec::new(), Vec::new()),
                        };
                        let total = ui.available_width();
                        let (left_w, right_w) = split_widths(total, self.split_ratio);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            match left {
                                Some(line) => self.split_cell(
                                    ui,
                                    file.display_path(),
                                    line,
                                    true,
                                    &lr,
                                    palette,
                                    left_w,
                                ),
                                None => empty_cell(ui, palette, left_w),
                            }
                            match right {
                                Some(line) => self.split_cell(
                                    ui,
                                    file.display_path(),
                                    line,
                                    false,
                                    &rr,
                                    palette,
                                    right_w,
                                ),
                                None => empty_cell(ui, palette, right_w),
                            }
                        });
                    }
                }
            }
        }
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
                if icon_button(ui, palette, icon, label, self.image_mode == mode)
                    .on_hover_text(tip)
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
                ui.label("Loading image bytes…");
            });
        }
        if let Some(error) = error {
            ui.colored_label(palette.error_fg, error);
        }
        if base_tex.is_none() && head_tex.is_none() {
            if !loading {
                ui.colored_label(palette.muted, "Binary image changed");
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
                    ui.add(
                        egui::Slider::new(&mut self.image_slider, 0.0..=1.0)
                            .text("Before <-> After"),
                    )
                    .on_hover_text(
                        "Drag to reveal more of the before (left) or after (right) image",
                    );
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
    /// A selectable, syntax-highlighted code label. `word_ranges` get a
    /// stronger background; search matches and occurrences of the current
    /// text selection are highlighted on top.
    fn code_label(
        &self,
        ui: &mut egui::Ui,
        text: &str,
        lang: Language,
        palette: &Palette,
        word_ranges: &[std::ops::Range<usize>],
        added: bool,
    ) {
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

        // Highlight ranges in priority order (first match wins).
        let mut highlights: Vec<(std::ops::Range<usize>, Color32)> = Vec::new();
        // No search highlighting in All files mode (search disabled there).
        if self.selected.is_some() {
            for range in find_ranges(text, self.search_query.trim()) {
                highlights.push((range, search_bg));
            }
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
        let response = ui.add(
            egui::Label::new(job)
                .selectable(true)
                .wrap_mode(TextWrapMode::Extend),
        );
        let line_text = text.to_owned();
        response.context_menu(|ui| {
            if icon_button(ui, palette, Icon::Copy, "Copy line", false)
                .on_hover_text("Copy this whole line to the clipboard")
                .clicked()
            {
                ui.ctx().copy_text(line_text.clone());
                ui.close();
            }
            if icon_button(ui, palette, Icon::Copy, "Copy selection (Ctrl+C)", false)
                .on_hover_text("Copy the selected text (Ctrl+C); falls back to the whole line")
                .clicked()
            {
                // egui handles Ctrl+C for the active selection; this entry
                // copies the whole line as a fallback.
                ui.ctx().copy_text(line_text.clone());
                ui.close();
            }
        });
    }

    fn diff_line_row(
        &self,
        ui: &mut egui::Ui,
        path: &str,
        line: &DiffLine,
        word_ranges: &[std::ops::Range<usize>],
        palette: &Palette,
        width: f32,
    ) {
        let (bg, gutter_bg, sign) = match line.kind {
            LineKind::Added => (palette.added_bg, palette.added_gutter, "+"),
            LineKind::Removed => (palette.removed_bg, palette.removed_gutter, "-"),
            LineKind::Context => (palette.bg, palette.panel_bg, " "),
        };
        let lang = Language::from_path(path);
        ui.allocate_ui_with_layout(
            Vec2::new(width, 18.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                egui::Frame::new()
                    .fill(gutter_bg)
                    .inner_margin(Margin::symmetric(4, 0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{:>5} {:>5} {}",
                                line.old_no.map(|n| n.to_string()).unwrap_or_default(),
                                line.new_no.map(|n| n.to_string()).unwrap_or_default(),
                                sign
                            ))
                            .font(FontId::monospace(12.0))
                            .color(palette.gutter_fg),
                        );
                    });
                egui::Frame::new()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(6, 0))
                    .show(ui, |ui| {
                        self.code_label(
                            ui,
                            &line.text,
                            lang,
                            palette,
                            word_ranges,
                            line.kind == LineKind::Added,
                        );
                    });
            },
        );
    }

    fn split_cell(
        &self,
        ui: &mut egui::Ui,
        path: &str,
        line: &DiffLine,
        _is_base: bool,
        word_ranges: &[std::ops::Range<usize>],
        palette: &Palette,
        width: f32,
    ) {
        let (bg, gutter_bg, sign) = match line.kind {
            LineKind::Added => (palette.added_bg, palette.added_gutter, "+"),
            LineKind::Removed => (palette.removed_bg, palette.removed_gutter, "-"),
            LineKind::Context => (palette.bg, palette.panel_bg, " "),
        };
        let number = line.old_no.or(line.new_no);
        let lang = Language::from_path(path);
        ui.allocate_ui_with_layout(
            Vec2::new(width, 18.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                // Long lines clip inside their own panel instead of
                // spilling across the divider into the other branch.
                let clip = ui.max_rect();
                ui.set_clip_rect(clip);
                ui.spacing_mut().item_spacing.x = 0.0;
                egui::Frame::new()
                    .fill(gutter_bg)
                    .inner_margin(Margin::symmetric(4, 0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{:>5} {}",
                                number.map(|n| n.to_string()).unwrap_or_default(),
                                sign
                            ))
                            .font(FontId::monospace(12.0))
                            .color(palette.gutter_fg),
                        );
                    });
                egui::Frame::new()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(6, 0))
                    .show(ui, |ui| {
                        self.code_label(
                            ui,
                            &line.text,
                            lang,
                            palette,
                            word_ranges,
                            line.kind == LineKind::Added,
                        );
                    });
            },
        );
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
                    self.set_diff(text, format!("Dropped image: {name}"), DiffOrigin::Patch);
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
                    self.set_diff(text, format!("Dropped: {name}"), DiffOrigin::Patch);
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

    fn persist_layout(&self) {
        save_layout_state(self.split_ratio, self.sidebar_width, self.sidebar_collapsed);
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
    }
}

impl eframe::App for DiffViewerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.last_ctx = Some(ctx.clone());
        self.palette().apply(&ctx);
        self.poll_messages(&ctx);
        self.handle_dropped_files(&ctx);
        self.handle_launch_config(&ctx);

        // Keyboard shortcuts (when not typing in a text field).
        let typing = ctx.memory(|m| m.focused().is_some());
        // Search is disabled in All files mode, so Ctrl+F only focuses
        // the search box in Single file mode.
        if self.selected.is_some()
            && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F))
        {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("diff_search_box")));
        }
        if !typing {
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown) || i.key_pressed(egui::Key::J)) {
                self.step_diff(1);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp) || i.key_pressed(egui::Key::K)) {
                self.step_diff(-1);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::U)) {
                self.view_mode = ViewMode::Unified;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::S)) {
                self.view_mode = ViewMode::Split;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::T)) {
                self.dark = !self.dark;
            }
        }

        let palette = self.palette();
        egui::Panel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(palette.panel_bg)
                    .inner_margin(Margin::symmetric(12, 10)),
            )
            .show(ui, |ui| {
                self.toolbar_ui(ui);
            });
        if self.sidebar_collapsed {
            // Slim strip: diff gets the full width, one button to expand.
            egui::Panel::left("files_collapsed")
                .exact_size(44.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(palette.panel_bg)
                        .inner_margin(Margin::symmetric(6, 10)),
                )
                .show(ui, |ui| {
                    if ui
                        .button("\u{00bb}")
                        .on_hover_text("Expand the file list")
                        .clicked()
                    {
                        self.sidebar_collapsed = false;
                        self.persist_layout();
                    }
                    ui.add_space(8.0);
                    ui.colored_label(palette.muted, "Files");
                });
        } else {
            let panel = egui::Panel::left("files")
                .default_size(self.sidebar_width)
                .size_range(200.0..=520.0)
                .resizable(true)
                .frame(
                    egui::Frame::new()
                        .fill(palette.panel_bg)
                        .inner_margin(Margin::symmetric(12, 10)),
                )
                .show(ui, |ui| {
                    self.sidebar_ui(ui);
                });
            // Dragging the panel edge resizes it; remember the width.
            let width = panel.response.rect.width();
            if (width - self.sidebar_width).abs() > 0.5 {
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
                FontId::proportional(24.0),
                Color32::WHITE,
            );
        }
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        // Capture the settled text selection for occurrence highlighting.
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

/// Sun/moon theme toggle, drawn with painter shapes (no emoji glyphs, which
/// egui's default font may not have). 32x32 hit area to match the 28px-tall
/// toolbar controls, with a hover background like a normal button.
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
    Expand,
    Collapse,
    Split,
    Unified,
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
    EyeOff,
    Branch,
    Key,
    Back,
}

fn draw_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let st = Stroke::new(1.6, color);
    let (l, r, t, b) = (c.x - 6.0, c.x + 6.0, c.y - 6.0, c.y + 6.0);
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
        Icon::Expand => {
            painter.line_segment([Pos2::new(l, c.y + 2.0), Pos2::new(c.x, t + 2.0)], st);
            painter.line_segment([Pos2::new(c.x, t + 2.0), Pos2::new(r, c.y + 2.0)], st);
            painter.line_segment([Pos2::new(l, c.y + 6.0), Pos2::new(c.x, c.y + 2.0)], st);
            painter.line_segment([Pos2::new(c.x, c.y + 2.0), Pos2::new(r, c.y + 6.0)], st);
        }
        Icon::Collapse => {
            painter.line_segment([Pos2::new(l, t + 2.0), Pos2::new(c.x, c.y - 2.0)], st);
            painter.line_segment([Pos2::new(c.x, c.y - 2.0), Pos2::new(r, t + 2.0)], st);
            painter.line_segment([Pos2::new(l, c.y + 2.0), Pos2::new(c.x, b - 2.0)], st);
            painter.line_segment([Pos2::new(c.x, b - 2.0), Pos2::new(r, c.y + 2.0)], st);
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
        Icon::Unified => {
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(l, t), Pos2::new(r, b)),
                2.0,
                st,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [Pos2::new(l + 2.0, c.y - 2.0), Pos2::new(r - 2.0, c.y - 2.0)],
                st,
            );
            painter.line_segment(
                [Pos2::new(l + 2.0, c.y + 2.0), Pos2::new(r - 4.0, c.y + 2.0)],
                st,
            );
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
            for dx in [-5.0f32, 0.0, 5.0] {
                painter.circle_filled(Pos2::new(c.x + dx, c.y), 1.6, color);
            }
        }
        Icon::EyeOff => {
            painter.circle_stroke(c, 5.5, st);
            painter.line_segment([Pos2::new(l, b), Pos2::new(r, t)], st);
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

/// Icon + label button (GitHub style), optionally selected/highlighted.
fn icon_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    selected: bool,
) -> egui::Response {
    icon_button_sized(ui, palette, icon, label, selected, None)
}

fn icon_button_sized(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    selected: bool,
    fixed_width: Option<f32>,
) -> egui::Response {
    let font = FontId::proportional(14.0);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), palette.text)
        .size()
        .x;
    let width = fixed_width.unwrap_or(text_w + 16.0 + 22.0);
    let height = if fixed_width.is_some() { 32.0 } else { 28.0 };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let painter = ui.painter_at(rect);
    let fill = if selected {
        palette.accent
    } else if response.hovered() {
        palette.border
    } else {
        palette.panel_bg
    };
    painter.rect(
        rect,
        6.0,
        fill,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
    let fg = if selected {
        Color32::WHITE
    } else {
        palette.text
    };
    draw_icon(
        &painter,
        Rect::from_center_size(
            Pos2::new(rect.min.x + 15.0, rect.center().y),
            Vec2::splat(16.0),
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

/// Standalone 16px icon (e.g. in front of a dropdown or search field).
fn icon_label(ui: &mut egui::Ui, palette: &Palette, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(20.0, 28.0), Sense::hover());
    draw_icon(&ui.painter_at(rect), rect, icon, palette.muted);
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
        6.0,
        if enabled && response.hovered() {
            palette.border
        } else {
            palette.bg
        },
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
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

/// Header strip above the diff panel(s). Prev file sits at the far
/// LEFT of the strip (before the diff), Next file at the far RIGHT
/// (after the diff). With a loaded side-by-side comparison the swap
/// button sits centered between the two panels (on the divider),
/// with clear margin on both sides. Branch names are not shown in
/// this strip: each panel shows its branch inside its own header
/// (see `panel_branch_headers_ui`). Returns (swap_clicked, nav_delta).
fn panel_header_ui(
    ui: &mut egui::Ui,
    has_branches: bool,
    center_label: Option<&str>,
    palette: &Palette,
    split_ratio: f32,
) -> (bool, isize, bool) {
    const SWAP_W: f32 = 36.0;
    const EDGE: f32 = 10.0;
    let mut swap_clicked = false;
    let mut nav_delta = 0;
    let mut back_clicked = false;
    egui::Frame::new()
        .fill(palette.panel_bg)
        .stroke(Stroke::new(1.0, palette.border))
        // No horizontal frame margin: the header spans the full panel
        // width so the swap button aligns with the divider below.
        .inner_margin(Margin::symmetric(0, 6))
        .show(ui, |ui| {
            let total = ui.available_width();
            let mut left_w = nav_button_width(ui, "Prev file");
            if center_label.is_some() {
                left_w += 8.0 + nav_button_width(ui, "All changes");
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // Prev: far left, before the diff.
                ui.add_space(EDGE);
                if icon_button(ui, palette, Icon::Prev, "Prev file", false)
                    .on_hover_text("Previous diff (hunk), then previous file (k / Up)")
                    .clicked()
                {
                    nav_delta = -1;
                }
                // Single-commit view: Back to the full branch
                // comparison, then which commit this is.
                if let Some(label) = center_label {
                    ui.add_space(8.0);
                    if icon_button(ui, palette, Icon::Back, "All changes", false)
                        .on_hover_text("Back to the full branch comparison")
                        .clicked()
                    {
                        back_clicked = true;
                    }
                    ui.add_space(10.0);
                    ui.label(RichText::new(label).color(palette.muted));
                }
                if has_branches {
                    // Swap centered exactly on the panel divider, with
                    // breathing room on both sides.
                    let divider = total * split_ratio.clamp(0.2, 0.8);
                    let spacer = (divider - SWAP_W / 2.0 - EDGE - left_w).max(18.0);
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
                // Next: far right, after the diff.
                let remaining = ui.available_width();
                ui.allocate_ui_with_layout(
                    Vec2::new(remaining, 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.add_space(EDGE);
                        if icon_button(ui, palette, Icon::Next, "Next file", false)
                            .on_hover_text("Next diff (hunk), then next file (j / Down)")
                            .clicked()
                        {
                            nav_delta = 1;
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
                Vec2::splat(16.0),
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
fn theme_toggle_button(ui: &mut egui::Ui, dark: bool, palette: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(32.0, 32.0), Sense::click());
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 6.0, palette.border);
    }
    let center = rect.center();
    if dark {
        // Sun: filled disc + 8 rays. Tap -> light theme.
        let color = Color32::from_rgb(240, 198, 74);
        painter.circle_filled(center, 6.0, color);
        for i in 0..8 {
            let angle = std::f32::consts::TAU * i as f32 / 8.0;
            let dir = Vec2::new(angle.cos(), angle.sin());
            painter.line_segment(
                [center + dir * 8.5, center + dir * 12.0],
                Stroke::new(2.0, color),
            );
        }
    } else {
        // Moon: crescent from two overlapping discs. Tap -> dark theme.
        let color = Color32::from_rgb(88, 101, 242);
        painter.circle_filled(center, 10.0, color);
        painter.circle_filled(
            center + Vec2::new(4.5, -3.5),
            8.5,
            if response.hovered() {
                palette.border
            } else {
                palette.panel_bg
            },
        );
    }
    response
}

/// Painter-drawn collapse/expand chevron (down = expanded, right = collapsed).
fn chevron_button(ui: &mut egui::Ui, collapsed: bool, palette: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(24.0, 28.0), Sense::click());
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 6.0, palette.border);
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

fn eye_button(ui: &mut egui::Ui, viewed: bool, palette: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), Sense::click());
    let color = if viewed {
        palette.accent
    } else {
        palette.muted
    };
    let painter = ui.painter_at(rect);
    let center = rect.center();
    // Eye outline: two arcs approximated with line segments + pupil.
    let w = 10.0;
    let h = 6.0;
    let mut top = Vec::new();
    let mut bottom = Vec::new();
    for i in 0..=12 {
        let t = i as f32 / 12.0;
        let x = center.x - w + 2.0 * w * t;
        let bulge = (std::f32::consts::PI * t).sin() * h;
        top.push(Pos2::new(x, center.y - bulge));
        bottom.push(Pos2::new(x, center.y + bulge));
    }
    for pair in top.windows(2).chain(bottom.windows(2)) {
        painter.line_segment([pair[0], pair[1]], Stroke::new(1.4, color));
    }
    if viewed {
        painter.circle_filled(center, 3.0, color);
    } else {
        painter.circle_stroke(center, 3.0, Stroke::new(1.4, color));
    }
    response
}

fn empty_cell(ui: &mut egui::Ui, palette: &Palette, width: f32) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 18.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            egui::Frame::new()
                .fill(palette.panel_bg)
                .inner_margin(Margin::symmetric(6, 0))
                .show(ui, |ui| {
                    ui.label(RichText::new(" ").font(FontId::monospace(13.0)));
                });
        },
    );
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

fn normalize_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Line indices to hide when ignoring whitespace (unified view): removed/
/// added pairs that differ only in whitespace.
fn whitespace_hidden_lines(
    hunk: &crate::diff::Hunk,
    ignore: bool,
) -> std::collections::HashSet<usize> {
    let mut hidden = std::collections::HashSet::new();
    if !ignore {
        return hidden;
    }
    // Pair by position within removed/added runs, like the split view.
    let mut i = 0;
    while i < hunk.lines.len() {
        if hunk.lines[i].kind == LineKind::Context {
            i += 1;
            continue;
        }
        let start = i;
        while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Removed {
            i += 1;
        }
        let removed: Vec<usize> = (start..i).collect();
        let add_start = i;
        while i < hunk.lines.len() && hunk.lines[i].kind == LineKind::Added {
            i += 1;
        }
        let added: Vec<usize> = (add_start..i).collect();
        for (r, a) in removed.iter().zip(added.iter()) {
            if normalize_ws(&hunk.lines[*r].text) == normalize_ws(&hunk.lines[*a].text) {
                hidden.insert(*r);
                hidden.insert(*a);
            }
        }
    }
    hidden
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

pub fn azure_base_url(org: &str, project: &str, repo: &str) -> String {
    format!(
        "https://dev.azure.com/{}/{}/_apis/git/repositories/{}",
        percent_encode(org),
        percent_encode(project),
        percent_encode(repo)
    )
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

fn provider_http_error(provider: &str, resp: &ehttp::Response) -> String {
    let hint = match resp.status {
        401 => " — authentication failed: check your token/PAT.",
        403 => " — forbidden: token may lack permission, or rate limit hit.",
        404 => " — not found: check the repo/project and branch names (private repos also return 404 without a valid token).",
        _ => "",
    };
    let body: String = resp.text().unwrap_or("").chars().take(300).collect();
    format!(
        "{provider} returned {} {}{hint}\n{body}",
        resp.status, resp.status_text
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

pub fn parse_azure_changes(bytes: &[u8]) -> Result<Vec<AzureChange>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid Azure DevOps JSON: {e}"))?;
    let changes = value
        .get("changes")
        .and_then(|c| c.as_array())
        .ok_or("Azure DevOps diff response has no changes array")?;
    Ok(changes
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
            let change_type = c
                .get("changeType")
                .and_then(|t| t.as_str())
                .unwrap_or("edit")
                .to_ascii_lowercase();
            Some(AzureChange { path, change_type })
        })
        .collect())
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

/// Generate a git-style unified diff for one file (Azure DevOps path).
pub fn make_unified_diff(
    path: &str,
    base: &str,
    head: &str,
    context: usize,
    added: bool,
    deleted: bool,
) -> String {
    let diff = similar::TextDiff::from_lines(base, head);
    let body = diff
        .unified_diff()
        .context_radius(context)
        .header(
            &if added {
                "/dev/null".to_owned()
            } else {
                format!("a/{path}")
            },
            &if deleted {
                "/dev/null".to_owned()
            } else {
                format!("b/{path}")
            },
        )
        .to_string();
    let mut out = format!("diff --git a/{path} b/{path}\n");
    if added {
        out.push_str("new file mode 100644\n");
    }
    if deleted {
        out.push_str("deleted file mode 100644\n");
    }
    out.push_str(&body);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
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

// --- Layout persistence (split ratio / sidebar; never tokens) ---

/// Returns (split_ratio, sidebar_width, sidebar_collapsed).
fn load_layout_state() -> (f32, f32, bool) {
    let parse = |value: &serde_json::Value| -> Option<(f32, f32, bool)> {
        Some((
            value.get("split_ratio")?.as_f64()? as f32,
            value.get("sidebar_width")?.as_f64()? as f32,
            value.get("sidebar_collapsed")?.as_bool()?,
        ))
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let file = std::path::Path::new(&home)
                .join(".diffosaur")
                .join("layout.json");
            if let Ok(bytes) = std::fs::read(file) {
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(layout) = parse(&value) {
                        return layout;
                    }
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
                        if let Some(layout) = parse(&value) {
                            return layout;
                        }
                    }
                }
            }
        }
    }
    (0.5, 300.0, false)
}

fn save_layout_state(split_ratio: f32, sidebar_width: f32, sidebar_collapsed: bool) {
    let value = serde_json::json!({
        "split_ratio": split_ratio.clamp(0.2, 0.8),
        "sidebar_width": sidebar_width.clamp(200.0, 520.0),
        "sidebar_collapsed": sidebar_collapsed,
    });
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
    fn azure_fixtures() {
        let changes = parse_azure_changes(
            br#"{"changes":[{"item":{"path":"/src/a.rs","isFolder":false},"changeType":"edit"},
                            {"item":{"path":"/src","isFolder":true},"changeType":"edit"}]}"#,
        )
        .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "/src/a.rs");
        let commits = parse_azure_commits(
            br#"{"value":[{"commitId":"1234567890","parents":["0987654321"],"author":{"name":"Farzad","date":"2026-12-12T10:00:00Z"},"comment":"Subject\n\nBody"}]}"#,
        )
        .unwrap();
        assert_eq!(commits[0].short_hash, "1234567");
        assert_eq!(commits[0].hash, "1234567890");
        assert_eq!(commits[0].parents, vec!["0987654321".to_owned()]);
        assert_eq!(commits[0].subject, "Subject");
        let diff = make_unified_diff("src/a.rs", "old\n", "new\n", 3, false, false);
        let parsed = parse_unified_diff(&diff);
        assert_eq!(parsed.files[0].additions(), 1);
        assert_eq!(parsed.files[0].deletions(), 1);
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
}
