# Application updates

## How a check works

Every app reads `https://secpar.win/releases.json` (about 2 KB, written by
`cloud/site/generate-downloads.mjs` on each release). It only says which version is newest for each
system, and for the Mac apps the oldest macOS it runs on (`minimum`). The file, its size and its
SHA-256 come from that one release on GitHub. If the website or that release doesn't answer, the app
asks GitHub for its release list, as it did up to 4.4.0. Checks run on start, every hour, and on
coming back to the app after 15 minutes. Nothing installs until someone presses Install.

## The Arch package beside an AppImage

A menu entry in `~/.local/share/applications` hides the package's entry of the same name, and the
sign-in entry names whichever copy it was turned on in. A computer that had the AppImage first could
so install the package, then open the old AppImage, and each copy updated only itself. Now:

- The package takes both entries over when it is opened, even while an old copy still runs.
- An AppImage opens the package instead when the package is as new or newer. If the package is older,
  the AppImage updates the package.
- "Start in tray" stays on through all of this. Its entry is put back if it is missing, and moves to
  the copy in use when the one it names is gone.

The AppImage file itself is left alone. On Windows the hosting service opens the tray from its own
folder, so there is no entry to go stale.

## Downloads

`crates/secpar-update` holds the code the desktop app and the Windows host share; Android has the
same rules in `Download.kt`. A download grows as `<name>.part`. A cut connection goes on where it
stopped, at once or at the next press. 30 seconds without new data end a try, four empty tries in a
row end the download, and there is no limit on the whole. A wrong SHA-256 starts over once. Old
downloads are deleted when the app starts.

## Patches

A release can carry `<file>-from-<version>.patch` for the three versions before it. The updater
rebuilds the whole update file from the patch and the installed files, checking the SHA-256 of each
installed file, of the patch and of the result, and then installs it the usual way. If an installed
file has changed or anything fails, it downloads the whole file. 4.4.1 is the first version that can
take patches, so 4.4.2 is the first release that has any.

**Release step**, once every platform's file is in one folder and before uploading:

    cargo run --release --features tool --manifest-path crates/secpar-update/Cargo.toml -- <folder> vX.Y.Z

It downloads the last three releases, makes each patch, tries it, and writes the good ones into the
folder. Upload them with the rest. If it reports a failure, upload the release without patches.
Every release after that must keep the installer's trailer format (`setup/src/payload.rs`) readable.

## When an update fails

- Windows, installed: Setup puts the old version back and notes the version in
  `HKLM\Software\modnite\Secpar\FailedVersion`. The app shows "4.4.1 didn't install".
- Portable copies: the new version is unpacked into `.secpar-update` in the copy's folder and
  started once with `--warmup`. Then the files trade places by renaming. An error, or a power cut
  halfway, puts the old files back. Only files listed in `secpar-files.txt` are ever removed.
- Mac (`desktop/src/mac_update.rs`): the new app is started once, for 90 seconds at most, before it
  takes the old one's place. One that needs a newer macOS is left out, and the old version opens
  again and says so. If the app's folder can't be written, Finder shows the archive.
- AppImage and Arch package: if installing fails, the old version opens again and says so.
- Android checks the package name, version code and signing key itself. From Android 12 on it
  installs without a second question, and never while a stream is open.

## Windows Setup and Microsoft Defender

From 4.3.4, Setup adds a Microsoft Defender exclusion for the install folder only, inside the elevated step it already runs (one UAC prompt), before it writes any file. It uses Defender's WMI class `MSFT_MpPreference`, not PowerShell, and reads the list back to confirm. Defender scanning each file as it was written was most of the install time on some PCs.

- On success Setup sets `HKCU\Software\Secpar\DefenderExcluded=1` with `DefenderExclusionPath`, and `HKLM\Software\modnite\Secpar\DefenderExclusion=<folder>` for updater runs as SYSTEM. Later installs and updates into the same folder skip the step.
- If Defender refuses (Tamper Protection, policy, Defender off, or 30 s without an answer), Setup carries on and runs `secpar-desktop.exe`, `secpar-host-worker.exe` and `secpar-host-service.exe` once with `--warmup` so the scan happens during setup.
- Uninstall removes the exclusion only when those flags say Setup added it.
- Every install, update and uninstall step is timed in `%TEMP%\secpar-setup.log` (`C:\Windows\SystemTemp` or `C:\Windows\Temp` for updater runs).
