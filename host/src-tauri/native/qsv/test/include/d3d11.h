#pragma once
#include "dxgi.h"
#define __uuidof(x) 0
enum { DXGI_FORMAT_NV12, D3D11_USAGE_DEFAULT, D3D11_BIND_DECODER, D3D11_BIND_RENDER_TARGET };
struct D3D11_TEXTURE2D_DESC {
    UINT Width, Height, MipLevels, ArraySize; int Format; struct { UINT Count, Quality; } SampleDesc; int Usage; UINT BindFlags;
};
struct D3D11_BOX { UINT left, top, front, right, bottom, back; };
struct ID3D11Texture2D { int refs = 1; void Release() { if (--refs == 0) delete this; } };
struct ID3D11DeviceContext {
    void CopySubresourceRegion(ID3D11Texture2D*, UINT, UINT, UINT, UINT, ID3D11Texture2D*, UINT, const D3D11_BOX*) {}
    void Release() {}
};
struct ID3D11Device {
    IDXGIDevice dxgi;
    ID3D11DeviceContext context;
    HRESULT QueryInterface(int, void** out) { *out = &dxgi; return 0; }
    void GetImmediateContext(ID3D11DeviceContext** c) { *c = &context; }
    HRESULT CreateTexture2D(const D3D11_TEXTURE2D_DESC*, void*, ID3D11Texture2D** t) { *t = new ID3D11Texture2D; return 0; }
    void AddRef() {}
    void Release() {}
};
