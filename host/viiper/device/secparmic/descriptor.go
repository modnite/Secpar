// SPDX-License-Identifier: GPL-3.0-only

package secparmic

import (
	"strings"

	"github.com/Alia5/VIIPER/usb"
)

const (
	// DefaultVID and DefaultPID: the vendor ID VIIPER's own keyboard and mouse use, with a
	// product ID of Secpar's.
	DefaultVID uint16 = 0x2E8A
	DefaultPID uint16 = 0x5EC1
)

// ProductName is what Windows lists the microphone as, with the device's name after it.
func ProductName(name string) string {
	name = strings.TrimSpace(name)
	if name == "" {
		return "Secpar Microphone"
	}
	if len([]rune(name)) > 40 {
		name = string([]rune(name)[:40])
	}
	return "Secpar Microphone (" + name + ")"
}

// descriptor: UAC1. Interface 0 is audio control (microphone input terminal 1, feature unit 2
// with mute and volume, USB streaming output terminal 3); interface 1 streams it, alternate
// setting 1 carrying the 1 ms isochronous IN endpoint.
func descriptor(name string) usb.Descriptor {
	const acTotal = 9 + 12 + 9 + 9
	return usb.Descriptor{
		Device: usb.DeviceDescriptor{
			BcdUSB:             0x0200,
			BMaxPacketSize0:    0x40,
			IDVendor:           DefaultVID,
			IDProduct:          DefaultPID,
			BcdDevice:          0x0100,
			IManufacturer:      0x01,
			IProduct:           0x02,
			BNumConfigurations: 0x01,
			Speed:              3, // high speed: bInterval 4 is 1 ms
		},
		Interfaces: []usb.InterfaceConfig{
			{
				Descriptor: usb.InterfaceDescriptor{
					BInterfaceNumber:   interfaceControl,
					BInterfaceClass:    0x01, // audio
					BInterfaceSubClass: 0x01, // audio control
				},
				ClassDescriptors: []usb.ClassSpecificDescriptor{
					// Header: ADC 1.0, total length, one streaming interface (1).
					{DescriptorType: 0x24, Payload: usb.Data{0x01, 0x00, 0x01, acTotal, 0x00, 0x01, interfaceStreaming}},
					// Input terminal 1: microphone (0x0201), one channel.
					{DescriptorType: 0x24, Payload: usb.Data{0x02, 0x01, 0x01, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00}},
					// Feature unit 2 from terminal 1: mute and volume on the master channel.
					{DescriptorType: 0x24, Payload: usb.Data{0x06, featureUnitID, 0x01, 0x01, 0x03, 0x00, 0x00}},
					// Output terminal 3: USB streaming (0x0101), from unit 2.
					{DescriptorType: 0x24, Payload: usb.Data{0x03, 0x03, 0x01, 0x01, 0x00, featureUnitID, 0x00}},
				},
			},
			{
				Descriptor: usb.InterfaceDescriptor{
					BInterfaceNumber:   interfaceStreaming,
					BAlternateSetting:  0,
					BInterfaceClass:    0x01,
					BInterfaceSubClass: 0x02, // audio streaming
				},
			},
			{
				Descriptor: usb.InterfaceDescriptor{
					BInterfaceNumber:   interfaceStreaming,
					BAlternateSetting:  1,
					BNumEndpoints:      1,
					BInterfaceClass:    0x01,
					BInterfaceSubClass: 0x02,
				},
				ClassDescriptors: []usb.ClassSpecificDescriptor{
					// General: linked to terminal 3, one frame of delay, PCM.
					{DescriptorType: 0x24, Payload: usb.Data{0x01, 0x03, 0x01, 0x01, 0x00}},
					// Format type I: one channel, 2-byte subframes, 16 bits, 48000 Hz.
					{DescriptorType: 0x24, Payload: usb.Data{0x02, 0x01, 0x01, 0x02, 0x10, 0x01, 0x80, 0xBB, 0x00}},
				},
				Endpoints: []usb.EndpointDescriptor{
					{
						BEndpointAddress: 0x80 | endpointIn,
						BMAttributes:     0x05, // isochronous, asynchronous
						WMaxPacketSize:   packetBytes + 2,
						BInterval:        4,
						Audio:            &usb.AudioEndpointDescriptor{},
						ClassDescriptors: []usb.ClassSpecificDescriptor{
							// General endpoint: sampling frequency control, no lock delay.
							{DescriptorType: 0x25, Payload: usb.Data{0x01, 0x01, 0x00, 0x00, 0x00}},
						},
					},
				},
			},
		},
		Strings: map[uint8]string{
			0: "Љ",
			1: "Secpar",
			2: ProductName(name),
		},
	}
}
