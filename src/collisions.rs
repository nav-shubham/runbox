use std::collections::BTreeSet;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::paths::get_commands_dir;
use crate::platforms::{is_executable_file, OsKind};

pub const WINDOWS_BUILTIN_COMMANDS: &[&str] = &[
    "assoc",
    "break",
    "call",
    "cd",
    "chdir",
    "cls",
    "color",
    "copy",
    "date",
    "del",
    "dir",
    "echo",
    "endlocal",
    "erase",
    "exit",
    "for",
    "ftype",
    "goto",
    "if",
    "md",
    "mkdir",
    "move",
    "path",
    "pause",
    "popd",
    "prompt",
    "pushd",
    "rd",
    "rem",
    "ren",
    "rename",
    "rmdir",
    "set",
    "setlocal",
    "shift",
    "start",
    "time",
    "title",
    "type",
    "ver",
    "verify",
    "vol",
    "where",
    "xcopy",
    "robocopy",
    "cat",
    "clear",
    "cp",
    "diff",
    "gci",
    "gc",
    "gcm",
    "gm",
    "gp",
    "gpv",
    "group",
    "history",
    "kill",
    "lp",
    "ls",
    "measure",
    "mi",
    "mount",
    "mp",
    "mv",
    "nal",
    "ndr",
    "ni",
    "nmo",
    "npssc",
    "nsn",
    "nv",
    "ogv",
    "pwd",
    "r",
    "rbp",
    "rcjc",
    "rcsn",
    "rdr",
    "ri",
    "rjc",
    "rjb",
    "rm",
    "rmo",
    "rni",
    "rnp",
    "rp",
    "rsnp",
    "rujc",
    "rv",
    "rvpa",
    "rwmi",
    "sajb",
    "sal",
    "saps",
    "sasv",
    "sc",
    "select",
    "shcm",
    "si",
    "sl",
    "sleep",
    "sls",
    "sort",
    "sp",
    "spv",
    "sv",
    "swmi",
    "tee",
    "trcm",
    "wait",
    "wjb",
    "write",
    "runbox",
    "pytool",
    "python",
    "pythonw",
    "pip",
    "uv",
    "cmd",
    "powershell",
    "pwsh",
];

pub const FALLBACK_POSIX_BUILTINS: &[&str] = &[
    "alias",
    "bg",
    "bind",
    "break",
    "builtin",
    "caller",
    "cd",
    "command",
    "compgen",
    "complete",
    "compopt",
    "continue",
    "declare",
    "dirs",
    "disown",
    "echo",
    "enable",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fc",
    "fg",
    "getopts",
    "hash",
    "help",
    "history",
    "jobs",
    "kill",
    "let",
    "local",
    "logout",
    "mapfile",
    "popd",
    "printf",
    "pushd",
    "pwd",
    "read",
    "readarray",
    "readonly",
    "return",
    "set",
    "shift",
    "shopt",
    "source",
    "suspend",
    "test",
    "times",
    "trap",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "wait",
];

pub const FALLBACK_POSIX_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "case", "esac", "for", "select", "while", "until", "do",
    "done", "in", "function", "time", "coproc",
];

pub fn linux_shell_builtins_and_keywords() -> (BTreeSet<String>, BTreeSet<String>) {
    let mut builtins = BTreeSet::new();
    let mut keywords = BTreeSet::new();

    if let Ok(out) = Command::new("bash").args(["-c", "compgen -b"]).output() {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let t = line.trim();
                if !t.is_empty() {
                    builtins.insert(t.to_string());
                }
            }
        }
    }
    if let Ok(out) = Command::new("bash").args(["-c", "compgen -k"]).output() {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let t = line.trim();
                if !t.is_empty() {
                    keywords.insert(t.to_string());
                }
            }
        }
    }

    if builtins.is_empty() {
        for b in FALLBACK_POSIX_BUILTINS {
            builtins.insert((*b).to_string());
        }
    }
    if keywords.is_empty() {
        for k in FALLBACK_POSIX_KEYWORDS {
            keywords.insert((*k).to_string());
        }
    }

    (builtins, keywords)
}

pub fn find_path_collisions(name: &str, ignore_dir: Option<&Path>) -> Vec<PathBuf> {
    let owned_ignore;
    let ignore = match ignore_dir {
        Some(d) => d,
        None => {
            owned_ignore = get_commands_dir(OsKind::current());
            &owned_ignore
        }
    };
    let ignore_res = ignore
        .canonicalize()
        .unwrap_or_else(|_| ignore.to_path_buf());

    let mut collisions = Vec::new();
    let mut seen = BTreeSet::new();

    let Some(path_var) = env::var_os("PATH") else {
        return collisions;
    };

    #[cfg(windows)]
    let exts: Vec<String> = env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();

    for dir in env::split_paths(&path_var) {
        let dir_res = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        if dir_res == ignore_res || dir_res.starts_with(&ignore_res) {
            continue;
        }

        #[cfg(not(windows))]
        {
            let cand = dir.join(name);
            if is_executable_file(&cand) {
                let cand_res = cand.canonicalize().unwrap_or_else(|_| cand.clone());
                if seen.insert(cand_res) {
                    collisions.push(cand);
                }
            }
        }

        #[cfg(windows)]
        {
            let cand = dir.join(name);
            if cand.is_file() {
                let cand_res = cand.canonicalize().unwrap_or_else(|_| cand.clone());
                if seen.insert(cand_res) {
                    collisions.push(cand);
                }
            }
            for ext in &exts {
                let with_ext = dir.join(format!("{name}{ext}"));
                if is_executable_file(&with_ext) {
                    let cand_res = with_ext.canonicalize().unwrap_or_else(|_| with_ext.clone());
                    if seen.insert(cand_res) {
                        collisions.push(with_ext);
                    }
                }
            }
        }
    }

    collisions
}

pub fn check_collision(name: &str, ignore_dir: Option<&Path>, os: OsKind) -> Option<String> {
    let clean = name.trim();
    let lower = clean.to_ascii_lowercase();

    if clean.is_empty() {
        return Some("Command name cannot be empty.".to_string());
    }

    if lower == "runbox" || lower == "pytool" {
        return Some(format!(
            "'{name}' collides with the reserved '{lower}' command itself."
        ));
    }

    // Block builtins for the target OS
    match os {
        OsKind::Windows => {
            if WINDOWS_BUILTIN_COMMANDS.contains(&lower.as_str()) {
                return Some(format!(
                    "'{name}' collides with a Windows / PowerShell builtin command or reserved alias."
                ));
            }
        }
        OsKind::Linux => {
            let (builtins, keywords) = linux_shell_builtins_and_keywords();
            if builtins.contains(clean) || builtins.contains(&lower) {
                return Some(format!(
                    "'{name}' collides with a shell builtin command (compgen -b)."
                ));
            }
            if keywords.contains(clean) || keywords.contains(&lower) {
                return Some(format!(
                    "'{name}' collides with a shell keyword (compgen -k)."
                ));
            }
        }
    }

    // Also block cross-OS builtins so shared configs stay safe on both OSes
    if os == OsKind::Linux && WINDOWS_BUILTIN_COMMANDS.contains(&lower.as_str()) {
        return Some(format!(
            "'{name}' collides with a Windows / PowerShell builtin command or reserved alias."
        ));
    }
    if os == OsKind::Windows
        && (FALLBACK_POSIX_BUILTINS.contains(&lower.as_str())
            || FALLBACK_POSIX_KEYWORDS.contains(&lower.as_str()))
    {
        return Some(format!(
            "'{name}' collides with a Linux/POSIX shell builtin or keyword."
        ));
    }

    let hits = find_path_collisions(clean, ignore_dir);
    if let Some(first) = hits.first() {
        return Some(format!(
            "'{name}' collides with an existing executable on PATH: {}",
            first.display()
        ));
    }

    None
}
