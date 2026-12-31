use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::load_config;
use crate::environment::find_project_python;
use crate::paths::get_projects_root;
use crate::platforms::OsKind;
use crate::registry::detect_entry_point;

pub const IGNORED_DIR_NAMES: &[&str] = &[
    "runbox",
    "pytool",
    "pytool-rs",
    "commands",
    "tests",
    "docs",
    "archive",
    "bin",
    ".git",
    ".idea",
    ".vscode",
    "__pycache__",
    "node_modules",
];

const IGNORED_SCAN_DIRS: &[&str] = &[
    ".venv",
    "venv",
    "env",
    "__pycache__",
    ".git",
    "node_modules",
    ".pytest_cache",
];

#[derive(Debug, Clone)]
pub struct DiscoveredProject {
    pub name: String,
    pub directory: PathBuf,
    pub entry_point: Option<String>,
    pub has_venv: bool,
    pub python_path: Option<PathBuf>,
    pub is_registered: bool,
    pub is_windows_only: bool,
    pub win_only_reasons: Vec<String>,
    pub suggested_platforms: Vec<String>,
}

pub fn detect_windows_only(project_dir: &Path, entry_point: Option<&str>) -> (bool, Vec<String>) {
    let mut reasons = Vec::new();

    if let Some(ep) = entry_point {
        if ep.to_ascii_lowercase().ends_with(".bat") {
            reasons.push(format!(".bat entry point ({ep})"));
        }
    }

    for py_file in iter_project_py_files(project_dir, 50) {
        let Ok(source) = fs::read_to_string(&py_file) else {
            continue;
        };
        let rel = py_file
            .strip_prefix(project_dir)
            .unwrap_or(&py_file)
            .to_string_lossy()
            .replace('\\', "/");

        for line in source.lines() {
            let trimmed = line.trim();
            // Skip comments
            if trimmed.starts_with('#') {
                continue;
            }
            // Strip inline comments naively for heuristic import detection
            let code = trimmed.split('#').next().unwrap_or(trimmed).trim();

            if let Some(mod_name) = parse_windows_import(code) {
                let reason = format!("imports {mod_name} ({rel})");
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            }
            if code.contains("ctypes.windll") {
                let reason = format!("uses ctypes.windll ({rel})");
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            }
        }
    }

    (!reasons.is_empty(), reasons)
}

fn parse_windows_import(code: &str) -> Option<String> {
    if let Some(rest) = code.strip_prefix("import ") {
        for item in rest.split(',') {
            let top = item
                .split_whitespace()
                .next()
                .unwrap_or("")
                .split('.')
                .next()
                .unwrap_or("");
            if top == "winreg" || top.starts_with("win32") {
                return Some(top.to_string());
            }
        }
    } else if let Some(rest) = code.strip_prefix("from ") {
        let top = rest
            .split_whitespace()
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("");
        if top == "winreg" || top.starts_with("win32") {
            return Some(top.to_string());
        }
    }
    None
}

fn iter_project_py_files(project_dir: &Path, max_files: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut top_level = Vec::new();
    if let Ok(entries) = fs::read_dir(project_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().is_some_and(|e| e == "py") {
                top_level.push(p);
            }
        }
    }
    top_level.sort();
    for p in top_level {
        found.push(p);
        if found.len() >= max_files {
            return found;
        }
    }

    let src_dir = project_dir.join("src");
    if src_dir.is_dir() {
        walk_py_files(&src_dir, &mut found, max_files);
    }

    found
}

fn walk_py_files(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
    if out.len() >= max_files {
        return;
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();

    for p in entries {
        if out.len() >= max_files {
            return;
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if p.is_dir() {
            if !IGNORED_SCAN_DIRS.contains(&name.as_str()) {
                walk_py_files(&p, out, max_files);
            }
        } else if p.extension().is_some_and(|e| e == "py") {
            out.push(p);
        }
    }
}

pub fn discover_projects(
    root_dir: Option<&Path>,
    config_path: Option<&Path>,
) -> Vec<DiscoveredProject> {
    let owned_root;
    let eff_root = match root_dir {
        Some(r) => r,
        None => {
            owned_root = get_projects_root();
            &owned_root
        }
    };

    let registered = load_config(config_path, false)
        .map(|c| c.projects)
        .unwrap_or_default();
    let mut registered_dirs = BTreeSet::new();
    for info in registered.values() {
        let p = info.path.replace('\\', "/");
        let p = p.trim_matches('/');
        let p = p.strip_prefix("../").unwrap_or(p);
        if let Some(first) = p.split('/').next() {
            if !first.is_empty() {
                registered_dirs.insert(first.to_ascii_lowercase());
            }
        }
    }

    if !eff_root.is_dir() {
        return Vec::new();
    }

    let mut children: Vec<PathBuf> = fs::read_dir(eff_root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    children.sort_by_key(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    });

    let os = OsKind::current();
    let mut discovered = Vec::new();

    for child in children {
        let dirname = child
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let lower = dirname.to_ascii_lowercase();
        if dirname.starts_with('.') || IGNORED_DIR_NAMES.contains(&lower.as_str()) {
            continue;
        }

        let mut py_files = Vec::new();
        let mut bat_files = Vec::new();
        if let Ok(entries) = fs::read_dir(&child) {
            for e in entries.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                match p.extension().and_then(|s| s.to_str()) {
                    Some("py") => py_files.push(p),
                    Some(ext) if ext.eq_ignore_ascii_case("bat") => bat_files.push(p),
                    _ => {}
                }
            }
        }
        py_files.sort();
        bat_files.sort();

        let has_meta =
            child.join("pyproject.toml").is_file() || child.join("requirements.txt").is_file();
        if py_files.is_empty() && (bat_files.is_empty() || !has_meta) {
            continue;
        }

        let entry = detect_entry_point(&child)
            .or_else(|| {
                py_files
                    .first()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            })
            .or_else(|| {
                bat_files
                    .first()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            });

        let py_exe = find_project_python(&child, None, os);
        let is_registered = registered.contains_key(&dirname) || registered_dirs.contains(&lower);
        let (win_only, reasons) = detect_windows_only(&child, entry.as_deref());
        let suggested = if win_only {
            vec!["windows".to_string()]
        } else {
            vec!["windows".to_string(), "linux".to_string()]
        };

        discovered.push(DiscoveredProject {
            name: dirname,
            directory: child,
            entry_point: entry,
            has_venv: py_exe.is_some(),
            python_path: py_exe,
            is_registered,
            is_windows_only: win_only,
            win_only_reasons: reasons,
            suggested_platforms: suggested,
        });
    }

    discovered
}
