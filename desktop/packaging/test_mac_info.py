"""python3 desktop/packaging/test_mac_info.py"""
import plistlib
import re
import unittest
from pathlib import Path

from mac_info import info


class MacInfo(unittest.TestCase):
    def setUp(self):
        self.info = plistlib.loads(plistlib.dumps(info("4.5.0", "4005000", "Secpar-4.5.0.icns")))

    def test_version_and_icon_are_the_builds(self):
        self.assertEqual(self.info["CFBundleShortVersionString"], "4.5.0")
        self.assertEqual(self.info["CFBundleVersion"], "4005000")
        self.assertEqual(self.info["CFBundleIconFile"], "Secpar-4.5.0.icns")

    def test_every_permission_says_what_it_is_for(self):
        for name in ("Microphone", "Camera", "LocalNetwork"):
            self.assertIn("Secpar", self.info[f"NS{name}UsageDescription"])

    def test_game_mode_is_offered(self):
        self.assertIs(self.info["LSSupportsGameMode"], True)
        self.assertIs(self.info["GCSupportsGameMode"], True)

    def test_the_site_names_the_same_oldest_macos(self):
        site = Path(__file__).resolve().parents[2] / "cloud/site/generate-downloads.mjs"
        intel = re.search(r"'mac-x64': '([0-9.]+)'", site.read_text(encoding="utf-8"))
        self.assertEqual(intel.group(1), self.info["LSMinimumSystemVersion"])


if __name__ == "__main__":
    unittest.main()
