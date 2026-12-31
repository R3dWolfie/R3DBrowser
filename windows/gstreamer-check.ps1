# Tries a GStreamer built as gstreamer-build.txt says. usage: windows\gstreamer-check.ps1 -Root FOLDER
# FOLDER is the GTK bundle with the GStreamer zip unpacked over it. Says what it finds, and fails
# when something every PC must have is missing or does not decode. What depends on the PC (H.264
# through the graphics card, AAC through Windows, a sound device) is tried and reported only.
param(
    [Parameter(Mandatory)][string]$Root,
    [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) 'gstreamer-check')
)
$ErrorActionPreference = 'Stop'
if (Test-Path $Work) { Remove-Item -Recurse -Force $Work }
New-Item -ItemType Directory $Work | Out-Null
$env:PATH = (Join-Path $Root 'bin') + ';' + $env:PATH
# A registry of its own, so that nothing another GStreamer on this PC found is believed.
$env:GST_REGISTRY = Join-Path $Work 'registry.bin'
# No plugin folders named: it has to find its plugins from where its own library is, as it will
# beside the browser.
Remove-Item Env:GST_PLUGIN_SYSTEM_PATH, Env:GST_PLUGIN_PATH -ErrorAction Ignore
# gst-launch reads a backslash as an escape.
$w = $Work -replace '\\', '/'
$av1 = (Join-Path $PSScriptRoot 'gstreamer-test-av1.mp4') -replace '\\', '/'

$report = [System.Collections.Generic.List[string]]::new()
$failed = [System.Collections.Generic.List[string]]::new()
function Say([string]$Line) { $report.Add($Line); Write-Host $Line }
function Fail([string]$Line) { $failed.Add($Line); Say "FAILED: $Line" }

# GStreamer's tools write warnings to the error stream, which PowerShell would take for a failure.
function Tool([string]$Line) {
    $out = cmd /c "$Line 2>&1"
    @{ Ok = ($LASTEXITCODE -eq 0); Text = (@($out) -join "`n") }
}
function Has([string]$Element) { (Tool "gst-inspect-1.0.exe --exists $Element").Ok }
function Launch([string]$Pipeline) { Tool "gst-launch-1.0.exe -q $Pipeline" }
function Size([string]$Name) {
    $file = Join-Path $Work $Name
    if (Test-Path $file) { (Get-Item $file).Length } else { 0 }
}
function LastLines([string]$Text) { (($Text -split "`n" | Where-Object { $_.Trim() } | Select-Object -Last 3) -join ' / ') }

$version = (Tool 'gst-inspect-1.0.exe --version').Text
Say ($version -split "`n" | Where-Object { $_ -match '^GStreamer' } | Select-Object -First 1)

# 1. Every element WebKit asks for by name or looks up by format for YouTube, and the test sources.
$required = 'appsrc', 'appsink', 'queue', 'queue2', 'multiqueue', 'identity', 'capsfilter', 'typefind',
    'concat', 'clocksync', 'fakesink', 'filesrc', 'playbin', 'playbin3', 'decodebin', 'decodebin3',
    'parsebin', 'uridecodebin', 'audioconvert', 'audioresample', 'volume', 'scaletempo',
    'autoaudiosink', 'wasapi2sink', 'videoconvert', 'videoscale', 'matroskademux', 'qtdemux',
    'vp9parse', 'av1parse', 'h264parse', 'opusparse', 'aacparse', 'vp8dec', 'vp9dec', 'dav1ddec',
    'opusdec', 'giostreamsrc', 'interleave', 'deinterleave', 'wavparse', 'oggdemux', 'vorbisdec', 'mpegaudioparse',
    'videotestsrc', 'audiotestsrc', 'vp9enc', 'opusenc', 'webmmux',
    # For cameras, microphones and MediaRecorder.
    'valve', 'videorate', 'audiorate', 'jpegparse', 'jpegdec', 'vp8enc', 'vorbisenc', 'encodebin2', 'urisourcebin', 'transcodebin', 'uritranscodebin'
$missing = @($required | Where-Object { -not (Has $_) })
if ($missing) { Fail "elements missing: $($missing -join ', ')" } else { Say "Required elements: all $($required.Count) found" }
foreach ($plugin in 'gstd3d11.dll', 'gstmediafoundation.dll', 'gstwasapi2.dll', 'gstdav1d.dll') {
    if (-not (Test-Path (Join-Path $Root "lib\gstreamer-1.0\$plugin"))) { Fail "the plugin file $plugin is missing" }
}

# 2. Everything it finds, and under which licence. Nothing GPL may be among it.
$listing = (Tool 'gst-inspect-1.0.exe').Text
Write-Host $listing
$plugins = @($listing -split "`n" | ForEach-Object { if ($_ -match '^(\w+):\s') { $Matches[1] } } | Sort-Object -Unique |
    Where-Object { $_ -ne 'staticelements' }) # The pipeline and the bin, which are in the library itself.
$licences = foreach ($plugin in $plugins) {
    $licence = 'unknown'
    if ((Tool "gst-inspect-1.0.exe --plugin $plugin").Text -match '(?m)^\s*License\s+(.+?)\s*$') { $licence = $Matches[1] }
    if ($licence -notin 'LGPL', 'MIT/X11', 'BSD', 'MPL') { Fail "the plugin $plugin has the licence $licence" }
    "$plugin ($licence)"
}
Say "Plugins ($($plugins.Count)): $($licences -join ', ')"
$refused = (Tool 'gst-inspect-1.0.exe --print-blacklist').Text
Say "Plugins that would not load: $(LastLines $refused)"

# 3. VP9 and Opus in WebM, made here: 50 pictures of 320 by 180 and two seconds of sound.
$picture = 320 * 180 * 3 / 2
$made = Launch "videotestsrc num-buffers=50 ! video/x-raw,width=320,height=180,framerate=25/1 ! vp9enc deadline=1 cpu-used=8 ! queue ! webmmux name=m ! filesink location=$w/vp9-opus.webm audiotestsrc num-buffers=100 samplesperbuffer=960 ! audio/x-raw,rate=48000,channels=2 ! audioconvert ! opusenc ! queue ! m."
if (-not $made.Ok) { Fail "could not make a VP9 and Opus file: $(LastLines $made.Text)" }
else {
    $run = Launch "filesrc location=$w/vp9-opus.webm ! matroskademux name=d d.video_0 ! queue ! vp9parse ! vp9dec ! videoconvert ! video/x-raw,format=I420 ! filesink location=$w/vp9.yuv d.audio_0 ! queue ! opusparse ! opusdec ! audioconvert ! audio/x-raw,format=S16LE ! filesink location=$w/opus.pcm"
    $pictures = (Size 'vp9.yuv') / $picture
    $sound = Size 'opus.pcm'
    if ($run.Ok -and $pictures -eq 50 -and $sound -ge 300000) { Say "VP9 + Opus in WebM ($(Size 'vp9-opus.webm') bytes, made here): decoded 50 of 50 pictures and $sound bytes of sound" }
    else { Fail "VP9 + Opus: $pictures of 50 pictures, $sound bytes of sound: $(LastLines $run.Text)" }
    # And as a player does it: finding the format and choosing the decoders by itself.
    $run = Launch "filesrc location=$w/vp9-opus.webm ! decodebin name=d d. ! queue ! videoconvert ! fakesink d. ! queue ! audioconvert ! fakesink"
    if ($run.Ok) { Say 'VP9 + Opus through decodebin: played to the end' } else { Fail "VP9 + Opus through decodebin: $(LastLines $run.Text)" }
}

# And a recording as MediaRecorder makes it, of a camera that gives JPEG pictures.
if (Has 'jpegenc') {
    $run = Launch "videotestsrc num-buffers=50 ! video/x-raw,width=320,height=180,framerate=25/1 ! jpegenc ! image/jpeg,width=320,height=180,framerate=25/1 ! decodebin3 ! videoconvert ! videorate ! video/x-raw,format=I420,framerate=25/1 ! filesink location=$w/jpeg.yuv"
    $pictures = (Size 'jpeg.yuv') / $picture
    if ($run.Ok -and $pictures -ge 49) { Say "JPEG pictures of a camera: decoded $pictures of 50" } else { Fail "JPEG pictures of a camera: $pictures of 50: $(LastLines $run.Text)" }
}
$run = Launch "uritranscodebin source-uri=file:///$w/vp9-opus.webm dest-uri=file:///$w/recording.webm profile=video/webm:video/x-vp8:audio/x-opus"
if ($run.Ok -and (Size 'recording.webm') -gt 1000) { Say "VP8 + Opus through uritranscodebin: $(Size 'recording.webm') bytes" } else { Fail "VP8 + Opus through uritranscodebin: $(LastLines $run.Text)" }

# 4. AV1 in MP4. No AV1 encoder is built, so the file was made once with ffmpeg and is kept here.
$run = Launch "filesrc location=$av1 ! qtdemux ! av1parse ! dav1ddec ! videoconvert ! video/x-raw,format=I420 ! filesink location=$w/av1.yuv"
$pictures = (Size 'av1.yuv') / $picture
if ($run.Ok -and $pictures -eq 25) { Say 'AV1 in MP4 (gstreamer-test-av1.mp4): decoded 25 of 25 pictures' }
else { Fail "AV1: $pictures of 25 pictures: $(LastLines $run.Text)" }

# 5. The sounds of games, as Web Audio decodes them: Vorbis in Ogg and plain WAV, made here where
# the encoder is there, and taken apart into their two channels.
foreach ($sound in @(@('Vorbis in Ogg', 'vorbisenc', 'vorbisenc ! oggmux', 'tone.ogg'), @('WAV', 'wavenc', 'wavenc', 'tone.wav'))) {
    $name, $encoder, $make, $file = $sound
    if (-not (Has $encoder)) { Say "${name}: not tried, there is no $encoder to make a file with"; continue }
    $made = Launch "audiotestsrc num-buffers=50 samplesperbuffer=882 ! audio/x-raw,rate=44100,channels=2 ! audioconvert ! $make ! filesink location=$w/$file"
    if (-not $made.Ok) { Fail "could not make $name`: $(LastLines $made.Text)"; continue }
    $run = Launch "filesrc location=$w/$file ! decodebin ! audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved,rate=44100 ! deinterleave name=d d.src_0 ! queue ! filesink location=$w/left.pcm d.src_1 ! queue ! filesink location=$w/right.pcm"
    # One second of 44100 samples of 4 bytes, a little more or less where the format cuts it.
    if ($run.Ok -and (Size 'left.pcm') -ge 170000 -and (Size 'left.pcm') -eq (Size 'right.pcm')) { Say "${name}: decoded into two channels of $(Size 'left.pcm') bytes" }
    else { Fail "${name}: $(Size 'left.pcm') and $(Size 'right.pcm') bytes: $(LastLines $run.Text)" }
}

# 6. What depends on the PC. Reported, never an error.
$there = foreach ($element in 'd3d11h264dec', 'd3d11vp9dec', 'd3d11av1dec', 'd3d11videosink', 'mfaacdec', 'mfmp3dec', 'mfh264enc', 'mfaacenc') {
    "$element $(if (Has $element) { 'yes' } else { 'no' })"
}
Say "Depends on this PC: $($there -join ', ')"
# Built without d3d11-wgc, or on a Windows that cannot, it knows no windows and would take the main screen for one.
if (Has 'd3d11screencapturesrc') {
    if ((Tool 'gst-inspect-1.0.exe d3d11screencapturesrc').Text -match 'window-handle') { Say 'A single window can be captured' }
    else { Fail 'd3d11screencapturesrc cannot capture a single window' }
} else { Say 'A single window: not tried, this PC offers no d3d11screencapturesrc' }
if ((Has 'mfh264enc') -and (Has 'mfaacenc')) {
    $made = Launch "videotestsrc num-buffers=50 ! video/x-raw,width=320,height=180,framerate=25/1 ! videoconvert ! mfh264enc ! h264parse ! queue ! mp4mux name=m ! filesink location=$w/h264-aac.mp4 audiotestsrc num-buffers=100 samplesperbuffer=960 ! audio/x-raw,rate=48000,channels=2 ! audioconvert ! mfaacenc ! aacparse ! queue ! m."
    if (-not $made.Ok) { Say "H.264 + AAC: Windows could not make a test file: $(LastLines $made.Text)" }
    else {
        if (Has 'd3d11h264dec') {
            $run = Launch "filesrc location=$w/h264-aac.mp4 ! qtdemux ! h264parse ! d3d11h264dec ! d3d11download ! videoconvert ! video/x-raw,format=I420 ! filesink location=$w/h264.yuv"
            Say "H.264 through the graphics card: $(if ($run.Ok) { 'decoded' } else { 'failed' }) $((Size 'h264.yuv') / $picture) of 50 pictures $(LastLines $run.Text)"
        } else { Say 'H.264 through the graphics card: not tried, this PC offers no d3d11h264dec' }
        if (Has 'mfaacdec') {
            $run = Launch "filesrc location=$w/h264-aac.mp4 ! qtdemux name=d d.audio_0 ! queue ! aacparse ! mfaacdec ! audioconvert ! audio/x-raw,format=S16LE ! filesink location=$w/aac.pcm"
            Say "AAC through Windows: $(if ($run.Ok) { 'decoded' } else { 'failed' }) $(Size 'aac.pcm') bytes of sound $(LastLines $run.Text)"
        } else { Say 'AAC through Windows: not tried, this PC offers no mfaacdec' }
    }
} else { Say 'H.264 + AAC: not tried, Windows offers no encoders here to make a test file with' }
$run = Launch 'audiotestsrc num-buffers=50 volume=0 ! audioconvert ! audioresample ! autoaudiosink'
Say "Sound output (autoaudiosink): $(if ($run.Ok) { 'played' } else { 'failed' }) $(LastLines $run.Text)"

if ($env:GITHUB_STEP_SUMMARY) { ($report | ForEach-Object { "- $_" }) -join "`n" | Add-Content $env:GITHUB_STEP_SUMMARY }
if ($failed) { throw "GStreamer check failed: $($failed -join '; ')" }
