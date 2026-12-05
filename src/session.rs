use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::{
    config::{Api, Config},
    provider::{Message, Usage},
};

const AGENTS_GUIDANCE: &str = "\
The AGENTS.md files below are loaded automatically, global first and working-directory second.
Global instructions apply across projects; directory instructions apply only to that directory and its descendants.
Explicit user requests take precedence over these files. More specific directory instructions override general ones
on the same subject within their scope; they do not apply to sibling directories.
Before reading or modifying a file below the working directory, use bash to check every directory along the path
to the target file's directory for AGENTS.md, starting at the working directory. Read these outermost to innermost.
Use the target file's path even when the command does not change directories. Outside the working directory, check
for applicable AGENTS.md files there before accessing files. Do not recursively scan unrelated directories.
Do not reread instructions already present in the current context. If history is shortened, reread any applicable
instructions that are no longer in context before continuing.\n";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Metadata {
    pub id: String,
    pub cwd: PathBuf,
    pub api: Api,
    pub base_url: String,
    pub api_key_env: String,
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    pub steps: usize,
    pub usage: Usage,
    #[serde(default)]
    pub title: String,
}

struct Instruction {
    tag: &'static str,
    path: PathBuf,
    text: String,
}

pub struct Session {
    pub dir: PathBuf,
    pub meta: Metadata,
    pub messages: Vec<Message>,
    _lock: SessionLock,
}

struct SessionLock(File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        // Closing alone can leave flock held by a forked child's descriptor until exec.
        let _ = FileExt::unlock(&self.0);
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    Ok(())
}

impl Session {
    pub fn create(home: &Path, cwd: &Path, cfg: &Config) -> Result<Self> {
        private_dir(home)?;
        private_dir(&home.join("sessions"))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let id = format!("{now}-{}", std::process::id());
        let dir = home.join("sessions").join(&id);
        private_dir(&dir)?;
        private_dir(&dir.join("outputs"))?;
        let session = Self {
            _lock: lock(&dir)?,
            dir,
            meta: Metadata {
                id,
                cwd: cwd.canonicalize()?,
                api: cfg.api,
                base_url: cfg.base_url.clone(),
                api_key_env: cfg.api_key_env.clone(),
                model: cfg.model.clone(),
                reasoning_effort: cfg.reasoning_effort.clone(),
                steps: 0,
                usage: Usage::default(),
                title: String::new(),
            },
            messages: Vec::new(),
        };
        atomic_write(&session.dir.join("prompt.md"), include_bytes!("prompt.md"))?;
        session.save()?;
        Ok(session)
    }
    pub fn open(home: &Path, id: &str, cwd: &Path) -> Result<Self> {
        let root = home.join("sessions");
        let dir = if id == "latest" {
            let latest = list(home, cwd, None)?
                .into_iter()
                .next()
                .context("当前目录没有历史会话")?;
            root.join(latest.id)
        } else {
            ensure!(
                !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
                "Invalid session ID"
            );
            root.join(id)
        };
        ensure!(dir.is_dir(), "Session not found: {id}");
        let mut session = Self {
            _lock: lock(&dir)?,
            meta: serde_json::from_str(&fs::read_to_string(dir.join("metadata.json"))?)?,
            dir,
            messages: Vec::new(),
        };
        session.reload()?;
        session.repair_pending(
            "[yutou] Previous execution was interrupted; no result was recorded.",
        )?;
        session.save()?;
        Ok(session)
    }
    pub fn prompt(&self) -> Result<String> {
        let text = fs::read_to_string(self.dir.join("prompt.md"))
            .context("Cannot read session prompt.md")?;
        let mut prompt = text.replace(
            "{transcript_path}",
            &self.dir.join("transcript.json").to_string_lossy(),
        );
        // Assemble at request time so saved prompts in resumed sessions receive the same rules and fresh files.
        prompt.push_str(&format!(
            "\n\n<environment>\ncwd: {}\n</environment>\n\n{AGENTS_GUIDANCE}",
            self.meta.cwd.display()
        ));
        for instruction in self.instructions()? {
            prompt.push_str(&format!(
                "\n<{} path=\"{}\">\n{}\n</{}>\n",
                instruction.tag,
                instruction.path.display(),
                instruction.text,
                instruction.tag
            ));
        }
        Ok(prompt)
    }
    pub(crate) fn instruction_summary(&self) -> Result<Option<String>> {
        let instructions = self.instructions()?;
        if instructions.is_empty() {
            return Ok(None);
        }
        let user_home = std::env::var_os("HOME").map(PathBuf::from);
        let mut summary = "[Context]".to_owned();
        for instruction in instructions {
            let path = if let Ok(relative) = instruction.path.strip_prefix(&self.meta.cwd) {
                relative.display().to_string()
            } else if let Some(relative) = user_home
                .as_ref()
                .and_then(|home| instruction.path.strip_prefix(home).ok())
            {
                format!("~/{}", relative.display())
            } else {
                instruction.path.display().to_string()
            };
            summary.push_str(&format!("\n  {path}"));
        }
        Ok(Some(summary))
    }
    fn instructions(&self) -> Result<Vec<Instruction>> {
        let home = self
            .dir
            .ancestors()
            .nth(2)
            .expect("Session directory must be inside home/sessions");
        let mut instructions = Vec::new();
        let mut loaded = HashSet::new();
        for (tag, path) in [
            ("user_instructions", home.join("AGENTS.md")),
            ("project_instructions", self.meta.cwd.join("AGENTS.md")),
        ] {
            let canonical = match path.canonicalize() {
                Ok(path) => path,
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("Cannot locate instructions {}", path.display()));
                }
            };
            if !loaded.insert(canonical) {
                continue;
            }
            let text = fs::read_to_string(&path)
                .with_context(|| format!("Cannot read instructions {}", path.display()))?;
            instructions.push(Instruction { tag, path, text });
        }
        Ok(instructions)
    }
    pub fn reload(&mut self) -> Result<()> {
        let path = self.dir.join("transcript.json");
        let items: Vec<Message> = serde_json::from_str(&fs::read_to_string(&path)?)
            .with_context(|| format!("Invalid context JSON; fix {} and resume", path.display()))?;
        validate(&items)
            .with_context(|| format!("Invalid context in {}; fix it and resume", path.display()))?;
        self.messages = items;
        Ok(())
    }
    pub fn save(&self) -> Result<()> {
        atomic_write(
            &self.dir.join("transcript.json"),
            &serde_json::to_vec_pretty(&self.messages)?,
        )?;
        atomic_write(
            &self.dir.join("metadata.json"),
            &serde_json::to_vec_pretty(&self.meta)?,
        )
    }
    pub fn repair_pending(&mut self, text: &str) -> Result<()> {
        let pending = validate(&self.messages)?;
        for id in pending.keys() {
            self.messages.push(Message::tool(id, text.into()));
        }
        Ok(())
    }
    pub fn append_tool(&mut self, id: &str, text: String) -> Result<()> {
        let pending = validate(&self.messages)?;
        if pending.contains_key(id) {
            self.messages.push(Message::tool(id, text));
        } else {
            self.messages.push(Message::text(
                "user",
                format!("[yutou bash result]\n{text}"),
            ));
        }
        self.save()
    }
    pub fn sync_config(&mut self, cfg: &Config) {
        self.meta.api = cfg.api;
        self.meta.model.clone_from(&cfg.model);
        self.meta.reasoning_effort.clone_from(&cfg.reasoning_effort);
        self.meta.base_url.clone_from(&cfg.base_url);
        self.meta.api_key_env.clone_from(&cfg.api_key_env);
    }
}

fn lock(dir: &Path) -> Result<SessionLock> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(dir.join(".lock"))?;
    file.try_lock_exclusive()
        .context("This session is already open in another yutou process")?;
    Ok(SessionLock(file))
}

pub fn validate(messages: &[Message]) -> Result<BTreeMap<String, String>> {
    let mut pending = BTreeMap::new();
    let mut ids = HashSet::new();
    for message in messages {
        ensure!(
            matches!(message.role.as_str(), "user" | "assistant" | "tool"),
            "Invalid context role"
        );
        ensure!(
            message.images.is_empty() || message.role == "user",
            "Only user messages can contain images"
        );
        if message.role == "tool" {
            let id = message
                .tool_call_id
                .as_deref()
                .context("Tool result has no tool_call_id")?;
            ensure!(
                pending.remove(id).is_some(),
                "Orphan or duplicate tool result: {id}"
            );
            ensure!(
                message.tool_calls.is_empty(),
                "Tool results cannot contain tool calls"
            );
        } else {
            ensure!(
                pending.is_empty(),
                "A tool call is missing its result before the next message"
            );
            ensure!(
                message.tool_call_id.is_none(),
                "Only tool messages can have tool_call_id"
            );
            for call in &message.tool_calls {
                ensure!(
                    message.role == "assistant",
                    "Only assistant messages can call tools"
                );
                ensure!(
                    !call.id.is_empty() && ids.insert(call.id.clone()),
                    "Missing or duplicate tool call ID"
                );
                pending.insert(call.id.clone(), call.function.name.clone());
            }
        }
    }
    Ok(pending)
}

pub struct Summary {
    pub id: String,
    pub model: String,
    pub title: String,
}

pub fn list(home: &Path, cwd: &Path, exclude: Option<&str>) -> Result<Vec<Summary>> {
    let root = home.join("sessions");
    if !root.exists() {
        return Ok(Vec::new());
    }
    let cwd = cwd.canonicalize()?;
    let mut found = Vec::new();
    for item in fs::read_dir(root)? {
        let path = item?.path();
        let Ok(file) = fs::read_to_string(path.join("metadata.json")) else {
            continue;
        };
        let Ok(mut meta) = serde_json::from_str::<Metadata>(&file) else {
            continue;
        };
        if meta.cwd != cwd || exclude == Some(meta.id.as_str()) {
            continue;
        }
        if meta.title.is_empty()
            && let Ok(bytes) = fs::read(path.join("transcript.json"))
            && let Ok(messages) = serde_json::from_slice::<Vec<Message>>(&bytes)
            && let Some(text) = messages
                .iter()
                .find(|m| m.role == "user")
                .and_then(|m| m.content.as_ref())
        {
            meta.title = text.lines().next().unwrap_or("").chars().take(60).collect();
        }
        if meta.title.is_empty() {
            continue;
        }
        let modified = fs::metadata(path.join("metadata.json"))?.modified()?;
        found.push((
            modified,
            Summary {
                id: meta.id,
                model: meta.model,
                title: meta.title,
            },
        ));
    }
    found.sort_by_key(|item| std::cmp::Reverse(item.0));
    Ok(found.into_iter().map(|(_, summary)| summary).collect())
}

pub fn restore_config(cfg: &mut Config, session: &Session, args: &crate::config::Args) {
    cfg.reasoning_effort
        .clone_from(&session.meta.reasoning_effort);
    if args.model.is_none() {
        cfg.model.clone_from(&session.meta.model);
    }
    if args.api.is_none() {
        cfg.api = session.meta.api;
    }
    if args.base_url.is_none() {
        cfg.base_url.clone_from(&session.meta.base_url);
    }
    if args.api_key_env.is_none() {
        cfg.api_key_env.clone_from(&session.meta.api_key_env);
    }
}

pub fn ensure_workdir(path: &Path) -> Result<()> {
    if !path.is_dir() {
        bail!("Working directory does not exist: {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn dropping_a_session_releases_its_lock_even_with_an_inherited_descriptor() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = Config::default();
        let session = Session::create(temp.path(), temp.path(), &cfg).unwrap();
        let id = session.meta.id.clone();
        // dup and fork share the open file description that owns the flock lock.
        let inherited = session._lock.0.try_clone().unwrap();
        assert!(Session::open(temp.path(), &id, temp.path()).is_err());
        drop(session);

        let resumed = Session::open(temp.path(), &id, temp.path()).unwrap();
        assert!(Session::open(temp.path(), &id, temp.path()).is_err());
        drop(inherited);
        assert!(Session::open(temp.path(), &id, temp.path()).is_err());
        drop(resumed);
        Session::open(temp.path(), &id, temp.path()).unwrap();
    }

    #[test]
    fn instruction_summary_lists_only_loaded_files_in_prompt_order() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let cwd = temp.path().join("project");
        fs::create_dir(&cwd).unwrap();
        let session = Session::create(&home, &cwd, &Config::default()).unwrap();
        assert!(session.instruction_summary().unwrap().is_none());
        fs::write(home.join("AGENTS.md"), "global rules").unwrap();
        fs::write(cwd.join("AGENTS.md"), "project rules").unwrap();
        let summary = session.instruction_summary().unwrap().unwrap();
        assert_eq!(
            summary,
            format!(
                "[Context]\n  {}\n  AGENTS.md",
                home.join("AGENTS.md").display()
            )
        );
        let prompt = session.prompt().unwrap();
        assert!(prompt.find("global rules").unwrap() < prompt.find("project rules").unwrap());
        assert!(session.messages.is_empty());
        fs::write(cwd.join("AGENTS.md"), [0xff]).unwrap();
        assert!(session.instruction_summary().is_err());
    }

    #[test]
    fn instruction_summary_deduplicates_global_and_project_sources() {
        let temp = tempfile::tempdir().unwrap();
        let session = Session::create(temp.path(), temp.path(), &Config::default()).unwrap();
        fs::write(temp.path().join("AGENTS.md"), "shared rules").unwrap();
        let summary = session.instruction_summary().unwrap().unwrap();
        assert!(summary.starts_with("[Context]\n  "));
        assert_eq!(summary.matches("AGENTS.md").count(), 1);
        assert_eq!(session.prompt().unwrap().matches("shared rules").count(), 1);
    }
}
