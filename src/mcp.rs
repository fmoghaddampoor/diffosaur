//! Minimal MCP (Model Context Protocol) server over stdio, so AI coding
//! tools — Claude Code, Codex, Antigravity, Orca, … — can trigger branch
//! comparisons. Hand-rolled JSON-RPC 2.0 with serde_json; no extra deps.
//!
//! Tools:
//! - `compare_branches`: provider/repo/base/head -> JSON summary,
//!   optionally also opens the GUI.
//! - `open_diff`: patch text or patch file -> opens the GUI with it
//!   (and returns a JSON summary).
//!
//! Nothing but protocol messages is written to stdout; logs go to stderr.

use serde_json::{json, Value};

use crate::cli::LaunchConfig;

pub const PROTOCOL_VERSION: &str = "2024-11-05";

fn tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "compare_branches",
                "description": "Compare two git branches (local, GitHub, GitLab or Azure DevOps) and return a JSON summary of changed files, additions/deletions and commits. Optionally open the GPU diff viewer GUI with the comparison.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "provider": {"type": "string", "enum": ["local", "github", "gitlab", "azure"], "default": "local"},
                        "repo": {"type": "string", "description": "Local path, owner/repo (GitHub), group/project (GitLab) or repository name (Azure)"},
                        "base": {"type": "string", "description": "Base branch/ref"},
                        "head": {"type": "string", "description": "Head branch/ref"},
                        "instance": {"type": "string", "description": "GitLab instance URL (default https://gitlab.com)"},
                        "org": {"type": "string", "description": "Azure DevOps organization"},
                        "project": {"type": "string", "description": "Azure DevOps project"},
                        "context_lines": {"type": "integer", "enum": [3, 10, 25], "default": 3, "description": "Context lines around each change, uniformly for every provider"},
                        "ignore_whitespace": {"type": "boolean", "default": false, "description": "Hide whitespace-only changes like git diff -w; whitespace-only files are omitted and +/- counts recomputed"},
                        "open_gui": {"type": "boolean", "default": false, "description": "Also open the diff viewer GUI"}
                    },
                    "required": ["repo", "base", "head"]
                }
            },
            {
                "name": "open_diff",
                "description": "Open the GPU diff viewer GUI with a unified diff (patch text or a .patch/.diff file) and return a JSON summary of it.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "patch_text": {"type": "string", "description": "Unified diff text"},
                        "patch_file": {"type": "string", "description": "Path to a .patch/.diff file"},
                        "context_lines": {"type": "integer", "enum": [3, 10, 25], "default": 3, "description": "Context lines to show (limited to the context the patch carries)"},
                        "ignore_whitespace": {"type": "boolean", "default": false, "description": "Hide whitespace-only changes like git diff -w; whitespace-only files are omitted and +/- counts recomputed"}
                    }
                }
            }
        ]
    })
}

fn config_from_args(args: &Value) -> LaunchConfig {
    let get = |key: &str| args.get(key).and_then(|v| v.as_str()).map(str::to_owned);
    LaunchConfig {
        provider: get("provider").unwrap_or_else(|| "local".into()),
        repo: get("repo"),
        base: get("base"),
        head: get("head"),
        instance: get("instance"),
        org: get("org"),
        project: get("project"),
        ignore_whitespace: Some(
            args.get("ignore_whitespace")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        ),
        context_lines: Some(match args.get("context_lines").and_then(|v| v.as_u64()) {
            Some(n @ (3 | 10 | 25)) => n as u32,
            _ => 3,
        }),
        ..Default::default()
    }
}

/// Diff-settings flags shared by both GUI spawn paths, so the GUI
/// opens with the same context/whitespace the summary used.
#[cfg(not(target_arch = "wasm32"))]
fn settings_args(config: &LaunchConfig) -> Vec<String> {
    let settings = config.settings();
    let mut args = vec!["--context".to_owned(), settings.context_lines.to_string()];
    if settings.ignore_whitespace {
        args.push("--ignore-whitespace".to_owned());
    }
    args
}

/// Spawn the GUI as a detached child process with compare arguments.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_gui(config: &LaunchConfig) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // Never spawn from unit tests / other hosts.
    if !exe
        .file_stem()
        .map(|n| n.to_string_lossy().starts_with("diffosaur"))
        .unwrap_or(false)
    {
        return Err("GUI spawn only from the diffosaur binary".into());
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("compare").arg("--provider").arg(&config.provider);
    if let Some(repo) = &config.repo {
        cmd.arg("--repo").arg(repo);
    }
    if let Some(base) = &config.base {
        cmd.arg("--base").arg(base);
    }
    if let Some(head) = &config.head {
        cmd.arg("--head").arg(head);
    }
    if let Some(instance) = &config.instance {
        cmd.arg("--instance").arg(instance);
    }
    if let Some(org) = &config.org {
        cmd.arg("--org").arg(org);
    }
    if let Some(project) = &config.project {
        cmd.arg("--project").arg(project);
    }
    cmd.args(settings_args(config));
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not open GUI: {e}"))
}

#[cfg(target_arch = "wasm32")]
fn spawn_gui(_config: &LaunchConfig) -> Result<(), String> {
    Err("GUI spawning is not available in the browser build".into())
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error
    })
}

fn call_tool(name: &str, args: &Value) -> Value {
    match name {
        "compare_branches" => {
            let config = config_from_args(args);
            #[cfg(not(target_arch = "wasm32"))]
            let summary = crate::cli::compute_summary(&config);
            #[cfg(target_arch = "wasm32")]
            let summary: Result<Value, String> =
                Err("compare_branches summary is native-only".into());
            match summary {
                Ok(mut summary) => {
                    if args
                        .get("open_gui")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        match spawn_gui(&config) {
                            Ok(()) => summary["gui_opened"] = json!(true),
                            Err(e) => summary["gui_error"] = json!(e),
                        }
                    }
                    tool_result(summary.to_string(), false)
                }
                Err(e) => tool_result(e, true),
            }
        }
        "open_diff" => {
            let patch_text = args
                .get("patch_text")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let patch_file = args
                .get("patch_file")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let text = match (&patch_text, &patch_file) {
                (Some(text), _) => Ok(text.clone()),
                (None, Some(path)) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        std::fs::read_to_string(path)
                            .map_err(|e| format!("Could not read {path}: {e}"))
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let _ = path;
                        Err("patch_file is native-only".to_owned())
                    }
                }
                (None, None) => Err("Provide patch_text or patch_file".to_owned()),
            };
            match text {
                Ok(text) => {
                    let config = config_from_args(args);
                    let settings = config.settings();
                    let parsed = crate::diff::parse_unified_diff(&text);
                    let derived = if settings == crate::regen::DiffSettings::default() {
                        parsed
                    } else {
                        crate::regen::transform_parsed(&parsed, settings)
                    };
                    let summary = crate::cli::summary_json_parsed(
                        "patch",
                        "",
                        "",
                        "",
                        &derived,
                        &[],
                        settings,
                    );
                    // Open the GUI with the patch (via a temp file when
                    // the caller gave us raw text).
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let file = match &patch_file {
                            Some(path) => Some(path.clone()),
                            None => {
                                let path = std::env::temp_dir().join("diffosaur-mcp.patch");
                                match std::fs::write(&path, &text) {
                                    Ok(()) => Some(path.display().to_string()),
                                    Err(_) => None,
                                }
                            }
                        };
                        if let Some(file) = file {
                            if let Ok(exe) = std::env::current_exe().and_then(|exe| {
                                if exe
                                    .file_stem()
                                    .map(|n| n.to_string_lossy().starts_with("diffosaur"))
                                    .unwrap_or(false)
                                {
                                    Ok(exe)
                                } else {
                                    Err(std::io::Error::new(
                                        std::io::ErrorKind::Other,
                                        "not the app binary",
                                    ))
                                }
                            }) {
                                let _ = std::process::Command::new(exe)
                                    .arg("--patch")
                                    .arg(file)
                                    .args(settings_args(&config))
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .spawn();
                            }
                        }
                    }
                    tool_result(summary.to_string(), false)
                }
                Err(e) => tool_result(e, true),
            }
        }
        other => tool_result(format!("Unknown tool: {other}"), true),
    }
}

/// Handle one JSON-RPC message. Returns `None` for notifications.
pub fn handle_message(message: &Value) -> Option<Value> {
    let method = message.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = message.get("id").cloned();
    if id.is_none() {
        // Notification (e.g. notifications/initialized): no response.
        return None;
    }
    let id = id.unwrap();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": message
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "diffosaur", "version": env!("CARGO_PKG_VERSION")}
        }),
        "tools/list" => tools_list(),
        "tools/call" => {
            let params = message.get("params").cloned().unwrap_or(json!({}));
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            call_tool(name, &args)
        }
        "ping" => json!({}),
        _ => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("Method not found: {method}")}
            }));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Run the MCP stdio server loop (native only). Reads newline-delimited
/// JSON-RPC from stdin, writes responses to stdout, logs to stderr.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_mcp_server() -> i32 {
    use std::io::{BufRead, Write};
    eprintln!("diffosaur MCP server listening on stdio");
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("diffosaur MCP: invalid JSON: {e}");
                continue;
            }
        };
        if let Some(response) = handle_message(&message) {
            let _ = writeln!(stdout, "{response}");
            let _ = stdout.flush();
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_and_tools_list() {
        let init = handle_message(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}
        }))
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "diffosaur");

        // Notification: no response.
        assert!(handle_message(&json!({
            "jsonrpc": "2.0", "method": "notifications/initialized"
        }))
        .is_none());

        let list = handle_message(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/list"
        }))
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "compare_branches");
        assert_eq!(tools[1]["name"], "open_diff");
        for tool in tools {
            let props = &tool["inputSchema"]["properties"];
            assert_eq!(props["context_lines"]["enum"], json!([3, 10, 25]));
            assert_eq!(props["ignore_whitespace"]["type"], "boolean");
        }
        let config = config_from_args(&json!({
            "provider": "github", "repo": "o/r", "base": "main", "head": "f",
            "context_lines": 10, "ignore_whitespace": true
        }));
        assert_eq!(config.context_lines, Some(10));
        assert_eq!(config.ignore_whitespace, Some(true));
        assert_eq!(
            settings_args(&config),
            ["--context", "10", "--ignore-whitespace"]
        );
    }

    #[test]
    fn open_diff_tool_summarizes_patch() {
        let response = handle_message(&json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "open_diff", "arguments": {
                "patch_text": "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n"
            }}
        }))
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        let summary: Value = serde_json::from_str(text).unwrap();
        assert_eq!(summary["files_changed"], 1);
        assert_eq!(summary["additions"], 1);

        // Ignore-whitespace omits the whitespace-only file.
        let response = handle_message(&json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {"name": "open_diff", "arguments": {
                "patch_text": "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-  old\n+old\n",
                "ignore_whitespace": true, "context_lines": 10
            }}
        }))
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        let summary: Value = serde_json::from_str(text).unwrap();
        assert_eq!(summary["files_changed"], 0);
        assert_eq!(summary["additions"], 0);
        assert_eq!(summary["ignore_whitespace"], true);
        assert_eq!(summary["context_lines"], 10);
    }
}
