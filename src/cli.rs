//! Command-line interface, so AI coding tools (Claude Code, Codex,
//! Antigravity, Orca, …) and scripts can trigger comparisons:
//!
//! ```text
//! diffosaur compare --repo <path> --base main --head feature
//! diffosaur compare --provider github --repo owner/repo --base main --head feature
//! diffosaur compare --provider gitlab --instance https://gitlab.com --repo group/project --base main --head feature
//! diffosaur compare --provider azure --org ORG --project P --repo R --base main --head feature
//! diffosaur --patch change.patch [--theme dark|light] [--view unified|split]
//! diffosaur compare … --summary   # headless JSON to stdout, no GUI
//! diffosaur mcp                   # MCP server over stdio
//! ```
//!
//! The same parameters are accepted as web deep-link query parameters:
//! `?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split`

#[cfg(not(target_arch = "wasm32"))]
use crate::app::{
    base64_encode, parse_azure_changes, parse_azure_commits, parse_git_log, parse_github_commits,
    parse_gitlab_compare, percent_encode, run_git,
};
use crate::diff::{parse_unified_diff, CommitInfo};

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
    pub dark: bool,
    pub split_view: bool,
    pub summary: bool,
    pub mcp: bool,
    pub help: bool,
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
            dark: true,
            split_view: false,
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
  --theme <dark|light>                     Default: dark
  --view <unified|split>                   Default: unified
  --summary                                Headless: print JSON summary and exit (no GUI)
  --help                                   This help

EXAMPLES:
  diffosaur compare --repo ~/code/app --base main --head feature/login
  diffosaur compare --provider github --repo emilk/egui --base master --head my-branch
  diffosaur compare --repo . --base main --head HEAD --summary
  diffosaur mcp

Tokens for private repos are entered in the GUI (session only) and are
never accepted on the command line, to keep them out of shell history
and process lists. For headless --summary against private GitHub/GitLab
repos, set DIFFOSAUR_TOKEN in the environment.

Web deep links accept the same parameters as query string, e.g.
  ?provider=github&repo=owner/repo&base=main&head=feature&theme=dark&view=split
";

pub fn parse_args(args: &[String]) -> Result<LaunchConfig, String> {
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
            "--provider" => config.provider = value(&mut i)?.to_ascii_lowercase(),
            "--repo" => config.repo = Some(value(&mut i)?),
            "--base" => config.base = Some(value(&mut i)?),
            "--head" => config.head = Some(value(&mut i)?),
            "--instance" => config.instance = Some(value(&mut i)?),
            "--org" => config.org = Some(value(&mut i)?),
            "--project" => config.project = Some(value(&mut i)?),
            "--patch" => patch_file = Some(value(&mut i)?),
            "--theme" => {
                config.dark = match value(&mut i)?.as_str() {
                    "dark" => true,
                    "light" => false,
                    other => return Err(format!("Unknown theme: {other} (dark|light)")),
                }
            }
            "--view" => {
                config.split_view = match value(&mut i)?.as_str() {
                    "unified" => false,
                    "split" | "side-by-side" => true,
                    other => return Err(format!("Unknown view: {other} (unified|split)")),
                }
            }
            other if other.starts_with("--") => {
                // Support --key=value too.
                if let Some((key, val)) = other.split_once('=') {
                    let fake = vec![key.to_owned(), val.to_owned()];
                    let parsed = parse_args(&fake)?;
                    merge(&mut config, parsed);
                } else {
                    return Err(format!("Unknown option: {other}\n\n{HELP}"));
                }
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

fn merge(into: &mut LaunchConfig, from: LaunchConfig) {
    if from.provider != "local" {
        into.provider = from.provider;
    }
    into.repo = from.repo.or(into.repo.take());
    into.base = from.base.or(into.base.take());
    into.head = from.head.or(into.head.take());
    into.instance = from.instance.or(into.instance.take());
    into.org = from.org.or(into.org.take());
    into.project = from.project.or(into.project.take());
    into.dark = from.dark;
    into.split_view = from.split_view;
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
            "theme" => config.dark = value != "light",
            "view" => config.split_view = value == "split" || value == "side-by-side",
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
    let parsed = parse_unified_diff(diff_text);
    serde_json::json!({
        "provider": provider,
        "repo": repo,
        "base": base,
        "head": head,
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
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::var("DIFFOSAUR_TOKEN")
            .or_else(|_| std::env::var("GPU_DIFF_VIEWER_TOKEN"))
            .ok()
            .filter(|t| !t.trim().is_empty())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_blocking_text(url: &str, headers: &[(&str, String)]) -> Result<Vec<u8>, String> {
    let mut request = ehttp::Request::get(url);
    request.headers.insert("User-Agent", "diffosaur");
    for (key, value) in headers {
        request.headers.insert(*key, value.clone());
    }
    let resp = ehttp::fetch_blocking(&request).map_err(|e| format!("Request failed: {e}"))?;
    if resp.ok {
        Ok(resp.bytes)
    } else {
        Err(format!(
            "HTTP {} {}: {}",
            resp.status,
            resp.status_text,
            resp.text()
                .unwrap_or("")
                .chars()
                .take(300)
                .collect::<String>()
        ))
    }
}

/// Headless summary for the CLI / MCP `compare_branches` tool.
/// Native only (blocking HTTP / local git).
#[cfg(not(target_arch = "wasm32"))]
pub fn compute_summary(config: &LaunchConfig) -> Result<serde_json::Value, String> {
    if let Some(patch) = &config.patch_text {
        return Ok(summary_json("patch", "", "", "", patch, &[]));
    }
    let repo = config.repo.clone().unwrap_or_else(|| ".".into());
    let base = config.base.clone().unwrap_or_else(|| "main".into());
    let head = config.head.clone().unwrap_or_else(|| "HEAD".into());
    match config.provider.as_str() {
        "local" => {
            let diff = run_git(&repo, &["diff", "--no-color", &format!("{base}...{head}")])?;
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
            Ok(summary_json(
                "local",
                &repo,
                &base,
                &head,
                &diff,
                &parse_git_log(&log),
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
            let diff = String::from_utf8(fetch_blocking_text(&url, &headers)?)
                .map_err(|_| "GitHub returned a non-UTF-8 diff".to_owned())?;
            headers[0].1 = "application/vnd.github+json".to_owned();
            let commits = fetch_blocking_text(&url, &headers)
                .and_then(|bytes| parse_github_commits(&bytes))
                .unwrap_or_default();
            Ok(summary_json("github", &repo, &base, &head, &diff, &commits))
        }
        "gitlab" => {
            let instance = config
                .instance
                .clone()
                .unwrap_or_else(|| "https://gitlab.com".into());
            let url = format!(
                "{}/api/v4/projects/{}/repository/compare?from={}&to={}",
                instance.trim_end_matches('/'),
                percent_encode(&repo),
                percent_encode(&base),
                percent_encode(&head)
            );
            let mut headers = vec![("Accept", "application/json".to_owned())];
            if let Some(token) = env_token() {
                headers.push(("PRIVATE-TOKEN", token));
            }
            let bytes = fetch_blocking_text(&url, &headers)?;
            let (diff, commits) = parse_gitlab_compare(&bytes)?;
            Ok(summary_json("gitlab", &repo, &base, &head, &diff, &commits))
        }
        "azure" => {
            let org = config.org.clone().ok_or("--org is required for Azure")?;
            let project = config
                .project
                .clone()
                .ok_or("--project is required for Azure")?;
            let base_url = format!(
                "https://dev.azure.com/{}/{}/_apis/git/repositories/{}",
                percent_encode(&org),
                percent_encode(&project),
                percent_encode(&repo)
            );
            let mut headers = vec![("Accept", "application/json".to_owned())];
            if let Some(token) = env_token() {
                headers.push((
                    "Authorization",
                    format!("Basic {}", base64_encode(format!(":{token}").as_bytes())),
                ));
            }
            let changes_url = format!(
                "{base_url}/diffs/commits?baseVersion={}&baseVersionType=branch&targetVersion={}&targetVersionType=branch&api-version=7.1",
                percent_encode(&base),
                percent_encode(&head)
            );
            let changes = parse_azure_changes(&fetch_blocking_text(&changes_url, &headers)?)?;
            let commits_url = format!(
                "{base_url}/commits?searchCriteria.compareVersion.version={}&searchCriteria.compareVersion.versionType=branch&searchCriteria.itemVersion.version={}&searchCriteria.itemVersion.versionType=branch&api-version=7.1",
                percent_encode(&base),
                percent_encode(&head)
            );
            let commits = fetch_blocking_text(&commits_url, &headers)
                .and_then(|bytes| parse_azure_commits(&bytes))
                .unwrap_or_default();
            // Per-file contents (and therefore +/- counts) are only
            // fetched in GUI mode; the headless summary lists the files.
            Ok(serde_json::json!({
                "provider": "azure",
                "repo": repo,
                "base": base,
                "head": head,
                "files_changed": changes.len(),
                "additions": null,
                "deletions": null,
                "note": "Azure +/- counts require per-file content fetches; open the GUI for full stats.",
                "files": changes.iter().map(|c| serde_json::json!({
                    "path": c.path.trim_start_matches('/'),
                    "status": c.change_type,
                })).collect::<Vec<_>>(),
                "commits": commits.iter().map(|c| serde_json::json!({
                    "hash": c.short_hash, "author": c.author,
                    "date": c.date, "subject": c.subject,
                })).collect::<Vec<_>>(),
            }))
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
            "--summary",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let config = parse_args(&args).unwrap();
        assert_eq!(config.provider, "github");
        assert_eq!(config.repo.as_deref(), Some("owner/repo"));
        assert_eq!(config.base.as_deref(), Some("main"));
        assert!(!config.dark);
        assert!(config.split_view);
        assert!(config.summary);
    }

    #[test]
    fn parses_deep_link_query() {
        let config = parse_query(
            "?provider=github&repo=owner%2Frepo&base=main&head=feature%2Fx&theme=light&view=split",
        );
        assert_eq!(config.provider, "github");
        assert_eq!(config.repo.as_deref(), Some("owner/repo"));
        assert_eq!(config.head.as_deref(), Some("feature/x"));
        assert!(!config.dark);
        assert!(config.split_view);
        assert!(parse_query("").provider.is_empty());
    }
}
