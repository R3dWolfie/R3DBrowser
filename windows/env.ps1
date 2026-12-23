# Points a build at the GTK and WebKit folders. usage: . windows\env.ps1 [-Deps FOLDER]
# The folder holds gtk\ (gvsbuild's GTK4 zip, with our GStreamer unpacked over it) and webkit\
# (see webkit-build.txt), unpacked. fetch.ps1 makes it.
param([string]$Deps = (Join-Path (Split-Path (Split-Path $PSScriptRoot)) 'R3DBrowser-deps'))
$env:R3DBROWSER_WEBKIT = Join-Path $Deps 'webkit\bin'
$env:R3DBROWSER_GSTREAMER = Join-Path $Deps 'gtk\lib\gstreamer-1.0'
$env:PKG_CONFIG = Join-Path $Deps 'gtk\bin\pkg-config.exe'
$env:PKG_CONFIG_PATH = Join-Path $Deps 'gtk\lib\pkgconfig'
$env:LIB = (Join-Path $Deps 'gtk\lib') + ';' + $env:LIB
$env:PATH = (Join-Path $Deps 'gtk\bin') + ';' + (Join-Path $env:USERPROFILE '.cargo\bin') + ';' + $env:PATH
