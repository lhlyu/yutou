use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use tokio::{process::Command, task::JoinHandle};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::{
    config::Config,
    provider::{ModelInfo, Provider, Usage},
};

pub struct Footer {
    pub cfg: Config,
    pub cwd: PathBuf,
    pub branch: Option<String>,
    pub info: ModelInfo,
    branch_task: Option<JoinHandle<Option<String>>>,
    model_task: Option<JoinHandle<ModelInfo>>,
    last_branch: Option<Instant>,
    last_model: Option<Instant>,
}
impl Footer {
    pub fn new(cfg: &Config, cwd: &Path) -> Self {
        Self {
            cfg: cfg.clone(),
            cwd: cwd.into(),
            branch: None,
            info: ModelInfo::default(),
            branch_task: None,
            model_task: None,
            last_branch: None,
            last_model: None,
        }
    }
    pub fn sync(&mut self, cfg: &Config, cwd: &Path) {
        if self.cwd != cwd {
            if let Some(task) = self.branch_task.take() {
                task.abort();
            }
            self.cwd = cwd.into();
            self.branch = None;
            self.last_branch = None;
        }
        if self.cfg.model != cfg.model
            || self.cfg.base_url != cfg.base_url
            || self.cfg.api != cfg.api
        {
            if let Some(task) = self.model_task.take() {
                task.abort();
            }
            self.info = ModelInfo::default();
            self.last_model = None;
        }
        self.cfg = cfg.clone();
    }
    pub async fn poll(&mut self) -> bool {
        let mut changed = false;
        if self
            .branch_task
            .as_ref()
            .is_some_and(|task| task.is_finished())
        {
            let branch = self.branch_task.take().unwrap().await.unwrap_or(None);
            changed |= self.branch != branch;
            self.branch = branch;
        }
        if self
            .model_task
            .as_ref()
            .is_some_and(|task| task.is_finished())
        {
            let info = self.model_task.take().unwrap().await.unwrap_or_default();
            changed |= self.info.context_window != info.context_window;
            self.info = info;
        }
        if self.branch_task.is_none()
            && self
                .last_branch
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            let cwd = self.cwd.clone();
            self.branch_task = Some(tokio::spawn(async move { git_branch(&cwd).await }));
            self.last_branch = Some(Instant::now());
        }
        if !self.cfg.model.is_empty()
            && self.model_task.is_none()
            && self
                .last_model
                .is_none_or(|t| t.elapsed() > Duration::from_secs(30))
        {
            let cfg = self.cfg.clone();
            self.model_task = Some(tokio::spawn(async move {
                match Provider::new(&cfg) {
                    Ok(provider) => provider.model_info().await.unwrap_or_default(),
                    Err(_) => ModelInfo::default(),
                }
            }));
            self.last_model = Some(Instant::now());
        }
        changed
    }
    pub fn path_line(&self) -> String {
        let path = std::env::var_os("HOME")
            .and_then(|home| {
                self.cwd.strip_prefix(PathBuf::from(home)).ok().map(|tail| {
                    if tail.as_os_str().is_empty() {
                        "~".into()
                    } else {
                        format!("~/{}", tail.display())
                    }
                })
            })
            .unwrap_or_else(|| self.cwd.display().to_string());
        match &self.branch {
            Some(branch) => format!("{path} ({branch})"),
            None => path,
        }
    }
    pub fn stats_line(&self, usage: &Usage, width: usize) -> String {
        let left = stats(usage, self.info.context_window);
        let model = if self.cfg.model.is_empty() {
            "未配置"
        } else {
            &self.cfg.model
        };
        let thinking = shorten(&format!(" · {}", self.cfg.thinking_label()), width);
        let model = shorten(model, width.saturating_sub(thinking.width() + 3));
        let right = format!("{model}{thinking}");
        let left = shorten(&left, width.saturating_sub(right.width() + 2));
        format!(
            "{}{}{}",
            left,
            " ".repeat(width.saturating_sub(left.width() + right.width())),
            right
        )
    }
}
impl Drop for Footer {
    fn drop(&mut self) {
        if let Some(task) = self.branch_task.take() {
            task.abort();
        }
        if let Some(task) = self.model_task.take() {
            task.abort();
        }
    }
}

pub fn tokens(value: u64) -> String {
    if value >= 10_000_000 {
        format!("{:.0}M", value as f64 / 1_000_000.0)
    } else if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if value >= 10_000 {
        format!("{:.0}k", value as f64 / 1000.0)
    } else if value >= 1000 {
        format!("{:.1}k", value as f64 / 1000.0)
    } else {
        value.to_string()
    }
}
pub fn stats(usage: &Usage, window: Option<u64>) -> String {
    let input = usage.input.saturating_sub(usage.cached + usage.cache_write);
    let mut parts = vec![
        format!("↑{}", tokens(input)),
        format!("↓{}", tokens(usage.output)),
        format!("R{}", tokens(usage.cached)),
    ];
    if usage.cache_write > 0 {
        parts.push(format!("W{}", tokens(usage.cache_write)));
    }
    parts.push(if usage.last_input > 0 {
        format!(
            "CH{:.1}%",
            (usage.last_cached as f64 / usage.last_input as f64 * 100.0).min(100.0)
        )
    } else {
        "CH—".into()
    });
    parts.push(
        usage
            .cost_usd
            .map_or("$—".into(), |cost| format!("${cost:.3}")),
    );
    parts.push(match window.filter(|w| *w > 0) {
        Some(window) if usage.context_tokens > 0 => format!(
            "{:.1}%/{}",
            usage.context_tokens as f64 / window as f64 * 100.0,
            tokens(window)
        ),
        Some(window) => format!("—/{}", tokens(window)),
        None => "—/—".into(),
    });
    parts.join(" ")
}
pub fn shorten(text: &str, width: usize) -> String {
    let text = crate::tui::clean(text).replace('\n', " ");
    if text.width() <= width {
        return text;
    }
    if width == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let size = grapheme.width();
        if used + size > width - 1 {
            break;
        }
        result.push_str(grapheme);
        used += size;
    }
    result.push('…');
    result
}
async fn git_branch(cwd: &Path) -> Option<String> {
    for args in [
        &["symbolic-ref", "--quiet", "--short", "HEAD"][..],
        &["rev-parse", "--short", "HEAD"][..],
    ] {
        let mut command = Command::new("git");
        command.args(args).current_dir(cwd).kill_on_drop(true);
        let result = tokio::time::timeout(Duration::from_millis(750), command.output()).await;
        if let Ok(Ok(output)) = result
            && output.status.success()
        {
            return Some(String::from_utf8_lossy(&output.stdout).trim().to_owned());
        }
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn truncation_keeps_complete_graphemes_within_the_available_width() {
        assert_eq!(shorten("a👩‍💻xy", 4), "a👩‍💻…");
        assert_eq!(shorten("e\u{301}xyz", 2), "e\u{301}…");
        for width in 0..8 {
            let text = shorten("🇨🇳👨‍👩‍👧‍👦中文", width);
            assert!(text.width() <= width);
            assert!(!text.ends_with("\u{200d}…"));
        }
        let cfg = Config {
            model: "fake".into(),
            ..Config::default()
        };
        let footer = Footer::new(&cfg, Path::new("/tmp"));
        for width in 0..24 {
            assert!(footer.stats_line(&Usage::default(), width).width() <= width);
        }
    }

    #[test]
    fn pi_style_totals_use_uncached_input_and_latest_cache_hit_rate() {
        let usage = Usage {
            input: 36_281_000,
            output: 143_000,
            cached: 36_000_000,
            cost_usd: Some(8.348),
            last_input: 100_000,
            last_cached: 99_900,
            context_tokens: 364_000,
            ..Usage::default()
        };
        assert_eq!(
            stats(&usage, Some(1_000_000)),
            "↑281k ↓143k R36M CH99.9% $8.348 36.4%/1.0M"
        );
        assert!(stats(&Usage::default(), None).contains("$—"));
    }
    #[test]
    fn narrow_footer_keeps_model_visible_without_overflow() {
        let cfg = Config {
            model: "group/never-stuck".into(),
            reasoning_effort: Some("high".into()),
            ..Config::default()
        };
        let footer = Footer::new(&cfg, Path::new("/tmp"));
        for width in [24, 40, 80, 160] {
            let line = footer.stats_line(&Usage::default(), width);
            assert!(line.width() <= width);
            assert!(line.ends_with("high"));
        }
    }
}
