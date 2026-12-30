param([string]$Build='release')
$ErrorActionPreference='Stop'
$dir=Join-Path $env:TEMP ('orbit-login-test-'+[guid]::NewGuid())
$p=$null
try {
 [void][IO.Directory]::CreateDirectory((Join-Path $dir 'Google\Chrome\User Data\Default'))
 [void][IO.Directory]::CreateDirectory((Join-Path $dir 'agy\bin'))
 [void][IO.Directory]::CreateDirectory((Join-Path $dir 'Roaming'))
 $fake=@'
using System;
using System.IO;
public class Sample {
 public static void Main(string[] args) {
   if(String.Join(" ",args)!="login") Environment.Exit(3);
   if(!String.IsNullOrEmpty(Environment.GetEnvironmentVariable("PATH"))) Environment.Exit(4);
   File.WriteAllText(Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"),"test.txt"),"passed");
   Console.WriteLine("Fixture only - no authentication");
 }
}
'@
 Add-Type -TypeDefinition $fake -OutputAssembly (Join-Path $dir 'agy\bin\agy.exe') -OutputType ConsoleApplication
 $start=New-Object Diagnostics.ProcessStartInfo
 $start.FileName=Join-Path $PSScriptRoot "src-tauri\target\$Build\orbit.exe"
 $start.Arguments='--orbit-login=Default'
 $start.UseShellExecute=$false
 $start.EnvironmentVariables['USERPROFILE']=$dir
 $start.EnvironmentVariables['HOME']=$dir
 $start.EnvironmentVariables['LOCALAPPDATA']=$dir
 $start.EnvironmentVariables['APPDATA']=Join-Path $dir 'Roaming'
 $start.EnvironmentVariables['ORBIT_NO_WINCRED']='1'
 $p=[Diagnostics.Process]::Start($start)
 if(!$p.WaitForExit(10000)){throw 'Helper did not exit'}
 if($p.ExitCode -ne 0){throw "Helper exited with code $($p.ExitCode)"}
 $testFile=Join-Path $dir 'test.txt'
 if(!(Test-Path $testFile)){throw 'Test CLI did not start'}
 if((Get-Content -Raw $testFile).Trim() -ne 'passed'){throw 'Unexpected fixture output'}
 'Isolated login helper OK'
} finally {
 if($p -and !$p.HasExited){$p.Kill(); [void]$p.WaitForExit(5000)}
 if(Test-Path $dir){
  for($i=0;$i -lt 5 -and (Test-Path $dir);$i++){
   Remove-Item -Path $dir -Recurse -Force -ErrorAction SilentlyContinue
   if(Test-Path $dir){Start-Sleep -Milliseconds 300}
  }
  if(Test-Path $dir){Write-Warning "Could not remove temporary directory: $dir"}
 }
}
