//! `run_command`: runs a shell command in the session working directory.
//!
//! There is no OS sandbox. The child runs with the user's own permissions; the
//! engine asks for approval before this tool is called.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

const MAX_OUTPUT_CHARS: usize = 8000;

pub struct RunCommand;

#[async_trait::async_trait]
impl Tool for RunCommand {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "run_command",
            description: "Run a shell command in the session working directory and return its output.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 600}
                },
                "required": ["command"]
            }),
            risk: Risk::Execute,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("run {}", args["command"].as_str().unwrap_or("?"))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let command = args["command"]
            .as_str()
            .ok_or_else(|| ToolError("run_command needs a string `command`".into()))?
            .to_string();
        let timeout_secs = args["timeout_secs"]
            .as_u64()
            .map_or(60, |secs| secs.clamp(1, 600));
        let cwd = cwd.to_path_buf();
        tokio::task::spawn_blocking(move || run_blocking(&command, &cwd, timeout_secs))
            .await
            .map_err(|e| ToolError(format!("command task failed: {e}")))?
    }
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", command]);
        cmd
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("sh");
        cmd.args(["-c", command]);
        cmd.process_group(0);
        cmd
    }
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

fn run_blocking(command: &str, cwd: &Path, timeout_secs: u64) -> Result<ToolOutput, ToolError> {
    let mut child = shell_command(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ToolError(format!("cannot start command: {e}")))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = stdout_tx.send(read_pipe(&mut stdout_pipe));
    });
    std::thread::spawn(move || {
        let _ = stderr_tx.send(read_pipe(&mut stderr_pipe));
    });

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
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
    let mut body = String::new();
    if !stdout.is_empty() {
        body.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&stderr);
    }
    let body = truncate_tail(&body);

    let first = if timed_out {
        format!("timed out after {timeout_secs}s")
    } else {
        let code = status
            .and_then(|status| status.code())
            .map_or_else(|| "none".to_string(), |code| code.to_string());
        format!("exit code: {code}")
    };
    let content = if body.is_empty() {
        first
    } else {
        format!("{first}\n{body}")
    };
    Ok(ToolOutput { content })
}

/// Bytes kept per stream; the rest is drained without buffering.
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

fn read_pipe(pipe: &mut Option<impl Read>) -> String {
    let Some(pipe) = pipe else {
        return String::new();
    };
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                kept.extend_from_slice(&chunk[..read]);
                if kept.len() > MAX_CAPTURE_BYTES * 2 {
                    kept = kept.split_off(kept.len() - MAX_CAPTURE_BYTES);
                }
            }
        }
    }
    if kept.len() > MAX_CAPTURE_BYTES {
        kept = kept.split_off(kept.len() - MAX_CAPTURE_BYTES);
    }
    String::from_utf8_lossy(&kept).into_owned()
}

fn truncate_tail(text: &str) -> String {
    let count = text.chars().count();
    if count <= MAX_OUTPUT_CHARS {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - MAX_OUTPUT_CHARS).collect();
    format!("[output truncated, showing last {MAX_OUTPUT_CHARS} characters]\n{tail}")
}

/// Wraps `run_command` and removes configured secrets from the output.
pub struct RedactingRunCommand {
    pub secrets: Vec<String>,
}

impl RedactingRunCommand {
    pub fn new(secrets: Vec<String>) -> Self {
        Self { secrets }
    }
}

#[async_trait::async_trait]
impl Tool for RedactingRunCommand {
    fn spec(&self) -> ToolSpec {
        RunCommand.spec()
    }

    fn summary(&self, args: &Value) -> String {
        RunCommand.summary(args)
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let mut output = RunCommand.execute(args, cwd).await?;
        for secret in &self.secrets {
            if !secret.is_empty() {
                output.content = output.content.replace(secret, "***");
            }
        }
        Ok(output)
    }
}
