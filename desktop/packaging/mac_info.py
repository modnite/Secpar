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
        "LSApplicationCategoryType": "public.app-category.productivity",
    }
