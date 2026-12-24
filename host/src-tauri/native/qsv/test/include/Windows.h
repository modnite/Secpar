// Just enough of the Windows and D3D11 headers to compile the Quick Sync bridge on Linux.
#pragma once
#include <chrono>
#include <cstdint>
#include <cstring>
#include <thread>
using HRESULT = int32_t;
using UINT = unsigned;
#define SUCCEEDED(hr) ((hr) >= 0)
#define FAILED(hr) ((hr) < 0)
struct LUID { uint32_t LowPart; int32_t HighPart; };
inline void Sleep(unsigned ms) { std::this_thread::sleep_for(std::chrono::milliseconds(ms)); }
