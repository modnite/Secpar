"""What the Mac app says about itself in Info.plist."""


def info(version, build, icon):
    return {
        "CFBundleIdentifier": "com.secpar.desktop",
        "CFBundleName": "Secpar", "CFBundleDisplayName": "Secpar",
        "CFBundleExecutable": "SecparDesktop", "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version, "CFBundleVersion": build,
        "CFBundleIconFile": icon, "NSHighResolutionCapable": True,
        # Raise it together with `minimum` in cloud/site/generate-downloads.mjs.
        "LSMinimumSystemVersion": "10.15",
        "NSMicrophoneUsageDescription": "Secpar sends your microphone to the computer you are streaming from, only when you turn on Microphone in the stream menu.",
        "NSCameraUsageDescription": "Secpar sends your camera to the computer you are streaming from, only when you turn on Camera in the stream bar.",
        "NSLocalNetworkUsageDescription": "Secpar finds and connects to your computers on this network.",
        # Game Mode in full screen (macOS 14, Apple chips): priority over other apps, and controllers and
        # Bluetooth headphones are polled twice as often. The menu bar has a switch to turn it off.
        "LSSupportsGameMode": True, "GCSupportsGameMode": True,
        "LSApplicationCategoryType": "public.app-category.productivity",
    }
