param([switch]$Zip,[switch]$Launch)
$ErrorActionPreference='Stop'
Set-Location $PSScriptRoot
$dest=Join-Path $PSScriptRoot 'Orbit.exe'
$source=Join-Path $PSScriptRoot 'src-tauri\target\release\orbit.exe'
if(!(Test-Path $source)){throw 'Build release first'}
node (Join-Path $PSScriptRoot 'src-tauri\check-paths.cjs') $source
if($LASTEXITCODE -ne 0){throw 'Path check failed. Rebuild with npx tauri build --no-bundle.'}
$old=Get-Process -Name Orbit -ErrorAction SilentlyContinue | Where-Object {$_.Path -eq $dest}
if($old){
 foreach($p in $old){
  [void]$p.CloseMainWindow()
  if(!$p.WaitForExit(8000)){throw 'Orbit still open. Close it before updating.'}
 }
}
Copy-Item $source $dest -Force
if($Zip){
 Compress-Archive -Path Orbit.exe,README.md,LICENSE,public/brands -DestinationPath Orbit-Windows-x64.zip -Force
}
if($Launch){
 Start-Process -FilePath $dest -PassThru | Select-Object Id,Path
} else {
 Get-Item $dest | Select-Object Name,Length,LastWriteTime
}
