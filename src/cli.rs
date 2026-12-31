use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{generate, Shell};

use crate::config::{
    get_effective_root, load_config, resolve_project_path, resolve_target_path, save_config,
    Config, CwdMode, ProjectType,
};
use crate::desktop::sync_desktop_entries;
use crate::discovery::{discover_projects, DiscoveredProject};
use crate::doctor::{run_doctor, DoctorOptions};
use crate::environment::{
    find_project_python, get_expected_project_python, setup_project_environment,
};
use crate::launcher::run_project;
use crate::paths::{
    add_to_user_path, get_commands_dir, get_config_path, get_projects_root, setup_linux_path,
};
use crate::platforms::{find_executable_on_path, home_dir, shim_filename, OsKind};
use crate::registry::{add_project, remove_project, sync_shims, AddProjectOptions};
use crate::update::run_update;
use crate::uv_wrapper::write_uv_wrapper;

#[derive(Parser, Debug)]
#[command(
    name = "runbox",
    version,
    about = "Cross-platform personal project and executable launcher (Windows + Linux)"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// List registered projects and executables
    List {
        /// Show all entries including ones unsupported on this OS
        #[arg(short, long)]
        all: bool,
    },
    /// Register a Python project, compiled binary, or script
    Add {
        /// Command name to register
        name: String,
        /// Project directory (default: <root>/<name> for python)
        path: Option<String>,
        /// Entry type: python or exec
        #[arg(long = "type", value_enum, default_value_t = ProjectTypeArg::Python)]
        project_type: ProjectTypeArg,
        /// Python entry script (e.g. main.py) or '-m module'
        #[arg(long)]
        entry: Option<String>,
        /// Windows executable or script target (for --type exec)
        #[arg(long)]
        target_windows: Option<String>,
        /// Linux executable or script target (for --type exec)
        #[arg(long)]
        target_linux: Option<String>,
        /// Comma-separated supported platforms (default: windows,linux)
        #[arg(long)]
        platforms: Option<String>,
        /// Windows-specific Python entry override
        #[arg(long)]
        entry_windows: Option<String>,
        /// Linux-specific Python entry override
        #[arg(long)]
        entry_linux: Option<String>,
        /// Windows-specific venv override
        #[arg(long)]
        venv_windows: Option<String>,
        /// Linux-specific venv override
        #[arg(long)]
        venv_linux: Option<String>,
        /// Working directory mode when launching
        #[arg(long, value_enum)]
        cwd: Option<CwdModeArg>,
        /// Create/sync virtual environment after adding (python entries only)
        #[arg(long)]
        env: bool,
    },
    /// Remove a registered command and its shim
    Remove {
        /// Command name to remove
        name: String,
    },
    /// Show details for a registered command on the current OS
    Info {
        /// Command name to inspect
        name: String,
    },
    /// Run health checks and diagnostics
    Doctor,
    /// Initialize config, commands dir, and PATH configuration
    Init {
        /// Do not prompt for discovery
        #[arg(long)]
        no_discover: bool,
    },
    /// Scan tools root for unregistered Python projects
    Discover {
        /// Auto-register all discovered projects
        #[arg(long, alias = "yes", short = 'y')]
        all: bool,
    },
    /// Regenerate shims, PATH setup, and desktop entries (or setup one project's env if name given)
    Install {
        /// Optional project name for single-project env setup
        name: Option<String>,
    },
    /// Create or sync virtual environment(s) for the current OS using uv
    Env {
        /// Project name
        name: Option<String>,
        /// Sync all supported Python projects
        #[arg(long)]
        all: bool,
        /// Sync with `uv sync --frozen` (do not modify uv.lock)
        #[arg(long)]
        frozen: bool,
    },
    /// Recreate shims and create missing venvs for the current OS only
    Sync {
        /// Sync with `uv sync --frozen` (do not modify uv.lock)
        #[arg(long)]
        frozen: bool,
    },
    /// Open a registered project's folder in the file manager
    Open {
        /// Command name to open
        name: String,
    },
    /// Generate shell completions
    Completions {
        /// Target shell
        #[arg(value_enum)]
        shell: CompletionShell,
    },
    /// Download and install the latest release from GitHub with SHA256 verification
    Update {
        /// Only check if an update is available
        #[arg(long)]
        check: bool,
        /// Override GitHub repository (owner/repo)
        #[arg(long)]
        repo: Option<String>,
    },
    /// Show runbox and uv versions
    Version,
    /// Internal: run a registered command
    Run {
        /// Command name
        name: String,
        /// Arguments passed through to the command
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum ProjectTypeArg {
    Python,
    Exec,
}

impl From<ProjectTypeArg> for ProjectType {
    fn from(value: ProjectTypeArg) -> Self {
        match value {
            ProjectTypeArg::Python => ProjectType::Python,
            ProjectTypeArg::Exec => ProjectType::Exec,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum CwdModeArg {
    Project,
    Caller,
}

impl From<CwdModeArg> for CwdMode {
    fn from(value: CwdModeArg) -> Self {
        match value {
            CwdModeArg::Project => CwdMode::Project,
            CwdModeArg::Caller => CwdMode::Caller,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum CompletionShell {
    Powershell,
    Bash,
    Zsh,
}

impl From<CompletionShell> for Shell {
    fn from(value: CompletionShell) -> Self {
        match value {
            CompletionShell::Powershell => Shell::PowerShell,
            CompletionShell::Bash => Shell::Bash,
            CompletionShell::Zsh => Shell::Zsh,
        }
    }
}

pub fn dispatch(cli: Cli) -> i32 {
    let Some(command) = cli.command else {
        let mut cmd = Cli::command();
        let _ = cmd.print_help();
        println!();
        return 0;
    };

    match command {
        Commands::List { all } => cmd_list(all),
        Commands::Add {
            name,
            path,
            project_type,
            entry,
            target_windows,
            target_linux,
            platforms,
            entry_windows,
            entry_linux,
            venv_windows,
            venv_linux,
            cwd,
            env,
        } => cmd_add(AddCmdArgs {
            name,
            path,
            project_type: project_type.into(),
            entry,
            target_windows,
            target_linux,
            platforms,
            entry_windows,
            entry_linux,
            venv_windows,
            venv_linux,
            cwd: cwd.map(Into::into),
            env,
        }),
        Commands::Remove { name } => cmd_remove(&name),
        Commands::Info { name } => cmd_info(&name),
        Commands::Doctor => {
            if run_doctor(DoctorOptions {
                config_path: None,
                commands_dir: None,
                root_dir: None,
                home: None,
                mounts_content: None,
            }) {
                0
            } else {
                1
            }
        }
        Commands::Init { no_discover } => cmd_init(no_discover),
        Commands::Discover { all } => cmd_discover(all),
        Commands::Install { name } => cmd_install(name.as_deref()),
        Commands::Env { name, all, frozen } => cmd_env(name.as_deref(), all, frozen),
        Commands::Sync { frozen } => cmd_sync(frozen),
        Commands::Open { name } => cmd_open(&name),
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            let target: Shell = shell.into();
            generate(target, &mut cmd, "runbox", &mut io::stdout());
            0
        }
        Commands::Update { check, repo } => match run_update(repo.as_deref(), check) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("ERROR: {e}");
                1
            }
        },
        Commands::Version => cmd_version(),
        Commands::Run { name, args } => {
            let trimmed: &[String] = match args.first().map(String::as_str) {
                Some("--") => &args[1..],
                _ => &args,
            };
            run_project(&name, trimmed)
        }
    }
}

fn cmd_list(show_all: bool) -> i32 {
    let os = OsKind::current();
    let cfg = match load_config(None, true) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };

    if cfg.projects.is_empty() {
        println!("No projects registered.");
        println!("\nUse 'runbox add <name> <path>' or 'runbox discover' to register projects.");
        return 0;
    }

    let root_dir = get_effective_root(Some(&cfg), os);
    let mut rows = Vec::new();
    let mut hidden_count = 0usize;

    for (name, info) in &cfg.projects {
        let supported = info.is_supported(os)
            && (info.project_type == ProjectType::Python || info.effective_target(os).is_some());
        if !supported && !show_all {
            hidden_count += 1;
            continue;
        }
        let resolved = resolve_project_path(&info.path, Some(&root_dir), None, os);
        rows.push((
            name.clone(),
            info.project_type.as_str(),
            supported,
            resolved.display().to_string(),
        ));
    }

    println!("\nPythonTools Projects ({})", os.as_str());
    println!("------------------------------------------------------------------------");
    println!("{:<18} {:<8} {:<10} Path", "Command", "Type", "Supported");
    println!("------------------------------------------------------------------------");
    for (name, kind, supported, path_str) in &rows {
        let sup_label = if *supported { "yes" } else { "no" };
        println!("{name:<18} {kind:<8} {sup_label:<10} {path_str}");
    }
    println!("------------------------------------------------------------------------");
    let total = cfg.projects.len();
    let shown = rows.len();
    if hidden_count > 0 {
        println!(
            "{shown} shown ({total} total registered) — {hidden_count} unsupported on {} hidden (use --all to show)\n",
            os.as_str()
        );
    } else {
        println!("{shown} shown ({total} total registered)\n");
    }
    0
}

struct AddCmdArgs {
    name: String,
    path: Option<String>,
    project_type: ProjectType,
    entry: Option<String>,
    target_windows: Option<String>,
    target_linux: Option<String>,
    platforms: Option<String>,
    entry_windows: Option<String>,
    entry_linux: Option<String>,
    venv_windows: Option<String>,
    venv_linux: Option<String>,
    cwd: Option<CwdMode>,
    env: bool,
}

fn cmd_add(args: AddCmdArgs) -> i32 {
    let os = OsKind::current();
    let platforms = args.platforms.map(|raw| {
        raw.split(',')
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
    });
    let proj_path = args.path.map(PathBuf::from);

    let info = match add_project(AddProjectOptions {
        name: &args.name,
        project_dir: proj_path.as_deref(),
        project_type: args.project_type,
        entry: args.entry.as_deref(),
        target_windows: args.target_windows.as_deref(),
        target_linux: args.target_linux.as_deref(),
        platforms,
        entry_windows: args.entry_windows.as_deref(),
        entry_linux: args.entry_linux.as_deref(),
        venv_windows: args.venv_windows.as_deref(),
        venv_linux: args.venv_linux.as_deref(),
        cwd: args.cwd,
        config_path: None,
        commands_dir: None,
        root_dir: None,
        applications_dir: None,
        os: Some(os),
        write_desktop: true,
    }) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };

    let root = get_projects_root();
    let resolved = resolve_project_path(&info.path, Some(&root), None, os);
    match info.project_type {
        ProjectType::Python => {
            println!(
                "Successfully registered '{}' -> {} (entry: {})",
                args.name,
                resolved.display(),
                info.effective_entry(os)
            );
        }
        ProjectType::Exec => {
            let win_t = info.target_windows.as_deref().unwrap_or("-");
            let lin_t = info.target_linux.as_deref().unwrap_or("-");
            println!(
                "Successfully registered exec '{}' (windows: {win_t}, linux: {lin_t})",
                args.name
            );
        }
    }
    println!("Platforms: {}", info.normalized_platforms().join(", "));

    let active_on_os = info.is_supported(os)
        && (info.project_type == ProjectType::Python || info.effective_target(os).is_some());
    if active_on_os {
        println!(
            "Shim created at {}",
            get_commands_dir(os)
                .join(shim_filename(&args.name, os))
                .display()
        );
        if info.project_type == ProjectType::Python && args.env {
            if let Err(e) = setup_project_environment(&resolved, Some(&info), os, false) {
                eprintln!("ERROR: {e}");
                return 1;
            }
        }
    } else {
        println!(
            "Skipped shim creation ('{}' has no runnable target on {}).",
            args.name,
            os.as_str()
        );
    }

    auto_commit_config(&format!("feat: register '{}'", args.name));
    0
}

fn auto_commit_config(message: &str) {
    let cfg_path = get_config_path();
    let Some(repo_dir) = cfg_path.parent() else {
        return;
    };
    if !repo_dir.join(".git").exists() {
        return;
    }
    let Some(file_name) = cfg_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };

    let add = Command::new("git")
        .args(["-C"])
        .arg(repo_dir)
        .args(["add", "--", file_name])
        .status();
    match add {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("WARN: Auto-commit skipped (git add exited with {s}).");
            return;
        }
        Err(e) => {
            eprintln!("WARN: Auto-commit skipped (could not run git: {e}).");
            return;
        }
    }

    let has_staged = Command::new("git")
        .args(["-C"])
        .arg(repo_dir)
        .args(["diff", "--cached", "--quiet", "--", file_name])
        .status();
    if let Ok(s) = has_staged {
        if s.success() {
            return;
        }
    }

    let commit = Command::new("git")
        .args(["-C"])
        .arg(repo_dir)
        .args(["commit", "-m", message])
        .output();
    match commit {
        Ok(out) if out.status.success() => {
            println!("Auto-committed {file_name}: {message}");
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.trim();
            if err.is_empty() {
                eprintln!(
                    "WARN: Auto-commit failed (git commit exited with {}).",
                    out.status
                );
            } else {
                eprintln!("WARN: Auto-commit failed: {err}");
            }
        }
        Err(e) => {
            eprintln!("WARN: Auto-commit failed (could not run git: {e}).");
        }
    }
}

fn cmd_remove(name: &str) -> i32 {
    match remove_project(name, None, None, None, OsKind::current()) {
        Ok(true) => {
            let extra = if OsKind::current() == OsKind::Linux {
                " and .desktop entry"
            } else {
                ""
            };
            println!("Removed command '{name}', its shim{extra}.");
            auto_commit_config(&format!("chore: remove '{name}'"));
            0
        }
        Ok(false) => {
            eprintln!("Command '{name}' was not found in registry.");
            1
        }
        Err(e) => {
            eprintln!("ERROR: {e}");
            1
        }
    }
}

fn cmd_info(name: &str) -> i32 {
    let os = OsKind::current();
    let cfg = match load_config(None, true) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let Some(proj) = cfg.projects.get(name) else {
        eprintln!("ERROR: Command '{name}' is not registered.");
        return 1;
    };

    let root_dir = get_effective_root(Some(&cfg), os);
    let resolved = resolve_project_path(&proj.path, Some(&root_dir), None, os);
    let supported = proj.is_supported(os);
    let shim_path = get_commands_dir(os).join(shim_filename(name, os));

    println!("Command:     {name}");
    println!("Type:        {}", proj.project_type.as_str());
    println!(
        "Platforms:   {} (current OS {}: {})",
        proj.normalized_platforms().join(", "),
        os.as_str(),
        if supported { "yes" } else { "no" }
    );
    println!("CWD Mode:    {}", proj.effective_cwd_mode().as_str());
    println!("Project:     {}", resolved.display());

    match proj.project_type {
        ProjectType::Python => {
            let entry = proj.effective_entry(os);
            let expected_py = get_expected_project_python(&resolved, Some(proj), os);
            let py_exe = find_project_python(&resolved, Some(proj), os);
            let status = if !supported {
                format!("UNSUPPORTED on {}", os.as_str())
            } else if !resolved.is_dir() {
                "ERROR: Directory missing".to_string()
            } else if !entry.starts_with("-m ") && !resolved.join(&entry).is_file() {
                "ERROR: Entry point missing".to_string()
            } else if py_exe.is_none() {
                "ERROR: Virtual environment not found".to_string()
            } else {
                "OK".to_string()
            };
            println!("Entry:       {entry}");
            println!("Venv Python: {}", py_exe.unwrap_or(expected_py).display());
            println!(
                "Shim:        {} ({})",
                shim_path.display(),
                if shim_path.is_file() {
                    "present"
                } else {
                    "missing"
                }
            );
            println!("Status:      {status}");
        }
        ProjectType::Exec => {
            println!(
                "Windows tgt: {}",
                proj.target_windows.as_deref().unwrap_or("(none)")
            );
            println!(
                "Linux tgt:   {}",
                proj.target_linux.as_deref().unwrap_or("(none)")
            );
            let status = if !supported {
                format!("UNSUPPORTED on {}", os.as_str())
            } else if let Some(raw_target) = proj.effective_target(os) {
                let target_path = resolve_target_path(&raw_target, &root_dir, &resolved);
                if target_path.is_file() {
                    "OK".to_string()
                } else {
                    format!("ERROR: Target missing ({})", target_path.display())
                }
            } else {
                format!("UNSUPPORTED: No target configured for {}", os.as_str())
            };
            println!(
                "Shim:        {} ({})",
                shim_path.display(),
                if shim_path.is_file() {
                    "present"
                } else {
                    "missing"
                }
            );
            println!("Status:      {status}");
        }
    }

    0
}

fn cmd_init(no_discover: bool) -> i32 {
    let os = OsKind::current();
    println!("Initializing runbox environment ({})...", os.as_str());

    let cfg_path = get_config_path();
    let cfg = if !cfg_path.is_file() {
        let empty = Config::empty();
        if let Err(e) = save_config(&empty, Some(&cfg_path)) {
            eprintln!("ERROR: {e}");
            return 1;
        }
        println!("Created configuration file: {}", cfg_path.display());
        empty
    } else {
        match load_config(Some(&cfg_path), true) {
            Ok(c) => {
                println!("Configuration file ready: {}", cfg_path.display());
                c
            }
            Err(e) => {
                eprintln!("ERROR: {e}");
                return 1;
            }
        }
    };

    let cmd_dir = get_commands_dir(os);
    if let Err(e) = std::fs::create_dir_all(&cmd_dir) {
        eprintln!("ERROR: Failed to create {}: {e}", cmd_dir.display());
        return 1;
    }
    println!("Commands directory ready: {}", cmd_dir.display());

    if os == OsKind::Windows {
        match add_to_user_path(&cmd_dir) {
            Ok(true) => {
                println!(r"Added commands directory to User PATH via Registry (HKCU\Environment).");
                println!("Broadcasted WM_SETTINGCHANGE.");
            }
            Ok(false) => println!("{} is already in User PATH.", cmd_dir.display()),
            Err(e) => eprintln!("WARN: {e}"),
        }
    } else {
        let root_dir = get_effective_root(Some(&cfg), os);
        match write_uv_wrapper(&root_dir, None, None, None) {
            Ok(wrap_path) => {
                println!("uv wrapper ready: {}", wrap_path.display());
                let home = home_dir();
                match setup_linux_path(&cmd_dir, &home, None, wrap_path.parent()) {
                    Ok(results) => {
                        for (p, action) in results {
                            println!("PATH config ({action}): {}", p.display());
                        }
                    }
                    Err(e) => eprintln!("WARN: {e}"),
                }
            }
            Err(e) => eprintln!("WARN: {e}"),
        }
        println!("Note: Log out and back in for environment.d changes to apply to GUI apps.");
    }

    match sync_shims(None, Some(&cmd_dir), None, os) {
        Ok(n) => println!(
            "Synchronized {n} command shim{}.",
            if n == 1 { "" } else { "s" }
        ),
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    }

    if os == OsKind::Linux {
        match sync_desktop_entries(&cfg.projects, &cmd_dir, None) {
            Ok((w, r)) => println!("Desktop entries: {w} generated, {r} removed."),
            Err(e) => eprintln!("WARN: {e}"),
        }
    }

    if !no_discover && atty_stdin() {
        print!("\nWould you like to scan and discover existing projects now? [Y/n]: ");
        let _ = io::stdout().flush();
        let mut ans = String::new();
        if io::stdin().read_line(&mut ans).is_ok() {
            let trimmed = ans.trim().to_ascii_lowercase();
            if trimmed.is_empty() || trimmed == "y" || trimmed == "yes" {
                return cmd_discover(false);
            }
        }
    }

    println!("\nrunbox initialization complete.");
    0
}

fn atty_stdin() -> bool {
    use std::io::IsTerminal;
    io::stdin().is_terminal()
}

fn cmd_discover(auto_all: bool) -> i32 {
    let root = get_projects_root();
    println!("Scanning {} for Python projects...\n", root.display());
    let candidates = discover_projects(Some(&root), None);

    if candidates.is_empty() {
        println!("No new Python projects discovered.");
        return 0;
    }

    let registered: Vec<&DiscoveredProject> =
        candidates.iter().filter(|c| c.is_registered).collect();
    let unregistered: Vec<&DiscoveredProject> =
        candidates.iter().filter(|c| !c.is_registered).collect();

    if !registered.is_empty() {
        let names: Vec<&str> = registered.iter().map(|c| c.name.as_str()).collect();
        println!(
            "Already registered ({}): {}\n",
            registered.len(),
            names.join(", ")
        );
    }

    if unregistered.is_empty() {
        println!("All discovered projects are already registered.");
        return 0;
    }

    println!("Python projects discovered:");
    println!("------------------------------------------------------------------------");
    for (idx, c) in unregistered.iter().enumerate() {
        let venv_str = if c.has_venv {
            " [venv ready]"
        } else {
            " [no venv]"
        };
        let entry_str = c
            .entry_point
            .as_deref()
            .map(|e| format!(" (entry: {e})"))
            .unwrap_or_default();
        let plat_str = if c.is_windows_only {
            let reasons: Vec<&str> = c
                .win_only_reasons
                .iter()
                .take(2)
                .map(String::as_str)
                .collect();
            format!(" [windows-only: {}]", reasons.join(", "))
        } else {
            String::new()
        };
        println!(
            "{:2}. {:<24}{venv_str}{entry_str}{plat_str}",
            idx + 1,
            c.name
        );
    }
    println!("------------------------------------------------------------------------");

    let selected: Vec<&DiscoveredProject> = if auto_all {
        unregistered
    } else {
        print!("\nRegister these projects? [Y/n/numbers e.g. 1,3,4]: ");
        let _ = io::stdout().flush();
        let mut choice = String::new();
        if io::stdin().read_line(&mut choice).is_err() {
            println!("\nAborted.");
            return 1;
        }
        let lower = choice.trim().to_ascii_lowercase();
        if lower == "n" || lower == "no" {
            println!("No projects registered.");
            return 0;
        }
        if lower.is_empty() || lower == "y" || lower == "yes" || lower == "all" {
            unregistered
        } else {
            let mut picks = Vec::new();
            for token in lower.replace(',', " ").split_whitespace() {
                match token.parse::<usize>() {
                    Ok(i) if i >= 1 && i <= unregistered.len() => picks.push(unregistered[i - 1]),
                    Ok(i) => println!("Warning: Index {i} out of range, skipping."),
                    Err(_) => {
                        eprintln!("Invalid input format.");
                        return 1;
                    }
                }
            }
            picks
        }
    };

    let mut reg_count = 0usize;
    for proj in selected {
        match add_project(AddProjectOptions {
            name: &proj.name,
            project_dir: Some(&proj.directory),
            project_type: ProjectType::Python,
            entry: proj.entry_point.as_deref(),
            target_windows: None,
            target_linux: None,
            platforms: Some(proj.suggested_platforms.clone()),
            entry_windows: None,
            entry_linux: None,
            venv_windows: None,
            venv_linux: None,
            cwd: None,
            config_path: None,
            commands_dir: None,
            root_dir: Some(&root),
            applications_dir: None,
            os: Some(OsKind::current()),
            write_desktop: true,
        }) {
            Ok(_) => {
                let tag = if proj.is_windows_only {
                    " [windows-only]"
                } else {
                    ""
                };
                println!("Registered: {}{tag}", proj.name);
                reg_count += 1;
            }
            Err(e) => println!("Skipped {}: {e}", proj.name),
        }
    }

    println!(
        "\nRegistered {reg_count} project{}.",
        if reg_count == 1 { "" } else { "s" }
    );
    0
}

fn cmd_install(name: Option<&str>) -> i32 {
    let os = OsKind::current();
    let cfg = match load_config(None, true) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let root_dir = get_effective_root(Some(&cfg), os);

    if let Some(proj_name) = name {
        let proj = cfg.projects.get(proj_name);
        let target_dir = if let Some(info) = proj {
            if !info.is_supported(os) {
                eprintln!(
                    "ERROR: Project '{proj_name}' is not supported on {}.",
                    os.as_str()
                );
                return 1;
            }
            if info.project_type == ProjectType::Exec {
                eprintln!("ERROR: '{proj_name}' is an executable entry, not a Python project.");
                return 1;
            }
            resolve_project_path(&info.path, Some(&root_dir), None, os)
        } else {
            let cand = root_dir.join(proj_name);
            if cand.is_dir() {
                cand
            } else {
                eprintln!(
                    "ERROR: Project '{proj_name}' is not registered and directory does not exist."
                );
                return 1;
            }
        };

        if let Err(e) = setup_project_environment(&target_dir, proj, os, false) {
            eprintln!("ERROR: {e}");
            return 1;
        }
        if proj.is_some() {
            let _ = sync_shims(None, None, Some(&root_dir), os);
        }
        println!("\nEnvironment setup complete for '{proj_name}'.");
        return 0;
    }

    let cmd_dir = get_commands_dir(os);
    if let Err(e) = std::fs::create_dir_all(&cmd_dir) {
        eprintln!("ERROR: Failed to create {}: {e}", cmd_dir.display());
        return 1;
    }

    match sync_shims(None, Some(&cmd_dir), Some(&root_dir), os) {
        Ok(n) => println!(
            "Generated {n} shim{} in {}",
            if n == 1 { "" } else { "s" },
            cmd_dir.display()
        ),
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    }

    if os == OsKind::Windows {
        match add_to_user_path(&cmd_dir) {
            Ok(true) => println!(r"Added commands directory to User PATH (HKCU\Environment)."),
            Ok(false) => println!("{} is already in User PATH.", cmd_dir.display()),
            Err(e) => eprintln!("WARN: {e}"),
        }
    } else {
        match write_uv_wrapper(&root_dir, None, None, None) {
            Ok(wrap_path) => {
                println!("uv wrapper ready: {}", wrap_path.display());
                let home = home_dir();
                match setup_linux_path(&cmd_dir, &home, None, wrap_path.parent()) {
                    Ok(results) => {
                        for (p, action) in results {
                            println!("PATH ({action}): {}", p.display());
                        }
                    }
                    Err(e) => eprintln!("WARN: {e}"),
                }
            }
            Err(e) => eprintln!("WARN: {e}"),
        }
        match sync_desktop_entries(&cfg.projects, &cmd_dir, None) {
            Ok((w, r)) => println!("Desktop entries: {w} generated, {r} removed."),
            Err(e) => eprintln!("WARN: {e}"),
        }
        println!(
            "\nNote: Restart your shell (or 'source ~/.bashrc' / '~/.zshrc') for CLI PATH changes."
        );
        println!("      A logout/login is required for environment.d changes (desktop launcher / Alt+F2).");
    }

    0
}

fn cmd_env(name: Option<&str>, all: bool, frozen: bool) -> i32 {
    let os = OsKind::current();
    let cfg = match load_config(None, true) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let root_dir = get_effective_root(Some(&cfg), os);

    if all {
        let supported: Vec<(&String, &crate::config::ProjectEntry)> = cfg
            .projects
            .iter()
            .filter(|(_, info)| info.is_supported(os) && info.project_type == ProjectType::Python)
            .collect();
        if supported.is_empty() {
            println!(
                "No registered Python projects supported on {}.",
                os.as_str()
            );
            return 0;
        }
        let mut ok_count = 0usize;
        let mut failed: Vec<(String, String)> = Vec::new();
        for (pname, info) in &supported {
            let pdir = resolve_project_path(&info.path, Some(&root_dir), None, os);
            println!("\n[{pname}] Setting up {} environment...", os.as_str());
            match setup_project_environment(&pdir, Some(info), os, frozen) {
                Ok(_) => ok_count += 1,
                Err(e) => {
                    eprintln!("ERROR [{pname}]: {e}");
                    failed.push(((*pname).clone(), e));
                }
            }
        }
        println!("\nEnvironment Sync Summary:");
        println!("  Succeeded: {ok_count}/{}", supported.len());
        if !failed.is_empty() {
            println!("  Failed:    {}", failed.len());
            for (n, e) in failed {
                eprintln!("    - {n}: {e}");
            }
            return 1;
        }
        return 0;
    }

    let Some(proj_name) = name else {
        eprintln!("ERROR: Specify a project name or pass --all.");
        return 1;
    };

    let proj = cfg.projects.get(proj_name);
    let target_dir = if let Some(info) = proj {
        if !info.is_supported(os) {
            eprintln!(
                "ERROR: Project '{proj_name}' is not supported on {}.",
                os.as_str()
            );
            return 1;
        }
        if info.project_type == ProjectType::Exec {
            eprintln!("ERROR: '{proj_name}' is an executable entry, not a Python project.");
            return 1;
        }
        resolve_project_path(&info.path, Some(&root_dir), None, os)
    } else {
        let cand = root_dir.join(proj_name);
        if cand.is_dir() {
            cand
        } else {
            eprintln!(
                "ERROR: Project '{proj_name}' is not registered and directory does not exist."
            );
            return 1;
        }
    };

    match setup_project_environment(&target_dir, proj, os, frozen) {
        Ok(venv_dir) => {
            println!(
                "Environment ready for '{proj_name}': {}",
                venv_dir.display()
            );
            0
        }
        Err(e) => {
            eprintln!("ERROR: Failed to setup environment for '{proj_name}': {e}");
            1
        }
    }
}

fn cmd_sync(frozen: bool) -> i32 {
    let os = OsKind::current();
    let cfg = match load_config(None, true) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let root_dir = get_effective_root(Some(&cfg), os);
    let cmd_dir = get_commands_dir(os);

    match sync_shims(None, Some(&cmd_dir), Some(&root_dir), os) {
        Ok(n) => println!(
            "Shims synchronized for {}: {n} shim{} in {}",
            os.as_str(),
            if n == 1 { "" } else { "s" },
            cmd_dir.display()
        ),
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    }

    if os == OsKind::Linux {
        match sync_desktop_entries(&cfg.projects, &cmd_dir, None) {
            Ok((w, r)) => println!("Desktop entries: {w} generated, {r} removed."),
            Err(e) => eprintln!("WARN: {e}"),
        }
    }

    let mut created = 0usize;
    let mut failed = Vec::new();
    for (name, info) in &cfg.projects {
        if !info.is_supported(os) || info.project_type != ProjectType::Python {
            continue;
        }
        let proj_dir = resolve_project_path(&info.path, Some(&root_dir), None, os);
        if !proj_dir.is_dir() {
            println!(
                "[SKIP] {name}: project directory missing ({})",
                proj_dir.display()
            );
            continue;
        }
        if find_project_python(&proj_dir, Some(info), os).is_some() {
            continue;
        }
        println!("[SYNC] {name}: creating missing {} venv...", os.as_str());
        match setup_project_environment(&proj_dir, Some(info), os, frozen) {
            Ok(_) => created += 1,
            Err(e) => {
                eprintln!("ERROR [{name}]: {e}");
                failed.push((name.clone(), e));
            }
        }
    }

    if created == 0 && failed.is_empty() {
        println!(
            "All {} virtual environments are already present.",
            os.as_str()
        );
    } else {
        println!(
            "Created {created} missing {} venv{}.",
            os.as_str(),
            if created == 1 { "" } else { "s" }
        );
    }

    if failed.is_empty() {
        0
    } else {
        eprintln!("{} venv(s) failed to sync.", failed.len());
        1
    }
}

fn cmd_open(name: &str) -> i32 {
    let os = OsKind::current();
    let cfg = match load_config(None, true) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let Some(proj) = cfg.projects.get(name) else {
        eprintln!("ERROR: Command '{name}' is not registered.");
        return 1;
    };

    let root_dir = get_effective_root(Some(&cfg), os);
    let proj_dir = resolve_project_path(&proj.path, Some(&root_dir), None, os);

    let folder = if proj_dir.is_dir() {
        proj_dir
    } else if proj.project_type == ProjectType::Exec {
        if let Some(raw_target) = proj.effective_target(os) {
            let target = resolve_target_path(&raw_target, &root_dir, &proj_dir);
            target.parent().map(PathBuf::from).unwrap_or(proj_dir)
        } else {
            proj_dir
        }
    } else {
        proj_dir
    };

    if !folder.is_dir() {
        eprintln!("ERROR: Folder does not exist: {}", folder.display());
        return 1;
    }

    let folder = crate::platforms::strip_verbatim_prefix(&folder);
    let status = if os == OsKind::Windows {
        Command::new("explorer").arg(&folder).status()
    } else {
        Command::new("xdg-open").arg(&folder).status()
    };

    match status {
        Ok(s) if s.success() => {
            println!("Opened {}", folder.display());
            0
        }
        Ok(s) => {
            // explorer.exe often returns exit code 1 even when it succeeds
            if os == OsKind::Windows {
                println!("Opened {}", folder.display());
                0
            } else {
                eprintln!(
                    "ERROR: Failed to open {} (exit {:?})",
                    folder.display(),
                    s.code()
                );
                1
            }
        }
        Err(e) => {
            eprintln!(
                "ERROR: Could not launch file manager for {}: {e}",
                folder.display()
            );
            1
        }
    }
}

fn cmd_version() -> i32 {
    println!(
        "runbox version {} ({})",
        env!("CARGO_PKG_VERSION"),
        OsKind::current().as_str()
    );
    if let Some(uv_path) = find_executable_on_path("uv") {
        if let Ok(out) = Command::new(&uv_path).arg("--version").output() {
            if out.status.success() {
                println!(
                    "{} ({})",
                    String::from_utf8_lossy(&out.stdout).trim(),
                    uv_path.display()
                );
            }
        }
    }
    0
}
