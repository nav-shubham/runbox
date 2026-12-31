use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::paths::{get_offline_bin_dir, get_projects_root};
use crate::platforms::OsKind;

pub const DEFAULT_REPO: &str = "nav-shubham/pytool-rs";

#[derive(Debug, Deserialize)]
struct ReleaseInfo {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

pub fn current_target_asset() -> Result<&'static str, String> {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Ok("pytool-x86_64-pc-windows-msvc.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Ok("pytool-x86_64-unknown-linux-musl")
    } else {
        Err(
            "Self-update is currently supported only on x86_64 Windows and x86_64 Linux."
                .to_string(),
        )
    }
}

pub fn cleanup_old_binary() {
    let Ok(exe) = env::current_exe() else {
        return;
    };
    let old_path = old_binary_path(&exe);
    if old_path.exists() {
        let _ = fs::remove_file(old_path);
    }
}

fn old_binary_path(exe: &Path) -> PathBuf {
    let fname = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "pytool".to_string());
    exe.with_file_name(format!("{fname}.old"))
}

pub fn verify_sha256_bytes(data: &[u8], expected_hex: &str) -> bool {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let actual = hex::encode(hasher.finalize());
    actual.eq_ignore_ascii_case(expected_hex.trim())
}

pub fn parse_checksums_file(content: &str, asset_name: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?;
        let clean_name = name.trim_start_matches('*');
        if clean_name == asset_name && hash.len() == 64 {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn replace_binary(current_exe: &Path, new_bytes: &[u8]) -> Result<(), String> {
    let parent = current_exe
        .parent()
        .ok_or_else(|| "Cannot determine directory of current executable.".to_string())?;
    let tmp_name = format!(
        ".{}.update.tmp",
        current_exe
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    );
    let tmp_path = parent.join(tmp_name);

    {
        let mut file = File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp binary {}: {e}", tmp_path.display()))?;
        io::Write::write_all(&mut file, new_bytes)
            .map_err(|e| format!("Failed to write new binary: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("Failed to flush new binary: {e}"))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755));
        fs::rename(&tmp_path, current_exe).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("Failed to replace {}: {e}", current_exe.display())
        })?;
    }

    #[cfg(windows)]
    {
        // Windows locks running executables, so rename the running exe to .old first.
        let old_path = old_binary_path(current_exe);
        let _ = fs::remove_file(&old_path);
        fs::rename(current_exe, &old_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!(
                "Failed to move running executable {} aside: {e}",
                current_exe.display()
            )
        })?;
        if let Err(e) = fs::rename(&tmp_path, current_exe) {
            // Roll back immediately if placing the new binary fails.
            let _ = fs::rename(&old_path, current_exe);
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to install new executable: {e}"));
        }
    }

    Ok(())
}

pub fn run_update(repo_override: Option<&str>, check_only: bool) -> Result<(), String> {
    let repo = repo_override.unwrap_or(DEFAULT_REPO);
    let asset_name = current_target_asset()?;
    let current_ver = env!("CARGO_PKG_VERSION");

    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let release: ReleaseInfo = ureq::get(&api_url)
        .set("User-Agent", &format!("pytool/{current_ver}"))
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Failed to fetch latest release from {api_url}: {e}"))?
        .into_json()
        .map_err(|e| format!("Failed to parse GitHub release JSON: {e}"))?;

    let latest_ver = release.tag_name.trim_start_matches('v');
    if latest_ver == current_ver {
        println!("pytool is already up to date (v{current_ver}).");
        return Ok(());
    }

    println!("New version available: v{latest_ver} (current: v{current_ver})");
    if check_only {
        println!("Run 'pytool update' to install it.");
        return Ok(());
    }

    let bin_asset = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .ok_or_else(|| {
            format!(
                "Release {} does not contain asset '{asset_name}'.",
                release.tag_name
            )
        })?;

    let sums_asset = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .ok_or_else(|| {
            format!(
                "Release {} does not contain SHA256SUMS.txt.",
                release.tag_name
            )
        })?;

    println!("Downloading SHA256SUMS.txt...");
    let sums_text = download_string(&sums_asset.browser_download_url, current_ver)?;
    let expected_hash = parse_checksums_file(&sums_text, asset_name)
        .ok_or_else(|| format!("Checksum for '{asset_name}' not found in SHA256SUMS.txt."))?;

    println!("Downloading {asset_name}...");
    let new_bytes = download_bytes(&bin_asset.browser_download_url, current_ver)?;

    print!("Verifying SHA256 checksum... ");
    if !verify_sha256_bytes(&new_bytes, &expected_hash) {
        println!("FAILED");
        return Err("SHA256 checksum mismatch! Update aborted.".to_string());
    }
    println!("OK");

    let exe_path = env::current_exe()
        .map_err(|e| format!("Failed to determine current executable path: {e}"))?;
    replace_binary(&exe_path, &new_bytes)?;
    println!("Updated {} to v{latest_ver}.", exe_path.display());

    // Keep the offline backup copy on the shared drive in sync when writable.
    let root = get_projects_root();
    if root.is_dir() {
        let offline_dir = get_offline_bin_dir(&root);
        let offline_name = if OsKind::current() == OsKind::Windows {
            "pytool.exe"
        } else {
            "pytool"
        };
        let offline_path = offline_dir.join(offline_name);
        if fs::create_dir_all(&offline_dir).is_ok() {
            if let Ok(()) = fs::write(&offline_path, &new_bytes) {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&offline_path, fs::Permissions::from_mode(0o755));
                }
                println!("Updated offline backup: {}", offline_path.display());
            }
        }
    }

    Ok(())
}

fn download_string(url: &str, ver: &str) -> Result<String, String> {
    let bytes = download_bytes(url, ver)?;
    String::from_utf8(bytes).map_err(|e| format!("Downloaded text is not UTF-8: {e}"))
}

fn download_bytes(url: &str, ver: &str) -> Result<Vec<u8>, String> {
    let resp = ureq::get(url)
        .set("User-Agent", &format!("pytool/{ver}"))
        .call()
        .map_err(|e| format!("Failed to download {url}: {e}"))?;
    let mut reader = resp.into_reader();
    let mut buf = Vec::new();
    reader
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed reading download stream from {url}: {e}"))?;
    Ok(buf)
}
