# Packs claude-build\ into a zip to share. Run build.ps1 first.
# Rust programs contain folder paths from the computer that built them, so share a zip from CI, not your own.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$build = Join-Path $root 'claude-build'
$version = (Get-Content "$root\package.json" -Raw | ConvertFrom-Json).version
$commit = (git -C $root rev-parse HEAD).Trim()
$name = "rbxport-claude-$version-windows-x64"
$folder = Join-Path $root "target\package\$name"
$zip = Join-Path $root "target\package\$name.zip"

if (Test-Path "$root\target\package") { Remove-Item "$root\target\package" -Recurse -Force }
New-Item -ItemType Directory -Force "$folder\claude-tools" | Out-Null
Copy-Item "$build\rbxport.exe", "$build\LICENSE", "$PSScriptRoot\setup.cmd" $folder
if (Test-Path "$build\WebView2Loader.dll") { Copy-Item "$build\WebView2Loader.dll" $folder }
Copy-Item "$root\crates\rbl-deck\vendor\rubberband\COPYING" $folder
foreach ($file in 'rbx_bridge.exe', 'server.py', 'requirements.txt', 'downbeat.py', 'downbeat-requirements.txt', 'setup.ps1', 'README.md') {
    Copy-Item "$build\claude-tools\$file" "$folder\claude-tools"
}
@"
rbxport $version with a Claude panel (unofficial, Windows 10 or 11, 64-bit)

1. Install Claude Code from https://claude.com/claude-code, run "claude" once in a terminal and sign in.
2. Install Python 3.13 from https://www.python.org/downloads/ and tick "Add python.exe to PATH".
3. Double-click setup.cmd. It downloads the Python packages the panel needs.
4. Open rbxport.exe and click the speech bubble at the right edge of the track browser.

The programs are not signed, so Windows may show a warning the first time.
Back up your rekordbox library before you let Claude change it.
More help: claude-tools\README.md

License: GPL-2.0-or-later, see LICENSE and COPYING.
Source for this exact build: https://github.com/fluxcnc/rbxport/tree/$commit
"@ | Set-Content "$folder\START HERE.txt" -Encoding utf8

# A computer without the Visual C++ runtime must be able to start both programs.
foreach ($exe in "$folder\rbxport.exe", "$folder\claude-tools\rbx_bridge.exe") {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($exe))
    $needs = [regex]::Matches($text, '(?i)(vcruntime|msvcp)140\w*\.dll') | ForEach-Object Value | Sort-Object -Unique
    if ($needs) { throw "$exe needs $($needs -join ', ')" }
}

& "$env:SystemRoot\System32\tar.exe" -a -cf $zip -C "$root\target\package" $name
if ($LASTEXITCODE) { throw 'The zip could not be written' }
Write-Output "Packed $zip"
Get-FileHash $zip | Select-Object -ExpandProperty Hash
