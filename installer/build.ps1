param(
    [switch]$SkipCargoBuild,
    [string]$Toolchain = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$CargoTomlPath = Join-Path $RepoRoot "Cargo.toml"
$IssPath = Join-Path $PSScriptRoot "jm-tokendesk.iss"

# Extraer versión desde Cargo.toml
$cargoContent = Get-Content $CargoTomlPath -Raw
if ($cargoContent -match '(?m)^version\s*=\s*"([^"]+)"') {
    $AppVersion = $Matches[1]
} else {
    throw "No se pudo leer la versión desde $CargoTomlPath"
}

Write-Host "==> Preparando instalador para jm-tokendesk v$AppVersion" -ForegroundColor Cyan

# 1. Compilar binario release
if (-not $SkipCargoBuild) {
    $cargoArgs = @()
    if ($Toolchain) {
        $cargoArgs += "+$Toolchain"
    } elseif (-not (Get-Command "link.exe" -ErrorAction SilentlyContinue)) {
        $toolchains = & rustup toolchain list 2>$null
        if (($toolchains -match "stable-x86_64-pc-windows-gnu") -and (Get-Command "gcc.exe" -ErrorAction SilentlyContinue)) {
            $cargoArgs += "+stable-x86_64-pc-windows-gnu"
        }
    }
    $cargoArgs += @("build", "--release")

    Write-Host "==> Compilando binario release (cargo $($cargoArgs -join ' '))..." -ForegroundColor Cyan
    Push-Location $RepoRoot
    try {
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release falló con código $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$ExePath = Join-Path $RepoRoot "target\release\jm-tokendesk.exe"
if (-not (Test-Path $ExePath)) {
    throw "No se encontró el binario compilado en $ExePath"
}

# 2. Localizar Inno Setup Compiler (ISCC.exe)
$IsccCandidates = @(
    (Get-Command "iscc" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -ErrorAction SilentlyContinue),
    (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"),
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) }

$IsccPath = $IsccCandidates | Select-Object -First 1
if (-not $IsccPath) {
    throw "No se encontró Inno Setup 6 (ISCC.exe). Instálalo con: winget install JRSoftware.InnoSetup"
}

# 3. Compilar instalador
Write-Host "==> Compilando instalador con Inno Setup ($IsccPath)..." -ForegroundColor Cyan
& $IsccPath "/DMyAppVersion=$AppVersion" $IssPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe falló con código $LASTEXITCODE"
}

$InstallerPath = Join-Path $RepoRoot "dist\jm-tokendesk-$AppVersion-setup.exe"
if (-not (Test-Path $InstallerPath)) {
    throw "No se encontró el instalador generado en $InstallerPath"
}

$sizeMb = [Math]::Round((Get-Item $InstallerPath).Length / 1MB, 2)
Write-Host "==> Instalador generado correctamente:" -ForegroundColor Green
Write-Host "    $InstallerPath ($sizeMb MB)" -ForegroundColor Green
