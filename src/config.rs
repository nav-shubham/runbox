use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{get_config_path, get_projects_root};
use crate::platforms::{
    atomic_write_bytes, default_roots, is_absolute_any_os, OsKind, SUPPORTED_PLATFORMS,
};

pub const SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectType {
    #[default]
    Python,
    Exec,
}

impl ProjectType {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectType::Python => "python",
            ProjectType::Exec => "exec",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CwdMode {
    Project,
    Caller,
}

impl CwdMode {
    pub fn as_str(self) -> &'static str {
        match self {
            CwdMode::Project => "project",
            CwdMode::Caller => "caller",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectEntry {
    #[serde(rename = "type", default)]
    pub project_type: ProjectType,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_windows: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_linux: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_windows: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_linux: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub venv_windows: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub venv_linux: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<CwdMode>,
    #[serde(default = "default_platforms_vec")]
    pub platforms: Vec<String>,
}

fn default_platforms_vec() -> Vec<String> {
    SUPPORTED_PLATFORMS.iter().map(|s| s.to_string()).collect()
}

impl ProjectEntry {
    pub fn normalized_platforms(&self) -> Vec<String> {
        self.platforms
            .iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect()
    }

    pub fn is_supported(&self, os: OsKind) -> bool {
        let name = os.as_str();
        self.normalized_platforms().iter().any(|p| p == name)
    }

    pub fn effective_entry(&self, os: OsKind) -> String {
        let override_val = match os {
            OsKind::Windows => self.entry_windows.as_deref(),
            OsKind::Linux => self.entry_linux.as_deref(),
        };
        if let Some(o) = override_val {
            let trimmed = o.trim();
            if !trimmed.is_empty() {
                return trimmed.replace('\\', "/");
            }
        }
        self.entry
            .as_deref()
            .unwrap_or("main.py")
            .trim()
            .replace('\\', "/")
    }

    pub fn effective_target(&self, os: OsKind) -> Option<String> {
        let raw = match os {
            OsKind::Windows => self.target_windows.as_deref(),
            OsKind::Linux => self.target_linux.as_deref(),
        };
        raw.map(|s| s.trim().replace('\\', "/"))
            .filter(|s| !s.is_empty())
    }

    pub fn effective_venv_override(&self, os: OsKind) -> Option<&str> {
        let raw = match os {
            OsKind::Windows => self.venv_windows.as_deref(),
            OsKind::Linux => self.venv_linux.as_deref(),
        };
        raw.map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn effective_cwd_mode(&self) -> CwdMode {
        if let Some(mode) = self.cwd {
            return mode;
        }
        match self.project_type {
            ProjectType::Python => CwdMode::Project,
            ProjectType::Exec => CwdMode::Caller,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedEntry {
    Module(String),
    Script(String),
}

pub fn parse_entry(entry: &str) -> ParsedEntry {
    let trimmed = entry.trim();
    if let Some(rest) = trimmed.strip_prefix("-m ") {
        ParsedEntry::Module(rest.trim().to_string())
    } else {
        ParsedEntry::Script(trimmed.replace('\\', "/"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_roots")]
    pub roots: BTreeMap<String, String>,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectEntry>,
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Config {
    pub fn empty() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            roots: default_roots(),
            projects: BTreeMap::new(),
        }
    }
}

pub fn normalize_posix_rel(raw: &str) -> String {
    let mut norm = raw.trim().replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_string();
    }
    let trimmed = norm.trim_end_matches('/');
    if trimmed.is_empty() {
        ".".to_string()
    } else {
        trimmed.to_string()
    }
}

fn migrate_v1_project_path(raw: &str) -> String {
    let norm = normalize_posix_rel(raw);
    if let Some(rest) = norm.strip_prefix("../") {
        if rest.is_empty() {
            ".".to_string()
        } else {
            rest.to_string()
        }
    } else {
        norm
    }
}

fn needs_migration(raw_table: &toml::Table) -> bool {
    let version = raw_table.get("schema_version").and_then(|v| v.as_integer());
    match version {
        Some(v) if v >= SCHEMA_VERSION as i64 => {}
        _ => return true,
    }
    !matches!(raw_table.get("roots"), Some(v) if v.is_table())
}

fn migrate_v1_to_v2_table(raw_table: &toml::Table) -> Config {
    let mut roots = default_roots();
    if let Some(raw_roots) = raw_table.get("roots").and_then(|v| v.as_table()) {
        for (k, v) in raw_roots {
            if let Some(s) = v.as_str() {
                if !s.trim().is_empty() {
                    roots.insert(k.clone(), s.to_string());
                }
            }
        }
    }

    let mut projects = BTreeMap::new();
    if let Some(raw_projects) = raw_table.get("projects").and_then(|v| v.as_table()) {
        for (name, val) in raw_projects {
            let Some(tbl) = val.as_table() else {
                continue;
            };
            let path = tbl
                .get("path")
                .and_then(|v| v.as_str())
                .map(migrate_v1_project_path)
                .unwrap_or_else(|| name.clone());
            let entry = tbl
                .get("entry")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().replace('\\', "/"));
            let entry_windows = tbl
                .get("entry_windows")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().replace('\\', "/"));
            let entry_linux = tbl
                .get("entry_linux")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().replace('\\', "/"));
            let target_windows = tbl
                .get("target_windows")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().replace('\\', "/"));
            let target_linux = tbl
                .get("target_linux")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().replace('\\', "/"));
            let venv_windows = tbl
                .get("venv_windows")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string());
            let venv_linux = tbl
                .get("venv_linux")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string());
            let project_type = match tbl.get("type").and_then(|v| v.as_str()) {
                Some(t) if t.eq_ignore_ascii_case("exec") => ProjectType::Exec,
                _ => ProjectType::Python,
            };
            let cwd = match tbl.get("cwd").and_then(|v| v.as_str()) {
                Some(c) if c.eq_ignore_ascii_case("caller") => Some(CwdMode::Caller),
                Some(c) if c.eq_ignore_ascii_case("project") => Some(CwdMode::Project),
                _ => None,
            };
            let platforms = tbl
                .get("platforms")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str())
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
                .unwrap_or_else(default_platforms_vec);

            projects.insert(
                name.clone(),
                ProjectEntry {
                    project_type,
                    path,
                    entry,
                    entry_windows,
                    entry_linux,
                    target_windows,
                    target_linux,
                    venv_windows,
                    venv_linux,
                    cwd,
                    platforms,
                },
            );
        }
    }

    Config {
        schema_version: SCHEMA_VERSION,
        roots,
        projects,
    }
}

fn backup_v1_config(config_path: &Path, raw_bytes: &[u8]) -> Result<PathBuf, String> {
    let fname = config_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_string());
    let backup_path = config_path.with_file_name(format!("{fname}.bak-v1"));
    if !backup_path.exists() {
        atomic_write_bytes(&backup_path, raw_bytes).map_err(|e| {
            format!(
                "Failed to write config backup {}: {e}",
                backup_path.display()
            )
        })?;
    }
    Ok(backup_path)
}

pub fn load_config(config_path: Option<&Path>, auto_migrate: bool) -> Result<Config, String> {
    let path = config_path
        .map(PathBuf::from)
        .unwrap_or_else(get_config_path);

    if !path.is_file() {
        return Ok(Config::empty());
    }

    let raw_bytes = fs::read(&path)
        .map_err(|e| format!("Failed to read config file at {}: {e}", path.display()))?;
    let raw_str = std::str::from_utf8(&raw_bytes)
        .map_err(|e| format!("Config file at {} is not valid UTF-8: {e}", path.display()))?;
    let raw_table: toml::Table = toml::from_str(raw_str)
        .map_err(|e| format!("Failed to parse config file at {}: {e}", path.display()))?;

    if needs_migration(&raw_table) {
        let migrated = migrate_v1_to_v2_table(&raw_table);
        if auto_migrate {
            backup_v1_config(&path, &raw_bytes)?;
            save_config(&migrated, Some(&path))?;
        }
        return Ok(migrated);
    }

    let mut cfg: Config = toml::from_str(raw_str)
        .map_err(|e| format!("Failed to deserialize config at {}: {e}", path.display()))?;

    let mut roots = default_roots();
    for (k, v) in cfg.roots {
        if !v.trim().is_empty() {
            roots.insert(k, v);
        }
    }
    cfg.roots = roots;

    for proj in cfg.projects.values_mut() {
        if proj.platforms.is_empty() {
            proj.platforms = default_platforms_vec();
        }
    }

    Ok(cfg)
}

pub fn save_config(cfg: &Config, config_path: Option<&Path>) -> Result<(), String> {
    let path = config_path
        .map(PathBuf::from)
        .unwrap_or_else(get_config_path);

    let mut normalized = cfg.clone();
    normalized.schema_version = SCHEMA_VERSION;

    let mut roots = default_roots();
    for (k, v) in normalized.roots {
        if !v.trim().is_empty() {
            roots.insert(k, v);
        }
    }
    normalized.roots = roots;

    for proj in normalized.projects.values_mut() {
        proj.path = normalize_posix_rel(&proj.path);
        proj.entry = proj.entry.as_ref().map(|s| s.trim().replace('\\', "/"));
        proj.entry_windows = proj
            .entry_windows
            .as_ref()
            .map(|s| s.trim().replace('\\', "/"));
        proj.entry_linux = proj
            .entry_linux
            .as_ref()
            .map(|s| s.trim().replace('\\', "/"));
        proj.target_windows = proj
            .target_windows
            .as_ref()
            .map(|s| s.trim().replace('\\', "/"));
        proj.target_linux = proj
            .target_linux
            .as_ref()
            .map(|s| s.trim().replace('\\', "/"));
        if proj.platforms.is_empty() {
            proj.platforms = default_platforms_vec();
        }
    }

    let content = toml::to_string_pretty(&normalized)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;
    atomic_write_bytes(&path, content.as_bytes())
        .map_err(|e| format!("Failed to write config file at {}: {e}", path.display()))?;
    Ok(())
}

pub fn get_effective_root(cfg: Option<&Config>, os: OsKind) -> PathBuf {
    let current = OsKind::current();
    if os != current {
        if let Some(c) = cfg {
            if let Some(r) = c.roots.get(os.as_str()) {
                if !r.trim().is_empty() {
                    return PathBuf::from(r);
                }
            }
        }
    }

    for var in ["RUNBOX_HOME", "PYTOOL_HOME"] {
        if let Ok(env_home) = env::var(var) {
            let trimmed = env_home.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                return p.canonicalize().unwrap_or(p);
            }
        }
    }

    if os == current {
        return get_projects_root();
    }

    if let Some(c) = cfg {
        if let Some(r) = c.roots.get(os.as_str()) {
            if !r.trim().is_empty() {
                return PathBuf::from(r);
            }
        }
    }

    let roots = default_roots();
    PathBuf::from(roots.get(os.as_str()).cloned().unwrap_or_default())
}

pub fn join_posix_rel(base: &Path, rel: &str) -> PathBuf {
    let norm = rel.trim().replace('\\', "/");
    let mut out = base.to_path_buf();
    for part in norm.split('/').filter(|p| !p.is_empty() && *p != ".") {
        out.push(part);
    }
    out
}

pub fn resolve_project_path(
    raw_path: &str,
    root_dir: Option<&Path>,
    launcher_dir: Option<&Path>,
    os: OsKind,
) -> PathBuf {
    let norm = raw_path.trim().replace('\\', "/");
    if is_absolute_any_os(&norm) {
        return PathBuf::from(norm);
    }

    let eff_root = match root_dir {
        Some(r) => r.to_path_buf(),
        None => match launcher_dir {
            Some(l) => l.parent().unwrap_or(l).to_path_buf(),
            None => get_projects_root(),
        },
    };
    let eff_launcher = launcher_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| eff_root.join("pytool"));

    let candidate_root = join_posix_rel(&eff_root, &norm);
    if candidate_root.exists() {
        return if os == OsKind::current() {
            candidate_root.canonicalize().unwrap_or(candidate_root)
        } else {
            candidate_root
        };
    }

    if let Some(stripped) = norm.strip_prefix("../") {
        let candidate_launcher = join_posix_rel(&eff_launcher, &norm);
        if candidate_launcher.exists() {
            return if os == OsKind::current() {
                candidate_launcher
                    .canonicalize()
                    .unwrap_or(candidate_launcher)
            } else {
                candidate_launcher
            };
        }
        let candidate_stripped = join_posix_rel(&eff_root, stripped);
        if candidate_stripped.exists() {
            return if os == OsKind::current() {
                candidate_stripped
                    .canonicalize()
                    .unwrap_or(candidate_stripped)
            } else {
                candidate_stripped
            };
        }
    }

    if os == OsKind::current() {
        candidate_root.canonicalize().unwrap_or(candidate_root)
    } else {
        candidate_root
    }
}

pub fn resolve_target_path(raw_target: &str, root_dir: &Path, project_dir: &Path) -> PathBuf {
    let norm = raw_target.trim().replace('\\', "/");
    if is_absolute_any_os(&norm) {
        return PathBuf::from(norm);
    }
    let from_root = join_posix_rel(root_dir, &norm);
    if from_root.exists() {
        return from_root.canonicalize().unwrap_or(from_root);
    }
    let from_project = join_posix_rel(project_dir, &norm);
    if from_project.exists() {
        return from_project.canonicalize().unwrap_or(from_project);
    }
    from_root
}

pub fn to_portable_project_path(target_path: &Path, root_dir: &Path) -> String {
    let base = root_dir
        .canonicalize()
        .unwrap_or_else(|_| root_dir.to_path_buf());
    let target = target_path
        .canonicalize()
        .unwrap_or_else(|_| target_path.to_path_buf());

    if let Ok(rel) = target.strip_prefix(&base) {
        let s = path_to_posix(rel);
        return normalize_posix_rel(&s);
    }

    if let Some(rel) = diff_paths(&target, &base) {
        let s = path_to_posix(&rel);
        // Only store relative if on same root and not climbing way out
        if !s.starts_with("../../") {
            return normalize_posix_rel(&s);
        }
    }

    path_to_posix(&target)
}

fn path_to_posix(p: &Path) -> String {
    let mut parts = Vec::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => parts.push("..".to_string()),
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::Prefix(pre) => parts.push(pre.as_os_str().to_string_lossy().into_owned()),
            Component::RootDir => {}
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

fn diff_paths(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut ita = path.components();
    let mut itb = base.components();
    let mut comps: Vec<Component<'_>> = Vec::new();
    loop {
        match (ita.next(), itb.next()) {
            (None, None) => break,
            (Some(a), None) => {
                comps.push(a);
                comps.extend(ita.by_ref());
                break;
            }
            (None, _) => comps.push(Component::ParentDir),
            (Some(a), Some(b)) if comps.is_empty() && a == b => continue,
            (Some(a), Some(Component::CurDir)) => {
                comps.push(a);
            }
            (Some(_), Some(Component::ParentDir)) => return None,
            (Some(a), Some(_)) => {
                // Prefix mismatch on Windows (different drives)
                if matches!(a, Component::Prefix(_)) {
                    return None;
                }
                comps.push(Component::ParentDir);
                for _ in itb {
                    comps.push(Component::ParentDir);
                }
                comps.push(a);
                comps.extend(ita.by_ref());
                break;
            }
        }
    }
    Some(comps.into_iter().collect())
}
