# Builds the Windows installer on this computer, with the same settings as the GitHub workflow
# (.github/workflows/windows.yml): keep the two in step.
#
#   powershell -ExecutionPolicy Bypass -File tools\build-windows.ps1          # the installer
#   powershell -ExecutionPolicy Bypass -File tools\build-windows.ps1 -Cli     # also cutnduck-cli
#   powershell -ExecutionPolicy Bypass -File tools\build-windows.ps1 -Test    # engine tests first
#
# One-time setup: docs/building-windows.md.

param(
    [switch]$Cli,   # also build target\release\cutnduck-cli.exe (to time transcription)
    [switch]$Test   # run the engine's tests first, as the workflow does
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Fail([string]$msg) {
    Write-Host ""
    Write-Host "ERROR: $msg" -ForegroundColor Red
    Write-Host "See docs\building-windows.md for the one-time setup." -ForegroundColor Red
    exit 1
}

function Run([string]$what, [scriptblock]$cmd) {
    Write-Host ""
    Write-Host "== $what" -ForegroundColor Cyan
    & $cmd
    if ($LASTEXITCODE -ne 0) { Fail "$what failed (exit code $LASTEXITCODE)" }
}

# --- Visual Studio (or its Build Tools): the C++ compiler tools, and their own clang-cl ---
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { Fail "Visual Studio Build Tools are not installed." }
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { Fail "Visual Studio has no C++ tools: add 'Desktop development with C++'." }
Write-Host "Visual Studio: $vs"

# the Microsoft build tools on PATH (link, lib, the Windows SDK, CMake, Ninja), as in the workflow
$devShell = Join-Path $vs 'Common7\Tools\Launch-VsDevShell.ps1'
if (-not (Test-Path $devShell)) { Fail "no Launch-VsDevShell.ps1 in $vs" }
& $devShell -Arch amd64 -HostArch amd64 -SkipAutomaticLocation | Out-Null
Set-Location $root

# Visual Studio's own clang-cl fits its C++ library (a separately installed LLVM may be too old)
$clang = Join-Path $vs 'VC\Tools\Llvm\x64\bin\clang-cl.exe'
if (-not (Test-Path $clang)) {
    Fail "Visual Studio has no clang-cl: add the component 'C++ Clang Compiler for Windows'."
}
& $clang --version | Select-Object -First 1

foreach ($tool in 'cmake', 'ninja', 'cargo', 'git') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { Fail "'$tool' is not on PATH." }
}

# libclang, for whisper-rs's bindings: the LLVM install, or else the one in Visual Studio
$libclang = @('C:\Program Files\LLVM\bin', (Join-Path $vs 'VC\Tools\Llvm\x64\bin')) |
    Where-Object { Test-Path (Join-Path $_ 'libclang.dll') } | Select-Object -First 1
if (-not $libclang) { Fail "no libclang.dll: install LLVM (winget install LLVM.LLVM)." }
Write-Host "libclang: $libclang"

# --- the same settings as the workflow ---
$clangFwd = $clang -replace '\\', '/'
$settings = [ordered]@{
    LIBCLANG_PATH      = $libclang
    # whisper.cpp for AVX2 (ordinary laptops), not for this computer's processor
    GGML_NATIVE        = 'OFF'
    GGML_AVX           = 'ON'
    GGML_AVX2          = 'ON'
    GGML_FMA           = 'ON'
    GGML_F16C          = 'ON'
    # ... compiled with clang-cl: Microsoft's compiler made recognition 12 times slower
    CMAKE_GENERATOR    = 'Ninja'
    CMAKE_C_COMPILER   = $clangFwd
    CMAKE_CXX_COMPILER = $clangFwd
    # (these replace CMake's defaults, so those come first: /EHsc for C++ exceptions)
    CMAKE_C_FLAGS      = '/DWIN32 /D_WINDOWS -mavx2 -mfma -mf16c'
    CMAKE_CXX_FLAGS    = '/DWIN32 /D_WINDOWS /EHsc /GR -mavx2 -mfma -mf16c'
}
foreach ($k in $settings.Keys) { Set-Item "env:$k" $settings[$k] }

# whisper-rs-sys does not rebuild whisper.cpp when these change: do it here when they did
$stamp = Join-Path $root 'target\whisper-settings.txt'
$now = ($settings.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join "`n"
$before = if (Test-Path $stamp) { (Get-Content $stamp -Raw).Trim() } else { '' }
if ($before -ne $now.Trim()) {
    if (Test-Path (Join-Path $root 'target')) {
        Run "Clean whisper.cpp (its build settings changed)" {
            cargo clean -p whisper-rs-sys
            if ($LASTEXITCODE -eq 0) { cargo clean -p whisper-rs-sys --release }
        }
    }
    New-Item -ItemType Directory -Force (Join-Path $root 'target') | Out-Null
    Set-Content -Path $stamp -Value $now
}

Write-Host ""
Write-Host "Building $(git rev-parse --short=10 HEAD)" -ForegroundColor Cyan

# --- the build, as in the workflow ---
if (Get-Command python -ErrorAction SilentlyContinue) {
    Run "List the licenses of the libraries" { python tools/licenses.py }
} else {
    Write-Host "python not found: the installer keeps the licence list as committed" -ForegroundColor Yellow
}

if ($Test) { Run "Test the engine" { cargo test -p cutnduck-engine } }

# (Windows PowerShell stops on a program's error output when it is redirected: not here)
$ErrorActionPreference = 'Continue'
cargo tauri --version *> $null
$haveTauri = $LASTEXITCODE -eq 0
$ErrorActionPreference = 'Stop'
if (-not $haveTauri) {
    Fail "the Tauri command-line tool is missing: cargo install tauri-cli --version `"^2`" --locked"
}
Push-Location (Join-Path $root 'crates\app')
try { Run "Build the installer" { cargo tauri build --bundles nsis } } finally { Pop-Location }

if ($Cli) { Run "Build cutnduck-cli" { cargo build --release -p cutnduck-cli } }

Write-Host ""
Write-Host "Done:" -ForegroundColor Green
Get-ChildItem (Join-Path $root 'target\release\bundle\nsis\*.exe') | ForEach-Object { Write-Host "  $($_.FullName)" }
if ($Cli) { Write-Host "  $(Join-Path $root 'target\release\cutnduck-cli.exe')" }
