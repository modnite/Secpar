#pragma once
#include "Windows.h"
struct DXGI_ADAPTER_DESC { UINT VendorId; LUID AdapterLuid; };
struct IDXGIAdapter {
    unsigned vendor = 0x8086;
    HRESULT GetDesc(DXGI_ADAPTER_DESC* d) { *d = {vendor, {7, 0}}; return 0; }
    void Release() {}
};
struct IDXGIDevice {
    IDXGIAdapter adapter;
    HRESULT GetAdapter(IDXGIAdapter** a) { *a = &adapter; return 0; }
    void Release() {}
};
