use std::path::{Path, PathBuf};

use crate::desktop::shell_quote;
use crate::platforms::{
    atomic_write_text, get_linux_venv_base_dir, get_pytool_venv_dir, get_wrapper_bin_dir, home_dir,
};

pub fn uv_wrapper_path(wrapper_dir: Option<&Path>) -> PathBuf {
    wrapper_dir
        .map(PathBuf::from)
        .unwrap_or_else(get_wrapper_bin_dir)
        .join("uv")
}

fn fmt_home_rel(p: Option<&Path>, fallback: &str) -> String {
    let Some(path) = p else {
        return fallback.to_string();
    };
    let home = home_dir();
    let home_res = home.canonicalize().unwrap_or(home);
    let p_res = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if let Ok(rel) = p_res.strip_prefix(&home_res) {
        let rel_posix = rel.to_string_lossy().replace('\\', "/");
        if rel_posix.is_empty() || rel_posix == "." {
            "\"$HOME\"".to_string()
        } else {
            format!("\"$HOME/{rel_posix}\"")
        }
    } else {
        shell_quote(&path.to_string_lossy())
    }
}

pub fn render_uv_wrapper(
    root_dir: &Path,
    venvs_dir: Option<&Path>,
    pytool_venv_dir: Option<&Path>,
) -> String {
    let baked_root = root_dir.to_string_lossy();
    let baked_root = baked_root.trim_end_matches('/');
    let baked_root = if baked_root.is_empty() {
        "/"
    } else {
        baked_root
    };
    let baked_root_q = shell_quote(baked_root);
    let venvs_expr = fmt_home_rel(venvs_dir, "\"$HOME/.local/share/pytool/venvs\"");
    let pytool_venv_expr = fmt_home_rel(pytool_venv_dir, "\"$HOME/.local/share/pytool/venv\"");

    format!(
        r##"#!/usr/bin/env bash
# Managed by runbox. Routes `uv` virtualenvs for projects under the shared
# NTFS PythonTools root into ~/.local/share/pytool/venvs/<project> (or
# ~/.local/share/pytool/venv for pytool itself), keeping Windows .venv safe.
set -euo pipefail

SELF_REAL="$(realpath -m "${{BASH_SOURCE[0]}}" 2>/dev/null || printf '%s' "${{BASH_SOURCE[0]}}")"

is_uv_wrapper() {{
    local path="$1"
    local magic="" line="" i=0
    IFS= read -r -n 2 magic <"$path" 2>/dev/null || return 1
    [ "$magic" = '#!' ] || return 1
    while [ "$i" -lt 5 ] && IFS= read -r line; do
        case "$line" in
            "# Managed by pytool."* | "# Managed by runbox."*) return 0 ;;
        esac
        i=$((i + 1))
    done <"$path" 2>/dev/null
    return 1
}}

find_real_uv() {{
    local dir cand cand_real
    local old_ifs="$IFS"
    IFS=:
    for dir in $PATH; do
        [ -n "$dir" ] || continue
        cand="${{dir%/}}/uv"
        if [ -x "$cand" ] && [ ! -d "$cand" ]; then
            cand_real="$(realpath -m "$cand" 2>/dev/null || printf '%s' "$cand")"
            if [ "$cand_real" != "$SELF_REAL" ] && ! is_uv_wrapper "$cand_real"; then
                IFS="$old_ifs"
                printf '%s\n' "$cand"
                return 0
            fi
        fi
    done
    IFS="$old_ifs"

    for cand in "$HOME/.local/bin/uv" "$HOME/.cargo/bin/uv" "/usr/local/bin/uv" "/usr/bin/uv"; do
        if [ -x "$cand" ] && [ ! -d "$cand" ]; then
            cand_real="$(realpath -m "$cand" 2>/dev/null || printf '%s' "$cand")"
            if [ "$cand_real" != "$SELF_REAL" ] && ! is_uv_wrapper "$cand_real"; then
                printf '%s\n' "$cand"
                return 0
            fi
        fi
    done
    return 1
}}

REAL_UV="$(find_real_uv || true)"
if [ -z "$REAL_UV" ]; then
    echo "ERROR: runbox uv wrapper could not locate the real 'uv' binary on PATH." >&2
    exit 127
fi

if [ -n "${{UV_PROJECT_ENVIRONMENT:-}}" ]; then
    exec "$REAL_UV" "$@"
fi

resolve_path() {{
    local base="$1"
    local p="$2"
    if [[ "$p" = /* ]]; then
        realpath -m "$p" 2>/dev/null || printf '%s' "$p"
    else
        realpath -m "$base/$p" 2>/dev/null || printf '%s/%s' "$base" "$p"
    fi
}}

work_dir="$(realpath -m "$PWD" 2>/dev/null || printf '%s' "$PWD")"
if [ -n "${{UV_WORKING_DIR:-}}" ]; then
    work_dir="$(resolve_path "$work_dir" "$UV_WORKING_DIR")"
fi

proj_dir=""
if [ -n "${{UV_PROJECT:-}}" ]; then
    proj_dir="$(resolve_path "$work_dir" "$UV_PROJECT")"
fi

subcmd=""
in_run_cmd=0
args=("$@")
i=0
n="${{#args[@]}}"
while [ "$i" -lt "$n" ]; do
    arg="${{args[$i]}}"
    if [ "$arg" = "--" ] || [ "$in_run_cmd" -eq 1 ]; then
        break
    fi
    case "$arg" in
        --directory)
            if [ $((i + 1)) -lt "$n" ]; then
                i=$((i + 1))
                work_dir="$(resolve_path "$work_dir" "${{args[$i]}}")"
            fi
            ;;
        --directory=*)
            work_dir="$(resolve_path "$work_dir" "${{arg#--directory=}}")"
            ;;
        --project)
            if [ $((i + 1)) -lt "$n" ]; then
                i=$((i + 1))
                proj_dir="$(resolve_path "$work_dir" "${{args[$i]}}")"
            fi
            ;;
        --project=*)
            proj_dir="$(resolve_path "$work_dir" "${{arg#--project=}}")"
            ;;
        --python|-p|--with|--with-editable|--with-requirements|--group|--extra|--package|--env-file|--index|--default-index|--index-url|--extra-index-url|--find-links|--cache-dir|--config-file|--python-preference|--python-fetch|--link-mode|--color|--script|--module|-m)
            if [ "$arg" = "-m" ] || [ "$arg" = "--module" ] || [ "$arg" = "--script" ]; then
                if [ "$subcmd" = "run" ]; then
                    in_run_cmd=1
                fi
            fi
            i=$((i + 1))
            ;;
        --*|-*)
            ;;
        *)
            if [ -z "$subcmd" ]; then
                subcmd="$arg"
            elif [ "$subcmd" = "run" ]; then
                in_run_cmd=1
            fi
            ;;
    esac
    i=$((i + 1))
done

target_dir="${{proj_dir:-$work_dir}}"
root_raw="${{RUNBOX_HOME:-{baked_root_q}}}"
root_dir="$(realpath -m "$root_raw" 2>/dev/null || printf '%s' "${{root_raw%/}}")"
root_dir="${{root_dir%/}}"

if [ -n "$root_dir" ] && [[ "$target_dir" == "$root_dir/"* ]]; then
    rel="${{target_dir#"$root_dir/"}}"
    proj="${{rel%%/*}}"
    if [ -n "$proj" ] && [ "$proj" != "." ] && [ "$proj" != ".." ]; then
        if [ "$proj" = "pytool" ]; then
            export UV_PROJECT_ENVIRONMENT={pytool_venv_expr}
        else
            export UV_PROJECT_ENVIRONMENT={venvs_expr}/"$proj"
        fi
        if [ -z "${{UV_CACHE_DIR:-}}" ]; then
            export UV_CACHE_DIR="$HOME/.cache/uv"
        fi
    fi
fi

exec "$REAL_UV" "$@"
"##
    )
}

pub fn write_uv_wrapper(
    root_dir: &Path,
    wrapper_dir: Option<&Path>,
    venvs_dir: Option<&Path>,
    pytool_venv_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let target = uv_wrapper_path(wrapper_dir);
    let default_venvs = get_linux_venv_base_dir();
    let default_pytool_venv = get_pytool_venv_dir();
    let content = render_uv_wrapper(
        root_dir,
        Some(venvs_dir.unwrap_or(&default_venvs)),
        Some(pytool_venv_dir.unwrap_or(&default_pytool_venv)),
    );
    atomic_write_text(&target, &content, "\n", Some(0o755))
        .map_err(|e| format!("Failed to write uv wrapper {}: {e}", target.display()))?;
    Ok(target)
}
