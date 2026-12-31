use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::collisions::check_collision;
use crate::config::{
    get_effective_root, join_posix_rel, load_config, parse_entry, resolve_project_path,
    resolve_target_path, ParsedEntry, ProjectEntry, ProjectType,
};
use crate::desktop::desktop_entry_path;
use crate::environment::{find_project_python, get_expected_project_python};
use crate::paths::{
    environment_d_has_path, get_commands_dir, get_config_path, get_launcher_dir,
    get_system_path_from_registry, get_target_rc_files, get_user_path_from_registry,
    is_in_current_path, is_in_user_path, rc_file_has_path,
};
use crate::platforms::{
    check_script_crlf, detect_terminal_emulator, find_case_mismatch, find_executable_on_path,
    get_environment_d_file, get_wrapper_bin_dir, home_dir, inspect_ntfs_mount,
    is_executable_file, shim_filename, suggest_fstab_line, OsKind,
};

pub struct DoctorOptions<'a> {
    pub config_path: Option<&'a Path>,
    pub commands_dir: Option<&'a Path>,
    pub root_dir: Option<&'a Path>,
    pub home: Option<&'a Path>,
    pub mounts_content: Option<&'a str>,
}

pub fn run_doctor(opts: DoctorOptions<'_>) -> bool {
    let os = OsKind::current();
    let mut all_ok = true;

    println!("\nPyTool Diagnostic Check");
    println!("=======================================================");
    println!("Platform: {}", os.as_str());

    let launcher_dir = opts
        .root_dir
        .map(|r| r.join("pytool"))
        .unwrap_or_else(get_launcher_dir);
    let mut eff_root = opts
        .root_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| get_effective_root(None, os));

    if launcher_dir.is_dir() {
        println!(" [PASS] Launcher root: {}", launcher_dir.display());
    } else {
        println!(" [FAIL] Launcher directory not found: {}", launcher_dir.display());
        all_ok = false;
    }

    if os == OsKind::Linux {
        let mount_status = inspect_ntfs_mount(&eff_root, opts.mounts_content, None, true);
        if mount_status.ok() {
            println!(
                " [PASS] Shared root accessible: {} (mount: {}, fs: {})",
                eff_root.display(),
                mount_status.mount_point,
                if mount_status.fs_type.is_empty() {
                    "unknown"
                } else {
                    &mount_status.fs_type
                }
            );
        } else {
            println!(" [FAIL] NTFS mount issue: {}", mount_status.reason);
            if !mount_status.is_mounted {
                println!(
                    "        Suggested /etc/fstab line: {}",
                    suggest_fstab_line(Some(&mount_status.mount_point))
                );
            }
            all_ok = false;
        }

        for script_name in ["install.sh", "bootstrap.sh"] {
            let script = launcher_dir.join(script_name);
            if script.is_file() {
                if check_script_crlf(&script) {
                    println!(
                        " [FAIL] CRLF line endings detected in shebang script: {}",
                        script.display()
                    );
                    all_ok = false;
                } else {
                    println!(" [PASS] Line endings OK (LF): {script_name}");
                }
            }
        }
    }

    if let Some(uv_path) = find_executable_on_path("uv") {
        let ver = Command::new(&uv_path)
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        match ver {
            Some(v) => println!(" [PASS] uv available: {v} ({})", uv_path.display()),
            None => println!(" [PASS] uv found at {}", uv_path.display()),
        }
    } else {
        let hint = if os == OsKind::Windows {
            "install.ps1"
        } else {
            "install.sh"
        };
        println!(" [WARN] uv not found on PATH. Run {hint} or install uv.");
    }

    let eff_commands_dir = opts
        .commands_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| get_commands_dir(os));
    if eff_commands_dir.is_dir() {
        println!(" [PASS] Commands directory: {}", eff_commands_dir.display());
    } else {
        println!(
            " [WARN] Commands directory missing: {}. Run 'pytool install'.",
            eff_commands_dir.display()
        );
        all_ok = false;
    }

    if os == OsKind::Windows {
        if is_in_user_path(&eff_commands_dir) {
            println!(r" [PASS] User PATH contains commands directory (HKCU\Environment).");
        } else {
            println!(" [WARN] Commands directory is NOT in User PATH.");
            println!("        Fix: Run 'pytool init' to add it to User PATH.");
            all_ok = false;
        }

        let (user_parts, _) = get_user_path_from_registry();
        let user_path_len: usize = user_parts.iter().map(String::len).sum::<usize>()
            + user_parts.len().saturating_sub(1);
        if user_path_len > 2048 {
            println!(
                " [FAIL] User PATH length ({user_path_len} chars) exceeds Windows 2048-char limit."
            );
            println!("        Windows silently drops User PATH when this limit is exceeded.");
            all_ok = false;
        } else if user_path_len > 1800 {
            println!(
                " [WARN] User PATH length ({user_path_len} chars) is approaching 2048-char limit."
            );
        }

        let sys_parts = get_system_path_from_registry();
        if !sys_parts.is_empty() && !user_parts.is_empty() {
            let sys_lower: Vec<String> = sys_parts
                .iter()
                .map(|p| p.to_ascii_lowercase())
                .collect();
            let dupes = user_parts
                .iter()
                .filter(|p| sys_lower.contains(&p.to_ascii_lowercase()))
                .count();
            if dupes > 0 {
                println!(
                    " [WARN] User PATH contains {dupes} redundant entries already in System PATH."
                );
            }
        }
    } else {
        if is_in_current_path(&eff_commands_dir) {
            println!(
                " [PASS] PATH (current shell) contains {}",
                eff_commands_dir.display()
            );
        } else {
            println!(
                " [WARN] PATH (current shell) does NOT contain {}",
                eff_commands_dir.display()
            );
            println!("        Fix: Run 'pytool install' and restart your shell.");
            all_ok = false;
        }

        let base_home = opts.home.map(PathBuf::from).unwrap_or_else(home_dir);
        let rc_targets = get_target_rc_files(&base_home, None);
        let mut rc_ok = false;
        for (rc_path, _) in rc_targets {
            if rc_file_has_path(&rc_path, &eff_commands_dir) {
                println!(" [PASS] PATH (rc file): {}", rc_path.display());
                rc_ok = true;
            } else {
                println!(" [WARN] PATH missing from rc file: {}", rc_path.display());
            }
        }
        if !rc_ok {
            println!("        Fix: Run 'pytool install' to add managed PATH block.");
            all_ok = false;
        }

        let env_d = if opts.home.is_some() {
            base_home
                .join(".config")
                .join("environment.d")
                .join("pytool.conf")
        } else {
            get_environment_d_file()
        };
        let wrap_dir = if opts.home.is_some() {
            base_home
                .join(".local")
                .join("share")
                .join("pytool")
                .join("bin")
        } else {
            get_wrapper_bin_dir()
        };
        let wrap_uv = wrap_dir.join("uv");

        if environment_d_has_path(Some(&env_d), &eff_commands_dir)
            && environment_d_has_path(Some(&env_d), &wrap_dir)
        {
            println!(" [PASS] PATH (environment.d): {}", env_d.display());
        } else {
            println!(
                " [WARN] PATH missing commands/wrapper dir in environment.d: {}",
                env_d.display()
            );
            println!("        Fix: Run 'pytool install' (requires logout/login for GUI apps).");
            all_ok = false;
        }

        if wrap_uv.is_file() && is_executable_file(&wrap_uv) && !check_script_crlf(&wrap_uv) {
            if let Some(resolved_uv) = find_executable_on_path("uv") {
                let r1 = resolved_uv
                    .canonicalize()
                    .unwrap_or_else(|_| resolved_uv.clone());
                let r2 = wrap_uv.canonicalize().unwrap_or_else(|_| wrap_uv.clone());
                if r1 == r2 {
                    println!(" [PASS] uv wrapper active: {}", wrap_uv.display());
                } else {
                    println!(
                        " [WARN] uv wrapper exists at {} but PATH resolves 'uv' to: {}",
                        wrap_uv.display(),
                        resolved_uv.display()
                    );
                }
            }
        } else {
            println!(" [WARN] uv wrapper missing or invalid: {}", wrap_uv.display());
            println!("        Fix: Run 'pytool install'.");
            all_ok = false;
        }

        if let Ok(global_venv) = env::var("UV_PROJECT_ENVIRONMENT") {
            if !global_venv.trim().is_empty() {
                println!(
                    " [WARN] Global UV_PROJECT_ENVIRONMENT is set ({global_venv}). Unset it; pytool's uv wrapper handles isolation per project."
                );
            }
        }

        if let Some(term) = detect_terminal_emulator() {
            println!(" [PASS] Desktop launcher terminal emulator: {term}");
        } else {
            println!(" [WARN] No terminal emulator found (x-terminal-emulator, gnome-terminal, konsole).");
        }
    }

    let eff_config_path = opts
        .config_path
        .map(PathBuf::from)
        .unwrap_or_else(get_config_path);
    let mut projects: BTreeMap<String, ProjectEntry> = BTreeMap::new();
    if eff_config_path.is_file() {
        match load_config(Some(&eff_config_path), true) {
            Ok(cfg) => {
                if opts.root_dir.is_none() {
                    eff_root = get_effective_root(Some(&cfg), os);
                }
                println!(
                    " [PASS] Configuration valid: {} (schema v{}, {} registered)",
                    eff_config_path.display(),
                    cfg.schema_version,
                    cfg.projects.len()
                );
                projects = cfg.projects;
            }
            Err(e) => {
                println!(" [FAIL] Configuration corrupted: {e}");
                all_ok = false;
            }
        }
    } else {
        println!(
            " [WARN] Configuration file missing: {}. Run 'pytool init'.",
            eff_config_path.display()
        );
    }

    if !projects.is_empty() {
        println!("\nRegistered Projects Status:");
        println!("-------------------------------------------------------");
        for (name, info) in &projects {
            if !info.is_supported(os) {
                let plats = info.normalized_platforms().join(", ");
                println!(
                    " [SKIP] {name:18} -> unsupported on {} (platforms: {plats})",
                    os.as_str()
                );
                continue;
            }

            let proj_dir = resolve_project_path(&info.path, Some(&eff_root), None, os);
            let mut issues = Vec::new();

            match info.project_type {
                ProjectType::Python => {
                    let entry = info.effective_entry(os);
                    let parsed = parse_entry(&entry);

                    if !proj_dir.is_dir() {
                        if os == OsKind::Linux {
                            if let Some(mismatch) = find_case_mismatch(&eff_root, &info.path) {
                                issues.push(format!(
                                    "Case mismatch: config has '{}', disk has '{mismatch}'",
                                    info.path
                                ));
                            } else {
                                issues.push(format!("Directory missing ({})", proj_dir.display()));
                            }
                        } else {
                            issues.push(format!("Directory missing ({})", proj_dir.display()));
                        }
                    } else {
                        if os == OsKind::Linux {
                            if let Some(mismatch) = find_case_mismatch(&eff_root, &info.path) {
                                issues.push(format!(
                                    "Case mismatch: config has '{}', disk has '{mismatch}'",
                                    info.path
                                ));
                            }
                        }
                        if let ParsedEntry::Script(rel) = &parsed {
                            let entry_file = join_posix_rel(&proj_dir, rel);
                            if !entry_file.is_file() {
                                if os == OsKind::Linux {
                                    if let Some(m) = find_case_mismatch(&proj_dir, rel) {
                                        issues.push(format!(
                                            "Entry case mismatch: config has '{rel}', disk has '{m}'"
                                        ));
                                    } else {
                                        issues.push(format!("Entry point missing ({rel})"));
                                    }
                                } else {
                                    issues.push(format!("Entry point missing ({rel})"));
                                }
                            }
                        }

                        if find_project_python(&proj_dir, Some(info), os).is_none() {
                            let expected = get_expected_project_python(&proj_dir, Some(info), os);
                            issues.push(format!(
                                "Virtual environment missing ({})",
                                expected.display()
                            ));
                        }
                    }
                }
                ProjectType::Exec => {
                    if let Some(raw_target) = info.effective_target(os) {
                        let target_path = resolve_target_path(&raw_target, &eff_root, &proj_dir);
                        if !target_path.is_file() {
                            issues.push(format!(
                                "Executable target missing ({})",
                                target_path.display()
                            ));
                        } else if os == OsKind::Linux && !is_executable_file(&target_path) {
                            issues.push(format!(
                                "Executable target not executable ({})",
                                target_path.display()
                            ));
                        }
                    } else {
                        issues.push(format!("No target configured for {}", os.as_str()));
                    }
                }
            }

            let shim_path = eff_commands_dir.join(shim_filename(name, os));
            if !shim_path.is_file() {
                issues.push(format!(
                    "Shim missing ({})",
                    shim_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                ));
            } else if os == OsKind::Linux {
                if !is_executable_file(&shim_path) {
                    issues.push(format!("Shim not executable ({name})"));
                }
                if check_script_crlf(&shim_path) {
                    issues.push(format!("Shim has CRLF line endings ({name})"));
                }
            }

            if let Some(reason) = check_collision(name, Some(&eff_commands_dir), os) {
                issues.push(format!("Name collision: {reason}"));
            }

            if os == OsKind::Linux {
                let d_path = if let Some(h) = opts.home {
                    h.join(".local")
                        .join("share")
                        .join("applications")
                        .join(format!("pytool-{name}.desktop"))
                } else {
                    desktop_entry_path(name, None)
                };
                if !d_path.is_file() {
                    issues.push(format!("Desktop entry missing (pytool-{name}.desktop)"));
                }
            }

            if issues.is_empty() {
                let label = match info.project_type {
                    ProjectType::Python => info.effective_entry(os),
                    ProjectType::Exec => {
                        format!("exec: {}", info.effective_target(os).unwrap_or_default())
                    }
                };
                println!(" [PASS] {name:18} -> {} ({label})", proj_dir.display());
            } else {
                println!(" [FAIL] {name:18} -> {}", issues.join("; "));
                all_ok = false;
            }
        }
    } else {
        println!("\nNo projects currently registered. Use 'pytool add' or 'pytool discover'.");
    }

    if eff_commands_dir.is_dir() {
        let mut orphans = Vec::new();
        if let Ok(entries) = fs::read_dir(&eff_commands_dir) {
            for e in entries.flatten() {
                let path = e.path();
                if !path.is_file() {
                    continue;
                }
                if os == OsKind::Windows
                    && !path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"))
                {
                    continue;
                }
                let cmd_name = if os == OsKind::Windows {
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                } else {
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                };
                if os == OsKind::Linux && check_script_crlf(&path) {
                    println!(" [FAIL] CRLF line endings in script: {}", path.display());
                    all_ok = false;
                }
                let is_valid = projects
                    .get(&cmd_name)
                    .map(|info| info.is_supported(os))
                    .unwrap_or(false);
                if !is_valid {
                    orphans.push(
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        orphans.sort();
        if !orphans.is_empty() {
            println!(
                "\n [WARN] Orphaned/stale shims found in {}: {}",
                eff_commands_dir.display(),
                orphans.join(", ")
            );
        }
    }

    println!("\n=======================================================");
    if all_ok {
        println!("Result: All checks passed!");
    } else {
        println!("Result: One or more issues detected. Follow suggested fixes above.");
    }
    all_ok
}
