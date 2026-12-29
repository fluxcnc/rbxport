# Builds rbxport with the Claude panel into claude-build\. An installed rbxport is not changed.
# Needs Rust, Node 24, and either the MSVC build tools with Strawberry Perl or GNU Rust with MinGW GCC.
param([switch]$SkipSetup)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$out = Join-Path $root 'claude-build'
Set-Location -LiteralPath $root

if ((rustc -vV | Select-String '^host:') -match 'gnu') {
    # MinGW has no Perl to build OpenSSL with, so use MSYS2's static build of it.
    $ssl = Join-Path $root 'target\openssl'
    if (!(Test-Path "$ssl\mingw64\lib\libcrypto.a")) {
        New-Item -ItemType Directory -Force $ssl | Out-Null
        curl.exe -fsSL https://repo.msys2.org/mingw/mingw64/mingw-w64-x86_64-openssl-3.6.5-1-any.pkg.tar.zst -o "$ssl\pkg.zst"
        if ((Get-FileHash "$ssl\pkg.zst").Hash -ne '389D1AF21E99223D9E2CD32D4C073131B276DA85BE7636BD8D23571F6938864F') { throw 'Unexpected OpenSSL download' }
        & "$env:SystemRoot\System32\tar.exe" -xf "$ssl\pkg.zst" -C $ssl
        if ($LASTEXITCODE) { throw 'OpenSSL extraction failed' }
    }
    $env:OPENSSL_DIR = "$ssl\mingw64"
    $env:OPENSSL_NO_VENDOR = '1'
    $env:OPENSSL_STATIC = '1'
}

npx -y pnpm@10.17.1 install --frozen-lockfile; if ($LASTEXITCODE) { throw 'pnpm install failed' }
npx -y pnpm@10.17.1 build; if ($LASTEXITCODE) { throw 'Interface build failed' }
# Build the Visual C++ runtime in, so computers without it can start both programs.
if ((rustc -vV | Select-String '^host:') -match 'msvc' -and "$env:RUSTFLAGS" -notmatch 'crt-static') {
    $env:RUSTFLAGS = "$env:RUSTFLAGS -C target-feature=+crt-static".Trim()
}
cargo build --release --locked -p rbx-bridge; if ($LASTEXITCODE) { throw 'Bridge build failed' }
cargo build --release --locked -p rbxport --features tauri/custom-protocol; if ($LASTEXITCODE) { throw 'App build failed' }

$tools = Join-Path $out 'claude-tools'
New-Item -ItemType Directory -Force $tools | Out-Null
Copy-Item target\release\rbxport.exe, LICENSE $out -Force
if (Test-Path target\release\WebView2Loader.dll) { Copy-Item target\release\WebView2Loader.dll $out -Force }
Copy-Item target\release\rbx_bridge.exe, claude\server.py, claude\requirements.txt, claude\downbeat.py, claude\downbeat-requirements.txt, claude\setup.ps1, claude\README.md $tools -Force
if (!$SkipSetup) { & "$tools\setup.ps1" }
Write-Output "Built $out\rbxport.exe"
