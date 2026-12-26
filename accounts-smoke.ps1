param([string]$Build='release',[switch]$Lifecycle)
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
  if (a.StartsWith("app-server ")) {
   Console.ReadLine();
   Console.WriteLine(@"{""id"":1,""result"":{}}");
   Console.ReadLine();
   Console.ReadLine();
   Console.WriteLine(@"{""id"":2,""result"":{""type"":""chatgptAuthTokens""}}");
   Console.ReadLine();
   Console.WriteLine(@"{""id"":3,""result"":{""rateLimits"":{""primary"":{""usedPercent"":19,""windowDurationMins"":300,""resetsAt"":1900000000},""secondary"":{""usedPercent"":42,""windowDurationMins"":10080}}}}");
   return;
  }
  if (a == "login --status") { Console.WriteLine("Signed in as demo@example.com (Google OAuth)."); return; }
  if (a == "usage --json") { Console.WriteLine("{\"command\":{\"data\":{\"groups\":[{\"name\":\"Gemini\",\"buckets\":[{\"id\":\"5h\",\"name\":\"Gemini 5h\",\"window\":\"5h\",\"remaining_fraction\":0.82,\"reset_time\":\"2026-12-31T10:00:00Z\"}]}]}}}"); return; }
  if (a == "logout") return;
  Environment.Exit(2);
 }
}
'@
Add-Type -TypeDefinition $fake -OutputAssembly (Join-Path $base 'agy\bin\agy.exe') -OutputType ConsoleApplication
$bin=Join-Path $base 'Programs\OpenAI\Codex\bin'
[void][IO.Directory]::CreateDirectory($bin)
Copy-Item -LiteralPath (Join-Path $base 'agy\bin\agy.exe') -Destination (Join-Path $bin 'codex.exe')
[void][IO.Directory]::CreateDirectory((Join-Path $base '.codex'))
Set-Content -LiteralPath (Join-Path $base '.codex\auth.json') -Encoding ASCII -Value '{"email":"quota@example.com","tokens":{"access_token":"fixture","account_id":"fixture"}}'
$info=New-Object Diagnostics.ProcessStartInfo
$info.FileName=Join-Path $PSScriptRoot "src-tauri\target\$Build\orbit.exe"
$info.UseShellExecute=$false
$info.EnvironmentVariables['USERPROFILE']=$base
$info.EnvironmentVariables['LOCALAPPDATA']=$base
$info.EnvironmentVariables['APPDATA']=Join-Path $base 'Roaming'
$desktopDir=Join-Path $base 'Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude'
[void][IO.Directory]::CreateDirectory($desktopDir)
$history=Join-Path $desktopDir 'plan-usage-history.json'
$now=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
Set-Content -LiteralPath $history -Encoding ASCII -Value ('{"version":2,"samples":[{"t":'+$now+',"org":"sample","u":{}}]}')
$info.EnvironmentVariables['WEBVIEW2_USER_DATA_FOLDER']=Join-Path $base 'WebView2'
$info.EnvironmentVariables['ORBIT_NO_WINCRED']='1'
$info.EnvironmentVariables['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS']='--force-renderer-accessibility'
foreach($folder in '.claude','.gemini','.local\share\opencode','OrbitDirect'){
 [void][IO.Directory]::CreateDirectory((Join-Path $base $folder))
}
Set-Content -LiteralPath (Join-Path $base '.claude.json') -Encoding ASCII -Value '{"oauthAccount":{"emailAddress":"claude@example.com","organizationUuid":"test"}}'
Set-Content -LiteralPath (Join-Path $base '.claude\settings.json') -Encoding ASCII -Value '{"language":"en"}'
Set-Content -LiteralPath (Join-Path $base '.gemini\oauth_creds.json') -Encoding ASCII -Value '{"expiry_date":1000,"access_token":"fixture"}'
Set-Content -LiteralPath (Join-Path $base '.gemini\google_accounts.json') -Encoding ASCII -Value '{"active":"gemini@example.com"}'
Set-Content -LiteralPath (Join-Path $base '.local\share\opencode\auth.json') -Encoding ASCII -Value '{"unknown":{"type":"api","key":"fixture"}}'
Add-Type -AssemblyName System.Security
$book='{"apps":{"claude":[{"id":"a","label":"claude@example.com","profile":"Default"},{"id":"b","label":"different@example.com","profile":"Default"}]}}'
if($Lifecycle){
 if(Get-Process -Name OpenCode,'OpenCode Desktop' -ErrorAction SilentlyContinue){throw 'Close OpenCode before running the isolated lifecycle test.'}
 $sample=$book|ConvertFrom-Json
 $sample.apps | Add-Member -MemberType NoteProperty -Name open -Value @(@{
   id='saved';label='saved';files=@{'auth.json'='{"fixture-switch":{"type":"api","key":"test"}}'}
 })
 $book=$sample|ConvertTo-Json -Depth 10 -Compress
}
$blob=[Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($book),$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)
[IO.File]::WriteAllBytes((Join-Path $base 'OrbitDirect\sessions.dat'),$blob)
$info.Arguments='--orbit-claude-quota'
$info.RedirectStandardInput=$true
$info.RedirectStandardOutput=$true
$probe=[Diagnostics.Process]::Start($info)
$probe.StandardInput.WriteLine('{"session_id":"smoke","rate_limits":{"five_hour":{"used_percentage":23},"seven_day":{"used_percentage":67}}}')
$probe.StandardInput.Close()
if(!$probe.WaitForExit(8000) -or $probe.ExitCode -ne 0){throw 'Claude report failed'}
$probe.StandardOutput.ReadToEnd()
$info.Arguments=''
$info.RedirectStandardInput=$false
$info.RedirectStandardOutput=$false
if($Lifecycle){
 $dummy=Join-Path $base 'OpenCode.exe'
 $refuse=Join-Path $base 'refuse-close'
 Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -OutputAssembly $dummy -OutputType WindowsApplication -TypeDefinition @"
using System.Windows.Forms;
public class SampleDesktop {
 public static void Main(){
   Form f=new Form();
   f.Text="Orbit isolated switch test";
   f.Shown += delegate { f.Show(); f.WindowState=FormWindowState.Normal; };
   f.FormClosing += (sender,e) => {
     e.Cancel=System.IO.File.Exists(System.IO.Path.Combine(Application.StartupPath,"refuse-close"));
   };
   Application.Run(f);
 }
}
"@
 $target=Join-Path $base 'Orbit.exe'
 $previous=$target+'.v0.6.5.previous'
 Copy-Item -LiteralPath $info.FileName -Destination $target
 Copy-Item -LiteralPath $dummy -Destination $previous
 $old=Start-Process powershell.exe -ArgumentList '-NoProfile -Command Start-Sleep -Seconds 2' -WindowStyle Hidden -PassThru
 $info.FileName=$target
 $info.Arguments="--orbit-updated $($old.Id) 0.6.5 $((Get-FileHash $previous).Hash.ToLower())"
}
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
function Find($pattern,$seconds=25,$buttonIndex=0){
 $timer=[Diagnostics.Stopwatch]::StartNew()
 while($timer.Elapsed.TotalSeconds -lt $seconds){
  foreach($w in (Windows)){
   $controls=$w.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
   $index=0
   foreach($c in $controls){
    if(!$c.Current.IsEnabled -or $c.Current.Name -notmatch $pattern){continue}
    if(!$buttonIndex){return $c}
    if($c.Current.ControlType -eq [Windows.Automation.ControlType]::Button){
     $index++
     if($index -eq $buttonIndex){return $c}
    }
   }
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
function Click($pattern,$buttonIndex=0){
 $el=Find $pattern -buttonIndex $buttonIndex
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
 (Find '^Google accounts$').Current.Name
 (Find '^demo@example\.com$').Current.Name
 (Find '^82%$').Current.Name
 if($Lifecycle){
  if((Test-Path -LiteralPath $previous) -or !$old.HasExited){throw 'Update handoff failed'}
  'Update handoff and cleanup OK'
  $desktop=Start-Process -FilePath $dummy -PassThru -WindowStyle Hidden
  [void]$desktop.WaitForInputIdle(5000)
  Click '^OpenCode$'
  (Find '^saved$' 8).Current.Name
  $auth=Join-Path $base '.local\share\opencode\auth.json'
  $before=(Get-FileHash $auth).Hash
  Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class FixtureClick { [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l); }'
  function AnswerSwitch($pattern,$id){
   $control=Find $pattern 6
   $running=@(Get-Process -Name OpenCode,'OpenCode Desktop' -ErrorAction SilentlyContinue)
   if($running.Count -ne 1 -or $running[0].Id -ne $desktop.Id -or $running[0].Path -ne $dummy){throw 'Unexpected desktop app'}
   if($control.Current.ClassName -ne "Button" -or $control.Current.AutomationId -notin $id -or !$control.Current.NativeWindowHandle){throw 'Unexpected dialog control'}
   if(![FixtureClick]::PostMessage([IntPtr]$control.Current.NativeWindowHandle,245,[IntPtr]::Zero,[IntPtr]::Zero)){throw 'Dialog click failed'}
  }
  Click '^Switch$' 1
  AnswerSwitch '^No$' '7'
  (Find 'Account switch cancelled' 6).Current.Name
  if($desktop.HasExited -or (Get-FileHash $auth).Hash -ne $before){throw 'Cancel changed state'}
  New-Item -ItemType File -Path $refuse | Out-Null
  Click '^Switch$' 1
  AnswerSwitch '^Yes$' '6'
  Start-Sleep -Milliseconds 500
  $process.Refresh()
  if(!$process.CloseMainWindow()){throw 'Could not test closing Orbit during switch'}
  (Find 'Orbit is updating or changing accounts' 6).Current.Name
  AnswerSwitch '^OK$' @('1','2')
  (Find 'The app is still running' 22).Current.Name
  if($desktop.HasExited -or (Get-FileHash $auth).Hash -ne $before){throw 'Refused close changed state'}
  Remove-Item -LiteralPath $refuse
  Click '^Switch$' 1
  AnswerSwitch '^Yes$' '6'
  if(!$desktop.WaitForExit(6000)){throw 'Fixture did not close'}
  $timer.Restart()
  do {
   Start-Sleep -Milliseconds 150
   $new=@(Get-Process -Name OpenCode -ErrorAction SilentlyContinue | Where-Object {$_.Path -eq $dummy -and $_.MainWindowHandle -ne 0})
  } while(!$new.Count -and $timer.Elapsed.TotalSeconds -lt 8)
  if($new.Count -ne 1 -or (Get-Content -Raw $auth) -notmatch 'fixture-switch'){throw 'Failed to switch and restart'}
  'Close, switch and reopen OK'
  return
 }
 # Desktop usage must work before any Claude Code account is captured.
 Click '^Claude$'
 (Find 'has not recorded usage percentages').Current.Name
 Set-Content -LiteralPath $history -Encoding ASCII -Value ('{"version":2,"samples":[{"t":'+$now+',"org":"sample","u":{"fh":14,"sd":38}}]}')
 Click '^Refresh$' 1
 (Find '86% left').Current.Name
 (Find '62% left').Current.Name
 NoControl '^77% left$'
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
  if($entry[0] -in 'Claude Code','Claude'){
   (Find '77% left').Current.Name
   (Find '33% left').Current.Name
   if($entry[0] -eq 'Claude'){
    (Find 'matching Claude Code email').Current.Name
   }else{
    Click '^Enable sync$'
    (Find '^Disable sync$').Current.Name
    Click '^Disable sync$'
    (Find '^Enable sync$').Current.Name
    $cfg=Get-Content -LiteralPath (Join-Path $base '.claude\settings.json') -Raw|ConvertFrom-Json
    if($cfg.statusLine -or $cfg.language -ne 'en'){throw 'Claude settings changed'}
   }
  }
  if($entry[0] -eq 'Gemini CLI'){(Find 'Session expired or quota access denied').Current.Name}
  if($entry[0] -eq 'OpenCode'){(Find 'Quota unavailable for this provider').Current.Name}
  if($entry[0] -eq 'Codex'){
   (Find '81% left').Current.Name
   (Find '58% left').Current.Name
   (Find 'Resets').Current.Name
  }
  NoControl '^Google accounts$'
  NoControl '^82%$'
 }
 Click '^Antigravity$'
 (Find '^Google accounts$').Current.Name
 (Find '^demo@example\.com$').Current.Name
 (Find '^82%$').Current.Name
 Click '^Refresh$' 1
 (Find '^82%$').Current.Name
 Click '^Refresh$' 2
 (Find '^82%$').Current.Name
 Click '^Add from Chrome$'
 (Find '^Google email$').Current.Name
 Click '^Cancel$'
 $names=@(Names | Where-Object {$_})
 if($names.Count -ne 1){throw 'Account UI escaped into a separate window'}
 if(!$process.CloseMainWindow() -or !$process.WaitForExit(8000)){throw 'App did not exit when closing main window'}
 'Inline accounts OK'
} finally {
 if($Lifecycle){
  if(Test-Path -LiteralPath $refuse){Remove-Item -LiteralPath $refuse}
  Get-Process -Name OpenCode -ErrorAction SilentlyContinue | Where-Object {$_.Path -eq $dummy} | ForEach-Object {
   [void]$_.CloseMainWindow()
   [void]$_.WaitForExit(3000)
  }
 }
 if($process -and !$process.HasExited){$process.Kill()}
 if(Test-Path $base){Remove-Item -Path $base -Recurse -Force -ErrorAction SilentlyContinue}
}
