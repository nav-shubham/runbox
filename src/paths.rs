use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::platforms::{
    atomic_write_text, default_linux_root, get_current_shell, get_data_dir, get_environment_d_file,
    home_dir, load_local_state, OsKind, DEFAULT_WINDOWS_ROOT,
};

pub const PATH_BLOCK_START: &str = "# >>> runbox >>>";
pub const PATH_BLOCK_END: &str = "# <<< runbox <<<";

pub fn get_projects_root() -> PathBuf {
    for var in ["RUNBOX_HOME", "PYTOOL_HOME"] {
        if let Ok(env_home) = env::var(var) {
            let trimmed = env_home.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                return p.canonicalize().unwrap_or(p);
            }
        }
    }

    let state = load_local_state(None);
    if let Some(root) = state.root {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    // Portable detection: if the binary sits in <root>/bin/runbox[.exe]
    if let Ok(exe) = env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            let name_lower = bin_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if name_lower == "bin" {
                if let Some(root) = bin_dir.parent() {
                    if root.join("runbox").join("config.toml").is_file()
                        || root.join("pytool").join("config.toml").is_file()
                    {
                        return root.to_path_buf();
                    }
                }
            } else if (name_lower == "runbox" || name_lower == "pytool")
                && bin_dir.join("config.toml").is_file()
            {
                if let Some(root) = bin_dir.parent() {
                    return root.to_path_buf();
                }
            }
        }
    }

    if OsKind::current() == OsKind::Linux {
        PathBuf::from(default_linux_root())
    } else {
        PathBuf::from(DEFAULT_WINDOWS_ROOT)
    }
}

pub fn get_launcher_dir() -> PathBuf {
    get_projects_root().join("runbox")
}

pub fn get_commands_dir(os: OsKind) -> PathBuf {
    match os {
        OsKind::Windows => get_launcher_dir().join("commands"),
        OsKind::Linux => get_data_dir(OsKind::Linux).join("commands"),
    }
}

pub fn get_config_path() -> PathBuf {
    let root = get_projects_root();
    let runbox_cfg = root.join("runbox").join("config.toml");
    if runbox_cfg.is_file() {
        return runbox_cfg;
    }
    let legacy_cfg = root.join("pytool").join("config.toml");
    if legacy_cfg.is_file() {
        return legacy_cfg;
    }
    runbox_cfg
}

pub fn get_offline_bin_dir(root_dir: &Path) -> PathBuf {
    root_dir.join("bin")
}

pub fn format_path_expr(directory: &Path) -> String {
    let home = home_dir();
    let home_res = home.canonicalize().unwrap_or_else(|_| home.clone());
    let dir_res = directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_path_buf());
    if let Ok(rel) = dir_res.strip_prefix(&home_res) {
        let rel_posix = rel.to_string_lossy().replace('\\', "/");
        if rel_posix.is_empty() || rel_posix == "." {
            "$HOME".to_string()
        } else {
            format!("$HOME/{rel_posix}")
        }
    } else {
        directory.to_string_lossy().into_owned()
    }
}

pub fn format_env_d_path_expr(directory: &Path) -> String {
    let home = home_dir();
    let home_res = home.canonicalize().unwrap_or_else(|_| home.clone());
    let dir_res = directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_path_buf());
    if let Ok(rel) = dir_res.strip_prefix(&home_res) {
        let rel_posix = rel.to_string_lossy().replace('\\', "/");
        if rel_posix.is_empty() || rel_posix == "." {
            "${HOME}".to_string()
        } else {
            format!("${{HOME}}/{rel_posix}")
        }
    } else {
        directory.to_string_lossy().into_owned()
    }
}

pub fn render_path_block(commands_dir: &Path, shell: &str, wrapper_dir: Option<&Path>) -> String {
    let target_expr = format_path_expr(commands_dir);
    let default_wrap = commands_dir.parent().unwrap_or(commands_dir).join("bin");
    let wrap = wrapper_dir.unwrap_or(&default_wrap);
    let wrap_expr = format_path_expr(wrap);
    let body = if shell == "fish" {
        format!("fish_add_path \"{target_expr}\"\nfish_add_path -p \"{wrap_expr}\"")
    } else {
        format!("export PATH=\"{wrap_expr}:{target_expr}:$PATH\"")
    };
    format!("{PATH_BLOCK_START}\n{body}\n{PATH_BLOCK_END}\n")
}

pub fn render_environment_d_content(commands_dir: &Path, wrapper_dir: Option<&Path>) -> String {
    let target_expr = format_env_d_path_expr(commands_dir);
    let default_wrap = commands_dir.parent().unwrap_or(commands_dir).join("bin");
    let wrap = wrapper_dir.unwrap_or(&default_wrap);
    let wrap_expr = format_env_d_path_expr(wrap);
    format!("PATH={wrap_expr}:{target_expr}:${{PATH}}\n")
}

fn find_managed_blocks(content: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut pos = 0;
    let bytes = content.as_bytes();

    while pos < content.len() {
        let line_start = pos;
        let line_end = content[pos..]
            .find('\n')
            .map(|rel| pos + rel)
            .unwrap_or(content.len());
        let line = &content[line_start..line_end];

        if line == PATH_BLOCK_START {
            let mut scan = if line_end < content.len() {
                line_end + 1
            } else {
                content.len()
            };
            while scan < content.len() {
                let s_end = content[scan..]
                    .find('\n')
                    .map(|rel| scan + rel)
                    .unwrap_or(content.len());
                let s_line = &content[scan..s_end];
                let next_pos = if s_end < bytes.len() {
                    s_end + 1
                } else {
                    content.len()
                };
                if s_line == PATH_BLOCK_END {
                    ranges.push((line_start, next_pos));
                    pos = next_pos;
                    break;
                }
                scan = next_pos;
                if scan >= content.len() {
                    pos = content.len();
                    break;
                }
            }
            continue;
        }

        pos = if line_end < content.len() {
            line_end + 1
        } else {
            content.len()
        };
    }

    ranges
}

pub fn upsert_managed_block(rc_file: &Path, block: &str) -> Result<&'static str, String> {
    let mut norm_block = block.replace("\r\n", "\n");
    if !norm_block.ends_with('\n') {
        norm_block.push('\n');
    }

    if !rc_file.exists() {
        atomic_write_text(rc_file, &norm_block, "\n", None)
            .map_err(|e| format!("Failed to create {}: {e}", rc_file.display()))?;
        return Ok("created");
    }

    let original = fs::read_to_string(rc_file)
        .map_err(|e| format!("Failed to read {}: {e}", rc_file.display()))?
        .replace("\r\n", "\n");
    let ranges = find_managed_blocks(&original);

    if !ranges.is_empty() {
        let (first_start, first_end) = ranges[0];
        if ranges.len() == 1 && original[first_start..first_end] == norm_block {
            return Ok("unchanged");
        }
        let mut new_content = String::new();
        new_content.push_str(&original[..first_start]);
        new_content.push_str(&norm_block);
        let mut cursor = first_end;
        for &(s, e) in &ranges[1..] {
            new_content.push_str(&original[cursor..s]);
            cursor = e;
        }
        new_content.push_str(&original[cursor..]);
        atomic_write_text(rc_file, &new_content, "\n", None)
            .map_err(|e| format!("Failed to update {}: {e}", rc_file.display()))?;
        return Ok("updated");
    }

    let separator = if original.is_empty() || original.ends_with("\n\n") {
        ""
    } else if original.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let new_content = format!("{original}{separator}{norm_block}");
    atomic_write_text(rc_file, &new_content, "\n", None)
        .map_err(|e| format!("Failed to write {}: {e}", rc_file.display()))?;
    Ok("inserted")
}

pub fn remove_managed_block(rc_file: &Path) -> Result<bool, String> {
    if !rc_file.is_file() {
        return Ok(false);
    }
    let original = fs::read_to_string(rc_file)
        .map_err(|e| format!("Failed to read {}: {e}", rc_file.display()))?
        .replace("\r\n", "\n");
    let ranges = find_managed_blocks(&original);
    if ranges.is_empty() {
        return Ok(false);
    }

    let mut new_content = String::new();
    let mut cursor = 0;
    for (s, e) in ranges {
        new_content.push_str(&original[cursor..s]);
        cursor = e;
    }
    new_content.push_str(&original[cursor..]);
    let trimmed = new_content.trim_end_matches('\n');
    let final_text = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    };
    atomic_write_text(rc_file, &final_text, "\n", None)
        .map_err(|e| format!("Failed to update {}: {e}", rc_file.display()))?;
    Ok(true)
}

fn path_entry_matches(content: &str, commands_dir: &Path) -> bool {
    if content.is_empty() {
        return false;
    }
    let norm_target = commands_dir
        .canonicalize()
        .unwrap_or_else(|_| commands_dir.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let raw_str = commands_dir.to_string_lossy().into_owned();
    let expr_home = format_path_expr(commands_dir);
    let expr_envd = format_env_d_path_expr(commands_dir);
    [norm_target, raw_str, expr_home, expr_envd]
        .iter()
        .any(|c| !c.is_empty() && content.contains(c.as_str()))
}

pub fn rc_file_has_path(rc_file: &Path, commands_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(rc_file) else {
        return false;
    };
    let norm = raw.replace("\r\n", "\n");
    let ranges = find_managed_blocks(&norm);
    if let Some(&(s, e)) = ranges.first() {
        return path_entry_matches(&norm[s..e], commands_dir);
    }
    false
}

pub fn environment_d_has_path(env_file: Option<&Path>, commands_dir: &Path) -> bool {
    let owned;
    let path = match env_file {
        Some(p) => p,
        None => {
            owned = get_environment_d_file();
            &owned
        }
    };
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    path_entry_matches(&content, commands_dir)
}

pub fn get_target_rc_files(home: &Path, shell: Option<&str>) -> Vec<(PathBuf, &'static str)> {
    let active_shell = shell
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(get_current_shell);
    let mut targets: Vec<(PathBuf, &'static str)> = Vec::new();

    let mut add = |p: PathBuf, kind: &'static str| {
        if !targets.iter().any(|(existing, _)| existing == &p) {
            targets.push((p, kind));
        }
    };

    add(home.join(".profile"), "sh");

    match active_shell.as_str() {
        "zsh" => add(home.join(".zshrc"), "zsh"),
        "bash" => add(home.join(".bashrc"), "bash"),
        "fish" => add(
            home.join(".config").join("fish").join("config.fish"),
            "fish",
        ),
        _ => {}
    }

    for (rc, kind) in [(home.join(".bashrc"), "bash"), (home.join(".zshrc"), "zsh")] {
        if rc.is_file() {
            add(rc, kind);
        }
    }

    targets
}

pub fn is_in_current_path(directory: &Path) -> bool {
    let raw_path = match env::var_os("PATH") {
        Some(v) => v,
        None => return false,
    };
    is_dir_in_path_list(directory, &env::split_paths(&raw_path).collect::<Vec<_>>())
}

pub fn is_dir_in_path_list(directory: &Path, parts: &[PathBuf]) -> bool {
    let target = directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_path_buf());
    let target_cmp = normalize_path_cmp(&target);

    for part in parts {
        let p_str = part.to_string_lossy();
        let trimmed = p_str.trim();
        if trimmed.is_empty() {
            continue;
        }
        let expanded = crate::platforms::expand_env_vars(trimmed);
        let cand_path = PathBuf::from(&expanded);
        let cand_res = cand_path.canonicalize().unwrap_or(cand_path);
        if normalize_path_cmp(&cand_res) == target_cmp {
            return true;
        }
    }
    false
}

fn normalize_path_cmp(path: &Path) -> String {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches(['/', '\\']);
    if cfg!(windows) {
        trimmed.replace('/', "\\").to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub fn setup_linux_path(
    commands_dir: &Path,
    home: &Path,
    shell: Option<&str>,
    wrapper_dir: Option<&Path>,
) -> Result<Vec<(PathBuf, &'static str)>, String> {
    let default_wrap = commands_dir.parent().unwrap_or(commands_dir).join("bin");
    let wrap = wrapper_dir.unwrap_or(&default_wrap);
    let mut results = Vec::new();

    for (rc_path, kind) in get_target_rc_files(home, shell) {
        let block = render_path_block(commands_dir, kind, Some(wrap));
        let action = upsert_managed_block(&rc_path, &block)?;
        results.push((rc_path, action));
    }

    let env_d_file = home
        .join(".config")
        .join("environment.d")
        .join("runbox.conf");
    let env_d_content = render_environment_d_content(commands_dir, Some(wrap));
    let action = if env_d_file.is_file() {
        let existing = fs::read_to_string(&env_d_file).unwrap_or_default();
        if existing == env_d_content {
            "unchanged"
        } else {
            atomic_write_text(&env_d_file, &env_d_content, "\n", None)
                .map_err(|e| format!("Failed to update {}: {e}", env_d_file.display()))?;
            "updated"
        }
    } else {
        atomic_write_text(&env_d_file, &env_d_content, "\n", None)
            .map_err(|e| format!("Failed to create {}: {e}", env_d_file.display()))?;
        "created"
    };
    results.push((env_d_file, action));

    Ok(results)
}

// ---------------------------------------------------------------------------
// Windows User PATH Registry helpers
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win_reg {
    use std::env;
    use std::path::{Path, PathBuf};
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, TRUE};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_VALUE_TYPE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    use super::is_dir_in_path_list;

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_path_key(hive: HKEY, subkey: &str) -> (Vec<String>, REG_VALUE_TYPE) {
        let subkey_w = to_wide_null(subkey);
        let value_w = to_wide_null("Path");
        let mut hkey: HKEY = ptr::null_mut();

        unsafe {
            if RegOpenKeyExW(hive, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
                return (Vec::new(), REG_EXPAND_SZ);
            }

            let mut vtype: REG_VALUE_TYPE = REG_EXPAND_SZ;
            let mut size: u32 = 0;
            let res = RegQueryValueExW(
                hkey,
                value_w.as_ptr(),
                ptr::null_mut(),
                &mut vtype,
                ptr::null_mut(),
                &mut size,
            );
            if res != ERROR_SUCCESS || size == 0 {
                RegCloseKey(hkey);
                return (Vec::new(), REG_EXPAND_SZ);
            }

            let mut buf = vec![0u8; size as usize];
            let res2 = RegQueryValueExW(
                hkey,
                value_w.as_ptr(),
                ptr::null_mut(),
                &mut vtype,
                buf.as_mut_ptr(),
                &mut size,
            );
            RegCloseKey(hkey);

            if res2 != ERROR_SUCCESS {
                return (Vec::new(), vtype);
            }

            let u16s: Vec<u16> = buf[..size as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            let end = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
            let decoded = String::from_utf16_lossy(&u16s[..end]);
            let parts = decoded
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            (parts, vtype)
        }
    }

    pub fn get_user_path_from_registry() -> (Vec<String>, u32) {
        read_path_key(HKEY_CURRENT_USER, "Environment")
    }

    pub fn get_system_path_from_registry() -> Vec<String> {
        read_path_key(
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        )
        .0
    }

    pub fn is_in_user_path(directory: &Path) -> bool {
        let (parts, _) = get_user_path_from_registry();
        let path_bufs: Vec<PathBuf> = parts.into_iter().map(PathBuf::from).collect();
        is_dir_in_path_list(directory, &path_bufs)
    }

    pub fn broadcast_environment_change() {
        let env_w = to_wide_null("Environment");
        let mut result: usize = 0;
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env_w.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                &mut result,
            );
        }
    }

    pub fn add_to_user_path(directory: &Path) -> Result<bool, String> {
        let dir_res = directory
            .canonicalize()
            .unwrap_or_else(|_| directory.to_path_buf());
        // Strip Windows extended-length prefix \\?\ if present
        let dir_str = strip_verbatim_prefix(&dir_res.to_string_lossy());
        let clean_dir = PathBuf::from(&dir_str);

        if is_in_user_path(&clean_dir) {
            return Ok(false);
        }

        let (parts, reg_type) = get_user_path_from_registry();
        let mut new_parts = vec![dir_str.clone()];
        let mut seen = vec![dir_str.to_ascii_lowercase()];

        for p in parts {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                let lower = trimmed.to_ascii_lowercase();
                if !seen.contains(&lower) {
                    seen.push(lower);
                    new_parts.push(trimmed.to_string());
                }
            }
        }
        let joined = new_parts.join(";");
        let wide = to_wide_null(&joined);
        let bytes: Vec<u8> = wide.iter().flat_map(|c| c.to_le_bytes()).collect();

        let subkey_w = to_wide_null("Environment");
        let value_w = to_wide_null("Path");
        let mut hkey: HKEY = ptr::null_mut();

        unsafe {
            let open_res = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_READ | KEY_WRITE,
                &mut hkey,
            );
            if open_res != ERROR_SUCCESS {
                return Err(format!(
                    "Failed to open HKCU\\Environment (error {open_res})"
                ));
            }
            let write_type = if reg_type == 0 {
                REG_EXPAND_SZ
            } else {
                reg_type
            };
            let set_res = RegSetValueExW(
                hkey,
                value_w.as_ptr(),
                0,
                write_type,
                bytes.as_ptr(),
                bytes.len() as u32,
            );
            RegCloseKey(hkey);
            if set_res != ERROR_SUCCESS {
                return Err(format!("Failed to update User PATH (error {set_res})"));
            }
        }

        let current_env = env::var("PATH").unwrap_or_default();
        if !current_env
            .to_ascii_lowercase()
            .contains(&dir_str.to_ascii_lowercase())
        {
            env::set_var("PATH", format!("{dir_str};{current_env}"));
        }

        let _ = TRUE;
        broadcast_environment_change();
        Ok(true)
    }

    fn strip_verbatim_prefix(s: &str) -> String {
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            if let Some(unc) = rest.strip_prefix(r"UNC\") {
                return format!(r"\\{unc}");
            }
            return rest.to_string();
        }
        s.to_string()
    }
}

#[cfg(windows)]
pub use win_reg::{
    add_to_user_path, broadcast_environment_change, get_system_path_from_registry,
    get_user_path_from_registry, is_in_user_path,
};

#[cfg(not(windows))]
pub fn get_user_path_from_registry() -> (Vec<String>, u32) {
    let raw = env::var("PATH").unwrap_or_default();
    (
        raw.split(':')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        1,
    )
}

#[cfg(not(windows))]
pub fn get_system_path_from_registry() -> Vec<String> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn is_in_user_path(directory: &Path) -> bool {
    is_in_current_path(directory)
}

#[cfg(not(windows))]
pub fn broadcast_environment_change() {}

#[cfg(not(windows))]
pub fn add_to_user_path(_directory: &Path) -> Result<bool, String> {
    Ok(false)
}
