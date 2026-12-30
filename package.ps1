param(
 [switch]$Zip, [switch]$Launch, [switch]$Stage,
 [string]$SigningThumbprint=$env:ORBIT_SIGN_CERT_SHA1
)
$ErrorActionPreference='Stop'
Set-Location $PSScriptRoot
$outputDir=if($Stage){Join-Path $PSScriptRoot 'src-tauri\target\package'}else{$PSScriptRoot}
[void][IO.Directory]::CreateDirectory($outputDir)
$dest=Join-Path $outputDir 'Orbit.exe'
if($SigningThumbprint -or $env:ORBIT_REQUIRE_SIGNED_UPDATES -eq '1'){
 if($SigningThumbprint -notmatch '^[0-9A-Fa-f]{40}$'){throw 'Set ORBIT_SIGN_CERT_SHA1 to the thumbprint of a trusted code-signing certificate.'}
 $cert=Get-ChildItem -Path Cert:\CurrentUser\My -CodeSigningCert | Where-Object {$_.Thumbprint -eq $SigningThumbprint -and $_.HasPrivateKey} | Select-Object -First 1
 if(!$cert -or !$cert.Verify()){throw 'Trusted code-signing certificate with private key unavailable.'}
 $signTool=Get-ChildItem -Path (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin\*\x64\signtool.exe') |
  Sort-Object -Property FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
 if(!$signTool){throw 'Install SignTool from the Windows SDK before packaging.'}
}
$source=Join-Path $PSScriptRoot 'src-tauri\target\release\orbit.exe'
if(!(Test-Path $source)){throw 'Build release first'}

$pkgVer=(Get-Content (Join-Path $PSScriptRoot 'package.json') -Raw -Encoding UTF8 | ConvertFrom-Json).version
$tauriVer=(Get-Content (Join-Path $PSScriptRoot 'src-tauri\tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json).version
$cargoRaw=Get-Content (Join-Path $PSScriptRoot 'src-tauri\Cargo.toml') -Raw -Encoding UTF8
$cargoVer=[regex]::Match($cargoRaw,'(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
$exeVer=(Get-Item $source).VersionInfo.ProductVersion
if(!$pkgVer -or $pkgVer -ne $tauriVer -or $pkgVer -ne $cargoVer -or $exeVer -notmatch ("^" + [regex]::Escape($pkgVer) + "(?:\.0)?$")){
 throw "Version mismatch: package.json=$pkgVer tauri.conf.json=$tauriVer Cargo.toml=$cargoVer orbit.exe=$exeVer"
}

node (Join-Path $PSScriptRoot 'src-tauri\check-paths.cjs') $source
if($LASTEXITCODE -ne 0){throw 'Path check failed. Rebuild with npx tauri build --no-bundle.'}

$old=Get-Process -Name Orbit -ErrorAction SilentlyContinue | Where-Object {$_.Path -eq $dest}
if($old -and $Stage){throw 'A staged build is in use.'}
if($old){
 foreach($p in $old){
  if($p.MainWindowHandle -eq 0){
   throw "Orbit (PID $($p.Id)) is running hidden in the system tray. Quit it from the tray icon before updating."
  }
  [void]$p.CloseMainWindow()
  if(!$p.WaitForExit(8000)){throw 'Orbit still open. Close it before updating.'}
 }
}

$candidate=Join-Path $outputDir ("Orbit-" + [guid]::NewGuid().ToString('N') + ".exe")
try {
 Copy-Item -LiteralPath $source -Destination $candidate
 if($SigningThumbprint){
  & $signTool sign /sha1 $SigningThumbprint /fd SHA256 /tr https://timestamp.digicert.com /td SHA256 /d "Orbit Switch" $candidate
  if($LASTEXITCODE -ne 0){throw 'Signing or timestamping failed.'}
  & $signTool verify /pa /tw $candidate
  if($LASTEXITCODE -ne 0){throw 'Authenticode validation failed.'}
  $signature=Get-AuthenticodeSignature -LiteralPath $candidate
  if($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $SigningThumbprint -or !$signature.TimeStamperCertificate){
   throw 'Publisher or timestamp mismatch.'
  }
 } else {
  $signature=Get-AuthenticodeSignature -LiteralPath $candidate
  if($signature.Status -eq 'NotSigned'){
   Write-Warning 'Unsigned Windows build. Microsoft Defender SmartScreen may warn on download or launch.'
  } elseif($signature.Status -ne 'Valid'){
   throw 'Invalid signature on the source executable.'
  }
 }
 if(Test-Path -LiteralPath $dest){[IO.File]::Replace($candidate,$dest,[System.Management.Automation.Language.NullString]::Value)}else{[IO.File]::Move($candidate,$dest)}
} finally {
 if(Test-Path -LiteralPath $candidate){Remove-Item -LiteralPath $candidate -Force}
}
$hash=(Get-FileHash -Path $dest -Algorithm SHA256).Hash
Write-Host "Packaged Orbit.exe v$pkgVer SHA-256: $hash"

if($Zip){
 $zipRoot=Join-Path ([IO.Path]::GetTempPath()) ("orbit-zip-" + [guid]::NewGuid().ToString('N'))
 try {
  New-Item -ItemType Directory -Path (Join-Path $zipRoot 'public') -Force | Out-Null
  New-Item -ItemType Directory -Path (Join-Path $zipRoot 'docs\images') -Force | Out-Null
  Copy-Item $dest (Join-Path $zipRoot 'Orbit.exe') -Force
  Copy-Item (Join-Path $PSScriptRoot 'README.md') (Join-Path $zipRoot 'README.md') -Force
  Copy-Item (Join-Path $PSScriptRoot 'LICENSE') (Join-Path $zipRoot 'LICENSE') -Force
  Copy-Item (Join-Path $PSScriptRoot 'public\brands') (Join-Path $zipRoot 'public\brands') -Recurse -Force
  Copy-Item (Join-Path $PSScriptRoot 'docs\images\logo.png') (Join-Path $zipRoot 'docs\images\logo.png') -Force
  $zipPath=Join-Path $outputDir 'Orbit-Windows-x64.zip'
  if(Test-Path $zipPath){Remove-Item $zipPath -Force}
  Compress-Archive -Path (Join-Path $zipRoot '*') -DestinationPath $zipPath -Force
  Write-Host "Created $zipPath"
 } finally {
  if(Test-Path $zipRoot){Remove-Item $zipRoot -Recurse -Force}
 }
}

if($Launch){
 Start-Process -FilePath $dest -PassThru | Select-Object Id,Path
} else {
 Get-Item $dest | Select-Object Name,Length,LastWriteTime
}
