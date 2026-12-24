// SPDX-License-Identifier: GPL-3.0-only
//
// Secpar's addition to libVIIPER: the virtual camera (device/secparcam).

package main

/*
#include <stdint.h>
#include <stdlib.h>

typedef uintptr_t USBServerHandle;

typedef uintptr_t SecparCamHandle;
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
	"github.com/Alia5/VIIPER/device/secparcam"
	"github.com/Alia5/VIIPER/internal/server/api"
)

// CreateSecparCam adds a camera (USB Video Class 1.1, MJPEG 1280x720, 30 fps) to the bus.
// @param name UTF-8 name shown after "Secpar Camera"; NULL or empty for none.
//
//export CreateSecparCam
func CreateSecparCam(
	serverHandle C.USBServerHandle,
	outDeviceHandle *C.SecparCamHandle,
	busID uint32,
	autoAttachLocalhost bool,
	name *C.char,
) bool {
	return createCam(serverHandle, outDeviceHandle, busID, autoAttachLocalhost, name, secparcam.SD)
}

// CreateSecparCamHd is CreateSecparCam for a camera of 1920x1080.
//
//export CreateSecparCamHd
func CreateSecparCamHd(
	serverHandle C.USBServerHandle,
	outDeviceHandle *C.SecparCamHandle,
	busID uint32,
	autoAttachLocalhost bool,
	name *C.char,
) bool {
	return createCam(serverHandle, outDeviceHandle, busID, autoAttachLocalhost, name, secparcam.HD)
}

func createCam(
	serverHandle C.USBServerHandle,
	outDeviceHandle *C.SecparCamHandle,
	busID uint32,
	autoAttachLocalhost bool,
	name *C.char,
	size secparcam.Size,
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
	d := secparcam.New(&device.CreateOptions{}, goStringOrEmpty(name), size)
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
	*outDeviceHandle = C.SecparCamHandle(cgo.NewHandle(wrapper))
	shw.mtx.Lock()
	defer shw.mtx.Unlock()
	shw.deviceHandles[busID] = append(shw.deviceHandles[busID], deviceHandle(*outDeviceHandle))
	return true
}

// SecparCamFrame hands the camera one JPEG picture of its size.
//
//export SecparCamFrame
func SecparCamFrame(handle C.SecparCamHandle, jpeg *C.uint8_t, size uint32) bool {
	dhw, ok := cgo.Handle(handle).Value().(*deviceHandleWrapper)
	if !ok {
		return false
	}
	cam, ok := dhw.device.(*secparcam.Cam)
	if !ok {
		return false
	}
	if size == 0 || jpeg == nil || size > secparcam.HD.MaxFrame() {
		return false
	}
	cam.Frame(slices.Clone(unsafe.Slice((*byte)(unsafe.Pointer(jpeg)), size)))
	return true
}

// RemoveSecparCam takes the camera off the bus.
//
//export RemoveSecparCam
func RemoveSecparCam(handle C.SecparCamHandle) bool {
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
