<#
.SYNOPSIS
    One-command install & post-format restore script for runbox on Windows.
.DESCRIPTION
    Downloads the latest release binary from GitHub, verifies SHA256SUMS.txt,
    installs to %LOCALAPPDATA%\runbox\bin\runbox.exe, keeps an offline backup at
    <ToolsRoot>\bin\runbox.exe, ensures uv is installed, and runs runbox init,
    runbox sync, and runbox doctor.
#>

[CmdletBinding()]
param(
    [string]$Root = $(if ($env:RUNBOX_HOME) { $env:RUNBOX_HOME } elseif ($env:PYTOOL_HOME) { $env:PYTOOL_HOME } else { "D:\PythonTools" }),
    [string]$Repo = $(if ($env:RUNBOX_REPO) { $env:RUNBOX_REPO } else { "nav-shubham/runbox" }),
    [switch]$Offline,
    [switch]$SkipSync
)

$ErrorActionPreference = 'Stop'

$AssetName = "runbox-x86_64-pc-windows-msvc.exe"
$LocalDataDir = Join-Path $env:LOCALAPPDATA "runbox"
$InstallDir = Join-Path $LocalDataDir "bin"
$InstallBin = Join-Path $InstallDir "runbox.exe"
$OfflineDir = Join-Path $Root "bin"
$OfflineBin = Join-Path $OfflineDir "runbox.exe"
$StateFile = Join-Path $LocalDataDir "state.local.toml"

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

Write-Host "========================================" -ForegroundColor Cyan
Write-Host "  runbox Windows Installer              " -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan
Write-Host "Tools root:     $Root"
Write-Host "Install target: $InstallBin"
Write-Host "Offline backup: $OfflineBin"
Write-Host ""

function Install-FromOffline {
    if (-not (Test-Path $OfflineBin)) {
        throw "No offline backup binary found at $OfflineBin."
    }
    $Tmp = "$InstallBin.tmp"
    Copy-Item -Force $OfflineBin $Tmp
    if (Test-Path $InstallBin) {
        $Old = "$InstallBin.old"
        Remove-Item -Force -ErrorAction SilentlyContinue $Old
        Move-Item -Force $InstallBin $Old
    }
    Move-Item -Force $Tmp $InstallBin
    Write-Host "Restored runbox from offline backup: $OfflineBin" -ForegroundColor Green
}

function Install-FromGitHub {
    $TmpDir = Join-Path $env:TEMP ("runbox-install-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null
    try {
        $Headers = @{ "User-Agent" = "runbox-installer"; "Accept" = "application/vnd.github+json" }
        $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers $Headers
        $Tag = $Release.tag_name
        $BinUrl = "https://github.com/$Repo/releases/download/$Tag/$AssetName"
        $SumsUrl = "https://github.com/$Repo/releases/download/$Tag/SHA256SUMS.txt"

        $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"
        $BinPath = Join-Path $TmpDir $AssetName

        Write-Host "Downloading $Tag ($AssetName)..."
        Invoke-WebRequest -Uri $SumsUrl -OutFile $SumsPath -UseBasicParsing
        Invoke-WebRequest -Uri $BinUrl -OutFile $BinPath -UseBasicParsing

        $Expected = $null
        foreach ($Line in Get-Content $SumsPath) {
            $Parts = $Line.Trim() -split '\s+'
            if ($Parts.Length -ge 2) {
                $Name = $Parts[1].TrimStart('*')
                if ($Name -eq $AssetName) {
                    $Expected = $Parts[0].ToLowerInvariant()
                    break
                }
            }
        }
        if (-not $Expected) {
            throw "Checksum for '$AssetName' not found in SHA256SUMS.txt."
        }

        $Actual = (Get-FileHash -Algorithm SHA256 -Path $BinPath).Hash.ToLowerInvariant()
        if ($Actual -ne $Expected) {
            throw "SHA256 mismatch! Expected $Expected, got $Actual."
        }
        Write-Host "SHA256 verified OK." -ForegroundColor Green

        $Old = "$InstallBin.old"
        if (Test-Path $InstallBin) {
            Remove-Item -Force -ErrorAction SilentlyContinue $Old
            Move-Item -Force $InstallBin $Old
        }
        Move-Item -Force $BinPath $InstallBin

        if (Test-Path $Root) {
            New-Item -ItemType Directory -Force -Path $OfflineDir | Out-Null
            Copy-Item -Force $InstallBin $OfflineBin
            Write-Host "Saved offline backup to $OfflineBin" -ForegroundColor Green
        }
    } finally {
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $TmpDir
    }
}

if ($Offline) {
    Install-FromOffline
} else {
    try {
        Install-FromGitHub
    } catch {
        if (Test-Path $OfflineBin) {
            Write-Warning "Online download failed ($_); falling back to offline backup..."
            Install-FromOffline
        } else {
            throw
        }
    }
}

# Add %LOCALAPPDATA%\runbox\bin to User PATH (never uses setx to avoid 1024-char truncation)
$UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not $UserPath) { $UserPath = "" }
$Parts = @($UserPath -split ';' | Where-Object { $_ -and $_.Trim() -ne "" })
$HasInstallDir = $Parts | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -eq $InstallDir.TrimEnd('\').ToLowerInvariant() }
if (-not $HasInstallDir) {
    $NewPath = (@($InstallDir) + $Parts) -join ';'
    [Environment]::SetEnvironmentVariable('Path', $NewPath, 'User')
    Write-Host "Added $InstallDir to User PATH." -ForegroundColor Green
}
$env:Path = "$InstallDir;$env:Path"

# Ensure uv is installed
if (-not (Get-Command uv -ErrorAction SilentlyContinue)) {
    if (-not $Offline) {
        Write-Host "Installing uv..." -ForegroundColor Yellow
        irm https://astral.sh/uv/install.ps1 | iex
        $env:Path = "$([Environment]::GetEnvironmentVariable('Path', 'User'));$([Environment]::GetEnvironmentVariable('Path', 'Machine'))"
    } else {
        Write-Warning "uv not found. Install uv to create Python project venvs."
    }
}

# Write machine-local state.local.toml (never overwrites shared config.toml)
$EscRoot = $Root.Replace('\', '\\')
@"
root = "$EscRoot"
"@ | Set-Content -Path $StateFile -Encoding UTF8

if (Test-Path $Root) {
    $env:RUNBOX_HOME = $Root
    & $InstallBin init --no-discover
    if (-not $SkipSync -and (Get-Command uv -ErrorAction SilentlyContinue)) {
        Write-Host ""
        Write-Host "Syncing shims and missing Windows virtual environments..."
        & $InstallBin sync --frozen
    }
    Write-Host ""
    & $InstallBin doctor
} else {
    Write-Host "NOTE: Tools root '$Root' does not exist yet." -ForegroundColor Yellow
    Write-Host "Mount/connect your shared drive and run: runbox init && runbox sync"
}

Write-Host ""
Write-Host "Install complete! Open a new terminal to use 'runbox' and your registered commands." -ForegroundColor Green
