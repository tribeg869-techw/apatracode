//! Read-only and mutating git tools confined to the workspace.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec, resolve_in_cwd};

const MAX_GIT_OUTPUT: usize = 20_000;
const NETWORK_TIMEOUT: Duration = Duration::from_secs(120);

fn git_command(args: &[String]) -> Command {
    let mut command = Command::new("git");
    command
        .args(args)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        command.env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=15",
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(unix)]
fn kill_tree(pid: u32) {
    let _ = Command::new("sh")
        .args([
            "-c",
            &format!("kill -KILL -- -{pid} 2>/dev/null || kill -KILL -{pid}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

async fn run_git(cwd: &Path, args: Vec<String>) -> Result<String, ToolError> {
    run_git_with_timeout(cwd, args, None).await
}

async fn run_git_with_timeout(
    cwd: &Path,
    args: Vec<String>,
    timeout: Option<Duration>,
) -> Result<String, ToolError> {
    let cwd = cwd.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let check = git_command(&["rev-parse".into(), "--is-inside-work-tree".into()])
            .current_dir(&cwd)
            .output()
            .map_err(|error| ToolError(format!("cannot run git: {error}")))?;
        if !check.status.success() || String::from_utf8_lossy(&check.stdout).trim() != "true" {
            return Err(ToolError("not inside a git work tree".into()));
        }
        let mut child = git_command(&args)
            .current_dir(&cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| ToolError(format!("cannot run git: {error}")))?;
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
        let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = stdout_tx.send(read_pipe(stdout_pipe));
        });
        std::thread::spawn(move || {
            let _ = stderr_tx.send(read_pipe(stderr_pipe));
        });
        let deadline = timeout.map(|timeout| std::time::Instant::now() + timeout);
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                        timed_out = true;
                        kill_tree(child.id());
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break None,
            }
        };
        let stdout = stdout_rx
            .recv_timeout(Duration::from_millis(500))
            .unwrap_or_default();
        let stderr = stderr_rx
            .recv_timeout(Duration::from_millis(500))
            .unwrap_or_default();
        if timed_out {
            return Err(ToolError(format!(
                "git {} timed out after {}s",
                args.first().map(String::as_str).unwrap_or("?"),
                timeout.map_or(0, |timeout| timeout.as_secs())
            )));
        }
        if !status.is_some_and(|status| status.success()) {
            let message = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            return Err(ToolError(format!(
                "git {} failed: {}",
                args.first().map(String::as_str).unwrap_or("?"),
                message.chars().take(1000).collect::<String>()
            )));
        }
        let mut text = stdout.trim_end().to_string();
        if !stderr.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(stderr.trim());
        }
        if text.chars().count() > MAX_GIT_OUTPUT {
            text = format!(
                "{}\n… truncated ({} chars)",
                text.chars().take(MAX_GIT_OUTPUT).collect::<String>(),
                text.chars().count()
            );
        }
        Ok(text)
    })
    .await
    .map_err(|error| ToolError(format!("git task failed: {error}")))?
}

fn read_pipe(pipe: Option<impl std::io::Read>) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut bytes = Vec::new();
    let _ = pipe.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn safe_ref(value: &str) -> Result<(), ToolError> {
    if value.is_empty()
        || value.starts_with('-')
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        || value.contains("..")
    {
        return Err(ToolError(format!("invalid git ref `{value}`")));
    }
    Ok(())
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str()
}

pub struct GitStatus;
pub struct GitDiff;
pub struct GitLog;
pub struct GitShow;
pub struct GitBranch;
pub struct GitCommit;
pub struct GitCheckout;
pub struct GitPush;
pub struct GitPull;

#[async_trait::async_trait]
impl Tool for GitStatus {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_status",
            description: "Show the git working tree status.",
            parameters: json!({"type": "object", "properties": {}}),
            risk: Risk::Read,
        }
    }
    async fn execute(&self, _args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput {
            content: run_git(
                cwd,
                vec!["status".into(), "--short".into(), "--branch".into()],
            )
            .await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitDiff {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_diff",
            description: "Show git diff for the working tree or index.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "staged": {"type": "boolean"},
                    "path": {"type": "string"}
                }
            }),
            risk: Risk::Read,
        }
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let mut command = vec!["diff".to_string()];
        if args["staged"].as_bool().unwrap_or(false) {
            command.push("--staged".into());
        }
        if let Some(path) = arg_str(&args, "path") {
            resolve_in_cwd(cwd, path)?;
            command.push("--".into());
            command.push(path.into());
        }
        Ok(ToolOutput {
            content: run_git(cwd, command).await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitLog {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_log",
            description: "Show recent git commits on one line.",
            parameters: json!({
                "type": "object",
                "properties": {"limit": {"type": "integer", "minimum": 1, "maximum": 100}}
            }),
            risk: Risk::Read,
        }
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let limit = args["limit"].as_u64().map_or(20, |n| n.clamp(1, 100));
        Ok(ToolOutput {
            content: run_git(
                cwd,
                vec![
                    "log".into(),
                    "--oneline".into(),
                    "-n".into(),
                    limit.to_string(),
                ],
            )
            .await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitShow {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_show",
            description: "Show a commit, tag or ref summary and patch.",
            parameters: json!({
                "type": "object",
                "properties": {"rev": {"type": "string"}}
            }),
            risk: Risk::Read,
        }
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let rev = arg_str(&args, "rev").unwrap_or("HEAD");
        safe_ref(rev)?;
        Ok(ToolOutput {
            content: run_git(
                cwd,
                vec!["show".into(), "--stat".into(), "--patch".into(), rev.into()],
            )
            .await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitBranch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_branch",
            description: "List local and remote git branches.",
            parameters: json!({"type": "object", "properties": {}}),
            risk: Risk::Read,
        }
    }
    async fn execute(&self, _args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput {
            content: run_git(cwd, vec!["branch".into(), "-a".into()]).await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitCommit {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_commit",
            description: "Stage given paths (optional) and create a git commit with a message.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "message": {"type": "string"},
                    "paths": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["message"]
            }),
            risk: Risk::Write,
        }
    }
    fn summary(&self, args: &Value) -> String {
        format!("git commit: {}", args["message"].as_str().unwrap_or(""))
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let message = arg_str(&args, "message")
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .ok_or_else(|| ToolError("git_commit needs a non-empty `message`".into()))?;
        let paths: Vec<String> = args["paths"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for path in &paths {
            resolve_in_cwd(cwd, path)?;
        }
        if !paths.is_empty() {
            let mut add = vec!["add".to_string(), "--".to_string()];
            add.extend(paths.iter().cloned());
            run_git(cwd, add).await?;
        }
        let mut commit = vec!["commit".to_string(), "-m".to_string(), message.to_string()];
        if !paths.is_empty() {
            commit.push("--".into());
            commit.extend(paths);
        }
        Ok(ToolOutput {
            content: run_git(cwd, commit).await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitCheckout {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_checkout",
            description: "Switch to a git branch, optionally creating it.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "branch": {"type": "string"},
                    "create": {"type": "boolean"}
                },
                "required": ["branch"]
            }),
            risk: Risk::Execute,
        }
    }
    fn summary(&self, args: &Value) -> String {
        format!("git checkout {}", args["branch"].as_str().unwrap_or("?"))
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let branch = arg_str(&args, "branch")
            .ok_or_else(|| ToolError("git_checkout needs `branch`".into()))?;
        safe_ref(branch)?;
        let mut command = vec!["checkout".to_string()];
        if args["create"].as_bool().unwrap_or(false) {
            command.push("-b".into());
        }
        command.push(branch.into());
        Ok(ToolOutput {
            content: run_git(cwd, command).await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitPush {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_push",
            description: "Push commits to a git remote.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "remote": {"type": "string"},
                    "branch": {"type": "string"}
                }
            }),
            risk: Risk::Execute,
        }
    }
    fn summary(&self, args: &Value) -> String {
        format!("git push {}", args["remote"].as_str().unwrap_or("origin"))
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let remote = arg_str(&args, "remote").unwrap_or("origin");
        safe_ref(remote)?;
        let mut command = vec!["push".to_string(), remote.to_string()];
        if let Some(branch) = arg_str(&args, "branch") {
            safe_ref(branch)?;
            command.push(branch.to_string());
        }
        Ok(ToolOutput {
            content: run_git_with_timeout(cwd, command, Some(NETWORK_TIMEOUT)).await?,
        })
    }
}

#[async_trait::async_trait]
impl Tool for GitPull {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "git_pull",
            description: "Pull from a git remote.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "remote": {"type": "string"},
                    "branch": {"type": "string"}
                }
            }),
            risk: Risk::Execute,
        }
    }
    fn summary(&self, args: &Value) -> String {
        format!("git pull {}", args["remote"].as_str().unwrap_or("origin"))
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let remote = arg_str(&args, "remote").unwrap_or("origin");
        safe_ref(remote)?;
        let mut command = vec!["pull".to_string(), remote.to_string()];
        if let Some(branch) = arg_str(&args, "branch") {
            safe_ref(branch)?;
            command.push(branch.to_string());
        }
        Ok(ToolOutput {
            content: run_git_with_timeout(cwd, command, Some(NETWORK_TIMEOUT)).await?,
        })
    }
}
