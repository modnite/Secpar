param(
    [string]$DesktopTarget = "",
    [string]$HostTarget = "",
    [string]$Features = "ffmpeg,gpu-isolation",
    [string]$EncoderDepsCacheRoot = "",
    [string]$BundleConfig = "",
    [string]$ViiperDir = "D:/Secpar-CI/s4/viiper"
)
$ErrorActionPreference = 'Stop'
$Features=($Features -split '[,\s]+' | Where-Object {$_}) -join ','
$repo = Split-Path $PSScriptRoot -Parent
if (!$DesktopTarget) { $DesktopTarget = Join-Path $repo 'desktop/target' }
if (!$HostTarget) { $HostTarget = Join-Path $repo 'host/src-tauri/target' }
$DesktopTarget = [IO.Path]::GetFullPath($DesktopTarget)
$HostTarget = [IO.Path]::GetFullPath($HostTarget)
$manifest = Get-Content -LiteralPath (Join-Path $repo 'desktop/Cargo.toml') -Raw
$version = [regex]::Match($manifest, '(?m)^version = "([0-9]+\.[0-9]+\.[0-9]+(-r[0-9]+)?)"').Groups[1].Value
if (!$version) { throw 'An x.x.x or x.x.x-rN release version is required' }
$hostManifest = Get-Content -LiteralPath (Join-Path $repo 'host/src-tauri/Cargo.toml') -Raw
if ($hostManifest -notmatch ('(?m)^version = "' + [regex]::Escape($version) + '"')) { throw 'Desktop and host versions differ' }
$config = Get-Content -LiteralPath (Join-Path $repo 'host/src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
if ($config.version -ne $version) { throw 'Installer version differs' }
$oldTarget=$env:CARGO_TARGET_DIR; $oldFlags=$env:RUSTFLAGS; $oldTag=$env:SECPAR_RELEASE_TAG
$oldDebug=$env:CARGO_PROFILE_RELEASE_DEBUG; $oldStrip=$env:CARGO_PROFILE_RELEASE_STRIP
try {
    $bundleConfig=if ($BundleConfig) { [IO.Path]::GetFullPath($BundleConfig) } else { Join-Path $repo 'host/src-tauri/tauri.unified.conf.json' }
    $unified=Get-Content -LiteralPath $bundleConfig -Raw | ConvertFrom-Json
    $resources=@{}
    foreach($property in $unified.bundle.resources.PSObject.Properties){$resources[$property.Name]=$property.Value}
    # The virtual display: the signed Virtual Display Driver (MIT), pinned by release and checksum.
    $vdd=Join-Path $repo 'host/src-tauri/vdd'
    $vddZip=Join-Path ([IO.Path]::GetTempPath()) 'secpar-vdd-25.7.23.zip'
    $vddBase='https://github.com/VirtualDrivers/Virtual-Display-Driver'
    if (!(Test-Path $vddZip) -or (Get-FileHash $vddZip -Algorithm SHA256).Hash -ne 'E24210692B442B39AF763536330CE78B423F19342B7A7792C26DE3944E418B3A') {
        Invoke-WebRequest "$vddBase/releases/download/25.7.23/VirtualDisplayDriver-x86.Driver.Only.zip" -OutFile $vddZip -UseBasicParsing
    }
    if ((Get-FileHash $vddZip -Algorithm SHA256).Hash -ne 'E24210692B442B39AF763536330CE78B423F19342B7A7792C26DE3944E418B3A') { throw 'Virtual display driver checksum differs' }
    Remove-Item -Recurse -Force $vdd -ErrorAction SilentlyContinue
    $vddUnpacked=Join-Path ([IO.Path]::GetTempPath()) 'secpar-vdd-unpacked'
    Remove-Item -Recurse -Force $vddUnpacked -ErrorAction SilentlyContinue
    Expand-Archive -LiteralPath $vddZip -DestinationPath $vddUnpacked
    New-Item -ItemType Directory -Force $vdd | Out-Null
    foreach($f in 'MttVDD.inf','MttVDD.dll','mttvdd.cat'){Copy-Item -LiteralPath (Join-Path $vddUnpacked "VirtualDisplayDriver/$f") -Destination $vdd}
    $vddLicense=Join-Path $vdd 'LICENSE.txt'
    Invoke-WebRequest 'https://raw.githubusercontent.com/VirtualDrivers/Virtual-Display-Driver/25.7.23/LICENSE' -OutFile $vddLicense -UseBasicParsing
    if ((Get-FileHash $vddLicense -Algorithm SHA256).Hash -ne 'C2285C867DDC9B88F43B4F8FA2C77A9EEC66207166C1217B37353A2CCD62AC03') { throw 'Virtual display licence differs' }
    $resources['vdd/']='vdd/'
    # Virtual controllers and the virtual microphone: libVIIPER.dll built from VIIPER 0.9.0 with
    # Secpar's additions (host/viiper, GPL-3.0), and the usbip-win2 0.9.8.1 UDE driver (GPL-3.0,
    # Microsoft-signed), unmodified and pinned by checksum. Sources are listed in NOTICE.txt.
    # The plain upstream DLL still works, without the microphone.
    $upstreamViiper='879B4DD556A8A5374957995406C749CD92CBB865D4E0632BD9C37E88A28C12C9'
    $viiperFiles=[ordered]@{
        'VIIPER-dependencies.txt'='79EA2B14D7609BA114F41639B7A397B2F55B203BFF4B9CFBDF52538E1E42F68E'
        'GPL-3.0.txt'='F24EE094842DC3347A7A06B71373573CE18F6DCB935C81E95623723EE22E6CA6'
        'NOTICE.txt'='E4729C59595B10BBCBCC68420BCB5FEFBB9832C660ECC3875E9CA3903EB5B41D'
        'driver/usbip2_ude.inf'='1AE9E8DC497929DE1A6BE1291AE1DCA6A19E7FD6C0351E8C266F65DD91F15073'
        'driver/usbip2_ude.sys'='ABD4FC43DCE40E027E4ACC884CBFE92433E026206F6565C5EE5284A39441169A'
        'driver/usbip2_ude.cat'='84DD6CC5985857ADF1514A9EE202210FF3EE1384C9BE40FD49D6810E23E25F3A'
    }
    $viiper=Join-Path $repo 'host/src-tauri/viiper'
    Remove-Item -Recurse -Force $viiper -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force (Join-Path $viiper 'driver') | Out-Null
    foreach($f in $viiperFiles.Keys){
        $source=Join-Path $ViiperDir $f
        if (!(Test-Path -LiteralPath $source) -or (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash -ne $viiperFiles[$f]) { throw "VIIPER file missing or changed: $f" }
        Copy-Item -LiteralPath $source -Destination (Join-Path $viiper $f)
    }
    $viiperDll=Join-Path $ViiperDir 'libVIIPER.dll'
    if (!(Test-Path -LiteralPath $viiperDll)) { throw 'VIIPER file missing: libVIIPER.dll' }
    if ((Get-FileHash -LiteralPath $viiperDll -Algorithm SHA256).Hash -eq $upstreamViiper) {
        Write-Warning 'libVIIPER.dll is the plain upstream build: hosts get no virtual microphone (build host/viiper)'
    } elseif (!(Select-String -LiteralPath $viiperDll -Pattern 'CreateSecparMic' -SimpleMatch -Quiet)) {
        throw 'libVIIPER.dll is neither the upstream 0.9.0 build nor Secpar''s (host/viiper/build.sh)'
    }
    Copy-Item -LiteralPath $viiperDll -Destination (Join-Path $viiper 'libVIIPER.dll')
    $resources['viiper/libVIIPER.dll']='libVIIPER.dll'
    foreach($f in 'VIIPER-dependencies.txt','GPL-3.0.txt','NOTICE.txt'){$resources["viiper/$f"]="licenses/controllers/$f"}
    $resources['viiper/driver/']='viiper/'
    if ($Features.Split(',') -contains 'ffmpeg') {
        if (!$env:SECPAR_FFMPEG_DIR -or !(Test-Path (Join-Path $env:SECPAR_FFMPEG_DIR 'share/licenses/encoders/sources.json'))) {
            & (Join-Path $PSScriptRoot 'build-windows-encoder-deps.ps1') -CacheRoot $EncoderDepsCacheRoot
        }
        if (!(Test-Path (Join-Path $env:SECPAR_FFMPEG_DIR 'lib/avcodec.lib'))) {throw 'FFmpeg encoder libraries are missing'}
        $licenseDirectory=Join-Path $env:SECPAR_FFMPEG_DIR 'share/licenses/encoders'
        $stagedLicenses=Join-Path $repo 'host/src-tauri/encoder-licenses'
        New-Item -ItemType Directory -Force $stagedLicenses | Out-Null
        foreach($notice in Get-ChildItem -LiteralPath $licenseDirectory -File){Copy-Item -LiteralPath $notice.FullName -Destination $stagedLicenses -Force}
        $resources['encoder-licenses/']='licenses/encoders/'
    }
    $helpers = @('secpar-host-service','secpar-host-worker')
    # Staged beside the config like vdd/, and listed with the other resources.
    $stagedHelpers = Join-Path $repo 'host/src-tauri/helpers'
    foreach ($helper in $helpers) {
        $resources["helpers/$helper.exe"] = "$helper.exe"
    }
    $env:SECPAR_RELEASE_TAG = "v$version"
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    $env:CARGO_PROFILE_RELEASE_DEBUG = '0'
    $env:CARGO_PROFILE_RELEASE_STRIP = 'symbols'
    $env:CARGO_TARGET_DIR = $DesktopTarget
    $buildArgs = @('build','--release','--locked','--manifest-path',(Join-Path $repo 'desktop/Cargo.toml'))
    $buildArgs += @('--features', ((@($Features, 'windows-helpers') | Where-Object {$_}) -join ','), '--bin', 'secpar-desktop')
    foreach ($helper in $helpers) { $buildArgs += @('--bin', $helper) }
    # OpenH264 leaves its assembly out without nasm. MSYS2's copy does; it goes last so its other tools hide nothing.
    if (!(Get-Command nasm -ErrorAction SilentlyContinue) -and (Test-Path 'C:\msys64\usr\bin\nasm.exe')) { $env:PATH += ';C:\msys64\usr\bin' }
    if (!(Get-Command nasm -ErrorAction SilentlyContinue)) { throw 'nasm is missing: OpenH264 would be about three times slower' }
    # Cargo keeps a build made without nasm.
    $withoutNasm = { Get-ChildItem (Join-Path $DesktopTarget 'release/build/openh264-sys2*') -Recurse -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -in 'output', 'stdout' } | Select-String -Quiet -Pattern 'not using any assembly|NASM compilation disabled' }
    if (& $withoutNasm) { & cargo clean --release -p openh264-sys2 --manifest-path (Join-Path $repo 'desktop/Cargo.toml') }
    & cargo @buildArgs
    if ($LASTEXITCODE) { throw 'Desktop release build failed' }
    if (& $withoutNasm) { throw 'OpenH264 was built without its assembly' }
    $desktop = Join-Path $DesktopTarget 'release/secpar-desktop.exe'
    # One installation with dedicated Windows executables for the privileged host roles.
    New-Item -ItemType Directory -Path (Join-Path $HostTarget 'release') -Force | Out-Null
    Copy-Item -LiteralPath $desktop -Destination (Join-Path $HostTarget 'release/secpar-desktop.exe') -Force
    New-Item -ItemType Directory -Path $stagedHelpers -Force | Out-Null
    foreach ($helper in $helpers) {
        Copy-Item -LiteralPath (Join-Path $DesktopTarget "release/$helper.exe") -Destination (Join-Path $HostTarget "release/$helper.exe") -Force
        Copy-Item -LiteralPath (Join-Path $DesktopTarget "release/$helper.exe") -Destination (Join-Path $stagedHelpers "$helper.exe") -Force
    }
    # The install folder exactly as Setup will lay it out: the app, its helpers and resources
    # (keys are paths under host/src-tauri; a key ending in / copies that folder's contents).
    $stage = Join-Path $HostTarget 'release/secpar-stage'
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path $stage -Force | Out-Null
    Copy-Item -LiteralPath $desktop -Destination (Join-Path $stage 'secpar-desktop.exe') -Force
    $tauriDir = Join-Path $repo 'host/src-tauri'
    foreach ($source in $resources.Keys) {
        $from = Join-Path $tauriDir $source
        $to = Join-Path $stage $resources[$source]
        if ($source.EndsWith('/')) {
            New-Item -ItemType Directory -Path $to -Force | Out-Null
            Copy-Item -Path (Join-Path $from '*') -Destination $to -Recurse -Force
        } else {
            New-Item -ItemType Directory -Path (Split-Path $to -Parent) -Force | Out-Null
            Copy-Item -LiteralPath $from -Destination $to -Force
        }
    }
    # Secpar Setup (setup/): the window people see, in the app's Signal look. It installs the
    # staged files itself; secpar-pack appends them, compressed, to its exe. Silent switches
    # (/S /UPDATE from the updater) keep working.
    $env:SECPAR_SETUP_VERSION = $version
    $env:CARGO_TARGET_DIR = Join-Path (Split-Path $HostTarget -Parent) 'target-setup'
    & cargo build --release --locked --manifest-path (Join-Path $repo 'setup/Cargo.toml') --bins
    if ($LASTEXITCODE) { throw 'Secpar Setup build failed' }
    $setupBin = Join-Path $env:CARGO_TARGET_DIR 'release'
    $installer = Join-Path $HostTarget 'release/Secpar-Windows-x64-setup.exe'
    Remove-Item -LiteralPath $installer -Force -ErrorAction SilentlyContinue
    & (Join-Path $setupBin 'secpar-pack.exe') (Join-Path $setupBin 'secpar-setup.exe') $stage $installer
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $installer)) { throw 'Packing the installer failed' }
    # The portable copy: the same files in a zip, to run from any folder without installing.
    # The mark file tells the app to update from the next zip. Hosting
    # needs the installed service, so a portable copy is for connecting to other PCs.
    $portableDir = Join-Path $HostTarget 'release/secpar-portable'
    Remove-Item -LiteralPath $portableDir -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path (Join-Path $portableDir 'Secpar') -Force | Out-Null
    Copy-Item -Path (Join-Path $stage '*') -Destination (Join-Path $portableDir 'Secpar') -Recurse -Force
    Set-Content -LiteralPath (Join-Path $portableDir 'Secpar/secpar-portable') -Value 'This copy of Secpar runs without installing. Updates replace its files.'
    # Which files are Secpar's: an update removes the ones the next version no longer has.
    $portableRoot = (Resolve-Path -LiteralPath (Join-Path $portableDir 'Secpar')).ProviderPath
    $listed = @(Get-ChildItem -LiteralPath $portableRoot -Recurse -File | ForEach-Object { $_.FullName.Substring($portableRoot.Length + 1).Replace('\', '/') }) + 'secpar-files.txt'
    [IO.File]::WriteAllText((Join-Path $portableRoot 'secpar-files.txt'), ($listed -join "`n") + "`n")
    $portable = Join-Path $HostTarget 'release/Secpar-Windows-x64-portable.zip'
    Remove-Item -LiteralPath $portable -Force -ErrorAction SilentlyContinue
    # Windows' own tar (bsdtar) writes zip entries with forward slashes, as every unzip tool
    # expects; Compress-Archive in Windows PowerShell writes backslashes.
    & tar.exe -a -c -f $portable -C $portableDir Secpar
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $portable)) { throw 'Packing the portable zip failed' }
    Remove-Item -LiteralPath $portableDir -Recurse -Force
    Remove-Item -LiteralPath $stage -Recurse -Force
    Remove-Item Env:SECPAR_SETUP_VERSION
    Write-Output $installer
} finally {
    $env:CARGO_TARGET_DIR=$oldTarget; $env:RUSTFLAGS=$oldFlags; $env:SECPAR_RELEASE_TAG=$oldTag
    $env:CARGO_PROFILE_RELEASE_DEBUG=$oldDebug; $env:CARGO_PROFILE_RELEASE_STRIP=$oldStrip
}
