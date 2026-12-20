//! Background shell jobs: start, list status and kill.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

#[derive(Clone, Default)]
pub struct BackgroundShell {
    jobs: Arc<Mutex<HashMap<String, Arc<Mutex<Job>>>>>,
    next_id: Arc<AtomicU64>,
}

struct Job {
    command: String,
    child: Child,
    output_path: PathBuf,
    status: Option<i32>,
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", command]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl BackgroundShell {
    pub fn new() -> Self {
        Self::default()
    }

    fn start(&self, command: &str, cwd: &Path) -> Result<(String, Option<u32>), ToolError> {
        if command.trim().is_empty() {
            return Err(ToolError("background command must not be empty".into()));
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let output_path =
            std::env::temp_dir().join(format!("apatracode-bg-{}-{nanos}.log", std::process::id()));
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&output_path)
            .map_err(|error| ToolError(format!("cannot create output file: {error}")))?;
        let stderr_file: File = file
            .try_clone()
            .map_err(|error| ToolError(format!("cannot clone output file: {error}")))?;
        let mut cmd = shell_command(command);
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(stderr_file));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd
            .spawn()
            .map_err(|error| ToolError(format!("cannot start command: {error}")))?;
        let pid = Some(child.id());
        let id = format!("bg-{}", self.next_id.fetch_add(1, Ordering::SeqCst) + 1);
        lock(&self.jobs).insert(
            id.clone(),
            Arc::new(Mutex::new(Job {
                command: command.to_string(),
                child,
                output_path,
                status: None,
            })),
        );
        Ok((id, pid))
    }

    fn list(&self) -> Vec<Value> {
        let jobs: Vec<(String, Arc<Mutex<Job>>)> = lock(&self.jobs)
            .iter()
            .map(|(id, job)| (id.clone(), job.clone()))
            .collect();
        let mut out = Vec::new();
        for (id, job) in jobs {
            let mut job = lock(&job);
            if job.status.is_none()
                && let Ok(Some(status)) = job.child.try_wait()
            {
                job.status = Some(status.code().unwrap_or(-1));
            }
            out.push(json!({
                "id": id,
                "command": job.command,
                "running": job.status.is_none(),
                "exit_code": job.status,
                "output_path": job.output_path.to_string_lossy(),
            }));
        }
        out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        out
    }

    fn kill(&self, id: &str) -> Result<String, ToolError> {
        let job = lock(&self.jobs)
            .get(id)
            .cloned()
            .ok_or_else(|| ToolError(format!("unknown background job `{id}`")))?;
        let mut job = lock(&job);
        if let Some(code) = job.status {
            return Ok(format!("{id} already exited with code {code}"));
        }
        #[cfg(unix)]
        {
            // Kill the process group started with process_group(0).
            let _ = Command::new("kill")
                .args(["-TERM", &format!("-{}", job.child.id())])
                .status();
        }
        job.child
            .kill()
            .map_err(|error| ToolError(format!("cannot kill {id}: {error}")))?;
        let status = job
            .child
            .wait()
            .map_err(|error| ToolError(format!("cannot wait {id}: {error}")))?;
        job.status = Some(status.code().unwrap_or(-1));
        Ok(format!("killed {id}"))
    }
}

pub struct BackgroundStartTool {
    pub shell: BackgroundShell,
}
pub struct BackgroundListTool {
    pub shell: BackgroundShell,
}
pub struct BackgroundKillTool {
    pub shell: BackgroundShell,
}

#[async_trait::async_trait]
impl Tool for BackgroundStartTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "run_command_background",
            description: "Start a shell command in the background and return its job id.",
            parameters: json!({
                "type": "object",
                "properties": { "command": {"type": "string"} },
                "required": ["command"]
            }),
            risk: Risk::Execute,
        }
    }
    fn summary(&self, args: &Value) -> String {
        format!(
            "start background {}",
            args["command"].as_str().unwrap_or("?")
        )
    }
    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let command = args["command"]
            .as_str()
            .ok_or_else(|| ToolError("run_command_background needs `command`".into()))?;
        let (id, pid) = self.shell.start(command, cwd)?;
        Ok(ToolOutput {
            content: format!(
                "started {id}{}",
                pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
            ),
        })
    }
}

#[async_trait::async_trait]
impl Tool for BackgroundListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "list_background",
            description: "List background shell jobs with running status and exit codes.",
            parameters: json!({"type": "object", "properties": {}}),
            risk: Risk::Read,
        }
    }
    async fn execute(&self, _args: Value, _cwd: &Path) -> Result<ToolOutput, ToolError> {
        let jobs = self.shell.list();
        if jobs.is_empty() {
            return Ok(ToolOutput {
                content: "No background jobs.".into(),
            });
        }
        let lines: Vec<String> = jobs
            .iter()
            .map(|job| {
                let status = if job["running"].as_bool() == Some(true) {
                    "running".to_string()
                } else {
                    format!("exited({})", job["exit_code"].as_i64().unwrap_or(-1))
                };
                format!(
                    "{}  {status}  {}  log={}",
                    job["id"].as_str().unwrap_or(""),
                    job["command"].as_str().unwrap_or(""),
                    job["output_path"].as_str().unwrap_or("")
                )
            })
            .collect();
        Ok(ToolOutput {
            content: lines.join("\n"),
        })
    }
}

#[async_trait::async_trait]
impl Tool for BackgroundKillTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "kill_background",
            description: "Stop a background shell job by id.",
            parameters: json!({
                "type": "object",
                "properties": { "id": {"type": "string"} },
                "required": ["id"]
            }),
            risk: Risk::Execute,
        }
    }
    fn summary(&self, args: &Value) -> String {
        format!("kill background {}", args["id"].as_str().unwrap_or("?"))
    }
    async fn execute(&self, args: Value, _cwd: &Path) -> Result<ToolOutput, ToolError> {
        let id = args["id"]
            .as_str()
            .ok_or_else(|| ToolError("kill_background needs `id`".into()))?;
        Ok(ToolOutput {
            content: self.shell.kill(id)?,
        })
    }
}
