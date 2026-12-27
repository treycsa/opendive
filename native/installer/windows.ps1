# Builds the Windows installer from the program that `cargo build --release` made.
#
#   powershell -File native/installer/windows.ps1 [-Program path\to\the.exe]
#
# It needs WiX 3: GitHub's Windows machines have it, and say where in WIX. The installer is written
# to target\release\installer, named as the website expects: its newest file is the one handed out.

param([string]$Program, [string]$McpProgram)

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
if (-not $Program) { $Program = Join-Path $root 'target\release\opendive.exe' }
$Program = (Resolve-Path $Program).Path
if (-not $McpProgram) {
    Push-Location $root
    try {
        cargo build --locked --release -p opendive-mcp
        if ($LASTEXITCODE -ne 0) { throw 'MCP server build failed.' }
    } finally {
        Pop-Location
    }
    $McpProgram = Join-Path $root 'target\release\opendive-mcp.exe'
}
$McpProgram = (Resolve-Path $McpProgram).Path

# The version is the workspace's, the one line that starts so in Cargo.toml.
$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.+)"$').Matches[0].Groups[1].Value

$wix = if ($env:WIX) { Join-Path $env:WIX 'bin' } else { Split-Path (Get-Command candle.exe).Source }
$out = Join-Path $root 'target\release\installer'
New-Item -ItemType Directory -Force $out | Out-Null
$object = Join-Path $out 'opendive.wixobj'
$msi = Join-Path $out "opendive_${version}_x64_en-US.msi"

& (Join-Path $wix 'candle.exe') -nologo -arch x64 "-dVersion=$version" "-dProgram=$Program" `
    "-dMcpProgram=$McpProgram" `
    "-dIcon=$(Join-Path $root 'native\icons\opendive.ico')" -out $object (Join-Path $PSScriptRoot 'opendive.wxs')
if ($LASTEXITCODE) { exit $LASTEXITCODE }
# 1076: the installer may be run over a newer version, which the check warns of.
& (Join-Path $wix 'light.exe') -nologo -ext WixUIExtension -cultures:en-us -spdb -sw1076 -out $msi $object
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Remove-Item $object
Write-Output $msi
