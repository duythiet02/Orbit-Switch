param(
 [Parameter(Mandatory=$true)][string]$Base,
 [Parameter(Mandatory=$true)][string]$Binary,
 [Parameter(Mandatory=$true)][string]$Codex,
 [string]$Button='Resume now',
 [string]$Case='normal',
 [Parameter(Mandatory=$true)][ValidateRange(1,65535)][int]$Port
)
$ErrorActionPreference='Stop'
$Case=$Case.Trim().TrimStart('-').ToLowerInvariant()
if($Case -notin @('normal','monitor','depleted','refused','queued','duplicate','auto-chain')){throw "Invalid case: $Case"}
if($Port -le 0 -or $Port -gt 65535){throw "Invalid ORBIT_TEST_PORT: $Port"}
if(!(Test-Path -LiteralPath (Join-Path $Base 'fixture')) -or (Split-Path $Base -Leaf) -notlike 'orbit-resume-*'){throw 'Missing isolated root'}
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,System.Security
$store=Join-Path $Base 'OrbitDirect'
$bin=Join-Path $Base 'Programs\OpenAI\Codex\bin'
foreach($dir in $store,$bin,(Join-Path $Base 'Roaming'),(Join-Path $Base 'agy\bin')){
 [void][IO.Directory]::CreateDirectory($dir)
}
# Keep background card polling local. Auto Resume checks limits with the real app-server over loopback.
Add-Type -OutputType ConsoleApplication -OutputAssembly (Join-Path $bin 'codex.exe') -TypeDefinition @'
using System;
class QuotaStub {
 public static void Main(string[] args){
  if(args.Length==0||args[0]!="app-server")return;
  Console.ReadLine();
  Console.WriteLine(@"{""id"":1,""result"":{}}");
  Console.ReadLine();
  Console.ReadLine();
  Console.WriteLine(@"{""id"":2,""result"":{""type"":""chatgptAuthTokens""}}");
  Console.ReadLine();
  Console.WriteLine(@"{""id"":3,""result"":{""rateLimits"":{""primary"":{""usedPercent"":14}}}}");
 }
}
'@
Copy-Item -LiteralPath (Join-Path $bin 'codex.exe') -Destination (Join-Path $Base 'agy\bin\agy.exe')
$book=@{apps=@{codex=@(@{id='b@example.invalid';label='b@example.invalid';files=@{'auth.json'=[IO.File]::ReadAllText((Join-Path $Base 'backup.json'))}})}}
if($Case -eq 'auto-chain'){
 $book.apps.codex+=@{id='c@example.invalid';label='c@example.invalid';files=@{'auth.json'=[IO.File]::ReadAllText((Join-Path $Base 'backupC.json'))}}
}
$book=$book | ConvertTo-Json -Depth 10 -Compress
$sealed=[Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($book),$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)
[IO.File]::WriteAllBytes((Join-Path $store 'sessions.dat'),$sealed)
$info=New-Object Diagnostics.ProcessStartInfo
$info.FileName=$Binary
$info.Arguments='--ignored isolated_resume_window --nocapture'
$info.UseShellExecute=$false
$info.CreateNoWindow=$true
$info.WorkingDirectory=$Base
foreach($key in 'USERPROFILE','HOME','LOCALAPPDATA','TEMP','TMP'){$info.EnvironmentVariables[$key]=$Base}
$info.EnvironmentVariables['APPDATA']=Join-Path $Base 'Roaming'
$info.EnvironmentVariables['CODEX_HOME']=Join-Path $Base '.codex'
$info.EnvironmentVariables['ORBIT_TEST_BINARY']=$Codex
$info.EnvironmentVariables['ORBIT_TEST_PORT']=[string]$Port
$info.EnvironmentVariables['ORBIT_RESUME_TEST']='1'
$info.EnvironmentVariables['ORBIT_NO_WINCRED']='1'
$info.EnvironmentVariables['WEBVIEW2_USER_DATA_FOLDER']=Join-Path $Base 'WebView'
$info.EnvironmentVariables['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS']='--force-renderer-accessibility'
$process=$null
function FindControl($pattern,$seconds=18){
 $timer=[Diagnostics.Stopwatch]::StartNew()
 $items=$null
 while($timer.Elapsed.TotalSeconds -lt $seconds){
  if(Test-Path (Join-Path $Base 'abort')){throw 'Test driver aborted'}
  if($process.HasExited){throw 'Orbit stopped'}
  $process.Refresh()
  $hwnd=$process.MainWindowHandle
  if($hwnd -ne [IntPtr]::Zero){
   try {
    $w=[Windows.Automation.AutomationElement]::FromHandle($hwnd)
    $items=$w.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
    foreach($item in $items){
     if($item.Current.IsEnabled -and $item.Current.Name -match $pattern){return $item}
    }
   } catch [Windows.Automation.ElementNotAvailableException], [System.ArgumentException], [System.InvalidOperationException] {
    if($process.HasExited){throw 'Orbit stopped during window initialization'}
   }
  }
  Start-Sleep -Milliseconds 250
 }
 if($items){
  $items|ForEach-Object {try{$_.Current.Name}catch{}}|Where-Object {$_ -match 'resume|codex|login|queue|switch|task|available|chat|limit|cannot|account|checking|lỗi|history|monitoring' }|ForEach-Object {Write-Host $_}
 }
 throw "Missing $pattern"
}
function ToggleAutoPool {
  $toggle=FindControl '^Auto-switch accounts & continue agent$'
  $p=$null
  if($toggle.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern,[ref]$p)){
   $p.Toggle()
  }else{
   $toggle.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
  }
}
function ClickControl($pattern){
 $e=FindControl $pattern
 $e.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 Write-Host "Clicked $pattern"
}
try{
 $process=[Diagnostics.Process]::Start($info)
 [void](FindControl '^Google accounts$')
 ClickControl '^Codex$'
 try {
  [void](FindControl '^Auto Resume$' 7)
 } catch {
  if($_.Exception.Message -notlike 'Missing *'){throw}
  ClickControl '^Codex$'
 }
 if($Case -eq 'auto-chain'){
  ToggleAutoPool
  [void](FindControl 'Waiting for another Codex task' 30)
  [IO.File]::WriteAllText((Join-Path $Base 'waiting'),'busy')
  [void](FindControl '^Switch now$' 45)
  Write-Output 'Countdown active, no manual switch'
  (FindControl '^Watching continuously .*Successful continuations 1.*c@example\.invalid' 95).Current.Name
  Start-Sleep -Seconds 7
  ToggleAutoPool
  return
 }
 ClickControl '^Auto Resume$'
 ClickControl ('^'+$Button+'$')
 if($Button -eq 'Enable monitoring'){
  [void](FindControl '^Stop monitoring$')
  [IO.File]::WriteAllText((Join-Path $Base 'armed'),'1')
 }
 $expected=switch($Case){
  'depleted' {'backup has no confirmed quota'}
  'queued' {'Another task or queued message'}
  'duplicate' {'already been handled'}
  'refused' {'Codex did not exit'}
  default {'next turn (started|finished)'}
 }
 (FindControl $expected 75).Current.Name
}finally{
 if($process -and !$process.HasExited){
  [void]$process.CloseMainWindow()
  if(!$process.WaitForExit(10000)){
   $process.Kill()
   [void]$process.WaitForExit(5000)
   throw 'Test Orbit still running'
  }
 }
}
