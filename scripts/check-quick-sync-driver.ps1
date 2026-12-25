# Builds and runs host/src-tauri/native/qsv/test/driver_check.cpp on a Windows PC with an Intel GPU.
# Needs no compiler: Zig is unpacked into -Work, and nothing is installed. Delete the folder afterwards.
param(
    [string]$Work = (Join-Path $env:TEMP 'secpar-intel-check'),
    [string]$Ref = 'main',
    [string]$OldRef = 'v4.4.2',
    [switch]$BuildOnly
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = 'Tls12'
New-Item -ItemType Directory -Force $Work | Out-Null
$zig = Join-Path $Work 'zig-x86_64-windows-0.14.1/zig.exe'
if (!(Test-Path $zig)) {
    $zip = Join-Path $Work 'zig.zip'
    $build = (Invoke-RestMethod 'https://ziglang.org/download/index.json').'0.14.1'.'x86_64-windows'
    Invoke-WebRequest $build.tarball -OutFile $zip -UseBasicParsing
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $build.shasum) { throw 'Zig download is damaged' }
    Expand-Archive $zip $Work -Force
}
$commit = '778a66d6c6537f08eabb91955dbbf1bce3812894' # libvpl, as in encoder-deps.lock.json
$vpl = Join-Path $Work "libvpl-$commit"
if (!(Test-Path $vpl)) {
    Invoke-WebRequest "https://codeload.github.com/intel/libvpl/zip/$commit" -OutFile "$Work/vpl.zip" -UseBasicParsing
    Expand-Archive "$Work/vpl.zip" $Work -Force
}
$raw = 'https://raw.githubusercontent.com/modnite/Secpar'
$bridge = 'host/src-tauri/native/qsv/bridge.cpp'
Invoke-WebRequest "$raw/$Ref/host/src-tauri/native/qsv/test/driver_check.cpp" -OutFile "$Work/check.cpp" -UseBasicParsing
Invoke-WebRequest "$raw/$Ref/$bridge" -OutFile "$Work/new.cpp" -UseBasicParsing
Invoke-WebRequest "$raw/$OldRef/$bridge" -OutFile "$Work/old.cpp" -UseBasicParsing
$src = Join-Path $vpl 'libvpl/src'
$sources = @(Get-ChildItem "$src/*.cpp", "$src/mfx_config_interface/*.cpp", "$src/windows/*.cpp" | ForEach-Object FullName)
foreach ($version in 'new', 'old') {
    $flags = @('c++', '-target', 'x86_64-windows-gnu', '-std=c++17', '-O2', '-w', '-DONEVPL_EXPERIMENTAL', "-DBRIDGE=<$version.cpp>",
        "-I$Work", "-I$vpl/api", "-I$vpl/libvpl", "-I$src")
    if ($version -eq 'old') { $flags += '-DOLD' }
    & $zig @flags "$Work/check.cpp" @sources -o "$Work/check-$version.exe" -ld3d11 -ldxgi -ldxguid -lole32 -luuid -lcfgmgr32 -ladvapi32
    if ($LASTEXITCODE) { throw "The $version version does not build" }
}
if ($BuildOnly) { return }
# In turn, so that whatever else the PC does hits both alike.
foreach ($turn in 1..4) {
    foreach ($version in $(if ($turn % 2) { 'old', 'new' } else { 'new', 'old' })) {
        "== $version, run $turn"
        & "$Work/check-$version.exe" versus
    }
}
foreach ($version in 'old', 'new') { "== $version"; & "$Work/check-$version.exe" quality; & "$Work/check-$version.exe" bridge }
'== repairs'
& "$Work/check-new.exe" band
# HEVC first. Each in its own process, as one of them hung the driver of an 8th generation chip.
foreach ($one in 0..7) { & "$Work/check-new.exe" refs $one }
