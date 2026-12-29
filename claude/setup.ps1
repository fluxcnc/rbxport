# Sets up the tools Claude uses, inside this folder. Run it in claude-tools, beside rbxport.exe.
#   powershell -ExecutionPolicy Bypass -File setup.ps1             the MCP server
#   powershell -ExecutionPolicy Bypass -File setup.ps1 -Downbeat   also the downbeat detector (a large PyTorch download)
param([switch]$Downbeat)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

function New-Environment($folder) {
    if (Test-Path "$folder\Scripts\python.exe") { return }
    if (Get-Command uv -ErrorAction SilentlyContinue) { uv venv --quiet --seed --python 3.13 $folder }
    elseif (Get-Command python -ErrorAction SilentlyContinue) {
        python -c "import sys; sys.exit(sys.version_info < (3, 11))"
        if ($LASTEXITCODE) { throw 'Python 3.11 or newer is needed. Get it from https://www.python.org/downloads/' }
        python -m venv $folder
    }
    else { throw 'Python was not found. Install Python 3.13 from https://www.python.org/downloads/ and run this again.' }
    if ($LASTEXITCODE) { throw "Could not create $folder" }
}

New-Environment .venv
& .venv\Scripts\python.exe -m pip install --quiet --disable-pip-version-check -r requirements.txt
if ($LASTEXITCODE) { throw 'The MCP server packages could not be installed' }

if ($Downbeat) {
    New-Environment .downbeat
    # An NVIDIA GPU checks a track in under a second; the processor needs 5 to 20.
    $wheels = if (Get-Command nvidia-smi -ErrorAction SilentlyContinue) { 'cu132' } else { 'cpu' }
    & .downbeat\Scripts\python.exe -m pip install --quiet --disable-pip-version-check torch torchaudio --index-url "https://download.pytorch.org/whl/$wheels"
    if ($LASTEXITCODE) { throw 'PyTorch could not be installed' }
    & .downbeat\Scripts\python.exe -m pip install --quiet --disable-pip-version-check -r downbeat-requirements.txt
    if ($LASTEXITCODE) { throw 'The detector could not be installed' }
    $env:TORCH_HOME = "$PSScriptRoot\.downbeat\models"
    & .downbeat\Scripts\python.exe -c "from beat_this.inference import Audio2Frames; Audio2Frames('final0', 'cpu')"
    if ($LASTEXITCODE) { throw 'The detector model could not be downloaded' }
}

if (!(Get-Command claude.exe -ErrorAction SilentlyContinue) -and !(Test-Path "$env:USERPROFILE\.local\bin\claude.exe")) {
    Write-Warning 'Claude Code was not found. Install it from https://claude.com/claude-code and run claude once to sign in.'
}
Write-Output 'Claude tools are ready.'
