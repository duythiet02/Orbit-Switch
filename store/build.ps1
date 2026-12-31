# Build a Store submission only. Partner Center signs the package after certification.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Checked([string]$Command, [string[]]$Arguments) {
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Command failed with exit code $LASTEXITCODE" }
}

Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $sdk = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
    $tool = Get-ChildItem -Path (Join-Path $sdk 'bin\10.*\x64\makeappx.exe') |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    if (!$tool) { throw 'Install the Windows 10 or 11 SDK with x64 packaging tools.' }

    $version = [version](Get-Content src-tauri/tauri.conf.json -Raw | ConvertFrom-Json).version
    if ($version.Build -lt 0 -or $version.Revision -ne -1) { throw 'Expected a three-part app version.' }
    # The Store requires major > 0 and reserves the fourth component.
    $msixVersion = '{0}.{1}.{2}.0' -f ($version.Major + 1), $version.Minor, $version.Build
    $manifest = [xml](Get-Content "$PSScriptRoot/AppxManifest.xml" -Encoding UTF8 -Raw)
    $manifest.Package.Identity.Version = $msixVersion
    $target = 'x86_64-pc-windows-msvc'
    $exe = "src-tauri/target/$target/release/orbit.exe"
    $out = Join-Path (Get-Location) 'src-tauri/target/msstore'
    $stage = Join-Path $out ('build-' + [guid]::NewGuid().ToString('N'))
    $layout = Join-Path $stage 'layout'
    $assets = Join-Path $layout 'Assets'
    $icons = Join-Path $stage 'icons'
    $unpacked = Join-Path $stage 'verified'
    $package = Join-Path $out "OrbitSwitch_${msixVersion}_x64.msix"
    [void][IO.Directory]::CreateDirectory($assets)

    Invoke-Checked 'npx.cmd' @('--no-install','tauri','build','--no-bundle','--features','microsoft-store','--target',$target,'--','--locked')
    Invoke-Checked 'node' @('src-tauri/check-paths.cjs',$exe)
    if ([version](Get-Item $exe).VersionInfo.ProductVersion -ne $version) { throw 'Version mismatch.' }
    Invoke-Checked 'npx.cmd' @('--no-install','tauri','icon','docs/images/logo.png','-o',$icons)
    foreach ($name in 'StoreLogo.png', 'Square44x44Logo.png', 'Square150x150Logo.png') {
        Copy-Item -LiteralPath (Join-Path $icons $name) -Destination $assets
    }
    Copy-Item -LiteralPath $exe -Destination (Join-Path $layout 'Orbit.exe')
    Copy-Item -LiteralPath 'LICENSE' -Destination (Join-Path $layout 'LICENSE.txt')
    $manifest.Save((Join-Path $layout 'AppxManifest.xml'))
    $candidate = Join-Path $stage 'OrbitSwitch.msix'
    Invoke-Checked $tool.FullName @('pack','/d',$layout,'/p',$candidate,'/o')
    Invoke-Checked $tool.FullName @('unpack','/p',$candidate,'/d',$unpacked,'/o')
    foreach ($file in Get-ChildItem -LiteralPath $layout -File -Recurse) {
        $copy = Join-Path $unpacked $file.FullName.Substring($layout.Length + 1)
        if ((Get-FileHash -LiteralPath $file.FullName).Hash -ne (Get-FileHash -LiteralPath $copy).Hash) {
            throw "Round-trip verification failed for $($file.Name)."
        }
    }
    Copy-Item -LiteralPath $candidate -Destination $package -Force
    Write-Host "Verified payload: $unpacked"
    Get-FileHash -LiteralPath $package | Format-List
} finally {
    Pop-Location
}
