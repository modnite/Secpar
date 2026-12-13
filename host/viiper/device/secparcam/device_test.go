// SPDX-License-Identifier: GPL-3.0-only

package secparcam

import (
	"bytes"
	"context"
	"testing"
	"time"

	"github.com/Alia5/VIIPER/usbip"
)

func read(c *Cam) []byte {
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	return c.HandleTransfer(ctx, endpointIn, usbip.DirIn, nil)
}

func TestAFrameGoesOutInPayloadsWithOneFIDAndEOFLast(t *testing.T) {
	c := New(nil, "Phone")
	frame := bytes.Repeat([]byte{0xAB}, PayloadSize*2+100)
	frame[0], frame[1] = 0xFF, 0xD8
	c.Frame(frame)
	var got []byte
	var fid byte
	for i := 0; ; i++ {
		p := read(c)
		if len(p) < 2 || p[0] != 2 || p[1]&headerEOH == 0 {
			t.Fatalf("payload %d: bad header % x", i, p[:min(len(p), 2)])
		}
		if i == 0 {
			fid = p[1] & headerFID
		} else if p[1]&headerFID != fid {
			t.Fatal("FID changed inside a frame")
		}
		got = append(got, p[2:]...)
		if p[1]&headerEOF != 0 {
			break
		}
		if i > 5 {
			t.Fatal("no EOF")
		}
	}
	if !bytes.Equal(got, frame) {
		t.Fatal("frame came out changed")
	}
	// No new frame: the last one is repeated, with the other FID.
	p := read(c)
	if p == nil || p[1]&headerFID == fid {
		t.Fatal("want the last frame again with a new FID")
	}
}

func TestProbeAndCommitAnswer(t *testing.T) {
	c := New(nil, "")
	if _, ok := c.HandleControl(0x21, requestSetCur, controlProbe<<8, interfaceStreaming, probeSize, make([]byte, probeSize)); !ok {
		t.Fatal("probe SET_CUR not handled")
	}
	p, ok := c.HandleControl(0xA1, requestGetCur, controlProbe<<8, interfaceStreaming, probeSize, nil)
	if !ok || len(p) != probeSize || p[2] != 1 || p[3] != 1 {
		t.Fatalf("probe GET_CUR % x", p)
	}
}

func TestDescriptorLengthsAddUp(t *testing.T) {
	d := New(nil, "").GetDescriptor()
	sum := func(i int) int {
		n := 0
		for _, cd := range d.Interfaces[i].ClassDescriptors {
			n += len(cd.Bytes())
		}
		return n
	}
	vc := d.Interfaces[0].ClassDescriptors[0].Payload
	if got := int(vc[3]) | int(vc[4])<<8; got != sum(0) {
		t.Fatalf("VC total %d, descriptors add up to %d", got, sum(0))
	}
	vs := d.Interfaces[1].ClassDescriptors[0].Payload
	if got := int(vs[2]) | int(vs[3])<<8; got != sum(1) {
		t.Fatalf("VS total %d, descriptors add up to %d", got, sum(1))
	}
}

// Each client's camera is its own USB device to Windows, so it keeps that client's name.
func TestEachNameGetsItsOwnSerial(t *testing.T) {
	a, b := New(nil, "Laptop"), New(nil, "Phone")
	if a.descriptor.Device.ISerialNumber == 0 {
		t.Fatal("no serial number string")
	}
	sa, sb := a.descriptor.Strings[a.descriptor.Device.ISerialNumber], b.descriptor.Strings[b.descriptor.Device.ISerialNumber]
	if sa == "" || sa == sb {
		t.Fatalf("serials %q and %q", sa, sb)
	}
	if SerialNumber(" laptop ") != sa {
		t.Fatal("the same name must keep its serial")
	}
}
