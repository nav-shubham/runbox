#!/usr/bin/env bash
# One-command install & post-format restore script for runbox on Linux.
# Downloads the latest release from GitHub (verified via SHA256SUMS.txt), or
# restores from the offline copy at <tools-root>/bin/runbox when --offline or
# offline network is detected. Never touches Windows .venv/ directories or the
# existing Python pytool installation.

set -euo pipefail

REPO="${RUNBOX_REPO:-${PYTOOL_REPO:-nav-shubham/runbox}}"
ASSET_NAME="runbox-x86_64-unknown-linux-musl"
DEFAULT_MOUNT="${RUNBOX_WIN_DRIVE_MOUNT:-${PYTOOL_WIN_DRIVE_MOUNT:-/mnt/d}}"
ROOT_DIR="${RUNBOX_HOME:-${PYTOOL_HOME:-${DEFAULT_MOUNT%/}/PythonTools}}"
OFFLINE_ONLY=0
SKIP_SYNC=0

for arg in "$@"; do
    case "$arg" in
        --root=*) ROOT_DIR="${arg#--root=}" ;;
        --repo=*) REPO="${arg#--repo=}" ;;
        --offline) OFFLINE_ONLY=1 ;;
        --skip-sync) SKIP_SYNC=1 ;;
        --help|-h)
            cat <<'EOF'
Usage: install.sh [--root=/path/to/PythonTools] [--repo=owner/repo] [--offline] [--skip-sync]

Environment variables:
  RUNBOX_HOME             Override shared tools root (default: /mnt/d/PythonTools)
  RUNBOX_WIN_DRIVE_MOUNT  Windows drive mount point on Linux (default: /mnt/d)
  RUNBOX_REPO             GitHub repo for releases (default: nav-shubham/runbox)
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 2
            ;;
    esac
done

ROOT_DIR="${ROOT_DIR%/}"
STATE_DIR="$HOME/.local/share/runbox"
LOCAL_BIN="$HOME/.local/bin"
OFFLINE_BIN="$ROOT_DIR/bin/runbox"
INSTALL_BIN="$LOCAL_BIN/runbox"
STATE_FILE="$STATE_DIR/state.local.toml"
SHELL_NAME="$(basename "${SHELL:-bash}")"

mkdir -p "$STATE_DIR" "$LOCAL_BIN"

echo "========================================"
echo "  runbox Linux Installer                "
echo "========================================"
echo "Tools root:     $ROOT_DIR"
echo "Install target: $INSTALL_BIN"
echo "Offline backup: $OFFLINE_BIN"
echo ""

install_from_offline() {
    if [ ! -f "$OFFLINE_BIN" ]; then
        echo "ERROR: No offline backup binary found at $OFFLINE_BIN." >&2
        exit 1
    fi
    cp -f "$OFFLINE_BIN" "$INSTALL_BIN.tmp"
    chmod 0755 "$INSTALL_BIN.tmp"
    mv -f "$INSTALL_BIN.tmp" "$INSTALL_BIN"
    echo "Restored runbox from offline backup: $OFFLINE_BIN"
}

download_and_verify() {
    local tmp_dir api_json tag bin_url sums_url expected actual
    tmp_dir="$(mktemp -d)"
    trap 'rm -rf "$tmp_dir"' RETURN

    api_json="$(curl -fsSL -H "Accept: application/vnd.github+json" \
        "https://api.github.com/repos/${REPO}/releases/latest")"
    tag="$(printf '%s' "$api_json" | grep -o '"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"' | head -n1 | cut -d'"' -f4)"
    bin_url="https://github.com/${REPO}/releases/download/${tag}/${ASSET_NAME}"
    sums_url="https://github.com/${REPO}/releases/download/${tag}/SHA256SUMS.txt"

    echo "Downloading ${tag} (${ASSET_NAME})..."
    curl -fsSL "$sums_url" -o "$tmp_dir/SHA256SUMS.txt"
    curl -fsSL "$bin_url" -o "$tmp_dir/$ASSET_NAME"

    expected="$(awk -v asset="$ASSET_NAME" '{sub(/^\*/, "", $2); if ($2 == asset) print tolower($1)}' "$tmp_dir/SHA256SUMS.txt" | head -n1)"
    if [ -z "$expected" ]; then
        echo "ERROR: Checksum for $ASSET_NAME not found in SHA256SUMS.txt." >&2
        return 1
    fi

    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$tmp_dir/$ASSET_NAME" | awk '{print tolower($1)}')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$tmp_dir/$ASSET_NAME" | awk '{print tolower($1)}')"
    else
        echo "ERROR: Neither sha256sum nor shasum is available." >&2
        return 1
    fi

    if [ "$actual" != "$expected" ]; then
        echo "ERROR: SHA256 mismatch! expected=$expected actual=$actual" >&2
        return 1
    fi
    echo "SHA256 verified OK."

    chmod 0755 "$tmp_dir/$ASSET_NAME"
    mv -f "$tmp_dir/$ASSET_NAME" "$INSTALL_BIN"

    if [ -d "$ROOT_DIR" ]; then
        mkdir -p "$ROOT_DIR/bin"
        cp -f "$INSTALL_BIN" "$OFFLINE_BIN.tmp" 2>/dev/null && \
            chmod 0755 "$OFFLINE_BIN.tmp" 2>/dev/null && \
            mv -f "$OFFLINE_BIN.tmp" "$OFFLINE_BIN" 2>/dev/null && \
            echo "Saved offline backup to $OFFLINE_BIN" || \
            echo "Note: could not write offline backup to $OFFLINE_BIN (drive missing or read-only)."
    fi
}

if [ "$OFFLINE_ONLY" -eq 1 ]; then
    install_from_offline
else
    if ! download_and_verify; then
        if [ -f "$OFFLINE_BIN" ]; then
            echo "Online download failed; falling back to offline backup..." >&2
            install_from_offline
        else
            echo "ERROR: Failed to install runbox from GitHub and no offline backup exists." >&2
            exit 1
        fi
    fi
fi

# Ensure uv is installed
export PATH="$LOCAL_BIN:$HOME/.cargo/bin:$PATH"
if ! command -v uv >/dev/null 2>&1; then
    if [ "$OFFLINE_ONLY" -eq 0 ] && command -v curl >/dev/null 2>&1; then
        echo "Installing uv..."
        curl -LsSf https://astral.sh/uv/install.sh | sh
        export PATH="$LOCAL_BIN:$HOME/.cargo/bin:$PATH"
    else
        echo "WARN: uv not found. Install uv to create Python project venvs."
    fi
fi

# Write machine-local state.local.toml (never overwrites shared config.toml)
MOUNT_DETECTED="$(dirname "$ROOT_DIR")"
if command -v findmnt >/dev/null 2>&1 && [ -d "$ROOT_DIR" ]; then
    detected="$(findmnt -n -o TARGET --target "$ROOT_DIR" 2>/dev/null || true)"
    [ -n "$detected" ] && MOUNT_DETECTED="$detected"
fi

cat > "$STATE_FILE.tmp" <<EOF
mount_point = "${MOUNT_DETECTED}"
root = "${ROOT_DIR}"
shim_dir = "${STATE_DIR}/commands"
wrapper_dir = "${STATE_DIR}/bin"
pycache_dir = "${HOME}/.cache/runbox/pycache"
shell = "${SHELL_NAME}"
EOF
mv -f "$STATE_FILE.tmp" "$STATE_FILE"

if [ -d "$ROOT_DIR" ]; then
    RUNBOX_HOME="$ROOT_DIR" "$INSTALL_BIN" init --no-discover
    if [ "$SKIP_SYNC" -eq 0 ] && command -v uv >/dev/null 2>&1; then
        echo ""
        echo "Syncing shims and missing Linux virtual environments..."
        RUNBOX_HOME="$ROOT_DIR" "$INSTALL_BIN" sync --frozen || true
    fi
    echo ""
    RUNBOX_HOME="$ROOT_DIR" "$INSTALL_BIN" doctor || true
else
    echo "NOTE: Tools root '$ROOT_DIR' is not mounted yet."
    echo "Mount your shared drive and run: runbox init && runbox sync"
fi

echo ""
echo "Installed: $("$INSTALL_BIN" version | head -n1)"
echo "Restart your shell (or 'source ~/.bashrc' / '~/.zshrc') to pick up PATH updates."
