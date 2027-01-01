param(
    [switch]$Build
)

$ErrorActionPreference = 'Stop'
$RepoRoot = Split-Path -Parent $PSScriptRoot
$CargoToml = Join-Path $RepoRoot 'Cargo.toml'

$versionLine = Select-String -Path $CargoToml -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $versionLine) {
    throw "Could not read version from $CargoToml"
}
$Version = $versionLine.Matches[0].Groups[1].Value

if ($Build) {
    Push-Location $RepoRoot
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$ReleaseExe = Join-Path $RepoRoot 'target\release\OpenSound.exe'
if (-not (Test-Path $ReleaseExe)) {
    throw "Missing release binary: $ReleaseExe (run with -Build or cargo build --release first)"
}

$IsccCandidates = @(
    (Get-Command iscc -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -ErrorAction SilentlyContinue),
    (Join-Path $env:USERPROFILE 'scoop\apps\inno-setup\current\ISCC.exe'),
    'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
    'C:\Program Files\Inno Setup 6\ISCC.exe'
) | Where-Object { $_ -and (Test-Path $_) }

$Iscc = $IsccCandidates | Select-Object -First 1
if (-not $Iscc) {
    throw 'Inno Setup compiler (ISCC.exe) not found. Install via: scoop install extras/inno-setup'
}

$IssPath = Join-Path $PSScriptRoot 'OpenSound.iss'
& $Iscc "/DAppVersion=$Version" $IssPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC failed with exit code $LASTEXITCODE"
}

$SetupExe = Join-Path $RepoRoot "target\installer\OpenSound-v$Version-Setup.exe"
if (-not (Test-Path $SetupExe)) {
    throw "Expected installer was not produced: $SetupExe"
}

$info = Get-Item $SetupExe
Write-Host "Built installer: $($info.FullName) ($($info.Length) bytes)"
