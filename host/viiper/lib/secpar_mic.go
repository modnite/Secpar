// SPDX-License-Identifier: GPL-3.0-only
//
// Secpar's addition to libVIIPER: the virtual microphone (device/secparmic).

package main

/*
#include <stdint.h>
#include <stdlib.h>

typedef uintptr_t USBServerHandle;

typedef uintptr_t SecparMicHandle;
*/
import "C"
import (
	"context"
	"fmt"
	"log/slog"
	"runtime/cgo"
	"slices"
	"unsafe"

	"github.com/Alia5/VIIPER/device"
	"github.com/Alia5/VIIPER/device/secparmic"
	"github.com/Alia5/VIIPER/internal/server/api"
)

// CreateSecparMic adds a microphone (USB Audio Class 1, mono, 48 kHz, 16-bit) to the bus.
// @param name UTF-8 name shown after "Secpar Microphone"; NULL or empty for none.
//
//export CreateSecparMic
func CreateSecparMic(
	serverHandle C.USBServerHandle,
	outDeviceHandle *C.SecparMicHandle,
	busID uint32,
	autoAttachLocalhost bool,
	name *C.char,
) bool {
	sh := cgo.Handle(serverHandle)
	shw, ok := sh.Value().(*usbServerHandleWrapper)
	if !ok {
		return false
	}
	bus := shw.s.GetBus(busID)
	if bus == nil {
		return false
	}
	d := secparmic.New(&device.CreateOptions{}, goStringOrEmpty(name))
	devCtx, err := bus.Add(d)
	if err != nil {
		return false
	}
	exportMeta := device.GetDeviceMeta(devCtx)
	if exportMeta == nil {
		return false
	}
	if autoAttachLocalhost {
		err := api.AttachLocalhostClient(context.Background(), exportMeta, shw.s.GetListenPort(), true, slog.Default())
		if err != nil {
			slog.Error("failed to auto-attach localhost client", "error", err)
			_ = shw.s.RemoveDeviceByID(exportMeta.BusID, fmt.Sprintf("%d", exportMeta.DevID))
			return false
		}
	}
	wrapper := &deviceHandleWrapper{device: d, exportMeta: exportMeta, usbServer: shw}
	*outDeviceHandle = C.SecparMicHandle(cgo.NewHandle(wrapper))
	shw.mtx.Lock()
	defer shw.mtx.Unlock()
	shw.deviceHandles[busID] = append(shw.deviceHandles[busID], deviceHandle(*outDeviceHandle))
	return true
}

// SecparMicWrite queues mono 48 kHz signed 16-bit samples.
//
//export SecparMicWrite
func SecparMicWrite(handle C.SecparMicHandle, pcm *C.int16_t, samples uint32) bool {
	dhw, ok := cgo.Handle(handle).Value().(*deviceHandleWrapper)
	if !ok {
		return false
	}
	mic, ok := dhw.device.(*secparmic.Mic)
	if !ok {
		return false
	}
	if samples == 0 || pcm == nil {
		return true
	}
	mic.Write(slices.Clone(unsafe.Slice((*int16)(unsafe.Pointer(pcm)), samples)))
	return true
}

// RemoveSecparMic takes the microphone off the bus.
//
//export RemoveSecparMic
func RemoveSecparMic(handle C.SecparMicHandle) bool {
	dh := cgo.Handle(handle)
	dhw, ok := dh.Value().(*deviceHandleWrapper)
	if !ok {
		return false
	}
	if err := dhw.usbServer.s.RemoveDeviceByID(dhw.exportMeta.BusID, fmt.Sprintf("%d", dhw.exportMeta.DevID)); err != nil {
		return false
	}
	shw := dhw.usbServer
	busID := dhw.exportMeta.BusID
	shw.mtx.Lock()
	defer shw.mtx.Unlock()
	shw.deviceHandles[busID] = slices.DeleteFunc(shw.deviceHandles[busID], func(h deviceHandle) bool {
		return h == deviceHandle(handle)
	})
	dh.Delete()
	return true
}
