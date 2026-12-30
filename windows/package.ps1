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
# opened by name while running, as is the program that lists them, so no file names them as
# needed. Only these are shipped, of the ones gstreamer-windows.yml builds: what a page process
# loads to play a video (see video_plays and media_source_plays), and what other sites need of
# the same kind: MP4, AV1, VP8, AAC through Windows, H.264 through the graphics card; and what Web
# Audio takes sounds apart with (gio, interleave) and finds them in (WAV, Ogg, Vorbis). And what a
# camera (mediafoundation), a microphone (wasapi2) and MediaRecorder run through: jpeg, jpegformat,
# audiorate, videorate, encoding, transcode. Not the two that only make test pictures and test sound.
$wanted = 'app', 'audioconvert', 'audiofx', 'audioparsers', 'audiorate', 'audioresample', 'autodetect', 'coreelements', 'd3d11', 'dav1d', 'encoding', 'gio',
    'interleave', 'isomp4', 'jpeg', 'jpegformat', 'matroska', 'mediafoundation', 'ogg', 'opus', 'opusparse', 'pbtypes', 'playback', 'transcode',
    'typefindfunctions', 'videoconvertscale', 'videoparsersbad', 'videorate', 'volume', 'vorbis', 'vpx', 'wasapi2', 'wavparse'
$media = & $dumpbin /nologo /dependents "$webkit\WebKit2.dll" | Where-Object { $_ -match '^\s+(gst\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() }
Copy-WithLibraries $media "$gtk\bin" $stage
$plugins = 'lib\gstreamer-1.0'
if ($media) {
    New-Item -ItemType Directory -Force "$stage\$plugins", "$stage\libexec\gstreamer-1.0" | Out-Null
    foreach ($plugin in $wanted) {
        if (-not (Test-Path "$gtk\$plugins\gst$plugin.dll")) { throw "GStreamer's plugin $plugin is missing from $gtk\$plugins" }
        Copy-Item "$gtk\$plugins\gst$plugin.dll" "$stage\$plugins"
    }
    Copy-Item "$gtk\libexec\gstreamer-1.0\gst-plugin-scanner.exe" "$stage\libexec\gstreamer-1.0"
    $theirs = Get-ChildItem "$stage\$plugins\*.dll", "$stage\libexec\gstreamer-1.0\*.exe" | ForEach-Object { & $dumpbin /nologo /dependents $_.FullName } |
        Where-Object { $_ -match '^\s+(\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() } | Sort-Object -Unique
    Copy-WithLibraries $theirs "$gtk\bin" $stage

    # What is staged must be enough by itself: GStreamer's own tool, run from the staged folder
    # with nothing else to find libraries in, has to load every plugin and know every element
    # that WebKit asks for by name or that a common format needs. It is not shipped.
    $elements = 'playbin3', 'decodebin3', 'uridecodebin3', 'parsebin', 'appsrc', 'appsink', 'queue', 'queue2', 'multiqueue', 'identity',
        'capsfilter', 'typefind', 'fakesink', 'concat', 'clocksync', 'audioconvert', 'audioresample', 'volume', 'scaletempo', 'autoaudiosink',
        'wasapi2sink', 'videoconvert', 'videoscale', 'matroskademux', 'qtdemux', 'vp9parse', 'av1parse', 'h264parse', 'opusparse', 'aacparse',
        'vp8dec', 'vp9dec', 'dav1ddec', 'opusdec', 'giostreamsrc', 'deinterleave', 'wavparse', 'oggdemux', 'vorbisdec',
        'valve', 'videorate', 'audiorate', 'jpegparse', 'jpegdec', 'vp8enc', 'vp9enc', 'opusenc', 'vorbisenc', 'webmmux', 'encodebin2', 'urisourcebin', 'transcodebin',
        'uritranscodebin', 'wasapi2src'
    Copy-Item "$gtk\bin\gst-inspect-1.0.exe" $stage
    $kept = $env:PATH, $env:GST_PLUGIN_SYSTEM_PATH_1_0, $env:GST_REGISTRY_1_0, $env:GST_PLUGIN_PATH_1_0, $env:GST_PLUGIN_PATH
    try {
        $env:PATH = "$stage;$env:SystemRoot\System32"
        $env:GST_PLUGIN_SYSTEM_PATH_1_0 = "$stage\$plugins"
        $env:GST_REGISTRY_1_0 = Join-Path $PSScriptRoot 'target\package-plugins.bin'
        Remove-Item Env:GST_PLUGIN_PATH_1_0, Env:GST_PLUGIN_PATH, $env:GST_REGISTRY_1_0 -ErrorAction Ignore
        $missing = @(foreach ($plugin in $wanted) { cmd /c "`"$stage\gst-inspect-1.0.exe`" --plugin $plugin >nul 2>&1"; if ($LASTEXITCODE) { "the plugin $plugin" } })
        $missing += @(foreach ($element in $elements) { cmd /c "`"$stage\gst-inspect-1.0.exe`" --exists $element >nul 2>&1"; if ($LASTEXITCODE) { "the element $element" } })
    } finally {
        $env:PATH, $env:GST_PLUGIN_SYSTEM_PATH_1_0, $env:GST_REGISTRY_1_0, $env:GST_PLUGIN_PATH_1_0, $env:GST_PLUGIN_PATH = $kept
        Remove-Item "$stage\gst-inspect-1.0.exe"
    }
    if ($missing) { throw "The staged GStreamer lacks $($missing -join ', ')" }

    $size = (Get-ChildItem "$stage\gst*.dll", "$stage\$plugins\*", "$stage\libexec\gstreamer-1.0\*" | Measure-Object Length -Sum).Sum
    Write-Host "GStreamer: $([math]::Round($size / 1MB, 1)) MB in $((Get-ChildItem "$stage\gst*.dll").Count) libraries and $((Get-ChildItem "$stage\$plugins").Count) plugins, all of which load, before the installer compresses it"
}
# For GTK's libraries, on a computer without Microsoft's C++ runtime.
Copy-Item "$webkit\vcruntime140.dll", "$webkit\vcruntime140_1.dll", "$webkit\msvcp140.dll" $stage

$iscc = Get-ChildItem "$env:LOCALAPPDATA\Programs\Inno Setup *\ISCC.exe", "${env:ProgramFiles}\Inno Setup *\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup *\ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup not found: https://jrsoftware.org/isdl.php' }
& $iscc.FullName /Qp "/DVersion=$version" "/DStage=$stage" "/O$PSScriptRoot\target" installer\r3dbrowser.iss
if ($LASTEXITCODE) { throw 'Inno Setup failed' }
Get-Item "$PSScriptRoot\target\R3DBrowser-$version-windows-setup.exe" | Select-Object FullName, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
