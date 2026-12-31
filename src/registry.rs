use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::collisions::check_collision;
use crate::config::{
    get_effective_root, join_posix_rel, load_config, parse_entry, resolve_project_path,
    resolve_target_path, save_config, to_portable_project_path, CwdMode, ParsedEntry, ProjectEntry,
    ProjectType,
};
use crate::desktop::{remove_desktop_entry, shell_quote, write_desktop_entry};
use crate::environment::get_expected_project_python;
use crate::paths::{get_commands_dir, get_projects_root};
use crate::platforms::{atomic_write_text, shim_filename, OsKind, SUPPORTED_PLATFORMS};

pub const ENTRY_POINT_CANDIDATES: &[&str] = &["main.py", "app.py", "cli.py", "run.py"];

pub fn sanitize_command_name(name: &str) -> Result<String, String> {
    let clean = name.trim();
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "Invalid command name '{name}'. Name must contain only alphanumeric characters, underscores, and hyphens."
        ));
    }
    Ok(clean.to_string())
}

pub fn detect_entry_point(project_dir: &Path) -> Option<String> {
    for candidate in ENTRY_POINT_CANDIDATES {
        if project_dir.join(candidate).is_file() {
            return Some((*candidate).to_string());
        }
    }
    None
}

pub fn render_windows_shim(name: &str) -> String {
    format!("@echo off\r\npytool run {name} -- %*\r\n")
}

pub fn render_linux_python_shim(
    name: &str,
    project_dir: &Path,
    entry: &str,
    venv_python: &Path,
    cwd_mode: CwdMode,
) -> String {
    let parsed = parse_entry(entry);
    let q_venv = shell_quote(&venv_python.to_string_lossy());
    let q_proj = shell_quote(&project_dir.to_string_lossy());
    let q_name = name.replace('"', "\\\"");

    let mut lines = vec![
        "#!/usr/bin/env bash".to_string(),
        "export PYTHONPYCACHEPREFIX=\"$HOME/.cache/pytool/pycache\"".to_string(),
        format!("VENV_PYTHON={q_venv}"),
        "if [ ! -x \"$VENV_PYTHON\" ]; then".to_string(),
        format!("    echo \"ERROR: Command '{q_name}': virtual environment Python not found: $VENV_PYTHON\" >&2"),
        format!("    echo \"Run: pytool env {q_name}\" >&2"),
        "    exit 1".to_string(),
        "fi".to_string(),
    ];

    match parsed {
        ParsedEntry::Module(mod_name) => {
            let q_mod = shell_quote(&mod_name);
            if cwd_mode == CwdMode::Project {
                lines.push(format!("cd {q_proj} || exit 1"));
            }
            lines.push(format!("exec \"$VENV_PYTHON\" -m {q_mod} \"$@\""));
        }
        ParsedEntry::Script(rel) => {
            let entry_path = join_posix_rel(project_dir, &rel);
            let q_entry = shell_quote(&entry_path.to_string_lossy());
            lines.push(format!("ENTRY={q_entry}"));
            lines.push("if [ ! -f \"$ENTRY\" ]; then".to_string());
            lines.push(format!(
                "    echo \"ERROR: Command '{q_name}': entry point not found: $ENTRY\" >&2"
            ));
            lines.push("    echo \"Run: pytool doctor\" >&2".to_string());
            lines.push("    exit 1".to_string());
            lines.push("fi".to_string());
            if cwd_mode == CwdMode::Project {
                lines.push(format!("cd {q_proj} || exit 1"));
            }
            lines.push("exec \"$VENV_PYTHON\" \"$ENTRY\" \"$@\"".to_string());
        }
    }

    lines.push(String::new());
    lines.join("\n")
}

pub fn render_linux_exec_shim(
    name: &str,
    project_dir: &Path,
    target_path: &Path,
    cwd_mode: CwdMode,
) -> String {
    let q_target = shell_quote(&target_path.to_string_lossy());
    let q_proj = shell_quote(&project_dir.to_string_lossy());
    let q_name = name.replace('"', "\\\"");

    let mut lines = vec![
        "#!/usr/bin/env bash".to_string(),
        format!("TARGET={q_target}"),
        "if [ ! -f \"$TARGET\" ]; then".to_string(),
        format!("    echo \"ERROR: Command '{q_name}': executable target not found: $TARGET\" >&2"),
        "    echo \"Run: pytool doctor\" >&2".to_string(),
        "    exit 1".to_string(),
        "fi".to_string(),
    ];

    if cwd_mode == CwdMode::Project {
        lines.push(format!("cd {q_proj} || exit 1"));
    }
    lines.push("exec \"$TARGET\" \"$@\"".to_string());
    lines.push(String::new());
    lines.join("\n")
}

pub struct WriteShimOptions<'a> {
    pub commands_dir: Option<&'a Path>,
    pub project_dir: Option<&'a Path>,
    pub root_dir: Option<&'a Path>,
    pub entry: Option<&'a str>,
    pub venv_python: Option<&'a Path>,
    pub project_info: Option<&'a ProjectEntry>,
    pub os: OsKind,
}

pub fn write_shim(name: &str, opts: WriteShimOptions<'_>) -> Result<PathBuf, String> {
    let owned_cmd_dir;
    let cmd_dir = match opts.commands_dir {
        Some(d) => d,
        None => {
            owned_cmd_dir = get_commands_dir(opts.os);
            &owned_cmd_dir
        }
    };
    fs::create_dir_all(cmd_dir)
        .map_err(|e| format!("Failed to create commands dir {}: {e}", cmd_dir.display()))?;

    let shim_path = cmd_dir.join(shim_filename(name, opts.os));

    if opts.os == OsKind::Windows {
        let content = render_windows_shim(name);
        atomic_write_text(&shim_path, &content, "\r\n", None)
            .map_err(|e| format!("Failed to write shim {}: {e}", shim_path.display()))?;
        return Ok(shim_path);
    }

    let proj_dir = opts
        .project_dir
        .ok_or_else(|| format!("project_dir is required to generate Linux shim for '{name}'."))?;

    let is_exec = opts
        .project_info
        .map(|i| i.project_type == ProjectType::Exec)
        .unwrap_or(false);

    let content = if is_exec {
        let info = opts.project_info.expect("checked");
        let Some(raw_target) = info.effective_target(OsKind::Linux) else {
            return Err(format!(
                "Command '{name}' has no Linux target configured."
            ));
        };
        let eff_root = opts
            .root_dir
            .map(PathBuf::from)
            .unwrap_or_else(get_projects_root);
        let target_path = resolve_target_path(&raw_target, &eff_root, proj_dir);
        render_linux_exec_shim(name, proj_dir, &target_path, info.effective_cwd_mode())
    } else {
        let eff_entry = opts
            .entry
            .map(str::to_string)
            .or_else(|| opts.project_info.map(|i| i.effective_entry(OsKind::Linux)))
            .unwrap_or_else(|| "main.py".to_string());
        let owned_py;
        let eff_python = match opts.venv_python {
            Some(p) => p,
            None => {
                owned_py = get_expected_project_python(proj_dir, opts.project_info, OsKind::Linux);
                &owned_py
            }
        };
        let cwd_mode = opts
            .project_info
            .map(ProjectEntry::effective_cwd_mode)
            .unwrap_or(CwdMode::Project);
        render_linux_python_shim(name, proj_dir, &eff_entry, eff_python, cwd_mode)
    };

    atomic_write_text(&shim_path, &content, "\n", Some(0o755))
        .map_err(|e| format!("Failed to write shim {}: {e}", shim_path.display()))?;
    Ok(shim_path)
}

pub fn remove_shim(name: &str, commands_dir: Option<&Path>, os: OsKind) -> bool {
    let owned_dir;
    let dir = match commands_dir {
        Some(d) => d,
        None => {
            owned_dir = get_commands_dir(os);
            &owned_dir
        }
    };
    let shim_path = dir.join(shim_filename(name, os));
    if shim_path.is_file() {
        fs::remove_file(&shim_path).is_ok()
    } else {
        false
    }
}

#[derive(Default)]
pub struct AddProjectOptions<'a> {
    pub name: &'a str,
    pub project_dir: Option<&'a Path>,
    pub project_type: ProjectType,
    pub entry: Option<&'a str>,
    pub target_windows: Option<&'a str>,
    pub target_linux: Option<&'a str>,
    pub platforms: Option<Vec<String>>,
    pub entry_windows: Option<&'a str>,
    pub entry_linux: Option<&'a str>,
    pub venv_windows: Option<&'a str>,
    pub venv_linux: Option<&'a str>,
    pub cwd: Option<CwdMode>,
    pub config_path: Option<&'a Path>,
    pub commands_dir: Option<&'a Path>,
    pub root_dir: Option<&'a Path>,
    pub applications_dir: Option<&'a Path>,
    pub os: Option<OsKind>,
    pub write_desktop: bool,
}

pub fn add_project(opts: AddProjectOptions<'_>) -> Result<ProjectEntry, String> {
    let target_os = opts.os.unwrap_or_else(OsKind::current);
    let clean_name = sanitize_command_name(opts.name)?;
    let owned_cmd_dir;
    let eff_commands_dir = match opts.commands_dir {
        Some(d) => d,
        None => {
            owned_cmd_dir = get_commands_dir(target_os);
            &owned_cmd_dir
        }
    };

    if let Some(reason) = check_collision(&clean_name, Some(eff_commands_dir), target_os) {
        return Err(format!("Cannot register '{clean_name}': {reason}"));
    }

    let eff_root = opts
        .root_dir
        .map(PathBuf::from)
        .unwrap_or_else(get_projects_root);
    let eff_root = eff_root.canonicalize().unwrap_or(eff_root);

    let mut cfg = load_config(opts.config_path, true)?;

    let record = match opts.project_type {
        ProjectType::Python => {
            let proj_path = opts
                .project_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| eff_root.join(&clean_name));
            let proj_path = proj_path.canonicalize().unwrap_or(proj_path);
            if !proj_path.is_dir() {
                return Err(format!(
                    "Project directory does not exist: {}",
                    proj_path.display()
                ));
            }

            let chosen_entry = if let Some(e) = opts.entry {
                match parse_entry(e) {
                    ParsedEntry::Module(m) => format!("-m {m}"),
                    ParsedEntry::Script(rel) => {
                        let entry_file = join_posix_rel(&proj_path, &rel);
                        if !entry_file.is_file() {
                            return Err(format!(
                                "Specified entry point '{e}' does not exist in {}",
                                proj_path.display()
                            ));
                        }
                        rel
                    }
                }
            } else if let Some(detected) = detect_entry_point(&proj_path) {
                detected
            } else {
                let py_files: Vec<String> = fs::read_dir(&proj_path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        if p.is_file() && p.extension().is_some_and(|ext| ext == "py") {
                            p.file_name().map(|n| n.to_string_lossy().into_owned())
                        } else {
                            None
                        }
                    })
                    .collect();
                if py_files.len() == 1 {
                    py_files[0].clone()
                } else {
                    let found = if py_files.is_empty() {
                        "none".to_string()
                    } else {
                        py_files.join(", ")
                    };
                    return Err(format!(
                        "Could not automatically detect entry point in {}. Please specify with --entry (found: {found})",
                        proj_path.display()
                    ));
                }
            };

            let portable_path = to_portable_project_path(&proj_path, &eff_root);
            let platforms = opts.platforms.unwrap_or_else(|| {
                SUPPORTED_PLATFORMS.iter().map(|s| s.to_string()).collect()
            });

            ProjectEntry {
                project_type: ProjectType::Python,
                path: portable_path,
                entry: Some(chosen_entry),
                entry_windows: opts.entry_windows.map(|s| s.trim().replace('\\', "/")),
                entry_linux: opts.entry_linux.map(|s| s.trim().replace('\\', "/")),
                target_windows: None,
                target_linux: None,
                venv_windows: opts.venv_windows.map(|s| s.trim().to_string()),
                venv_linux: opts.venv_linux.map(|s| s.trim().to_string()),
                cwd: opts.cwd,
                platforms,
            }
        }
        ProjectType::Exec => {
            if opts.target_windows.is_none() && opts.target_linux.is_none() {
                return Err(
                    "For type 'exec', specify at least one of --target-windows or --target-linux."
                        .to_string(),
                );
            }

            let tw = opts
                .target_windows
                .map(|raw| normalize_target_for_config(raw, &eff_root, OsKind::Windows));
            let tl = opts
                .target_linux
                .map(|raw| normalize_target_for_config(raw, &eff_root, OsKind::Linux));

            let base_dir = if let Some(p) = opts.project_dir {
                p.to_path_buf()
            } else {
                let active_target = match target_os {
                    OsKind::Windows => tw.as_deref().or(tl.as_deref()),
                    OsKind::Linux => tl.as_deref().or(tw.as_deref()),
                };
                if let Some(t) = active_target {
                    let resolved = resolve_target_path(t, &eff_root, &eff_root);
                    resolved
                        .parent()
                        .unwrap_or(&eff_root)
                        .to_path_buf()
                } else {
                    eff_root.clone()
                }
            };

            let portable_path = to_portable_project_path(&base_dir, &eff_root);
            let platforms = opts.platforms.unwrap_or_else(|| {
                let mut ps = Vec::new();
                if tw.is_some() {
                    ps.push("windows".to_string());
                }
                if tl.is_some() {
                    ps.push("linux".to_string());
                }
                ps
            });

            ProjectEntry {
                project_type: ProjectType::Exec,
                path: portable_path,
                entry: None,
                entry_windows: None,
                entry_linux: None,
                target_windows: tw,
                target_linux: tl,
                venv_windows: None,
                venv_linux: None,
                cwd: opts.cwd,
                platforms,
            }
        }
    };

    cfg.projects.insert(clean_name.clone(), record.clone());
    save_config(&cfg, opts.config_path)?;

    if record.is_supported(target_os) {
        let can_write_shim = match record.project_type {
            ProjectType::Python => true,
            ProjectType::Exec => record.effective_target(target_os).is_some(),
        };
        if can_write_shim {
            let proj_dir = resolve_project_path(&record.path, Some(&eff_root), None, target_os);
            let shim_path = write_shim(
                &clean_name,
                WriteShimOptions {
                    commands_dir: Some(eff_commands_dir),
                    project_dir: Some(&proj_dir),
                    root_dir: Some(&eff_root),
                    entry: None,
                    venv_python: None,
                    project_info: Some(&record),
                    os: target_os,
                },
            )?;
            if target_os == OsKind::Linux && opts.write_desktop {
                write_desktop_entry(&clean_name, &shim_path, &record.path, opts.applications_dir)?;
            }
        }
    }

    Ok(record)
}

fn normalize_target_for_config(raw: &str, root_dir: &Path, target_os: OsKind) -> String {
    let trimmed = raw.trim();
    if target_os == OsKind::current() {
        let p = PathBuf::from(trimmed);
        if p.exists() {
            return to_portable_project_path(&p, root_dir);
        }
    }
    trimmed.replace('\\', "/")
}

pub fn remove_project(
    name: &str,
    config_path: Option<&Path>,
    commands_dir: Option<&Path>,
    applications_dir: Option<&Path>,
    os: OsKind,
) -> Result<bool, String> {
    let mut cfg = load_config(config_path, true)?;
    if cfg.projects.remove(name).is_none() {
        return Ok(false);
    }
    save_config(&cfg, config_path)?;
    remove_shim(name, commands_dir, os);
    if os == OsKind::Linux {
        remove_desktop_entry(name, applications_dir);
    }
    Ok(true)
}

pub fn sync_shims(
    config_path: Option<&Path>,
    commands_dir: Option<&Path>,
    root_dir: Option<&Path>,
    os: OsKind,
) -> Result<usize, String> {
    let cfg = load_config(config_path, true)?;
    let owned_cmd_dir;
    let eff_commands_dir = match commands_dir {
        Some(d) => d,
        None => {
            owned_cmd_dir = get_commands_dir(os);
            &owned_cmd_dir
        }
    };
    let eff_root = root_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| get_effective_root(Some(&cfg), os));

    fs::create_dir_all(eff_commands_dir).map_err(|e| {
        format!(
            "Failed to create commands directory {}: {e}",
            eff_commands_dir.display()
        )
    })?;

    let mut count = 0usize;
    let mut expected = BTreeSet::new();

    for (name, info) in &cfg.projects {
        if !info.is_supported(os) {
            continue;
        }
        if info.project_type == ProjectType::Exec && info.effective_target(os).is_none() {
            continue;
        }
        let proj_dir = resolve_project_path(&info.path, Some(&eff_root), None, os);
        let shim_path = write_shim(
            name,
            WriteShimOptions {
                commands_dir: Some(eff_commands_dir),
                project_dir: Some(&proj_dir),
                root_dir: Some(&eff_root),
                entry: None,
                venv_python: None,
                project_info: Some(info),
                os,
            },
        )?;
        if let Some(fname) = shim_path.file_name() {
            expected.insert(fname.to_string_lossy().into_owned());
        }
        count += 1;
    }

    if let Ok(entries) = fs::read_dir(eff_commands_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if os == OsKind::Windows
                && !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
            {
                continue;
            }
            let fname = entry.file_name().to_string_lossy().into_owned();
            if !expected.contains(&fname) {
                let _ = fs::remove_file(path);
            }
        }
    }

    Ok(count)
}
