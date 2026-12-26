"""Package existing native builds; does not install or launch them."""
import os
import re
from pathlib import Path
import struct
import plistlib
import shutil
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "desktop/packaging"))
from mac_info import info
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "desktop/target"))
DIST = ROOT / "dist-desktop"
DIST.mkdir(exist_ok=True)
kind = sys.argv[1]
if kind not in {"windows", "linux", "macos"}:
    raise SystemExit("Expected windows, linux or macos")
binary = TARGET / "release" / ("secpar-desktop.exe" if kind == "windows" else "secpar-desktop")
if not binary.is_file():
    raise SystemExit("Build the desktop binary before packaging")
if kind == "windows":
    dest = DIST / "Secpar-Desktop-development-windows-x64.exe"
    shutil.copy2(binary, dest)
    print(dest.name)
    raise SystemExit(0)

with tempfile.TemporaryDirectory(prefix="secpar-package-") as temporary:
    stage = Path(temporary) / "Secpar"
    stage.mkdir()
    shutil.copy2(ROOT / "desktop/README.md", stage / "README.md")
    if kind == "linux":
        elf = binary.read_bytes()[:20]
        if len(elf) != 20 or elf[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<H", elf, 18)[0] != 62:
            raise RuntimeError("Expected a Linux x86-64 executable")
        shutil.copy2(binary, stage / "secpar-desktop")
        (stage / "secpar-desktop").chmod(0o755)
        shutil.copy2(ROOT / "desktop/packaging/install-user.sh", stage / "install-user.sh")
        (stage / "install-user.sh").chmod(0o755)
        shutil.copy2(ROOT / "assets/branding/secpar-icon.png", stage / "secpar-icon.png")
        shutil.copy2(ROOT / "assets/branding/secpar-icon.svg", stage / "secpar-icon.svg")
        name = "Secpar-Desktop-development-linux-x64.tar.gz"
    else:
        app = stage / "Secpar.app/Contents"
        (app / "MacOS").mkdir(parents=True)
        (app / "Resources").mkdir()
        shutil.copy2(binary, app / "MacOS/SecparDesktop")
        (app / "MacOS/SecparDesktop").chmod(0o755)
        # Use the same release tag as the executable, so Finder/Dock can notice
        # icon changes rather than reusing a stale bundle/icon identity.
        release_tag = os.environ.get("SECPAR_RELEASE_TAG")
        if release_tag is None:
            # The same default as desktop/build.rs: the crate's version, e.g. v4.2.0-r69.
            cargo = (ROOT / "desktop/Cargo.toml").read_text(encoding="utf-8")
            default_version = re.search(r'^version = "([^"]+)"', cargo, re.MULTILINE)
            if default_version is None:
                raise RuntimeError("Desktop build has no version")
            release_tag = "v" + default_version.group(1)
        release = re.fullmatch(r"v([0-9]+\.[0-9]+\.[0-9]+)(?:-secpar-desktop-dev\.([0-9]+)|-r([0-9]+))?", release_tag)
        if release is None:
            raise RuntimeError("Invalid Secpar desktop release tag")
        version, development, revision = release.groups()
        build_version = development or revision or str(sum(int(n)*factor for n,factor in zip(version.split("."),(1_000_000,1_000,1))))
        icon_name = "Secpar-" + release_tag.removeprefix("v") + ".icns"
        with (app / "Info.plist").open("wb") as file:
            plistlib.dump(info(version, build_version, icon_name), file)
        iconset = Path(temporary) / "Secpar.iconset"
        iconset.mkdir()
        source = ROOT / "assets/branding/secpar-icon.png"
        for size in (16, 32, 128, 256, 512):
            for density in (1, 2):
                pixels = str(size * density)
                suffix = "@2x" if density == 2 else ""
                dest = iconset / f"icon_{size}x{size}{suffix}.png"
                subprocess.run(["sips", "-z", pixels, pixels, str(source), "--out", str(dest)], check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(app / "Resources" / icon_name)], check=True)
        # Reject dependencies which are available on the CI machine but absent on a normal Mac.
        links = subprocess.check_output(["otool", "-L", str(app / "MacOS/SecparDesktop")], text=True)
        for entry in links.splitlines()[1:]:
            dependency = entry.strip().split(" ", 1)[0]
            if not dependency.startswith(("/usr/lib/", "/System/Library/")):
                raise RuntimeError("Bundle requires an unbundled library: " + dependency)
        # Our own certificate in release builds (packaging/mac_certificate.sh), so macOS sees the next version as
        # the same app. "-" ties the app to this one build.
        identity = os.environ.get("SECPAR_MAC_IDENTITY") or "-"
        subprocess.run(["codesign", "--force", "--deep", "--timestamp=none", "--sign", identity, str(app.parent)], check=True)
        if identity != "-":
            said = subprocess.run(["codesign", "-d", "-r-", str(app.parent)], check=True, capture_output=True, text=True).stdout
            if f'certificate leaf = H"{identity.lower()}"' not in said:
                raise SystemExit(f"The app isn't tied to the certificate: {said}")
        subprocess.run(["codesign", "--verify", "--deep", "--strict", str(app.parent)], check=True)
        # Derive the label from the packaged Mach-O, including cross builds.
        magic, cpu = struct.unpack("<II", binary.read_bytes()[:8])
        if magic != 0xfeedfacf or cpu not in (0x1000007, 0x100000c):
            raise RuntimeError("Unexpected Mac executable architecture")
        arch = "arm64" if cpu == 0x100000c else "x64"
        name = f"Secpar-Desktop-development-macos-{arch}.tar.gz"
    with tarfile.open(DIST / name, "w:gz") as archive:
        archive.add(stage, arcname="Secpar")
    print(name)
