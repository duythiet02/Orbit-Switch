param([string]$Build='release')
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$base=Join-Path $env:TEMP ('opencode\orbit-accounts-'+[guid]::NewGuid())
[void][IO.Directory]::CreateDirectory((Join-Path $base 'agy\bin'))
[void][IO.Directory]::CreateDirectory((Join-Path $base 'Google\Chrome\User Data\Default'))
$fake=@'
using System;
public class Demo {
 public static void Main(string[] args) {
  string a = String.Join(" ", args);
  if (a == "login --status") { Console.WriteLine("Signed in as demo@example.com (Google OAuth)."); return; }
  if (a == "usage --json") { Console.WriteLine("{\"command\":{\"data\":{\"groups\":[{\"name\":\"Gemini\",\"buckets\":[{\"id\":\"5h\",\"name\":\"Gemini 5h\",\"window\":\"5h\",\"remaining_fraction\":0.82,\"reset_time\":\"2026-12-31T10:00:00Z\"}]}]}}}"); return; }
  if (a == "logout") return;
  Environment.Exit(2);
 }
}
'@
Add-Type -TypeDefinition $fake -OutputAssembly (Join-Path $base 'agy\bin\agy.exe') -OutputType ConsoleApplication
$info=New-Object Diagnostics.ProcessStartInfo
$info.FileName=Join-Path $PSScriptRoot "src-tauri\target\$Build\orbit.exe"
$info.UseShellExecute=$false
$info.EnvironmentVariables['USERPROFILE']=$base
$info.EnvironmentVariables['LOCALAPPDATA']=$base
$info.EnvironmentVariables['ORBIT_NO_WINCRED']='1'
$info.EnvironmentVariables['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS']='--force-renderer-accessibility'
$process=[Diagnostics.Process]::Start($info)
$root=[Windows.Automation.AutomationElement]::RootElement
$cond=[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty,$process.Id)
function Windows {
 $process.Refresh()
 if($process.HasExited){throw 'App closed'}
 $root.FindAll([Windows.Automation.TreeScope]::Children,$cond)
}
function Names {
 @(foreach($w in (Windows)){ if($w.Current.Name){ $w.Current.Name } })
}
function Find($pattern,$seconds=25){
 $timer=[Diagnostics.Stopwatch]::StartNew()
 while($timer.Elapsed.TotalSeconds -lt $seconds){
  foreach($w in (Windows)){
   $controls=$w.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
   foreach($c in $controls){if($c.Current.IsEnabled -and $c.Current.Name -match $pattern){return $c}}
  }
  Start-Sleep -Milliseconds 200
 }
 throw "Missing $pattern"
}
function NoControl($pattern, $seconds=0.8){
 $watch=[Diagnostics.Stopwatch]::StartNew()
 while($watch.Elapsed.TotalSeconds -lt $seconds){
  foreach($w in (Windows)){
   $controls=$w.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
   foreach($c in $controls){if($c.Current.IsEnabled -and $c.Current.Name -match $pattern){throw "Unexpected $pattern in current tab"}}
  }
  Start-Sleep -Milliseconds 100
 }
}
function Click($pattern){
 $el=Find $pattern
 Write-Host "Click: $pattern"
 $el.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}
try {
 $names=@()
 $timer=[Diagnostics.Stopwatch]::StartNew()
 while($timer.Elapsed.TotalSeconds -lt 25){
  $names=@(Names | Where-Object {$_})
  if($names | Where-Object {$_ -match '^Orbit .+ AI Switch$'}){break}
  Start-Sleep -Milliseconds 200
 }
 if(!($names | Where-Object {$_ -match '^Orbit .+ AI Switch$'})){throw 'Main window missing'}
 if($names.Count -ne 1){throw ('Expected only the main window, got: ' + ($names -join ' | '))}
 Write-Host "Single window: $($names[0])"
 (Find '^T.i kho.n Google$').Current.Name
 (Find '^demo@example\.com$').Current.Name
 (Find '^82%$').Current.Name
 $tabs=@(
  @('Claude Code','^Claude Code CLI$'),
  @('Codex','^Codex Desktop$'),
  @('Gemini CLI','^Gemini CLI$'),
  @('Claude','^Claude Desktop$'),
  @('OpenCode','^DeepSeek\b')
 )
 foreach($entry in $tabs){
  Click ('^' + $entry[0] + '$')
  (Find $entry[1]).Current.Name
  NoControl '^T.i kho.n Google$'
  NoControl '^82%$'
 }
 Click '^Antigravity$'
 (Find '^T.i kho.n Google$').Current.Name
 (Find '^demo@example\.com$').Current.Name
 (Find '^82%$').Current.Name
 Click '^C.p nh.t$'
 (Find '^82%$').Current.Name
 Click '^L.m m.i$'
 (Find '^82%$').Current.Name
 Click '^Th.m t. Chrome$'
 (Find '^Email Google$').Current.Name
 Click '^H.y$'
 $names=@(Names | Where-Object {$_})
 if($names.Count -ne 1){throw 'Account UI escaped into a separate window'}
 if(!$process.CloseMainWindow() -or !$process.WaitForExit(8000)){throw 'App did not exit when closing main window'}
 'Inline accounts OK'
} finally {
 if($process -and !$process.HasExited){$process.Kill()}
 if(Test-Path $base){Remove-Item -Path $base -Recurse -Force -ErrorAction SilentlyContinue}
}
