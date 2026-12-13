//! Command-line interface, so AI coding tools (Claude Code, Codex,
//! Antigravity, Orca, …) and scripts can trigger comparisons:
//!
//! ```text
//! diffosaur compare --repo <path> --base main --head feature
//! diffosaur compare --provider github --repo owner/repo --base main --head feature
//! diffosaur compare --provider gitlab --instance https://gitlab.com --repo group/project --base main --head feature
//! diffosaur compare --provider azure --org ORG --project P --repo R --base main --head feature
//! diffosaur --patch change.patch [--theme dark|light] [--view unified|split]
//! diffosaur compare … [--context 3|10|25] [--ignore-whitespace]
//! diffosaur compare … --summary   # headless JSON to stdout, no GUI
//! diffosaur mcp                   # MCP server over stdio
//! ```
//!
//! The same parameters are accepted as web deep-link query parameters:
//! `?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split`

#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;

#[cfg(not(target_arch = "wasm32"))]
use crate::app::{
    azure_commits_url, azure_diffs_url, azure_item_url, azure_source_file, base64_encode,
    github_content_url, gitlab_content_url, gitlab_merge_base_url, http_error_message,
    parse_azure_changes, parse_azure_commits, parse_git_log, parse_github_commits,
    parse_github_merge_base, parse_gitlab_compare, parse_gitlab_merge_base, percent_encode,
    run_git,
};
use crate::diff::{parse_unified_diff, CommitInfo, ParsedDiff};
#[cfg(not(target_arch = "wasm32"))]
use crate::regen::transform_parsed;
use crate::regen::DiffSettings;
#[cfg(not(target_arch = "wasm32"))]
use crate::regen::{derive_display, FileContents, SourceFile};
use crate::theme::ThemePref;

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub provider: String,
    pub repo: Option<String>,
    pub base: Option<String>,
    pub head: Option<String>,
    pub instance: Option<String>,
    pub org: Option<String>,
    pub project: Option<String>,
    pub patch_text: Option<String>,
    pub label: String,
    /// Appearance/diff preferences are `Option`: `None` means "not
    /// specified on the command line / deep link", so the GUI keeps
    /// the user's persisted Settings instead of resetting them.
    pub theme: Option<ThemePref>,
    /// `Some(true)` = side-by-side, `Some(false)` = unified.
    pub split_view: Option<bool>,
    /// Hide whitespace-only changes (git `-w`), every provider.
    pub ignore_whitespace: Option<bool>,
    /// Context lines around each change: 3, 10 or 25.
    pub context_lines: Option<u32>,
    pub summary: bool,
    pub mcp: bool,
    pub help: bool,
}

impl LaunchConfig {
    pub fn settings(&self) -> DiffSettings {
        DiffSettings {
            context_lines: self.context_lines.unwrap_or(3) as usize,
            ignore_whitespace: self.ignore_whitespace.unwrap_or(false),
        }
    }
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            provider: "local".to_owned(),
            repo: None,
            base: None,
            head: None,
            instance: None,
            org: None,
            project: None,
            patch_text: None,
            label: "Patch".to_owned(),
            theme: None,
            split_view: None,
            ignore_whitespace: None,
            context_lines: None,
            summary: false,
            mcp: false,
            help: false,
        }
    }
}

pub const HELP: &str = "\
diffosaur — GPU-rendered git diff viewer (desktop + browser)

USAGE:
  diffosaur [compare] [options]
  diffosaur --patch <file> [options]
  diffosaur mcp
  diffosaur --help

OPTIONS:
  --provider <local|github|gitlab|azure>   Default: local
  --repo <path|owner/repo|group/project>   Local path, or provider repo/project
  --base <ref>                             Base branch/ref
  --head <ref>                             Head branch/ref
  --instance <url>                         GitLab instance (default https://gitlab.com)
  --org <organization>                     Azure DevOps organization
  --project <project>                      Azure DevOps project
  --patch <file>                           Open a .patch/.diff file
  --theme <dark|light|system>              Default: saved Settings (dark if none)
  --view <unified|split>                   Default: unified
  --context <3|10|25>                      Context lines around each change (default: 3)
  --ignore-whitespace, -w                  Hide whitespace-only changes, like git diff -w
  --summary                                Headless: print JSON summary and exit (no GUI)
  --help                                   This help

EXAMPLES:
  diffosaur compare --repo ~/code/app --base main --head feature/login
  diffosaur compare --provider github --repo emilk/egui --base master --head my-branch
  diffosaur compare --repo . --base main --head HEAD --summary
  diffosaur mcp

Tokens for private repos are entered in the GUI (session only) and are
never accepted on the command line, to keep them out of shell history
and process lists. For headless --summary against private
GitHub/GitLab/Azure DevOps repos, set DIFFOSAUR_TOKEN in the environment.

Context and whitespace apply uniformly to local, GitHub, GitLab and
Azure DevOps comparisons (GUI, --summary and MCP): remote providers
fetch base/head file contents once and regenerate the diff locally.
For a dropped/--patch diff, context is limited to what the patch
carries.

Web deep links accept the same parameters as query string, e.g.
  ?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split&context=10&ignore_whitespace=1
";

pub fn parse_args(args: &[String]) -> Result<LaunchConfig, String> {
    // Expand --key=value into --key value first, so both forms share
    // one code path (and one set of defaults).
    let expanded: Vec<String> = args
        .iter()
        .flat_map(
            |arg| match arg.strip_prefix("--").and_then(|a| a.split_once('=')) {
                Some((key, value)) => vec![format!("--{key}"), value.to_owned()],
                None => vec![arg.clone()],
            },
        )
        .collect();
    let args = &expanded;
    let mut config = LaunchConfig::default();
    let mut i = 0;
    let mut patch_file: Option<String> = None;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("Missing value for {arg}"))
        };
        match arg {
            "compare" => {}
            "mcp" => config.mcp = true,
            "--help" | "-h" | "help" => config.help = true,
            "--summary" => config.summary = true,
            "--ignore-whitespace" | "-w" => config.ignore_whitespace = Some(true),
            "--context" => {
                config.context_lines = match value(&mut i)?.parse::<u32>() {
                    Ok(n @ (3 | 10 | 25)) => Some(n),
                    _ => return Err("Context lines must be 3, 10 or 25".to_owned()),
                }
            }
            "--provider" => config.provider = value(&mut i)?.to_ascii_lowercase(),
            "--repo" => config.repo = Some(value(&mut i)?),
            "--base" => config.base = Some(value(&mut i)?),
            "--head" => config.head = Some(value(&mut i)?),
            "--instance" => config.instance = Some(value(&mut i)?),
            "--org" => config.org = Some(value(&mut i)?),
            "--project" => config.project = Some(value(&mut i)?),
            "--patch" => patch_file = Some(value(&mut i)?),
            "--theme" => {
                let theme = value(&mut i)?;
                config.theme = Some(
                    ThemePref::parse(&theme)
                        .ok_or_else(|| format!("Unknown theme: {theme} (dark|light|system)"))?,
                );
            }
            "--view" => {
                config.split_view = match value(&mut i)?.as_str() {
                    "unified" => Some(false),
                    "split" | "side-by-side" => Some(true),
                    other => return Err(format!("Unknown view: {other} (unified|split)")),
                }
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown option: {other}\n\n{HELP}"));
            }
            other => return Err(format!("Unexpected argument: {other}\n\n{HELP}")),
        }
        i += 1;
    }
    if let Some(path) = patch_file {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("Could not read patch file {path}: {e}"))?;
            config.label = format!("Patch: {path}");
            config.patch_text = Some(text);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            return Err("--patch is not available in the browser build".into());
        }
    }
    Ok(config)
}

/// Parse a web deep-link query string (`?provider=github&repo=…`).
pub fn parse_query(query: &str) -> LaunchConfig {
    let mut config = LaunchConfig::default();
    let mut any = false;
    for pair in query.trim_start_matches('?').split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = percent_decode(value);
        any = true;
        match key {
            "provider" => config.provider = value.to_ascii_lowercase(),
            "repo" => config.repo = Some(value),
            "base" => config.base = Some(value),
            "head" => config.head = Some(value),
            "instance" => config.instance = Some(value),
            "org" => config.org = Some(value),
            "project" => config.project = Some(value),
            "theme" => config.theme = ThemePref::parse(&value),
            "view" => {
                config.split_view = match value.as_str() {
                    "split" | "side-by-side" => Some(true),
                    "unified" => Some(false),
                    _ => None,
                }
            }
            "context" => {
                if let Ok(n @ (3 | 10 | 25)) = value.parse::<u32>() {
                    config.context_lines = Some(n);
                }
            }
            "ignore_whitespace" | "hide_whitespace" | "whitespace" => {
                config.ignore_whitespace = Some(matches!(value.as_str(), "1" | "true" | "yes"))
            }
            _ => {}
        }
    }
    if !any {
        // No parameters: signal "nothing to launch" via empty provider.
        config.provider = String::new();
    }
    config
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&input[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// JSON summary of a comparison, for `--summary` and the MCP tools.
pub fn summary_json(
    provider: &str,
    repo: &str,
    base: &str,
    head: &str,
    diff_text: &str,
    commits: &[CommitInfo],
) -> serde_json::Value {
    summary_json_parsed(
        provider,
        repo,
        base,
        head,
        &parse_unified_diff(diff_text),
        commits,
        DiffSettings::default(),
    )
}

/// JSON summary of an already-derived diff (context/whitespace
/// applied); counts describe exactly the files listed, so
/// whitespace-only files omitted by ignore-whitespace are absent
/// here too, like `git diff -w --stat`.
pub fn summary_json_parsed(
    provider: &str,
    repo: &str,
    base: &str,
    head: &str,
    parsed: &ParsedDiff,
    commits: &[CommitInfo],
    settings: DiffSettings,
) -> serde_json::Value {
    serde_json::json!({
        "provider": provider,
        "repo": repo,
        "base": base,
        "head": head,
        "context_lines": settings.context_lines,
        "ignore_whitespace": settings.ignore_whitespace,
        "files_changed": parsed.files.len(),
        "additions": parsed.total_additions(),
        "deletions": parsed.total_deletions(),
        "files": parsed.files.iter().map(|f| serde_json::json!({
            "path": f.display_path(),
            "status": format!("{:?}", f.status).to_ascii_lowercase(),
            "additions": f.additions(),
            "deletions": f.deletions(),
            "binary": f.binary,
        })).collect::<Vec<_>>(),
        "commits": commits.iter().map(|c| serde_json::json!({
            "hash": c.short_hash,
            "author": c.author,
            "date": c.date,
            "subject": c.subject,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn env_token() -> Option<String> {
    std::env::var("DIFFOSAUR_TOKEN")
        .or_else(|_| std::env::var("GPU_DIFF_VIEWER_TOKEN"))
        .ok()
        .filter(|t| !t.trim().is_empty())
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_blocking(
    provider: &str,
    url: &str,
    headers: &[(&str, String)],
) -> Result<Vec<u8>, String> {
    let mut request = ehttp::Request::get(url);
    request.headers.insert("User-Agent", "diffosaur");
    for (key, value) in headers {
        request.headers.insert(*key, value.clone());
    }
    let resp =
        ehttp::fetch_blocking(&request).map_err(|e| format!("{provider} request failed: {e}"))?;
    if resp.ok {
        Ok(resp.bytes)
    } else {
        Err(http_error_message(
            provider,
            resp.status,
            &resp.status_text,
            resp.text().unwrap_or(""),
        ))
    }
}

/// Fetch base/head contents for a remote provider diff and derive
/// the display through the shared regeneration engine, exactly as
/// the GUI does. `fetch(path, git_ref, is_base)` returns raw
/// contents; per-file failures fall back to the provider hunks and
/// are counted. Sequential blocking fetches: headless path.
#[cfg(not(target_arch = "wasm32"))]
fn derive_remote(
    parsed: &ParsedDiff,
    base_ref: &str,
    head_ref: &str,
    settings: DiffSettings,
    mut fetch: impl FnMut(&str, &str, bool) -> Result<Vec<u8>, String>,
) -> (ParsedDiff, usize) {
    let source: Vec<SourceFile> = parsed.files.iter().map(SourceFile::from_file).collect();
    let mut contents: HashMap<usize, FileContents> = HashMap::new();
    let mut failed = 0;
    for (index, file) in source.iter().enumerate() {
        let (need_base, need_head) = file.needed_sides(true);
        let mut entry = FileContents::default();
        if need_base {
            entry.base = Some(match &file.old_path {
                Some(path) => fetch(path, base_ref, true),
                None => Err("No base path for this file.".to_owned()),
            });
            if matches!(entry.base, Some(Err(_))) {
                failed += 1;
            }
        }
        if need_head {
            entry.head = Some(match &file.new_path {
                Some(path) => fetch(path, head_ref, false),
                None => Err("No head path for this file.".to_owned()),
            });
            if matches!(entry.head, Some(Err(_))) {
                failed += 1;
            }
        }
        contents.insert(index, entry);
    }
    let (derived, _mapping) = derive_display(&source, Some(parsed), &contents, true, settings);
    (derived, failed)
}

#[cfg(not(target_arch = "wasm32"))]
fn note_contents_failed(summary: &mut serde_json::Value, failed: usize) {
    if failed > 0 {
        summary["contents_failed"] = serde_json::json!(failed);
        summary["note"] = serde_json::json!(format!(
            "Could not fetch contents for {failed} file side(s); those files keep the provider diff."
        ));
    }
}

/// Headless summary for the CLI / MCP `compare_branches` tool.
/// Native only (blocking HTTP / local git). Context/whitespace
/// settings apply uniformly: local passes `-U`/`-w` to git, remote
/// providers fetch contents and regenerate (only when the settings
/// need them; the default summary is one compare request).
#[cfg(not(target_arch = "wasm32"))]
pub fn compute_summary(config: &LaunchConfig) -> Result<serde_json::Value, String> {
    let settings = config.settings();
    if let Some(patch) = &config.patch_text {
        let parsed = parse_unified_diff(patch);
        let derived = if settings == DiffSettings::default() {
            parsed
        } else {
            transform_parsed(&parsed, settings)
        };
        return Ok(summary_json_parsed(
            "patch",
            "",
            "",
            "",
            &derived,
            &[],
            settings,
        ));
    }
    let repo = config.repo.clone().unwrap_or_else(|| ".".into());
    let base = config.base.clone().unwrap_or_else(|| "main".into());
    let head = config.head.clone().unwrap_or_else(|| "HEAD".into());
    match config.provider.as_str() {
        "local" => {
            let context_arg = format!("-U{}", settings.context_lines);
            let range = format!("{base}...{head}");
            let mut args = vec!["diff", "--no-color", &context_arg];
            if settings.ignore_whitespace {
                args.push("-w");
            }
            args.push(&range);
            let diff = run_git(&repo, &args)?;
            let log = run_git(
                &repo,
                &[
                    "log",
                    "--date=short",
                    "--format=%H%x1f%P%x1f%h%x1f%an%x1f%ad%x1f%s",
                    &format!("{base}..{head}"),
                ],
            )
            .unwrap_or_default();
            Ok(summary_json_parsed(
                "local",
                &repo,
                &base,
                &head,
                &parse_unified_diff(&diff),
                &parse_git_log(&log),
                settings,
            ))
        }
        "github" => {
            let url = format!(
                "https://api.github.com/repos/{}/compare/{}...{}",
                repo,
                percent_encode(&base),
                percent_encode(&head)
            );
            let mut headers = vec![("Accept", "application/vnd.github.diff".to_owned())];
            if let Some(token) = env_token() {
                headers.push(("Authorization", format!("Bearer {token}")));
            }
            let diff = String::from_utf8(fetch_blocking("GitHub", &url, &headers)?)
                .map_err(|_| "GitHub returned a non-UTF-8 diff".to_owned())?;
            headers[0].1 = "application/vnd.github+json".to_owned();
            let json = fetch_blocking("GitHub", &url, &headers).ok();
            let commits = json
                .as_deref()
                .and_then(|bytes| parse_github_commits(bytes).ok())
                .unwrap_or_default();
            let parsed = parse_unified_diff(&diff);
            if !settings.needs_contents() {
                return Ok(summary_json_parsed(
                    "github", &repo, &base, &head, &parsed, &commits, settings,
                ));
            }
            // Base side at the merge-base, so regeneration matches
            // the three-dot compare diff.
            let merge_base = json
                .as_deref()
                .and_then(|bytes| parse_github_merge_base(bytes).ok());
            let Some(merge_base) = merge_base else {
                let mut summary = summary_json_parsed(
                    "github",
                    &repo,
                    &base,
                    &head,
                    &transform_parsed(&parsed, settings),
                    &commits,
                    settings,
                );
                summary["note"] = serde_json::json!(
                    "Could not resolve the merge base; context expansion is unavailable, whitespace was filtered from the provider diff."
                );
                return Ok(summary);
            };
            let mut content_headers = headers.clone();
            content_headers[0].1 = "application/vnd.github.raw+json".to_owned();
            let (derived, failed) =
                derive_remote(&parsed, &merge_base, &head, settings, |path, git_ref, _| {
                    fetch_blocking(
                        "GitHub",
                        &github_content_url(&repo, path, git_ref),
                        &content_headers,
                    )
                });
            let mut summary =
                summary_json_parsed("github", &repo, &base, &head, &derived, &commits, settings);
            note_contents_failed(&mut summary, failed);
            Ok(summary)
        }
        "gitlab" => {
            let instance = config
                .instance
                .clone()
                .unwrap_or_else(|| "https://gitlab.com".into());
            let instance = instance.trim_end_matches('/').to_owned();
            let url = format!(
                "{}/api/v4/projects/{}/repository/compare?from={}&to={}",
                instance,
                percent_encode(&repo),
                percent_encode(&base),
                percent_encode(&head)
            );
            let mut headers = vec![("Accept", "application/json".to_owned())];
            if let Some(token) = env_token() {
                headers.push(("PRIVATE-TOKEN", token));
            }
            let bytes = fetch_blocking("GitLab", &url, &headers)?;
            let (diff, commits) = parse_gitlab_compare(&bytes)?;
            let parsed = parse_unified_diff(&diff);
            if !settings.needs_contents() {
                return Ok(summary_json_parsed(
                    "gitlab", &repo, &base, &head, &parsed, &commits, settings,
                ));
            }
            let merge_base = fetch_blocking(
                "GitLab",
                &gitlab_merge_base_url(&instance, &repo, &base, &head),
                &headers,
            )
            .and_then(|bytes| parse_gitlab_merge_base(&bytes))
            .ok();
            let Some(merge_base) = merge_base else {
                let mut summary = summary_json_parsed(
                    "gitlab",
                    &repo,
                    &base,
                    &head,
                    &transform_parsed(&parsed, settings),
                    &commits,
                    settings,
                );
                summary["note"] = serde_json::json!(
                    "Could not resolve the merge base; context expansion is unavailable, whitespace was filtered from the provider diff."
                );
                return Ok(summary);
            };
            let (derived, failed) =
                derive_remote(&parsed, &merge_base, &head, settings, |path, git_ref, _| {
                    fetch_blocking(
                        "GitLab",
                        &gitlab_content_url(&instance, &repo, path, git_ref),
                        &headers,
                    )
                });
            let mut summary =
                summary_json_parsed("gitlab", &repo, &base, &head, &derived, &commits, settings);
            note_contents_failed(&mut summary, failed);
            Ok(summary)
        }
        "azure" => {
            let org = config.org.clone().ok_or("--org is required for Azure")?;
            let project = config
                .project
                .clone()
                .ok_or("--project is required for Azure")?;
            let base_url = crate::app::azure_base_url(&org, &project, &repo);
            let mut headers = vec![("Accept", "application/json".to_owned())];
            if let Some(token) = env_token() {
                headers.push((
                    "Authorization",
                    format!("Basic {}", base64_encode(format!(":{token}").as_bytes())),
                ));
            }
            let changes_url = azure_diffs_url(&base_url, &base, "branch", &head, "branch");
            let parsed =
                parse_azure_changes(&fetch_blocking("Azure DevOps", &changes_url, &headers)?)?;
            let commits_url = azure_commits_url(&base_url, &base, &head);
            let commits = fetch_blocking("Azure DevOps", &commits_url, &headers)
                .and_then(|bytes| parse_azure_commits(&bytes))
                .unwrap_or_default();
            // Azure returns no diff text, so fetch each changed
            // file's contents (base side at the merge-base, like the
            // GUI) and derive the diff locally for +/- counts.
            let (base_version, base_version_type) = match &parsed.common_commit {
                Some(common) => (common.as_str(), "commit"),
                None => (base.as_str(), "branch"),
            };
            let mut content_headers = headers.clone();
            content_headers[0].1 = "application/octet-stream".to_owned();
            let mut source: Vec<SourceFile> = Vec::with_capacity(parsed.changes.len());
            let mut contents: HashMap<usize, FileContents> = HashMap::new();
            let mut failed = 0;
            for (index, change) in parsed.changes.iter().enumerate() {
                let fetch_side = |path: &str, version: &str, version_type: &str| {
                    fetch_blocking(
                        "Azure DevOps",
                        &azure_item_url(&base_url, path, version, version_type),
                        &content_headers,
                    )
                };
                let base_result = if change.is_add() {
                    None
                } else {
                    Some(fetch_side(
                        change.old_path(),
                        base_version,
                        base_version_type,
                    ))
                };
                let head_result = if change.is_delete() {
                    None
                } else {
                    Some(fetch_side(change.new_path(), &head, "branch"))
                };
                let fetch_failed =
                    matches!(base_result, Some(Err(_))) || matches!(head_result, Some(Err(_)));
                failed += usize::from(matches!(base_result, Some(Err(_))))
                    + usize::from(matches!(head_result, Some(Err(_))));
                source.push(azure_source_file(
                    change,
                    base_result
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .map(Vec::as_slice),
                    head_result
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .map(Vec::as_slice),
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
            let (derived, _mapping) = derive_display(&source, None, &contents, true, settings);
            let mut summary =
                summary_json_parsed("azure", &repo, &base, &head, &derived, &commits, settings);
            note_contents_failed(&mut summary, failed);
            if parsed.truncated {
                summary["truncated"] = serde_json::json!(true);
                summary["note"] = serde_json::json!(
                    "Azure DevOps returned only part of the change list; counts cover the returned files only."
                );
            }
            Ok(summary)
        }
        other => Err(format!("Unknown provider: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compare_args() {
        let args: Vec<String> = [
            "compare",
            "--provider",
            "github",
            "--repo",
            "owner/repo",
            "--base=main",
            "--head",
            "feature",
            "--theme",
            "light",
            "--view",
            "split",
            "--context=10",
            "--ignore-whitespace",
            "--summary",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let config = parse_args(&args).unwrap();
        assert_eq!(config.provider, "github");
        assert_eq!(config.repo.as_deref(), Some("owner/repo"));
        assert_eq!(config.base.as_deref(), Some("main"));
        assert_eq!(config.theme, Some(ThemePref::Light));
        assert_eq!(config.split_view, Some(true));
        assert!(config.summary);
        assert_eq!(config.context_lines, Some(10));
        assert_eq!(config.ignore_whitespace, Some(true));
        // -w alias and context validation.
        let args: Vec<String> = ["compare", "-w", "--context", "25"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let config = parse_args(&args).unwrap();
        assert_eq!(config.ignore_whitespace, Some(true));
        assert_eq!(config.context_lines, Some(25));
        // Unspecified preferences stay None, so persisted Settings win.
        assert_eq!(config.theme, None);
        assert_eq!(config.split_view, None);
        let args: Vec<String> = ["compare", "--context", "7"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn azure_summary_has_counts_from_generated_diff() {
        // The Azure --summary path derives the diff from fetched
        // contents through the shared engine; the summary then
        // reports real +/-, and ignore-whitespace omits
        // whitespace-only files like every other provider.
        use crate::app::parse_azure_changes;
        let parsed = parse_azure_changes(
            br#"{"allChangesIncluded":true,"changes":[
                 {"item":{"path":"/src/a.rs"},"changeType":"edit"},
                 {"item":{"path":"/src/ws.rs"},"changeType":"edit"},
                 {"item":{"path":"/logo.png"},"changeType":"edit"}]}"#,
        )
        .unwrap();
        let raw: [(Option<&[u8]>, Option<&[u8]>); 3] = [
            (Some(b"old\nkeep\n"), Some(b"new\nkeep\nextra\n")),
            (Some(b"  same\n"), Some(b"same\n")),
            (Some(b"\x89PNG"), Some(b"\x89PNG2")),
        ];
        let source: Vec<SourceFile> = parsed
            .changes
            .iter()
            .zip(&raw)
            .map(|(change, (base, head))| azure_source_file(change, *base, *head, false))
            .collect();
        let contents: HashMap<usize, FileContents> = raw
            .iter()
            .enumerate()
            .map(|(i, (base, head))| {
                (
                    i,
                    FileContents {
                        base: base.map(|b| Ok(b.to_vec())),
                        head: head.map(|b| Ok(b.to_vec())),
                    },
                )
            })
            .collect();
        let (derived, _) = derive_display(&source, None, &contents, true, DiffSettings::default());
        let summary = summary_json_parsed(
            "azure",
            "repo",
            "main",
            "feature",
            &derived,
            &[],
            DiffSettings::default(),
        );
        assert_eq!(summary["files_changed"], 3);
        assert_eq!(summary["additions"], 3);
        assert_eq!(summary["deletions"], 2);
        assert_eq!(summary["files"][0]["status"], "modified");
        assert_eq!(summary["files"][2]["binary"], true);
        assert_eq!(summary["context_lines"], 3);
        assert_eq!(summary["ignore_whitespace"], false);

        let ws = DiffSettings {
            context_lines: 10,
            ignore_whitespace: true,
        };
        let (derived, _) = derive_display(&source, None, &contents, true, ws);
        let summary = summary_json_parsed("azure", "repo", "main", "feature", &derived, &[], ws);
        // ws.rs disappears; counts are recomputed without it.
        assert_eq!(summary["files_changed"], 2);
        assert_eq!(summary["additions"], 2);
        assert_eq!(summary["deletions"], 1);
        assert_eq!(summary["ignore_whitespace"], true);
    }

    #[test]
    fn patch_summary_applies_whitespace_and_context() {
        let patch = "diff --git a/ws.txt b/ws.txt\n--- a/ws.txt\n+++ b/ws.txt\n\
                     @@ -1,3 +1,3 @@\n keep\n-  indented\n+indented\n tail\n\
                     diff --git a/real.txt b/real.txt\n--- a/real.txt\n+++ b/real.txt\n\
                     @@ -1,3 +1,3 @@\n keep\n-old\n+new\n tail\n";
        let mut config = LaunchConfig {
            patch_text: Some(patch.to_owned()),
            ignore_whitespace: Some(true),
            context_lines: Some(25),
            ..LaunchConfig::default()
        };
        let summary = compute_summary(&config).unwrap();
        assert_eq!(summary["files_changed"], 1);
        assert_eq!(summary["additions"], 1);
        assert_eq!(summary["deletions"], 1);
        config.ignore_whitespace = Some(false);
        let summary = compute_summary(&config).unwrap();
        assert_eq!(summary["files_changed"], 2);
        assert_eq!(summary["additions"], 2);
    }

    #[test]
    fn parses_deep_link_query() {
        let config = parse_query(
            "?provider=github&repo=owner%2Frepo&base=main&head=feature%2Fx&theme=light&view=split&context=25&ignore_whitespace=1",
        );
        assert_eq!(config.provider, "github");
        assert_eq!(config.repo.as_deref(), Some("owner/repo"));
        assert_eq!(config.head.as_deref(), Some("feature/x"));
        assert_eq!(config.theme, Some(ThemePref::Light));
        assert_eq!(config.split_view, Some(true));
        assert_eq!(config.context_lines, Some(25));
        assert_eq!(config.ignore_whitespace, Some(true));
        assert!(parse_query("").provider.is_empty());
    }
}
