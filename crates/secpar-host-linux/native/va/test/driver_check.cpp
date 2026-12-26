// What this computer's VA driver makes of encoder.hpp: bitrate changes, repairs from a kept picture,
// limits on key frames, refresh sweeps. Needs ffmpeg to decode. Not part of the build:
//   g++ -std=c++17 -O2 driver_check.cpp -o check -lva -lva-drm && ./check [/dev/dri/renderD128] [part,part]
#include "../encoder.hpp"
#include <chrono>
#include <cmath>
#include <cstdio>
#include <fcntl.h>
#include <functional>
#include <numeric>
#include <string>
#include <unistd.h>
#include <va/va_drm.h>
using namespace secpar_va;
static constexpr unsigned W = 1920, H = 1080;
using Pic = std::vector<uint8_t>;
static VADisplay display;
static std::vector<Pic> pictures;

static double ms(std::chrono::steady_clock::time_point from) { return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - from).count(); }

/// Noise at three scales with hard edges; the left half stands still, the right half scrolls.
static void make_pictures(unsigned n) {
    uint32_t seed = 1; auto noise = [&] { seed = seed * 1664525u + 1013904223u; return int(seed >> 24); };
    std::vector<int> fine(1 << 16), mid(1 << 12), coarse(1 << 8);
    for (auto* v : {&fine, &mid, &coarse}) for (auto& x : *v) x = noise();
    Pic texture(W * H * 2);
    for (unsigned y = 0; y < 2 * H; y++) for (unsigned x = 0; x < W; x++)
        texture[y * W + x] = uint8_t(std::clamp(40 + ((x / 7 + y / 11) % 5 ? 0 : 60) + fine[(y % 256) * 256 + x % 256] / 8 + mid[(y / 8 % 64) * 64 + x / 8 % 64] / 4 + coarse[(y / 64 % 16) * 16 + x / 64 % 16] / 4, 16, 235));
    for (unsigned i = 0; i < n; i++) {
        Pic p(W * H * 3 / 2, 128);
        for (unsigned y = 0; y < H; y++) { std::memcpy(&p[y * W], &texture[y * W], W / 2); std::memcpy(&p[y * W + W / 2], &texture[(y + i * 3 % H) * W + W / 2], W / 2); }
        pictures.push_back(std::move(p));
    }
}
static bool upload(VASurfaceID to, const Pic& p) {
    VAImage image; uint8_t* d;
    if (vaDeriveImage(display, to, &image) || image.format.fourcc != VA_FOURCC_NV12) return false;
    const bool fine = !vaMapBuffer(display, image.buf, reinterpret_cast<void**>(&d));
    if (fine) {
        for (unsigned y = 0; y < H; y++) std::memcpy(d + image.offsets[0] + y * image.pitches[0], &p[y * W], W);
        for (unsigned y = 0; y < H / 2; y++) std::memcpy(d + image.offsets[1] + y * image.pitches[1], &p[(H + y) * W], W);
        vaUnmapBuffer(display, image.buf);
    }
    vaDestroyImage(display, image.image_id);
    return fine;
}
static std::vector<Pic> decode(bool hevc, const std::vector<Pic>& coded) {
    char name[] = "/tmp/va-check-XXXXXX"; const int fd = mkstemp(name); FILE* f = fdopen(fd, "wb");
    for (const auto& c : coded) fwrite(c.data(), 1, c.size(), f);
    fclose(f);
    const std::string cmd = std::string("ffmpeg -v error -flags output_corrupt -flags2 showall -f ") + (hevc ? "hevc" : "h264") + " -i " + name + " -fps_mode passthrough -f rawvideo -pix_fmt nv12 - 2>" + name + ".log";
    std::vector<Pic> out; FILE* p = popen(cmd.c_str(), "r");
    for (Pic one(W * H * 3 / 2); p && fread(one.data(), 1, one.size(), p) == one.size();) out.push_back(one);
    if (p) pclose(p);
    const std::string log = std::string(name) + ".log"; FILE* l = fopen(log.c_str(), "r"); char line[200]; unsigned lines = 0;
    while (l && fgets(line, sizeof line, l)) if (lines++ < 2) printf("    decoder: %s", line);
    if (l) fclose(l);
    if (lines > 2) printf("    decoder: %u lines in all\n", lines);
    unlink(name); unlink(log.c_str()); return out;
}
static double db(const Pic& a, const Pic& b) { uint64_t s = 0; for (unsigned i = 0; i < W * H; i++) { const int d = int(a[i]) - b[i]; s += uint64_t(d * d); } return 10 * std::log10(255. * 255 * W * H / double(std::max<uint64_t>(s, 1))); }

struct Step { From from = From::Last; bool keep = false; unsigned kbps = 0; const unsigned* sweep = nullptr; };
struct Run { std::vector<Pic> coded; std::vector<double> took; bool fine = true; };
static Run run(const Settings& s, unsigned frames, const std::function<Step(unsigned)>& plan) {
    Run r; Encoder e(display, s);
    if (!e.open()) { printf("    does not open: %s (%s)\n", e.failed, vaErrorStr(e.status)); r.fine = false; return r; }
    for (unsigned i = 0; i < frames; i++) {
        const VASurfaceID in = e.inputs[i % e.inputs.size()];
        if (!upload(in, pictures[i % pictures.size()])) { printf("    no upload\n"); r.fine = false; return r; }
        const Step step = plan(i); if (step.kbps) e.bitrate(step.kbps);
        Pic out; const auto t = std::chrono::steady_clock::now();
        if (!e.encode(in, step.from, step.keep, out, step.sweep)) { printf("    frame %u fails: %s (%s)\n", i, e.failed, vaErrorStr(e.status)); r.fine = false; return r; }
        r.took.push_back(ms(t)); r.coded.push_back(std::move(out));
    }
    return r;
}
static bool is_key(bool hevc, const Pic& p) {
    for (size_t i = 0; i + 4 < p.size() && i < 400; i++) if (!p[i] && !p[i + 1] && p[i + 2] == 1) { const unsigned t = hevc ? (p[i + 3] >> 1) & 63 : p[i + 3] & 31; if (hevc ? t == 19 || t == 20 : t == 5) return true; }
    return false;
}
static std::string keys(bool hevc, const Run& r) { std::string s; for (size_t i = 0; i < r.coded.size(); i++) if (is_key(hevc, r.coded[i])) s += " " + std::to_string(i); return s; }
static double mean(const std::vector<double>& v, size_t a, size_t b) { b = std::min(b, v.size()); return b > a ? std::accumulate(v.begin() + long(a), v.begin() + long(b), 0.) / double(b - a) : 0; }
static double kbps(const Run& r, size_t a, size_t b) { double n = 0; b = std::min(b, r.coded.size()); for (size_t i = a; i < b; i++) n += double(r.coded[i].size()); return n * 8 * 60 / 1000 / double(b - a); }
static double latest(const Run& r, size_t a, size_t b, unsigned rate) { double free = 0, most = 0; for (size_t i = a; i < std::min(b, r.coded.size()); i++) { const double at = double(i) * 1000 / 60; free = std::max(free, at) + double(r.coded[i].size()) * 8 / (rate * 1.5); most = std::max(most, free - at); } return most; }
static std::vector<double> quality(bool hevc, const Run& r) { std::vector<double> q; const auto d = decode(hevc, r.coded); for (size_t i = 0; i < d.size(); i++) q.push_back(db(d[i], pictures[i % pictures.size()])); return q; }

int main(int argc, char** argv) {
    setvbuf(stdout, nullptr, _IOLBF, 0);
    const char* card = argc > 1 ? argv[1] : "/dev/dri/renderD128"; const std::string only = argc > 2 ? argv[2] : "";
    const int fd = ::open(card, O_RDWR); display = vaGetDisplayDRM(fd); int major, minor;
    if (fd < 0 || vaInitialize(display, &major, &minor)) { printf("no VA on %s\n", card); return 1; }
    printf("VA %d.%d, %s\n", major, minor, vaQueryVendorString(display));
    make_pictures(240);
    auto part = [&](const char* name) { return only.empty() || ("," + only + ",").find(std::string(",") + name + ",") != std::string::npos; };
    for (const bool hevc : {false, true}) for (const bool low : {false, true}) {
        const char* codec = hevc ? "HEVC" : "H.264";
        Settings s; s.hevc = hevc; s.low_power = low; s.width = W; s.height = H;
        { Encoder e(display, s); if (!e.open()) { printf("== %s low power %d: %s (%s)\n", codec, low, e.failed, vaErrorStr(e.status)); continue; } printf("== %s low power %d: coding blocks %u to %u, features %08x\n", codec, low, e.min_cb, e.ctu, e.features); }
        if (part("plain")) for (const unsigned rate : {4000u, 8000u, 16000u}) for (const unsigned buffer : {2000u, 500u, 130u}) {
            s.kbps = rate; s.buffer_ms = buffer; const Run r = run(s, 240, [](unsigned) { return Step{}; }); if (!r.fine) break;
            const auto q = quality(hevc, r); auto t = r.took; std::sort(t.begin(), t.end());
            printf("  %u kbps, buffer %u ms: %zu shown, first second %.2f dB, then %.2f %.2f %.2f, %.0f kbps, first %zu KB, latest by %.0f then %.0f ms, encoding %.1f ms, p95 %.1f, keys%s\n", rate, buffer, q.size(),
                mean(q, 0, 60), mean(q, 60, 120), mean(q, 120, 180), mean(q, 180, 240), kbps(r, 60, 240), r.coded[0].size() / 1000, latest(r, 0, 60, rate), latest(r, 60, 240, rate), t[t.size() / 2], t[t.size() * 95 / 100], keys(hevc, r).c_str());
        }
        s.kbps = 8000; s.buffer_ms = 500;
        if (part("rates")) {
            const Run r = run(s, 240, [](unsigned i) { Step t; t.kbps = i == 60 ? 4000 : i == 120 ? 16000 : i == 180 ? 2000 : 0; return t; });
            if (r.fine) { const auto q = quality(hevc, r); printf("  8000, 4000, 16000, 2000 kbps: %.0f %.0f %.0f %.0f (last half seconds %.0f %.0f %.0f), %.2f %.2f %.2f %.2f dB, latest after the last cut %.0f ms, keys%s\n", kbps(r, 0, 60), kbps(r, 60, 120), kbps(r, 120, 180), kbps(r, 180, 240), kbps(r, 90, 120), kbps(r, 150, 180), kbps(r, 210, 240), mean(q, 0, 60), mean(q, 60, 120), mean(q, 120, 180), mean(q, 180, 240), latest(r, 180, 240, 2000), keys(hevc, r).c_str()); }
        }
        if (part("repair")) {
            struct Loss { unsigned from, to; }; const Loss losses[] = {{3, 6}, {64, 67}, {110, 121}, {150, 152}, {182, 184}};
            const Run r = run(s, 240, [&](unsigned i) { Step t; t.keep = i % 60 == 0 || i == 181; for (const auto& l : losses) if (l.to == i) t.from = From::Kept; return t; });
            const Run plain = run(s, 240, [](unsigned) { return Step{}; });
            if (r.fine && plain.fine) {
                const auto whole = decode(hevc, r.coded); const auto q = quality(hevc, r), p = quality(hevc, plain);
                printf("  keeping one a second, five repairs: %zu shown, %.2f dB, without any %.2f, %.0f kbps, keys%s\n", whole.size(), mean(q, 0, 240), mean(p, 0, 240), kbps(r, 0, 240), keys(hevc, r).c_str());
                for (const auto& l : losses) {
                    std::vector<Pic> part(r.coded.begin(), r.coded.begin() + l.from); part.insert(part.end(), r.coded.begin() + l.to, r.coded.begin() + std::min(l.to + 20, 240u));
                    const auto d = decode(hevc, part); unsigned most = 0, differ = 0;
                    if (d.empty() || whole.size() < l.to + 20) { printf("    nothing to compare\n"); continue; }
                    const auto& a = d.back(); const auto& b = whole[l.to + 19]; for (size_t i = 0; i < a.size(); i++) { const unsigned x = unsigned(std::abs(int(a[i]) - b[i])); most = std::max(most, x); differ += x > 0; }
                    printf("    lost %u to %u: repair %zu KB, before %.2f dB, then %.2f %.2f %.2f, next 30 %.2f; %zu of %zu shown, the last differs by %u at most, in %.2f%%\n", l.from, l.to - 1, r.coded[l.to].size() / 1000, mean(q, l.to - 1, l.to), mean(q, l.to, l.to + 1), mean(q, l.to + 1, l.to + 2), mean(q, l.to + 2, l.to + 3), mean(q, l.to, l.to + 30), d.size(), part.size(), most, 100. * differ / double(a.size()));
                }
            }
        }
        if (part("keys")) for (const unsigned most : {0u, 12u, 6u, 3u}) {
            s.most = most; const Run r = run(s, 240, [](unsigned i) { Step t; if (i == 120) t.from = From::Nothing; return t; }); if (!r.fine) continue;
            const auto q = quality(hevc, r);
            printf("  a key frame at 120, limit %u pictures: %zu KB then %zu %zu %zu, before %.2f dB, then %.2f %.2f, next 30 %.2f, later %.2f, latest by %.0f ms; the first one %zu KB, keys%s\n", most, r.coded[120].size() / 1000, r.coded[121].size() / 1000, r.coded[122].size() / 1000, r.coded[123].size() / 1000,
                mean(q, 90, 120), mean(q, 120, 121), mean(q, 121, 122), mean(q, 120, 150), mean(q, 150, 240), latest(r, 120, 240, 8000), r.coded[0].size() / 1000, keys(hevc, r).c_str());
        }
        s.most = 0;
        if (part("sweep")) {
            // Six steps of a sixth of the width from frame 123 on; 120 to 122 are lost.
            const unsigned block = hevc ? 32 : 16, wide = (W / block + 5) / 6; unsigned bands[6][2]; for (unsigned i = 0; i < 6; i++) { bands[i][0] = i * wide * block / 16; bands[i][1] = wide * block / 16; }
            const Run r = run(s, 180, [&](unsigned i) { Step t; if (i >= 123 && i < 129) t.sweep = bands[i - 123]; return t; });
            if (r.fine) {
                const auto whole = decode(hevc, r.coded); std::vector<Pic> part(r.coded.begin(), r.coded.begin() + 120); part.insert(part.end(), r.coded.begin() + 123, r.coded.end());
                const auto d = decode(hevc, part); unsigned most = 0, differ = 0; for (size_t i = 0; !d.empty() && i < d.back().size(); i++) { const unsigned x = unsigned(std::abs(int(d.back()[i]) - whole.back()[i])); most = std::max(most, x); differ += x > 0; }
                printf("  a sweep of 6: sizes %zu %zu %zu %zu %zu %zu KB, %zu of %zu shown, the last differs by %u at most, in %.2f%%, keys%s\n", r.coded[123].size() / 1000, r.coded[124].size() / 1000, r.coded[125].size() / 1000, r.coded[126].size() / 1000, r.coded[127].size() / 1000, r.coded[128].size() / 1000, d.size(), part.size(), most, 100. * differ / (W * H * 1.5), keys(hevc, r).c_str());
            }
        }
    }
    vaTerminate(display); ::close(fd); printf("done\n");
}
