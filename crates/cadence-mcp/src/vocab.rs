//! Local workspace vocabulary scanner for spoken file, symbol, and crate aliases.
//!
//! Purely local: runs `git ls-files` with a bounded directory-walk fallback (max 5,000 files)
//! and never makes network or cloud calls.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

const MAX_SCAN_FILES: usize = 5_000;
const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];

/// Scans `root` locally and returns `(spoken_aliases, exact_target)` replacement pairs.
pub fn scan_workspace(root: &Path) -> Result<Vec<(Vec<String>, String)>> {
    if !root.exists() {
        bail!("workspace directory does not exist: {}", root.display());
    }
    if !root.is_dir() {
        bail!("workspace path is not a directory: {}", root.display());
    }

    let rel_paths = collect_workspace_files(root)?;
    let mut rules: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for rel in rel_paths {
        let full = root.join(&rel);
        if let Some(name) = rel.file_name().and_then(|n| n.to_str()) {
            add_filename_and_stem_aliases(&mut rules, name);
            if matches!(name, "Cargo.toml" | "package.json" | "pyproject.toml") {
                extract_manifest_package_name(&full, name, &mut rules);
            }
        }
    }

    let out = rules
        .into_iter()
        .filter(|(_, aliases)| !aliases.is_empty())
        .map(|(target, aliases)| (aliases, target))
        .collect();
    Ok(out)
}

fn collect_workspace_files(root: &Path) -> Result<Vec<PathBuf>> {
    if let Some(git_files) = try_git_ls_files(root) {
        if !git_files.is_empty() {
            return Ok(git_files);
        }
    }
    let mut files = Vec::new();
    walk_bounded(root, root, &mut files)?;
    Ok(files)
}

fn try_git_ls_files(root: &Path) -> Option<Vec<PathBuf>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("ls-files")
        .arg("-z")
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
        let s = match std::str::from_utf8(entry) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let rel = PathBuf::from(s);
        if should_skip_rel_path(&rel) {
            continue;
        }
        files.push(rel);
        if files.len() >= MAX_SCAN_FILES {
            break;
        }
    }
    Some(files)
}

fn should_skip_rel_path(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|name| SKIP_DIRS.contains(&name))
    })
}

fn walk_bounded(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if out.len() >= MAX_SCAN_FILES {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("reading directory {}", dir.display()))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        paths.push(entry.path());
    }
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
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if meta.is_dir() {
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            walk_bounded(root, &path, out)?;
        } else if meta.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
    Ok(())
}

fn add_filename_and_stem_aliases(rules: &mut BTreeMap<String, Vec<String>>, filename: &str) {
    if filename.is_empty() || filename.starts_with('.') && !filename[1..].contains('.') {
        return;
    }

    let path = Path::new(filename);
    if let (Some(stem), Some(ext)) = (
        path.file_stem().and_then(|s| s.to_str()),
        path.extension().and_then(|e| e.to_str()),
    ) {
        if !stem.is_empty() && !ext.is_empty() {
            let stem_words = split_identifier_words(stem);
            if !stem_words.is_empty() {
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
    let words = split_identifier_words(ident);
    if words.len() >= 2 {
        push_alias(rules, ident, words.join(" "));
    }
}

fn extract_manifest_package_name(
    full_path: &Path,
    filename: &str,
    rules: &mut BTreeMap<String, Vec<String>>,
) {
    let Ok(meta) = std::fs::metadata(full_path) else {
        return;
    };
    if meta.len() > MAX_MANIFEST_BYTES {
        return;
    }
    let Ok(raw) = std::fs::read_to_string(full_path) else {
        return;
    };

    let name: Option<String> = match filename {
        "Cargo.toml" => toml::from_str::<toml::Value>(&raw).ok().and_then(|v| {
            v.get("package")?
                .get("name")?
                .as_str()
                .map(str::to_string)
        }),
        "pyproject.toml" => toml::from_str::<toml::Value>(&raw).ok().and_then(|v| {
            v.get("project")
                .and_then(|p| p.get("name"))
                .or_else(|| v.get("tool").and_then(|t| t.get("poetry")).and_then(|p| p.get("name")))
                .and_then(|n| n.as_str())
                .map(str::to_string)
        }),
        "package.json" => serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v.get("name")?.as_str().map(str::to_string)),
        _ => None,
    };

    if let Some(pkg) = name {
        let trimmed = pkg.trim();
        if !trimmed.is_empty() {
            add_identifier_aliases(rules, trimmed);
            if let Some(unscoped) = trimmed.strip_prefix('@').and_then(|s| s.split('/').nth(1)) {
                add_identifier_aliases(rules, unscoped);
            }
        }
    }
}

fn push_alias(rules: &mut BTreeMap<String, Vec<String>>, target: &str, alias: String) {
    let alias = alias.trim().to_string();
    if alias.is_empty() || alias == target {
        return;
    }
    let entry = rules.entry(target.to_string()).or_default();
    if !entry.contains(&alias) {
        entry.push(alias);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_identifiers_and_generates_spoken_aliases() {
        assert_eq!(split_identifier_words("cadence-notch"), vec!["cadence", "notch"]);
        assert_eq!(split_identifier_words("snake_case"), vec!["snake", "case"]);
        assert_eq!(split_identifier_words("CamelCase"), vec!["camel", "case"]);
        assert_eq!(split_identifier_words("HTTPServer"), vec!["http", "server"]);
    }

    #[test]
    fn scans_workspace_files_stems_and_crates() {
        let dir = std::env::temp_dir().join(format!("cad-vocab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();

        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"cadence-notch\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/insert.rs"), "").unwrap();
        std::fs::write(dir.join("src/snake_case.rs"), "").unwrap();
        std::fs::write(dir.join("src/CamelCase.ts"), "").unwrap();
        std::fs::write(dir.join("target/debug/ignored_build.rs"), "").unwrap();
        std::fs::write(dir.join("node_modules/pkg/ignored_dep.js"), "").unwrap();

        let rules = scan_workspace(&dir).unwrap();
        let map: BTreeMap<String, Vec<String>> =
            rules.into_iter().map(|(from, to)| (to, from)).collect();

        assert_eq!(
            map.get("insert.rs").unwrap(),
            &vec!["insert dot rs".to_string(), "insert dot r s".to_string()]
        );
        assert_eq!(
            map.get("cadence-notch").unwrap(),
            &vec!["cadence notch".to_string()]
        );
        assert_eq!(
            map.get("snake_case").unwrap(),
            &vec!["snake case".to_string()]
        );
        assert_eq!(
            map.get("CamelCase").unwrap(),
            &vec!["camel case".to_string()]
        );
        assert!(!map.contains_key("ignored_build.rs"));
        assert!(!map.contains_key("ignored_dep.js"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_nonexistent_or_non_directory() {
        let missing = std::env::temp_dir().join("cad-vocab-definitely-missing-dir");
        assert!(scan_workspace(&missing).is_err());
    }
}
