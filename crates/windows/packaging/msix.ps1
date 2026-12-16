# Builds the agent's MSIX package from a built qdw-agent.exe, and signs it
# when a certificate is given. CI packs without signing, which checks the
# manifest; the release workflow signs with the CN=Ameleo certificate.
#
#   msix.ps1 -Exe target\static\release\qdw-agent.exe -Version 0.10.0 -Out qdw-agent.msix
#            [-Pfx ameleo-codesign.pfx -Password <password>]

param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Out,
    [string] $Pfx,
    [string] $Password
)

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$top = Resolve-Path (Join-Path $here '..\..\..')

# The newest Windows SDK tools of the machine.
function Find-SdkTool([string] $name) {
    $tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\$name" -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
        Select-Object -First 1
    if (-not $tool) { throw "$name not found: install the Windows SDK" }
    $tool.FullName
}

# An MSIX version has four parts; the workspace's has three.
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "version $Version is not major.minor.patch" }

$stage = Join-Path ([System.IO.Path]::GetTempPath()) "qdw-agent-msix-$PID"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory $stage | Out-Null
try {
    Copy-Item $Exe (Join-Path $stage 'qdw-agent.exe')
    Copy-Item -Recurse (Join-Path $here 'Assets') $stage
    Copy-Item (Join-Path $top 'LICENSE') $stage
    $manifest = (Get-Content -Raw (Join-Path $here 'AppxManifest.xml')).Replace('@VERSION@', "$Version.0")
    Set-Content -NoNewline -Encoding utf8 -Path (Join-Path $stage 'AppxManifest.xml') -Value $manifest

    & (Find-SdkTool 'makeappx.exe') pack /o /d $stage /p $Out
    if ($LASTEXITCODE) { throw "makeappx failed ($LASTEXITCODE)" }

    if ($Pfx) {
        & (Find-SdkTool 'signtool.exe') sign /fd SHA256 /f $Pfx /p $Password `
            /tr http://timestamp.digicert.com /td SHA256 $Out
        if ($LASTEXITCODE) { throw "signtool failed ($LASTEXITCODE)" }
    }
} finally {
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
}
