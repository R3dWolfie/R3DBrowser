# Builds the program and its installer. usage: windows\package.ps1 [-Deps FOLDER]
# Needs Rust, the Visual Studio C++ tools, Inno Setup, and the folder env.ps1 describes.
param([string]$Deps)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
if ($Deps) { . .\env.ps1 -Deps $Deps } else { . .\env.ps1 }
$gtk = Split-Path (Split-Path $env:PKG_CONFIG)
$webkit = $env:R3DBROWSER_WEBKIT
$version = (Select-String '^version = "(.+)"' Cargo.toml).Matches[0].Groups[1].Value

# Cargo reports progress on the error stream, which PowerShell would take for a failure.
cmd /c 'cargo build --release --locked 2>&1'
if ($LASTEXITCODE) { throw 'cargo build failed' }

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$dumpbin = & $vswhere -latest -products * -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -Last 1
if (-not $dumpbin) { throw 'dumpbin.exe not found: install the Visual Studio C++ tools' }

# Copies files, and every library they need that is in the same folder.
function Copy-WithLibraries([string[]]$Names, [string]$From, [string]$To) {
    New-Item -ItemType Directory -Force $To | Out-Null
    $todo = [System.Collections.Generic.Queue[string]]::new($Names)
    $seen = @{}
    while ($todo.Count) {
        $name = $todo.Dequeue()
        if ($seen[$name]) { continue }
        $seen[$name] = $true
        $file = Join-Path $From $name
        if (-not (Test-Path $file)) { continue } # One of Windows' own.
        Copy-Item $file $To
        & $dumpbin /nologo /dependents $file | Where-Object { $_ -match '^\s+(\S+\.dll)\s*$' } | ForEach-Object { $todo.Enqueue($Matches[1]) }
    }
}

$stage = Join-Path $PSScriptRoot 'target\package'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory $stage | Out-Null
Copy-Item target\release\R3DBrowser.exe $stage
Copy-Item installer\THIRD-PARTY.txt $stage

$needed = & $dumpbin /nologo /dependents target\release\R3DBrowser.exe | Where-Object { $_ -match '^\s+(\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() }
$loaders = 'lib\gdk-pixbuf-2.0\2.10.0'
Copy-WithLibraries $needed "$gtk\bin" $stage
if (Test-Path "$gtk\$loaders\loaders") {
    Copy-WithLibraries (Get-ChildItem "$gtk\$loaders\loaders" -Filter *.dll).Name "$gtk\$loaders\loaders" "$stage\$loaders\loaders"
    Copy-Item "$gtk\$loaders\loaders.cache" "$stage\$loaders" -ErrorAction SilentlyContinue
    $theirs = Get-ChildItem "$stage\$loaders\loaders" | ForEach-Object { & $dumpbin /nologo /dependents $_.FullName } | Where-Object { $_ -match '^\s+(\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() }
    Copy-WithLibraries ($needed + $theirs) "$gtk\bin" $stage
}
New-Item -ItemType Directory -Force "$stage\share\glib-2.0\schemas", "$stage\share\icons", "$stage\etc" | Out-Null
Copy-Item "$gtk\share\glib-2.0\schemas\gschemas.compiled" "$stage\share\glib-2.0\schemas"
Copy-Item -Recurse "$gtk\share\icons\Adwaita", "$gtk\share\icons\hicolor" "$stage\share\icons"
Copy-Item -Recurse "$gtk\etc\fonts" "$stage\etc"

# The last two are opened by name while running, so no file lists them as needed.
$programs = 'WebKit2.dll', 'WebKitWebProcess.exe', 'WebKitNetworkProcess.exe', 'WebKitGPUProcess.exe', 'libEGL.dll', 'libGLESv2.dll'
Copy-WithLibraries $programs $webkit "$stage\webkit"
Copy-Item -Recurse "$webkit\WebKit.resources" "$stage\webkit"
# GStreamer, which our WebKit plays video and sound with. Its libraries go beside GLib, which
# they are built against, and its plugins where it looks for them from there. The plugins are
# opened by name while running, as is the program that lists them.
$media = & $dumpbin /nologo /dependents "$webkit\WebKit2.dll" | Where-Object { $_ -match '^\s+(gst\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() }
Copy-WithLibraries $media "$gtk\bin" $stage
$plugins = 'lib\gstreamer-1.0'
if (Test-Path "$gtk\$plugins") {
    New-Item -ItemType Directory -Force "$stage\$plugins", "$stage\libexec\gstreamer-1.0" | Out-Null
    Copy-Item "$gtk\$plugins\*.dll" "$stage\$plugins"
    Copy-Item "$gtk\libexec\gstreamer-1.0\gst-plugin-scanner.exe" "$stage\libexec\gstreamer-1.0"
    $theirs = Get-ChildItem "$stage\$plugins\*.dll", "$stage\libexec\gstreamer-1.0\*.exe" | ForEach-Object { & $dumpbin /nologo /dependents $_.FullName } |
        Where-Object { $_ -match '^\s+(\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() } | Sort-Object -Unique
    Copy-WithLibraries $theirs "$gtk\bin" $stage
    $size = (Get-ChildItem "$stage\gst*.dll", "$stage\$plugins\*", "$stage\libexec\gstreamer-1.0\*" | Measure-Object Length -Sum).Sum
    Write-Host "GStreamer: $([math]::Round($size / 1MB, 1)) MB, with $((Get-ChildItem "$stage\$plugins").Count) plugins, before the installer compresses it"
}
# For GTK's libraries, on a computer without Microsoft's C++ runtime.
Copy-Item "$webkit\vcruntime140.dll", "$webkit\vcruntime140_1.dll", "$webkit\msvcp140.dll" $stage

$iscc = Get-ChildItem "$env:LOCALAPPDATA\Programs\Inno Setup *\ISCC.exe", "${env:ProgramFiles}\Inno Setup *\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup *\ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup not found: https://jrsoftware.org/isdl.php' }
& $iscc.FullName /Qp "/DVersion=$version" "/DStage=$stage" "/O$PSScriptRoot\target" installer\r3dbrowser.iss
if ($LASTEXITCODE) { throw 'Inno Setup failed' }
Get-Item "$PSScriptRoot\target\R3DBrowser-$version-windows-setup.exe" | Select-Object FullName, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
