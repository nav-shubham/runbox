use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::{
    get_effective_root, join_posix_rel, load_config, parse_entry, resolve_project_path,
    resolve_target_path, CwdMode, ParsedEntry, ProjectEntry, ProjectType,
};
use crate::console::{install_parent_ctrl_c_handler, pause_if_fresh_console};
use crate::environment::{find_project_python, get_expected_project_python};
use crate::platforms::{get_pycache_dir, OsKind};

pub fn run_project(name: &str, args: &[String]) -> i32 {
    let code = run_project_inner(name, args, None, None, OsKind::current());
    pause_if_fresh_console();
    code
}

pub fn run_project_with_context(
    name: &str,
    args: &[String],
    config_path: Option<&Path>,
    root_override: Option<&Path>,
    os: OsKind,
) -> i32 {
    run_project_inner(name, args, config_path, root_override, os)
}

fn run_project_inner(
    name: &str,
    args: &[String],
    config_path: Option<&Path>,
    root_override: Option<&Path>,
    os: OsKind,
) -> i32 {
    let cfg = match load_config(config_path, true) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };

    let Some(proj_info) = cfg.projects.get(name) else {
        eprintln!("ERROR: Command '{name}' is not registered.\n");
        eprintln!("Run:\n\n    pytool list\n\nto see registered commands.");
        return 1;
    };

    if !proj_info.is_supported(os) {
        let allowed = proj_info.normalized_platforms().join(", ");
        eprintln!(
            "ERROR: Command '{name}' is not supported on {} (platforms: {allowed}).",
            os.as_str()
        );
        return 1;
    }

    let root_dir = root_override
        .map(PathBuf::from)
        .unwrap_or_else(|| get_effective_root(Some(&cfg), os));
    let project_dir = resolve_project_path(&proj_info.path, Some(&root_dir), None, os);

    match proj_info.project_type {
        ProjectType::Python => run_python_project(name, proj_info, &project_dir, args, os),
        ProjectType::Exec => run_exec_project(name, proj_info, &root_dir, &project_dir, args, os),
    }
}

fn run_python_project(
    name: &str,
    proj_info: &ProjectEntry,
    project_dir: &Path,
    args: &[String],
    os: OsKind,
) -> i32 {
    if !project_dir.is_dir() {
        eprintln!("ERROR: Project '{name}' could not be started.\n");
        eprintln!(
            "Project directory does not exist:\n\n{}\n",
            project_dir.display()
        );
        eprintln!("Run:\n\n    pytool doctor\n\nto diagnose the problem.");
        return 1;
    }

    let entry = proj_info.effective_entry(os);
    let parsed = parse_entry(&entry);

    let entry_path = match &parsed {
        ParsedEntry::Module(_) => None,
        ParsedEntry::Script(rel) => {
            let p = join_posix_rel(project_dir, rel);
            if !p.is_file() {
                eprintln!("ERROR: Entry point '{entry}' not found for project '{name}'.\n");
                eprintln!("Expected:\n\n{}\n", p.display());
                eprintln!("Run:\n\n    pytool doctor\n\nto diagnose the problem.");
                return 1;
            }
            Some(p)
        }
    };

    let Some(python_exe) = find_project_python(project_dir, Some(proj_info), os) else {
        let expected = get_expected_project_python(project_dir, Some(proj_info), os);
        eprintln!("ERROR: Python environment not found for project '{name}'.\n");
        eprintln!("Expected:\n\n{}\n", expected.display());
        eprintln!("Run:\n\n    pytool doctor\n\nor run:\n\n    pytool env {name}\n\nto create the environment.");
        return 1;
    };

    let mut cmd = Command::new(&python_exe);
    match (&parsed, &entry_path) {
        (ParsedEntry::Module(mod_name), _) => {
            cmd.arg("-m").arg(mod_name);
        }
        (_, Some(path)) => {
            cmd.arg(path);
        }
        _ => unreachable!(),
    }
    cmd.args(args);

    if proj_info.effective_cwd_mode() == CwdMode::Project {
        cmd.current_dir(project_dir);
    }

    if os == OsKind::Linux && std::env::var_os("PYTHONPYCACHEPREFIX").is_none() {
        cmd.env("PYTHONPYCACHEPREFIX", get_pycache_dir());
    }

    exec_and_wait(cmd, name)
}

fn run_exec_project(
    name: &str,
    proj_info: &ProjectEntry,
    root_dir: &Path,
    project_dir: &Path,
    args: &[String],
    os: OsKind,
) -> i32 {
    let Some(raw_target) = proj_info.effective_target(os) else {
        eprintln!(
            "ERROR: Command '{name}' has no executable target configured for {}.\n",
            os.as_str()
        );
        eprintln!(
            "Set target_{} in config.toml or update it with 'pytool add'.",
            os.as_str()
        );
        return 1;
    };

    let target_path = resolve_target_path(&raw_target, root_dir, project_dir);
    if !target_path.is_file() {
        eprintln!("ERROR: Executable target not found for command '{name}'.\n");
        eprintln!("Expected:\n\n{}\n", target_path.display());
        eprintln!("Run:\n\n    pytool doctor\n\nto diagnose the problem.");
        return 1;
    }

    let mut cmd = build_exec_command(&target_path, os);
    cmd.args(args);

    if proj_info.effective_cwd_mode() == CwdMode::Project && project_dir.is_dir() {
        cmd.current_dir(project_dir);
    }

    exec_and_wait(cmd, name)
}

fn build_exec_command(target_path: &Path, os: OsKind) -> Command {
    let ext = target_path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if os == OsKind::Windows {
        match ext.as_str() {
            "ps1" => {
                let mut cmd = Command::new("powershell");
                cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                    .arg(target_path);
                return cmd;
            }
            "bat" | "cmd" => {
                let mut cmd = Command::new("cmd");
                cmd.arg("/c").arg(target_path);
                return cmd;
            }
            _ => {}
        }
    }

    Command::new(target_path)
}

fn exec_and_wait(mut cmd: Command, name: &str) -> i32 {
    install_parent_ctrl_c_handler();
    match cmd.status() {
        Ok(status) => {
            if let Some(code) = status.code() {
                code
            } else {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    128 + status.signal().unwrap_or(1)
                }
                #[cfg(not(unix))]
                {
                    1
                }
            }
        }
        Err(e) => {
            eprintln!("ERROR: Failed to launch '{name}': {e}");
            1
        }
    }
}
