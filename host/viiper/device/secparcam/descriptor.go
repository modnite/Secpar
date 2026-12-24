// SPDX-License-Identifier: GPL-3.0-only

package secparcam

import (
	"encoding/binary"
	"fmt"
	"hash/fnv"
	"strings"

	"github.com/Alia5/VIIPER/usb"
)

const (
	// DefaultVID and DefaultPID: the vendor ID VIIPER's own keyboard and mouse use, with a
	// product ID of Secpar's (the microphone is 0x5EC1).
	DefaultVID uint16 = 0x2E8A
	DefaultPID uint16 = 0x5EC2

	// FrameInterval is 30 frames a second, in 100 ns units.
	FrameInterval = 333333
	// PayloadSize is one bulk transfer: a 2-byte payload header and up to PayloadSize-2 bytes of JPEG.
	PayloadSize = 32 * 1024

	clockFrequency = 48000000

	interfaceControl   = 0
	interfaceStreaming = 1
	endpointIn         = 1

	terminalCamera = 1
	terminalOutput = 2
)

// Size is the one picture size a camera offers. Clients scale their camera to it.
type Size struct{ Width, Height uint32 }

var (
	SD = Size{1280, 720}
	HD = Size{1920, 1080}
)

// MaxFrame is the largest JPEG accepted (a 4:2:2 frame uncompressed, far above any real one).
func (s Size) MaxFrame() uint32 { return s.Width * s.Height * 2 }

// ProductName is what Windows lists the camera as, with the device's name after it.
func ProductName(name string) string {
	name = strings.TrimSpace(name)
	if name == "" {
		return "Secpar Camera"
	}
	if len([]rune(name)) > 40 {
		name = string([]rune(name)[:40])
	}
	return "Secpar Camera (" + name + ")"
}

// SerialNumber gives each device name its own USB serial. Windows keeps a device's name from the
// first time it saw it: without a serial every camera was the same device to it, and kept the
// first client's name ever after. With one, each client's camera is its own device with its own name.
// It keeps the picture sizes as well, so a client's 1080p camera is another device than its 720p one.
func SerialNumber(name string, size Size) string {
	h := fnv.New32a()
	h.Write([]byte(strings.ToLower(strings.TrimSpace(name))))
	if size != SD {
		return fmt.Sprintf("SPC%08X-%d", h.Sum32(), size.Height)
	}
	return fmt.Sprintf("SPC%08X", h.Sum32())
}

func le16(v uint16) []byte { return binary.LittleEndian.AppendUint16(nil, v) }
func le32(v uint32) []byte { return binary.LittleEndian.AppendUint32(nil, v) }

func cat(parts ...[]byte) usb.Data {
	var out []byte
	for _, p := range parts {
		out = append(out, p...)
	}
	return usb.Data(out)
}

// descriptor: UVC 1.1. Interface 0 is video control (camera terminal 1 straight to streaming
// output terminal 2); interface 1 streams MJPEG at one size, 30 fps, over one bulk IN endpoint.
// An interface association groups the two so Windows binds its in-box usbvideo.sys to both.
func descriptor(name string, size Size) usb.Descriptor {
	pixels := size.Width * size.Height
	// Class-specific VC descriptors: header 13, camera terminal 18, output terminal 9.
	const vcTotal = 13 + 18 + 9
	// Class-specific VS descriptors: input header 14, MJPEG format 11, one frame 30, colour 6.
	const vsTotal = 14 + 11 + 30 + 6
	return usb.Descriptor{
		Device: usb.DeviceDescriptor{
			BcdUSB:             0x0200,
			BDeviceClass:       0xEF, // miscellaneous, with interface associations
			BDeviceSubClass:    0x02,
			BDeviceProtocol:    0x01,
			BMaxPacketSize0:    0x40,
			IDVendor:           DefaultVID,
			IDProduct:          DefaultPID,
			BcdDevice:          0x0100,
			IManufacturer:      0x01,
			IProduct:           0x02,
			ISerialNumber:      0x03,
			BNumConfigurations: 0x01,
			Speed:              3,
		},
		Associations: []usb.InterfaceAssociationDescriptor{
			{BFirstInterface: interfaceControl, BInterfaceCount: 2, BFunctionClass: 0x0E, BFunctionSubClass: 0x03, IFunction: 0x02},
		},
		Interfaces: []usb.InterfaceConfig{
			{
				Descriptor: usb.InterfaceDescriptor{
					BInterfaceNumber:   interfaceControl,
					BInterfaceClass:    0x0E, // video
					BInterfaceSubClass: 0x01, // video control
					IInterface:         0x02,
				},
				ClassDescriptors: []usb.ClassSpecificDescriptor{
					// VC header: UVC 1.1, total length, clock, one streaming interface (1).
					{DescriptorType: 0x24, Payload: cat([]byte{0x01}, le16(0x0110), le16(vcTotal), le32(clockFrequency), []byte{0x01, interfaceStreaming})},
					// Camera terminal 1 (ITT_CAMERA 0x0201), no controls.
					{DescriptorType: 0x24, Payload: cat([]byte{0x02, terminalCamera}, le16(0x0201), []byte{0x00, 0x00}, le16(0), le16(0), le16(0), []byte{0x03, 0x00, 0x00, 0x00})},
					// Output terminal 2 (TT_STREAMING 0x0101) from terminal 1.
					{DescriptorType: 0x24, Payload: cat([]byte{0x03, terminalOutput}, le16(0x0101), []byte{0x00, terminalCamera, 0x00})},
				},
			},
			{
				Descriptor: usb.InterfaceDescriptor{
					BInterfaceNumber:   interfaceStreaming,
					BNumEndpoints:      1,
					BInterfaceClass:    0x0E,
					BInterfaceSubClass: 0x02, // video streaming
				},
				ClassDescriptors: []usb.ClassSpecificDescriptor{
					// Input header: one format, endpoint 0x81, linked to terminal 2, no still capture.
					{DescriptorType: 0x24, Payload: cat([]byte{0x01, 0x01}, le16(vsTotal), []byte{0x80 | endpointIn, 0x00, terminalOutput, 0x00, 0x00, 0x00, 0x01, 0x00})},
					// MJPEG format 1: one frame descriptor, fixed-size samples, default frame 1.
					{DescriptorType: 0x24, Payload: usb.Data{0x06, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00}},
					// Frame 1: 30 fps only.
					{DescriptorType: 0x24, Payload: cat([]byte{0x07, 0x01, 0x00}, le16(uint16(size.Width)), le16(uint16(size.Height)),
						le32(pixels*16*30/10), le32(pixels*16*30), le32(size.MaxFrame()), le32(FrameInterval),
						[]byte{0x01}, le32(FrameInterval))},
					// Colour matching: BT.709 primaries, BT.709 transfer, SMPTE 170M matrix (what JPEG uses).
					{DescriptorType: 0x24, Payload: usb.Data{0x0D, 0x01, 0x01, 0x04}},
				},
				Endpoints: []usb.EndpointDescriptor{
					{BEndpointAddress: 0x80 | endpointIn, BMAttributes: 0x02, WMaxPacketSize: 512},
				},
			},
		},
		Strings: map[uint8]string{
			0: "Љ",
			1: "Secpar",
			2: ProductName(name),
			3: SerialNumber(name, size),
		},
	}
}
