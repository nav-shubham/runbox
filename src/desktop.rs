use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::ProjectEntry;
use crate::platforms::{
    atomic_write_text, detect_terminal_emulator, get_applications_dir, OsKind,
};

pub const DESKTOP_PREFIX: &str = "pytool-";

pub fn desktop_entry_path(name: &str, applications_dir: Option<&Path>) -> PathBuf {
    let owned;
    let dir = match applications_dir {
        Some(d) => d,
        None => {
            owned = get_applications_dir();
            &owned
        }
    };
    dir.join(format!("{DESKTOP_PREFIX}{name}.desktop"))
}

pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'-' | b'.' | b'/' | b':' | b'+' | b'=')
        })
    {
        return s.to_string();
    }
    let escaped = s.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

fn escape_desktop_exec_arg(arg: &str) -> String {
    let escaped = arg
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

pub fn render_desktop_entry(name: &str, shim_path: &Path, project_path: &str) -> String {
    let q_shim = shell_quote(&shim_path.to_string_lossy());
    let bash_script = format!(
        "{q_shim}; __pytool_rc=$?; printf \"\\nPress any key to continue...\"; read -n 1 -s -r || true; echo; exit $__pytool_rc"
    );
    let exec_line = format!("bash -c {}", escape_desktop_exec_arg(&bash_script));
    let comment = if project_path.is_empty() {
        format!("PyTool command: {name}")
    } else {
        format!("PyTool command: {name} ({project_path})")
    };

    let mut lines = vec![
        "[Desktop Entry]".to_string(),
        "Type=Application".to_string(),
        "Version=1.0".to_string(),
        format!("Name={name}"),
        format!("Comment={comment}"),
        format!("Exec={exec_line}"),
        "Terminal=true".to_string(),
        "Categories=Utility;ConsoleOnly;".to_string(),
        format!("X-PyTool-Command={name}"),
    ];
    if let Some(term) = detect_terminal_emulator() {
        lines.push(format!("X-PyTool-Terminal-Hint={term}"));
    }
    lines.push(String::new());
    lines.join("\n")
}

pub fn write_desktop_entry(
    name: &str,
    shim_path: &Path,
    project_path: &str,
    applications_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let target = desktop_entry_path(name, applications_dir);
    let content = render_desktop_entry(name, shim_path, project_path);
    atomic_write_text(&target, &content, "\n", Some(0o644))
        .map_err(|e| format!("Failed to write desktop entry {}: {e}", target.display()))?;
    Ok(target)
}

pub fn remove_desktop_entry(name: &str, applications_dir: Option<&Path>) -> bool {
    let target = desktop_entry_path(name, applications_dir);
    if target.is_file() {
        fs::remove_file(&target).is_ok()
    } else {
        false
    }
}

pub fn sync_desktop_entries(
    projects: &BTreeMap<String, ProjectEntry>,
    commands_dir: &Path,
    applications_dir: Option<&Path>,
) -> Result<(usize, usize), String> {
    let owned;
    let app_dir = match applications_dir {
        Some(d) => d,
        None => {
            owned = get_applications_dir();
            &owned
        }
    };
    fs::create_dir_all(app_dir)
        .map_err(|e| format!("Failed to create {}: {e}", app_dir.display()))?;

    let mut written = 0usize;
    let mut expected = BTreeSet::new();

    for (name, info) in projects {
        if !info.is_supported(OsKind::Linux) {
            continue;
        }
        let shim_path = commands_dir.join(name);
        let target = write_desktop_entry(name, &shim_path, &info.path, Some(app_dir))?;
        if let Some(fname) = target.file_name() {
            expected.insert(fname.to_string_lossy().into_owned());
        }
        written += 1;
    }

    let mut removed = 0usize;
    if OsKind::current() == OsKind::Linux || applications_dir.is_some() {
        if let Ok(entries) = fs::read_dir(app_dir) {
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().into_owned();
                if fname.starts_with(DESKTOP_PREFIX)
                    && fname.ends_with(".desktop")
                    && !expected.contains(&fname)
                    && fs::remove_file(entry.path()).is_ok()
                {
                    removed += 1;
                }
            }
        }
    }

    Ok((written, removed))
}
