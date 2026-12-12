// SPDX-License-Identifier: GPL-3.0-only

package secparmic

import (
	"bytes"
	"context"
	"testing"

	"github.com/Alia5/VIIPER/usbip"
)

func read(m *Mic) []byte { return m.HandleTransfer(context.Background(), endpointIn, usbip.DirIn, nil) }

func TestSilenceUntilPrimedThenVoice(t *testing.T) {
	m := New(nil, "Phone")
	tone := make([]int16, primeSamples)
	for i := range tone {
		tone[i] = 1000
	}
	m.Write(tone[:PacketSamples])
	for i := range make([]int, 3) {
		if p := read(m); len(p) != packetBytes || !bytes.Equal(p, make([]byte, packetBytes)) {
			t.Fatalf("packet %d: want silence while filling", i)
		}
	}
	m.Write(tone)
	if p := read(m); p[0] != 0xE8 || p[1] != 0x03 {
		t.Fatalf("want the queued voice once primed, got % x", p[:4])
	}
}

func TestQueueNeverBuildsUpLatency(t *testing.T) {
	m := New(nil, "")
	m.Write(make([]int16, maxSamples+500))
	if q := m.Queued(); q > maxSamples {
		t.Fatalf("queue %d past the cap", q)
	}
}

func TestMuteFromWindows(t *testing.T) {
	m := New(nil, "")
	if _, ok := m.HandleControl(0x21, requestSetCur, uint16(controlMute)<<8, uint16(featureUnitID)<<8, 1, []byte{1}); !ok {
		t.Fatal("mute not handled")
	}
	tone := make([]int16, primeSamples)
	for i := range tone {
		tone[i] = 1000
	}
	m.Write(tone)
	if p := read(m); !bytes.Equal(p, make([]byte, packetBytes)) {
		t.Fatal("muted microphone still sends voice")
	}
}

func TestDescriptorNamesAndLengths(t *testing.T) {
	d := New(nil, "Pixel 8").GetDescriptor()
	if d.Strings[2] != "Secpar Microphone (Pixel 8)" {
		t.Fatalf("product %q", d.Strings[2])
	}
	total := 0
	for _, cd := range d.Interfaces[0].ClassDescriptors {
		total += len(cd.Bytes())
	}
	if header := d.Interfaces[0].ClassDescriptors[0].Payload; int(header[3]) != total {
		t.Fatalf("header total %d, descriptors add up to %d", header[3], total)
	}
	if ProductName("") != "Secpar Microphone" {
		t.Fatal("empty name")
	}
}
