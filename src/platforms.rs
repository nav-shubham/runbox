use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

pub const DEFAULT_WINDOWS_ROOT: &str = r"D:\PythonTools";
pub const DEFAULT_LINUX_MOUNT: &str = "/mnt/d";
pub const DEFAULT_ROOT_SUBDIR: &str = "PythonTools";
pub const SUPPORTED_PLATFORMS: &[&str] = &["windows", "linux"];
pub const NTFS_FS_TYPES: &[&str] = &["ntfs", "ntfs3", "ntfs-3g", "fuseblk"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OsKind {
    Windows,
    Linux,
}

impl OsKind {
    pub fn current() -> Self {
        if cfg!(windows) {
            OsKind::Windows
        } else {
            OsKind::Linux
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OsKind::Windows => "windows",
            OsKind::Linux => "linux",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "windows" | "win" | "win32" => Some(OsKind::Windows),
            "linux" | "unix" | "posix" => Some(OsKind::Linux),
            _ => None,
        }
    }
}

pub fn current_os_name() -> &'static str {
    OsKind::current().as_str()
}

pub fn home_dir() -> PathBuf {
    if let Ok(h) = env::var("HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h);
        }
    }
    #[cfg(windows)]
    {
        if let Ok(up) = env::var("USERPROFILE") {
            if !up.trim().is_empty() {
                return PathBuf::from(up);
            }
        }
    }
    PathBuf::from(".")
}

pub fn default_linux_mount() -> String {
    for var in ["RUNBOX_WIN_DRIVE_MOUNT", "PYTOOL_WIN_DRIVE_MOUNT"] {
        if let Ok(val) = env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                let stripped = trimmed.trim_end_matches('/');
                return if stripped.is_empty() {
                    "/".to_string()
                } else {
                    stripped.to_string()
                };
            }
        }
    }
    DEFAULT_LINUX_MOUNT.to_string()
}

pub fn default_linux_root() -> String {
    let mount = default_linux_mount();
    if mount == "/" {
        format!("/{DEFAULT_ROOT_SUBDIR}")
    } else {
        format!("{mount}/{DEFAULT_ROOT_SUBDIR}")
    }
}

pub fn default_roots() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("windows".to_string(), DEFAULT_WINDOWS_ROOT.to_string());
    map.insert("linux".to_string(), default_linux_root());
    map
}

pub fn get_data_dir(os: OsKind) -> PathBuf {
    if os == OsKind::Windows {
        if let Ok(lad) = env::var("LOCALAPPDATA") {
            if !lad.trim().is_empty() {
                return PathBuf::from(lad).join("runbox");
            }
        }
    }
    home_dir().join(".local").join("share").join("runbox")
}

pub fn get_state_path(os: OsKind) -> PathBuf {
    get_data_dir(os).join("state.local.toml")
}

pub fn get_cache_dir() -> PathBuf {
    home_dir().join(".cache").join("runbox")
}

pub fn get_pycache_dir() -> PathBuf {
    get_cache_dir().join("pycache")
}

pub fn get_uv_cache_dir() -> PathBuf {
    home_dir().join(".cache").join("uv")
}

pub fn get_linux_venv_base_dir() -> PathBuf {
    let legacy = home_dir()
        .join(".local")
        .join("share")
        .join("pytool")
        .join("venvs");
    if legacy.is_dir() {
        return legacy;
    }
    get_data_dir(OsKind::Linux).join("venvs")
}

pub fn get_pytool_venv_dir() -> PathBuf {
    let legacy = home_dir()
        .join(".local")
        .join("share")
        .join("pytool")
        .join("venv");
    if legacy.is_dir() {
        return legacy;
    }
    get_data_dir(OsKind::Linux).join("venv")
}

pub fn get_wrapper_bin_dir() -> PathBuf {
    get_data_dir(OsKind::Linux).join("bin")
}

pub fn get_applications_dir() -> PathBuf {
    home_dir().join(".local").join("share").join("applications")
}

pub fn get_environment_d_file() -> PathBuf {
    home_dir()
        .join(".config")
        .join("environment.d")
        .join("runbox.conf")
}

pub fn get_current_shell() -> String {
    env::var("SHELL")
        .ok()
        .and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Path::new(trimmed)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_ascii_lowercase())
            }
        })
        .unwrap_or_else(|| "bash".to_string())
}

pub fn shim_filename(name: &str, os: OsKind) -> String {
    match os {
        OsKind::Windows => format!("{name}.cmd"),
        OsKind::Linux => name.to_string(),
    }
}

pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

pub fn is_absolute_any_os(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    if raw.starts_with('/') || raw.starts_with("\\\\") {
        return true;
    }
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '%') {
                let end = i + 1 + end_rel;
                let var_name: String = chars[i + 1..end].iter().collect();
                if !var_name.is_empty() {
                    if let Ok(val) = env::var(&var_name) {
                        out.push_str(&val);
                        i = end + 1;
                        continue;
                    }
                }
            }
        } else if chars[i] == '$' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                if let Some(end_rel) = chars[i + 2..].iter().position(|&c| c == '}') {
                    let end = i + 2 + end_rel;
                    let var_name: String = chars[i + 2..end].iter().collect();
                    if let Ok(val) = env::var(&var_name) {
                        out.push_str(&val);
                        i = end + 1;
                        continue;
                    }
                }
            } else {
                let start = i + 1;
                let mut end = start;
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
                if end > start {
                    let var_name: String = chars[start..end].iter().collect();
                    if let Ok(val) = env::var(&var_name) {
                        out.push_str(&val);
                        i = end;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    if out == "~" {
        return home_dir().to_string_lossy().into_owned();
    }
    if let Some(rest) = out.strip_prefix("~/").or_else(|| out.strip_prefix("~\\")) {
        return home_dir().join(rest).to_string_lossy().into_owned();
    }

    out
}

pub fn atomic_write_bytes(target_path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(data)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(target_path).map_err(|e| e.error)?;
    Ok(())
}

pub fn atomic_write_text(
    target_path: &Path,
    text: &str,
    newline: &str,
    mode: Option<u32>,
) -> io::Result<()> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let final_text = if newline == "\n" {
        normalized
    } else {
        normalized.replace('\n', newline)
    };
    atomic_write_bytes(target_path, final_text.as_bytes())?;
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target_path, fs::Permissions::from_mode(m));
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalState {
    pub mount_point: Option<String>,
    pub root: Option<String>,
    pub shim_dir: Option<String>,
    pub wrapper_dir: Option<String>,
    pub venv_dir: Option<String>,
    pub venvs_dir: Option<String>,
    pub pycache_dir: Option<String>,
    pub shell: Option<String>,
}

pub fn load_local_state(state_path: Option<&Path>) -> LocalState {
    let path = state_path
        .map(PathBuf::from)
        .unwrap_or_else(|| get_state_path(OsKind::current()));
    let Ok(raw) = fs::read_to_string(path) else {
        return LocalState::default();
    };
    toml::from_str(&raw).unwrap_or_default()
}

pub fn save_local_state(state: &LocalState, state_path: Option<&Path>) -> io::Result<()> {
    let path = state_path
        .map(PathBuf::from)
        .unwrap_or_else(|| get_state_path(OsKind::current()));
    let content =
        toml::to_string_pretty(state).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    atomic_write_bytes(&path, content.as_bytes())
}

pub fn find_executable_on_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: Vec<String> = env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();

    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            if candidate.extension().is_none() {
                for ext in &exts {
                    let with_ext = dir.join(format!("{name}{ext}"));
                    if with_ext.is_file() {
                        return Some(with_ext);
                    }
                }
            }
        }
    }
    None
}

pub fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.is_file()
            && fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub fn detect_terminal_emulator() -> Option<&'static str> {
    [
        "x-terminal-emulator",
        "gnome-terminal",
        "konsole",
        "xfce4-terminal",
    ]
    .into_iter()
    .find(|&candidate| find_executable_on_path(candidate).is_some())
}

pub fn check_script_crlf(script_path: &Path) -> bool {
    let Ok(raw) = fs::read(script_path) else {
        return false;
    };
    if !raw.starts_with(b"#!") {
        return false;
    }
    raw.windows(2).any(|w| w == b"\r\n")
}

pub fn find_case_mismatch(base_dir: &Path, rel_path: &str) -> Option<String> {
    let norm = rel_path.replace('\\', "/");
    let norm = norm.trim_matches('/');
    if norm.is_empty() || is_absolute_any_os(norm) {
        return None;
    }

    let mut current = base_dir.to_path_buf();
    let mut actual_parts = Vec::new();
    let mut mismatched = false;

    for part in norm.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            current.pop();
            actual_parts.push(part.to_string());
            continue;
        }
        if !current.is_dir() {
            return None;
        }
        let entries = fs::read_dir(&current).ok()?;
        let part_lower = part.to_ascii_lowercase();
        let mut exact = None;
        let mut ci_match = None;

        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname == part {
                exact = Some((entry.path(), fname));
                break;
            }
            if fname.to_ascii_lowercase() == part_lower && ci_match.is_none() {
                ci_match = Some((entry.path(), fname));
            }
        }

        if let Some((path, name)) = exact {
            current = path;
            actual_parts.push(name);
        } else if let Some((path, name)) = ci_match {
            mismatched = true;
            current = path;
            actual_parts.push(name);
        } else {
            return None;
        }
    }

    if mismatched {
        Some(actual_parts.join("/"))
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct MountEntry {
    pub device: String,
    pub mount_point: String,
    pub fs_type: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MountStatus {
    pub mount_point: String,
    pub is_mounted: bool,
    pub is_ntfs: bool,
    pub is_read_only: bool,
    pub is_writable: bool,
    pub fs_type: String,
    pub device: String,
    pub reason: String,
}

impl MountStatus {
    pub fn ok(&self) -> bool {
        self.is_mounted && !self.is_read_only && self.is_writable
    }
}

fn unescape_mount_path(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

pub fn parse_proc_mounts(content: &str) -> Vec<MountEntry> {
    let mut entries = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        entries.push(MountEntry {
            device: unescape_mount_path(parts[0]),
            mount_point: unescape_mount_path(parts[1]),
            fs_type: parts[2].to_string(),
            options: parts[3]
                .split(',')
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .collect(),
        });
    }
    entries
}

pub fn find_mount_for_path(target_path: &Path, mounts_content: &str) -> Option<MountEntry> {
    let target_str = target_path.to_string_lossy();
    let mut best: Option<MountEntry> = None;
    let mut best_len: isize = -1;

    for entry in parse_proc_mounts(mounts_content) {
        let mp_norm = entry.mount_point.trim_end_matches('/');
        let mp_norm = if mp_norm.is_empty() { "/" } else { mp_norm };
        let matched = if mp_norm == "/" {
            target_str.starts_with('/')
        } else {
            target_str == mp_norm || target_str.starts_with(&format!("{mp_norm}/"))
        };
        if matched && (mp_norm.len() as isize) > best_len {
            best_len = mp_norm.len() as isize;
            best = Some(entry);
        }
    }
    best
}

pub fn inspect_ntfs_mount(
    target_path: &Path,
    mounts_content: Option<&str>,
    expected_mount: Option<&str>,
    check_writable: bool,
) -> MountStatus {
    let exp_raw = expected_mount
        .map(|s| s.to_string())
        .unwrap_or_else(default_linux_mount);
    let exp_trimmed = exp_raw.trim_end_matches('/');
    let expected = if exp_trimmed.is_empty() {
        "/"
    } else {
        exp_trimmed
    };

    let owned_content;
    let content = match mounts_content {
        Some(c) => c,
        None => match fs::read_to_string("/proc/mounts") {
            Ok(c) => {
                owned_content = c;
                &owned_content
            }
            Err(e) => {
                return MountStatus {
                    mount_point: expected.to_string(),
                    is_mounted: false,
                    is_ntfs: false,
                    is_read_only: false,
                    is_writable: false,
                    fs_type: String::new(),
                    device: String::new(),
                    reason: format!("Unable to read /proc/mounts: {e}"),
                };
            }
        },
    };

    let Some(entry) = find_mount_for_path(target_path, content) else {
        return MountStatus {
            mount_point: expected.to_string(),
            is_mounted: false,
            is_ntfs: false,
            is_read_only: false,
            is_writable: false,
            fs_type: String::new(),
            device: String::new(),
            reason: format!("No mount entry found for {}.", target_path.display()),
        };
    };

    let mp_trimmed = entry.mount_point.trim_end_matches('/');
    let mp_norm = if mp_trimmed.is_empty() {
        "/"
    } else {
        mp_trimmed
    };
    let is_ntfs = NTFS_FS_TYPES
        .iter()
        .any(|t| entry.fs_type.eq_ignore_ascii_case(t));
    let is_ro = entry.options.iter().any(|o| o == "ro");
    let target_str = target_path.to_string_lossy();

    if mp_norm == "/"
        && expected != "/"
        && (target_str == expected || target_str.starts_with(&format!("{expected}/")))
    {
        return MountStatus {
            mount_point: expected.to_string(),
            is_mounted: false,
            is_ntfs: false,
            is_read_only: false,
            is_writable: false,
            fs_type: entry.fs_type,
            device: entry.device.clone(),
            reason: format!(
                "Drive is not mounted at '{expected}' (path resolves to root filesystem '{}'). Check /etc/fstab or PYTOOL_WIN_DRIVE_MOUNT.",
                entry.device
            ),
        };
    }

    if !target_path.exists() {
        return MountStatus {
            mount_point: mp_norm.to_string(),
            is_mounted: mp_norm != "/",
            is_ntfs,
            is_read_only: is_ro,
            is_writable: false,
            fs_type: entry.fs_type,
            device: entry.device,
            reason: format!(
                "Directory does not exist: {}. Check that the NTFS drive is mounted and PYTOOL_WIN_DRIVE_MOUNT is correct.",
                target_path.display()
            ),
        };
    }

    let mut writable = true;
    let mut reason = String::new();
    if is_ro {
        writable = false;
        reason = format!(
            "Drive at '{mp_norm}' ({}, {}) is mounted read-only. If this is a dirty NTFS volume, boot into Windows, disable Fast Startup and hibernation ('powercfg /h off'), and shut down fully instead of restarting or sleeping.",
            entry.device, entry.fs_type
        );
    } else if check_writable {
        match NamedTempFile::new_in(target_path) {
            Ok(_) => {}
            Err(e) => {
                writable = false;
                reason = format!(
                    "Path '{}' is not writable ({e}). If NTFS is mounted read-only or dirty, disable Windows Fast Startup and hibernation, then shut down Windows fully.",
                    target_path.display()
                );
            }
        }
    }

    MountStatus {
        mount_point: mp_norm.to_string(),
        is_mounted: true,
        is_ntfs,
        is_read_only: is_ro,
        is_writable: writable,
        fs_type: entry.fs_type,
        device: entry.device,
        reason,
    }
}

pub fn suggest_fstab_line(mount_point: Option<&str>) -> String {
    let mp = mount_point
        .map(|s| s.to_string())
        .unwrap_or_else(default_linux_mount);
    let mp = mp.trim_end_matches('/');
    let mp = if mp.is_empty() { "/" } else { mp };
    let uid = current_uid().unwrap_or(1000);
    let gid = current_gid().unwrap_or(1000);
    format!("UUID=<uuid> {mp} ntfs3 uid={uid},gid={gid},umask=022,windows_names,nofail 0 0")
}

#[cfg(unix)]
fn current_uid() -> Option<u32> {
    fs::read_to_string("/proc/self/status").ok().and_then(|s| {
        s.lines()
            .find(|l| l.starts_with("Uid:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
    })
}

#[cfg(not(unix))]
fn current_uid() -> Option<u32> {
    None
}

#[cfg(unix)]
fn current_gid() -> Option<u32> {
    fs::read_to_string("/proc/self/status").ok().and_then(|s| {
        s.lines()
            .find(|l| l.starts_with("Gid:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
    })
}

#[cfg(not(unix))]
fn current_gid() -> Option<u32> {
    None
}
