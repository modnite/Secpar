// The Quick Sync bridge against a simulated oneVPL runtime. Run by scripts/test-quick-sync-bridge.sh.
// The runtime here is as strict as Intel's documentation allows: it may keep frames, a reset drops
// what it still keeps, and a refresh band starts over whenever a reset changes the sweep. What a reset
// refuses follows Intel's published Media SDK (mfx_h264_encode_hw.cpp, hevcehw_base_legacy.cpp).
#include "../bridge.cpp"
#include <cstdio>
#include <cstdlib>
#include <future>
#include <map>

#define CHECK(x) do { if (!(x)) { std::printf("%s:%d: %s\n", __FILE__, __LINE__, #x); std::exit(1); } } while (0)

struct Frame { uint64_t stamp; bool key; unsigned band, length, kbps; uint64_t from[2]; }; // from: what it was predicted from
struct Ref { unsigned order; uint64_t stamp; bool kept; };
std::promise<void> closing, let_go; // a close that waits for a frame that never comes
struct Runtime {
    // What this runtime does.
    unsigned keeps = 0, busy = 0;
    bool hangs = false;
    bool low_power = true, refuse_sweeps = false, refuse_rates = false, hevc_cbr_fixed = false;
    // What the bridge did.
    std::deque<Frame> held;
    std::map<mfxU64, mfxBitstream*> running;
    unsigned opened = 0, method = 0, codec = 0, buffer = 0, delay = 0, fps = 0;
    unsigned length = 0, band = 0, kbps = 0, resets = 0, lost = 0;
    mfxU64 next = 1;
    bool first = true;
    unsigned refs = 1, order = 0, told = 0;
    std::vector<Ref> has; // the pictures it can predict from
} rt;

static const mfxExtCodingOption2& option2(const mfxVideoParam* p) {
    for (int i = 0; i < p->NumExtParam; i++)
        if (p->ExtParam[i]->BufferId == MFX_EXTBUFF_CODING_OPTION2) return *reinterpret_cast<mfxExtCodingOption2*>(p->ExtParam[i]);
    std::abort();
}

/// The rate control as the runtime reads it, after its own corrections.
static void read(const mfxVideoParam* p, unsigned& kbps, unsigned& buffer, unsigned& delay) {
    const unsigned m = std::max<unsigned>(p->mfx.BRCParamMultiplier, 1);
    kbps = p->mfx.TargetKbps * m; buffer = p->mfx.BufferSizeInKB * m; delay = p->mfx.InitialDelayInKB * m;
    const unsigned fps = p->mfx.FrameInfo.FrameRateExtN;
    if (p->mfx.CodecId == MFX_CODEC_AVC && option2(p).BitrateLimit != MFX_CODINGOPTION_OFF)
        kbps = std::max(kbps, unsigned(12.0 * p->mfx.FrameInfo.Width * p->mfx.FrameInfo.Height * fps / 1000 / 700));
    if (buffer < 2 * (kbps / fps / 8)) buffer = 2 * (kbps / fps / 8) + 1;
    if (delay >= buffer) delay = buffer / 2;
}

extern "C" {
mfxLoader MFXLoad() { return reinterpret_cast<mfxLoader>(1); }
void MFXUnload(mfxLoader) {}
mfxConfig MFXCreateConfig(mfxLoader) { return reinterpret_cast<mfxConfig>(1); }
mfxStatus MFXSetConfigFilterProperty(mfxConfig, const mfxU8*, mfxVariant) { return MFX_ERR_NONE; }
mfxStatus MFXEnumImplementations(mfxLoader, mfxU32 i, mfxImplCapsDeliveryFormat, mfxHDL* out) {
    static mfxExtendedDeviceId id;
    if (i) return MFX_ERR_NOT_FOUND;
    const LUID luid{7, 0};
    id.LUIDValid = 1; std::memcpy(id.DeviceLUID, &luid, sizeof(luid));
    *out = &id;
    return MFX_ERR_NONE;
}
mfxStatus MFXDispReleaseImplDescription(mfxLoader, mfxHDL) { return MFX_ERR_NONE; }
mfxStatus MFXCreateSession(mfxLoader, mfxU32, mfxSession* s) { *s = reinterpret_cast<mfxSession>(1); return MFX_ERR_NONE; }
mfxStatus MFXClose(mfxSession) { return MFX_ERR_NONE; }
mfxStatus MFXVideoCORE_SetHandle(mfxSession, mfxHandleType, mfxHDL) { return MFX_ERR_NONE; }
mfxStatus MFXVideoCORE_SetFrameAllocator(mfxSession, mfxFrameAllocator*) { return MFX_ERR_NONE; }
mfxStatus MFXVideoENCODE_Query(mfxSession, mfxVideoParam* in, mfxVideoParam* out) {
    if (in->mfx.LowPower == MFX_CODINGOPTION_ON && !rt.low_power) return MFX_ERR_UNSUPPORTED;
    (void)out;
    return MFX_ERR_NONE;
}
mfxStatus MFXVideoENCODE_Init(mfxSession, mfxVideoParam* p) {
    read(p, rt.kbps, rt.buffer, rt.delay);
    rt.method = p->mfx.RateControlMethod; rt.codec = p->mfx.CodecId; rt.opened++;
    rt.refs = p->mfx.NumRefFrame; rt.order = 0; rt.has.clear();
    return MFX_ERR_NONE;
}
mfxStatus MFXVideoENCODE_Close(mfxSession) {
    rt.lost += rt.held.size(); rt.held.clear(); rt.running.clear(); rt.first = true; // nothing comes out after this
    if (rt.hangs) { closing.set_value(); let_go.get_future().wait(); }
    return MFX_ERR_NONE;
}
mfxStatus MFXVideoENCODE_GetVideoParam(mfxSession, mfxVideoParam* p) { p->mfx.BufferSizeInKB = 60; p->mfx.BRCParamMultiplier = 1; return MFX_ERR_NONE; }
mfxStatus MFXVideoENCODE_Reset(mfxSession, mfxVideoParam* p) {
    rt.lost += rt.held.size(); rt.held.clear();
    const auto& o = option2(p);
    unsigned kbps, buffer, delay;
    read(p, kbps, buffer, delay);
    if (buffer != rt.buffer || delay != rt.delay || p->mfx.RateControlMethod != rt.method) return MFX_ERR_INCOMPATIBLE_VIDEO_PARAM;
    bool sequence = false;
    for (unsigned i = 0; i < p->NumExtParam; i++) if (p->ExtParam[i]->BufferId == MFX_EXTBUFF_ENCODER_RESET_OPTION)
        sequence = reinterpret_cast<mfxExtEncoderResetOption*>(p->ExtParam[i])->StartNewSequence == MFX_CODINGOPTION_ON;
    if (rt.codec == MFX_CODEC_HEVC && buffer < (kbps / 480 + 1) * 2 + 1) return MFX_ERR_INCOMPATIBLE_VIDEO_PARAM; // it would grow it
    if (!sequence && rt.hevc_cbr_fixed && rt.codec == MFX_CODEC_HEVC && rt.method == MFX_RATECONTROL_CBR && kbps != rt.kbps) return MFX_ERR_INCOMPATIBLE_VIDEO_PARAM;
    if (rt.refuse_sweeps && o.IntRefType) return MFX_ERR_INCOMPATIBLE_VIDEO_PARAM;
    if (rt.refuse_rates && kbps != rt.kbps) return MFX_ERR_INCOMPATIBLE_VIDEO_PARAM;
    const unsigned length = o.IntRefType ? o.IntRefCycleSize : 0;
    if (o.IntRefType && length < 2) return MFX_ERR_INVALID_VIDEO_PARAM;
    if (length != rt.length) { rt.length = length; rt.band = 0; }
    if (sequence) rt.first = true;
    rt.kbps = kbps; rt.resets++;
    return MFX_ERR_NONE;
}
/// As in hevcehw_base_legacy.cpp: a kept picture stays until a second one is kept and the room is gone.
static void predict(Frame& f, const mfxEncodeCtrl* c) {
    const mfxExtAVCRefListCtrl* list = nullptr;
    if (c) for (int i = 0; i < c->NumExtParam; i++) if (c->ExtParam[i]->BufferId == MFX_EXTBUFF_AVC_REFLIST_CTRL) list = reinterpret_cast<mfxExtAVCRefListCtrl*>(c->ExtParam[i]);
    if (f.key) rt.has.clear();
    std::vector<Ref> use(rt.has.rbegin(), rt.has.rend());
    if (list) {
        rt.told++;
        auto in = [&](const auto& entries, unsigned order) { for (const auto& e : entries) if (e.FrameOrder == order) return true; return false; };
        use.erase(std::remove_if(use.begin(), use.end(), [&](const Ref& r) { return in(list->RejectedRefList, r.order); }), use.end());
        std::stable_sort(use.begin(), use.end(), [&](const Ref& a, const Ref& b) { return in(list->PreferredRefList, a.order) > in(list->PreferredRefList, b.order); });
        if (list->NumRefIdxL0Active && use.size() > list->NumRefIdxL0Active) use.resize(list->NumRefIdxL0Active);
        rt.has.erase(std::remove_if(rt.has.begin(), rt.has.end(), [&](const Ref& r) { return r.kept && in(list->RejectedRefList, r.order); }), rt.has.end());
    }
    CHECK(f.key || !use.empty());
    for (size_t i = 0; i < use.size() && i < 2; i++) f.from[i] = use[i].stamp;
    if (rt.has.size() == rt.refs) {
        auto out = std::find_if(rt.has.begin(), rt.has.end(), [](const Ref& r) { return !r.kept; });
        rt.has.erase(out == rt.has.end() ? rt.has.begin() : out);
    }
    bool keep = false;
    if (list) for (const auto& e : list->LongTermRefList) keep |= e.FrameOrder == rt.order;
    rt.has.push_back({rt.order++, f.stamp, keep});
}
mfxStatus MFXVideoENCODE_EncodeFrameAsync(mfxSession, mfxEncodeCtrl* c, mfxFrameSurface1* s, mfxBitstream* bs, mfxSyncPoint* sync) {
    if (s && rt.busy) { rt.busy--; return MFX_WRN_DEVICE_BUSY; }
    if (s) {
        const bool key = rt.first || (c && (c->FrameType & MFX_FRAMETYPE_IDR));
        rt.first = false;
        unsigned band = 0;
        if (rt.length) band = rt.band++ % rt.length + 1;
        Frame made{s->Data.TimeStamp, key, band, rt.length, rt.kbps, {}};
        predict(made, c);
        rt.held.push_back(made);
        if (rt.held.size() <= rt.keeps) return MFX_ERR_MORE_DATA;
    } else if (rt.held.empty()) return MFX_ERR_MORE_DATA;
    const Frame f = rt.held.front(); rt.held.pop_front();
    CHECK(bs->DataLength == 0 && bs->MaxLength >= sizeof(Frame));
    std::memcpy(bs->Data, &f, sizeof(f));
    bs->DataLength = sizeof(f);
    bs->FrameType = f.key ? MFX_FRAMETYPE_I | MFX_FRAMETYPE_IDR : MFX_FRAMETYPE_P;
    rt.running[rt.next] = bs;
    *sync = reinterpret_cast<mfxSyncPoint>(rt.next++);
    return MFX_ERR_NONE;
}
mfxStatus MFXVideoCORE_SyncOperation(mfxSession, mfxSyncPoint sync, mfxU32) {
    if (rt.hangs) return MFX_WRN_IN_EXECUTION;
    return rt.running.erase(reinterpret_cast<mfxU64>(sync)) ? MFX_ERR_NONE : MFX_ERR_NULL_PTR;
}
}

static ID3D11Device device;
static ID3D11Texture2D picture;
struct Stream {
    void* enc;
    uint64_t stamp = 0;
    std::vector<Frame> out;
    std::vector<unsigned> marks;
    /// Whether the last picture is whole for a client that never got the ones from `a` to `b`.
    bool whole_without(uint64_t a, uint64_t b) const {
        std::map<uint64_t, bool> ok;
        for (const auto& f : out) ok[f.stamp] = !(f.stamp >= a && f.stamp <= b) && (f.key || ((!f.from[0] || ok[f.from[0]]) && (!f.from[1] || ok[f.from[1]])));
        return ok[out.back().stamp];
    }
    explicit Stream(unsigned codec = 1, unsigned kbps = 8000) {
        int status = 0;
        enc = secpar_qsv_open(&device, codec, 1920, 1080, 60, kbps, 1, true, &status);
        CHECK(enc && status >= 0);
    }
    ~Stream() { secpar_qsv_close(enc); }
    int frame(unsigned mode = 0) {
        uint64_t timings[6]{};
        if (const int status = secpar_qsv_submit(enc, &picture, ++stamp, mode, timings); status < 0) return status;
        for (;;) {
            const unsigned char* data; unsigned size; uint64_t at; bool key;
            const int got = secpar_qsv_collect(enc, &data, &size, &at, &key, timings);
            if (got <= 0) return got;
            Frame f; CHECK(size == sizeof(f)); std::memcpy(&f, data, size);
            CHECK(at == f.stamp && key == f.key);
            out.push_back(f); marks.push_back(secpar_qsv_mark(enc));
        }
    }
    void frames(unsigned n) { while (n--) CHECK(frame() == 0); }
    /// Frames of the last unbroken band from 1 to its end; 0 when it was cut short.
    unsigned healed_after(uint64_t from) const {
        unsigned expect = 1;
        for (const auto& f : out) {
            if (f.stamp < from) continue;
            if (f.band != expect) expect = f.band == 1 ? 1 : 0;
            if (!expect) { expect = 1; continue; }
            if (f.band == f.length) return f.length;
            expect++;
        }
        return 0;
    }
};

static void every_frame_comes_out_in_order() {
    for (unsigned codec : {1u, 2u}) for (bool low_power : {true, false}) for (unsigned keeps = 0; keeps <= 3; keeps++) {
        rt = {}; rt.keeps = keeps; rt.low_power = low_power;
        Stream s(codec);
        for (unsigned i = 0; i < 40; i++) {
            if (i % 7 == 3) CHECK(secpar_qsv_bitrate(s.enc, 4000 + i * 100) == 0);
            CHECK(s.frame(i == 20 ? 1 : 0) == 0);
        }
        CHECK(rt.lost == 0 && s.out.size() >= 36);
        for (size_t i = 0; i < s.out.size(); i++) CHECK(s.out[i].stamp == i + 1 && s.out[i].key == (i == 0 || i == 20));
    }
}
static void a_new_bitrate_during_a_sweep_leaves_the_band_whole() {
    for (unsigned keeps = 0; keeps <= 1; keeps++) {
        rt = {}; rt.keeps = keeps;
        Stream s; s.frames(5);
        CHECK(s.frame(2) == 0);
        s.frames(2);
        CHECK(secpar_qsv_bitrate(s.enc, 5000) == 0);
        s.frames(1);
        CHECK(secpar_qsv_bitrate(s.enc, 3000) == 0);
        s.frames(12);
        CHECK(s.healed_after(6) == 6);
        CHECK(rt.length == 0 && rt.kbps == 3000 && s.out.back().kbps == 3000);
    }
}
static void a_loss_during_a_sweep_gets_a_whole_sweep() {
    rt = {};
    Stream s; s.frames(5);
    CHECK(s.frame(2) == 0);
    s.frames(3);
    const uint64_t second = s.stamp + 1;
    CHECK(s.frame(2) == 0);
    s.frames(12);
    CHECK(s.healed_after(second) == 6 && s.out[second - 1].band == 1 && rt.length == 0);
    for (size_t i = 1; i < s.out.size(); i++) CHECK(!s.out[i].key);
}
static void the_bitrate_follows_the_link() {
    for (unsigned codec : {1u, 2u, 3u}) for (bool strict : {false, true}) {
        const bool fixed = strict && codec == 2;
        rt = {}; rt.hevc_cbr_fixed = strict; rt.low_power = !fixed; rt.keeps = fixed ? 1 : 0;
        for (auto& c : rate_that_works) for (auto& r : c) r = Rate::Untried;
        Stream s(codec); s.frames(5);
        std::vector<uint64_t> keys{1};
        for (unsigned kbps : {7000u, 1000u, 12000u, 16000u, 9000u, 16000u}) {
            CHECK((secpar_qsv_bitrate(s.enc, kbps) == 0) == !fixed);
            if (fixed) { CHECK(secpar_qsv_renew(s.enc, kbps) == 0); keys.push_back(s.stamp + 1); }
            s.frames(5);
            CHECK(rt.kbps == kbps && s.out.back().kbps == kbps);
        }
        CHECK(rt.lost == 0 && s.stamp - s.out.size() <= 2);
        for (size_t i = 0; i < s.out.size(); i++) CHECK(s.out[i].stamp == i + 1 && s.out[i].key == (std::find(keys.begin(), keys.end(), i + 1) != keys.end()));
        // Past what its buffer was made for: it goes on until the host has it start over.
        CHECK(secpar_qsv_bitrate(s.enc, 16001) < 0 && secpar_qsv_bitrate(s.enc, 999) < 0);
        s.frames(3);
        CHECK(rt.kbps == 16000);
        CHECK(rt.method == MFX_RATECONTROL_CBR);
        CHECK(secpar_qsv_renew(s.enc, 40000) == 0);
        s.frames(5);
        CHECK(rt.kbps == 40000 && rt.lost == 0 && s.out.back().kbps == 40000 && s.out[s.out.size() - 5 + (fixed ? 1 : 0)].key);
        // The second stream knows what works.
        rt.opened = 0; const auto resets = rt.resets;
        Stream again(codec);
        CHECK(rt.opened == 1 && rt.resets == resets);
    }
    // Bitrates past 16 bits.
    rt = {};
    int status = 0;
    void* enc = secpar_qsv_open(&device, 1, 2560, 1440, 120, 100000, 1, true, &status);
    CHECK(enc && secpar_qsv_bitrate(enc, 150000) == 0 && rt.kbps > 149990 && secpar_qsv_bitrate(enc, 13000) == 0 && rt.kbps > 12990);
    secpar_qsv_close(enc);
}
static void a_low_bitrate_makes_room_at_the_first_raise() {
    rt = {};
    Stream s(1, 3000); s.frames(5);
    CHECK(secpar_qsv_bitrate(s.enc, 1500) == 0 && secpar_qsv_bitrate(s.enc, 3000) == 0);
    CHECK(secpar_qsv_bitrate(s.enc, 3300) < 0 && secpar_qsv_renew(s.enc, 3300) == 0);
    s.frames(5);
    CHECK(s.out[5].key && rt.kbps == 3300);
    CHECK(secpar_qsv_bitrate(s.enc, 6600) == 0);
    s.frames(5);
    for (size_t i = 6; i < s.out.size(); i++) CHECK(!s.out[i].key);
    CHECK(s.out.size() == 15 && rt.kbps == 6600);
}
static void close_viewers_get_a_bigger_buffer() {
    rt = {};
    Stream s(1, 8000); s.frames(3);
    const unsigned small = rt.buffer;
    CHECK(!secpar_qsv_roomy(s.enc, true)); // too little to gain at this bitrate
    CHECK(secpar_qsv_bitrate(s.enc, 16000) == 0 && secpar_qsv_roomy(s.enc, true) && !secpar_qsv_roomy(s.enc, false));
    CHECK(secpar_qsv_renew(s.enc, 16000) == 0 && rt.buffer == (16000 * 2 / 60 / 8 + 1) * 2 + 1); // no longer close
    CHECK(secpar_qsv_roomy(s.enc, true) && secpar_qsv_renew(s.enc, 16000) == 0);
    s.frames(3);
    CHECK(s.out[3].key && rt.buffer == (32000 / 480 + 1) * 4 + 1 && rt.delay == rt.buffer / 4 && !secpar_qsv_roomy(s.enc, true));
    CHECK(rt.buffer > small * 3);
    for (unsigned kbps : {4000u, 32000u, 12000u}) CHECK(secpar_qsv_bitrate(s.enc, kbps) == 0 && rt.kbps == kbps);
    CHECK(secpar_qsv_bitrate(s.enc, 3999) < 0 && secpar_qsv_bitrate(s.enc, 32001) < 0);
    CHECK(secpar_qsv_renew(s.enc, 3000) == 0 && rt.buffer == (6000 / 480 + 1) * 2 + 1 && secpar_qsv_bitrate(s.enc, 375) == 0);
    // Without low power it stays as it was.
    rt = {}; rt.low_power = false;
    Stream slow(1, 16000); slow.frames(3);
    CHECK(!secpar_qsv_roomy(slow.enc, true));
}
static void a_runtime_that_never_changes_the_bitrate_still_streams() {
    for (unsigned codec : {1u, 2u}) {
        rt = {}; rt.refuse_rates = true;
        Stream s(codec); s.frames(3);
        CHECK(secpar_qsv_bitrate(s.enc, 4000) < 0);
        s.frames(3);
        CHECK(s.out.size() == 6 && rt.kbps == 8000);
        CHECK(secpar_qsv_renew(s.enc, 4000) == 0); // it starts over
        s.frames(3);
        CHECK(s.out.size() == 9 && rt.kbps == 4000 && s.out[6].key && !s.out[7].key);
        for (auto& c : rate_that_works) for (auto& r : c) r = Rate::Untried;
    }
}
static void a_busy_gpu_is_waited_for() {
    rt = {}; rt.busy = 5;
    Stream s; s.frames(3);
    CHECK(s.out.size() == 3);
}
static void a_frame_that_never_comes_out_does_not_hold_the_stream() {
    rt = {};
    auto gone = closing.get_future();
    {
        Stream s; s.frames(3);
        rt.hangs = true;
        CHECK(s.frame(0) < 0);
    } // closing it returns at once, though the runtime's close doesn't
    CHECK(gone.wait_for(std::chrono::seconds(5)) == std::future_status::ready);
    rt.hangs = false;
    Stream next; next.frames(3);
    CHECK(next.out.size() == 3);
    let_go.set_value();
}
static void refused_sweeps_become_key_frames() {
    rt = {}; rt.refuse_sweeps = true;
    Stream s; s.frames(5);
    CHECK(secpar_qsv_refresh(s.enc));
    CHECK(s.frame(2) == 0 && s.out.back().key && !secpar_qsv_refresh(s.enc));
    s.frames(5);
    CHECK(!s.out.back().key);
    Stream later;
    CHECK(!secpar_qsv_refresh(later.enc));
}

static void a_kept_picture_heals_a_loss() {
    for (unsigned keeps = 0; keeps <= 2; keeps++) {
        rt = {}; rt.hevc_cbr_fixed = true; rt.low_power = false; rt.keeps = keeps;
        for (auto& c : rate_that_works) for (auto& r : c) r = Rate::Untried;
        Stream s(2); s.frames(10);
        CHECK(rt.refs == 1 && rt.told == 0 && secpar_qsv_kept(s.enc) == 0); // costs nothing until asked for
        CHECK(secpar_qsv_keep(s.enc, true) && rt.refs == 1);
        CHECK(secpar_qsv_renew(s.enc, 8000) == 0 && rt.refs == 2);
        uint64_t key = s.stamp + 1;
        s.frames(150);
        CHECK(secpar_qsv_kept(s.enc) == 3); // at the third frame, then each second
        const uint64_t lost = s.stamp - 5;
        CHECK(!s.whole_without(lost, lost + 1));
        CHECK(s.frame(3) == 0);
        const uint64_t healed = s.stamp;
        s.frames(10);
        CHECK(s.whole_without(lost, lost + 1) && s.whole_without(lost, healed - 1));
        CHECK(!s.whole_without(key + 122, key + 122)); // the kept one itself
        unsigned number = 0, back = 0;
        for (size_t i = 0; i < s.out.size(); i++) {
            CHECK(s.out[i].key == (s.out[i].stamp == 1 || s.out[i].stamp == key));
            if (s.marks[i] >> 1) { CHECK(s.marks[i] >> 1 == ++number && s.out[i].stamp == key + 2 + (number - 1) * 60); }
            if (s.marks[i] & 1) { CHECK(s.out[i].stamp == healed && s.out[i].from[0] == key + 122 && !s.out[i].from[1]); back++; }
        }
        CHECK(number == 3 && back == 1);
        // A key frame, and a new bitrate, start over; without a kept picture it is a key frame.
        CHECK(s.frame(1) == 0 && secpar_qsv_kept(s.enc) == 0 && s.frame(3) == 0);
        const uint64_t none = s.stamp; s.frames(6);
        CHECK(std::find_if(s.out.begin(), s.out.end(), [&](const Frame& f) { return f.stamp == none; })->key);
        CHECK(secpar_qsv_renew(s.enc, 3000) == 0 && rt.refs == 2 && secpar_qsv_kept(s.enc) == 0);
        s.frames(30); CHECK(secpar_qsv_kept(s.enc) == 5 && s.frame(3) == 0); s.frames(6);
        CHECK(s.whole_without(none + 30, none + 36));
        CHECK(secpar_qsv_keep(s.enc, false) && secpar_qsv_renew(s.enc, 8000) == 0 && rt.refs == 1);
        s.frames(70); CHECK(secpar_qsv_kept(s.enc) == 0 && rt.lost == 0);
    }
    rt = {}; for (auto& c : rate_that_works) for (auto& r : c) r = Rate::Untried;
    Stream other(2); CHECK(!secpar_qsv_keep(other.enc, true)); // never seen to work with low power
}

int main() {
    every_frame_comes_out_in_order();
    a_new_bitrate_during_a_sweep_leaves_the_band_whole();
    a_loss_during_a_sweep_gets_a_whole_sweep();
    the_bitrate_follows_the_link();
    a_low_bitrate_makes_room_at_the_first_raise(); close_viewers_get_a_bigger_buffer();
    a_runtime_that_never_changes_the_bitrate_still_streams();
    a_busy_gpu_is_waited_for();
    a_kept_picture_heals_a_loss();
    a_frame_that_never_comes_out_does_not_hold_the_stream();
    refused_sweeps_become_key_frames(); // last: it turns sweeps off for the process
    std::puts("Quick Sync bridge: ok");
}
