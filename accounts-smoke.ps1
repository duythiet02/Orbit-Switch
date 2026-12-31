param([string]$Build='release',[switch]$Lifecycle,[switch]$DesktopLogin,[switch]$Tools,[switch]$RefreshTest,[switch]$Repair,[switch]$Dashboard,[switch]$WebOnly,[switch]$CodexWeb,[switch]$SessionRotation)
if($CodexWeb){$WebOnly=$true}
$scenarioCount=(@($Lifecycle,$DesktopLogin,$Tools,$RefreshTest,$Repair,$Dashboard,$WebOnly,$SessionRotation) | Where-Object {$_}).Count
if($scenarioCount -gt 1){throw "Run each scenario separately"}
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$testRoot=[IO.Path]::GetFullPath($env:TEMP).TrimEnd('\')
$base=[IO.Path]::GetFullPath((Join-Path $testRoot ('orbit-accounts-'+[guid]::NewGuid())))
if((Split-Path -Parent $base) -ne $testRoot -or (Test-Path -LiteralPath $base)){throw 'Invalid test directory'}
$process=$null
$dummy=$null
$switchClients=@()
try {
[void][IO.Directory]::CreateDirectory((Join-Path $base 'agy\bin'))
[void][IO.Directory]::CreateDirectory((Join-Path $base 'Google\Chrome\User Data\Default'))
[void][IO.Directory]::CreateDirectory((Join-Path $base 'Temp'))
$fake=@'
using System;
public class Demo {
 public static void Main(string[] args) {
  string a = String.Join(" ", args);
  if (a=="--conversation isolated-123" || a=="resume") {
   string expected=System.IO.Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"resume-input");
   if(System.IO.File.ReadAllText("resume-input")==System.IO.File.ReadAllText(expected))
    System.IO.File.WriteAllText(System.IO.Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"resume-check"),a);
   return;
  }
  if (a.StartsWith("-c cli_auth_credentials_store=")) {
   string dir=Environment.GetEnvironmentVariable("LOCALAPPDATA");
   string home=Environment.GetEnvironmentVariable("CODEX_HOME");
   if(!home.StartsWith(System.IO.Path.Combine(dir,"OrbitDirect","projects")+System.IO.Path.DirectorySeparatorChar)) Environment.Exit(5);
   System.IO.File.WriteAllText(System.IO.Path.Combine(dir,"project-check"),home);
   return;
  }
  if (a.StartsWith("app-server ")) {
   Console.ReadLine();
   Console.WriteLine(@"{""id"":1,""result"":{}}");
   Console.ReadLine();
   bool other=Console.ReadLine().Contains("second-fixture");
   Console.WriteLine(@"{""id"":2,""result"":{""type"":""chatgptAuthTokens""}}");
   Console.ReadLine();
   Console.WriteLine(@"{""id"":3,""result"":{""rateLimits"":{""primary"":{""usedPercent"":19,""windowDurationMins"":300,""resetsAt"":1900000000},""secondary"":{""usedPercent"":42,""windowDurationMins"":10080}}}}".Replace(":19,",other?":28,":":19,"));
   return;
  }
  if (a == "login --status") {
   var switched=System.IO.File.Exists(System.IO.Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"desktop-switched"));
   Console.WriteLine("Signed in as "+(switched ? "switched@example.com" : "demo@example.com")+" (Google OAuth)."); return;
  }
  if (a == "usage --json") {
   string marker=System.IO.Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"quota-reset");
   bool test=Environment.GetEnvironmentVariable("ORBIT_TEST_RESET")=="1";
   bool reset=test && System.IO.File.Exists(marker);
   if(test) System.IO.File.WriteAllText(marker,"observed");
   DateTime end=test && !reset ? DateTime.UtcNow.AddSeconds(10) : DateTime.UtcNow.AddHours(4);
   Console.WriteLine("{\"command\":{\"data\":{\"paidTier\":{\"name\":\"Google AI Ultra\"},\"groups\":[{\"name\":\"Gemini\",\"buckets\":[{\"id\":\"5h\",\"name\":\"Gemini 5h\",\"window\":\"5h\",\"remaining_fraction\":" + (reset?"0.97":"0.82") + ",\"reset_time\":\"" + end.ToString("o") + "\"}]}]}}}");
   return;
  }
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
if($DesktopLogin){
 $desktopApp=Join-Path $base 'Programs\Antigravity'
 $settings=Join-Path $base 'Roaming\Antigravity'
 [void][IO.Directory]::CreateDirectory($desktopApp)
 [void][IO.Directory]::CreateDirectory($settings)
 Set-Content -LiteralPath (Join-Path $settings 'app_storage.json') -Encoding ASCII -Value '{"agy.onboarding.lastLoginUsername":"previous@example.com"}'
 $fixture=Join-Path $base 'agy\bin\agy.exe'
 Move-Item -LiteralPath $fixture -Destination (Join-Path $base 'test-cli.exe')
 $checkpoint=Join-Path $base 'desktop-opened'
 Add-Type -OutputAssembly (Join-Path $desktopApp 'Antigravity.exe') -OutputType WindowsApplication -TypeDefinition @"
using System;
using System.IO;
public class DesktopFixture {
 public static void Main(){
   string root = Environment.GetEnvironmentVariable("LOCALAPPDATA");
   File.Copy(Path.Combine(root,"test-cli.exe"),Path.Combine(root,"agy","bin","agy.exe"));
   File.WriteAllText(Path.Combine(root,"desktop-opened"),"ok");
 }
}
"@
}
$info=New-Object Diagnostics.ProcessStartInfo
$info.FileName=Join-Path $PSScriptRoot "src-tauri\target\$Build\orbit.exe"
$info.UseShellExecute=$false
$info.EnvironmentVariables['USERPROFILE']=$base
$info.EnvironmentVariables['HOME']=$base
$info.EnvironmentVariables['LOCALAPPDATA']=$base
$info.EnvironmentVariables['APPDATA']=Join-Path $base 'Roaming'
$info.EnvironmentVariables['TEMP']=Join-Path $base 'Temp'
$info.EnvironmentVariables['TMP']=Join-Path $base 'Temp'
$info.EnvironmentVariables['CODEX_HOME']=Join-Path $base '.codex'
$desktopDir=Join-Path $base 'Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude'
[void][IO.Directory]::CreateDirectory($desktopDir)
$history=Join-Path $desktopDir 'plan-usage-history.json'
$now=[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
Set-Content -LiteralPath $history -Encoding ASCII -Value ('{"version":2,"samples":[{"t":'+$now+',"org":"sample","u":{}}]}')
$info.EnvironmentVariables['WEBVIEW2_USER_DATA_FOLDER']=Join-Path $base 'WebView2'
$info.EnvironmentVariables['ORBIT_NO_WINCRED']='1'
if($WebOnly){
 Rename-Item -LiteralPath (Join-Path $base 'Google\Chrome\User Data\Default') -NewName 'Profile 2'
}
if($RefreshTest){$info.EnvironmentVariables['ORBIT_TEST_RESET']='1'}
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
if($Tools -or $Repair){
 $cards='{"list":[{"email":"second@example.com","profile":"Default"}]}'
 $protected=[Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($cards),$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)
 [IO.File]::WriteAllBytes((Join-Path $base 'OrbitDirect\google.dat'),$protected)
 if($Repair){
  [IO.File]::WriteAllBytes((Join-Path $base 'OrbitDirect\google-index.backup'),$protected)
  [IO.File]::WriteAllText((Join-Path $base 'OrbitDirect\google.dat'),'damaged fixture')
 }
}
$book='{"apps":{"claude":[{"id":"a","label":"claude@example.com","profile":"Default"},{"id":"b","label":"different@example.com","profile":"Default"}]}}'
if($SessionRotation){
 $authPath=Join-Path $base '.codex\auth.json'
 $storePath=Join-Path $base 'OrbitDirect\sessions.dat'
 function New-TestCodexSession([int]$age,[int]$lifetime,[string]$marker){
  $utc=[DateTimeOffset]::UtcNow.AddHours(-$age)
  $claims=@{email='quota@example.com';exp=[DateTimeOffset]::UtcNow.AddHours($lifetime).ToUnixTimeSeconds();'https://api.openai.com/auth'=@{chatgpt_account_id='test-space';chatgpt_user_id='test-user'}}|ConvertTo-Json -Compress
  $encoded=[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($claims)).TrimEnd('=').Replace('+','-').Replace('/','_')
  $jwt="test.$encoded.fixture"
  @{last_refresh=$utc.ToString('o');tokens=@{account_id='test-space';id_token=$jwt;access_token=$jwt;refresh_token=$marker}}|ConvertTo-Json -Depth 5 -Compress
 }
 $original=New-TestCodexSession 48 24 'fixture-before'
 $rotated=New-TestCodexSession 0 6 'fixture-after'
 [IO.File]::WriteAllText($authPath,$original)
 $book=@{apps=@{codex=@(@{id='test-session';label='quota@example.com';files=@{'auth.json'=$original}})}}|ConvertTo-Json -Depth 8 -Compress
}
if($Dashboard){
 $sample=$book|ConvertFrom-Json
 $sample.apps | Add-Member -MemberType NoteProperty -Name codex -Value @(
   @{id='quota@example.com';label='quota@example.com';files=@{'auth.json'='{"tokens":{"access_token":"fixture","account_id":"fixture"}}'}},
   @{id='second@example.com';label='second@example.com';files=@{'auth.json'='{"tokens":{"access_token":"second-fixture","account_id":"second-fixture"}}'}}
 )
 $book=$sample|ConvertTo-Json -Depth 10 -Compress
 $authPath=Join-Path $base '.codex\auth.json'
 $authHash=(Get-FileHash $authPath).Hash
}
if($Lifecycle){
 $sample=$book|ConvertFrom-Json
  $sample.apps | Add-Member -MemberType NoteProperty -Name codex -Value @(@{
    id='backup';label='backup';files=@{'auth.json'='{"email":"backup@example.com","tokens":{"access_token":"second-fixture","account_id":"backup"}}'}
  })
 $sample.apps | Add-Member -MemberType NoteProperty -Name gemini_cli -Value @(@{
   id='saved';label='saved';files=@{'oauth_creds.json'='{"access_token":"fixture-switch","expiry_date":1000}';'google_accounts.json'='{"active":"saved@example.com"}'}
 })
  Set-Content -LiteralPath (Join-Path $base '.claude\.credentials.json') -Encoding ASCII -Value '{"id":"original"}'
  $sample.apps | Add-Member -MemberType NoteProperty -Name claude_code -Value @(@{
    id='alternate';label='alternate';files=@{'credentials.json'='{"id":"alternate-claude"}'}
    claude_oauth_account=@{emailAddress='alternate@example.com';organizationUuid='alternate'}
  })
  $sample.apps | Add-Member -MemberType NoteProperty -Name open -Value @(@{
    id='other';label='other';files=@{'auth.json'='{"unknown":{"type":"api","key":"alternate-open"}}'}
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
 $dummy=Join-Path $base 'gemini.exe'
 Add-Type -OutputAssembly $dummy -OutputType WindowsApplication -TypeDefinition @"
using System;
using System.IO;
using System.Threading;
public class SampleDesktop {
 public static void Main(){
    var stop=Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"stop-clients");
    for(int i=0;i<1200 && !File.Exists(stop);i++) Thread.Sleep(100);
 }
}
"@
 $clientPaths=@($dummy)
 foreach($name in 'codex.exe','claude.exe','opencode.exe'){
  $clientPath=Join-Path $base $name
  Copy-Item -LiteralPath $dummy -Destination $clientPath
  $clientPaths+=$clientPath
 }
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
  try {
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
  } catch [Windows.Automation.ElementNotAvailableException] {}
  Start-Sleep -Milliseconds 200
 }
 throw "Missing $pattern"
}
function NoControl($pattern, $seconds=0.8){
 $watch=[Diagnostics.Stopwatch]::StartNew()
 while($watch.Elapsed.TotalSeconds -lt $seconds){
  try {
   foreach($w in (Windows)){
    $controls=$w.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
    foreach($c in $controls){if($c.Current.IsEnabled -and $c.Current.Name -match $pattern){throw "Unexpected $pattern in current tab"}}
   }
  } catch [Windows.Automation.ElementNotAvailableException] {}
  Start-Sleep -Milliseconds 100
 }
}
function Click($pattern,$buttonIndex=0){
 $el=Find $pattern -buttonIndex $buttonIndex
 Write-Host "Click: $pattern"
 $el.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}
function ExpandSection($pattern){
 $el=Find $pattern 8
 $p=$null
 if($el.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern,[ref]$p)){
  if($p.Current.ExpandCollapseState -eq [Windows.Automation.ExpandCollapseState]::Collapsed){$p.Expand()}
 }else{$el.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()}
}
function Get-TestBrowser {
 Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object {
  $_.CommandLine -and $_.CommandLine.Contains((Split-Path $base -Leaf)) -and $_.CommandLine.Contains('--user-data-dir=') -and $_.CommandLine -notmatch '--type='
 }
}
function Close-TestBrowser {
 foreach($browser in Get-TestBrowser){
  $instance=Get-Process -Id $browser.ProcessId -ErrorAction SilentlyContinue
  for($i=0;$instance -and !$instance.HasExited -and $i -lt 5;$i++){
   $instance.Refresh()
   if($instance.MainWindowHandle){[void]$instance.CloseMainWindow()}
   [void]$instance.WaitForExit(1200)
  }
  if($instance -and !$instance.HasExited){throw 'Test browser is still using the temporary profile'}
 }
}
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
 if($SessionRotation){
  if($info.EnvironmentVariables['USERPROFILE'] -ne $base -or $info.EnvironmentVariables['ORBIT_NO_WINCRED'] -ne '1'){throw 'Unexpected environment'}
  function Read-TestCodexBackup {
   $bytes=[IO.File]::ReadAllBytes($storePath)
   $payload=[Security.Cryptography.ProtectedData]::Unprotect($bytes,$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)
   $data=[Text.Encoding]::UTF8.GetString($payload)|ConvertFrom-Json
   $data.apps.codex[0].files.'auth.json'
  }
  if((Read-TestCodexBackup) -ne $original){throw 'Unexpected initial Codex session'}
  [IO.File]::WriteAllText($authPath,$rotated)
  $timer.Restart()
  while((Read-TestCodexBackup) -ne $rotated -and $timer.Elapsed.TotalSeconds -lt 35){Start-Sleep -Milliseconds 300}
  if((Read-TestCodexBackup) -ne $rotated){throw 'No background backup after rotation'}
  if([IO.File]::ReadAllText($authPath) -ne $rotated){throw 'Unexpected write to active Codex session'}
  if([Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($storePath)).Contains('fixture-after')){throw 'Plaintext session data'}
  Remove-Item -LiteralPath $authPath
  Start-Sleep -Seconds 17
  if((Test-Path -LiteralPath $authPath) -or (Read-TestCodexBackup) -ne $rotated){throw 'Sign-out or saved session was not preserved'}
  'Codex session rotation, encrypted background capture and explicit sign-out OK'
  return
 }
 if($Repair){
  (Find 'encrypted recovery index' 8).Current.Name
  Click '^Restore the account list' 1
  (Find '^second@example.com$' 8).Current.Name
  $file=Get-ChildItem -LiteralPath (Join-Path $base 'OrbitDirect') -Filter 'google-damaged-*.dat'
  if(!$file -or [IO.File]::ReadAllText($file.FullName) -ne 'damaged fixture'){throw 'Original data not preserved'}
  'Encrypted index recovery OK'
  return
 }
 if($DesktopLogin){
  (Find 'Last Desktop sign-in').Current.Name
  (Find 'previous@example\.com').Current.Name
  (Find 'Session not verified').Current.Name
  (Find 'Downloading Antigravity CLI').Current.Name
  $managed=Join-Path $base 'OrbitDirect\bin\agy.exe'
  Click '^Sign in via Desktop$'
  $timer.Restart()
  while(!(Test-Path -LiteralPath $checkpoint) -and $timer.Elapsed.TotalSeconds -lt 5){Start-Sleep -Milliseconds 80}
  if(!(Test-Path -LiteralPath $checkpoint) -or (Test-Path -LiteralPath $managed)){throw 'Desktop launch did not precede CLI installation'}
  (Find '^demo@example\.com$' 30).Current.Name
  (Find '^82%$' 30).Current.Name
  NoControl 'previous@example\.com'
  $timer.Restart()
  while(!(Test-Path -LiteralPath $managed) -and $timer.Elapsed.TotalSeconds -lt 120){Start-Sleep -Milliseconds 250}
  if(!(Test-Path -LiteralPath $managed)){throw 'Background installer failed'}
  Click '^OpenCode$'
  (Find '^Accounts OpenCode$').Current.Name
  New-Item -ItemType File -Path (Join-Path $base 'desktop-switched') | Out-Null
  Click '^Antigravity$'
  (Find '^switched@example\.com$' 10).Current.Name
  'Desktop login and background CLI setup OK'
  return
 }
 (Find '^demo@example\.com$').Current.Name
 (Find '^82%$').Current.Name
 (Find 'Auto-switch (accounts|at)').Current.Name
 (Find 'Ultra').Current.Name
 if($WebOnly){
  $entry = if($CodexWeb){@('Codex','https://chatgpt.com/auth/login')}else{@('Antigravity','https://accounts.google.com/AccountChooser')}
   if($entry[0] -eq 'Codex'){
    Click '^Codex$' 1
    (Find '^Codex Desktop$' 8).Current.Name
    (Find '81% left' 8).Current.Name
   }
   Click '^Add from Chrome$' 1
   Click '^Web sign-in only$' 1
   $timer.Restart()
   do {
    Start-Sleep -Milliseconds 200
    $browser=Get-TestBrowser
   } while(!$browser -and $timer.Elapsed.TotalSeconds -lt 8)
   if(!$browser -or !$browser.CommandLine.Contains('--profile-directory=Profile 2')){throw 'Wrong web sign-in profile'}
   if(!$browser.CommandLine.Contains($entry[1])){throw 'Wrong web sign-in destination'}
   Close-TestBrowser
   Click '^Cancel$' 1
   Write-Host ($entry[0]+' web-only profile and URL OK')
  return
 }
 if($Dashboard){
  $storePath=Join-Path $base 'OrbitDirect\sessions.dat'
  $before=(Get-FileHash $storePath).Hash
  Click '^Dashboard$' 1
  (Find '^Quota dashboard$' 8).Current.Name
  (Find '81% left' 10).Current.Name
  (Find '72% left' 10).Current.Name
  (Find '^82%$' 8).Current.Name
  if((Get-FileHash $storePath).Hash -ne $before -or (Get-FileHash $authPath).Hash -ne $authHash){throw 'Dashboard modified a session'}
  Click '^Hide identities$' 1
  (Find '^Show identities$' 8).Current.Name
  NoControl '@example\.com'
  Click '^Show identities$' 1
  Click '^Codex$' 1
  (Find '72% left' 10).Current.Name
  ExpandSection '^Smart Safe Switch'
  $original=Find '^Original project folder$' 8
  $original.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($base)
  [IO.File]::WriteAllText((Join-Path $base 'resume-input'),[guid]::NewGuid().ToString())
  Click '^Open CLI$' 1
  (Find 'CLI launched' 8).Current.Name
  Start-Sleep -Milliseconds 700
  if([IO.File]::ReadAllText((Join-Path $base 'resume-check')) -ne 'resume'){throw 'Wrong resume command'}
  'Resume launched in original project OK'
  Click '^Remove card$' 1
  (Find 'restore this account for 7 days' 8).Current.Name
  Click '^Remove card$' 1
  ExpandSection '^Recycle bin'
  Click '^Restore card$' 1
  (Find '72% left' 10).Current.Name
  if((Get-FileHash $authPath).Hash -ne $authHash){throw 'Restoring an inactive account changed the active session'}
  'Dashboard, independent quota reads, privacy and Codex recovery OK'
  return
 }
 if($RefreshTest){
  ExpandSection '^Account tools'
  $toggle=Find '^Background refresh' 8
  $toggle.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
  Click '^Router$' 1
  (Find '^Scheduling' 8).Current.Name
  $timer.Restart()
  do {
   Start-Sleep -Milliseconds 450
   $bytes=[IO.File]::ReadAllBytes((Join-Path $base 'OrbitDirect\google.dat'))
   $store=[Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect($bytes,$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)) | ConvertFrom-Json
  } while($store.list[0].rows[0].left -ne 97 -and $timer.Elapsed.TotalSeconds -lt 25)
  if($store.list[0].rows[0].left -ne 97){throw 'No scheduled quota update while outside Antigravity'}
  Click '^Antigravity$' 1
  (Find '^97%$' 8).Current.Name
  'Scheduled background reset refresh OK'
  return
 }
 if($Tools){
  (Find '^second@example.com$' 8).Current.Name
  Click '^Remove card$' 1
  (Find 'restore this account for 7 days' 8).Current.Name
  Click '^Remove card$' 1
  (Find '^82%$' 8).Current.Name
  NoControl '^second@example.com$'
  ExpandSection '^Account tools'
  $group=Find '^Group$' 8
  $group.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue('work')
  Click '^Save$' 1
  $timer.Restart()
  do {
   Start-Sleep -Milliseconds 150
   $bytes=[IO.File]::ReadAllBytes((Join-Path $base 'OrbitDirect\google.dat'))
   $groupBook=[Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect($bytes,$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)) | ConvertFrom-Json
  } while($groupBook.list[0].group -ne 'work' -and $timer.Elapsed.TotalSeconds -lt 6)
  if($groupBook.list[0].group -ne 'work'){throw 'Group not saved'}
  'Account group saved'
  ExpandSection '^Recycle bin.*\(1\)'
  Click '^Restore$' 1
  (Find '^second@example.com$' 8).Current.Name
  ExpandSection '^Account history'
  (Find 'Restore(d)?' 8).Current.Name
  $bytes=[IO.File]::ReadAllBytes((Join-Path $base 'OrbitDirect\google.dat'))
  $saved=[Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect($bytes,$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)) | ConvertFrom-Json
  if($saved.history[0].email -ne 'second@example.com' -or $saved.history[0].event -ne 'restore' -or $saved.history[1].event -ne 'remove'){throw 'Invalid account history'}
  $hide=Find '^Hide identities' 8
  $hide.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
  (Find '^#1$' 8).Current.Name
  NoControl 'second@example.com|demo@example.com'
  $hide.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
  ExpandSection '^Smart Safe Switch'
  $original=Find '^Original project folder$' 8
  $original.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($base)
  (Find '^Conversation ID$' 8).GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue('isolated-123')
  [IO.File]::WriteAllText((Join-Path $base 'resume-input'),[guid]::NewGuid().ToString())
  Click '^Open CLI$' 1
  (Find 'CLI launched' 8).Current.Name
  Start-Sleep -Milliseconds 700
  if([IO.File]::ReadAllText((Join-Path $base 'resume-check')) -ne '--conversation isolated-123'){throw 'Wrong resume command'}
  'Resume launched in original project OK'
  ExpandSection '^Codex CLI project profiles'
  $field=Find '^Project folder$' 8
  $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($base)
  Click '^Launch Codex$' 1
  (Find '^Codex started$' 8).Current.Name
  Start-Sleep -Milliseconds 700
  if(!(Test-Path -LiteralPath (Join-Path $base 'project-check'))){throw 'Isolated project did not launch'}
  Click '^Router$' 1
  (Find '^Scheduling' 8).Current.Name
  'Account tools, bin, history, privacy and separate project launch OK'
  return
 }
 if($Lifecycle){
  if((Test-Path -LiteralPath $previous) -or !$old.HasExited){throw 'Update handoff failed'}
  'Update handoff and cleanup OK'
  foreach($client in $clientPaths){
   $switchClients+=Start-Process -FilePath $client -PassThru -WindowStyle Hidden
  }
  foreach($case in @(
    @{tab='Codex';account='backup';path='.codex\auth.json';marker='second-fixture'},
    @{tab='Gemini CLI';account='saved';path='.gemini\oauth_creds.json';marker='fixture-switch'},
    @{tab='Claude Code';account='alternate';path='.claude\.credentials.json';marker='alternate-claude'},
    @{tab='OpenCode';account='other';path='.local\share\opencode\auth.json';marker='alternate-open'}
  )){
   Click ('^'+$case.tab+'$') 1
   (Find ('^'+$case.account+'$') 10).Current.Name
   $auth=Join-Path $base $case.path
   $before=(Get-FileHash -LiteralPath $auth).Hash
   Click '^Switch$' 1
   (Find ('Switched to '+$case.account) 10).Current.Name
   NoControl 'Finish your task and exit|^Smart Auto Resume'
   if((Get-Content -Raw -LiteralPath $auth) -notmatch $case.marker){throw 'Wrong account after manual switch'}
   Click '^Switch$' 1
   (Find 'Switched to (.*@example\.com|OpenCode \()' 10).Current.Name
   if((Get-FileHash -LiteralPath $auth).Hash -ne $before){throw 'Original session was not restored'}
   foreach($client in $switchClients){if($client.HasExited){throw 'An active client was closed'}}
   Write-Host ($case.tab+' manual switch and restore passed with all clients running')
  }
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
 # A status-line report alone is not a saved CLI login. Supply the isolated
 # credential only after exercising Desktop's independent local history.
 Click '^Claude Code$'
 (Find '^Claude Code CLI$').Current.Name
 NoControl '^77% left$'
 Set-Content -LiteralPath (Join-Path $base '.claude\.credentials.json') -Encoding ASCII -Value '{"claudeAiOauth":{"accessToken":"isolated-statusline-fixture","subscriptionType":"pro"}}'
 Click '^Refresh$' 1
 (Find '77% left').Current.Name
 Click '^Claude$'
 (Find '^Claude Desktop$').Current.Name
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
 if($switchClients.Count){
  [IO.File]::WriteAllText((Join-Path $base 'stop-clients'),'stop')
  foreach($client in $switchClients){[void]$client.WaitForExit(3000)}
 }
 if($process -and !$process.HasExited){$process.Kill(); [void]$process.WaitForExit(5000)}
 if($WebOnly){try{Close-TestBrowser}catch{Write-Warning $_.Exception.Message}}
 if(Test-Path $base){
  for($i=0;$i -lt 5 -and (Test-Path $base);$i++){
   Remove-Item -LiteralPath $base -Recurse -Force -ErrorAction SilentlyContinue
   if(Test-Path $base){Start-Sleep -Milliseconds 300}
  }
  if(Test-Path $base){Write-Warning "Could not remove temporary directory: $base"}
 }
}
