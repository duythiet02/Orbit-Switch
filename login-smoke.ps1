param([string]$Build='release')
$ErrorActionPreference='Stop'
$dir=Join-Path $env:TEMP ('opencode\orbit-login-test-'+[guid]::NewGuid())
[void][IO.Directory]::CreateDirectory((Join-Path $dir 'Google\Chrome\User Data\Default'))
[void][IO.Directory]::CreateDirectory((Join-Path $dir 'agy\bin'))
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
$start.EnvironmentVariables['LOCALAPPDATA']=$dir
$p=$null
try {
 $p=[Diagnostics.Process]::Start($start)
 if(!$p.WaitForExit(10000)){throw 'Helper did not exit'}
 if(!(Test-Path (Join-Path $dir 'test.txt'))){throw 'Test CLI did not start'}
 'Isolated login helper OK'
} finally {
 if($p -and !$p.HasExited){$p.Kill()}
 if(Test-Path $dir){Remove-Item -Path $dir -Recurse -Force -ErrorAction SilentlyContinue}
}
