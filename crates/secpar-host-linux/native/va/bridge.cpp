// The encoder for the host (src/va_own.rs). libva is loaded when it is first needed: a computer without
// it, or without an Intel chip, runs the host all the same.
#include <dlfcn.h>
#include <va/va.h>
#include <va/va_enc_h264.h>
#include <va/va_enc_hevc.h>
#include <fcntl.h>
#include <cstdio>
#include <memory>
#include <mutex>
#include <string>
#include <unistd.h>
#include <utility>

#define VA_FUNCTIONS(F) F(Initialize) F(ErrorStr) F(QueryVendorString) F(GetConfigAttributes) F(CreateConfig) F(DestroyConfig) \
    F(CreateContext) F(DestroyContext) F(CreateSurfaces) F(DestroySurfaces) F(CreateBuffer) F(DestroyBuffer) F(BeginPicture) \
    F(RenderPicture) F(EndPicture) F(SyncSurface) F(MapBuffer) F(UnmapBuffer) F(DeriveImage) F(DestroyImage)
namespace {
struct Library {
#define F(name) decltype(&::va##name) name = nullptr;
    VA_FUNCTIONS(F)
#undef F
    VAStatus (*SyncBuffer)(VADisplay, VABufferID, uint64_t) = nullptr; // from libva 2.9 on
    VADisplay (*GetDisplayDRM)(int) = nullptr;
    // GStreamer's, for pictures that are on the chip already.
    unsigned (*surface)(void*) = nullptr;
    void* (*display_of)(void*) = nullptr;
    VADisplay (*handle)(void*) = nullptr;
    bool good = false, gst = false;
    Library() {
        void* va = dlopen("libva.so.2", RTLD_NOW | RTLD_LOCAL);
        void* drm = dlopen("libva-drm.so.2", RTLD_NOW | RTLD_LOCAL);
        if (!va || !drm) return;
        good = true;
#define F(name) name = reinterpret_cast<decltype(name)>(dlsym(va, "va" #name)); good &= name != nullptr;
        VA_FUNCTIONS(F)
#undef F
        SyncBuffer = reinterpret_cast<decltype(SyncBuffer)>(dlsym(va, "vaSyncBuffer"));
        GetDisplayDRM = reinterpret_cast<decltype(GetDisplayDRM)>(dlsym(drm, "vaGetDisplayDRM"));
        good &= GetDisplayDRM != nullptr;
        if (void* g = dlopen("libgstva-1.0.so.0", RTLD_NOW | RTLD_LOCAL)) {
            surface = reinterpret_cast<decltype(surface)>(dlsym(g, "gst_va_memory_get_surface"));
            display_of = reinterpret_cast<decltype(display_of)>(dlsym(g, "gst_va_memory_peek_display"));
            handle = reinterpret_cast<decltype(handle)>(dlsym(g, "gst_va_display_get_va_dpy"));
            gst = surface && display_of && handle;
        }
    }
};
const Library& lib() { static const Library l; return l; }
VAStatus sync_buffer(VADisplay d, VABufferID b, uint64_t t) { return lib().SyncBuffer ? lib().SyncBuffer(d, b, t) : VA_STATUS_ERROR_UNIMPLEMENTED; }
}
#define vaGetConfigAttributes lib().GetConfigAttributes
#define vaCreateConfig lib().CreateConfig
#define vaDestroyConfig lib().DestroyConfig
#define vaCreateContext lib().CreateContext
#define vaDestroyContext lib().DestroyContext
#undef vaCreateSurfaces
#define vaCreateSurfaces lib().CreateSurfaces
#define vaDestroySurfaces lib().DestroySurfaces
#define vaCreateBuffer lib().CreateBuffer
#define vaDestroyBuffer lib().DestroyBuffer
#define vaBeginPicture lib().BeginPicture
#define vaRenderPicture lib().RenderPicture
#define vaEndPicture lib().EndPicture
#define vaSyncSurface lib().SyncSurface
#define vaSyncBuffer sync_buffer
#define vaMapBuffer lib().MapBuffer
#define vaUnmapBuffer lib().UnmapBuffer
#define vaDeriveImage lib().DeriveImage
#define vaDestroyImage lib().DestroyImage
#include "encoder.hpp"

namespace {
struct Own {
    secpar_va::Encoder encoder;
    unsigned next = 0;
    std::vector<uint8_t> out[secpar_va::Encoder::DEPTH];
    Own(VADisplay d, const secpar_va::Settings& s) : encoder(d, s) {}
};
void tell(char* to, size_t room, const char* what, VAStatus status) {
    if (to && room) snprintf(to, room, "%s: %s", what ? what : "failed", lib().good ? lib().ErrorStr(status) : "no libva");
}
}

extern "C" {
struct SecparVaOptions { uint32_t hevc, low_power, width, height, fps, kbps, quality, buffer_ms; };

/// Opens the chip behind a render node once for the whole process. Null when there is none, or its driver
/// is another than Intel's current one.
void* secpar_va_display(const char* node) {
    static std::mutex lock;
    static std::vector<std::pair<std::string, VADisplay>> open_ones;
    const std::lock_guard<std::mutex> held(lock);
    for (const auto& [name, display] : open_ones) if (name == node) return display;
    if (!lib().good) return nullptr;
    VADisplay display = nullptr;
    const int fd = ::open(node, O_RDWR | O_CLOEXEC);
    if (fd >= 0) {
        int major, minor;
        display = lib().GetDisplayDRM(fd);
        if (display && lib().Initialize(display, &major, &minor) != VA_STATUS_SUCCESS) display = nullptr;
        const char* vendor = display ? lib().QueryVendorString(display) : nullptr;
        if (!vendor || !strstr(vendor, "iHD")) display = nullptr;
        if (!display) ::close(fd);
    }
    open_ones.emplace_back(node, display);
    return display;
}
/// The picture and the display of a GStreamer VA memory. Null when it can't be told.
void* secpar_va_of_memory(void* memory, uint32_t* surface) {
    if (!lib().gst) return nullptr;
    void* owner = lib().display_of(memory);
    *surface = lib().surface(memory);
    return owner && *surface != VA_INVALID_SURFACE ? lib().handle(owner) : nullptr;
}
int secpar_va_takes_memory() { return lib().good && lib().gst; }

void* secpar_va_open(void* display, const SecparVaOptions* o, char* error, size_t room) {
    if (!lib().good || !display) { tell(error, room, "open", VA_STATUS_ERROR_INVALID_DISPLAY); return nullptr; }
    secpar_va::Settings s;
    s.hevc = o->hevc; s.low_power = o->low_power; s.width = o->width; s.height = o->height; s.fps = o->fps; s.kbps = o->kbps; s.quality = o->quality; s.buffer_ms = o->buffer_ms;
    auto own = std::make_unique<Own>(display, s);
    if (own->encoder.open()) return own.release();
    tell(error, room, own->encoder.failed, own->encoder.status);
    return nullptr;
}
void secpar_va_close(void* own) { delete static_cast<Own*>(own); }
void secpar_va_like(void* own, uint32_t bits) { static_cast<Own*>(own)->encoder.like(bits); }
void secpar_va_bitrate(void* own, uint32_t kbps, uint32_t buffer_ms) { static_cast<Own*>(own)->encoder.bitrate(kbps, buffer_ms); }

/// Copies an NV12 picture to the chip. The answer is its surface; VA_INVALID_SURFACE when that failed.
uint32_t secpar_va_upload(void* own, const uint8_t* y, size_t y_stride, const uint8_t* uv, size_t uv_stride, char* error, size_t room) {
    auto& o = *static_cast<Own*>(own); auto& e = o.encoder;
    if (e.inputs.empty() && !e.make_inputs()) { tell(error, room, e.failed, e.status); return VA_INVALID_SURFACE; }
    const VASurfaceID to = e.inputs[o.next++ % e.inputs.size()];
    if (e.upload(to, y, y_stride, uv, uv_stride)) return to;
    tell(error, room, e.failed, e.status);
    return VA_INVALID_SURFACE;
}
/// `from`: 0 the last picture, 1 the kept one, 2 none (a key frame). `key` says what it became.
int secpar_va_submit(void* own, uint32_t surface, int from, int keep, int* key, char* error, size_t room) {
    auto& e = static_cast<Own*>(own)->encoder;
    // The picture can turn out to be a key frame, and then it is kept too.
    const bool key_next = from == 2 || (from == 1 ? !e.has_kept() : !e.has_last());
    const int at = e.submit(surface, from == 0 ? secpar_va::From::Last : from == 1 ? secpar_va::From::Kept : secpar_va::From::Nothing, keep == 1 || (keep == 2 && key_next));
    if (at < 0) tell(error, room, e.failed, e.status);
    *key = e.was_key;
    return at;
}
/// Waits for picture `at`. Its bytes stay until that number is submitted again.
const uint8_t* secpar_va_collect(void* own, int at, uint32_t surface, size_t* size, char* error, size_t room) {
    auto& o = *static_cast<Own*>(own); auto& out = o.out[at];
    const char* why = nullptr; VAStatus status = VA_STATUS_SUCCESS;
    if (!o.encoder.collect(at, surface, out, why, status)) { tell(error, room, why, status); return nullptr; }
    *size = out.size();
    return out.data();
}
}
