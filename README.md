# runbox

Cross-platform project and executable launcher written in Rust for **Windows + Linux dual-boot** setups sharing a single drive (e.g., `D:\PythonTools` on Windows and `/mnt/d/PythonTools` on Linux).

- Launches registered **Python projects** with each project's own virtual environment interpreter (never system Python; `uv` manages venvs).
- Launches registered **executables and scripts** (`type = "exec"`) with separate Windows and Linux targets.
- Never deletes, rebuilds, or modifies the other OS's virtual environment.
- Single shared TOML config (`config.toml`) storing paths relative to the tools root. Automatically reuses `<root>/pytool/config.toml` and existing `~/.local/share/pytool/venvs/` when migrating from Python `pytool`.
- Runs side-by-side with Python `pytool` without touching `pytool` itself (`~/.local/bin/runbox`, `~/.local/share/runbox/`, `<root>/runbox/commands/`, `runbox-*.desktop`, `# >>> runbox >>>` PATH blocks).
- Windows: `.cmd` shims calling `runbox run <name> -- %*`, pauses with `Press any key to continue...` when launched from Win+R (no pause in existing terminals), forwards Ctrl+C and exit codes.
- Linux: POSIX bash shims on the native Linux filesystem (`~/.local/share/runbox/commands/`), `.desktop` entries for desktop launchers, and a `uv` wrapper so NTFS project folders never get Linux `.venv/` directories.

---

## Install

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/nav-shubham/runbox/main/install.ps1 | iex
```

To use a custom tools root:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/nav-shubham/runbox/main/install.ps1))) -Root "E:\PythonTools"
```

### Linux (bash)

```bash
curl -fsSL https://raw.githubusercontent.com/nav-shubham/runbox/main/install.sh | bash
```

To use a custom tools root:

```bash
curl -fsSL https://raw.githubusercontent.com/nav-shubham/runbox/main/install.sh | bash -s -- --root=/media/user/drive/PythonTools
```

Both installers:
1. Download the latest release binary from GitHub and verify `SHA256SUMS.txt`.
2. Install to `%LOCALAPPDATA%\runbox\bin\runbox.exe` (Windows) or `~/.local/bin/runbox` (Linux).
3. Save an offline backup copy at `<tools-root>\bin\runbox.exe` or `<tools-root>/bin/runbox`.
4. Ensure `uv` is available.
5. Write machine-local `state.local.toml` (never overwriting your shared `config.toml`).
6. Run `runbox init`, `runbox sync --frozen`, and `runbox doctor`.

---

## Update

```bash
runbox update          # Download latest release, verify SHA256, replace binary
runbox update --check  # Check if a newer release is available
```

On Windows, the running executable is moved to `runbox.exe.old` before the new binary is placed, and `.old` is cleaned up automatically on the next run. When writable, the offline backup on the shared drive (`<root>/bin/`) is updated as well.

---

## Restore After Formatting Either OS

Because your shared `config.toml`, projects, and offline backup binary live on the shared drive:

- **Windows (online):** Run `install.ps1` above.
- **Windows (offline):** Run `install.ps1 -Offline` (or copy `D:\PythonTools\bin\runbox.exe` into `%LOCALAPPDATA%\runbox\bin\`, add it to User PATH, and run `runbox init && runbox sync`).
- **Linux (online):** Mount your shared drive and run `install.sh` above.
- **Linux (offline):** Mount your shared drive and run `bash install.sh --offline` (or copy `/mnt/d/PythonTools/bin/runbox` to `~/.local/bin/runbox`, `chmod +x`, and run `runbox init && runbox sync`).

---

## Rollback

### Roll back to an earlier Rust release

1. Download the desired release asset and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/nav-shubham/runbox/releases).
2. Verify the checksum:
   - Linux: `sha256sum -c SHA256SUMS.txt`
   - Windows: `Get-FileHash -Algorithm SHA256 runbox-x86_64-pc-windows-msvc.exe`
3. Replace `~/.local/bin/runbox` (Linux) or `%LOCALAPPDATA%\runbox\bin\runbox.exe` (Windows) and the offline copy in `<root>/bin/`.

### Switch back to Python `pytool`

`runbox` leaves Python `pytool` completely untouched and keeps schema v2 `config.toml` backwards-compatible. To stop using `runbox`:

- **Linux:** Remove the `# >>> runbox >>>` block from `~/.profile` / `~/.bashrc` / `~/.zshrc` and delete `~/.config/environment.d/runbox.conf` (and optionally `~/.local/bin/runbox` and `~/.local/share/runbox/`). Python `pytool` continues working immediately.
- **Windows:** Remove `%LOCALAPPDATA%\runbox\bin` and `<root>\runbox\commands` from User PATH. Python `pytool` continues working immediately.

If you migrated from a v1 `config.toml`, the original file is preserved at `config.toml.bak-v1`.

---

## Commands

```text
runbox list [--all]                     List registered commands (hide unsupported unless --all)
runbox add <name> [path] [options]      Register a Python project or executable/script
  --type python|exec                    Entry type (default: python)
  --entry <script|-m module>            Python entry point
  --target-windows <path>               Windows executable/script target (for exec)
  --target-linux <path>                 Linux executable/script target (for exec)
  --platforms windows,linux             Supported OSes
  --entry-windows / --entry-linux       Per-OS Python entry overrides
  --venv-windows / --venv-linux         Per-OS venv overrides
  --cwd project|caller                  Working directory mode (default: project for python, caller for exec)
  --env                                 Create/sync venv after adding (python only)
runbox remove <name>                    Unregister command and remove its shim (+ .desktop on Linux)
runbox info <name>                      Show resolved paths, targets, venv, and status
runbox discover [--all]                 Scan root for Python projects (flags Windows-only imports)
runbox env <name> | --all [--frozen]    Create/sync current OS venv(s) via uv
runbox sync [--frozen]                  Recreate shims and missing venvs for the current OS only
runbox open <name>                      Open the project folder in Explorer / xdg-open
runbox completions <powershell|bash|zsh> Generate shell completions
runbox install [name]                   Regenerate shims, PATH setup, and .desktop entries
runbox init [--no-discover]             Initialize config, commands dir, and PATH
runbox doctor                           Run cross-OS diagnostics
runbox update [--check]                 Self-update from GitHub Releases (SHA256 verified)
runbox version                          Show runbox and uv versions
```

---

## Config Format

Schema v2 is shared between Windows and Linux. Paths are stored relative to the tools root using POSIX slashes. Existing v1 configs (`../proj` paths, no `schema_version`) are automatically backed up to `config.toml.bak-v1` and migrated atomically.

```toml
schema_version = 2

[roots]
windows = "D:\\PythonTools"
linux = "/mnt/d/PythonTools"

[projects.example-py]
type = "python"
path = "example_project"
entry = "main.py"
platforms = ["windows", "linux"]

[projects.example-mod]
type = "python"
path = "example_pkg"
entry = "-m example_pkg.cli"
platforms = ["windows", "linux"]

[projects.example-bin]
type = "exec"
path = "bin"
target_windows = "bin/tool.exe"
target_linux = "bin/tool"
platforms = ["windows", "linux"]
```

If `type` is omitted, it defaults to `"python"` for backwards compatibility.

---

## Development

CI runs `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` on both `ubuntu-latest` and `windows-latest` on every push. Tagging `v*` triggers the release workflow to build `x86_64-pc-windows-msvc` and `x86_64-unknown-linux-musl` binaries with `SHA256SUMS.txt`.
