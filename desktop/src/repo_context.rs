//! Automatic active-repository context detection and safe workspace vocabulary scanning.
//!
//! Detects the active local repository root directly from focused editor/terminal metadata
//! (VS Code, Cursor, Zed, Ghostty, iTerm2, Terminal, Neovim, etc.) plus an optional path hint
//! and bounded parent-directory `.git` walk — without requiring MCP or IPC.
//!
//! Scans workspace filenames, stems, and manifest crate/package names safely with strict
//! secret/env exclusions, `.gitignore` handling, term caps (`<= 64` terms, `<= 48` chars), and
//! TTL + path caching so repeated focus checks cost `< 1 ms`.
//!
//! # Integration Hooks
//! - `desktop/src/settings.rs`:
//!   - Add `pub auto_repo_context: bool` to `Settings` (defaults to `true` or opt-in per privacy
//!     policy; strictly local with zero network calls).
//! - `desktop/src/lib.rs`:
//!   - Expose `pub mod repo_context;` and store `repo_context: repo_context::RepoContextCache` on
//!     `Cadence` (initialized via `RepoContextCache::default()`).
//! - `desktop/src/session.rs`:
//!   - In `Cadence::admit` (before `self.dictionary.bias_terms(64)`), when `self.settings.dictionary`,
//!     `self.settings.auto_repo_context`, `privacy_hit.is_none()`, and no explicit MCP workspace
//!     overlay is pinned, call `self.repo_context.refresh_for_focused_app(privacy::focused_app_info().as_ref(), None)`
//!     and pass `ctx.rules` to `self.dictionary.set_workspace_overlay(...)`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::dictionary::ReplacementRule;
use crate::privacy::ActiveAppInfo;

/// Maximum vocabulary terms and replacement rules emitted per repository.
pub const MAX_VOCAB_TERMS: usize = 64;
/// Maximum character length of a single vocabulary term.
pub const MAX_TERM_CHARS: usize = 48;
/// Maximum parent directories walked upward while searching for a `.git` root.
pub const MAX_GIT_WALK_DEPTH: usize = 16;
/// Maximum files inspected when scanning a workspace.
pub const MAX_SCAN_FILES: usize = 2_000;
/// Maximum directory recursion depth for the fallback walker.
pub const MAX_SCAN_DEPTH: usize = 10;
/// Maximum manifest size (`Cargo.toml`, `package.json`, `pyproject.toml`) read for package names.
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
/// Default cache TTL before a repo context is rescanned.
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(60);

const MAX_CACHED_REPOS: usize = 8;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    ".idea",
    ".vscode",
    ".gradle",
    "vendor",
    "pods",
    "deriveddata",
    "out",
    ".turbo",
    ".ssh",
    ".aws",
    ".gnupg",
    "secrets",
];

const SECRET_EXTENSIONS: &[&str] = &[
    "env", "pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "gpg", "asc", "age", "sops",
    "crt", "cer", "der", "secret",
];

const SECRET_NAME_MARKERS: &[&str] = &[
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
    "authorized_keys",
    "known_hosts",
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".htpasswd",
    ".pgpass",
    ".my.cnf",
    "credentials",
    "secret",
    "access_token",
    "auth_token",
    "refresh_token",
    "api_token",
    "bearer_token",
    ".token",
    "token.json",
    "tokens.json",
    "token.txt",
    "tokens.toml",
    "apikey",
    "api_key",
    "private_key",
    "master.key",
    "service-account",
    "service_account",
    "kubeconfig",
    "dockerconfigjson",
    "passwd",
    "shadow",
    ".vault",
    "vault_pass",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorKind {
    VsCodeFamily,
    Zed,
    Terminal,
    Neovim,
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowHint {
    pub editor: Option<EditorKind>,
    pub path_candidates: Vec<PathBuf>,
    pub workspace_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoContext {
    pub repo_root: PathBuf,
    pub repo_name: String,
    pub terms: Vec<String>,
    pub rules: Vec<ReplacementRule>,
    pub scanned_files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshResult {
    pub context: RepoContext,
    pub from_cache: bool,
}

/// Classifies editor/terminal apps from `ActiveAppInfo` metadata.
pub fn classify_editor(info: &ActiveAppInfo) -> EditorKind {
    let id = info.app_id.as_deref().unwrap_or("").to_ascii_lowercase();
    let name = info.app_name.as_deref().unwrap_or("").to_ascii_lowercase();
    let title = info.window_title.as_deref().unwrap_or("").to_ascii_lowercase();

    if id.contains("vscode")
        || id.contains("com.todesktop.230313mzl4w4u92") // Cursor bundle id
        || id.contains("cursor")
        || id.contains("vscodium")
        || id.contains("windsurf")
        || name.contains("visual studio code")
        || name == "code"
        || name.contains("cursor")
        || name.contains("vscodium")
        || name.contains("windsurf")
        || title.ends_with("visual studio code")
        || title.ends_with("— cursor")
        || title.ends_with("- cursor")
    {
        return EditorKind::VsCodeFamily;
    }

    if id.contains("dev.zed") || name == "zed" || name.starts_with("zed ") {
        return EditorKind::Zed;
    }

    if id.contains("neovide")
        || id.contains("macvim")
        || name.contains("neovim")
        || name.contains("neovide")
        || name == "nvim"
        || title.ends_with("- nvim")
        || title.ends_with("- vim")
    {
        return EditorKind::Neovim;
    }

    if id.contains("ghostty")
        || id.contains("iterm")
        || id.contains("com.apple.terminal")
        || id.contains("wezterm")
        || id.contains("alacritty")
        || id.contains("kitty")
        || id.contains("konsole")
        || id.contains("gnome-terminal")
        || id.contains("warp")
        || name.contains("ghostty")
        || name.contains("iterm")
        || name.contains("terminal")
        || name.contains("wezterm")
        || name.contains("alacritty")
        || name.contains("kitty")
        || name.contains("konsole")
        || name.contains("warp")
    {
        return EditorKind::Terminal;
    }

    EditorKind::Other
}

/// Extracts path candidates and workspace folder names from focused editor/terminal metadata.
pub fn parse_window_context(info: &ActiveAppInfo, home_dir: Option<&Path>) -> Option<WindowHint> {
    let title = info.window_title.as_deref()?.trim();
    if title.is_empty() {
        return None;
    }
    let editor = classify_editor(info);

    // Remote SSH/WSL/Container windows refer to paths on another host; never map them locally.
    if title.contains("[SSH:") || title.contains("[WSL:") || title.contains("[Dev Container") {
        return None;
    }

    let mut path_candidates = extract_paths_from_text(title, home_dir);
    let mut workspace_name = None;

    match editor {
        EditorKind::VsCodeFamily => {
            let parts = split_title_segments(title);
            let stripped = strip_app_suffix(&parts, &["visual studio code", "code", "cursor", "vscodium", "windsurf"]);
            if stripped.len() >= 2 {
                // "file.rs — repo — Cursor" -> workspace is the last segment after stripping app name.
                let ws = clean_workspace_token(stripped[stripped.len() - 1]);
                if let Some(p) = parse_single_path(&ws, home_dir) {
                    push_unique_path(&mut path_candidates, p);
                } else if is_valid_workspace_name(&ws) {
                    workspace_name = Some(ws);
                }
            } else if stripped.len() == 1 {
                let ws = clean_workspace_token(stripped[0]);
                if let Some(p) = parse_single_path(&ws, home_dir) {
                    push_unique_path(&mut path_candidates, p);
                } else if is_valid_workspace_name(&ws) && !looks_like_filename(&ws) {
                    workspace_name = Some(ws);
                }
            }
        }
        EditorKind::Zed => {
            let parts = split_title_segments(title);
            let stripped = strip_app_suffix(&parts, &["zed"]);
            if let Some(first) = stripped.first() {
                let ws = clean_workspace_token(first);
                if let Some(p) = parse_single_path(&ws, home_dir) {
                    push_unique_path(&mut path_candidates, p);
                } else if is_valid_workspace_name(&ws) && !looks_like_filename(&ws) {
                    workspace_name = Some(ws);
                }
            }
        }
        EditorKind::Neovim => {
            // Formats: "lib.rs (~/Projects/cadence/src) - NVIM" or "nvim /path/to/file.rs"
            if let Some(paren_path) = extract_parenthesized_path(title, home_dir) {
                push_unique_path(&mut path_candidates, paren_path);
            }
        }
        EditorKind::Terminal => {
            // Formats: "user@host: ~/Projects/cadence", "zsh — ~/Projects/cadence", "cadence — zsh"
            if let Some((_, after_colon)) = title.split_once(':') {
                let trimmed = after_colon.trim();
                if let Some(p) = parse_single_path(trimmed, home_dir) {
                    push_unique_path(&mut path_candidates, p);
                }
            }
            if path_candidates.is_empty() {
                let parts = split_title_segments(title);
                for seg in &parts {
                    let cleaned = clean_workspace_token(seg);
                    if let Some(p) = parse_single_path(&cleaned, home_dir) {
                        push_unique_path(&mut path_candidates, p);
                    }
                }
                if path_candidates.is_empty() && parts.len() >= 2 {
                    let first = clean_workspace_token(parts[0]);
                    if is_valid_workspace_name(&first) && !is_shell_name(&first) {
                        workspace_name = Some(first);
                    }
                }
            }
        }
        EditorKind::Other => {
            if let Some(paren_path) = extract_parenthesized_path(title, home_dir) {
                push_unique_path(&mut path_candidates, paren_path);
            }
        }
    }

    if path_candidates.is_empty() && workspace_name.is_none() {
        return None;
    }

    Some(WindowHint {
        editor: Some(editor),
        path_candidates,
        workspace_name,
    })
}

/// Walks parent directories up to `MAX_GIT_WALK_DEPTH` looking for a `.git` dir or worktree file.
pub fn find_git_root(start: &Path) -> Option<PathBuf> {
    find_git_root_bounded(start, MAX_GIT_WALK_DEPTH)
}

/// Bounded parent-directory walk looking for `.git` (directory or file for worktrees).
pub fn find_git_root_bounded(start: &Path, max_depth: usize) -> Option<PathBuf> {
    let mut current = if start.is_file() {
        start.parent()?.to_path_buf()
    } else if start.is_dir() {
        start.to_path_buf()
    } else {
        return None;
    };

    for _ in 0..=max_depth {
        let dot_git = current.join(".git");
        if dot_git.is_dir() || dot_git.is_file() {
            return Some(std::fs::canonicalize(&current).unwrap_or(current));
        }
        if !current.pop() {
            break;
        }
    }
    None
}

/// Detects the active local git repository root from an optional path hint and focused app metadata.
pub fn detect_repo_root(
    info: Option<&ActiveAppInfo>,
    path_hint: Option<&Path>,
    search_roots: &[PathBuf],
    home_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(hint) = path_hint {
        let expanded = expand_tilde(hint, home_dir);
        if let Some(root) = find_git_root(&expanded) {
            return Some(root);
        }
    }

    let info = info?;
    let parsed = parse_window_context(info, home_dir)?;

    for candidate in &parsed.path_candidates {
        if let Some(root) = find_git_root(candidate) {
            return Some(root);
        }
    }

    if let Some(ws_name) = &parsed.workspace_name {
        if let Some(root) = find_workspace_in_roots(ws_name, search_roots) {
            return Some(root);
        }
    }

    None
}

fn find_workspace_in_roots(name: &str, search_roots: &[PathBuf]) -> Option<PathBuf> {
    if !is_valid_workspace_name(name) {
        return None;
    }
    // Direct child check first (<search_root>/<name>), then one level nested (<search_root>/*/<name>).
    for base in search_roots {
        if !base.is_dir() {
            continue;
        }
        let direct = base.join(name);
        if direct.is_dir() {
            if let Some(root) = find_git_root_bounded(&direct, 2) {
                return Some(root);
            }
        }
    }
    for base in search_roots {
        let Ok(entries) = std::fs::read_dir(base) else {
            continue;
        };
        for entry in entries.flatten().take(64) {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let nested = p.join(name);
            if nested.is_dir() {
                if let Some(root) = find_git_root_bounded(&nested, 2) {
                    return Some(root);
                }
            }
        }
    }
    None
}

/// Default local workspace search folders under `home_dir` (never scans root or system folders).
pub fn default_search_roots(home_dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(home) = home_dir else {
        return Vec::new();
    };
    [
        "Projects",
        "Desktop/Projects",
        "Code",
        "code",
        "src",
        "dev",
        "workspace",
        "repos",
        "git",
        "Documents",
    ]
    .into_iter()
    .map(|rel| home.join(rel))
    .filter(|p| p.is_dir())
    .collect()
}

/// Returns `true` if `path` looks like an environment, credential, key, or secret file/folder.
pub fn is_secret_path(path: &Path) -> bool {
    for comp in path.components() {
        let Component::Normal(os) = comp else {
            continue;
        };
        let Some(name) = os.to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), ".ssh" | ".aws" | ".gnupg" | "secrets") {
            return true;
        }
        if lower == ".env" || lower.starts_with(".env.") || lower.ends_with(".env") {
            return true;
        }
        if SECRET_NAME_MARKERS.iter().any(|m| lower.contains(m)) {
            return true;
        }
        if let Some(ext) = Path::new(&lower).extension().and_then(|e| e.to_str()) {
            if SECRET_EXTENSIONS.contains(&ext) {
                return true;
            }
        }
    }
    false
}

/// Safely scans `repo_root` locally and produces bounded vocabulary terms and replacement rules.
pub fn scan_repo_context(repo_root: &Path) -> anyhow::Result<RepoContext> {
    if !repo_root.is_dir() {
        anyhow::bail!("repository root is not a directory: {}", repo_root.display());
    }
    let canonical = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    let repo_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace")
        .to_string();

    let rel_files = collect_safe_files(&canonical)?;
    let scanned_files = rel_files.len();

    let mut priority_terms: Vec<String> = Vec::new();
    let mut rules_map: BTreeMap<String, Vec<String>> = BTreeMap::new();

    if is_valid_term(&repo_name) {
        priority_terms.push(repo_name.clone());
        add_identifier_aliases(&mut rules_map, &repo_name);
    }

    for rel in &rel_files {
        let Some(name) = rel.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if matches!(name, "Cargo.toml" | "package.json" | "pyproject.toml") {
            if let Some(pkg) = extract_manifest_package_name(&canonical.join(rel), name) {
                if is_valid_term(&pkg) {
                    priority_terms.push(pkg.clone());
                    add_identifier_aliases(&mut rules_map, &pkg);
                }
                if let Some(unscoped) = pkg.strip_prefix('@').and_then(|s| s.split('/').nth(1)) {
                    if is_valid_term(unscoped) {
                        priority_terms.push(unscoped.to_string());
                        add_identifier_aliases(&mut rules_map, unscoped);
                    }
                }
            }
        }
        add_filename_and_stem_aliases(&mut rules_map, name);
    }

    let mut terms = Vec::with_capacity(MAX_VOCAB_TERMS);
    let mut seen_terms: HashSet<String> = HashSet::with_capacity(MAX_VOCAB_TERMS);

    // 1. Repo & manifest package names first.
    for term in priority_terms {
        push_term_capped(&mut terms, &mut seen_terms, &term);
        if terms.len() >= MAX_VOCAB_TERMS {
            break;
        }
    }

    // 2. Multi-word identifiers / stems before plain filenames.
    for target in rules_map.keys() {
        if terms.len() >= MAX_VOCAB_TERMS {
            break;
        }
        if !target.contains('.') {
            push_term_capped(&mut terms, &mut seen_terms, target);
        }
    }
    for target in rules_map.keys() {
        if terms.len() >= MAX_VOCAB_TERMS {
            break;
        }
        push_term_capped(&mut terms, &mut seen_terms, target);
    }

    // Build capped replacement rules aligned with `terms` priority.
    let mut rules = Vec::with_capacity(MAX_VOCAB_TERMS);
    let mut added_targets: HashSet<String> = HashSet::with_capacity(MAX_VOCAB_TERMS);
    for term in &terms {
        if rules.len() >= MAX_VOCAB_TERMS {
            break;
        }
        if let Some(aliases) = rules_map.get(term) {
            if !aliases.is_empty() && added_targets.insert(term.to_ascii_lowercase()) {
                rules.push(ReplacementRule {
                    from: aliases.clone(),
                    to: term.clone(),
                    case_sensitive: false,
                });
            }
        }
    }
    for (target, aliases) in rules_map {
        if rules.len() >= MAX_VOCAB_TERMS {
            break;
        }
        if !aliases.is_empty()
            && is_valid_term(&target)
            && added_targets.insert(target.to_ascii_lowercase())
        {
            rules.push(ReplacementRule {
                from: aliases,
                to: target,
                case_sensitive: false,
            });
        }
    }

    Ok(RepoContext {
        repo_root: canonical,
        repo_name,
        terms,
        rules,
        scanned_files,
    })
}

/// TTL + path cache for active repository detection and workspace vocabulary scanning.
pub struct RepoContextCache {
    ttl: Duration,
    home_dir: Option<PathBuf>,
    search_roots: Vec<PathBuf>,
    entries: HashMap<PathBuf, CachedRepo>,
    last_focus: Option<CachedFocus>,
    cache_hits: u64,
    scans: u64,
}

struct CachedRepo {
    context: RepoContext,
    scanned_at: Instant,
}

#[derive(Clone, PartialEq, Eq)]
struct FocusKey {
    app_id: Option<String>,
    app_name: Option<String>,
    window_title: Option<String>,
    path_hint: Option<PathBuf>,
}

struct CachedFocus {
    key: FocusKey,
    repo_root: Option<PathBuf>,
    resolved_at: Instant,
}

impl Default for RepoContextCache {
    fn default() -> Self {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        let search_roots = default_search_roots(home.as_deref());
        Self::new(DEFAULT_CACHE_TTL, home, search_roots)
    }
}

impl RepoContextCache {
    pub fn new(ttl: Duration, home_dir: Option<PathBuf>, search_roots: Vec<PathBuf>) -> Self {
        Self {
            ttl,
            home_dir,
            search_roots,
            entries: HashMap::new(),
            last_focus: None,
            cache_hits: 0,
            scans: 0,
        }
    }

    pub fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    pub fn scans(&self) -> u64 {
        self.scans
    }

    pub fn invalidate(&mut self, repo_root: &Path) {
        let key = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
        self.entries.remove(&key);
        if self
            .last_focus
            .as_ref()
            .and_then(|f| f.repo_root.as_ref())
            .is_some_and(|r| r == &key)
        {
            self.last_focus = None;
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.last_focus = None;
    }

    /// Resolves the focused app's repo context using the TTL + path cache.
    pub fn refresh_for_focused_app(
        &mut self,
        info: Option<&ActiveAppInfo>,
        path_hint: Option<&Path>,
    ) -> Option<RefreshResult> {
        self.refresh_at(info, path_hint, Instant::now())
    }

    /// Deterministic clock-injected refresh helper for fast unit tests.
    pub fn refresh_at(
        &mut self,
        info: Option<&ActiveAppInfo>,
        path_hint: Option<&Path>,
        now: Instant,
    ) -> Option<RefreshResult> {
        let focus_key = FocusKey {
            app_id: info.and_then(|i| i.app_id.clone()),
            app_name: info.and_then(|i| i.app_name.clone()),
            window_title: info.and_then(|i| i.window_title.clone()),
            path_hint: path_hint.map(Path::to_path_buf),
        };

        let repo_root = if let Some(cached) = &self.last_focus {
            if cached.key == focus_key && now.saturating_duration_since(cached.resolved_at) < self.ttl {
                cached.repo_root.clone()
            } else {
                let detected = detect_repo_root(
                    info,
                    path_hint,
                    &self.search_roots,
                    self.home_dir.as_deref(),
                );
                self.last_focus = Some(CachedFocus {
                    key: focus_key,
                    repo_root: detected.clone(),
                    resolved_at: now,
                });
                detected
            }
        } else {
            let detected = detect_repo_root(
                info,
                path_hint,
                &self.search_roots,
                self.home_dir.as_deref(),
            );
            self.last_focus = Some(CachedFocus {
                key: focus_key,
                repo_root: detected.clone(),
                resolved_at: now,
            });
            detected
        }?;

        if let Some(entry) = self.entries.get(&repo_root) {
            if now.saturating_duration_since(entry.scanned_at) < self.ttl {
                self.cache_hits += 1;
                return Some(RefreshResult {
                    context: entry.context.clone(),
                    from_cache: true,
                });
            }
        }

        let context = scan_repo_context(&repo_root).ok()?;
        self.scans += 1;
        if self.entries.len() >= MAX_CACHED_REPOS && !self.entries.contains_key(&repo_root) {
            if let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.scanned_at)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(
            repo_root,
            CachedRepo {
                context: context.clone(),
                scanned_at: now,
            },
        );
        Some(RefreshResult {
            context,
            from_cache: false,
        })
    }
}

fn collect_safe_files(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    if let Some(git_files) = try_git_ls_files(root) {
        if !git_files.is_empty() {
            return Ok(git_files);
        }
    }
    let mut files = Vec::new();
    let ignore_rules = load_gitignore_patterns(root);
    walk_bounded(root, root, 0, &ignore_rules, &mut files)?;
    Ok(files)
}

fn try_git_ls_files(root: &Path) -> Option<Vec<PathBuf>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let mut files = Vec::new();
    for entry in output.stdout.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Ok(s) = std::str::from_utf8(entry) else {
            continue;
        };
        let rel = PathBuf::from(s);
        if should_skip_dir_component(&rel) || is_secret_path(&rel) {
            continue;
        }
        files.push(rel);
        if files.len() >= MAX_SCAN_FILES {
            break;
        }
    }
    Some(files)
}

#[derive(Clone, Debug)]
struct IgnorePattern {
    raw: String,
    dir_only: bool,
    anchored: bool,
}

fn load_gitignore_patterns(dir: &Path) -> Vec<IgnorePattern> {
    let path = dir.join(".gitignore");
    let Ok(meta) = std::fs::metadata(&path) else {
        return Vec::new();
    };
    if meta.len() > MAX_MANIFEST_BYTES {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };

    let mut patterns = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        let dir_only = trimmed.ends_with('/');
        let without_trailing = trimmed.trim_end_matches('/');
        let anchored = without_trailing.starts_with('/') || without_trailing.contains('/');
        let cleaned = without_trailing.trim_start_matches('/');
        if !cleaned.is_empty() {
            patterns.push(IgnorePattern {
                raw: cleaned.to_string(),
                dir_only,
                anchored,
            });
        }
    }
    patterns
}

fn matches_gitignore(rel: &Path, is_dir: bool, patterns: &[IgnorePattern]) -> bool {
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let name = rel.file_name().and_then(|n| n.to_str()).unwrap_or("");
    for pat in patterns {
        if pat.dir_only && !is_dir {
            continue;
        }
        if pat.anchored {
            if simple_glob_match(&pat.raw, &rel_str) {
                return true;
            }
        } else if simple_glob_match(&pat.raw, name) || simple_glob_match(&pat.raw, &rel_str) {
            return true;
        }
    }
    false
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') && !pattern.contains('?') {
        return pattern == text;
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn walk_bounded(
    root: &Path,
    dir: &Path,
    depth: usize,
    ignore_rules: &[IgnorePattern],
    out: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    if out.len() >= MAX_SCAN_FILES || depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        if out.len() >= MAX_SCAN_FILES {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let is_dir = meta.is_dir();
        if should_skip_dir_component(rel)
            || is_secret_path(rel)
            || matches_gitignore(rel, is_dir, ignore_rules)
        {
            continue;
        }
        if is_dir {
            walk_bounded(root, &path, depth + 1, ignore_rules, out)?;
        } else if meta.is_file() {
            out.push(rel.to_path_buf());
        }
    }
    Ok(())
}

fn should_skip_dir_component(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|name| SKIP_DIRS.contains(&name.to_ascii_lowercase().as_str()))
    })
}

fn is_valid_term(term: &str) -> bool {
    let trimmed = term.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= MAX_TERM_CHARS
        && !trimmed.chars().any(char::is_control)
}

fn push_term_capped(terms: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    if terms.len() >= MAX_VOCAB_TERMS {
        return;
    }
    let trimmed = raw.trim();
    if !is_valid_term(trimmed) {
        return;
    }
    if seen.insert(trimmed.to_ascii_lowercase()) {
        terms.push(trimmed.to_string());
    }
}

fn add_filename_and_stem_aliases(rules: &mut BTreeMap<String, Vec<String>>, filename: &str) {
    if filename.is_empty() || (filename.starts_with('.') && !filename[1..].contains('.')) {
        return;
    }
    let path = Path::new(filename);
    if let (Some(stem), Some(ext)) = (
        path.file_stem().and_then(|s| s.to_str()),
        path.extension().and_then(|e| e.to_str()),
    ) {
        if !stem.is_empty() && !ext.is_empty() {
            let stem_words = split_identifier_words(stem);
            if !stem_words.is_empty() && is_valid_term(filename) {
                let stem_spoken = stem_words.join(" ");
                let ext_lower = ext.to_ascii_lowercase();
                push_alias(rules, filename, format!("{stem_spoken} dot {ext_lower}"));
                if (2..=4).contains(&ext_lower.len())
                    && ext_lower.chars().all(|c| c.is_ascii_alphabetic())
                {
                    let spelled = ext_lower
                        .chars()
                        .map(|c| c.to_string())
                        .collect::<Vec<_>>()
                        .join(" ");
                    push_alias(rules, filename, format!("{stem_spoken} dot {spelled}"));
                }
            }
            add_identifier_aliases(rules, stem);
            return;
        }
    }
    add_identifier_aliases(rules, filename);
}

fn add_identifier_aliases(rules: &mut BTreeMap<String, Vec<String>>, ident: &str) {
    if !is_valid_term(ident) {
        return;
    }
    let words = split_identifier_words(ident);
    if words.len() >= 2 {
        push_alias(rules, ident, words.join(" "));
    }
}

fn push_alias(rules: &mut BTreeMap<String, Vec<String>>, target: &str, alias: String) {
    let alias = alias.trim().to_string();
    if alias.is_empty() || alias == target || !is_valid_term(target) {
        return;
    }
    let entry = rules.entry(target.to_string()).or_default();
    if !entry.contains(&alias) {
        entry.push(alias);
    }
}

fn extract_manifest_package_name(full_path: &Path, filename: &str) -> Option<String> {
    let meta = std::fs::metadata(full_path).ok()?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let raw = std::fs::read_to_string(full_path).ok()?;
    match filename {
        "Cargo.toml" => toml::from_str::<toml::Value>(&raw).ok().and_then(|v| {
            v.get("package")?
                .get("name")?
                .as_str()
                .map(|s| s.trim().to_string())
        }),
        "pyproject.toml" => toml::from_str::<toml::Value>(&raw).ok().and_then(|v| {
            v.get("project")
                .and_then(|p| p.get("name"))
                .or_else(|| {
                    v.get("tool")
                        .and_then(|t| t.get("poetry"))
                        .and_then(|p| p.get("name"))
                })
                .and_then(|n| n.as_str())
                .map(|s| s.trim().to_string())
        }),
        "package.json" => serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v.get("name")?.as_str().map(|s| s.trim().to_string())),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

/// Splits `cadence-notch`, `snake_case`, `CamelCase`, and `HTTPServer` into lowercase spoken words.
pub fn split_identifier_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    for segment in input.split(|c: char| !c.is_alphanumeric()) {
        if segment.is_empty() {
            continue;
        }
        let chars: Vec<char> = segment.chars().collect();
        let mut start = 0usize;
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let curr = chars[i];
            let next = chars.get(i + 1).copied();
            let boundary = (prev.is_lowercase() || prev.is_ascii_digit()) && curr.is_uppercase()
                || prev.is_uppercase()
                    && curr.is_uppercase()
                    && next.is_some_and(|n| n.is_lowercase());
            if boundary {
                let piece: String = chars[start..i].iter().collect();
                words.push(piece.to_lowercase());
                start = i;
            }
        }
        let tail: String = chars[start..].iter().collect();
        if !tail.is_empty() {
            words.push(tail.to_lowercase());
        }
    }
    words
}

fn split_title_segments(title: &str) -> Vec<&str> {
    // Split on common editor/terminal separators: " — ", " – ", " - ", " | ".
    let mut parts = Vec::new();
    let mut start = 0usize;
    let bytes = title.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &title[i..];
        let sep_len = if rest.starts_with(" \u{2014} ") {
            " \u{2014} ".len()
        } else if rest.starts_with(" \u{2013} ") {
            " \u{2013} ".len()
        } else if rest.starts_with(" - ") {
            3
        } else if rest.starts_with(" | ") {
            3
        } else {
            0
        };
        if sep_len > 0 {
            let seg = title[start..i].trim();
            if !seg.is_empty() {
                parts.push(seg);
            }
            i += sep_len;
            start = i;
        } else {
            let ch_len = rest.chars().next().map(char::len_utf8).unwrap_or(1);
            i += ch_len;
        }
    }
    let tail = title[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn strip_app_suffix<'a>(parts: &[&'a str], apps: &[&str]) -> Vec<&'a str> {
    let mut out = parts.to_vec();
    while let Some(last) = out.last() {
        let lc = last.trim().to_ascii_lowercase();
        if apps.iter().any(|a| lc == *a || lc.ends_with(a)) {
            out.pop();
        } else {
            break;
        }
    }
    out
}

fn clean_workspace_token(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches(['●', '•', '*', '▶', '→'])
        .trim();
    // Strip trailing "(Workspace)" annotations added by VS Code.
    let without_ws = trimmed
        .strip_suffix("(Workspace)")
        .unwrap_or(trimmed)
        .trim();
    without_ws.to_string()
}

fn is_valid_workspace_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.chars().any(char::is_control)
}

fn looks_like_filename(token: &str) -> bool {
    let Some((stem, ext)) = token.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && (1..=6).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
}

fn is_shell_name(token: &str) -> bool {
    let stripped = token.trim().trim_start_matches('-').to_ascii_lowercase();
    matches!(
        stripped.as_str(),
        "zsh" | "bash" | "fish" | "sh" | "pwsh" | "powershell" | "cmd" | "tmux" | "screen"
    )
}

fn extract_parenthesized_path(title: &str, home_dir: Option<&Path>) -> Option<PathBuf> {
    let open = title.rfind('(')?;
    let close = title[open..].find(')')? + open;
    let inner = title[open + 1..close].trim();
    parse_single_path(inner, home_dir)
}

fn extract_paths_from_text(title: &str, home_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = parse_single_path(title, home_dir) {
        push_unique_path(&mut out, p);
    }
    if let Some(p) = extract_parenthesized_path(title, home_dir) {
        push_unique_path(&mut out, p);
    }
    for seg in split_title_segments(title) {
        if let Some(p) = parse_single_path(&clean_workspace_token(seg), home_dir) {
            push_unique_path(&mut out, p);
        }
    }
    for token in title.split_whitespace() {
        let trimmed = token.trim_matches(['(', ')', '[', ']', '"', '\'', ',', ';']);
        if let Some(p) = parse_single_path(trimmed, home_dir) {
            push_unique_path(&mut out, p);
        }
    }
    out
}

fn parse_single_path(raw: &str, home_dir: Option<&Path>) -> Option<PathBuf> {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(char::is_control) {
        return None;
    }
    // Unix absolute path or home-relative path.
    if s.starts_with("~/") || s == "~" {
        return Some(expand_tilde(Path::new(s), home_dir));
    }
    if s.starts_with('/') && s.len() > 1 && !s.starts_with("//") {
        return Some(PathBuf::from(s));
    }
    // Windows drive path like C:\Users\alice\repo or C:/Users/alice/repo.
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return Some(PathBuf::from(s));
    }
    None
}

fn expand_tilde(path: &Path, home_dir: Option<&Path>) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(home) = home_dir else {
        return path.to_path_buf();
    };
    if s == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = s.strip_prefix("~/") {
        return home.join(rest);
    }
    path.to_path_buf()
}

fn push_unique_path(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(prefix: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "cad-repo-ctx-{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_editor_and_terminal_window_titles() {
        let home = PathBuf::from("/Users/alice");

        // Cursor / VS Code
        let cursor = ActiveAppInfo {
            app_id: Some("com.todesktop.230313mzl4w4u92".into()),
            app_name: Some("Cursor".into()),
            window_title: Some("● session.rs — cadence — Cursor".into()),
            is_secure_field: false,
        };
        let hint = parse_window_context(&cursor, Some(&home)).unwrap();
        assert_eq!(hint.editor, Some(EditorKind::VsCodeFamily));
        assert_eq!(hint.workspace_name.as_deref(), Some("cadence"));

        // Zed
        let zed = ActiveAppInfo {
            app_id: Some("dev.zed.Zed".into()),
            app_name: Some("Zed".into()),
            window_title: Some("cadence — lib.rs".into()),
            is_secure_field: false,
        };
        let hint = parse_window_context(&zed, Some(&home)).unwrap();
        assert_eq!(hint.editor, Some(EditorKind::Zed));
        assert_eq!(hint.workspace_name.as_deref(), Some("cadence"));

        // Ghostty / iTerm2 / Terminal with ~ path
        let ghostty = ActiveAppInfo {
            app_id: Some("com.mitchellh.ghostty".into()),
            app_name: Some("Ghostty".into()),
            window_title: Some("alice@mac: ~/Desktop/Projects/cadence".into()),
            is_secure_field: false,
        };
        let hint = parse_window_context(&ghostty, Some(&home)).unwrap();
        assert_eq!(hint.editor, Some(EditorKind::Terminal));
        assert!(hint
            .path_candidates
            .contains(&PathBuf::from("/Users/alice/Desktop/Projects/cadence")));

        // Neovim parenthesized path
        let nvim = ActiveAppInfo {
            app_id: Some("com.neovide.neovide".into()),
            app_name: Some("Neovide".into()),
            window_title: Some("repo_context.rs (~/Desktop/Projects/cadence/desktop/src) - NVIM".into()),
            is_secure_field: false,
        };
        let hint = parse_window_context(&nvim, Some(&home)).unwrap();
        assert_eq!(hint.editor, Some(EditorKind::Neovim));
        assert!(hint
            .path_candidates
            .contains(&PathBuf::from("/Users/alice/Desktop/Projects/cadence/desktop/src")));

        // Remote SSH VS Code window must be ignored
        let ssh = ActiveAppInfo {
            app_id: Some("com.microsoft.VSCode".into()),
            app_name: Some("Code".into()),
            window_title: Some("[SSH: prod] main.rs — backend — Visual Studio Code".into()),
            is_secure_field: false,
        };
        assert!(parse_window_context(&ssh, Some(&home)).is_none());
    }

    #[test]
    fn walks_up_to_git_root_with_bounded_depth_and_supports_worktrees() {
        let base = temp_dir("gitwalk");
        let repo = base.join("my-repo");
        let deep = repo.join("a/b/c/d");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&deep).unwrap();
        let file = deep.join("lib.rs");
        std::fs::write(&file, "").unwrap();

        let canonical_repo = std::fs::canonicalize(&repo).unwrap();
        assert_eq!(find_git_root(&file), Some(canonical_repo.clone()));
        // Depth bound smaller than distance returns None.
        assert_eq!(find_git_root_bounded(&deep, 2), None);
        assert_eq!(find_git_root_bounded(&deep, 4), Some(canonical_repo));

        // Worktree `.git` file (not directory) is also recognized.
        let wt = base.join("my-worktree");
        let wt_sub = wt.join("src");
        std::fs::create_dir_all(&wt_sub).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../my-repo/.git/worktrees/wt\n").unwrap();
        let canonical_wt = std::fs::canonicalize(&wt).unwrap();
        assert_eq!(find_git_root(&wt_sub), Some(canonical_wt));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn excludes_secrets_ignored_dirs_and_gitignore_entries() {
        let repo = temp_dir("secrets");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(repo.join("target/debug")).unwrap();
        std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(repo.join("generated")).unwrap();
        std::fs::create_dir_all(repo.join("secrets")).unwrap();

        std::fs::write(repo.join(".gitignore"), "generated/\n*.log\n").unwrap();
        std::fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"cadence-audio\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/repo_context.rs"), "").unwrap();
        std::fs::write(repo.join("src/CamelCaseHelper.ts"), "").unwrap();
        std::fs::write(repo.join("src/bpe_tokenizer.rs"), "").unwrap();

        // Excluded files:
        std::fs::write(repo.join(".env"), "SECRET=1").unwrap();
        std::fs::write(repo.join(".env.local"), "SECRET=2").unwrap();
        std::fs::write(repo.join("prod.env"), "SECRET=3").unwrap();
        std::fs::write(repo.join("src/api_key_vault.json"), "{}").unwrap();
        std::fs::write(repo.join("src/auth_token.json"), "{}").unwrap();
        std::fs::write(repo.join("src/tls_cert.pem"), "").unwrap();
        std::fs::write(repo.join("src/private_signing.key"), "").unwrap();
        std::fs::write(repo.join("secrets/service_account.json"), "{}").unwrap();
        std::fs::write(repo.join("target/debug/build_artifact.rs"), "").unwrap();
        std::fs::write(repo.join("node_modules/pkg/dep_module.js"), "").unwrap();
        std::fs::write(repo.join("generated/auto_gen.rs"), "").unwrap();
        std::fs::write(repo.join("src/debug_trace.log"), "").unwrap();

        let ctx = scan_repo_context(&repo).unwrap();
        assert!(ctx.terms.iter().any(|t| t == "cadence-audio"));
        assert!(ctx.terms.iter().any(|t| t == "repo_context"));
        assert!(ctx.terms.iter().any(|t| t == "CamelCaseHelper"));
        assert!(ctx.terms.iter().any(|t| t == "bpe_tokenizer"));

        for forbidden in [
            ".env",
            ".env.local",
            "prod.env",
            "api_key_vault",
            "auth_token",
            "tls_cert",
            "private_signing",
            "service_account",
            "build_artifact",
            "dep_module",
            "auto_gen",
            "debug_trace",
        ] {
            assert!(
                !ctx.terms.iter().any(|t| t.contains(forbidden)),
                "forbidden term '{forbidden}' leaked into terms: {:?}",
                ctx.terms
            );
            assert!(
                !ctx.rules.iter().any(|r| r.to.contains(forbidden)),
                "forbidden term '{forbidden}' leaked into rules"
            );
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn enforces_64_term_and_48_char_caps() {
        let repo = temp_dir("caps");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();

        // Create 100 valid files plus an overlong filename (> 48 chars).
        for i in 0..100 {
            std::fs::write(repo.join(format!("src/module_alpha_{i:03}.rs")), "").unwrap();
        }
        let overlong = format!("src/{}.rs", "very_long_identifier_name_".repeat(3));
        assert!(overlong.len() > MAX_TERM_CHARS);
        std::fs::write(repo.join(&overlong), "").unwrap();

        let ctx = scan_repo_context(&repo).unwrap();
        assert!(ctx.terms.len() <= MAX_VOCAB_TERMS);
        assert!(ctx.rules.len() <= MAX_VOCAB_TERMS);
        assert!(ctx.terms.iter().all(|t| t.chars().count() <= MAX_TERM_CHARS));
        assert!(ctx.rules.iter().all(|r| r.to.chars().count() <= MAX_TERM_CHARS));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn cache_hits_sub_ms_and_invalidates_on_repo_switch_or_ttl() {
        let base = temp_dir("cache");
        let repo_a = base.join("alpha-repo");
        let repo_b = base.join("beta-repo");
        std::fs::create_dir_all(repo_a.join(".git")).unwrap();
        std::fs::create_dir_all(repo_a.join("src")).unwrap();
        std::fs::write(repo_a.join("src/alpha_engine.rs"), "").unwrap();

        std::fs::create_dir_all(repo_b.join(".git")).unwrap();
        std::fs::create_dir_all(repo_b.join("src")).unwrap();
        std::fs::write(repo_b.join("src/beta_router.rs"), "").unwrap();

        let mut cache = RepoContextCache::new(
            Duration::from_secs(30),
            Some(base.clone()),
            vec![base.clone()],
        );
        let t0 = Instant::now();

        let app_a = ActiveAppInfo {
            app_id: Some("com.microsoft.VSCode".into()),
            app_name: Some("Visual Studio Code".into()),
            window_title: Some("alpha_engine.rs — alpha-repo — Visual Studio Code".into()),
            is_secure_field: false,
        };
        let r1 = cache.refresh_at(Some(&app_a), None, t0).unwrap();
        assert!(!r1.from_cache);
        assert_eq!(r1.context.repo_name, "alpha-repo");
        assert!(r1.context.terms.iter().any(|t| t == "alpha_engine"));
        assert_eq!(cache.scans(), 1);

        // Repeated focus check hits cache quickly (< 1 ms in steady state).
        let bench_start = Instant::now();
        let r2 = cache.refresh_at(Some(&app_a), None, t0 + Duration::from_secs(1)).unwrap();
        let elapsed = bench_start.elapsed();
        assert!(r2.from_cache);
        assert_eq!(r2.context.repo_name, "alpha-repo");
        assert_eq!(cache.cache_hits(), 1);
        assert_eq!(cache.scans(), 1);
        assert!(
            elapsed < Duration::from_millis(5),
            "expected fast cache hit, took {elapsed:?}"
        );

        // Switching to repo B immediately serves repo B without returning stale repo A context.
        let app_b = ActiveAppInfo {
            app_id: Some("com.mitchellh.ghostty".into()),
            app_name: Some("Ghostty".into()),
            window_title: Some(format!("zsh — {}", repo_b.display())),
            is_secure_field: false,
        };
        let r3 = cache.refresh_at(Some(&app_b), None, t0 + Duration::from_secs(2)).unwrap();
        assert!(!r3.from_cache);
        assert_eq!(r3.context.repo_name, "beta-repo");
        assert!(r3.context.terms.iter().any(|t| t == "beta_router"));
        assert!(!r3.context.terms.iter().any(|t| t == "alpha_engine"));
        assert_eq!(cache.scans(), 2);

        // TTL expiry triggers a fresh rescan.
        let r4 = cache.refresh_at(Some(&app_a), None, t0 + Duration::from_secs(60)).unwrap();
        assert!(!r4.from_cache);
        assert_eq!(r4.context.repo_name, "alpha-repo");
        assert_eq!(cache.scans(), 3);

        // Explicit invalidation + path_hint detection works without window metadata.
        cache.invalidate(&repo_a);
        let r5 = cache
            .refresh_at(None, Some(&repo_a.join("src/alpha_engine.rs")), t0 + Duration::from_secs(61))
            .unwrap();
        assert!(!r5.from_cache);
        assert_eq!(r5.context.repo_name, "alpha-repo");
        assert_eq!(cache.scans(), 4);

        let _ = std::fs::remove_dir_all(&base);
    }
}
