# Downloads GTK and WebKit as webkit-build.txt names them, and GStreamer as gstreamer-build.txt
# does, checks them, and unpacks them where env.ps1 looks: GStreamer into GTK's folder, as it was
# built to be. usage: windows\fetch.ps1 [-Deps FOLDER] [-Downloads FOLDER]
# A download that is already in the second folder is checked and used again.
param(
    [string]$Deps = (Join-Path (Split-Path (Split-Path $PSScriptRoot)) 'R3DBrowser-deps'),
    [string]$Downloads = (Join-Path $Deps 'downloads')
)
$ErrorActionPreference = 'Stop'
$lines = Get-Content (Join-Path $PSScriptRoot 'webkit-build.txt')
$addresses = @($lines | ForEach-Object { if ($_ -match '^(address|GTK)\s+(\S+)') { $Matches[2] } })
$sums = @($lines | ForEach-Object { if ($_ -match '^sha256\s+([0-9a-f]{64})') { $Matches[1] } })
if ($addresses.Count -ne 2 -or $sums.Count -ne 2) { throw 'webkit-build.txt should name two downloads, each with its sha256' }
$gstreamer = $null
$gstreamerSum = $null
foreach ($line in Get-Content (Join-Path $PSScriptRoot 'gstreamer-build.txt')) {
    if ($line -match '^address\s+(\S+)') { $gstreamer = $Matches[1] }
    # The checksum after the address: the one before it is of a source.
    elseif ($gstreamer -and -not $gstreamerSum -and $line -match '^sha256\s+([0-9a-f]{64})') { $gstreamerSum = $Matches[1] }
}
if (-not $gstreamerSum) { throw 'gstreamer-build.txt should name one download, with its sha256' }

New-Item -ItemType Directory -Force $Deps, $Downloads | Out-Null
$parts = @(
    @{ Name = 'webkit'; Address = $addresses[0]; Sum = $sums[0] },
    @{ Name = 'gtk'; Address = $addresses[1]; Sum = $sums[1] },
    # After GTK, and over it.
    @{ Name = 'gstreamer'; Into = 'gtk'; Address = $gstreamer; Sum = $gstreamerSum }
)
foreach ($part in $parts) {
    $zip = Join-Path $Downloads "$($part.Name)-$($part.Sum.Substring(0, 12)).zip"
    $right = { (Test-Path $zip) -and (Get-FileHash $zip -Algorithm SHA256).Hash -eq $part.Sum }
    if (-not (& $right)) {
        Write-Host "Downloading $($part.Address)"
        curl.exe -fL --proto '=https' --retry 3 -o $zip $part.Address
        if ($LASTEXITCODE) { throw "could not download $($part.Address)" }
        # Whatever was downloaded, only the file webkit-build.txt describes is ever unpacked.
        if (-not (& $right)) { throw "$($part.Address) is not the file webkit-build.txt describes" }
    }
    if ($part.Into) { $folder = Join-Path $Deps $part.Into }
    else {
        $folder = Join-Path $Deps $part.Name
        if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
        New-Item -ItemType Directory $folder | Out-Null
    }
    # Without the debugging symbols, which are most of both and go into no installer.
    tar.exe -xf $zip -C $folder --exclude '*.pdb'
    if ($LASTEXITCODE) { throw "could not unpack $zip" }
}
Write-Host "GTK with GStreamer, and WebKit, are in $Deps"
