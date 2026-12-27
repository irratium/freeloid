$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $Root

$Target = 'x86_64-pc-windows-gnu'
$TargetDir = Join-Path $Root 'target'
$OutputDir = Join-Path $Root 'build'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found. Install Rust with rustup first.'
}

if (-not (Get-Command x86_64-w64-mingw32-gcc -ErrorAction SilentlyContinue)) {
    throw 'MinGW-w64 GCC was not found. Install the x86_64 MinGW-w64 toolchain.'
}
if (-not (Get-Command x86_64-w64-mingw32-windres -ErrorAction SilentlyContinue)) {
    throw 'MinGW-w64 windres was not found. Install the x86_64 MinGW-w64 toolchain.'
}

$InstalledTargets = rustup target list --installed
if ($InstalledTargets -notcontains $Target) {
    & rustup target add $Target
    if ($LASTEXITCODE -ne 0) { throw 'Could not install the Windows GNU Rust target.' }
}

$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = 'x86_64-w64-mingw32-gcc'
$env:CC_x86_64_pc_windows_gnu = 'x86_64-w64-mingw32-gcc'
$env:AR_x86_64_pc_windows_gnu = 'x86_64-w64-mingw32-ar'
$env:RANLIB_x86_64_pc_windows_gnu = 'x86_64-w64-mingw32-ranlib'
& cargo build --workspace --release --locked --target $Target
if ($LASTEXITCODE -ne 0) { throw 'Windows GNU build failed.' }

$Version = (Get-Content (Join-Path $Root 'VERSION') -Raw).Trim()
if ($Version -notmatch '^[1-9][0-9]*$') {
    throw 'VERSION must be a positive integer.'
}
$OutputName = "Freeloid-$Version-windows-x64-portable.exe"
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
Copy-Item (Join-Path $TargetDir "$Target\release\freeloid.exe") (Join-Path $OutputDir $OutputName) -Force

Write-Host "Built $OutputDir\$OutputName"
