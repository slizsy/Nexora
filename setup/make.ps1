# Builds dist\NexoraSetup.exe, with Nexora.exe and the uninstaller inside.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$env:CARGO_TARGET_DIR = "$root\target\ship"
# no Visual C++ package needed on other PCs, and no home folder of whoever built it inside
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$env:CARGO_ENCODED_RUSTFLAGS = @('-C', 'target-feature=+crt-static', "--remap-path-prefix=$cargo=cargo", "--remap-path-prefix=$root=nexora") -join [char]0x1f
$out = "$env:CARGO_TARGET_DIR\release"
function Build { cargo build --release @args; if ($LASTEXITCODE) { throw "build failed" } }
Build --manifest-path "$root\Cargo.toml" -j 6
$env:NEXORA_EXE = "$out\Nexora.exe"
Build --manifest-path "$PSScriptRoot\Cargo.toml" --bin Uninstall -j 6
$env:UNINSTALL_EXE = "$out\Uninstall.exe"
Build --manifest-path "$PSScriptRoot\Cargo.toml" --bin NexoraSetup -j 6
New-Item -ItemType Directory -Force "$root\dist" | Out-Null
Copy-Item "$out\NexoraSetup.exe" "$root\dist\NexoraSetup.exe" -Force
Get-Item "$root\dist\NexoraSetup.exe" | Select-Object FullName, Length
