// SPDX-License-Identifier: GPL-3.0-only
//
// Package secparmic is a USB Audio Class 1 microphone for VIIPER: one channel, 48 kHz,
// 16-bit, one 1 ms isochronous packet per frame. Windows binds its in-box usbaudio.sys to
// it, so apps see an ordinary microphone with no driver of Secpar's own. Secpar writes the
// remote device's decoded voice into it (Write); the computer reads it out at its own pace.
//
// Built into Secpar's libVIIPER.dll (host/viiper/README.md), not part of upstream VIIPER.
package secparmic

import (
	"context"
	"encoding/binary"
	"math"
	"sync"

	"github.com/Alia5/VIIPER/device"
	"github.com/Alia5/VIIPER/usb"
	"github.com/Alia5/VIIPER/usbip"
)

const (
	SampleRate = 48000
	// PacketSamples is one 1 ms isochronous packet.
	PacketSamples = SampleRate / 1000
	packetBytes   = PacketSamples * 2

	// The computer's USB clock and the sender's clock drift apart; the buffer absorbs that.
	// Playback starts (and restarts after running dry) once primeSamples are queued, and a
	// queue past maxSamples is cut back to primeSamples so latency never builds up.
	primeSamples = SampleRate / 1000 * 30
	maxSamples   = SampleRate / 1000 * 120

	endpointIn = 1

	interfaceControl   = 0
	interfaceStreaming = 1

	requestSetInterface uint8 = 0x0B
	requestGetInterface uint8 = 0x0A

	requestSetCur uint8 = 0x01
	requestGetCur uint8 = 0x81
	requestGetMin uint8 = 0x82
	requestGetMax uint8 = 0x83
	requestGetRes uint8 = 0x84

	controlMute   uint8 = 0x01
	controlVolume uint8 = 0x02

	featureUnitID uint8 = 0x02

	samplingFreqControl uint8 = 0x01

	volumeDecibel int16 = 256
	volumeMin           = -60 * volumeDecibel
	volumeMax     int16 = 0
	volumeRes           = volumeDecibel
)

// Mic is the microphone device. Write feeds it; Windows reads it.
type Mic struct {
	descriptor usb.Descriptor

	mu      sync.Mutex
	queue   []int16
	playing bool
	mute    bool
	volume  int16
	alt     uint8
}

// New makes a microphone. name, when not empty, is shown after "Secpar Microphone" so
// two devices' microphones can be told apart.
func New(o *device.CreateOptions, name string) *Mic {
	m := &Mic{descriptor: descriptor(name)}
	if o != nil {
		if o.IDVendor != nil {
			m.descriptor.Device.IDVendor = *o.IDVendor
		}
		if o.IDProduct != nil {
			m.descriptor.Device.IDProduct = *o.IDProduct
		}
	}
	return m
}

// Write queues mono 48 kHz samples.
func (m *Mic) Write(pcm []int16) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.queue = append(m.queue, pcm...)
	if len(m.queue) > maxSamples {
		m.queue = append(m.queue[:0], m.queue[len(m.queue)-primeSamples:]...)
	}
}

// Queued is how many samples wait to be read, for tests and logs.
func (m *Mic) Queued() int {
	m.mu.Lock()
	defer m.mu.Unlock()
	return len(m.queue)
}

// next takes one packet: the queued voice, or silence while the queue fills.
func (m *Mic) next() []byte {
	out := make([]byte, packetBytes)
	m.mu.Lock()
	defer m.mu.Unlock()
	if !m.playing && len(m.queue) >= primeSamples {
		m.playing = true
	}
	if !m.playing {
		return out
	}
	if len(m.queue) < PacketSamples {
		m.playing = false
		return out
	}
	gain := 1.0
	if m.volume < 0 {
		gain = math.Pow(10, float64(m.volume)/float64(volumeDecibel)/20)
	}
	for i := 0; i < PacketSamples; i++ {
		s := m.queue[i]
		if m.mute {
			s = 0
		} else if gain != 1.0 {
			s = int16(float64(s) * gain)
		}
		binary.LittleEndian.PutUint16(out[i*2:], uint16(s))
	}
	m.queue = m.queue[PacketSamples:]
	return out
}

func (m *Mic) HandleTransfer(ctx context.Context, ep uint32, dir uint32, out []byte) []byte {
	if dir == usbip.DirIn && ep == endpointIn {
		return m.next()
	}
	return nil
}

func (m *Mic) GetDescriptor() *usb.Descriptor {
	return &m.descriptor
}

func (m *Mic) GetDeviceSpecificArgs() map[string]any {
	return map[string]any{}
}

// HandleControl answers the interface and audio class requests Windows makes.
func (m *Mic) HandleControl(bmRequestType, bRequest uint8, wValue, wIndex, wLength uint16, data []byte) ([]byte, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	switch {
	case bmRequestType == 0x01 && bRequest == requestSetInterface:
		if uint8(wIndex) == interfaceStreaming {
			m.alt = uint8(wValue)
			if m.alt == 0 {
				m.playing = false
			}
		}
		return nil, true
	case bmRequestType == 0x81 && bRequest == requestGetInterface:
		if uint8(wIndex) == interfaceStreaming {
			return []byte{m.alt}, true
		}
		return []byte{0}, true
	// The streaming endpoint's sampling rate: one rate, so only report it.
	case bmRequestType == 0x22 && bRequest == requestSetCur && uint8(wValue>>8) == samplingFreqControl:
		return nil, true
	case bmRequestType == 0xA2 && uint8(wValue>>8) == samplingFreqControl:
		return []byte{0x80, 0xBB, 0x00}, true // 48000
	case (bmRequestType == 0x21 || bmRequestType == 0xA1) && uint8(wIndex) == interfaceControl && uint8(wIndex>>8) == featureUnitID:
		return m.featureUnit(bmRequestType, bRequest, uint8(wValue>>8), data)
	}
	return nil, false
}

func (m *Mic) featureUnit(bmRequestType, request, selector uint8, data []byte) ([]byte, bool) {
	if bmRequestType == 0x21 {
		if request != requestSetCur {
			return nil, false
		}
		switch {
		case selector == controlMute && len(data) >= 1:
			m.mute = data[0] != 0
			return nil, true
		case selector == controlVolume && len(data) >= 2:
			v := int16(binary.LittleEndian.Uint16(data))
			m.volume = min(max(v, volumeMin), volumeMax)
			return nil, true
		}
		return nil, false
	}
	if selector == controlMute && request == requestGetCur {
		if m.mute {
			return []byte{1}, true
		}
		return []byte{0}, true
	}
	if selector != controlVolume {
		return nil, false
	}
	var v int16
	switch request {
	case requestGetCur:
		v = m.volume
	case requestGetMin:
		v = volumeMin
	case requestGetMax:
		v = volumeMax
	case requestGetRes:
		v = volumeRes
	default:
		return nil, false
	}
	return binary.LittleEndian.AppendUint16(nil, uint16(v)), true
}
