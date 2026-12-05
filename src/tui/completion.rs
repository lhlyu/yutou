use std::{
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ignore::{WalkBuilder, WalkState};

use super::editor::{Editor, Reference};

const MAX_PATHS: usize = 50_000;
const SCAN_TIME: Duration = Duration::from_secs(2);
const MAX_RESULTS: usize = 20;
const DEFERRED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "venv",
    "vendor",
    "dist",
    "build",
];

#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub path: String,
    pub directory: bool,
    pub deferred: bool,
    folded: String,
}

impl Candidate {
    fn new(path: String, directory: bool, deferred: bool) -> Self {
        let folded = path.to_lowercase();
        Self {
            path,
            directory,
            deferred,
            folded,
        }
    }
}

enum ScanEvent {
    Paths(Vec<Candidate>),
    Error(String),
    Done(bool),
}

struct Batch {
    tx: Sender<ScanEvent>,
    paths: Vec<Candidate>,
}
impl Batch {
    fn push(&mut self, path: Candidate) {
        self.paths.push(path);
        if self.paths.len() >= 128 {
            self.flush();
        }
    }
    fn flush(&mut self) {
        if !self.paths.is_empty() {
            let _ = self
                .tx
                .send(ScanEvent::Paths(std::mem::take(&mut self.paths)));
        }
    }
}
impl Drop for Batch {
    fn drop(&mut self) {
        self.flush();
    }
}

struct Scan {
    cancel: Arc<AtomicBool>,
    rx: Receiver<ScanEvent>,
}
impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn scan(root: PathBuf, scope: PathBuf, max_paths: usize, time: Duration) -> Scan {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancelled = cancel.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        let visited = AtomicUsize::new(0);
        let truncated = AtomicBool::new(false);
        let reported_error = AtomicBool::new(false);
        let in_repository = root
            .ancestors()
            .any(|directory| directory.join(".git").exists());
        // Scoped walks must keep project ignore rules. Outside Git, do not inherit unrelated
        // ancestor .gitignore files; inside Git, honor rules up to the repository boundary.
        let walker = WalkBuilder::new(&root)
            .hidden(false)
            .follow_links(false)
            .parents(in_repository)
            .require_git(in_repository)
            .threads(1)
            .build_parallel();
        walker.run(|| {
            let mut batch = Batch {
                tx: tx.clone(),
                paths: Vec::new(),
            };
            let root = &root;
            let scope = &scope;
            let cancelled = &cancelled;
            let visited = &visited;
            let truncated = &truncated;
            let reported_error = &reported_error;
            Box::new(move |entry| {
                if cancelled.load(Ordering::Relaxed) {
                    return WalkState::Quit;
                }
                if started.elapsed() >= time {
                    truncated.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        if !reported_error.swap(true, Ordering::Relaxed) {
                            let _ = batch.tx.send(ScanEvent::Error(error.to_string()));
                        }
                        return WalkState::Continue;
                    }
                };
                let path = entry.path();
                if path.file_name().is_some_and(|name| name == ".git") {
                    return WalkState::Skip;
                }
                if !path.starts_with(scope) {
                    return if scope.starts_with(path) {
                        WalkState::Continue
                    } else {
                        WalkState::Skip
                    };
                }
                if path == root || path == scope {
                    return WalkState::Continue;
                }
                let Some(kind) = entry.file_type() else {
                    return WalkState::Continue;
                };
                if !kind.is_file() && !kind.is_dir() {
                    return WalkState::Skip;
                }
                let relative = path.strip_prefix(root).unwrap();
                let Some(relative) = relative.to_str() else {
                    return WalkState::Skip;
                };
                if relative
                    .chars()
                    .any(|ch| ch.is_control() || ch == '"' || ch == '\\')
                {
                    return WalkState::Skip;
                }
                if visited.fetch_add(1, Ordering::Relaxed) >= max_paths {
                    truncated.store(true, Ordering::Relaxed);
                    return WalkState::Quit;
                }
                let deferred = kind.is_dir()
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| DEFERRED_DIRS.contains(&name));
                batch.push(Candidate::new(
                    format!("{relative}{}", if kind.is_dir() { "/" } else { "" }),
                    kind.is_dir(),
                    deferred,
                ));
                if deferred {
                    WalkState::Skip
                } else {
                    WalkState::Continue
                }
            })
        });
        let _ = tx.send(ScanEvent::Done(truncated.load(Ordering::Relaxed)));
    });
    Scan { cancel, rx }
}

#[derive(Default)]
struct Index {
    paths: Vec<Candidate>,
    pending: Vec<Candidate>,
    scan: Option<Scan>,
    truncated: bool,
    error: Option<String>,
    initialized: bool,
}
impl Index {
    fn refresh(&mut self, root: &Path, scope: &Path) {
        self.scan = None;
        self.initialized = true;
        self.pending.clear();
        self.truncated = false;
        self.error = None;
        self.scan = Some(scan(root.into(), scope.into(), MAX_PATHS, SCAN_TIME));
    }
    fn poll(&mut self) -> bool {
        let mut changed = false;
        let mut finished = false;
        if let Some(scan) = &self.scan {
            loop {
                match scan.rx.try_recv() {
                    Ok(ScanEvent::Paths(paths)) => {
                        self.pending.extend(paths);
                        changed = true;
                    }
                    Ok(ScanEvent::Error(error)) => {
                        self.error = Some(error);
                        changed = true;
                    }
                    Ok(ScanEvent::Done(truncated)) => {
                        self.truncated = truncated;
                        finished = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        self.error = Some("文件扫描意外结束".into());
                        break;
                    }
                }
            }
        }
        if finished {
            self.paths = std::mem::take(&mut self.pending);
            self.scan = None;
        }
        changed || finished
    }
    fn paths(&self) -> &[Candidate] {
        if self.paths.is_empty() {
            &self.pending
        } else {
            &self.paths
        }
    }
    fn stop(&mut self) {
        self.scan = None;
        self.initialized = false;
        if self.paths.is_empty() {
            self.paths = std::mem::take(&mut self.pending);
        }
        self.pending.clear();
    }
}

#[derive(Default)]
pub(super) struct Completion {
    root: PathBuf,
    global: Index,
    scoped: Option<(PathBuf, Index)>,
    active: Option<Reference>,
    dismissed: Option<Reference>,
    scope: Option<PathBuf>,
    pub visible: bool,
    pub items: Vec<Candidate>,
    pub selected: usize,
    pub notice: String,
}
impl Completion {
    pub fn sync(&mut self, root: &Path, editor: &Editor, enabled: bool) -> bool {
        if self.root != root {
            *self = Self {
                root: root.into(),
                ..Self::default()
            };
        }
        let reference = enabled.then(|| editor.reference()).flatten();
        if self.dismissed != reference {
            self.dismissed = None;
        }
        let reference = reference.filter(|reference| Some(reference) != self.dismissed.as_ref());
        let was_visible = self.visible;
        self.visible = reference.is_some();
        let changed = self.active != reference;
        if !self.visible {
            if was_visible {
                self.global.stop();
                if let Some((_, index)) = &mut self.scoped {
                    index.stop();
                }
            }
            self.active = None;
            return was_visible;
        }
        let reference = reference.unwrap();
        let query = &reference.query;
        if changed {
            self.scope = scope_for(root, query);
        }
        let scope = self.scope.clone();
        if scope.is_none() {
            self.items.clear();
            self.notice = "仅支持项目内的普通相对路径".into();
            self.active = Some(reference);
            return changed || !was_visible;
        }
        let scope = scope.unwrap();
        let index = if scope == root {
            &mut self.global
        } else {
            if self.scoped.as_ref().is_none_or(|(old, _)| *old != scope) {
                self.scoped = Some((scope.clone(), Index::default()));
            }
            &mut self.scoped.as_mut().unwrap().1
        };
        if !was_visible || !index.initialized {
            index.refresh(root, &scope);
        }
        let updated = index.poll();
        if changed || updated || !was_visible {
            let selected_path = (!changed)
                .then(|| self.items.get(self.selected).map(|item| item.path.clone()))
                .flatten();
            self.items = rank(index.paths(), query);
            self.selected = selected_path
                .and_then(|path| self.items.iter().position(|item| item.path == path))
                .unwrap_or(0);
            self.notice = if index.truncated {
                "已搜索部分文件，输入目录可缩小范围".into()
            } else if let Some(error) = &index.error {
                format!("部分路径无法扫描：{error}")
            } else if index.scan.is_some() {
                "正在搜索文件…".into()
            } else if self.items.is_empty() {
                "没有匹配的文件（遵守忽略规则）".into()
            } else {
                "↑↓ 选择 · Tab/Enter 补全 · Esc 关闭".into()
            };
        }
        self.active = Some(reference);
        changed || updated || !was_visible
    }
    pub fn dismiss(&mut self, editor: &Editor) {
        self.dismissed = editor.reference();
        self.visible = false;
        self.active = None;
        self.global.stop();
        if let Some((_, index)) = &mut self.scoped {
            index.stop();
        }
    }
    pub fn key(&mut self, key: KeyEvent, editor: &mut Editor) -> bool {
        if !self.visible
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT)
        {
            return false;
        }
        match key.code {
            KeyCode::Esc => self.dismiss(editor),
            KeyCode::Up | KeyCode::Down => {
                if !self.items.is_empty() {
                    let count = self.items.len();
                    self.selected = if key.code == KeyCode::Down {
                        (self.selected + 1) % count
                    } else {
                        (self.selected + count - 1) % count
                    };
                }
            }
            KeyCode::Tab | KeyCode::Enter => {
                if let (Some(reference), Some(candidate)) =
                    (&self.active, self.items.get(self.selected))
                {
                    editor.complete_reference(reference, &candidate.path, candidate.directory);
                    self.active = None;
                }
            }
            _ => return false,
        }
        true
    }
}

fn scope_for(root: &Path, query: &str) -> Option<PathBuf> {
    if query.contains('\\') || query.chars().any(char::is_control) {
        return None;
    }
    let mut scope = root.to_path_buf();
    let prefix = query.rsplit_once('/').map_or("", |(prefix, _)| prefix);
    if Path::new(query).is_absolute()
        || Path::new(query)
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    for component in Path::new(prefix).components() {
        if component == Component::CurDir {
            continue;
        }
        scope.push(component);
        match std::fs::symlink_metadata(&scope) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(metadata) if metadata.is_symlink() => return None,
            _ => return Some(root.into()),
        }
    }
    Some(scope)
}

fn rank(paths: &[Candidate], query: &str) -> Vec<Candidate> {
    let query = Path::new(query)
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
        .to_lowercase();
    let mut matches: Vec<_> = paths
        .iter()
        .filter_map(|item| {
            let path = item.folded.trim_end_matches('/');
            let name = path.rsplit('/').next().unwrap();
            let class = if query.is_empty() || name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if path.starts_with(&query) {
                2
            } else {
                let mut needle = query.chars();
                let mut next = needle.next();
                for ch in path.chars() {
                    if next == Some(ch) {
                        next = needle.next();
                    }
                }
                if next.is_some() {
                    return None;
                }
                3
            };
            Some((
                (class, path.matches('/').count(), path.len(), &item.path),
                item,
            ))
        })
        .collect();
    if matches.len() > MAX_RESULTS {
        matches.select_nth_unstable_by(MAX_RESULTS, |a, b| a.0.cmp(&b.0));
        matches.truncate(MAX_RESULTS);
    }
    matches.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    matches.into_iter().map(|(_, item)| item.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, thread};

    fn write(root: &Path, path: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fixture").unwrap();
    }

    fn collect(scan: &Scan) -> (Vec<Candidate>, bool) {
        let mut paths = Vec::new();
        loop {
            match scan.rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                ScanEvent::Paths(batch) => paths.extend(batch),
                ScanEvent::Error(error) => panic!("{error}"),
                ScanEvent::Done(truncated) => return (paths, truncated),
            }
        }
    }

    fn settle(completion: &mut Completion, root: &Path, editor: &Editor) {
        let started = Instant::now();
        loop {
            completion.sync(root, editor, true);
            let loading = completion.global.scan.is_some()
                || completion
                    .scoped
                    .as_ref()
                    .is_some_and(|(_, index)| index.scan.is_some());
            if !loading {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn explicit_scopes_do_not_spend_their_path_budget_on_unrelated_siblings() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "chosen/only.rs");
        for i in 0..100 {
            write(dir.path(), &format!("sibling-{i}.rs"));
        }
        let (paths, truncated) = collect(&scan(
            dir.path().into(),
            dir.path().join("chosen"),
            1,
            SCAN_TIME,
        ));
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].path, "chosen/only.rs");
        assert!(!truncated);
    }

    #[test]
    fn ignore_rules_above_the_project_or_repository_do_not_hide_every_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".gitignore"), "*\n").unwrap();
        for repository in [false, true] {
            let root = dir.path().join(if repository { "repo" } else { "plain" });
            write(&root, "visible.rs");
            if repository {
                fs::create_dir(root.join(".git")).unwrap();
            }
            let (paths, _) = collect(&scan(root.clone(), root, MAX_PATHS, SCAN_TIME));
            assert!(
                paths.iter().any(|item| item.path == "visible.rs"),
                "repository={repository}"
            );
        }
    }

    #[test]
    fn cancelling_a_refresh_preserves_the_complete_cache_and_invalidates_the_round() {
        let mut index = Index {
            paths: vec![Candidate::new("complete.rs".into(), false, false)],
            pending: vec![Candidate::new("partial.rs".into(), false, false)],
            initialized: true,
            ..Index::default()
        };
        index.stop();
        assert_eq!(index.paths()[0].path, "complete.rs");
        assert!(!index.initialized);
    }

    #[test]
    fn returning_to_global_search_refreshes_it_after_a_round_started_in_a_subdirectory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/client.rs");
        let mut editor = Editor::default();
        editor.insert("@client");
        let mut completion = Completion::default();
        settle(&mut completion, root, &editor);
        completion.dismiss(&editor);
        write(root, "new.rs");
        editor = Editor::default();
        editor.insert("@src/");
        settle(&mut completion, root, &editor);
        editor = Editor::default();
        editor.insert("@new");
        settle(&mut completion, root, &editor);
        assert_eq!(completion.items.len(), 1);
        assert_eq!(completion.items[0].path, "new.rs");
    }

    #[test]
    fn starting_inside_a_repository_respects_its_parent_ignore_rules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join(".gitignore"), "secret.rs\n").unwrap();
        write(root, "nested/secret.rs");
        write(root, "nested/public.rs");
        let nested = root.join("nested");
        let (paths, _) = collect(&scan(nested.clone(), nested, MAX_PATHS, SCAN_TIME));
        assert!(paths.iter().any(|item| item.path == "public.rs"));
        assert!(!paths.iter().any(|item| item.path == "secret.rs"));
    }

    #[test]
    fn normalized_directory_queries_find_their_children() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/client.rs");
        let mut editor = Editor::default();
        editor.insert("@./src//./cl");
        let mut completion = Completion::default();
        settle(&mut completion, dir.path(), &editor);
        assert_eq!(completion.items.len(), 1);
        assert_eq!(completion.items[0].path, "src/client.rs");
    }

    #[test]
    fn scans_untracked_and_hidden_files_but_respects_nested_ignore_rules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join(".gitignore"),
            "ignored/\n*.secret\n!keep.secret\n",
        )
        .unwrap();
        fs::write(root.join(".ignore"), "other/\n").unwrap();
        for path in [
            "src/new.rs",
            ".github/ci.yml",
            "ignored/a.rs",
            "other/b.rs",
            "a.secret",
            "keep.secret",
            ".git/config",
            "src/a.secret",
            "src/local.rs",
        ] {
            write(root, path);
        }
        fs::write(root.join("src/.gitignore"), "local.rs\n").unwrap();
        let (paths, truncated) = collect(&scan(root.into(), root.into(), MAX_PATHS, SCAN_TIME));
        let paths: Vec<_> = paths.iter().map(|item| item.path.as_str()).collect();
        assert!(!truncated);
        for included in ["src/new.rs", ".github/ci.yml", "keep.secret"] {
            assert!(paths.contains(&included), "missing {included}: {paths:?}");
        }
        for excluded in [
            "ignored/",
            "ignored/a.rs",
            "other/",
            "a.secret",
            ".git/",
            "src/a.secret",
            "src/local.rs",
        ] {
            assert!(
                !paths.contains(&excluded),
                "unexpected {excluded}: {paths:?}"
            );
        }
        let (paths, _) = collect(&scan(
            root.into(),
            root.join("ignored"),
            MAX_PATHS,
            SCAN_TIME,
        ));
        assert!(
            paths.is_empty(),
            "explicit scope must not bypass ignore rules"
        );
        let (paths, _) = collect(&scan(root.into(), root.join("src"), MAX_PATHS, SCAN_TIME));
        assert!(paths.iter().any(|item| item.path == "src/new.rs"));
        assert!(
            !paths
                .iter()
                .any(|item| item.path.ends_with("local.rs") || item.path.ends_with("a.secret"))
        );
    }

    #[test]
    fn large_directories_are_entries_until_the_user_scopes_into_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "node_modules/pkg/index.js");
        write(root, "node_modules/pkg/nested/deep.js");
        write(root, "src/index.js");
        let (paths, _) = collect(&scan(root.into(), root.into(), MAX_PATHS, SCAN_TIME));
        assert!(
            paths
                .iter()
                .any(|item| item.path == "node_modules/" && item.deferred)
        );
        assert!(
            !paths
                .iter()
                .any(|item| item.path.starts_with("node_modules/pkg"))
        );
        let (paths, _) = collect(&scan(
            root.into(),
            root.join("node_modules/pkg"),
            MAX_PATHS,
            SCAN_TIME,
        ));
        assert!(
            paths
                .iter()
                .any(|item| item.path == "node_modules/pkg/index.js")
        );
        assert!(
            paths
                .iter()
                .any(|item| item.path == "node_modules/pkg/nested/deep.js")
        );
        assert!(!paths.iter().any(|item| item.path.starts_with("src/")));
        fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
        let (paths, _) = collect(&scan(
            root.into(),
            root.join("node_modules/pkg"),
            MAX_PATHS,
            SCAN_TIME,
        ));
        assert!(paths.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_unrepresentable_names_do_not_enter_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(outside.path(), "secret.rs");
        std::os::unix::fs::symlink(outside.path(), root.join("linked")).unwrap();
        for path in [
            "line\nbreak.rs",
            "quote\".rs",
            "back\\slash.rs",
            "中文 文件.rs",
        ] {
            write(root, path);
        }
        let (paths, _) = collect(&scan(root.into(), root.into(), MAX_PATHS, SCAN_TIME));
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].path, "中文 文件.rs");
        assert!(scope_for(root, "linked/secret").is_none());
    }

    #[test]
    fn budgets_bound_scans_and_report_partial_results() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..100 {
            write(dir.path(), &format!("file-{i}.rs"));
        }
        let (paths, truncated) = collect(&scan(dir.path().into(), dir.path().into(), 5, SCAN_TIME));
        assert!(truncated);
        assert!(paths.len() <= 5);
        let (paths, truncated) = collect(&scan(
            dir.path().into(),
            dir.path().into(),
            MAX_PATHS,
            Duration::ZERO,
        ));
        assert!(truncated);
        assert!(paths.is_empty());
    }

    #[test]
    fn ranking_prefers_names_then_paths_and_bounds_results() {
        let paths = vec![
            Candidate::new("src/client".into(), false, false),
            Candidate::new("client/config.rs".into(), false, false),
            Candidate::new("src/client.rs".into(), false, false),
            Candidate::new("src/cache_line_entry.rs".into(), false, false),
        ];
        let matches = rank(&paths, "CLIENT");
        assert_eq!(
            matches
                .iter()
                .map(|item| item.path.as_str())
                .collect::<Vec<_>>(),
            [
                "src/client",
                "src/client.rs",
                "client/config.rs",
                "src/cache_line_entry.rs"
            ]
        );
        let paths: Vec<_> = (0..100)
            .map(|i| Candidate::new(format!("{i:03}.rs"), false, false))
            .collect();
        let matches = rank(&paths, "");
        assert_eq!(matches.len(), MAX_RESULTS);
        assert_eq!(matches[0].path, "000.rs");
    }

    #[test]
    fn scopes_are_project_relative_and_nonexistent_prefixes_keep_the_full_query() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/provider/client.rs");
        assert_eq!(
            scope_for(dir.path(), "src/provider/cl"),
            Some(dir.path().join("src/provider"))
        );
        assert_eq!(
            scope_for(dir.path(), "./src/"),
            Some(dir.path().join("src"))
        );
        assert_eq!(scope_for(dir.path(), "missing/cl"), Some(dir.path().into()));
        for query in ["../outside/", "/tmp/", "src/../", "bad\\path"] {
            assert!(scope_for(dir.path(), query).is_none(), "{query}");
        }
    }

    #[test]
    fn acceptance_dismissal_refresh_and_root_switch_do_not_reuse_stale_results() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/client.rs");
        let mut editor = Editor::default();
        let mut completion = Completion::default();
        assert!(!completion.sync(root, &editor, true));
        assert!(completion.global.scan.is_none());
        editor.insert("@cl");
        settle(&mut completion, root, &editor);
        assert_eq!(completion.items[0].path, "src/client.rs");
        assert!(completion.key(KeyCode::Enter.into(), &mut editor));
        assert_eq!(editor.text, "@src/client.rs ");
        completion.sync(root, &editor, true);
        assert!(!completion.visible);
        assert!(!completion.key(KeyCode::Enter.into(), &mut editor));

        editor = Editor::default();
        editor.insert("@");
        settle(&mut completion, root, &editor);
        completion.key(KeyCode::Esc.into(), &mut editor);
        completion.sync(root, &editor, true);
        assert!(!completion.visible);
        assert!(completion.global.scan.is_none());
        write(root, "new.rs");
        editor.insert("new");
        settle(&mut completion, root, &editor);
        assert_eq!(completion.items[0].path, "new.rs");

        let other = tempfile::tempdir().unwrap();
        settle(&mut completion, other.path(), &editor);
        assert!(completion.items.is_empty());
        assert!(!completion.sync(other.path(), &editor, true));
        assert!(
            completion.global.scan.is_none(),
            "empty directories must not scan repeatedly"
        );
    }

    #[test]
    fn directory_acceptance_continues_completion_and_paste_stays_dismissed() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "中文 目录/文件.rs");
        let mut editor = Editor::default();
        editor.insert("@中文");
        let mut completion = Completion::default();
        settle(&mut completion, dir.path(), &editor);
        assert!(completion.items[0].directory);
        completion.key(KeyCode::Tab.into(), &mut editor);
        assert_eq!(editor.text, "@\"中文 目录/\"");
        settle(&mut completion, dir.path(), &editor);
        assert_eq!(completion.items[0].path, "中文 目录/文件.rs");
        completion.key(KeyCode::Tab.into(), &mut editor);
        assert_eq!(editor.text, "@\"中文 目录/文件.rs\" ");
        completion.sync(dir.path(), &editor, true);
        assert!(!completion.visible);

        editor = Editor::default();
        editor.paste("@中文");
        completion.dismiss(&editor);
        completion.sync(dir.path(), &editor, true);
        assert!(!completion.visible);
        editor.insert(" ");
        completion.sync(dir.path(), &editor, true);
        editor.insert("@中文");
        settle(&mut completion, dir.path(), &editor);
        assert!(completion.visible);
    }
}
