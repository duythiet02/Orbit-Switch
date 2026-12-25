param([string]$Build='release')
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$base=Join-Path $env:TEMP ('opencode\orbit-sample-'+[guid]::NewGuid())
[void][IO.Directory]::CreateDirectory($base)
[void][IO.Directory]::CreateDirectory((Join-Path $base 'Google\Chrome\User Data\Profile 8'))
$info=New-Object Diagnostics.ProcessStartInfo
$info.FileName=Join-Path $PSScriptRoot "src-tauri\target\$Build\orbit.exe"
$info.UseShellExecute=$false
$info.EnvironmentVariables['USERPROFILE']=$base
$info.EnvironmentVariables['LOCALAPPDATA']=$base
$info.EnvironmentVariables['ORBIT_NO_WINCRED']='1'
$info.EnvironmentVariables['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS']='--force-renderer-accessibility'
$process=[Diagnostics.Process]::Start($info)
try {
 [void]$process.WaitForInputIdle(10000)
 $timer=[Diagnostics.Stopwatch]::StartNew()
 function FindControl($pattern){
  while($timer.Elapsed.TotalSeconds -lt 30){
   $process.Refresh()
   if($process.HasExited){throw 'App closed'}
   if($process.MainWindowHandle -eq 0){Start-Sleep -Milliseconds 100; continue}
   $window=[Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
   $controls=$window.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
   foreach($c in $controls){if($c.Current.IsEnabled -and $c.Current.Name -match $pattern){return $c}}
   Start-Sleep -Milliseconds 120
  }
  throw "Missing $pattern"
 }
 function Click($pattern){
  Write-Host "Click: $pattern"
  $el=FindControl $pattern
  $el.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 }
 function NoControl($pattern, $seconds=1){
  $watch=[Diagnostics.Stopwatch]::StartNew()
  while($watch.Elapsed.TotalSeconds -lt $seconds){
   $process.Refresh()
   if($process.HasExited){throw 'App closed'}
   if($process.MainWindowHandle -ne 0){
    $window=[Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
    $controls=$window.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
    foreach($c in $controls){if($c.Current.IsEnabled -and $c.Current.Name -match $pattern){throw "Unexpected $pattern in current tab"}}
   }
   Start-Sleep -Milliseconds 100
  }
 }
 (FindControl '^Antigravity Desktop$').Current.Name
 (FindControl '^Gemini\b').Current.Name
 (FindControl '^T.i kho.n Google$').Current.Name
 Click '^Claude Code$'
 (FindControl '^Claude Code CLI$').Current.Name
 (FindControl '^T.i kho.n Claude Code$').Current.Name
 NoControl '^T.i kho.n Google$'
 Click '^Codex$'
 (FindControl '^Codex Desktop$').Current.Name
 (FindControl '^T.i kho.n Codex$').Current.Name
 NoControl '^T.i kho.n Google$'
 Click '^Gemini CLI$'
 (FindControl '^Gemini CLI$').Current.Name
 NoControl '^T.i kho.n Google$'
 Click '^Claude$'
 (FindControl '^Claude Desktop$').Current.Name
 NoControl '^T.i kho.n Google$'
 Click '^OpenCode$'
 (FindControl '^DeepSeek\b').Current.Name
 NoControl '^T.i kho.n Google$'
 Click '^B. ..nh tuy.n$'
 (FindControl '^Combo d. ph.ng nhi.u t.ng$').Current.Name
 Click '^MCP & Skills$'
 (FindControl '^MCP Servers$').Current.Name
 Click '^Skills$'
 (FindControl '^T.o skill c. nh.n$').Current.Name
 Click '^System Prompts$'
 (FindControl '^L.u Prompt$').Current.Name
 Click '^Token & chi ph.$'
 (FindControl '^T.ng l..t g.i$').Current.Name
 Click '^C.i ..t & Sao l.u$'
 (FindControl '^Xu.t JSON$').Current.Name
 Click '^Antigravity$'
 (FindControl '^T.i kho.n Google$').Current.Name
 Click '^Th.m API$'
 (FindControl '^Ch.n nh. cung c.p API$').Current.Name
 Click '^.óng$'
 'Smoke OK'
} finally {
 if($process -and !$process.HasExited){[void]$process.CloseMainWindow(); [void]$process.WaitForExit(5000)}
 if($process -and !$process.HasExited){$process.Kill()}
 if(Test-Path $base){Remove-Item -Path $base -Recurse -Force -ErrorAction SilentlyContinue}
}
