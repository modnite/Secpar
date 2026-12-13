# Secpar's libVIIPER

The Windows host makes its virtual controllers, microphone and camera with
[VIIPER](https://github.com/Alia5/VIIPER) (GPL-3.0) over the usbip-win2 UDE driver.
`libVIIPER.dll` is built from:

- VIIPER **v0.9.0** (the version the controller code in `host/src-tauri/src/pad/viiper.rs` targets),
- `patches/`: two later upstream changes, isochronous transfers in the USB server and the 9-byte
  audio endpoint descriptor (both from upstream `main`, unchanged),
- `device/secparmic` and `lib/secpar_mic.go`: Secpar's microphone. A USB Audio Class 1 device,
  one channel at 48 kHz, 16-bit, one 1 ms isochronous packet per frame, with mute and volume.
  Windows binds its in-box `usbaudio.sys`, so there is no driver of Secpar's own to sign.
- `device/secparcam` and `lib/secpar_cam.go`: Secpar's camera. A USB Video Class 1.1 device that
  offers MJPEG 1280x720 at 30 fps over a bulk endpoint and shows the last JPEG it was given until
  the next. Windows binds its in-box `usbvideo.sys`. Its serial number comes from the client's
  name, so each client's camera is a device of its own to Windows and keeps its own name.

These files are GPL-3.0 like VIIPER.

Build (Linux, Go and a Windows C cross-compiler, MinGW-w64 by default or Zig through
`WINDOWS_CC`): `host/viiper/build.sh OUT_DIR [--test]`. The Windows release workflow builds it the
same way on the project's Linux runner.

Exports added to the DLL:

```c
bool CreateSecparMic(USBServerHandle server, SecparMicHandle *out, uint32_t bus, bool attach, const char *name);
bool SecparMicWrite(SecparMicHandle mic, const int16_t *pcm, uint32_t samples); // mono, 48 kHz
bool RemoveSecparMic(SecparMicHandle mic);
bool CreateSecparCam(USBServerHandle server, SecparCamHandle *out, uint32_t bus, bool attach, const char *name);
bool SecparCamFrame(SecparCamHandle cam, const uint8_t *jpeg, uint32_t size); // one 1280x720 JPEG
bool RemoveSecparCam(SecparCamHandle cam);
```
