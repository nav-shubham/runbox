use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::CommandFactory;
use clap_complete::{generate, Shell};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use runbox::cli::Cli;
use runbox::collisions::{check_collision, find_path_collisions};
use runbox::config::{
    get_effective_root, load_config, resolve_project_path, resolve_target_path, save_config,
    to_portable_project_path, Config, CwdMode, ProjectEntry, ProjectType, SCHEMA_VERSION,
};
use runbox::desktop::sync_desktop_entries;
use runbox::discovery::discover_projects;
use runbox::environment::find_project_python;
use runbox::launcher::run_project_with_context;
use runbox::paths::{
    environment_d_has_path, is_dir_in_path_list, rc_file_has_path, remove_managed_block,
    render_path_block, setup_linux_path, upsert_managed_block, PATH_BLOCK_END, PATH_BLOCK_START,
};
use runbox::platforms::{check_script_crlf, find_case_mismatch, inspect_ntfs_mount, OsKind};
use runbox::registry::{
    add_project, detect_entry_point, remove_project, sanitize_command_name, sync_shims, write_shim,
    AddProjectOptions, WriteShimOptions,
};
use runbox::update::{parse_checksums_file, replace_binary, verify_sha256_bytes};

#[test]
fn test_load_empty_and_save_atomic() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("config.toml");

    let empty = load_config(Some(&cfg_path), true).unwrap();
    assert_eq!(empty.schema_version, SCHEMA_VERSION);
    assert!(empty.roots.contains_key("windows"));
    assert!(empty.roots.contains_key("linux"));
    assert!(empty.projects.is_empty());

    let mut cfg = Config::empty();
    cfg.projects.insert(
        "demo".to_string(),
        ProjectEntry {
            project_type: ProjectType::Python,
            path: "demo_proj".to_string(),
            entry: Some("main.py".to_string()),
            entry_windows: None,
            entry_linux: None,
            target_windows: None,
            target_linux: None,
            venv_windows: None,
            venv_linux: None,
            cwd: None,
            platforms: vec!["windows".to_string(), "linux".to_string()],
        },
    );
    save_config(&cfg, Some(&cfg_path)).unwrap();

    let loaded = load_config(Some(&cfg_path), true).unwrap();
    assert_eq!(loaded.projects["demo"].path, "demo_proj");
    assert_eq!(loaded.projects["demo"].project_type, ProjectType::Python);
    assert_eq!(
        loaded.projects["demo"].effective_entry(OsKind::Linux),
        "main.py"
    );

    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files found");
}

#[test]
fn test_v1_to_v2_migration_creates_backup() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("config.toml");
    let v1 = r#"[projects.blog]
path = "../my_journal"
entry = "app.py"

[projects.sub]
path = "../my-downloader"
entry = "src\\my_pkg\\main.py"
"#;
    fs::write(&cfg_path, v1).unwrap();

    let migrated = load_config(Some(&cfg_path), true).unwrap();
    assert_eq!(migrated.schema_version, SCHEMA_VERSION);
    assert_eq!(migrated.projects["blog"].path, "my_journal");
    assert_eq!(migrated.projects["blog"].project_type, ProjectType::Python);
    assert_eq!(
        migrated.projects["sub"].entry.as_deref(),
        Some("src/my_pkg/main.py")
    );

    let backup_path = tmp.path().join("config.toml.bak-v1");
    assert!(backup_path.is_file());
    assert_eq!(fs::read_to_string(backup_path).unwrap(), v1);
}

#[test]
fn test_cross_os_paths_and_overrides() {
    let tmp = TempDir::new().unwrap();
    let launcher_dir = tmp.path().join("runbox");
    let proj_dir = tmp.path().join("my_project");
    fs::create_dir_all(&launcher_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();

    // v2 root-relative
    let res_v2 = resolve_project_path("my_project", Some(tmp.path()), None, OsKind::current());
    assert_eq!(res_v2, proj_dir.canonicalize().unwrap());

    // v1 legacy relative
    let res_v1 = resolve_project_path(
        "../my_project",
        None,
        Some(&launcher_dir),
        OsKind::current(),
    );
    assert_eq!(res_v1, proj_dir.canonicalize().unwrap());

    assert_eq!(
        to_portable_project_path(&proj_dir, tmp.path()),
        "my_project"
    );

    let mut cfg = Config::empty();
    cfg.roots
        .insert("windows".to_string(), r"D:\PythonTools".to_string());
    cfg.roots
        .insert("linux".to_string(), "/mnt/d/PythonTools".to_string());

    let other_os = if OsKind::current() == OsKind::Windows {
        OsKind::Linux
    } else {
        OsKind::Windows
    };
    let other_root = get_effective_root(Some(&cfg), other_os);
    if other_os == OsKind::Linux {
        assert_eq!(other_root, PathBuf::from("/mnt/d/PythonTools"));
    } else {
        assert_eq!(other_root, PathBuf::from(r"D:\PythonTools"));
    }

    let exec_entry = ProjectEntry {
        project_type: ProjectType::Exec,
        path: "tools".to_string(),
        entry: None,
        entry_windows: None,
        entry_linux: None,
        target_windows: Some("bin/tool.exe".to_string()),
        target_linux: Some("bin/tool".to_string()),
        venv_windows: None,
        venv_linux: None,
        cwd: None,
        platforms: vec!["windows".to_string(), "linux".to_string()],
    };
    assert_eq!(exec_entry.effective_cwd_mode(), CwdMode::Caller);
    assert_eq!(
        exec_entry.effective_target(OsKind::Windows).as_deref(),
        Some("bin/tool.exe")
    );
    assert_eq!(
        exec_entry.effective_target(OsKind::Linux).as_deref(),
        Some("bin/tool")
    );

    let bin_file = tmp.path().join("bin").join("tool");
    fs::create_dir_all(bin_file.parent().unwrap()).unwrap();
    fs::write(&bin_file, "stub").unwrap();
    assert_eq!(
        resolve_target_path("bin/tool", tmp.path(), &proj_dir),
        bin_file.canonicalize().unwrap()
    );
}

#[test]
fn test_add_and_remove_python_and_exec() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("root");
    let cfg_path = root.join("runbox").join("config.toml");
    let cmd_dir = tmp.path().join("commands");
    let app_dir = tmp.path().join("applications");
    let proj_dir = root.join("hello app");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(proj_dir.join("main.py"), "print('hi')\n").unwrap();

    assert!(sanitize_command_name("my-tool_1").is_ok());
    assert!(sanitize_command_name("bad name!").is_err());
    assert_eq!(detect_entry_point(&proj_dir).as_deref(), Some("main.py"));

    // Add Python project
    let info = add_project(AddProjectOptions {
        name: "custompy",
        project_dir: Some(&proj_dir),
        project_type: ProjectType::Python,
        entry: Some("main.py"),
        config_path: Some(&cfg_path),
        commands_dir: Some(&cmd_dir),
        root_dir: Some(&root),
        applications_dir: Some(&app_dir),
        os: Some(OsKind::current()),
        write_desktop: true,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(info.project_type, ProjectType::Python);
    assert_eq!(info.path, "hello app");

    let shim_name = if OsKind::current() == OsKind::Windows {
        "custompy.cmd"
    } else {
        "custompy"
    };
    assert!(cmd_dir.join(shim_name).is_file());

    // Add exec entry with only current OS target
    let bin_dir = root.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let target_file = bin_dir.join(if OsKind::current() == OsKind::Windows {
        "myexec.exe"
    } else {
        "myexec"
    });
    fs::write(&target_file, "#!/usr/bin/env bash\necho ok\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target_file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let exec_info = add_project(AddProjectOptions {
        name: "customexec",
        project_dir: None,
        project_type: ProjectType::Exec,
        target_windows: if OsKind::current() == OsKind::Windows {
            Some(target_file.to_str().unwrap())
        } else {
            None
        },
        target_linux: if OsKind::current() == OsKind::Linux {
            Some(target_file.to_str().unwrap())
        } else {
            None
        },
        config_path: Some(&cfg_path),
        commands_dir: Some(&cmd_dir),
        root_dir: Some(&root),
        applications_dir: Some(&app_dir),
        os: Some(OsKind::current()),
        write_desktop: true,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(exec_info.project_type, ProjectType::Exec);

    // Repeat sync_shims is idempotent
    let n1 = sync_shims(
        Some(&cfg_path),
        Some(&cmd_dir),
        Some(&root),
        OsKind::current(),
    )
    .unwrap();
    let n2 = sync_shims(
        Some(&cfg_path),
        Some(&cmd_dir),
        Some(&root),
        OsKind::current(),
    )
    .unwrap();
    assert_eq!(n1, 2);
    assert_eq!(n2, 2);

    // Remove cleans up config and shim
    assert!(remove_project(
        "custompy",
        Some(&cfg_path),
        Some(&cmd_dir),
        Some(&app_dir),
        OsKind::current()
    )
    .unwrap());
    assert!(!cmd_dir.join(shim_name).exists());
    let after = load_config(Some(&cfg_path), false).unwrap();
    assert!(!after.projects.contains_key("custompy"));
    assert!(after.projects.contains_key("customexec"));
}

#[test]
fn test_discovery_and_windows_only_detection() {
    let tmp = TempDir::new().unwrap();
    let make = |name: &str, file: &str, content: &str| {
        let d = tmp.path().join(name);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(file), content).unwrap();
    };

    make(
        "crossproj",
        "main.py",
        "# mentions winreg only in comment\nprint('ok')\n",
    );
    make("regproj", "main.py", "import winreg\nprint('win')\n");
    make("w32proj", "app.py", "from win32api import GetVersion\n");
    make(
        "dllproj",
        "main.py",
        "import ctypes\nx = ctypes.windll.user32\n",
    );
    let bat_dir = tmp.path().join("batproj");
    fs::create_dir_all(&bat_dir).unwrap();
    fs::write(bat_dir.join("requirements.txt"), "").unwrap();
    fs::write(bat_dir.join("run.bat"), "@echo off\n").unwrap();

    // Ignored directories
    make("pytool", "main.py", "print(1)\n");
    make("bin", "main.py", "print(2)\n");
    make("not_python", "notes.txt", "hello\n");

    let cfg_path = tmp.path().join("config.toml");
    let found = discover_projects(Some(tmp.path()), Some(&cfg_path));
    let by_name = |n: &str| found.iter().find(|p| p.name == n);

    assert!(by_name("pytool").is_none());
    assert!(by_name("bin").is_none());
    assert!(by_name("not_python").is_none());

    assert!(!by_name("crossproj").unwrap().is_windows_only);
    assert!(by_name("regproj").unwrap().is_windows_only);
    assert_eq!(
        by_name("regproj").unwrap().suggested_platforms,
        vec!["windows"]
    );
    assert!(by_name("w32proj").unwrap().is_windows_only);
    assert!(by_name("dllproj").unwrap().is_windows_only);
    assert!(by_name("batproj").unwrap().is_windows_only);
}

#[test]
fn test_collisions_builtins_reserved_and_path() {
    assert!(check_collision("", None, OsKind::Linux).is_some());
    assert!(check_collision("pytool", None, OsKind::Linux).is_some());
    assert!(check_collision("pytool", None, OsKind::Windows).is_some());

    for cmd in ["cd", "echo", "export", "if", "for", "while"] {
        assert!(
            check_collision(cmd, None, OsKind::Linux).is_some(),
            "expected '{cmd}' to collide on Linux"
        );
    }
    for cmd in ["cd", "dir", "cls", "copy", "ls", "cat", "python", "uv"] {
        assert!(
            check_collision(cmd, None, OsKind::Windows).is_some(),
            "expected '{cmd}' to collide on Windows"
        );
    }
    assert!(check_collision("nonexistent_pytool_cmd_xyz_9988", None, OsKind::current()).is_none());

    // PATH collision ignoring shim dir itself
    let tmp = TempDir::new().unwrap();
    let shim_dir = tmp.path().join("shims");
    fs::create_dir_all(&shim_dir).unwrap();
    let only_shim = shim_dir.join("unique_pytool_shim_xyz");
    fs::write(&only_shim, "#!/usr/bin/env bash\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&only_shim, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(find_path_collisions("unique_pytool_shim_xyz", Some(&shim_dir)).is_empty());
}

#[test]
fn test_missing_venv_and_missing_target_errors() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let cfg_path = root.join("config.toml");
    let proj_dir = root.join("demo_proj");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(proj_dir.join("main.py"), "print(1)\n").unwrap();

    // Create a fake OTHER OS venv inside project dir to prove Linux ignores NTFS .venv
    let win_py = proj_dir.join(".venv").join("Scripts").join("python.exe");
    fs::create_dir_all(win_py.parent().unwrap()).unwrap();
    fs::write(&win_py, "fake").unwrap();

    if OsKind::current() == OsKind::Linux {
        assert!(find_project_python(&proj_dir, None, OsKind::Linux).is_none());
    }

    let mut cfg = Config::empty();
    cfg.projects.insert(
        "nopy".to_string(),
        ProjectEntry {
            project_type: ProjectType::Python,
            path: "demo_proj".to_string(),
            entry: Some("main.py".to_string()),
            entry_windows: None,
            entry_linux: None,
            target_windows: None,
            target_linux: None,
            venv_windows: None,
            venv_linux: Some(
                tmp.path()
                    .join("missing_venv")
                    .to_string_lossy()
                    .into_owned(),
            ),
            cwd: None,
            platforms: vec!["windows".to_string(), "linux".to_string()],
        },
    );
    cfg.projects.insert(
        "notarget".to_string(),
        ProjectEntry {
            project_type: ProjectType::Exec,
            path: "demo_proj".to_string(),
            entry: None,
            entry_windows: None,
            entry_linux: None,
            target_windows: None,
            target_linux: None,
            venv_windows: None,
            venv_linux: None,
            cwd: None,
            platforms: vec!["windows".to_string(), "linux".to_string()],
        },
    );
    cfg.projects.insert(
        "missingfile".to_string(),
        ProjectEntry {
            project_type: ProjectType::Exec,
            path: "demo_proj".to_string(),
            entry: None,
            entry_windows: None,
            entry_linux: None,
            target_windows: Some("does_not_exist.exe".to_string()),
            target_linux: Some("does_not_exist".to_string()),
            venv_windows: None,
            venv_linux: None,
            cwd: None,
            platforms: vec!["windows".to_string(), "linux".to_string()],
        },
    );
    save_config(&cfg, Some(&cfg_path)).unwrap();

    assert_eq!(
        run_project_with_context(
            "unregistered",
            &[],
            Some(&cfg_path),
            Some(root),
            OsKind::current()
        ),
        1
    );
    assert_eq!(
        run_project_with_context("nopy", &[], Some(&cfg_path), Some(root), OsKind::Linux),
        1
    );
    assert_eq!(
        run_project_with_context(
            "notarget",
            &[],
            Some(&cfg_path),
            Some(root),
            OsKind::current()
        ),
        1
    );
    assert_eq!(
        run_project_with_context(
            "missingfile",
            &[],
            Some(&cfg_path),
            Some(root),
            OsKind::current()
        ),
        1
    );
}

#[test]
fn test_path_detection_managed_blocks_and_repeat_installs() {
    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("commands");
    fs::create_dir_all(&target).unwrap();
    let other = tmp.path().join("other");

    assert!(is_dir_in_path_list(
        &target,
        &[other.clone(), target.clone()]
    ));
    assert!(!is_dir_in_path_list(&target, &[other]));

    let fake_home = tmp.path().join("home");
    fs::create_dir_all(&fake_home).unwrap();
    let rc_file = fake_home.join(".bashrc");
    fs::write(&rc_file, "# existing\nalias ll='ls -la'\n").unwrap();

    let block_v1 = format!("{PATH_BLOCK_START}\nexport PATH=\"/old:$PATH\"\n{PATH_BLOCK_END}\n");
    let block_v2 = render_path_block(
        &fake_home.join(".local/share/runbox/commands"),
        "bash",
        None,
    );

    assert_eq!(
        upsert_managed_block(&rc_file, &block_v1).unwrap(),
        "inserted"
    );
    assert_eq!(
        upsert_managed_block(&rc_file, &block_v1).unwrap(),
        "unchanged"
    );
    assert_eq!(
        upsert_managed_block(&rc_file, &block_v2).unwrap(),
        "updated"
    );
    let text = fs::read_to_string(&rc_file).unwrap();
    assert_eq!(text.matches(PATH_BLOCK_START).count(), 1);
    assert!(text.contains("alias ll='ls -la'"));
    assert!(!text.contains("/old"));

    assert!(remove_managed_block(&rc_file).unwrap());
    assert!(!remove_managed_block(&rc_file).unwrap());

    // Repeat setup_linux_path must be idempotent
    let cmd_dir = fake_home.join(".local/share/runbox/commands");
    fs::create_dir_all(&cmd_dir).unwrap();
    setup_linux_path(&cmd_dir, &fake_home, Some("zsh"), None).unwrap();
    let second = setup_linux_path(&cmd_dir, &fake_home, Some("zsh"), None).unwrap();
    for (p, action) in &second {
        assert_eq!(
            *action,
            "unchanged",
            "expected unchanged for {}",
            p.display()
        );
    }
    assert!(rc_file_has_path(&fake_home.join(".profile"), &cmd_dir));
    assert!(rc_file_has_path(&fake_home.join(".zshrc"), &cmd_dir));
    assert!(environment_d_has_path(
        Some(&fake_home.join(".config/environment.d/runbox.conf")),
        &cmd_dir
    ));

    // Repeat sync_desktop_entries is idempotent
    let app_dir = fake_home.join(".local/share/applications");
    let mut projects = std::collections::BTreeMap::new();
    projects.insert(
        "demo".to_string(),
        ProjectEntry {
            project_type: ProjectType::Python,
            path: "demo".to_string(),
            entry: Some("main.py".to_string()),
            entry_windows: None,
            entry_linux: None,
            target_windows: None,
            target_linux: None,
            venv_windows: None,
            venv_linux: None,
            cwd: None,
            platforms: vec!["windows".to_string(), "linux".to_string()],
        },
    );
    let (w1, r1) = sync_desktop_entries(&projects, &cmd_dir, Some(&app_dir)).unwrap();
    let (w2, r2) = sync_desktop_entries(&projects, &cmd_dir, Some(&app_dir)).unwrap();
    assert_eq!((w1, r1), (1, 0));
    assert_eq!((w2, r2), (1, 0));
}

#[test]
fn test_crlf_case_mismatch_and_ntfs_mount_detection() {
    let tmp = TempDir::new().unwrap();
    let bad = tmp.path().join("bad.sh");
    fs::write(&bad, b"#!/usr/bin/env bash\r\necho hi\r\n").unwrap();
    assert!(check_script_crlf(&bad));

    let good = tmp.path().join("good.sh");
    fs::write(&good, b"#!/usr/bin/env bash\necho hi\n").unwrap();
    assert!(!check_script_crlf(&good));

    let real = tmp.path().join("MyProj");
    fs::create_dir_all(&real).unwrap();
    fs::write(real.join("App.py"), "print(1)\n").unwrap();
    assert_eq!(
        find_case_mismatch(tmp.path(), "myproj").as_deref(),
        Some("MyProj")
    );
    assert!(find_case_mismatch(tmp.path(), "MyProj").is_none());

    let unmounted = "/dev/sda2 / ext4 rw,relatime 0 0\n";
    let st = inspect_ntfs_mount(
        Path::new("/mnt/d/PythonTools"),
        Some(unmounted),
        Some("/mnt/d"),
        false,
    );
    assert!(!st.ok());
    assert!(!st.is_mounted);
}

#[test]
fn test_end_to_end_temp_project_args_quotes_and_exit_code() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("root");
    let proj_dir = root.join("hello tool");
    let other_cwd = tmp.path().join("other cwd");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&other_cwd).unwrap();

    // Find a working Python 3 interpreter on the CI runner solely to act as the
    // project's venv interpreter in this isolated temp test.
    let system_py = find_system_python_for_test();
    let Some(py_path) = system_py else {
        eprintln!("Skipping E2E python test: no python found on CI host");
        return;
    };

    let script = r#"import sys, os
print("E2E_OK")
print("CWD:" + os.getcwd())
print("ARGS:" + "|".join(sys.argv[1:]))
if "--fail" in sys.argv[1:]:
    sys.exit(42)
"#;
    fs::write(proj_dir.join("main.py"), script).unwrap();

    let cfg_path = root.join("runbox").join("config.toml");
    let mut cfg = Config::empty();
    let mut entry = ProjectEntry {
        project_type: ProjectType::Python,
        path: "hello tool".to_string(),
        entry: Some("main.py".to_string()),
        entry_windows: None,
        entry_linux: None,
        target_windows: None,
        target_linux: None,
        venv_windows: None,
        venv_linux: None,
        cwd: None,
        platforms: vec!["windows".to_string(), "linux".to_string()],
    };
    if OsKind::current() == OsKind::Windows {
        entry.venv_windows = Some(py_path.to_string_lossy().into_owned());
    } else {
        entry.venv_linux = Some(py_path.to_string_lossy().into_owned());
    }
    cfg.projects.insert("helloe2e".to_string(), entry.clone());
    save_config(&cfg, Some(&cfg_path)).unwrap();

    // Test spaces and quotes via the built pytool binary directly
    let exe = env!("CARGO_BIN_EXE_runbox");
    let test_args = [
        "arg1",
        "arg with spaces",
        "quoted \"value\" here",
        "--flag=123",
    ];

    let out = Command::new(exe)
        .args(["run", "helloe2e", "--"])
        .args(test_args)
        .current_dir(&other_cwd)
        .env("PYTOOL_HOME", &root)
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "runbox run failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("E2E_OK"), "stdout: {stdout}");
    assert!(
        stdout.contains("ARGS:arg1|arg with spaces|quoted \"value\" here|--flag=123"),
        "unexpected args in stdout: {stdout}"
    );

    // Verify exit code passthrough
    let out_fail = Command::new(exe)
        .args(["run", "helloe2e", "--", "--fail"])
        .current_dir(&other_cwd)
        .env("PYTOOL_HOME", &root)
        .output()
        .unwrap();
    assert_eq!(out_fail.status.code(), Some(42));

    // Also verify Linux bash shim execution directly on Unix
    #[cfg(unix)]
    {
        let cmd_dir = tmp.path().join("cmds");
        let shim = write_shim(
            "helloe2e",
            WriteShimOptions {
                commands_dir: Some(&cmd_dir),
                project_dir: Some(&proj_dir),
                root_dir: Some(&root),
                entry: Some("main.py"),
                venv_python: Some(&py_path),
                project_info: Some(&entry),
                os: OsKind::Linux,
            },
        )
        .unwrap();
        let shim_out = Command::new(&shim)
            .args(test_args)
            .current_dir(&other_cwd)
            .output()
            .unwrap();
        let s_out = String::from_utf8_lossy(&shim_out.stdout);
        assert!(shim_out.status.success(), "shim failed: {s_out}");
        assert!(
            s_out.contains("ARGS:arg1|arg with spaces|quoted \"value\" here|--flag=123"),
            "shim stdout: {s_out}"
        );
    }

    // Verify Windows .cmd shim format
    let win_cmd_dir = tmp.path().join("win_cmds");
    let win_shim = write_shim(
        "mywin",
        WriteShimOptions {
            commands_dir: Some(&win_cmd_dir),
            project_dir: None,
            root_dir: None,
            entry: None,
            venv_python: None,
            project_info: None,
            os: OsKind::Windows,
        },
    )
    .unwrap();
    assert_eq!(win_shim.file_name().unwrap(), "mywin.cmd");
    let win_text = fs::read_to_string(&win_shim).unwrap();
    assert!(win_text.contains("runbox run mywin -- %*"));
}

#[test]
fn test_update_checksum_and_binary_replace() {
    let data = b"hello rust runbox binary";
    let mut hasher = Sha256::new();
    hasher.update(data);
    let expected = hex::encode(hasher.finalize());
    assert!(verify_sha256_bytes(data, &expected));
    assert!(!verify_sha256_bytes(b"tampered", &expected));

    let sums = format!(
        "{expected}  runbox-x86_64-unknown-linux-musl\n{expected} *runbox-x86_64-pc-windows-msvc.exe\n"
    );
    assert_eq!(
        parse_checksums_file(&sums, "runbox-x86_64-unknown-linux-musl").as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        parse_checksums_file(&sums, "runbox-x86_64-pc-windows-msvc.exe").as_deref(),
        Some(expected.as_str())
    );

    let tmp = TempDir::new().unwrap();
    let fake_exe = tmp.path().join("runbox_fake");
    fs::write(&fake_exe, b"old_version").unwrap();
    replace_binary(&fake_exe, b"new_version").unwrap();
    assert_eq!(fs::read(&fake_exe).unwrap(), b"new_version");
}

#[test]
fn test_completions_generation() {
    for shell in [Shell::PowerShell, Shell::Bash, Shell::Zsh] {
        let mut cmd = Cli::command();
        let mut buf = Vec::new();
        generate(shell, &mut cmd, "runbox", &mut buf);
        assert!(!buf.is_empty(), "empty completion output for {shell:?}");
    }
}

fn find_system_python_for_test() -> Option<PathBuf> {
    let candidates = if cfg!(windows) {
        vec!["python", "python3"]
    } else {
        vec!["python3", "python"]
    };
    for name in candidates {
        if let Some(p) = runbox::platforms::find_executable_on_path(name) {
            if Command::new(&p)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
            {
                return Some(p);
            }
        }
    }
    None
}
