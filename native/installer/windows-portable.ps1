# Build a portable x64 release locally. Keep the package outside a running installation.
$ErrorActionPreference = 'Stop'
Push-Location (Resolve-Path (Join-Path $PSScriptRoot '../..'))
try {
    $versionMatch = Select-String -Path Cargo.toml -Pattern '^version = "(\d+\.\d+\.\d+)"' | Select-Object -First 1
    $version = $versionMatch.Matches[0].Groups[1].Value
    $targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    if (!(rustc -vV | Select-String '^host: x86_64-pc-windows-')) { throw 'Use an x64 Windows host toolchain.' }
    cargo build --locked --release -p opendive-native
    if ($LASTEXITCODE -ne 0) { throw 'Build failed.' }
    $out = Join-Path $targetRoot 'release/installer'
    New-Item -ItemType Directory -Path $out -Force | Out-Null
    $archive = Join-Path $out "OpenDive-$version-windows-x64.zip"
    $executable = Join-Path $targetRoot 'release/opendive.exe'
    Compress-Archive -Path @($executable, 'chrome-extension', 'LICENSE', 'README.md') -DestinationPath $archive -Force
    Get-FileHash -LiteralPath $archive -Algorithm SHA256
} finally {
    Pop-Location
}
