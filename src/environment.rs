use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::ProjectEntry;
use crate::platforms::{
    expand_env_vars, get_linux_venv_base_dir, get_uv_cache_dir, is_absolute_any_os, OsKind,
};

pub fn get_linux_venv_dir(project_dir: &Path, entry: Option<&ProjectEntry>) -> PathBuf {
    if let Some(info) = entry {
        if let Some(override_raw) = info.effective_venv_override(OsKind::Linux) {
            let expanded = expand_env_vars(override_raw);
            let mut p = PathBuf::from(&expanded);
            if !p.is_absolute() {
                p = project_dir.join(p);
            }
            let is_py_bin = p
                .file_name()
                .map(|n| n.to_string_lossy().starts_with("python"))
                .unwrap_or(false)
                && p.parent()
                    .and_then(|par| par.file_name())
                    .map(|n| n == "bin")
                    .unwrap_or(false);
            if is_py_bin {
                return p
                    .parent()
                    .and_then(|par| par.parent())
                    .unwrap_or(&p)
                    .to_path_buf();
            }
            return p;
        }
    }
    let name = project_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());
    get_linux_venv_base_dir().join(name)
}

pub fn get_expected_project_python(
    project_dir: &Path,
    entry: Option<&ProjectEntry>,
    os: OsKind,
) -> PathBuf {
    let override_raw = entry.and_then(|e| e.effective_venv_override(os));

    if os == OsKind::Windows {
        if let Some(raw) = override_raw {
            let expanded = expand_env_vars(raw);
            let mut p = PathBuf::from(&expanded);
            if !is_absolute_any_os(&expanded) {
                p = project_dir.join(p);
            }
            let fname = p
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if fname.ends_with(".exe") || fname.starts_with("python") {
                return p;
            }
            return p.join("Scripts").join("python.exe");
        }
        return project_dir.join(".venv").join("Scripts").join("python.exe");
    }

    if let Some(raw) = override_raw {
        let expanded = expand_env_vars(raw);
        let mut p = PathBuf::from(&expanded);
        if !p.is_absolute() {
            p = project_dir.join(p);
        }
        let is_py_bin = p
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("python"))
            .unwrap_or(false)
            && p.parent()
                .and_then(|par| par.file_name())
                .map(|n| n == "bin")
                .unwrap_or(false);
        if is_py_bin {
            return p;
        }
        return p.join("bin").join("python");
    }

    get_linux_venv_dir(project_dir, entry)
        .join("bin")
        .join("python")
}

/// Find the existing Python executable in the current OS's virtual environment.
/// Strictly NEVER inspects or returns the other OS's virtual environment.
pub fn find_project_python(
    project_dir: &Path,
    entry: Option<&ProjectEntry>,
    os: OsKind,
) -> Option<PathBuf> {
    if os == OsKind::Windows {
        let mut candidates = Vec::new();
        if let Some(raw) = entry.and_then(|e| e.effective_venv_override(OsKind::Windows)) {
            let expanded = expand_env_vars(raw);
            let mut p = PathBuf::from(&expanded);
            if !is_absolute_any_os(&expanded) {
                p = project_dir.join(p);
            }
            candidates.push(p.join("Scripts").join("python.exe"));
            candidates.push(p.join("Scripts").join("python"));
            candidates.push(p);
        }
        candidates.push(project_dir.join(".venv").join("Scripts").join("python.exe"));
        candidates.push(project_dir.join("venv").join("Scripts").join("python.exe"));
        candidates.push(project_dir.join(".venv").join("Scripts").join("python"));
        candidates.push(project_dir.join("venv").join("Scripts").join("python"));
        return candidates.into_iter().find(|c| c.is_file());
    }

    // Linux: NEVER inspect <project_dir>/.venv or <project_dir>/venv on NTFS!
    let expected = get_expected_project_python(project_dir, entry, OsKind::Linux);
    if expected.is_file() {
        Some(expected)
    } else {
        None
    }
}

pub fn setup_project_environment(
    project_dir: &Path,
    entry: Option<&ProjectEntry>,
    os: OsKind,
    frozen: bool,
) -> Result<PathBuf, String> {
    let proj_dir = project_dir
        .canonicalize()
        .unwrap_or_else(|_| project_dir.to_path_buf());
    if !proj_dir.is_dir() {
        return Err(format!(
            "Project directory not found: {}",
            proj_dir.display()
        ));
    }

    let pyproject = proj_dir.join("pyproject.toml");
    let reqs = proj_dir.join("requirements.txt");

    if os == OsKind::Linux {
        let venv_dir = get_linux_venv_dir(&proj_dir, entry);
        if let Some(parent) = venv_dir.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("Failed to create venv parent dir {}: {e}", parent.display())
            })?;
        }

        let cache_dir = env::var("UV_CACHE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(get_uv_cache_dir);
        let _ = fs::create_dir_all(&cache_dir);

        let uv_bin = find_uv_executable();

        if pyproject.is_file() {
            let mut cmd = Command::new(&uv_bin);
            cmd.arg("sync");
            if frozen {
                cmd.arg("--frozen");
            }
            cmd.current_dir(&proj_dir)
                .env("UV_PROJECT_ENVIRONMENT", &venv_dir)
                .env("UV_CACHE_DIR", &cache_dir);
            println!(
                "Syncing Linux environment at {} from pyproject.toml...",
                venv_dir.display()
            );
            let status = cmd
                .status()
                .map_err(|e| format!("Failed to execute uv: {e}"))?;
            if !status.success() {
                return Err(format!(
                    "uv sync failed for {} (exit {:?})",
                    proj_dir.display(),
                    status.code()
                ));
            }
        } else if reqs.is_file() {
            let py_bin = venv_dir.join("bin").join("python");
            if !py_bin.is_file() {
                println!(
                    "Creating Linux virtual environment at {}...",
                    venv_dir.display()
                );
                let status = Command::new(&uv_bin)
                    .arg("venv")
                    .arg(&venv_dir)
                    .current_dir(&proj_dir)
                    .env("UV_PROJECT_ENVIRONMENT", &venv_dir)
                    .env("UV_CACHE_DIR", &cache_dir)
                    .status()
                    .map_err(|e| format!("Failed to execute uv venv: {e}"))?;
                if !status.success() {
                    return Err(format!(
                        "Failed to create virtual environment at {}",
                        venv_dir.display()
                    ));
                }
            }
            println!("Installing dependencies from requirements.txt...");
            let status = Command::new(&uv_bin)
                .args(["pip", "install", "--python"])
                .arg(&py_bin)
                .arg("-r")
                .arg(&reqs)
                .current_dir(&proj_dir)
                .env("UV_PROJECT_ENVIRONMENT", &venv_dir)
                .env("UV_CACHE_DIR", &cache_dir)
                .status()
                .map_err(|e| format!("Failed to execute uv pip install: {e}"))?;
            if !status.success() {
                return Err(format!(
                    "uv pip install failed for {} (exit {:?})",
                    proj_dir.display(),
                    status.code()
                ));
            }
        } else {
            let py_bin = venv_dir.join("bin").join("python");
            if !py_bin.is_file() {
                println!(
                    "Creating Linux virtual environment at {}...",
                    venv_dir.display()
                );
                let status = Command::new(&uv_bin)
                    .arg("venv")
                    .arg(&venv_dir)
                    .current_dir(&proj_dir)
                    .env("UV_PROJECT_ENVIRONMENT", &venv_dir)
                    .env("UV_CACHE_DIR", &cache_dir)
                    .status()
                    .map_err(|e| format!("Failed to execute uv venv: {e}"))?;
                if !status.success() {
                    return Err(format!(
                        "Failed to create virtual environment at {}",
                        venv_dir.display()
                    ));
                }
            } else {
                println!(
                    "Virtual environment already exists at {}.",
                    venv_dir.display()
                );
            }
        }

        return Ok(venv_dir);
    }

    // Windows: keep venv strictly inside the project folder (or venv_windows override)
    let venv_dir = if let Some(raw) = entry.and_then(|e| e.effective_venv_override(OsKind::Windows))
    {
        let expanded = expand_env_vars(raw);
        let p = PathBuf::from(&expanded);
        if is_absolute_any_os(&expanded) {
            p
        } else {
            proj_dir.join(p)
        }
    } else {
        proj_dir.join(".venv")
    };

    let uv_bin = find_uv_executable();

    if pyproject.is_file() && proj_dir.join("uv.lock").is_file() {
        let mut cmd = Command::new(&uv_bin);
        cmd.arg("sync");
        if frozen {
            cmd.arg("--frozen");
        }
        cmd.current_dir(&proj_dir)
            .env("UV_PROJECT_ENVIRONMENT", &venv_dir);
        println!(
            "Syncing Windows environment at {} from pyproject.toml...",
            venv_dir.display()
        );
        let status = cmd
            .status()
            .map_err(|e| format!("Failed to execute uv sync: {e}"))?;
        if !status.success() {
            return Err(format!(
                "uv sync failed for {} (exit {:?})",
                proj_dir.display(),
                status.code()
            ));
        }
        return Ok(venv_dir);
    }

    if !venv_dir.is_dir() {
        println!("Creating virtual environment in {}...", venv_dir.display());
        let status = Command::new(&uv_bin)
            .arg("venv")
            .arg(&venv_dir)
            .current_dir(&proj_dir)
            .status()
            .map_err(|e| format!("Failed to execute uv venv: {e}"))?;
        if !status.success() {
            return Err("Failed to create virtual environment with uv.".to_string());
        }
    }

    let py_exe = venv_dir.join("Scripts").join("python.exe");
    if pyproject.is_file() {
        println!("Syncing dependencies from pyproject.toml...");
        let status = Command::new(&uv_bin)
            .args(["pip", "install", "--python"])
            .arg(&py_exe)
            .args(["-e", "."])
            .current_dir(&proj_dir)
            .status()
            .map_err(|e| format!("Failed to execute uv pip install: {e}"))?;
        if !status.success() {
            return Err("uv pip install -e . failed.".to_string());
        }
    } else if reqs.is_file() {
        println!("Installing dependencies from requirements.txt...");
        let status = Command::new(&uv_bin)
            .args(["pip", "install", "--python"])
            .arg(&py_exe)
            .args(["-r", "requirements.txt"])
            .current_dir(&proj_dir)
            .status()
            .map_err(|e| format!("Failed to execute uv pip install: {e}"))?;
        if !status.success() {
            return Err("uv pip install -r requirements.txt failed.".to_string());
        }
    } else {
        println!("No requirements.txt or pyproject.toml found. Virtual environment ready.");
    }

    Ok(venv_dir)
}

fn find_uv_executable() -> String {
    if let Some(p) = crate::platforms::find_executable_on_path("uv") {
        return p.to_string_lossy().into_owned();
    }
    "uv".to_string()
}
