// SPDX-License-Identifier: GPL-3.0-only
// Native AMD AMF: the driver's runtime (amfrt64.dll) is loaded when a stream starts. The encoder
// reads the converted D3D11 texture in place. The AMF headers carry their own MIT license.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <Windows.h>
#include <d3d11.h>
#include <AMF/core/Factory.h>
#include <AMF/components/VideoEncoderVCE.h>
#include <AMF/components/VideoEncoderHEVC.h>
#include <AMF/components/VideoEncoderAV1.h>
#include <AMF/components/ColorSpace.h>
#include <algorithm>
#include <chrono>
#include <climits>
#include <cstdint>
#include <memory>
#include <vector>

namespace {

/// The same settings under each codec's own property names.
struct Names {
    const wchar_t *component, *usage, *preset, *rc, *target, *peak, *vbv, *fullness, *size, *rate, *refs, *hrd, *filler,
        *preencode, *range, *out_profile, *out_transfer, *out_primaries, *in_profile, *in_transfer, *in_primaries, *type_out;
};
const Names avc{AMFVideoEncoderVCE_AVC, AMF_VIDEO_ENCODER_USAGE, AMF_VIDEO_ENCODER_QUALITY_PRESET, AMF_VIDEO_ENCODER_RATE_CONTROL_METHOD,
    AMF_VIDEO_ENCODER_TARGET_BITRATE, AMF_VIDEO_ENCODER_PEAK_BITRATE, AMF_VIDEO_ENCODER_VBV_BUFFER_SIZE, AMF_VIDEO_ENCODER_INITIAL_VBV_BUFFER_FULLNESS,
    AMF_VIDEO_ENCODER_FRAMESIZE, AMF_VIDEO_ENCODER_FRAMERATE, AMF_VIDEO_ENCODER_MAX_NUM_REFRAMES, AMF_VIDEO_ENCODER_ENFORCE_HRD,
    AMF_VIDEO_ENCODER_FILLER_DATA_ENABLE, AMF_VIDEO_ENCODER_PREENCODE_ENABLE, AMF_VIDEO_ENCODER_OUTPUT_FULL_RANGE_COLOR,
    AMF_VIDEO_ENCODER_OUTPUT_COLOR_PROFILE, AMF_VIDEO_ENCODER_OUTPUT_TRANSFER_CHARACTERISTIC, AMF_VIDEO_ENCODER_OUTPUT_COLOR_PRIMARIES,
    AMF_VIDEO_ENCODER_INPUT_COLOR_PROFILE, AMF_VIDEO_ENCODER_INPUT_TRANSFER_CHARACTERISTIC, AMF_VIDEO_ENCODER_INPUT_COLOR_PRIMARIES,
    AMF_VIDEO_ENCODER_OUTPUT_DATA_TYPE};
const Names hevc{AMFVideoEncoder_HEVC, AMF_VIDEO_ENCODER_HEVC_USAGE, AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET, AMF_VIDEO_ENCODER_HEVC_RATE_CONTROL_METHOD,
    AMF_VIDEO_ENCODER_HEVC_TARGET_BITRATE, AMF_VIDEO_ENCODER_HEVC_PEAK_BITRATE, AMF_VIDEO_ENCODER_HEVC_VBV_BUFFER_SIZE, AMF_VIDEO_ENCODER_HEVC_INITIAL_VBV_BUFFER_FULLNESS,
    AMF_VIDEO_ENCODER_HEVC_FRAMESIZE, AMF_VIDEO_ENCODER_HEVC_FRAMERATE, AMF_VIDEO_ENCODER_HEVC_MAX_NUM_REFRAMES, AMF_VIDEO_ENCODER_HEVC_ENFORCE_HRD,
    AMF_VIDEO_ENCODER_HEVC_FILLER_DATA_ENABLE, AMF_VIDEO_ENCODER_HEVC_PREENCODE_ENABLE, AMF_VIDEO_ENCODER_HEVC_OUTPUT_FULL_RANGE_COLOR,
    AMF_VIDEO_ENCODER_HEVC_OUTPUT_COLOR_PROFILE, AMF_VIDEO_ENCODER_HEVC_OUTPUT_TRANSFER_CHARACTERISTIC, AMF_VIDEO_ENCODER_HEVC_OUTPUT_COLOR_PRIMARIES,
    AMF_VIDEO_ENCODER_HEVC_INPUT_COLOR_PROFILE, AMF_VIDEO_ENCODER_HEVC_INPUT_TRANSFER_CHARACTERISTIC, AMF_VIDEO_ENCODER_HEVC_INPUT_COLOR_PRIMARIES,
    AMF_VIDEO_ENCODER_HEVC_OUTPUT_DATA_TYPE};
const Names av1{AMFVideoEncoder_AV1, AMF_VIDEO_ENCODER_AV1_USAGE, AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET, AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_METHOD,
    AMF_VIDEO_ENCODER_AV1_TARGET_BITRATE, AMF_VIDEO_ENCODER_AV1_PEAK_BITRATE, AMF_VIDEO_ENCODER_AV1_VBV_BUFFER_SIZE, AMF_VIDEO_ENCODER_AV1_INITIAL_VBV_BUFFER_FULLNESS,
    AMF_VIDEO_ENCODER_AV1_FRAMESIZE, AMF_VIDEO_ENCODER_AV1_FRAMERATE, AMF_VIDEO_ENCODER_AV1_MAX_NUM_REFRAMES, AMF_VIDEO_ENCODER_AV1_ENFORCE_HRD,
    AMF_VIDEO_ENCODER_AV1_FILLER_DATA, AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_PREENCODE, AMF_VIDEO_ENCODER_AV1_OUTPUT_FULL_RANGE_COLOR,
    AMF_VIDEO_ENCODER_AV1_OUTPUT_COLOR_PROFILE, AMF_VIDEO_ENCODER_AV1_OUTPUT_TRANSFER_CHARACTERISTIC, AMF_VIDEO_ENCODER_AV1_OUTPUT_COLOR_PRIMARIES,
    AMF_VIDEO_ENCODER_AV1_INPUT_COLOR_PROFILE, AMF_VIDEO_ENCODER_AV1_INPUT_TRANSFER_CHARACTERISTIC, AMF_VIDEO_ENCODER_AV1_INPUT_COLOR_PRIMARIES,
    AMF_VIDEO_ENCODER_AV1_OUTPUT_FRAME_TYPE};

struct Encoder {
    HMODULE library = nullptr;
    amf::AMFFactory* factory = nullptr;
    amf::AMFContextPtr context;
    amf::AMFComponentPtr encoder;
    const Names* n = &avc;
    unsigned codec = 1, w = 0, h = 0, fps = 60, kbps = 0;
    /// AMF's own presets: speed, balanced, quality, and high quality where the codec has it.
    unsigned preset = 0;
    bool ultra = true;
    std::vector<unsigned char> bytes;

    ~Encoder() {
        if (encoder) encoder->Terminate();
        encoder = nullptr;
        if (context) context->Terminate();
        context = nullptr;
        if (library) FreeLibrary(library);
    }

    template <typename T> AMF_RESULT set(const wchar_t* name, T value) { return encoder->SetProperty(name, value); }

    void rate(unsigned rate_kbps) {
        const amf_int64 bits = static_cast<amf_int64>(rate_kbps) * 1000;
        set(n->target, bits);
        set(n->peak, bits);
        // Two frames of buffer, as with NVENC: one made busy frames take a big quality jump.
        set(n->vbv, std::max<amf_int64>(bits * 2 / fps, 20000));
    }

    AMF_RESULT open(ID3D11Device* dev, unsigned kind, unsigned width, unsigned height, unsigned rate_fps, unsigned rate_kbps,
                    unsigned quality, bool fallback) {
        if (kind < 1 || kind > 3 || !width || !height || !rate_fps || !rate_kbps) return AMF_INVALID_ARG;
        codec = kind; w = width; h = height; fps = rate_fps; kbps = rate_kbps; preset = quality; ultra = !fallback;
        n = codec == 1 ? &avc : codec == 2 ? &hevc : &av1;
        library = LoadLibraryExW(AMF_DLL_NAME, nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!library) return AMF_NO_DEVICE;
        auto init = reinterpret_cast<AMFInit_Fn>(GetProcAddress(library, AMF_INIT_FUNCTION_NAME));
        if (!init) return AMF_NOT_SUPPORTED;
        AMF_RESULT r = init(AMF_FULL_VERSION, &factory);
        if (r != AMF_OK) return r;
        r = factory->CreateContext(&context);
        if (r != AMF_OK) return r;
        r = context->InitDX11(dev, amf::AMF_DX11_1);
        if (r != AMF_OK) r = context->InitDX11(dev, amf::AMF_DX11_0);
        if (r != AMF_OK) return r;
        r = factory->CreateComponent(context, n->component, &encoder);
        if (r != AMF_OK) return r;
        // Usage first: it resets the other properties to its own defaults.
        if (codec == 1) r = set(n->usage, ultra ? AMF_VIDEO_ENCODER_USAGE_ULTRA_LOW_LATENCY : AMF_VIDEO_ENCODER_USAGE_LOW_LATENCY);
        else if (codec == 2) r = set(n->usage, ultra ? AMF_VIDEO_ENCODER_HEVC_USAGE_ULTRA_LOW_LATENCY : AMF_VIDEO_ENCODER_HEVC_USAGE_LOW_LATENCY);
        else r = set(n->usage, ultra ? AMF_VIDEO_ENCODER_AV1_USAGE_ULTRA_LOW_LATENCY : AMF_VIDEO_ENCODER_AV1_USAGE_LOW_LATENCY);
        if (r != AMF_OK) return r;
        // Speed, balanced, quality, high quality (0-3), each codec's own numbering.
        if (codec == 1) {
            static const amf_int64 p[] = {AMF_VIDEO_ENCODER_QUALITY_PRESET_SPEED, AMF_VIDEO_ENCODER_QUALITY_PRESET_BALANCED,
                AMF_VIDEO_ENCODER_QUALITY_PRESET_QUALITY, AMF_VIDEO_ENCODER_QUALITY_PRESET_HIGH_QUALITY};
            set(n->preset, p[std::min(preset, 3u)]);
            set(AMF_VIDEO_ENCODER_PROFILE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_PROFILE_HIGH));
            set(AMF_VIDEO_ENCODER_B_PIC_PATTERN, static_cast<amf_int64>(0));
            set(AMF_VIDEO_ENCODER_IDR_PERIOD, static_cast<amf_int64>(INT_MAX));
            set(AMF_VIDEO_ENCODER_LOWLATENCY_MODE, true);
            set(AMF_VIDEO_ENCODER_CABAC_ENABLE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_CABAC));
            set(n->rc, static_cast<amf_int64>(AMF_VIDEO_ENCODER_RATE_CONTROL_METHOD_CBR));
        } else if (codec == 2) {
            static const amf_int64 p[] = {AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_SPEED, AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_BALANCED,
                AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_QUALITY, AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_HIGH_QUALITY};
            set(n->preset, p[std::min(preset, 3u)]);
            set(AMF_VIDEO_ENCODER_HEVC_PROFILE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_HEVC_PROFILE_MAIN));
            set(AMF_VIDEO_ENCODER_HEVC_GOP_SIZE, static_cast<amf_int64>(INT_MAX));
            set(AMF_VIDEO_ENCODER_HEVC_NUM_GOPS_PER_IDR, static_cast<amf_int64>(1));
            set(AMF_VIDEO_ENCODER_HEVC_HEADER_INSERTION_MODE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_HEVC_HEADER_INSERTION_MODE_IDR_ALIGNED));
            set(AMF_VIDEO_ENCODER_HEVC_LOWLATENCY_MODE, true);
            set(AMF_VIDEO_ENCODER_HEVC_NOMINAL_RANGE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_HEVC_NOMINAL_RANGE_STUDIO));
            set(n->rc, static_cast<amf_int64>(AMF_VIDEO_ENCODER_HEVC_RATE_CONTROL_METHOD_CBR));
        } else {
            static const amf_int64 p[] = {AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_SPEED, AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_BALANCED,
                AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_QUALITY, AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_HIGH_QUALITY};
            set(n->preset, p[std::min(preset, 3u)]);
            set(AMF_VIDEO_ENCODER_AV1_PROFILE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_AV1_PROFILE_MAIN));
            set(AMF_VIDEO_ENCODER_AV1_GOP_SIZE, static_cast<amf_int64>(INT_MAX));
            set(AMF_VIDEO_ENCODER_AV1_HEADER_INSERTION_MODE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_AV1_HEADER_INSERTION_MODE_KEY_FRAME_ALIGNED));
            set(AMF_VIDEO_ENCODER_AV1_ENCODING_LATENCY_MODE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_AV1_ENCODING_LATENCY_MODE_LOWEST_LATENCY));
            // Any size: without this, RDNA3 pads the picture to 64x16 and the client sees the pad.
            set(AMF_VIDEO_ENCODER_AV1_ALIGNMENT_MODE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_AV1_ALIGNMENT_MODE_NO_RESTRICTIONS));
            set(AMF_VIDEO_ENCODER_AV1_B_PIC_PATTERN, static_cast<amf_int64>(0));
            set(n->rc, static_cast<amf_int64>(AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_METHOD_CBR));
        }
        set(n->size, ::AMFConstructSize(static_cast<amf_int32>(w), static_cast<amf_int32>(h)));
        set(n->rate, ::AMFConstructRate(fps, 1));
        set(n->refs, static_cast<amf_int64>(1));
        set(n->hrd, false);
        set(n->filler, false);
        if (codec == 3) set(n->preencode, static_cast<amf_int64>(0)); else set(n->preencode, false);
        set(n->fullness, static_cast<amf_int64>(64));
        rate(kbps);
        // BT.709, limited range, as the converter writes it.
        set(n->range, false);
        set(n->in_profile, static_cast<amf_int64>(AMF_VIDEO_CONVERTER_COLOR_PROFILE_709));
        set(n->out_profile, static_cast<amf_int64>(AMF_VIDEO_CONVERTER_COLOR_PROFILE_709));
        set(n->in_transfer, static_cast<amf_int64>(AMF_COLOR_TRANSFER_CHARACTERISTIC_BT709));
        set(n->out_transfer, static_cast<amf_int64>(AMF_COLOR_TRANSFER_CHARACTERISTIC_BT709));
        set(n->in_primaries, static_cast<amf_int64>(AMF_COLOR_PRIMARIES_BT709));
        set(n->out_primaries, static_cast<amf_int64>(AMF_COLOR_PRIMARIES_BT709));
        return encoder->Init(amf::AMF_SURFACE_NV12, static_cast<amf_int32>(w), static_cast<amf_int32>(h));
    }

    AMF_RESULT bitrate(unsigned rate_kbps) {
        if (!rate_kbps) return AMF_INVALID_ARG;
        // Rate control properties change on a running encoder: the next frame uses them.
        const amf_int64 bits = static_cast<amf_int64>(rate_kbps) * 1000;
        AMF_RESULT r = set(n->target, bits);
        if (r == AMF_OK) r = set(n->peak, bits);
        if (r == AMF_OK) r = set(n->vbv, std::max<amf_int64>(bits * 2 / fps, 20000));
        if (r == AMF_OK) kbps = rate_kbps;
        return r;
    }

    /// The surface inside the encoder. It wraps the converter's texture, held until its output is out.
    amf::AMFSurfacePtr surface;
    using Clock = std::chrono::steady_clock;
    static void lap(uint64_t* timings, unsigned slot, Clock::time_point& clock) {
        const auto now = Clock::now();
        if (timings) timings[slot] = std::chrono::duration_cast<std::chrono::microseconds>(now - clock).count();
        clock = now;
    }

    /// Hands a frame to the GPU; `collect` waits for its bytes. `timings`: submit, wait for output,
    /// copy (µs, slots 1, 2, 4).
    AMF_RESULT submit(ID3D11Texture2D* tex, uint64_t stamp, bool idr, uint64_t* timings) {
        if (!tex) return AMF_INVALID_ARG;
        surface = nullptr;
        AMF_RESULT r = context->CreateSurfaceFromDX11Native(tex, &surface, nullptr);
        if (r != AMF_OK) return r;
        surface->SetPts(static_cast<amf_pts>(stamp));
        if (idr) {
            if (codec == 1) {
                surface->SetProperty(AMF_VIDEO_ENCODER_FORCE_PICTURE_TYPE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_PICTURE_TYPE_IDR));
                surface->SetProperty(AMF_VIDEO_ENCODER_INSERT_SPS, true);
                surface->SetProperty(AMF_VIDEO_ENCODER_INSERT_PPS, true);
            } else if (codec == 2) {
                surface->SetProperty(AMF_VIDEO_ENCODER_HEVC_FORCE_PICTURE_TYPE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_HEVC_PICTURE_TYPE_IDR));
                surface->SetProperty(AMF_VIDEO_ENCODER_HEVC_INSERT_HEADER, true);
            } else {
                surface->SetProperty(AMF_VIDEO_ENCODER_AV1_FORCE_FRAME_TYPE, static_cast<amf_int64>(AMF_VIDEO_ENCODER_AV1_FORCE_FRAME_TYPE_KEY));
                surface->SetProperty(AMF_VIDEO_ENCODER_AV1_FORCE_INSERT_SEQUENCE_HEADER, true);
            }
        }
        auto clock = Clock::now();
        for (int tries = 0;; tries++) {
            r = encoder->SubmitInput(surface);
            if (r != AMF_INPUT_FULL || tries == 1000) break;
            Sleep(1);
        }
        lap(timings, 1, clock);
        return r == AMF_NEED_MORE_INPUT ? AMF_OK : r;
    }

    AMF_RESULT collect(uint64_t* out_stamp, bool* key, uint64_t* timings) {
        auto clock = Clock::now();
        AMF_RESULT r = AMF_OK;
        // Low-latency usage hands each frame back before the next goes in.
        amf::AMFDataPtr data;
        const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
        for (;;) {
            r = encoder->QueryOutput(&data);
            if (data) break;
            if (r != AMF_OK && r != AMF_REPEAT && r != AMF_NEED_MORE_INPUT) return r;
            if (std::chrono::steady_clock::now() > deadline) return AMF_FAIL;
            Sleep(0);
        }
        surface = nullptr;
        lap(timings, 2, clock);
        amf::AMFBufferPtr buffer(data);
        if (!buffer) return AMF_INVALID_DATA_TYPE;
        const auto* begin = static_cast<const unsigned char*>(buffer->GetNative());
        bytes.assign(begin, begin + buffer->GetSize());
        lap(timings, 4, clock);
        amf_int64 type = -1;
        buffer->GetProperty(n->type_out, &type);
        if (codec == 1) *key = type == AMF_VIDEO_ENCODER_OUTPUT_DATA_TYPE_IDR || type == AMF_VIDEO_ENCODER_OUTPUT_DATA_TYPE_I;
        else if (codec == 2) *key = type == AMF_VIDEO_ENCODER_HEVC_OUTPUT_DATA_TYPE_IDR || type == AMF_VIDEO_ENCODER_HEVC_OUTPUT_DATA_TYPE_I;
        else *key = type == AMF_VIDEO_ENCODER_AV1_OUTPUT_FRAME_TYPE_KEY || type == AMF_VIDEO_ENCODER_AV1_OUTPUT_FRAME_TYPE_INTRA_ONLY;
        *out_stamp = static_cast<uint64_t>(buffer->GetPts());
        return AMF_OK;
    }
};

} // namespace

extern "C" {
/// `quality` 0-3: speed, balanced, quality, high quality. Ultra-low-latency usage first, then
/// low latency for older GPUs that refuse it.
void* secpar_amf_open(ID3D11Device* dev, unsigned codec, unsigned w, unsigned h, unsigned fps, unsigned kbps,
                      unsigned quality, int* status) noexcept {
    try {
        for (bool fallback : {false, true}) {
            auto encoder = std::make_unique<Encoder>();
            *status = encoder->open(dev, codec, w, h, fps, kbps, quality, fallback);
            if (*status == AMF_OK) return encoder.release();
            if (!encoder->library || !encoder->encoder) return nullptr; // no AMD runtime, or no such codec
        }
        return nullptr;
    } catch (...) { *status = AMF_OUT_OF_MEMORY; return nullptr; }
}
int secpar_amf_submit(void* ptr, ID3D11Texture2D* tex, uint64_t stamp, bool idr, uint64_t* timings) noexcept {
    try { return static_cast<int>(static_cast<Encoder*>(ptr)->submit(tex, stamp, idr, timings)); } catch (...) { return AMF_OUT_OF_MEMORY; }
}
int secpar_amf_collect(void* ptr, const unsigned char** data, unsigned* size, uint64_t* out_stamp, bool* key, uint64_t* timings) noexcept {
    try {
        auto* enc = static_cast<Encoder*>(ptr);
        const AMF_RESULT r = enc->collect(out_stamp, key, timings);
        if (r != AMF_OK) return static_cast<int>(r);
        *data = enc->bytes.data(); *size = static_cast<unsigned>(enc->bytes.size());
        return 0;
    } catch (...) { return AMF_OUT_OF_MEMORY; }
}
int secpar_amf_bitrate(void* ptr, unsigned kbps) noexcept {
    try { return static_cast<int>(static_cast<Encoder*>(ptr)->bitrate(kbps)); } catch (...) { return AMF_OUT_OF_MEMORY; }
}
bool secpar_amf_ultra(void* ptr) noexcept { return static_cast<Encoder*>(ptr)->ultra; }
void secpar_amf_close(void* ptr) noexcept { delete static_cast<Encoder*>(ptr); }
}
