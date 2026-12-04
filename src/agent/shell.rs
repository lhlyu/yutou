use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BashArgs {
    pub command: String,
    pub timeout_s: Option<u64>,
}

pub struct Output {
    pub text: String,
    pub cancelled: bool,
}

struct ProcessGroup(Option<u32>);
impl ProcessGroup {
    fn kill(&self) {
        #[cfg(unix)]
        if let Some(pid) = self.0 {
            // Cancel the whole tool even if its future is dropped during terminal shutdown.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
}
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

pub async fn run(
    args: &BashArgs,
    cwd: &Path,
    session: &Path,
    output: &Path,
    timeout: u64,
    max_chars: usize,
    cancel: &CancellationToken,
) -> Result<Output> {
    ensure!(!args.command.trim().is_empty(), "bash command is empty");
    let timeout = args.timeout_s.unwrap_or(timeout);
    ensure!(
        (1..=86400).contains(&timeout),
        "timeout_s must be between 1 and 86400"
    );
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(output)
        .context("Cannot create command output file")?;
    let mut command = Command::new("bash");
    command
        .arg("-lc")
        .arg(&args.command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file.try_clone()?))
        .stderr(Stdio::from(file))
        .env("YUTOU_SESSION", session)
        .env("YUTOU_TRANSCRIPT", session.join("transcript.json"))
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    let mut child = command
        .spawn()
        .context("Cannot start bash; install bash and check the working directory")?;
    let mut group = ProcessGroup(child.id());
    let start = Instant::now();
    let mut cancelled = false;
    let mut timed_out = false;
    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => { cancelled = true; None }
        _ = tokio::time::sleep(Duration::from_secs(timeout)) => { timed_out = true; None }
        status = child.wait() => Some(status?),
    };
    let status = if let Some(status) = status {
        status
    } else {
        group.kill();
        let _ = child.start_kill();
        child.wait().await?
    };
    group.0 = None;
    let mut text = read_output(output, max_chars)?;
    if !text.ends_with('\n') && !text.is_empty() {
        text.push('\n');
    }
    if cancelled {
        text.push_str("[cancelled by user]\n");
    }
    if timed_out {
        text.push_str(&format!("[killed after {timeout}s timeout]\n"));
    }
    text.push_str(&format!(
        "[exit {}, {:.1}s]",
        status.code().map_or("signal".into(), |n| n.to_string()),
        start.elapsed().as_secs_f32()
    ));
    Ok(Output { text, cancelled })
}

pub fn read_output(path: &Path, max_chars: usize) -> Result<String> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let budget = max_chars.saturating_mul(4).max(1024);
    let mut bytes = Vec::new();
    if size <= budget as u64 {
        file.read_to_end(&mut bytes)?;
    } else {
        let half = (budget / 2) as u64;
        Read::by_ref(&mut file).take(half).read_to_end(&mut bytes)?;
        bytes.extend_from_slice(format!("\n[… full output: {} …]\n", path.display()).as_bytes());
        file.seek(SeekFrom::End(-(half as i64)))?;
        file.read_to_end(&mut bytes)?;
    }
    let text = String::from_utf8_lossy(&bytes);
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return Ok(text.into_owned());
    }
    let half = max_chars / 2;
    Ok(format!(
        "{}\n[… full output: {} …]\n{}",
        chars[..half].iter().collect::<String>(),
        path.display(),
        chars[chars.len() - half..].iter().collect::<String>()
    ))
}
