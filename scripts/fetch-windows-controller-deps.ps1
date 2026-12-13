# Gathers the virtual controller files for the Windows installer into one folder, the layout
# build-windows-release.ps1 expects for -ViiperDir: libVIIPER.dll from the VIIPER 0.9.0 release,
# the usbip-win2 0.9.8.1 UDE driver (Microsoft-signed) from its official x64 installer, and the
# licence notices kept in scripts/windows-controllers. Everything is unmodified upstream output;
# the release script checks every file against its pinned SHA-256. Needs gh (GH_TOKEN) and, for
# the driver, a throwaway machine (the usbip-win2 installer is run unattended to unpack it).
param([Parameter(Mandatory)][string]$Destination)
$ErrorActionPreference = 'Stop'
$work = Join-Path ([IO.Path]::GetTempPath()) 'secpar-controller-deps'
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $work, $Destination, (Join-Path $Destination 'driver') | Out-Null
function Find-Pinned($root, $name, $hash) {
    $match = Get-ChildItem -LiteralPath $root -Recurse -File -Filter $name |
        Where-Object { (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash -eq $hash } | Select-Object -First 1
    if (!$match) {
        Write-Host "Files found under ${root}:"
        Get-ChildItem -LiteralPath $root -Recurse -File | ForEach-Object { Write-Host "  $($_.FullName) $((Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash)" }
        throw "No $name with the pinned checksum"
    }
    $match.FullName
}

# VIIPER 0.9.0: take the Windows assets of the release and unpack any archives.
$viiper = Join-Path $work 'viiper'
New-Item -ItemType Directory -Force $viiper | Out-Null
$release = gh api repos/Alia5/VIIPER/releases/tags/v0.9.0 | ConvertFrom-Json
foreach ($asset in $release.assets) {
    if ($asset.name -notmatch '(?i)win|\.dll$') { continue }
    $file = Join-Path $viiper $asset.name
    Invoke-WebRequest $asset.browser_download_url -OutFile $file -UseBasicParsing
    if ($asset.name -match '(?i)\.(zip|7z|tar\.gz|tgz)$') {
        # 7-Zip where it is installed; otherwise Windows' own tar (bsdtar), which reads these too.
        $sevenZip = Get-Command 7z -ErrorAction SilentlyContinue
        if (!$sevenZip -and (Test-Path "$env:ProgramFiles\7-Zip\7z.exe")) { $sevenZip = "$env:ProgramFiles\7-Zip\7z.exe" }
        if ($sevenZip) { & $sevenZip x -y "-o$file.d" $file | Out-Null }
        else { New-Item -ItemType Directory -Force "$file.d" | Out-Null; & tar -xf $file -C "$file.d" }
        if ($LASTEXITCODE) { throw "Could not unpack $($asset.name)" }
    }
}
Copy-Item -LiteralPath (Find-Pinned $viiper 'libVIIPER.dll' '879B4DD556A8A5374957995406C749CD92CBB865D4E0632BD9C37E88A28C12C9') -Destination (Join-Path $Destination 'libVIIPER.dll')

# usbip-win2 0.9.8.1: the driver files inside the official x64 installer (Inno Setup).
$usbip = Join-Path $work 'usbip'
New-Item -ItemType Directory -Force $usbip | Out-Null
$releases = gh api 'repos/vadimgrn/usbip-win2/releases?per_page=100' | ConvertFrom-Json
$driver = [ordered]@{
    'usbip2_ude.inf' = '1AE9E8DC497929DE1A6BE1291AE1DCA6A19E7FD6C0351E8C266F65DD91F15073'
    'usbip2_ude.sys' = 'ABD4FC43DCE40E027E4ACC884CBFE92433E026206F6565C5EE5284A39441169A'
    'usbip2_ude.cat' = '84DD6CC5985857ADF1514A9EE202210FF3EE1384C9BE40FD49D6810E23E25F3A'
}
# A PC that already has this exact driver package (Secpar installs it) gives the files straight
# from its driver store: the usbip-win2 installer only ever runs on a machine without it.
function Find-StoredDriver {
    foreach ($dir in Get-ChildItem -LiteralPath "$env:SystemRoot\System32\DriverStore\FileRepository" -Directory -Filter 'usbip2_ude.inf_*' -ErrorAction SilentlyContinue) {
        $ok = $true
        foreach ($name in $driver.Keys) {
            $f = Join-Path $dir.FullName $name
            if (!(Test-Path -LiteralPath $f) -or (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash -ne $driver[$name]) { $ok = $false; break }
        }
        if ($ok) { return $dir }
    }
}
$store = Find-StoredDriver
if (!$store) {
    $asset = $releases.assets | Where-Object { $_.name -eq 'USBip-0.9.8.1-x64.exe' } | Select-Object -First 1
    if (!$asset) { throw 'usbip-win2 0.9.8.1 x64 installer not found' }
    $setup = Join-Path $usbip $asset.name
    Invoke-WebRequest $asset.browser_download_url -OutFile $setup -UseBasicParsing
    # innoextract cannot read newer Inno Setup installers, so run the installer itself unattended into
    # a scratch folder (a throwaway CI machine) and take the driver files from there.
    $installed = Join-Path $usbip 'x'
    $process = Start-Process -FilePath $setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', "/DIR=$installed", "/LOG=$usbip\setup.log" -Wait -PassThru
    Write-Host "usbip-win2 setup exit code $($process.ExitCode)"
    if (!(Test-Path -LiteralPath $installed)) { Get-Content "$usbip\setup.log" -ErrorAction SilentlyContinue | Select-Object -Last 40; throw 'Could not unpack the usbip-win2 installer' }
    # The installer puts the driver package into the Windows driver store rather than its own folder.
    $store = Find-StoredDriver
    if (!$store) { throw 'The usbip-win2 UDE driver package is not in the driver store' }
}
foreach ($name in $driver.Keys) {
    Copy-Item -LiteralPath (Find-Pinned $store.FullName $name $driver[$name]) -Destination (Join-Path $Destination "driver/$name")
}

foreach ($notice in 'NOTICE.txt', 'GPL-3.0.txt', 'VIIPER-dependencies.txt') {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot "windows-controllers/$notice") -Destination (Join-Path $Destination $notice)
}
Remove-Item -Recurse -Force $work
Write-Output $Destination
