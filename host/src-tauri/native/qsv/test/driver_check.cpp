// What Intel's driver on a Windows PC really does, through the host's own Quick Sync bridge: speed, bitrate,
// key frames, repairs and picture quality. Changes nothing on the PC. scripts/check-quick-sync-driver.ps1
// builds and runs it. BRIDGE takes another version's bridge.cpp, OLD one from before 4.4.3.
#ifndef BRIDGE
#define BRIDGE "../bridge.cpp"
#endif
#include BRIDGE
#include <cmath>
#include <d3d10.h>
#include <cstdio>
#include <thread>
#include <functional>
#include <string>
using Clock = std::chrono::steady_clock;
static double ms(Clock::time_point a) { return std::chrono::duration<double, std::milli>(Clock::now() - a).count(); }
static ID3D11Device* dev; static ID3D11DeviceContext* ctx;
static const char* names[] = {"", "H264", "HEVC", "AV1"};
static std::vector<std::vector<unsigned char>> luma;
struct Pic { std::vector<unsigned char> d; bool key; uint64_t stamp; unsigned mark = 0; };

static std::vector<ID3D11Texture2D*> sources(unsigned w, unsigned h) {
    std::vector<ID3D11Texture2D*> v; luma.clear();
    for (unsigned n = 0; n < 8; n++) {
        std::vector<unsigned char> px(size_t(w) * h * 3 / 2);
        for (unsigned y = 0; y < h; y++) for (unsigned x = 0; x < w; x++) {
            const unsigned X = x + n * 7, Y = y + n * 3; // a page that scrolls, with a noisy part
            unsigned l = ((X / 9 + Y / 14) % 5 == 0) ? 40 : 210;
            if (x > w / 2 && y > h / 2) l = (X * 2654435761u ^ Y * 40503u) >> 13 & 255;
            px[size_t(y) * w + x] = static_cast<unsigned char>(l);
        }
        for (unsigned y = 0; y < h / 2; y++) for (unsigned x = 0; x < w; x++) px[size_t(h + y) * w + x] = static_cast<unsigned char>(96 + ((x + n * 6) / 40 + y / 30) % 64);
        luma.emplace_back(px.begin(), px.begin() + size_t(w) * h);
        D3D11_TEXTURE2D_DESC d{}; d.Width = w; d.Height = h; d.MipLevels = d.ArraySize = 1; d.Format = DXGI_FORMAT_NV12; d.SampleDesc.Count = 1;
        d.BindFlags = D3D11_BIND_RENDER_TARGET;
        D3D11_SUBRESOURCE_DATA init{px.data(), w, 0}; ID3D11Texture2D* t = nullptr;
        if (FAILED(dev->CreateTexture2D(&d, &init, &t))) { printf("  no NV12 source\n"); return v; }
        v.push_back(t);
    }
    return v;
}
static void drop(std::vector<ID3D11Texture2D*>& v) { for (auto* t : v) t->Release(); v.clear(); }

static std::vector<unsigned char> shown; // the picture `each` is called for
// Decodes `in` in order; the last picture's luma, empty when the decoder refuses it.
static std::vector<unsigned char> decode(unsigned codec, const std::vector<const Pic*>& in, unsigned w, unsigned h, unsigned* count, int* why, const std::function<void(unsigned)>& each = nullptr) {
    std::vector<unsigned char> last; *count = 0;
    mfxLoader loader = MFXLoad(); mfxSession s = nullptr;
    auto filter = [&](const char* n, mfxU32 v) { mfxConfig c = MFXCreateConfig(loader); mfxVariant x{}; x.Version.Version = MFX_VARIANT_VERSION; x.Type = MFX_VARIANT_TYPE_U32; x.Data.U32 = v; MFXSetConfigFilterProperty(c, reinterpret_cast<const mfxU8*>(n), x); };
    filter("mfxImplDescription.Impl", MFX_IMPL_TYPE_HARDWARE); filter("mfxImplDescription.AccelerationMode", MFX_ACCEL_MODE_VIA_D3D11); filter("mfxImplDescription.VendorID", 0x8086);
    if ((*why = MFXCreateSession(loader, 0, &s)) != MFX_ERR_NONE) { MFXUnload(loader); return last; }
    MFXVideoCORE_SetHandle(s, MFX_HANDLE_D3D11_DEVICE, dev);
    std::vector<unsigned char> all; for (auto* p : in) all.insert(all.end(), p->d.begin(), p->d.end());
    mfxBitstream b{}; b.Data = all.data(); b.DataLength = b.MaxLength = static_cast<mfxU32>(all.size());
    mfxVideoParam par{}; par.mfx.CodecId = codec == 1 ? MFX_CODEC_AVC : codec == 2 ? MFX_CODEC_HEVC : MFX_CODEC_AV1; par.IOPattern = MFX_IOPATTERN_OUT_SYSTEM_MEMORY; par.AsyncDepth = 1;
    *why = MFXVideoDECODE_DecodeHeader(s, &b, &par);
    if (*why >= 0) *why = MFXVideoDECODE_Init(s, &par);
    if (*why >= 0) {
        const unsigned W = par.mfx.FrameInfo.Width, H = par.mfx.FrameInfo.Height;
        std::vector<mfxFrameSurface1> surf(24); std::vector<std::vector<unsigned char>> mem(24, std::vector<unsigned char>(size_t(W) * H * 3 / 2));
        for (size_t i = 0; i < surf.size(); i++) { surf[i].Info = par.mfx.FrameInfo; surf[i].Data.Y = mem[i].data(); surf[i].Data.UV = mem[i].data() + size_t(W) * H; surf[i].Data.Pitch = static_cast<mfxU16>(W); }
        for (int guard = 0, idle = 0; guard < 20000; guard++) {
            mfxFrameSurface1* work = nullptr; for (auto& x : surf) if (!x.Data.Locked) { work = &x; break; }
            if (!work) { *why = -999; break; }
            mfxFrameSurface1* out = nullptr; mfxSyncPoint sp = nullptr;
            const mfxStatus st = MFXVideoDECODE_DecodeFrameAsync(s, idle ? nullptr : &b, work, &out, &sp);
            if (sp) { MFXVideoCORE_SyncOperation(s, sp, 2000); (*count)++; last.resize(size_t(w) * h); for (unsigned y = 0; y < h; y++) std::memcpy(&last[size_t(y) * w], out->Data.Y + size_t(y) * out->Data.Pitch, w); if (each) { shown.swap(last); each(*count - 1); shown.swap(last); } continue; }
            if (st == MFX_ERR_MORE_DATA) { if (idle++) break; continue; }
            if (st == MFX_WRN_DEVICE_BUSY) { Sleep(1); continue; }
            if (st < 0 && st != MFX_ERR_MORE_SURFACE) { *why = st; break; }
        }
        MFXVideoDECODE_Close(s);
    }
    MFXClose(s); MFXUnload(loader); return last;
}
// Whether a client that never got `lost` frames shows the same picture in the end.
static void healed(const char* what, unsigned codec, const std::vector<Pic>& all, size_t from, size_t to, unsigned w, unsigned h) {
    std::vector<const Pic*> a, b; for (size_t i = 0; i < all.size(); i++) { a.push_back(&all[i]); if (i < from || i >= to) b.push_back(&all[i]); }
    unsigned na, nb; int ea = 0, eb = 0; auto x = decode(codec, a, w, h, &na, &ea), y = decode(codec, b, w, h, &nb, &eb);
    if (x.empty() || x.size() != y.size()) { printf("  %s: decoding all gave %u pictures (%d), with the loss %u (%d)\n", what, na, ea, nb, eb); return; }
    uint64_t sum = 0; unsigned most = 0, off = 0; for (size_t i = 0; i < x.size(); i++) { unsigned d = std::abs(int(x[i]) - int(y[i])); sum += d; most = std::max(most, d); off += d > 8; }
    printf("  %s: %u of %u pictures decoded, last one differs by %.3f on average, %u at most, %.2f%% of dots visibly\n", what, nb, na, double(sum) / x.size(), most, 100.0 * off / x.size());
}

struct Run { std::vector<Pic> pics; std::vector<double> took; int error = 0; };
static void feed(Encoder* e, std::vector<ID3D11Texture2D*>& src, Run& r, unsigned n, double paced_ms, const std::function<unsigned(unsigned)>& mode = nullptr) {
    static uint64_t stamp; 
    auto next = Clock::now();
    for (unsigned i = 0; i < n; i++) {
        if (paced_ms > 0) { while (Clock::now() < next) Sleep(0); next += std::chrono::microseconds(int(paced_ms * 1000)); }
        auto t = Clock::now(); uint64_t tm[5]{};
        const int st = secpar_qsv_submit(e, src[(r.pics.size() + e->queued.size() + e->kept) % src.size()], ++stamp, mode ? mode(i) : 0, tm);
        if (st < 0) { r.error = st; return; }
        const unsigned char* d; unsigned size; uint64_t out; bool key;
        const int got = secpar_qsv_collect(e, &d, &size, &out, &key, tm);
        if (got < 0) { r.error = got; return; }
        r.took.push_back(ms(t));
        if (got == 1) r.pics.push_back({std::vector<unsigned char>(d, d + size), key, out});
#ifndef OLD
        if (got == 1) r.pics.back().mark = secpar_qsv_mark(e);
#endif
    }
}
static std::string stats(std::vector<double> v) { if (v.empty()) return "-"; double s = 0; for (double x : v) s += x; std::sort(v.begin(), v.end()); char b[120]; snprintf(b, sizeof b, "avg %.1f p95 %.1f max %.1f ms", s / v.size(), v[v.size() * 95 / 100], v.back()); return b; }
static double kbps(const Run& r, size_t from) { size_t n = 0; for (size_t i = from; i < r.pics.size(); i++) n += r.pics[i].d.size(); return r.pics.size() > from ? n * 8.0 * 60 / 1000 / (r.pics.size() - from) : 0; }
// How long the pictures from `from` on take to cross a link of one and a half times `rate`.
static std::string crossing(const Run& r, size_t from, unsigned rate) {
    std::vector<double> v; double free = 0;
    for (size_t i = from; i < r.pics.size(); i++) { const double at = i * 1000.0 / 60; free = std::max(at, free) + r.pics[i].d.size() * 8.0 / (rate * 1.5); v.push_back(free - at); }
    if (v.empty()) return "-";
    std::sort(v.begin(), v.end()); char b[90]; snprintf(b, sizeof b, "crosses in %.0f ms, p95 %.0f, p99 %.0f, max %.0f", v[v.size() / 2], v[v.size() * 95 / 100], v[v.size() * 99 / 100], v.back()); return b;
}
static std::string keys(const Run& r) { std::string s; for (size_t i = 0; i < r.pics.size(); i++) if (r.pics[i].key) s += " " + std::to_string(i); return s.empty() ? " none" : s; }

#ifdef OLD
static const char* control(Encoder*) { return "4.4.2"; }
#else
static const char* control(Encoder* e) { return e->control == Rate::Fixed ? "fixed" : "live"; }
#endif
// Luma PSNR of every picture in the first four seconds at `kbps`, against its own source. The same mark
// means the same bytes.
static void judge(Encoder* e, const char* what, unsigned codec, unsigned w, unsigned h, unsigned preset, unsigned kbps) {
    if (!e) { printf("quality %s %s p%u %u kbps: does not open\n", what, names[codec], preset, kbps); return; }
    auto src = sources(w, h); Run r; feed(e, src, r, 242, 0);
    std::vector<const Pic*> in; for (auto& p : r.pics) in.push_back(&p);
    uint64_t mark = 14695981039346656037ull; for (auto& p : r.pics) for (unsigned char c : p.d) mark = (mark ^ c) * 1099511628211ull;
    std::vector<double> q; unsigned n; int why = 0;
    decode(codec, in, w, h, &n, &why, [&](unsigned at) {
        const auto& l = luma[at % luma.size()]; uint64_t sum = 0; for (size_t i = 0; i < l.size(); i++) { const int d = int(l[i]) - shown[i]; sum += unsigned(d * d); }
        q.push_back(10 * std::log10(255.0 * 255.0 * l.size() / std::max<double>(double(sum), 1.0)));
    });
    auto mean = [&](size_t from, size_t to) { double sum = 0; to = std::min(to, q.size()); for (size_t i = from; i < to; i++) sum += q[i]; return to > from ? sum / double(to - from) : 0; };
    printf("quality %s %s p%u %u kbps: %.2f dB, first second %.2f, then %.2f, last %.2f, %.0f kbps, largest %zu KB, %s, %zu pictures, mark %016llx, error %d %d\n", what, names[codec], preset, kbps,
        mean(0, 9999), mean(0, 60), mean(60, 9999), mean(180, 9999), ::kbps(r, 0), [&] { size_t m = 0; for (size_t i = 1; i < r.pics.size(); i++) m = std::max(m, r.pics[i].d.size()); return m / 1000; }(), crossing(r, 1, kbps).c_str(), q.size(), static_cast<unsigned long long>(mark), r.error, why);
    secpar_qsv_close(e); drop(src);
}
static void quality(unsigned codec, unsigned w, unsigned h, unsigned preset, unsigned kbps) {
    int st = 0; judge(static_cast<Encoder*>(secpar_qsv_open(dev, codec, w, h, 60, kbps, preset, true, &st)), "bridge", codec, w, h, preset, kbps);
}
static void bridge(unsigned codec, unsigned w, unsigned h, unsigned preset, bool full) {
    int st = 0; auto t = Clock::now();
    auto* e = static_cast<Encoder*>(secpar_qsv_open(dev, codec, w, h, 60, 8000, preset, true, &st));
    if (!e) { printf("%s %ux%u p%u: does not open (%d)\n", names[codec], w, h, preset, st); return; }
    printf("%s %ux%u p%u: open %.0f ms, low power %d, sweep %d, rate %s\n", names[codec], w, h, preset, ms(t), e->low_power, e->refresh, control(e));
    auto src = sources(w, h); if (src.empty()) return;
    Run r; t = Clock::now(); feed(e, src, r, 150, 0); printf("  flat out: %.0f fps, keys%s, first %zu KB, %.0f kbps, error %d\n", 150000 / ms(t), keys(r).c_str(), r.pics.empty() ? 0 : r.pics[0].d.size() / 1000, kbps(r, 30), r.error);
    Run p; feed(e, src, p, 120, 1000.0 / 60); printf("  at 60: %s\n", stats(p.took).c_str());
    if (full) {
        for (unsigned k : {2000u, 6000u, 16000u, 1000u, 8000u}) {
            const int b = secpar_qsv_bitrate(e, k); Run q; feed(e, src, q, 120, 0);
            size_t big = 0; for (size_t i = 60; i < q.pics.size(); i++) big = std::max(big, q.pics[i].d.size());
            printf("  asked %u kbps (%d): %.0f kbps, largest %zu KB, keys%s, error %d\n", k, b, kbps(q, 60), big / 1000, keys(q).c_str(), q.error);
        }
        Run k; feed(e, src, k, 40, 0, [](unsigned i) { return i == 20 ? 1u : 0u; }); printf("  key asked at 20: keys%s, error %d\n", keys(k).c_str(), k.error);
        Run l; feed(e, src, l, 80, 0, [](unsigned i) { return i == 0 ? 1u : i == 30 ? 2u : 0u; });
        printf("  repair asked at 30: keys%s, still sweeping %u, error %d\n", keys(l).c_str(), e->sweep_left, l.error);
        size_t first = 0; while (first < l.pics.size() && !l.pics[first].key) first++;
        if (e->refresh && first < 20) { l.pics.erase(l.pics.begin(), l.pics.begin() + first); healed("after the sweep", codec, l.pics, 25, 28, w, h); }
    }
    secpar_qsv_close(e); drop(src);
}
// One comparison run: five seconds at 60, then a cut and a rise in bitrate.
static void versus(unsigned codec, unsigned w, unsigned h) {
    int st = 0; auto* e = static_cast<Encoder*>(secpar_qsv_open(dev, codec, w, h, 60, 8000, 1, true, &st));
    if (!e) { printf("versus %s %u: does not open (%d)\n", names[codec], h, st); return; }
    auto src = sources(w, h); Run r; feed(e, src, r, 300, 1000.0 / 60);
    std::vector<double> t = r.took; std::sort(t.begin(), t.end()); unsigned late = 0; for (double x : r.took) late += x > 1000.0 / 60;
    size_t big = 0; for (size_t i = 1; i < r.pics.size(); i++) big = std::max(big, r.pics[i].d.size());
    printf("versus %s %u: low power %d, median %.2f p95 %.2f max %.1f ms, sent %zu back %zu, over 16.7 ms %u, asked 8000 got %.0f, key %zu KB, largest other %zu KB, error %d", names[codec], h, e->low_power,
        t.empty() ? 0 : t[t.size() / 2], t.empty() ? 0 : t[t.size() * 95 / 100], t.empty() ? 0 : t.back(), r.took.size(), r.pics.size(), late, kbps(r, 60), r.pics.empty() ? 0 : r.pics[0].d.size() / 1000, big / 1000, r.error);
    printf(", %s", control(e));
    for (unsigned k : {3000u, 6000u, 16000u, 40000u}) {
        auto t0 = Clock::now(); int b = secpar_qsv_bitrate(e, k);
#ifndef OLD
        if (b < 0) { b = secpar_qsv_renew(e, k); printf(" | with a key frame"); }
#endif
        const double change = ms(t0); Run q; feed(e, src, q, 150, 1000.0 / 60);
        printf(" | asked %u (%d, %.1f ms) got %.0f, max %.1f ms, keys%s", k, b, change, kbps(q, 60), q.took.empty() ? 0 : *std::max_element(q.took.begin(), q.took.end()), keys(q).c_str());
    }
    printf("\n"); secpar_qsv_close(e); drop(src);
}
#ifndef OLD
// A session opened with `change` applied to the bridge's own parameters.
static Encoder* custom(unsigned codec, unsigned w, unsigned h, bool low, const std::function<void(Encoder&)>& change, mfxStatus* q, mfxStatus* i, unsigned rate = 8000, unsigned preset = 1) {
    auto* e = new Encoder; *q = *i = MFX_ERR_UNKNOWN;
    e->codec = codec; e->w = w; e->h = h; e->fps = 60; e->kbps_now = rate; e->most_kbps = rate * 2; e->low_power = low; e->count = low ? 1 : 2; e->target_usage = 8 - preset;
    if ((*q = e->select(dev)) != MFX_ERR_NONE) { secpar_qsv_close(e); return nullptr; }
    e->device = dev; dev->AddRef(); dev->GetImmediateContext(&e->context); e->sweep_length = 6;
    e->params(rate, 8 - preset, false); change(*e);
    *q = MFXVideoENCODE_Query(e->session, &e->par, &e->par);
    if (*q >= 0) *i = MFXVideoENCODE_Init(e->session, &e->par);
    if (*q < 0 || *i < 0) { secpar_qsv_close(e); return nullptr; }
    mfxVideoParam a{}; if (MFXVideoENCODE_GetVideoParam(e->session, &a) == MFX_ERR_NONE) { e->par.mfx.BufferSizeInKB = a.mfx.BufferSizeInKB; e->par.mfx.BRCParamMultiplier = std::max<mfxU16>(a.mfx.BRCParamMultiplier, 1); e->par.mfx.NumRefFrame = a.mfx.NumRefFrame; }
    for (unsigned n = 0; n < e->count; n++) e->texture(e->inputs[n]);
    return e;
}
// Other buffers and the hidden least bitrate for H.264, next to `quality`, and whether they take a change.
static void variants(unsigned preset, unsigned kbps) {
    for (bool limit : {false, true}) for (unsigned frames : {2u, 3u, 4u, 6u, 8u}) {
        if (!limit && frames == 4) continue; // the bridge's own
        mfxStatus q, i; char what[40]; snprintf(what, sizeof what, "%u frames%s", frames, limit ? ", least" : "");
        auto* e = custom(1, 1920, 1080, true, [&](Encoder& e) {
            e.par.mfx.BufferSizeInKB = static_cast<mfxU16>(kbps * frames / 60 / 8); e.par.mfx.InitialDelayInKB = static_cast<mfxU16>(kbps * std::min(frames, 2u) / 60 / 8);
            if (limit) e.co2.BitrateLimit = MFX_CODINGOPTION_UNKNOWN;
        }, &q, &i, kbps, preset);
        judge(e, what, 1, 1920, 1080, preset, kbps);
    }
    for (unsigned frames : {2u, 3u, 6u}) {
        mfxStatus q, i; auto* e = custom(1, 1920, 1080, true, [&](Encoder& e) { e.par.mfx.BufferSizeInKB = static_cast<mfxU16>(kbps * frames / 60 / 8); e.par.mfx.InitialDelayInKB = static_cast<mfxU16>(kbps * 2 / 60 / 8); }, &q, &i, kbps, preset);
        if (!e) continue;
        printf("change with %u frames, from %u:", frames, kbps);
        for (unsigned part : {2u, 3u, 5u, 6u, 8u}) { e->par.mfx.TargetKbps = e->par.mfx.MaxKbps = static_cast<mfxU16>(kbps * part / 4); printf(" %u%% %d", part * 25, MFXVideoENCODE_Reset(e->session, &e->par)); }
        printf("\n"); secpar_qsv_close(e);
    }
}
// H.264 whose bitrate changes after two seconds, with a buffer of so many frames of the first one.
static void ride(unsigned preset, unsigned from, unsigned to, unsigned frames) {
    mfxStatus q, i; auto* e = custom(1, 1920, 1080, true, [&](Encoder& e) { e.par.mfx.BufferSizeInKB = static_cast<mfxU16>(from * frames / 60 / 8); e.par.mfx.InitialDelayInKB = static_cast<mfxU16>(from * 2 / 60 / 8); }, &q, &i, from, preset);
    printf("ride H264 p%u, %u frames, %u to %u kbps: ", preset, frames, from, to);
    if (!e) { printf("does not open\n"); return; }
    auto src = sources(1920, 1080); Run r; feed(e, src, r, 120, 0);
    e->par.mfx.TargetKbps = e->par.mfx.MaxKbps = static_cast<mfxU16>(to); const mfxStatus st = MFXVideoENCODE_Reset(e->session, &e->par);
    feed(e, src, r, 180, 0);
    std::vector<const Pic*> in; for (auto& p : r.pics) in.push_back(&p); std::vector<double> v; unsigned n; int why = 0;
    decode(1, in, 1920, 1080, &n, &why, [&](unsigned at) { const auto& l = luma[at % luma.size()]; uint64_t sum = 0; for (size_t k = 0; k < l.size(); k++) { const int d = int(l[k]) - shown[k]; sum += unsigned(d * d); } v.push_back(10 * std::log10(255.0 * 255.0 * l.size() / std::max<double>(double(sum), 1.0))); });
    auto mean = [&](size_t a, size_t b) { double sum = 0; b = std::min(b, v.size()); for (size_t k = a; k < b; k++) sum += v[k]; return b > a ? sum / double(b - a) : 0; };
    printf("%d, before %.2f dB, next half second %.2f, then %.2f, %.0f kbps, %s, keys%s, error %d %d\n", st, mean(60, 120), mean(120, 150), mean(150, 9999), kbps(r, 150), crossing(r, 120, to).c_str(), keys(r).c_str(), r.error, why);
    secpar_qsv_close(e); drop(src);
}
// The bridge's own loss repair in HEVC: what turning it on costs, and losses in every place that differs.
static void repair(unsigned preset) {
    const unsigned w = 1920, h = 1080; int st = 0; auto* e = static_cast<Encoder*>(secpar_qsv_open(dev, 2, w, h, 60, 8000, preset, true, &st));
    if (!e) { printf("repair p%u: does not open (%d)\n", preset, st); return; }
    auto src = sources(w, h); Run before; feed(e, src, before, 60, 0);
    const bool can = secpar_qsv_keep(e, true); auto t = Clock::now(); const int renewed = secpar_qsv_renew(e, 8000);
    printf("repair p%u: can %d, turned on in %.1f ms (%d), before that %s\n", preset, can, ms(t), renewed, stats(before.took).c_str());
    // Lost frames, and the one that goes back: soon after the first kept picture (2), right after another
    // (62), long after, twice from the same one, and after a key frame at 200.
    struct Loss { unsigned from, to; }; const Loss losses[] = {{3, 6}, {64, 67}, {110, 121}, {116, 124}, {204, 207}};
    Run r; feed(e, src, r, 260, 1000.0 / 60, [&](unsigned i) { if (i == 200) return 1u; for (auto& l : losses) if (l.to == i) return 3u; return 0u; });
    while (!r.pics.empty() && !r.pics.front().key) r.pics.erase(r.pics.begin()); // what was still on its way
    printf("  %zu pictures, keys%s, %.0f kbps, %s, error %d, kept", r.pics.size(), keys(r).c_str(), kbps(r, 20), stats(r.took).c_str(), r.error);
    for (size_t i = 0; i < r.pics.size(); i++) if (r.pics[i].mark >> 1) printf(" %zu", i);
    printf(", repaired"); for (size_t i = 0; i < r.pics.size(); i++) if (r.pics[i].mark & 1) printf(" %zu (%zu KB)", i, r.pics[i].d.size() / 1000);
    printf("\n");
    for (auto& l : losses) if (r.pics.size() > l.to + 12) { std::vector<Pic> part(r.pics.begin(), r.pics.begin() + l.to + 12); char what[40]; snprintf(what, sizeof what, "lost %u to %u", l.from, l.to - 1); healed(what, 2, part, l.from, l.to, w, h); }
    t = Clock::now(); const int again = secpar_qsv_renew(e, 5000); const double took = ms(t); Run x; feed(e, src, x, 60, 0, [](unsigned i) { return i == 40 ? 3u : 0u; });
    while (!x.pics.empty() && !x.pics.front().key) x.pics.erase(x.pics.begin());
    printf("  new bitrate in %.1f ms (%d), keys%s, error %d\n", took, again, keys(x).c_str(), x.error); if (x.pics.size() > 50) healed("lost 36 to 39", 2, x.pics, 36, 40, w, h);
    secpar_qsv_keep(e, false); secpar_qsv_renew(e, 8000); Run y; feed(e, src, y, 60, 0); printf("  off again: %s, keys%s, kept %u, error %d\n", stats(y.took).c_str(), keys(y).c_str(), secpar_qsv_kept(e), y.error);
    secpar_qsv_close(e); drop(src);
}
static void band(unsigned codec, unsigned w, unsigned h, bool low, unsigned cycle) {
    mfxStatus q, i; auto* e = custom(codec, w, h, low, [&](Encoder& e) { e.co2.IntRefType = MFX_REFRESH_VERTICAL; e.co2.IntRefCycleSize = static_cast<mfxU16>(cycle); e.co.RecoveryPointSEI = codec == 1 ? MFX_CODINGOPTION_ON : MFX_CODINGOPTION_UNKNOWN; }, &q, &i);
    printf("%s low power %d, band of %u all the time: query %d, init %d", names[codec], low, cycle, q, i);
    if (!e) { printf("\n"); return; }
    printf(", kept type %u cycle %u\n", e->co2.IntRefType, e->co2.IntRefCycleSize);
    auto src = sources(w, h); Run r; feed(e, src, r, 40 + cycle * 3, 0); printf("  keys%s, %.0f kbps, error %d\n", keys(r).c_str(), kbps(r, 30), r.error);
    if (r.pics.size() > 40 + cycle * 2) healed("after two passes", codec, r.pics, 30, 33, w, h);
    secpar_qsv_close(e); drop(src);
}
struct Say { mfxEncodeCtrl c{}; mfxExtAVCRefListCtrl l{}; mfxExtBuffer* x[1]; };
// Several references; after a loss the lost frames are rejected, so the next one builds on an older picture.
static void reject(unsigned codec, unsigned w, unsigned h, bool low, unsigned refs, bool longterm) {
    mfxStatus q, i; auto* e = custom(codec, w, h, low, [&](Encoder& e) { e.par.mfx.NumRefFrame = static_cast<mfxU16>(refs); e.co.MaxDecFrameBuffering = codec == 1 ? static_cast<mfxU16>(refs) : 0; }, &q, &i);
    printf("%s low power %d, %u references, %s: query %d, init %d", names[codec], low, refs, longterm ? "long term" : "reject", q, i);
    if (!e) { printf("\n"); return; }
    printf(", kept %u\n", e->par.mfx.NumRefFrame);
    auto src = sources(w, h); std::vector<Pic> all; mfxStatus bad = MFX_ERR_NONE; std::vector<std::unique_ptr<Say>> told_all; const unsigned N = 60, lost_from = 30, told = 33; std::vector<double> took;
    for (unsigned n = 0; n < N && bad >= 0; n++) {
        Input* slot = nullptr; for (auto& in : e->inputs) { if (in.surface.Data.Locked) continue; if (!in.texture) e->texture(in); slot = &in; break; }
        if (!slot) { bad = MFX_ERR_MORE_SURFACE; break; }
        D3D11_BOX box{0, 0, 0, w, h, 1}; ctx->CopySubresourceRegion(slot->texture, 0, 0, 0, 0, src[n % src.size()], 0, &box);
        slot->surface.Data.TimeStamp = n; slot->surface.Data.FrameOrder = n;
        // An encoder that keeps frames reads these later.
        told_all.push_back(std::make_unique<Say>()); auto& c = told_all.back()->c; auto& l = told_all.back()->l; auto* x = told_all.back()->x; x[0] = &l.Header; bool use = false;
        l.Header.BufferId = MFX_EXTBUFF_AVC_REFLIST_CTRL; l.Header.BufferSz = sizeof l;
        for (auto& f : l.PreferredRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        for (auto& f : l.RejectedRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        for (auto& f : l.LongTermRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        if (longterm && n == 20) { l.LongTermRefList[0].FrameOrder = 20; l.LongTermRefList[0].PicStruct = MFX_PICSTRUCT_PROGRESSIVE; l.ApplyLongTermIdx = 0; use = true; }
        if (n == told) {
            unsigned k = 0; for (unsigned f = lost_from; f < told; f++, k++) { l.RejectedRefList[k].FrameOrder = f; l.RejectedRefList[k].PicStruct = MFX_PICSTRUCT_PROGRESSIVE; }
            if (longterm) { k = 0; for (unsigned f = told - 6; f < told; f++, k++) { l.RejectedRefList[k].FrameOrder = f; l.RejectedRefList[k].PicStruct = MFX_PICSTRUCT_PROGRESSIVE; } l.PreferredRefList[0].FrameOrder = 20; l.PreferredRefList[0].PicStruct = MFX_PICSTRUCT_PROGRESSIVE; }
            l.NumRefIdxL0Active = 1; use = true;
        }
        if (use) { c.ExtParam = x; c.NumExtParam = 1; }
        if (!n) c.FrameType = MFX_FRAMETYPE_I | MFX_FRAMETYPE_IDR | MFX_FRAMETYPE_REF;
        auto t = Clock::now(); e->stamps.push_back(n); e->marks.push_back(0); e->kept++;
        bad = e->encode(use || !n ? &c : nullptr, &slot->surface); if (bad == MFX_ERR_MORE_DATA && e->kept <= Encoder::MOST_KEPT) bad = MFX_ERR_NONE;
        while (bad >= 0 && !e->queued.empty()) { uint64_t s; bool key; bad = e->drain(&s, &key, nullptr); if (bad >= 0) all.push_back({e->bytes, key, s}); }
        took.push_back(ms(t));
    }
    Run r; r.pics = all; printf("  %zu pictures, keys%s, %.0f kbps, %s, repaired picture %zu KB, status %d\n", all.size(), keys(r).c_str(), kbps(r, 20), stats(took).c_str(), all.size() > told ? all[told].d.size() / 1000 : 0, bad);
    if (all.size() > told + 5) healed("without the lost ones", codec, all, lost_from, told, w, h);
    secpar_qsv_close(e); drop(src);
}
// HEVC for a stream that keeps a picture every second to go back to: what it costs, and whether two losses
// heal from the last one kept. `forget`: the older kept picture is given up when a new one is kept.
static void kept(unsigned preset, unsigned refs, bool forget) {
    const unsigned w = 1920, h = 1080, N = 240; mfxStatus q, i;
    auto* e = custom(2, w, h, false, [&](Encoder& e) { e.par.mfx.NumRefFrame = static_cast<mfxU16>(refs); e.co.MaxDecFrameBuffering = 0; }, &q, &i, 8000, preset);
    printf("kept HEVC p%u, %u references%s: query %d, init %d", preset, refs, forget ? ", forgets" : "", q, i);
    if (!e) { printf("\n"); return; }
    printf(", has %u\n", e->par.mfx.NumRefFrame);
    auto src = sources(w, h); std::vector<Pic> all; std::vector<std::unique_ptr<Say>> told; std::vector<double> took; mfxStatus bad = MFX_ERR_NONE;
    const auto start = Clock::now();
    for (unsigned n = 0; n < N && bad >= 0; n++) {
        Input* slot = nullptr; for (auto& in : e->inputs) { if (in.surface.Data.Locked) continue; if (!in.texture) e->texture(in); slot = &in; break; }
        if (!slot) { bad = MFX_ERR_MORE_SURFACE; break; }
        D3D11_BOX box{0, 0, 0, w, h, 1}; ctx->CopySubresourceRegion(slot->texture, 0, 0, 0, 0, src[n % src.size()], 0, &box);
        slot->surface.Data.TimeStamp = n; slot->surface.Data.FrameOrder = n;
        told.push_back(std::make_unique<Say>()); auto& c = told.back()->c; auto& l = told.back()->l; told.back()->x[0] = &l.Header; bool use = false;
        l.Header.BufferId = MFX_EXTBUFF_AVC_REFLIST_CTRL; l.Header.BufferSz = sizeof l;
        for (auto& f : l.PreferredRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        for (auto& f : l.RejectedRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        for (auto& f : l.LongTermRefList) f.FrameOrder = static_cast<mfxU32>(MFX_FRAMEORDER_UNKNOWN);
        auto put = [&](auto& list, unsigned at, unsigned frame) { list[at].FrameOrder = frame; list[at].PicStruct = MFX_PICSTRUCT_PROGRESSIVE; use = true; };
        if (refs > 1 && n % 60 == 20) { put(l.LongTermRefList, 0, n); if (forget && n > 60) put(l.RejectedRefList, 0, n - 60); }
        if (refs > 1 && (n == 103 || n == 213)) { for (unsigned k = 0; k < refs; k++) put(l.RejectedRefList, k, n - 1 - k); put(l.PreferredRefList, 0, n == 103 ? 80 : 200); l.NumRefIdxL0Active = 1; }
        if (use) { c.ExtParam = told.back()->x; c.NumExtParam = 1; }
        if (!n) c.FrameType = MFX_FRAMETYPE_I | MFX_FRAMETYPE_IDR | MFX_FRAMETYPE_REF;
        auto t = Clock::now(); e->stamps.push_back(n); e->marks.push_back(0); e->kept++;
        bad = e->encode(use || !n ? &c : nullptr, &slot->surface); if (bad == MFX_ERR_MORE_DATA && e->kept <= Encoder::MOST_KEPT) bad = MFX_ERR_NONE;
        while (bad >= 0 && e->queued.size() + e->kept >= e->count && !e->queued.empty()) { uint64_t s; bool key; bad = e->drain(&s, &key, nullptr); if (bad >= 0) all.push_back({e->bytes, key, s}); }
        took.push_back(ms(t));
    }
    const double each = ms(start) / std::max<size_t>(all.size(), 1);
    Run r; r.pics = all; std::vector<double> q2; std::vector<const Pic*> in; for (auto& p : all) in.push_back(&p); unsigned got; int why = 0;
    decode(2, in, w, h, &got, &why, [&](unsigned at) { const auto& l = luma[at % luma.size()]; uint64_t sum = 0; for (size_t k = 0; k < l.size(); k++) { const int d = int(l[k]) - shown[k]; sum += unsigned(d * d); } q2.push_back(10 * std::log10(255.0 * 255.0 * l.size() / std::max<double>(double(sum), 1.0))); });
    double mean = 0; for (double x : q2) mean += x;
    printf("  %zu pictures, keys%s, %.0f kbps, %.2f dB, %.1f ms each, %s, repaired %zu and %zu KB, status %d\n", all.size(), keys(r).c_str(), kbps(r, 20), q2.empty() ? 0 : mean / q2.size(), each, stats(took).c_str(),
        all.size() > 203 ? all[103].d.size() / 1000 : 0, all.size() > 213 ? all[213].d.size() / 1000 : 0, bad);
    if (refs > 1 && all.size() > 230) { healed("second loss", 2, all, 210, 213, w, h); all.resize(150); healed("first loss", 2, all, 100, 103, w, h); }
    secpar_qsv_close(e); drop(src);
}
#endif
int main(int argc, char** argv) {
    setvbuf(stdout, nullptr, _IONBF, 0);
    // Close waits for a frame the GPU never finished; don't stay behind with it.
    std::thread([] { Sleep(420000); printf("stuck, stopped after 7 minutes\n"); TerminateProcess(GetCurrentProcess(), 2); }).detach();
    SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
    IDXGIFactory1* f = nullptr; CreateDXGIFactory1(__uuidof(IDXGIFactory1), reinterpret_cast<void**>(&f)); IDXGIAdapter1* a = nullptr; 
    for (UINT i = 0; f->EnumAdapters1(i, &a) != DXGI_ERROR_NOT_FOUND; i++) {
        DXGI_ADAPTER_DESC1 d; a->GetDesc1(&d); LARGE_INTEGER v{}; a->CheckInterfaceSupport(__uuidof(IDXGIDevice), &v);
        printf("GPU %ls %04x:%04x driver %u.%u.%u.%u\n", d.Description, d.VendorId, d.DeviceId, HIWORD(v.HighPart), LOWORD(v.HighPart), HIWORD(v.LowPart), LOWORD(v.LowPart));
        if (d.VendorId == 0x8086 && !dev) D3D11CreateDevice(a, D3D_DRIVER_TYPE_UNKNOWN, nullptr, D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION, &dev, nullptr, &ctx);
        a->Release();
    }
    if (!dev) { printf("no Intel GPU\n"); return 1; }
    ID3D10Multithread* mt = nullptr; if (SUCCEEDED(ctx->QueryInterface(__uuidof(ID3D10Multithread), reinterpret_cast<void**>(&mt)))) mt->SetMultithreadProtected(TRUE);
    { Encoder e; mfxVersion v{}; mfxIMPL impl{}; if (e.select(dev) == MFX_ERR_NONE) { MFXQueryVersion(e.session, &v); MFXQueryIMPL(e.session, &impl); printf("runtime API %u.%u impl %x\n", v.Major, v.Minor, impl); } }
    const std::string part = argc > 1 ? argv[1] : "all"; auto on = [&](const char* p) { return part == p || (part == "all" && std::string(p) != "versus"); };
    if (on("bridge")) {
        for (unsigned c : {1u, 2u, 3u}) bridge(c, 1920, 1080, 1, true);
        for (unsigned c : {1u, 2u}) for (unsigned p : {4u, 7u}) bridge(c, 1920, 1080, p, false);
        for (unsigned c : {1u, 2u}) { bridge(c, 1280, 720, 1, false); bridge(c, 1920, 2160, 1, false); }
    }
    if (on("versus")) for (unsigned c : {1u, 2u}) for (unsigned h : {720u, 1080u}) versus(c, h * 16 / 9, h);
    if (on("versus")) versus(1, 1920, 2160);
    if (on("quality")) for (unsigned c : {1u, 2u}) for (unsigned p : {1u, 4u}) for (unsigned k : {3000u, 5000u, 8000u, 20000u}) quality(c, 1920, 1080, p, k);
#ifndef OLD
    if (on("variants")) for (unsigned p : {1u, 4u}) if (argc < 3 || unsigned(atoi(argv[2])) == p) for (unsigned k : {3000u, 5000u, 8000u, 20000u}) variants(p, k);
    if (on("kept")) { int k = 0; const int only = argc > 2 ? atoi(argv[2]) : -1; for (unsigned p : {1u, 4u}) for (auto [refs, forget] : {std::pair{1u, false}, {2u, false}, {2u, true}, {3u, false}, {3u, true}, {4u, false}}) if (k++ == only || only < 0) kept(p, refs, forget); }
    // Bigger H.264 buffers where there are bits to spare.
    if (on("buffers")) for (unsigned p : {1u, 4u}) for (unsigned k : {8000u, 12000u, 16000u, 20000u, 30000u, 50000u}) for (unsigned frames : {4u, 6u, 8u, 12u}) {
        mfxStatus q, i; char what[20]; snprintf(what, sizeof what, "%u frames", frames);
        judge(custom(1, 1920, 1080, true, [&](Encoder& e) { e.par.mfx.BufferSizeInKB = static_cast<mfxU16>(k * frames / 60 / 8); e.par.mfx.InitialDelayInKB = static_cast<mfxU16>(k * 2 / 60 / 8); }, &q, &i, k, p), what, 1, 1920, 1080, p, k);
    }
    if (on("ride")) for (unsigned p : {1u, 4u}) for (auto [a, b] : {std::pair{8000u, 12000u}, {8000u, 16000u}, {12000u, 18000u}, {20000u, 30000u}, {20000u, 5000u}, {16000u, 2000u}}) for (unsigned frames : {4u, 8u, 12u}) ride(p, a, b, frames);
    if (on("repair")) for (unsigned p : {1u, 4u}) if (argc < 3 || unsigned(atoi(argv[2])) == p) repair(p);
    if (on("band")) for (unsigned c : {1u, 2u}) for (bool low : {true, false}) for (unsigned n : {30u, 120u}) band(c, 1920, 1080, low, n);
    // One at a time (0 to 7) when a number follows: one that hangs the GPU ends its process.
    int at = 0; const int one = argc > 2 ? atoi(argv[2]) : -1;
    if (on("refs")) for (unsigned c : {2u, 1u}) for (bool low : {true, false}) { for (bool longterm : {false, true}) if (at++ == one || one < 0) reject(c, 1920, 1080, low, 4, longterm); }
#endif
    printf("done\n");
    TerminateProcess(GetCurrentProcess(), 0);
}
