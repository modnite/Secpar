// SPDX-License-Identifier: GPL-3.0-only
// Native Intel Quick Sync through oneVPL. Intel's dispatcher loads whichever GPU runtime is
// installed: oneVPL on Gen12 and newer, Media SDK on older GPUs. Frames stay in D3D11 memory.
// The vpl headers carry their own MIT license.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <Windows.h>
#include <d3d11.h>
#include <dxgi.h>
#include <vpl/mfx.h>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <deque>
#include <iterator>
#include <memory>
#include <new>
#include <thread>
#include <vector>

namespace {

/// One input surface. The encoder may keep it after the call (`surface.Data.Locked`).
struct Input {
    ID3D11Texture2D* texture = nullptr;
    mfxFrameSurface1 surface{};
};
/// One frame's output.
struct Output {
    mfxBitstream bits{};
    std::vector<mfxU8> buffer;
    mfxSyncPoint sync = nullptr;
};

// The runtime asks for its own (reconstruction, bitstream) frames through the allocator as well.
// Declining them makes it allocate those itself; input surfaces are ours and only need a handle.
mfxStatus MFX_CDECL alloc(mfxHDL, mfxFrameAllocRequest*, mfxFrameAllocResponse*) { return MFX_ERR_UNSUPPORTED; }
mfxStatus MFX_CDECL lock(mfxHDL, mfxMemId, mfxFrameData*) { return MFX_ERR_UNSUPPORTED; }
mfxStatus MFX_CDECL unlock(mfxHDL, mfxMemId, mfxFrameData*) { return MFX_ERR_UNSUPPORTED; }
mfxStatus MFX_CDECL handle(mfxHDL, mfxMemId mid, mfxHDL* out) {
    if (!mid || !out) return MFX_ERR_INVALID_HANDLE;
    // D3D11: the texture and its array index.
    auto* pair = reinterpret_cast<mfxHDLPair*>(out);
    pair->first = static_cast<Input*>(mid)->texture;
    pair->second = nullptr;
    return MFX_ERR_NONE;
}
mfxStatus MFX_CDECL release(mfxHDL, mfxFrameAllocResponse*) { return MFX_ERR_NONE; }

mfxU16 align(unsigned v, unsigned a) { return static_cast<mfxU16>((v + a - 1) / a * a); }

/// The runtime accepted sweeps at first and then refused to start or end one: later encoders in this
/// process recover with key frames from the start instead of failing on every loss.
std::atomic<bool> sweeps_refused{false};

/// Whether a running encoder changes its bitrate. Older runtimes refuse to in HEVC, except with a key
/// frame. (They do change it in VBR, but that starts well below the rate it is given.)
enum class Rate { Untried, Live, Fixed };
/// What worked for each codec with and without low power, so only the first stream tries them out.
std::atomic<Rate> rate_that_works[3][2]{};

/// The runtime refused to keep a picture or to go back to one, or hung on it: not again in this process.
std::atomic<bool> keeping_refused{false};
constexpr unsigned NEVER = ~0u;

/// What a frame's encoding is told about older pictures. The encoder may read it after the call.
struct Told {
    mfxEncodeCtrl control{};
    mfxExtAVCRefListCtrl list{};
    mfxExtBuffer* ext[1]{&list.Header};
    Told() {
        list.Header.BufferId = MFX_EXTBUFF_AVC_REFLIST_CTRL; list.Header.BufferSz = sizeof(list);
        for (auto& f : list.PreferredRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        for (auto& f : list.RejectedRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        for (auto& f : list.LongTermRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        control.ExtParam = ext; control.NumExtParam = 1;
    }
    template <class T> static void put(T& entry, unsigned order) { entry.FrameOrder = order; entry.PicStruct = MFX_PICSTRUCT_PROGRESSIVE; }
};

struct Encoder {
    mfxLoader loader = nullptr;
    mfxSession session = nullptr;
    ID3D11Device* device = nullptr;
    ID3D11DeviceContext* context = nullptr;
    mfxFrameAllocator allocator{};
    mfxVideoParam par{};
    mfxExtCodingOption co{};
    mfxExtCodingOption2 co2{};
    mfxExtCodingOption3 co3{};
    mfxExtVideoSignalInfo signal{};
    mfxExtBuffer* ext[5]{}; // four from params(), and the reset option in reset()
    /// Frames the encoder may keep before the first comes out. HEVC without low power answers "more
    /// data" to the first ones and gives their output with a later frame.
    static constexpr unsigned MOST_KEPT = 4;
    Input inputs[2 + MOST_KEPT];
    Output outputs[2 + MOST_KEPT];
    /// Frames in flight.
    unsigned count = 1;
    /// Outputs handed to the GPU, oldest first, and the frames taken in without one yet.
    std::deque<unsigned> queued;
    unsigned kept = 0;
    /// Capture times of the frames taken in, oldest first (they come out in the same order).
    std::deque<uint64_t> stamps;
    /// What else is known of those frames: the number of the kept picture (above bit 0) when it is one,
    /// and bit 0 when it was predicted from the kept one alone.
    std::deque<unsigned> marks;
    /// The mark of the frame `collect` gave last.
    unsigned mark = 0;
    std::vector<unsigned char> bytes;
    unsigned codec = 1, w = 0, h = 0, fps = 60;
    /// Fixed-function (VDENC) encoding. Older GPUs without it are much slower.
    bool low_power = true;
    /// Refresh on request (H.264): after a loss one intra band sweeps the picture, then stops.
    bool refresh = false;
    /// Refresh was on when the encoder opened; its marks can't be switched by a reset.
    bool marked = false;
    /// Frames the running sweep has left, of `sweep_length`. The length stays the same for the whole
    /// sweep: a reset with another one would move the band and leave part of the picture broken.
    unsigned sweep_left = 0, sweep_length = 0;

    /// HEVC without low power: keeps one picture a second, so that a loss heals with one frame predicted
    /// from it instead of a key frame. `keep` is what the next `renew` starts with.
    bool keeping = false, keep = false;
    /// Frames since the encoder started, the last key frame, and the kept picture, by that count.
    unsigned order = 0, key_at = 0, kept_at = NEVER;
    /// How many pictures were kept so far.
    unsigned kept_number = 0;
    std::deque<std::unique_ptr<Told>> told;
    /// Only where the runtime was seen to do it, and where every new bitrate starts it afresh anyway.
    bool can_keep() const { return codec == 2 && !low_power && control == Rate::Fixed && !keeping_refused; }

    /// The GPU never finished a frame. Closing can then wait without end.
    bool stuck = false;

    ~Encoder() {
        if (session) {
            MFXVideoENCODE_Close(session);
            MFXClose(session);
        }
        if (loader) MFXUnload(loader);
        for (auto& input : inputs) if (input.texture) input.texture->Release();
        if (context) context->Release();
        if (device) device->Release();
    }

    mfxStatus select(ID3D11Device* dev) {
        IDXGIDevice* dxgi = nullptr;
        IDXGIAdapter* adapter = nullptr;
        DXGI_ADAPTER_DESC desc{};
        HRESULT hr = dev->QueryInterface(__uuidof(IDXGIDevice), reinterpret_cast<void**>(&dxgi));
        if (SUCCEEDED(hr)) { hr = dxgi->GetAdapter(&adapter); dxgi->Release(); }
        if (SUCCEEDED(hr)) { hr = adapter->GetDesc(&desc); adapter->Release(); }
        if (FAILED(hr)) return MFX_ERR_DEVICE_FAILED;
        if (desc.VendorId != 0x8086) return MFX_ERR_UNSUPPORTED;
        loader = MFXLoad();
        if (!loader) return MFX_ERR_NOT_FOUND;
        auto filter = [&](const char* name, mfxU32 value) {
            mfxConfig config = MFXCreateConfig(loader);
            if (!config) return MFX_ERR_NULL_PTR;
            mfxVariant v{}; v.Version.Version = MFX_VARIANT_VERSION; v.Type = MFX_VARIANT_TYPE_U32; v.Data.U32 = value;
            return MFXSetConfigFilterProperty(config, reinterpret_cast<const mfxU8*>(name), v);
        };
        mfxStatus status = filter("mfxImplDescription.Impl", MFX_IMPL_TYPE_HARDWARE);
        if (status == MFX_ERR_NONE) status = filter("mfxImplDescription.AccelerationMode", MFX_ACCEL_MODE_VIA_D3D11);
        if (status == MFX_ERR_NONE) status = filter("mfxImplDescription.VendorID", 0x8086);
        if (status != MFX_ERR_NONE) return status;
        // The capture GPU's runtime: matched by LUID where the runtime reports one (oneVPL);
        // Media SDK runtimes don't, so the first of those stands in.
        int chosen = -1, unknown = -1;
        for (mfxU32 i = 0; chosen < 0; i++) {
            mfxHDL info = nullptr;
            const mfxStatus found = MFXEnumImplementations(loader, i, MFX_IMPLCAPS_DEVICE_ID_EXTENDED, &info);
            if (found == MFX_ERR_NOT_FOUND) break;
            if (found != MFX_ERR_NONE || !info) {
                mfxHDL plain = nullptr;
                if (MFXEnumImplementations(loader, i, MFX_IMPLCAPS_IMPLDESCSTRUCTURE, &plain) != MFX_ERR_NONE) break;
                MFXDispReleaseImplDescription(loader, plain);
                if (unknown < 0) unknown = static_cast<int>(i);
                continue;
            }
            const auto* id = static_cast<mfxExtendedDeviceId*>(info);
            if (id->LUIDValid && std::memcmp(id->DeviceLUID, &desc.AdapterLuid, sizeof(LUID)) == 0) chosen = static_cast<int>(i);
            else if (!id->LUIDValid && unknown < 0) unknown = static_cast<int>(i);
            MFXDispReleaseImplDescription(loader, info);
        }
        if (chosen < 0) chosen = unknown;
        if (chosen < 0) return MFX_ERR_NOT_FOUND;
        status = MFXCreateSession(loader, static_cast<mfxU32>(chosen), &session);
        if (status != MFX_ERR_NONE) return status;
        status = MFXVideoCORE_SetHandle(session, MFX_HANDLE_D3D11_DEVICE, dev);
        if (status != MFX_ERR_NONE) return status;
        allocator.pthis = this;
        allocator.Alloc = alloc; allocator.Lock = lock; allocator.Unlock = unlock;
        allocator.GetHDL = handle; allocator.Free = release;
        return MFXVideoCORE_SetFrameAllocator(session, &allocator);
    }

    Rate control = Rate::Untried;
    /// The highest bitrate this encoder takes. The runtime refuses a reset that changes the buffer's
    /// size or the delay, so both are set once, for this rate, and stay as they are under every other.
    unsigned most_kbps = 0;
    /// The buffer is for the opening bitrate alone. H.264 with few bits for its size starts that way:
    /// room for a raise costs it a little picture in the first second. The first raise makes the room.
    bool tight = false;
    /// Every viewer is close by, on a link with room: from the next start on, H.264 at `roomy_rate` may
    /// spend much more on a hard picture than on an easy one. Measured on an 8th gen chip at 1080p60, a
    /// buffer of 8 frames gives 4 to 7 dB more than one of 4 at 12 to 30 Mbps, and nothing at 8 and at 50.
    /// Its largest pictures are four times as big, which a link just fast enough would show as delay.
    bool roomy = false, big = false;
    bool roomy_rate(unsigned kbps) const {
        const double bits = kbps * 1000.0 / (double(w) * h * fps);
        return codec == 1 && low_power && fps > 30 && control != Rate::Fixed && bits >= 0.095 && bits < 0.32; // 12 to 40 Mbps at 1080p60
    }
    void room_for(unsigned kbps) {
        most_kbps = control == Rate::Fixed || tight ? kbps : kbps * 2;
        big = roomy && roomy_rate(kbps);
    }
    /// The lowest one. Far below the opening rate the buffer would let one busy picture block a bad link
    /// for half a second.
    unsigned least_kbps() const { return most_kbps / (big ? 8 : 16); }

    /// Bitrates above 65535 kbps need the multiplier (the fields are 16 bits).
    void rate(unsigned kbps) {
        const bool exact = control == Rate::Fixed || tight;
        // Two frames, and the least HEVC takes.
        const unsigned buffer_kb = exact ? std::max(most_kbps * 2 / fps / 8, 3u) : (most_kbps / fps / 8 + 1) * (big ? 4 : 2) + 1;
        const unsigned multiplier = std::max(most_kbps, buffer_kb) / 65536 + 1;
        par.mfx.BRCParamMultiplier = static_cast<mfxU16>(multiplier);
        par.mfx.TargetKbps = par.mfx.MaxKbps = static_cast<mfxU16>(kbps / multiplier);
        par.mfx.BufferSizeInKB = static_cast<mfxU16>(buffer_kb / multiplier);
        par.mfx.InitialDelayInKB = static_cast<mfxU16>(buffer_kb / multiplier / (exact ? 1 : big ? 4 : 2));
    }

    void params(unsigned kbps, unsigned target_usage, bool with_refresh) {
        par = {};
        par.AsyncDepth = static_cast<mfxU16>(count);
        par.IOPattern = MFX_IOPATTERN_IN_VIDEO_MEMORY;
        par.mfx.CodecId = codec == 1 ? MFX_CODEC_AVC : codec == 2 ? MFX_CODEC_HEVC : MFX_CODEC_AV1;
        par.mfx.CodecProfile = codec == 1 ? MFX_PROFILE_AVC_HIGH : codec == 2 ? MFX_PROFILE_HEVC_MAIN : MFX_PROFILE_AV1_MAIN;
        par.mfx.TargetUsage = static_cast<mfxU16>(target_usage);
        par.mfx.LowPower = low_power ? MFX_CODINGOPTION_ON : MFX_CODINGOPTION_OFF;
        par.mfx.RateControlMethod = MFX_RATECONTROL_CBR;
        par.mfx.GopPicSize = 0xFFFF; par.mfx.GopRefDist = 1; par.mfx.IdrInterval = 0;
        par.mfx.GopOptFlag = MFX_GOP_CLOSED; par.mfx.NumRefFrame = keeping ? 2 : 1; par.mfx.NumSlice = 1;
        rate(kbps);
        auto& info = par.mfx.FrameInfo;
        info.FourCC = MFX_FOURCC_NV12; info.ChromaFormat = MFX_CHROMAFORMAT_YUV420; info.PicStruct = MFX_PICSTRUCT_PROGRESSIVE;
        const unsigned a = codec == 1 ? 16 : 32;
        info.Width = align(w, a); info.Height = align(h, a);
        info.CropW = static_cast<mfxU16>(w); info.CropH = static_cast<mfxU16>(h);
        info.FrameRateExtN = fps; info.FrameRateExtD = 1;
        unsigned n = 0;
        co = {}; co.Header.BufferId = MFX_EXTBUFF_CODING_OPTION; co.Header.BufferSz = sizeof(co);
        co.NalHrdConformance = MFX_CODINGOPTION_OFF; co.AUDelimiter = MFX_CODINGOPTION_OFF;
        if (codec == 1) {
            co.PicTimingSEI = MFX_CODINGOPTION_OFF; co.VuiNalHrdParameters = MFX_CODINGOPTION_OFF;
            co.MaxDecFrameBuffering = 1;
            co.RecoveryPointSEI = with_refresh ? MFX_CODINGOPTION_ON : MFX_CODINGOPTION_OFF;
        }
        ext[n++] = &co.Header;
        co2 = {}; co2.Header.BufferId = MFX_EXTBUFF_CODING_OPTION2; co2.Header.BufferSz = sizeof(co2);
        co2.RepeatPPS = MFX_CODINGOPTION_OFF;
        // Otherwise H.264 silently stays above about 2 Mbps at 1080p60 (twice that in full colour),
        // which is more than a bad link carries.
        if (codec == 1) co2.BitrateLimit = MFX_CODINGOPTION_OFF;
        if (sweep_left) {
            co2.IntRefType = MFX_REFRESH_VERTICAL; co2.IntRefCycleSize = static_cast<mfxU16>(sweep_length);
        }
        ext[n++] = &co2.Header;
        co3 = {}; co3.Header.BufferId = MFX_EXTBUFF_CODING_OPTION3; co3.Header.BufferSz = sizeof(co3);
        co3.LowDelayBRC = MFX_CODINGOPTION_ON; co3.ScenarioInfo = MFX_SCENARIO_REMOTE_GAMING;
        ext[n++] = &co3.Header;
        signal = {}; signal.Header.BufferId = MFX_EXTBUFF_VIDEO_SIGNAL_INFO; signal.Header.BufferSz = sizeof(signal);
        signal.VideoFormat = 5; signal.VideoFullRange = 0; signal.ColourDescriptionPresent = 1;
        signal.ColourPrimaries = 1; signal.TransferCharacteristics = 1; signal.MatrixCoefficients = 1;
        ext[n++] = &signal.Header;
        par.ExtParam = ext; par.NumExtParam = static_cast<mfxU16>(n);
    }

    unsigned target_usage = MFX_TARGETUSAGE_BEST_SPEED;
    unsigned kbps_now = 0;

    /// Whether this runtime takes a vertical intra refresh band for this stream.
    bool refresh_supported(unsigned kbps) {
        sweep_left = sweep_length;
        params(kbps, target_usage, true);
        mfxVideoParam out = par;
        mfxExtCodingOption2 co2_out = co2;
        mfxExtCodingOption co_out = co;
        mfxExtCodingOption3 co3_out = co3;
        mfxExtVideoSignalInfo signal_out = signal;
        mfxExtBuffer* out_ext[4] = {&co_out.Header, &co2_out.Header, &co3_out.Header, &signal_out.Header};
        out.ExtParam = out_ext;
        const mfxStatus status = MFXVideoENCODE_Query(session, &par, &out);
        sweep_left = 0;
        return status >= MFX_ERR_NONE && co2_out.IntRefType == MFX_REFRESH_VERTICAL && co2_out.IntRefCycleSize > 0;
    }

    mfxStatus texture(Input& slot) {
        D3D11_TEXTURE2D_DESC d{};
        d.Width = par.mfx.FrameInfo.Width; d.Height = par.mfx.FrameInfo.Height;
        d.MipLevels = 1; d.ArraySize = 1; d.Format = DXGI_FORMAT_NV12; d.SampleDesc.Count = 1;
        d.Usage = D3D11_USAGE_DEFAULT; d.BindFlags = D3D11_BIND_DECODER;
        if (FAILED(device->CreateTexture2D(&d, nullptr, &slot.texture))) {
            d.BindFlags = D3D11_BIND_RENDER_TARGET;
            if (FAILED(device->CreateTexture2D(&d, nullptr, &slot.texture))) return MFX_ERR_MEMORY_ALLOC;
        }
        slot.surface.Info = par.mfx.FrameInfo;
        slot.surface.Data.MemId = &slot;
        return MFX_ERR_NONE;
    }

    void room(Output& slot) {
        const size_t size = std::max<size_t>(static_cast<size_t>(par.mfx.BufferSizeInKB) * par.mfx.BRCParamMultiplier * 1000 * 4,
                                             static_cast<size_t>(w) * h * 3 / 2);
        if (slot.buffer.size() >= size) return; // a raise can need more
        slot.buffer.resize(size);
        slot.bits.Data = slot.buffer.data(); slot.bits.MaxLength = static_cast<mfxU32>(size);
    }

    mfxStatus open(ID3D11Device* dev, unsigned kind, unsigned width, unsigned height, unsigned rate_fps, unsigned kbps,
                   unsigned preset, bool want_refresh, bool fallback, Rate with) {
        if (kind < 1 || kind > 3 || !width || !height || !rate_fps || !kbps) return MFX_ERR_INVALID_VIDEO_PARAM;
        codec = kind; w = width; h = height; fps = rate_fps; kbps_now = kbps;
        control = with;
        tight = kind == 1 && kbps * 1000.0 < 0.04 * width * height * rate_fps; // 5 Mbps at 1080p60
        room_for(kbps);
        // P1 (fastest) to P7 (best quality); oneVPL counts the other way, 7 fastest.
        target_usage = 8 - std::min(std::max(preset, 1u), 7u);
        // Without low power, two frames in flight let the GPU start the next while it finishes
        // the last (about 35-50 fps instead of 25-30 on GPUs that lack it), for one frame more delay.
        low_power = !fallback;
        count = fallback ? 2 : 1;
        mfxStatus status = select(dev);
        if (status != MFX_ERR_NONE) return status;
        device = dev; device->AddRef();
        device->GetImmediateContext(&context);
        sweep_length = std::max(fps / 10, 4u);
        marked = refresh = want_refresh && codec == 1 && !sweeps_refused && refresh_supported(kbps);
        status = start(kbps);
        if (status < MFX_ERR_NONE) return status;
        for (unsigned i = 0; i < count; i++) {
            status = texture(inputs[i]);
            if (status != MFX_ERR_NONE) return status;
        }
        // Whether this runtime changes the bitrate of a running encoder shows only when asked.
        if (control == Rate::Untried && (reset(kbps * 3 / 4) < MFX_ERR_NONE || reset(kbps) < MFX_ERR_NONE)) {
            rate_refused = true;
            return MFX_ERR_INCOMPATIBLE_VIDEO_PARAM;
        }
        return MFX_ERR_NONE;
    }
    mfxStatus start(unsigned kbps) {
        keeping = keep && can_keep();
        order = key_at = 0; kept_at = NEVER;
        const mfxStatus status = begin(kbps);
        if (keeping && status < MFX_ERR_NONE) keeping_refused = true;
        return status;
    }
    mfxStatus begin(unsigned kbps) {
        params(kbps, target_usage, marked);
        mfxStatus status = MFXVideoENCODE_Query(session, &par, &par);
        if (status < MFX_ERR_NONE) return status;
        // Query may drop what the runtime can't do; low power must stay what was asked for.
        if ((par.mfx.LowPower == MFX_CODINGOPTION_ON) != low_power && par.mfx.LowPower != MFX_CODINGOPTION_UNKNOWN) return MFX_ERR_UNSUPPORTED;
        status = MFXVideoENCODE_Init(session, &par);
        if (status < MFX_ERR_NONE) return status;
        mfxVideoParam actual{};
        if (MFXVideoENCODE_GetVideoParam(session, &actual) == MFX_ERR_NONE) {
            par.mfx.BufferSizeInKB = actual.mfx.BufferSizeInKB;
            par.mfx.BRCParamMultiplier = std::max<mfxU16>(actual.mfx.BRCParamMultiplier, 1);
        }
        return MFX_ERR_NONE;
    }
    /// `open` failed only because the bitrate can't change.
    bool rate_refused = false;

    /// Brings out the frames the encoder still keeps: a reset would lose them.
    mfxStatus flush() {
        while (kept) {
            const mfxStatus status = encode(nullptr, nullptr);
            if (status == MFX_ERR_MORE_DATA) break; // nothing kept after all
            if (status < MFX_ERR_NONE) return status;
        }
        while (kept) { stamps.pop_back(); marks.pop_back(); kept--; }
        return MFX_ERR_NONE;
    }

    /// Reapplies the parameters: without a new sequence (bitrate, start or end of a sweep), or with
    /// one, which starts with a key frame.
    mfxStatus reset(unsigned kbps, bool sequence = false) {
        const mfxStatus out = flush();
        if (out < MFX_ERR_NONE) return out;
        params(kbps, target_usage, marked);
        // Init already validated these; Reset keeps the same session, so the picture stays without a new sequence.
        mfxExtEncoderResetOption keep{}; keep.Header.BufferId = MFX_EXTBUFF_ENCODER_RESET_OPTION; keep.Header.BufferSz = sizeof(keep);
        keep.StartNewSequence = sequence ? MFX_CODINGOPTION_ON : MFX_CODINGOPTION_OFF;
        ext[par.NumExtParam] = &keep.Header; par.NumExtParam++;
        const mfxStatus status = MFXVideoENCODE_Reset(session, &par);
        par.NumExtParam--;
        return status;
    }

    /// A new bitrate with a key frame, after `bitrate` refused it. Quicker than another encoder. A
    /// failure can leave this one stopped.
    mfxStatus renew(unsigned kbps) {
        if (!kbps) return MFX_ERR_INVALID_VIDEO_PARAM;
        sweep_left = 0; // the key frame heals what it was for
        // A cut fits the buffer, up to where one busy picture would block the link for long.
        // One that keeps pictures counts its frames from the start.
        if (keeping || keep || control != Rate::Fixed || kbps > most_kbps || kbps < most_kbps / 4 || reset(kbps, true) < MFX_ERR_NONE) {
            mfxStatus status = flush();
            if (status < MFX_ERR_NONE) return status;
            for (const unsigned index : queued) if ((status = wait(outputs[index])) != MFX_ERR_NONE) return status;
            MFXVideoENCODE_Close(session);
            tight = false;
            room_for(kbps);
            if ((status = start(kbps)) < MFX_ERR_NONE) return status;
        }
        kbps_now = kbps;
        return MFX_ERR_NONE;
    }

    mfxStatus bitrate(unsigned kbps) {
        if (!kbps) return MFX_ERR_INVALID_VIDEO_PARAM;
        // The host starts over for these. Until then this one goes on as it was.
        if (control == Rate::Fixed || kbps > most_kbps || kbps < least_kbps()) return MFX_ERR_INCOMPATIBLE_VIDEO_PARAM;
        // A running sweep ends first (a tenth of a second); its last reset brings the new rate.
        if (sweep_left) { kbps_now = kbps; return MFX_ERR_NONE; }
        // Waiting frames finish under the old rate first.
        const mfxStatus status = reset(kbps);
        if (status >= MFX_ERR_NONE) kbps_now = kbps;
        return status;
    }

    /// Takes the oldest frame in flight: waits for it and copies its bytes.
    mfxStatus wait(Output& slot) {
        if (!slot.sync) return MFX_ERR_NONE;
        mfxStatus status = MFX_WRN_IN_EXECUTION;
        for (int tries = 0; status == MFX_WRN_IN_EXECUTION && tries < 2; tries++) status = MFXVideoCORE_SyncOperation(session, slot.sync, 1000);
        slot.sync = nullptr;
        stuck |= status == MFX_WRN_IN_EXECUTION;
        if (keeping && status != MFX_ERR_NONE) keeping_refused = true;
        return status > MFX_ERR_NONE ? MFX_ERR_ABORTED : status;
    }

    mfxStatus drain(uint64_t* stamp, bool* key, uint64_t* timings) {
        const unsigned index = queued.front();
        queued.pop_front();
        Output& slot = outputs[index];
        auto before = std::chrono::steady_clock::now();
        const mfxStatus status = wait(slot);
        if (timings) timings[2] = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - before).count();
        if (status != MFX_ERR_NONE) return status;
        before = std::chrono::steady_clock::now();
        try { bytes.assign(slot.bits.Data + slot.bits.DataOffset, slot.bits.Data + slot.bits.DataOffset + slot.bits.DataLength); }
        catch (...) { return MFX_ERR_MEMORY_ALLOC; }
        if (timings) timings[4] = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - before).count();
        *key = (slot.bits.FrameType & (MFX_FRAMETYPE_IDR | MFX_FRAMETYPE_I)) != 0;
        *stamp = stamps.front(); stamps.pop_front();
        mark = marks.front(); marks.pop_front();
        slot.bits.DataOffset = slot.bits.DataLength = 0;
        return MFX_ERR_NONE;
    }

    /// A frame that had to come out before the next could go in, for `collect`.
    bool early = false, early_key = false;
    uint64_t early_stamp = 0;
    unsigned early_mark = 0;

    /// Hands a frame to the GPU; `collect` takes what comes out.
    /// `mode`: 0 a normal frame, 1 a key frame, 2 start a refresh sweep, 3 predict from the kept picture.
    mfxStatus push(ID3D11Texture2D* source, uint64_t stamp, unsigned mode, uint64_t* timings) {
        if (!source) return MFX_ERR_NULL_PTR;
        early = false;
        // A slot whose frame is still out has to come back first.
        if (queued.size() + kept >= count && !queued.empty()) {
            const mfxStatus status = drain(&early_stamp, &early_key, timings);
            if (status != MFX_ERR_NONE) return status;
            early = true; early_mark = mark;
        }
        return submit(source, stamp, mode, timings);
    }

    /// 1 when a frame came out, 0 when it is still in flight (two frames in flight), below 0 on error.
    int collect(uint64_t* out_stamp, bool* key, uint64_t* timings) {
        if (early) { early = false; *out_stamp = early_stamp; *key = early_key; mark = early_mark; return 1; }
        if (queued.empty() || queued.size() + kept < count) return 0;
        const mfxStatus status = drain(out_stamp, key, timings);
        return status == MFX_ERR_NONE ? 1 : status;
    }

    mfxStatus submit(ID3D11Texture2D* source, uint64_t stamp, unsigned mode, uint64_t* timings) {
        // The band has crossed the picture: stop, so a still desktop doesn't show it passing. A loss
        // during a sweep may have hit what the band already passed, so that one starts over.
        const bool start = mode == 2 && refresh;
        if (sweep_left && (--sweep_left == 0 || start)) {
            sweep_left = 0;
            const mfxStatus status = reset(kbps_now);
            if (status < MFX_ERR_NONE) { refresh = false; sweeps_refused = true; return status; }
        }
        if (start) {
            // The sweep heals a client's loss in about a tenth of a second; the client keeps its
            // last good picture up meanwhile.
            sweep_left = sweep_length;
            if (reset(kbps_now) < MFX_ERR_NONE) {
                // Refused after all: a key frame heals this loss and the ones after it.
                sweep_left = 0; refresh = false; sweeps_refused = true;
                const mfxStatus status = reset(kbps_now);
                if (status < MFX_ERR_NONE) return status;
                mode = 1;
            }
        }
        Input* free = nullptr;
        for (auto& input : inputs) {
            if (input.surface.Data.Locked) continue;
            if (!input.texture) { const mfxStatus status = texture(input); if (status != MFX_ERR_NONE) return status; }
            free = &input;
            break;
        }
        if (!free) return MFX_ERR_MORE_SURFACE;
        Input& slot = *free;
        auto before = std::chrono::steady_clock::now();
        D3D11_BOX box{0, 0, 0, w, h, 1};
        context->CopySubresourceRegion(slot.texture, 0, 0, 0, 0, source, 0, &box);
        if (timings) timings[0] = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - before).count();
        slot.surface.Data.TimeStamp = stamp;
        mfxEncodeCtrl key{};
        mfxEncodeCtrl* control = nullptr;
        unsigned note = 0;
        if (mode == 3 && kept_at == NEVER) mode = 1;
        if (mode == 1) {
            key.FrameType = MFX_FRAMETYPE_I | MFX_FRAMETYPE_IDR | MFX_FRAMETYPE_REF;
            control = &key;
            key_at = order; kept_at = NEVER;
        } else if (keeping) {
            const bool due = kept_at == NEVER ? order - key_at >= 2 : order - kept_at >= fps;
            if (mode == 3 || due) {
                told.push_back(std::make_unique<Told>());
                if (told.size() > std::size(outputs) + 1) told.pop_front();
                Told& t = *told.back();
                control = &t.control;
                if (mode == 3) {
                    // The frame before is the only other one it has.
                    if (order - 1 != kept_at) Told::put(t.list.RejectedRefList[0], order - 1);
                    Told::put(t.list.PreferredRefList[0], kept_at);
                    t.list.NumRefIdxL0Active = 1;
                    note = 1;
                } else {
                    Told::put(t.list.LongTermRefList[0], order); // the one kept before goes
                    kept_at = order;
                    note = ++kept_number << 1;
                }
            }
        }
        slot.surface.Data.FrameOrder = order++;
        before = std::chrono::steady_clock::now();
        stamps.push_back(stamp);
        marks.push_back(note);
        kept++;
        mfxStatus status = encode(control, &slot.surface);
        if (status == MFX_ERR_MORE_DATA && kept <= MOST_KEPT) status = MFX_ERR_NONE; // it keeps this one for now
        if (timings) timings[1] = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - before).count();
        if (keeping && status < MFX_ERR_NONE) keeping_refused = true;
        return status < MFX_ERR_NONE ? status : MFX_ERR_NONE;
    }

    /// One call to the encoder, with a frame or (null) for one it kept. Any output joins `queued`.
    mfxStatus encode(mfxEncodeCtrl* control, mfxFrameSurface1* surface) {
        unsigned index = 0;
        while (index < std::size(outputs) && std::find(queued.begin(), queued.end(), index) != queued.end()) index++;
        if (index == std::size(outputs)) return MFX_ERR_NOT_ENOUGH_BUFFER;
        Output& out = outputs[index];
        room(out);
        out.sync = nullptr;
        mfxStatus status;
        for (int tries = 0;; tries++) {
            status = MFXVideoENCODE_EncodeFrameAsync(session, control, surface, &out.bits, &out.sync);
            if (status != MFX_WRN_DEVICE_BUSY || tries == 100) break;
            Sleep(1);
        }
        if (status < MFX_ERR_NONE) return status;
        if (!out.sync) return MFX_ERR_ABORTED;
        queued.push_back(index);
        if (kept) kept--;
        return MFX_ERR_NONE;
    }
};

} // namespace

extern "C" {
/// `preset` is 1 (fastest) to 7 (best quality). Low power first, then (H.264/HEVC) without it on
/// older GPUs that lack the fixed-function encoder; refresh first within each.
void* secpar_qsv_open(ID3D11Device* dev, unsigned codec, unsigned w, unsigned h, unsigned fps, unsigned kbps,
                      unsigned preset, bool allow_refresh, int* status) noexcept {
    *status = MFX_ERR_INVALID_VIDEO_PARAM;
    try {
        for (bool fallback : {false, true}) {
            if (fallback && codec == 3) break;
            if (codec < 1 || codec > 3) break;
            auto& works = rate_that_works[codec - 1][fallback];
            for (Rate control = works;;) {
                auto encoder = std::make_unique<Encoder>();
                *status = encoder->open(dev, codec, w, h, fps, kbps, preset, allow_refresh, fallback, control);
                if (*status >= MFX_ERR_NONE) {
                    if (control != Rate::Untried) return encoder.release();
                    // Trying it out leaves the rate control below the target for a while: start afresh.
                    works = control = Rate::Live;
                    continue;
                }
                if (*status == MFX_ERR_UNSUPPORTED && !encoder->session) return nullptr; // not an Intel GPU
                if (!encoder->rate_refused) break;
                works = control = Rate::Fixed;
            }
        }
        return nullptr;
    } catch (...) { *status = MFX_ERR_MEMORY_ALLOC; return nullptr; }
}
int secpar_qsv_submit(void* ptr, ID3D11Texture2D* tex, uint64_t stamp, unsigned mode, uint64_t* timings) noexcept {
    try {
        const mfxStatus status = static_cast<Encoder*>(ptr)->push(tex, stamp, mode, timings);
        return status < MFX_ERR_NONE ? status : 0;
    } catch (...) { return MFX_ERR_MEMORY_ALLOC; }
}
int secpar_qsv_collect(void* ptr, const unsigned char** data, unsigned* size, uint64_t* out_stamp, bool* key, uint64_t* timings) noexcept {
    try {
        auto* enc = static_cast<Encoder*>(ptr);
        const int got = enc->collect(out_stamp, key, timings);
        if (got == 1) { *data = enc->bytes.data(); *size = static_cast<unsigned>(enc->bytes.size()); }
        return got;
    } catch (...) { return MFX_ERR_MEMORY_ALLOC; }
}
int secpar_qsv_bitrate(void* ptr, unsigned kbps) noexcept {
    try { return static_cast<Encoder*>(ptr)->bitrate(kbps); } catch (...) { return MFX_ERR_MEMORY_ALLOC; }
}
int secpar_qsv_renew(void* ptr, unsigned kbps) noexcept {
    try { return static_cast<Encoder*>(ptr)->renew(kbps); } catch (...) { return MFX_ERR_MEMORY_ALLOC; }
}
/// From the next `renew` on: keeps a picture every second to go back to (mode 3), or stops doing so.
/// False when it can't.
bool secpar_qsv_keep(void* ptr, bool on) noexcept {
    auto* enc = static_cast<Encoder*>(ptr);
    enc->keep = on && enc->can_keep();
    return enc->keep == on;
}
/// Whether the viewers are all close by. True when starting over at the present bitrate would give a
/// better picture for it.
bool secpar_qsv_roomy(void* ptr, bool on) noexcept {
    auto* enc = static_cast<Encoder*>(ptr);
    enc->roomy = on;
    return on && !enc->big && enc->roomy_rate(enc->kbps_now);
}
/// The number of the picture it would go back to now, 0 without one.
unsigned secpar_qsv_kept(void* ptr) noexcept {
    const auto* enc = static_cast<Encoder*>(ptr);
    return enc->keeping && enc->kept_at != NEVER ? enc->kept_number : 0;
}
/// Of the frame `collect` gave last: its number as a kept picture (above bit 0), and bit 0 when it was
/// predicted from the kept one alone.
unsigned secpar_qsv_mark(void* ptr) noexcept { return static_cast<Encoder*>(ptr)->mark; }
bool secpar_qsv_refresh(void* ptr) noexcept { return static_cast<Encoder*>(ptr)->refresh; }
bool secpar_qsv_low_power(void* ptr) noexcept { return static_cast<Encoder*>(ptr)->low_power; }
unsigned secpar_qsv_slots(void* ptr) noexcept { return static_cast<Encoder*>(ptr)->count; }
void secpar_qsv_close(void* ptr) noexcept {
    auto* enc = static_cast<Encoder*>(ptr);
    if (!enc || !enc->stuck) { delete enc; return; }
    // On its own thread, so the stream goes on with a new encoder. Without a thread it is left as it is.
    try { std::thread([enc] { delete enc; }).detach(); } catch (...) {}
}
}
