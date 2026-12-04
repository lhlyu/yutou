mod credentials;

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Api {
    #[default]
    Chat,
    Responses,
    Anthropic,
}

#[derive(Parser, Debug)]
#[command(version, about = "芋头 · A small terminal coding agent")]
pub struct Args {
    /// Run one task without the TUI; '-' reads the task from stdin
    #[arg(short = 'p', long = "print")]
    pub prompt: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    /// API base including /v1; full endpoint URLs are accepted too
    #[arg(long)]
    pub base_url: Option<String>,
    #[arg(long, value_enum)]
    pub api: Option<Api>,
    /// Environment variable containing the API key
    #[arg(long)]
    pub api_key_env: Option<String>,
    #[arg(long, default_value = ".")]
    pub cwd: PathBuf,
    /// Continue a session by ID, or the latest session in this directory
    #[arg(short = 'c', long, num_args = 0..=1, default_missing_value = "latest")]
    pub resume: Option<String>,
    #[arg(long)]
    pub config: Option<PathBuf>,
    #[arg(long)]
    pub no_stream: bool,
    #[arg(long)]
    pub max_steps: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub api: Api,
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
    pub stream: bool,
    pub reasoning_effort: Option<String>,
    pub max_steps: usize,
    pub bash_timeout: u64,
    pub request_timeout: u64,
    pub max_output_chars: usize,
    pub request_extra: serde_json::Map<String, serde_json::Value>,
    #[serde(skip)]
    pub credentials_home: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api: Api::Chat,
            base_url: "https://api.openai.com/v1".into(),
            model: String::new(),
            api_key_env: "YUTOU_API_KEY".into(),
            stream: true,
            reasoning_effort: None,
            max_steps: 100,
            bash_timeout: 120,
            request_timeout: 300,
            max_output_chars: 24_000,
            request_extra: Default::default(),
            credentials_home: None,
        }
    }
}

pub fn home() -> Result<PathBuf> {
    env::var_os("YUTOU_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".yutou")))
        .context("Set YUTOU_HOME or HOME")
}

impl Config {
    pub fn load(args: &Args) -> Result<Self> {
        let home = home()?;
        let home = if home.is_absolute() {
            home
        } else {
            env::current_dir()?.join(home)
        };
        if !home.join("config.toml").exists() {
            Self::default().save(&home)?;
        }
        let path = args
            .config
            .clone()
            .or_else(|| env::var_os("YUTOU_CONFIG").map(PathBuf::from))
            .unwrap_or(home.join("config.toml"));
        let mut cfg: Self = if path.exists() {
            toml::from_str(&fs::read_to_string(&path)?)
                .with_context(|| format!("Invalid config: {}", path.display()))?
        } else if args.config.is_some() || env::var_os("YUTOU_CONFIG").is_some() {
            bail!("Config not found: {}", path.display());
        } else {
            Self::default()
        };
        // Environment values bootstrap a new setup; saved TUI choices must survive stale exports.
        if cfg.model.trim().is_empty() {
            if let Ok(api) = env::var("YUTOU_API") {
                cfg.api = Api::from_str(&api, true).map_err(anyhow::Error::msg)?;
            }
            for (target, name) in [
                (&mut cfg.base_url, "YUTOU_BASE_URL"),
                (&mut cfg.model, "YUTOU_MODEL"),
                (&mut cfg.api_key_env, "YUTOU_API_KEY_ENV"),
            ] {
                if let Ok(value) = env::var(name) {
                    *target = value;
                }
            }
        }
        if let Some(value) = &args.base_url {
            cfg.base_url.clone_from(value);
        }
        if let Some(value) = &args.model {
            cfg.model.clone_from(value);
        }
        if let Some(value) = &args.api_key_env {
            cfg.api_key_env.clone_from(value);
        }
        if let Some(value) = args.api {
            cfg.api = value;
        }
        if let Some(value) = args.max_steps {
            cfg.max_steps = value;
        }
        if args.no_stream {
            cfg.stream = false;
        }
        cfg.credentials_home = Some(home);
        Ok(cfg)
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        self.validate_settings()?;
        crate::session::private_dir(home)?;
        crate::session::atomic_write(
            &home.join("config.toml"),
            toml::to_string_pretty(self)?.as_bytes(),
        )
    }

    pub fn thinking_label(&self) -> &str {
        self.request_extra
            .get("reasoning_effort")
            .and_then(|v| v.as_str())
            .or_else(|| {
                self.request_extra
                    .get("reasoning")
                    .and_then(|v| v.get("effort"))
                    .and_then(|v| v.as_str())
            })
            .or_else(|| {
                self.request_extra
                    .get("output_config")
                    .and_then(|v| v.get("effort"))
                    .and_then(|v| v.as_str())
            })
            .or(self.reasoning_effort.as_deref())
            .unwrap_or("default")
    }

    pub fn validate(&self) -> Result<()> {
        if self.model.trim().is_empty() {
            bail!("请用 /config 或 /model 设置模型；非交互模式也可使用 --model");
        }
        self.validate_settings()
    }

    pub fn validate_settings(&self) -> Result<()> {
        if let Some(effort) = &self.reasoning_effort {
            let levels: &[&str] = if self.api == Api::Anthropic {
                &["none", "low", "medium", "high", "max"]
            } else {
                &["none", "minimal", "low", "medium", "high", "xhigh", "max"]
            };
            if !levels.contains(&effort.as_str()) {
                bail!(
                    "思考等级可用：{}，default 使用服务默认值",
                    levels.join(", ")
                );
            }
        }
        let url = reqwest::Url::parse(&self.base_url).context("Invalid base_url")?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            bail!("base_url must be an HTTP(S) URL");
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            bail!("Put credentials in the API-key environment variable, not in base_url");
        }
        if self.max_steps == 0
            || self.request_timeout == 0
            || self.max_output_chars < 256
            || !(1..=86400).contains(&self.bash_timeout)
        {
            bail!("Check max_steps, request_timeout, bash_timeout, and max_output_chars in config");
        }
        for name in [
            "model",
            "messages",
            "input",
            "instructions",
            "system",
            "tools",
            "stream",
        ] {
            if self.request_extra.contains_key(name) {
                bail!("request_extra cannot replace {name}");
            }
        }
        Ok(())
    }
}
