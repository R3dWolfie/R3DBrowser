# Makes the profile WebKit is compiled by: has a browser with a training build of WebKit do what
# browsers do, and puts together what it counted (docs/WINDOWS-WEBKIT.md, section 3, "The profile").
# Takes half an hour on a desktop that nobody uses meanwhile, as it presses keys.
# usage: powershell -ExecutionPolicy Bypass -File train.ps1 -Browser ...\R3DBrowser.exe -Tool ...\llvm-profdata.exe -Out webkit.profdata
param(
  [Parameter(Mandatory)][string]$Browser,
  [Parameter(Mandatory)][string]$Tool,
  [Parameter(Mandatory)][string]$Out,
  # Where Speedometer 3.1 and JetStream 2.2 are, each with the seconds it is given.
  [string]$Speedometer = 'https://browserbench.org/Speedometer3.1/?startAutomatically=true', [int]$SpeedometerSeconds = 240,
  [string]$JetStream = 'https://browserbench.org/JetStream2.2/?report=true', [int]$JetStreamSeconds = 420
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Kernel {
  [DllImport("kernel32")] public static extern IntPtr OpenProcess(int rights, bool inherit, int id);
  [DllImport("kernel32")] public static extern IntPtr GetModuleHandle(string name);
  [DllImport("kernel32")] public static extern IntPtr GetProcAddress(IntPtr module, string name);
  [DllImport("kernel32")] public static extern IntPtr CreateRemoteThread(IntPtr process, IntPtr security, UIntPtr stack, IntPtr start, IntPtr argument, int flags, IntPtr id);
}
'@
$parts = 'WebKitWebProcess', 'WebKitNetworkProcess', 'WebKitGPUProcess'
$exit = [Kernel]::GetProcAddress([Kernel]::GetModuleHandle('kernel32.dll'), 'ExitProcess')
# The one folder in which a page's process may write (windows/src/webkit/sandbox.rs).
$counted = "$env:LOCALAPPDATA\Packages\R3DBrowser.Page\AC\counted"
Remove-Item $counted -Recurse -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $counted | Out-Null
$env:LLVM_PROFILE_FILE = "$counted\%m-%p.profraw"

function Use-Page([string]$Address, [int]$Seconds, [int]$Scrolls) {
  Start-Process $Browser "`"$Address`""
  Start-Sleep $Seconds
  foreach ($n in 1..$Scrolls) {
    if (-not $Scrolls) { break }
    [System.Windows.Forms.SendKeys]::SendWait($(if ($n % 6) { '{PGDN}' } else { '{PGUP}' }))
    Start-Sleep -Milliseconds 900
  }
  # A process writes down what it counted when it ends by itself. The browser would only stop it.
  Get-Process $parts -ErrorAction SilentlyContinue | Sort-Object { $parts.IndexOf($_.Name) } | ForEach-Object {
    $process = [Kernel]::OpenProcess(0x1FFFFF, $false, $_.Id)
    [Kernel]::CreateRemoteThread($process, [IntPtr]::Zero, [UIntPtr]::Zero, $exit, [IntPtr]::Zero, 0, [IntPtr]::Zero) | Out-Null
    if (-not $_.WaitForExit(60000)) { "$($_.Name) did not end" }
  }
  Get-Process ([IO.Path]::GetFileNameWithoutExtension($Browser)) -ErrorAction SilentlyContinue | Stop-Process -Force
  Start-Sleep 2
  Get-Process $parts -ErrorAction SilentlyContinue | Stop-Process -Force
  $files = Get-ChildItem $counted
  "$Address`: $($files.Count) files, $([int](($files | Measure-Object Length -Sum).Sum / 1MB)) MB"
}

Use-Page $Speedometer $SpeedometerSeconds 0
Use-Page $JetStream $JetStreamSeconds 0
@(
  'https://en.wikipedia.org/wiki/Web_browser', 'https://github.com/WebKit/WebKit', 'https://www.bbc.com/news',
  'https://duckduckgo.com/?q=weather', 'https://www.youtube.com/watch?v=aqz-KE-bpKQ', 'https://developer.mozilla.org/en-US/docs/Web/CSS',
  'https://www.reddit.com/r/linux/', 'https://www.openstreetmap.org/#map=13/51.5/-0.12', 'https://news.ycombinator.com/', 'https://www.theguardian.com/international'
) | ForEach-Object { Use-Page $_ 25 18 }
& $Tool merge -sparse -o $Out (Get-ChildItem $counted -Filter *.profraw | Where-Object Length).FullName
if ($LASTEXITCODE) { throw 'the counts could not be put together' }
& $Tool show $Out | Select-Object -Last 6
"$Out`: $([int]((Get-Item $Out).Length / 1MB)) MB, sha256 $((Get-FileHash $Out -Algorithm SHA256).Hash.ToLower())"
Remove-Item $counted -Recurse
