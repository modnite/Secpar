# Builds and runs host/src-tauri/native/qsv/test/driver_check.cpp on a Windows PC with an Intel GPU.
# Needs no compiler: Zig is unpacked into -Work, and nothing is installed. Delete the folder afterwards.
# The results go to a file in -Work, named at the end. A test that hangs is stopped and the rest go on.
param(
    [string]$Work = (Join-Path $env:TEMP 'secpar-intel-check'),
    [string]$Ref = 'main',
    [string]$NewRef = $Ref,
    [string]$OldRef = 'v4.4.2',
    [switch]$BuildOnly
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = 'Tls12'
New-Item -ItemType Directory -Force $Work | Out-Null
$stamp = Get-Date -Format 'HHmmss'
$run = Join-Path $Work "run-$stamp" # its own, as a program that hung keeps its file
New-Item -ItemType Directory -Force $run | Out-Null
$result = Join-Path $Work "result-$stamp.txt"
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
Invoke-WebRequest "$raw/$Ref/host/src-tauri/native/qsv/test/driver_check.cpp" -OutFile "$run/check.cpp" -UseBasicParsing
Invoke-WebRequest "$raw/$NewRef/$bridge" -OutFile "$run/new.cpp" -UseBasicParsing
Invoke-WebRequest "$raw/$OldRef/$bridge" -OutFile "$run/old.cpp" -UseBasicParsing
$src = Join-Path $vpl 'libvpl/src'
"Building, about 5 minutes. Nothing is measured yet."
$sources = @(Get-ChildItem "$src/*.cpp", "$src/mfx_config_interface/*.cpp", "$src/windows/*.cpp" | ForEach-Object FullName)
foreach ($version in 'new', 'old') {
    $flags = @('c++', '-target', 'x86_64-windows-gnu', '-std=c++17', '-O2', '-w', '-DONEVPL_EXPERIMENTAL', "-DBRIDGE=<$version.cpp>",
        "-I$run", "-I$vpl/api", "-I$vpl/libvpl", "-I$src")
    if ($version -eq 'old') { $flags += '-DOLD' }
    & $zig @flags "$run/check.cpp" @sources -o "$run/check-$version.exe" -ld3d11 -ldxgi -ldxguid -lole32 -luuid -lcfgmgr32 -ladvapi32
    if ($LASTEXITCODE) { throw "The $version version does not build" }
}
if ($BuildOnly) { return }
$tests = @()
# In turn, so that whatever else the PC does hits both alike.
foreach ($turn in 1..3) { foreach ($version in $(if ($turn % 2) { 'old', 'new' } else { 'new', 'old' })) { $tests += ,@($version, 'versus') } }
$tests += @(@('old', 'quality'), @('new', 'quality'), @('new', 'variants'), @('new', 'bridge'), @('new', 'band'))
# HEVC first. Each in its own process, as one of them hung the driver of an 8th generation chip.
foreach ($one in 2, 3, 6, 7) { $tests += ,@('new', "refs $one") }
$power = Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1
"New $NewRef, old $OldRef, battery status $($power.BatteryStatus) (2 is mains), $(powercfg /getactivescheme)" | Out-File $result -Encoding utf8
$n = 0
foreach ($test in $tests) {
    $n++
    "$(Get-Date -Format HH:mm:ss)  test $n of $($tests.Count): $($test[0]) $($test[1])"
    $out = Join-Path $run "out-$n.txt"
    $p = Start-Process "$run/check-$($test[0]).exe" $test[1] -PassThru -NoNewWindow -RedirectStandardOutput $out
    $limit = if ($test[1] -like 'refs*') { 45 } else { 270 }
    $note = ''
    if (!$p.WaitForExit($limit * 1000)) { $note = "stopped after $limit s"; "  $note"; try { $p.Kill() } catch {} }
    "== $($test[0]) $($test[1]) $note" | Out-File $result -Encoding utf8 -Append
    Get-Content $out -ErrorAction SilentlyContinue | Where-Object { $_ -notmatch '^GPU Microsoft' } | Out-File $result -Encoding utf8 -Append
}
""
"Finished. The results are in $result"
