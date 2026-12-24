// SPDX-License-Identifier: GPL-3.0-only
//
// Package secparcam is a USB Video Class 1.1 camera for VIIPER: MJPEG at 1280x720 or 1920x1080, 30 fps,
// over a bulk endpoint. Windows binds its in-box usbvideo.sys, so apps see an ordinary webcam
// with no driver of Secpar's own. Secpar hands it the remote device's camera frames as JPEG
// (Frame); the computer reads them out as it streams.
//
// Built into Secpar's libVIIPER.dll (host/viiper/README.md), not part of upstream VIIPER.
package secparcam

import (
	"context"
	"encoding/binary"
	"sync"
	"time"

	"github.com/Alia5/VIIPER/device"
	"github.com/Alia5/VIIPER/usb"
	"github.com/Alia5/VIIPER/usbip"
)

const (
	requestSetCur uint8 = 0x01
	requestGetCur uint8 = 0x81
	requestGetMin uint8 = 0x82
	requestGetMax uint8 = 0x83
	requestGetRes uint8 = 0x84
	requestGetLen uint8 = 0x85
	requestGetInf uint8 = 0x86
	requestGetDef uint8 = 0x87

	controlProbe  = 0x01
	controlCommit = 0x02

	// probeSize is the UVC 1.1 probe and commit structure.
	probeSize = 34

	headerEOH = 0x80
	headerEOF = 0x02
	headerFID = 0x01

	// A camera keeps sending: without a new frame the last one goes again this often.
	repeatAfter = 100 * time.Millisecond
)

// Cam is the camera device. Frame feeds it; Windows reads it.
type Cam struct {
	size       Size
	descriptor usb.Descriptor

	mu      sync.Mutex
	newest  []byte
	fresh   chan struct{}
	sending []byte // the frame being sent, payload by payload
	offset  int
	fid     byte
	probe   [probeSize]byte
}

// New makes a camera. name, when not empty, is shown after "Secpar Camera".
func New(o *device.CreateOptions, name string, size Size) *Cam {
	c := &Cam{size: size, descriptor: descriptor(name, size), fresh: make(chan struct{}, 1)}
	if o != nil {
		if o.IDVendor != nil {
			c.descriptor.Device.IDVendor = *o.IDVendor
		}
		if o.IDProduct != nil {
			c.descriptor.Device.IDProduct = *o.IDProduct
		}
	}
	c.probe = c.defaultProbe()
	return c
}

// Frame hands over one JPEG picture of the camera's size. Older pictures not yet sent are dropped.
func (c *Cam) Frame(jpeg []byte) {
	if len(jpeg) < 4 || uint32(len(jpeg)) > c.size.MaxFrame() {
		return
	}
	c.mu.Lock()
	c.newest = jpeg
	c.mu.Unlock()
	select {
	case c.fresh <- struct{}{}:
	default:
	}
}

func (c *Cam) defaultProbe() [probeSize]byte {
	var p [probeSize]byte
	binary.LittleEndian.PutUint16(p[0:], 0x0001) // bmHint: frame interval fixed
	p[2] = 1                                     // bFormatIndex
	p[3] = 1                                     // bFrameIndex
	binary.LittleEndian.PutUint32(p[4:], FrameInterval)
	binary.LittleEndian.PutUint32(p[18:], c.size.MaxFrame())
	binary.LittleEndian.PutUint32(p[22:], PayloadSize)
	binary.LittleEndian.PutUint32(p[26:], clockFrequency)
	p[30] = 0x03 // bmFramingInfo: FID and EOF are used
	p[31], p[32], p[33] = 1, 1, 1
	return p
}

// payload takes the next bulk transfer: a 2-byte header, then the next piece of the frame.
// A new frame starts only once the previous one is fully sent.
func (c *Cam) payload(ctx context.Context) []byte {
	c.mu.Lock()
	if c.sending == nil {
		c.mu.Unlock()
		select {
		case <-ctx.Done():
			return nil
		case <-c.fresh:
		case <-time.After(repeatAfter):
		}
		c.mu.Lock()
		if c.newest == nil {
			c.mu.Unlock()
			return nil
		}
		c.sending, c.offset = c.newest, 0
		c.fid ^= headerFID
	}
	defer c.mu.Unlock()
	n := min(PayloadSize-2, len(c.sending)-c.offset)
	header := byte(headerEOH) | c.fid
	if c.offset+n == len(c.sending) {
		header |= headerEOF
	}
	out := make([]byte, 0, n+2)
	out = append(out, 2, header)
	out = append(out, c.sending[c.offset:c.offset+n]...)
	c.offset += n
	if c.offset == len(c.sending) {
		c.sending = nil
	}
	return out
}

func (c *Cam) HandleTransfer(ctx context.Context, ep uint32, dir uint32, out []byte) []byte {
	if dir == usbip.DirIn && ep == endpointIn {
		return c.payload(ctx)
	}
	return nil
}

func (c *Cam) GetDescriptor() *usb.Descriptor {
	return &c.descriptor
}

func (c *Cam) GetDeviceSpecificArgs() map[string]any {
	return map[string]any{}
}

// HandleControl answers the streaming interface's probe and commit, and endpoint resets.
func (c *Cam) HandleControl(bmRequestType, bRequest uint8, wValue, wIndex, wLength uint16, data []byte) ([]byte, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	// CLEAR_FEATURE(ENDPOINT_HALT): Windows stops or restarts the stream. Start the next frame clean.
	if bmRequestType == 0x02 && bRequest == 0x01 {
		c.sending = nil
		return nil, true
	}
	if bmRequestType == 0x01 && bRequest == 0x0B { // SET_INTERFACE
		c.sending = nil
		return nil, true
	}
	if bmRequestType == 0x81 && bRequest == 0x0A { // GET_INTERFACE
		return []byte{0}, true
	}
	if uint8(wIndex) != interfaceStreaming || (bmRequestType != 0x21 && bmRequestType != 0xA1) {
		return nil, false
	}
	selector := uint8(wValue >> 8)
	if selector != controlProbe && selector != controlCommit {
		return nil, false
	}
	switch bRequest {
	case requestSetCur:
		// One format, one size, one rate: whatever is asked, the answer is the same.
		c.probe = c.defaultProbe()
		if selector == controlCommit {
			c.sending = nil
		}
		return nil, true
	case requestGetCur, requestGetMin, requestGetMax, requestGetDef:
		p := c.probe
		return p[:], true
	case requestGetRes:
		return make([]byte, probeSize), true
	case requestGetLen:
		return []byte{probeSize, 0}, true
	case requestGetInf:
		return []byte{0x03}, true // supports GET and SET
	}
	return nil, false
}
