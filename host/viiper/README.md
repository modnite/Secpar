# Secpar's libVIIPER

The Windows host makes its virtual controllers and its virtual microphone with
[VIIPER](https://github.com/Alia5/VIIPER) (GPL-3.0) over the usbip-win2 UDE driver.
`libVIIPER.dll` is built from:

- VIIPER **v0.9.0** (the version the controller code in `host/src-tauri/src/pad/viiper.rs` targets),
- `patches/`: two later upstream changes, isochronous transfers in the USB server and the 9-byte
  audio endpoint descriptor (both from upstream `main`, unchanged),
- `device/secparmic` and `lib/secpar_mic.go`: Secpar's microphone. A USB Audio Class 1 device,
  one channel at 48 kHz, 16-bit, one 1 ms isochronous packet per frame, with mute and volume.
  Windows binds its in-box `usbaudio.sys`, so there is no driver of Secpar's own to sign.

These files are GPL-3.0 like VIIPER.

Build (Linux, Go and MinGW-w64): `host/viiper/build.sh OUT_DIR [--test]`. The Windows release
workflow builds it the same way and checks on a Windows runner that the microphone attaches and
Windows' USB audio driver takes it.

Exports added to the DLL:

```c
bool CreateSecparMic(USBServerHandle server, SecparMicHandle *out, uint32_t bus, bool attach, const char *name);
bool SecparMicWrite(SecparMicHandle mic, const int16_t *pcm, uint32_t samples); // mono, 48 kHz
bool RemoveSecparMic(SecparMicHandle mic);
```
