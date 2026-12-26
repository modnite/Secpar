// H.264 and HEVC through VA-API with Secpar's own choice of reference pictures. GStreamer's VA encoders
// start the stream over for every bitrate change and answer a loss with a key frame only.
//
// Every frame is predicted from one picture: the last one, or the kept one after a loss. So a lost frame
// costs one frame made from an older picture, not a key frame, and keeping one costs nothing.
#pragma once
#include <va/va.h>
#include <va/va_enc_h264.h>
#include <va/va_enc_hevc.h>
#include <algorithm>
#include <cstdint>
#include <cstring>
#include <vector>

namespace secpar_va {

/// Writes header bits, then wraps them as a NAL unit with a start code and emulation bytes.
struct Bits {
    std::vector<uint8_t> bytes;
    unsigned used = 0; // of the last byte
    void u(unsigned n, uint32_t v) {
        while (n--) {
            if (!used) bytes.push_back(0);
            bytes.back() |= static_cast<uint8_t>(((v >> n) & 1) << (7 - used));
            used = (used + 1) & 7;
        }
    }
    void ue(uint32_t v) {
        unsigned n = 0;
        while ((v + 1) >> (n + 1)) n++;
        u(n, 0); u(n + 1, v + 1);
    }
    void se(int32_t v) { ue(v > 0 ? static_cast<uint32_t>(v) * 2 - 1 : static_cast<uint32_t>(-v) * 2); }
    void stop() { u(1, 1); while (used) u(1, 0); }
    /// The NAL unit and its length in bits.
    std::pair<std::vector<uint8_t>, unsigned> nal() const {
        std::vector<uint8_t> out{0, 0, 0, 1};
        unsigned zeros = 0;
        for (const uint8_t b : bytes) {
            if (zeros >= 2 && b <= 3) { out.push_back(3); zeros = 0; }
            out.push_back(b);
            zeros = b ? 0 : zeros + 1;
        }
        return {out, static_cast<unsigned>(out.size() * 8 - (used ? 8 - used : 0))};
    }
};

struct Settings {
    bool hevc = false, low_power = false;
    unsigned width = 0, height = 0, fps = 60, kbps = 8000;
    /// 1 (best) to the driver's most (fastest); 0 leaves the driver's own.
    unsigned quality = 0;
    /// The rate control's buffer in ms.
    unsigned buffer_ms = 500;
    /// The most a picture other than a key frame may take, in average pictures; 0 for no limit.
    unsigned most = 0;
    /// HEVC: blocks may go without a transform, which suits text.
    bool skip = true;
    /// HEVC: how far below the largest block the quantizer changes; -1 for all the way, as the hardware does.
    int qp_depth = -1;
    /// Trial of what GStreamer does and this doesn't: 1 stronger deblocking, 2 the picture before the last and
    /// the kept one as more references, 4 its rate control window, bits 8, 16 and 24 on its first, lowest and highest quantizer, 16 bit stuffing, 32 frame skip.
    unsigned like = 0;
};

enum class From { Last, Kept, Nothing };

class Encoder {
public:
    static constexpr unsigned INPUTS = 4, PICTURES = 5, DEPTH = 2;
    const char* failed = nullptr; // the call that failed
    VAStatus status = VA_STATUS_SUCCESS;
    std::vector<VASurfaceID> inputs;
    unsigned ctu = 32, min_cb = 16;
    uint32_t features = 0;

    Encoder(VADisplay display, const Settings& settings) : va(display), s(settings) {}
    ~Encoder() { close(); }
    Encoder(const Encoder&) = delete;
    Encoder& operator=(const Encoder&) = delete;

    bool open() {
        profile = s.hevc ? VAProfileHEVCMain : VAProfileH264High;
        const auto entry = s.low_power ? VAEntrypointEncSliceLP : VAEntrypointEncSlice;
        VAConfigAttrib a[] = {{VAConfigAttribRTFormat, 0}, {VAConfigAttribRateControl, 0}, {VAConfigAttribEncPackedHeaders, 0},
                              {VAConfigAttribEncHEVCFeatures, 0}, {VAConfigAttribEncHEVCBlockSizes, 0}, {VAConfigAttribPredictionDirection, 0}};
        if (!ok(vaGetConfigAttributes(va, profile, entry, a, 6), "attributes")) return false;
        if (!(a[0].value & VA_RT_FORMAT_YUV420) || !(a[1].value & VA_RC_CBR) || a[1].value == VA_ATTRIB_NOT_SUPPORTED) return no("needs NV12 and CBR");
        const uint32_t headers = VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE | VA_ENC_PACKED_HEADER_SLICE;
        if (a[2].value == VA_ATTRIB_NOT_SUPPORTED || (a[2].value & headers) != headers) return no("needs packed headers");
        if (s.hevc) {
            if (a[3].value != VA_ATTRIB_NOT_SUPPORTED) features = a[3].value;
            if (a[4].value != VA_ATTRIB_NOT_SUPPORTED) {
                VAConfigAttribValEncHEVCBlockSizes b; b.value = a[4].value;
                ctu = 1u << (b.bits.log2_max_coding_tree_block_size_minus3 + 3);
                min_cb = 1u << (b.bits.log2_min_luma_coding_block_size_minus3 + 3);
                max_tb = b.bits.log2_max_luma_transform_block_size_minus2 + 2; min_tb = b.bits.log2_min_luma_transform_block_size_minus2 + 2;
                depth_inter = b.bits.max_max_transform_hierarchy_depth_inter; depth_intra = b.bits.max_max_transform_hierarchy_depth_intra;
            }
            both_ways = a[5].value != VA_ATTRIB_NOT_SUPPORTED && (a[5].value & VA_PREDICTION_DIRECTION_BI_NOT_EMPTY);
        }
        VAConfigAttrib want[] = {{VAConfigAttribRTFormat, VA_RT_FORMAT_YUV420}, {VAConfigAttribRateControl, VA_RC_CBR}, {VAConfigAttribEncPackedHeaders, headers}};
        if (!ok(vaCreateConfig(va, profile, entry, want, 3, &config), "config")) return false;
        const unsigned block = s.hevc ? min_cb : 16;
        coded_w = (s.width + block - 1) / block * block; coded_h = (s.height + block - 1) / block * block;
        const unsigned w = (s.width + 63) / 64 * 64, h = (s.height + 63) / 64 * 64;
        pictures.resize(PICTURES);
        if (!ok(vaCreateSurfaces(va, VA_RT_FORMAT_YUV420, w, h, pictures.data(), PICTURES, nullptr, 0), "surfaces")) { pictures.clear(); return false; }
        if (!ok(vaCreateContext(va, config, static_cast<int>(coded_w), static_cast<int>(coded_h), VA_PROGRESSIVE, pictures.data(), static_cast<int>(PICTURES), &context), "context")) return false;
        coded_size = s.width * s.height * 3 / 2 + 65536;
        for (auto& b : coded_buffers) if (!ok(vaCreateBuffer(va, context, VAEncCodedBufferType, coded_size, 1, nullptr, &b), "coded buffer")) return false;
        return true;
    }

    void close() {
        for (VABufferID& b : coded_buffers) if (b != VA_INVALID_ID) { vaDestroyBuffer(va, b); b = VA_INVALID_ID; }
        if (context != VA_INVALID_ID) vaDestroyContext(va, context);
        if (!pictures.empty()) vaDestroySurfaces(va, pictures.data(), static_cast<int>(pictures.size()));
        if (!inputs.empty()) vaDestroySurfaces(va, inputs.data(), static_cast<int>(inputs.size()));
        if (config != VA_INVALID_ID) vaDestroyConfig(va, config);
        coded = VA_INVALID_ID; context = VA_INVALID_ID; config = VA_INVALID_ID; pictures.clear(); inputs.clear();
    }

    /// From the next frame on, without a key frame.
    void bitrate(unsigned kbps, unsigned buffer_ms) { rate_changed |= kbps != s.kbps || buffer_ms != s.buffer_ms; s.kbps = kbps; s.buffer_ms = buffer_ms; }
    void like(unsigned bits) { s.like = bits; }
    bool has_kept() const { return kept.surface >= 0; }
    bool has_last() const { return last.surface >= 0; }

    /// Encodes `input`. `keep`: later frames can be made from this one.
    bool encode(VASurfaceID input, From from, bool keep, std::vector<uint8_t>& out) {
        const int at = submit(input, from, keep);
        return at >= 0 && collect(at, input, out, failed, status);
    }
    /// Hands `input` to the chip, which works on up to `DEPTH` pictures at once. The answer names the
    /// one to `collect`; below 0: it failed.
    int submit(VASurfaceID input, From from, bool keep) {
        const bool key = from == From::Nothing || last.surface < 0 || (from == From::Kept && kept.surface < 0);
        if (key) { order = 0; number = 0; last = kept = before = {}; idr++; }
        if (from == From::Kept) before = {}; // lost, maybe
        const Picture ref = key ? Picture{} : from == From::Kept ? kept : last;
        Picture now{free_picture(), order, number, false};
        const int at = static_cast<int>(turn % DEPTH);
        coded = coded_buffers[static_cast<size_t>(at)];
        std::vector<VABufferID> buffers;
        bool fine = parameters(buffers, now, ref, key, from == From::Kept, keep);
        if (fine) {
            fine = ok(vaBeginPicture(va, context, input), "begin");
            if (fine) {
                fine = ok(vaRenderPicture(va, context, buffers.data(), static_cast<int>(buffers.size())), "render");
                const VAStatus end = vaEndPicture(va, context);
                if (fine) fine = ok(end, "end");
            }
        }
        for (const VABufferID b : buffers) vaDestroyBuffer(va, b);
        if (!fine) return -1;
        rate_changed = false; turn++;
        used[static_cast<size_t>(now.surface)] = turn;
        before = key || from == From::Kept || last.lasting ? Picture{} : last;
        if (keep) { kept = now; kept.lasting = true; }
        last = now; last.lasting = keep; was_key = key;
        order++; number = (number + 1) & 0xffff;
        return at;
    }
    /// The last picture submitted is a key frame.
    bool was_key = false;
    /// Waits for picture `at`. May run beside `submit`.
    bool collect(int at, VASurfaceID input, std::vector<uint8_t>& out, const char*& why, VAStatus& st) const {
        const VABufferID buffer = coded_buffers[static_cast<size_t>(at)];
        // The buffer, not the surface, which another encoder may be reading too.
        st = vaSyncBuffer(va, buffer, VA_TIMEOUT_INFINITE);
        if (st == VA_STATUS_ERROR_UNIMPLEMENTED) st = vaSyncSurface(va, input);
        if (st != VA_STATUS_SUCCESS) { why = "sync"; return false; }
        VACodedBufferSegment* part = nullptr;
        st = vaMapBuffer(va, buffer, reinterpret_cast<void**>(&part));
        if (st != VA_STATUS_SUCCESS) { why = "map"; return false; }
        out.clear();
        bool over = false;
        for (; part; part = static_cast<VACodedBufferSegment*>(part->next)) {
            over |= (part->status & VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK) != 0;
            const auto* d = static_cast<const uint8_t*>(part->buf); out.insert(out.end(), d, d + part->size);
        }
        vaUnmapBuffer(va, buffer);
        if (over || out.empty()) { why = over ? "picture too big" : "empty picture"; st = VA_STATUS_ERROR_UNKNOWN; return false; }
        return true;
    }
    /// Surfaces to upload pictures from system memory to.
    bool make_inputs() {
        inputs.resize(INPUTS);
        const unsigned w = (s.width + 63) / 64 * 64, h = (s.height + 63) / 64 * 64;
        if (ok(vaCreateSurfaces(va, VA_RT_FORMAT_YUV420, w, h, inputs.data(), INPUTS, nullptr, 0), "surfaces")) return true;
        inputs.clear();
        return false;
    }
    bool upload(VASurfaceID to, const uint8_t* y, size_t y_stride, const uint8_t* uv, size_t uv_stride) {
        VAImage image; uint8_t* d = nullptr;
        if (!ok(vaDeriveImage(va, to, &image), "image")) return false;
        bool fine = image.format.fourcc == VA_FOURCC_NV12 || no("image format");
        if (fine && (fine = ok(vaMapBuffer(va, image.buf, reinterpret_cast<void**>(&d)), "map"))) {
            for (unsigned i = 0; i < s.height; i++) std::memcpy(d + image.offsets[0] + size_t(i) * image.pitches[0], y + i * y_stride, s.width);
            for (unsigned i = 0; i < s.height / 2; i++) std::memcpy(d + image.offsets[1] + size_t(i) * image.pitches[1], uv + i * uv_stride, s.width);
            vaUnmapBuffer(va, image.buf);
        }
        vaDestroyImage(va, image.image_id);
        return fine;
    }

private:
    struct Picture { int surface = -1; unsigned order = 0, number = 0; bool lasting = false; };
    VADisplay va;
    Settings s;
    VAProfile profile{};
    VAConfigID config = VA_INVALID_ID;
    VAContextID context = VA_INVALID_ID;
    VABufferID coded = VA_INVALID_ID, coded_buffers[DEPTH] = {VA_INVALID_ID, VA_INVALID_ID};
    unsigned turn = 0, used[PICTURES] = {};
    std::vector<VASurfaceID> pictures;
    unsigned coded_w = 0, coded_h = 0, coded_size = 0, order = 0, number = 0, idr = 0;
    unsigned min_tb = 2, max_tb = 5, depth_inter = 3, depth_intra = 3;
    bool rate_changed = false, both_ways = false;
    Picture last, kept, before;

    bool ok(VAStatus st, const char* what) { status = st; if (st != VA_STATUS_SUCCESS) failed = what; return st == VA_STATUS_SUCCESS; }
    bool no(const char* what) { failed = what; status = VA_STATUS_ERROR_UNKNOWN; return false; }
    /// The one unused for longest: the chip may still read the reference of the picture before.
    int free_picture() const {
        int best = -1;
        for (int i = 0; i < static_cast<int>(PICTURES); i++)
            if (i != last.surface && i != kept.surface && i != before.surface && (best < 0 || used[static_cast<size_t>(i)] < used[static_cast<size_t>(best)])) best = i;
        return best;
    }
    static unsigned log2(unsigned v) { unsigned n = 0; while (v >> (n + 1)) n++; return n; }

    bool add(std::vector<VABufferID>& to, VABufferType type, const void* data, size_t size) {
        VABufferID id;
        if (!ok(vaCreateBuffer(va, context, type, static_cast<unsigned>(size), 1, const_cast<void*>(data), &id), "buffer")) return false;
        to.push_back(id);
        return true;
    }
    template <class T> bool misc(std::vector<VABufferID>& to, VAEncMiscParameterType type, const T& value) {
        std::vector<uint8_t> b(sizeof(VAEncMiscParameterBuffer) + sizeof(T));
        reinterpret_cast<VAEncMiscParameterBuffer*>(b.data())->type = type;
        std::memcpy(b.data() + sizeof(VAEncMiscParameterBuffer), &value, sizeof(T));
        return add(to, VAEncMiscParameterBufferType, b.data(), b.size());
    }
    bool header(std::vector<VABufferID>& to, uint32_t type, const Bits& bits) {
        const auto [data, length] = bits.nal();
        VAEncPackedHeaderParameterBuffer p{};
        p.type = type; p.bit_length = length; p.has_emulation_bytes = 1;
        return add(to, VAEncPackedHeaderParameterBufferType, &p, sizeof p) && add(to, VAEncPackedHeaderDataBufferType, data.data(), data.size());
    }

    bool parameters(std::vector<VABufferID>& b, const Picture& now, const Picture& ref, bool key, bool back, bool keep) {
        const uint32_t bps = s.kbps * 1000;
        if (key && !(s.hevc ? hevc_sequence(b, bps) : h264_sequence(b, bps))) return false;
        if (key || rate_changed) {
            VAEncMiscParameterRateControl rc{};
            rc.bits_per_second = bps; rc.target_percentage = 100; rc.window_size = s.buffer_ms;
            rc.rc_flags.bits.disable_bit_stuffing = 1; rc.rc_flags.bits.disable_frame_skip = 1;
            if (s.like & 4) rc.window_size = bps;
            rc.initial_qp = s.like >> 8 & 63; rc.min_qp = s.like >> 16 & 63; rc.max_qp = s.like >> 24 & 63;
            if (s.like & 16) rc.rc_flags.bits.disable_bit_stuffing = 0;
            if (s.like & 32) rc.rc_flags.bits.disable_frame_skip = 0;
            VAEncMiscParameterHRD hrd{};
            hrd.buffer_size = static_cast<uint32_t>(uint64_t(bps) * s.buffer_ms / 1000); hrd.initial_buffer_fullness = hrd.buffer_size / 2;
            VAEncMiscParameterFrameRate fr{}; fr.framerate = s.fps;
            if (!misc(b, VAEncMiscParameterTypeRateControl, rc) || !misc(b, VAEncMiscParameterTypeHRD, hrd) || !misc(b, VAEncMiscParameterTypeFrameRate, fr)) return false;
            if (s.quality) { VAEncMiscParameterBufferQualityLevel q{}; q.quality_level = s.quality; if (!misc(b, VAEncMiscParameterTypeQualityLevel, q)) return false; }
        }
        if (s.most && !key) {
            VAEncMiscParameterBufferMaxFrameSize m{}; m.max_frame_size = bps / s.fps * s.most;
            if (!misc(b, VAEncMiscParameterTypeMaxFrameSize, m)) return false;
        }
        return s.hevc ? hevc_picture(b, now, ref, key, back) : h264_picture(b, now, ref, key, keep);
    }

    static void colours(Bits& v) { // video_signal_type: BT.709, limited range
        v.u(1, 1); v.u(3, 5); v.u(1, 0); v.u(1, 1); v.u(8, 1); v.u(8, 1); v.u(8, 1);
    }

    // ---- H.264 ----
    unsigned h264_level() const {
        const double mbs = coded_w / 16.0 * (coded_h / 16.0), rate = mbs * s.fps;
        return mbs <= 8192 && rate <= 245760 ? 41 : mbs <= 8704 && rate <= 522240 ? 42 : mbs <= 36864 && rate <= 983040 ? 51 : 52;
    }
    unsigned refs() const { return s.like & 2 ? 3 : 2; }
    bool h264_sequence(std::vector<VABufferID>& b, uint32_t bps) {
        const unsigned right = (coded_w - s.width) / 2, bottom = (coded_h - s.height) / 2;
        VAEncSequenceParameterBufferH264 q{};
        q.level_idc = static_cast<uint8_t>(h264_level()); q.intra_period = q.intra_idr_period = 0xffff; q.ip_period = 1; q.bits_per_second = bps; q.max_num_ref_frames = refs();
        q.picture_width_in_mbs = static_cast<uint16_t>(coded_w / 16); q.picture_height_in_mbs = static_cast<uint16_t>(coded_h / 16);
        auto& f = q.seq_fields.bits;
        f.chroma_format_idc = 1; f.frame_mbs_only_flag = 1; f.direct_8x8_inference_flag = 1; f.log2_max_frame_num_minus4 = 12; f.log2_max_pic_order_cnt_lsb_minus4 = 12;
        q.frame_cropping_flag = right || bottom; q.frame_crop_right_offset = right; q.frame_crop_bottom_offset = bottom;
        q.vui_parameters_present_flag = 1; q.vui_fields.bits.timing_info_present_flag = 1; q.vui_fields.bits.bitstream_restriction_flag = 1;
        q.vui_fields.bits.log2_max_mv_length_horizontal = q.vui_fields.bits.log2_max_mv_length_vertical = 15; q.vui_fields.bits.motion_vectors_over_pic_boundaries_flag = 1;
        q.num_units_in_tick = 1; q.time_scale = s.fps * 2;
        if (!add(b, VAEncSequenceParameterBufferType, &q, sizeof q)) return false;
        Bits p;
        p.u(8, 0x67); p.u(8, 100); p.u(8, 0); p.u(8, h264_level()); p.ue(0);
        p.ue(1); p.ue(0); p.ue(0); p.u(1, 0); p.u(1, 0); // 4:2:0, 8 bit
        p.ue(12); p.ue(0); p.ue(12); p.ue(refs()); p.u(1, 1); // frame numbers can have gaps: that is a loss
        p.ue(coded_w / 16 - 1); p.ue(coded_h / 16 - 1); p.u(1, 1); p.u(1, 1);
        p.u(1, q.frame_cropping_flag); if (q.frame_cropping_flag) { p.ue(0); p.ue(right); p.ue(0); p.ue(bottom); }
        p.u(1, 1); p.u(1, 0); p.u(1, 0); colours(p); p.u(1, 0);
        p.u(1, 1); p.u(32, 1); p.u(32, s.fps * 2); p.u(1, 0); p.u(1, 0); p.u(1, 0); p.u(1, 0);
        p.u(1, 1); p.u(1, 1); p.ue(0); p.ue(0); p.ue(15); p.ue(15); p.ue(0); p.ue(refs());
        p.stop();
        Bits pp;
        pp.u(8, 0x68); pp.ue(0); pp.ue(0); pp.u(1, 1); pp.u(1, 0); pp.ue(0); pp.ue(0); pp.ue(0); pp.u(1, 0); pp.u(2, 0);
        pp.se(0); pp.se(0); pp.se(0); pp.u(1, 1); pp.u(1, 0); pp.u(1, 0); pp.u(1, 1); pp.u(1, 0); pp.se(0);
        pp.stop();
        return header(b, VAEncPackedHeaderSequence, p) && header(b, VAEncPackedHeaderPicture, pp);
    }
    VAPictureH264 h264_ref(const Picture& p) const {
        VAPictureH264 v{};
        v.picture_id = pictures[static_cast<size_t>(p.surface)]; v.frame_idx = p.lasting ? 0 : p.number;
        v.flags = p.lasting ? VA_PICTURE_H264_LONG_TERM_REFERENCE : VA_PICTURE_H264_SHORT_TERM_REFERENCE;
        v.TopFieldOrderCnt = v.BottomFieldOrderCnt = static_cast<int32_t>(p.order * 2);
        return v;
    }
    bool h264_picture(std::vector<VABufferID>& b, const Picture& now, const Picture& ref, bool key, bool keep) {
        VAPictureH264 none{}; none.picture_id = VA_INVALID_SURFACE; none.flags = VA_PICTURE_H264_INVALID;
        VAEncPictureParameterBufferH264 q{};
        q.CurrPic = h264_ref(now); q.CurrPic.flags = 0;
        for (auto& r : q.ReferenceFrames) r = none;
        unsigned n = 0;
        if (!key) { if (last.surface != kept.surface) q.ReferenceFrames[n++] = h264_ref(last); if (kept.surface >= 0) q.ReferenceFrames[n++] = h264_ref(kept); }
        const bool more = !key && (s.like & 2) && ref.surface == last.surface;
        std::vector<Picture> list; if (!key) list.push_back(ref);
        if (more && before.surface >= 0) { list.push_back(before); q.ReferenceFrames[n++] = h264_ref(before); }
        if (more && kept.surface >= 0 && kept.surface != ref.surface) list.push_back(kept);
        q.coded_buf = coded; q.frame_num = static_cast<uint16_t>(now.number); q.pic_init_qp = 26;
        auto& f = q.pic_fields.bits;
        f.idr_pic_flag = key; f.reference_pic_flag = 1; f.entropy_coding_mode_flag = 1; f.transform_8x8_mode_flag = 1; f.deblocking_filter_control_present_flag = 1;
        if (!add(b, VAEncPictureParameterBufferType, &q, sizeof q)) return false;
        Bits p;
        p.u(8, key ? 0x65 : 0x41); p.ue(0); p.ue(key ? 7 : 5); p.ue(0); p.u(16, now.number);
        if (key) p.ue(idr & 1);
        p.u(16, now.order * 2);
        if (!key) {
            p.u(1, list.size() > 1); if (list.size() > 1) p.ue(static_cast<unsigned>(list.size() - 1)); // one, as the parameter set says, or more
            // Pictures kept for longer come after the others by themselves, so one is named.
            const bool name = ref.lasting || list.size() > 1;
            p.u(1, name);
            unsigned from = now.number;
            if (name) {
                for (const Picture& r : list) {
                    if (r.lasting) { p.ue(2); p.ue(0); } else { p.ue(0); p.ue((from - r.number - 1) & 0xffff); from = r.number; }
                }
                p.ue(3);
            }
        }
        if (key) { p.u(1, 0); p.u(1, keep); } // a kept key frame is long term 0
        else {
            p.u(1, keep);
            // The first one kept needs room: the oldest of the other references goes.
<<<<<<< HEAD
            if (keep && kept.surface < 0 && now.number >= refs()) { p.ue(1); p.ue(refs() - 1); }
=======
            if (keep && kept.surface < 0 && now.number >= 2) { p.ue(1); p.ue(1); }
>>>>>>> 96b948edf3034f507aae0f11f89243d7a5876d9c
            if (keep) { p.ue(4); p.ue(1); p.ue(6); p.ue(0); p.ue(0); }
        }
        if (!key) p.ue(0);
        const int deblock = s.like & 1 ? 2 : 0;
        p.se(0); p.ue(0); p.se(deblock); p.se(deblock);
        if (!header(b, VAEncPackedHeaderSlice, p)) return false;
        VAEncSliceParameterBufferH264 sl{};
        sl.num_macroblocks = coded_w / 16 * (coded_h / 16); sl.macroblock_info = VA_INVALID_ID; sl.slice_type = key ? 2 : 0; sl.idr_pic_id = idr & 1;
        sl.pic_order_cnt_lsb = static_cast<uint16_t>(now.order * 2);
        for (auto& r : sl.RefPicList0) r = none;
        for (auto& r : sl.RefPicList1) r = none;
        for (size_t i = 0; i < list.size(); i++) sl.RefPicList0[i] = h264_ref(list[i]);
        if (list.size() > 1) { sl.num_ref_idx_active_override_flag = 1; sl.num_ref_idx_l0_active_minus1 = static_cast<uint8_t>(list.size() - 1); }
        sl.slice_alpha_c0_offset_div2 = sl.slice_beta_offset_div2 = static_cast<int8_t>(deblock);
        return add(b, VAEncSliceParameterBufferType, &sl, sizeof sl);
    }

    // ---- HEVC ----
    void hevc_profile(Bits& p) const {
        const double rate = double(s.width) * s.height * s.fps;
        const unsigned level = rate <= 66846720 ? 120 : rate <= 133693440 ? 123 : rate <= 267386880 ? 150 : rate <= 534773760 ? 153 : 156;
        p.u(2, 0); p.u(1, 0); p.u(5, 1); p.u(32, 0x60000000); // Main
        p.u(1, 1); p.u(1, 0); p.u(1, 0); p.u(1, 1); p.u(32, 0); p.u(12, 0); p.u(8, level);
    }
    bool hevc_sequence(std::vector<VABufferID>& b, uint32_t bps) {
        VAConfigAttribValEncHEVCFeatures has; has.value = features;
        amp = has.bits.amp; sao = has.bits.sao; skip = s.skip && has.bits.transform_skip;
        qp_depth = s.qp_depth < 0 ? log2(ctu) - log2(min_cb) : static_cast<unsigned>(s.qp_depth);
        VAEncSequenceParameterBufferHEVC q{};
        q.general_profile_idc = 1; q.general_level_idc = 153; q.intra_period = q.intra_idr_period = 0xffff; q.ip_period = 1; q.bits_per_second = bps;
        q.pic_width_in_luma_samples = static_cast<uint16_t>(coded_w); q.pic_height_in_luma_samples = static_cast<uint16_t>(coded_h);
        auto& f = q.seq_fields.bits; f.chroma_format_idc = 1; f.amp_enabled_flag = amp; f.sample_adaptive_offset_enabled_flag = sao; f.low_delay_seq = 1;
        q.log2_min_luma_coding_block_size_minus3 = static_cast<uint8_t>(log2(min_cb) - 3); q.log2_diff_max_min_luma_coding_block_size = static_cast<uint8_t>(log2(ctu) - log2(min_cb));
        q.log2_min_transform_block_size_minus2 = static_cast<uint8_t>(min_tb - 2); q.log2_diff_max_min_transform_block_size = static_cast<uint8_t>(max_tb - min_tb);
        q.max_transform_hierarchy_depth_inter = static_cast<uint8_t>(depth_inter); q.max_transform_hierarchy_depth_intra = static_cast<uint8_t>(depth_intra);
        q.vui_parameters_present_flag = 0;
        if (!add(b, VAEncSequenceParameterBufferType, &q, sizeof q)) return false;
        Bits v, p, pp;
        v.u(16, 0x4001); v.u(4, 0); v.u(2, 3); v.u(6, 0); v.u(3, 0); v.u(1, 1); v.u(16, 0xffff); hevc_profile(v);
        v.u(1, 1); v.ue(2); v.ue(0); v.ue(0); v.u(6, 0); v.ue(0); v.u(1, 0); v.u(1, 0); v.stop();
        p.u(16, 0x4201); p.u(4, 0); p.u(3, 0); p.u(1, 1); hevc_profile(p); p.ue(0); p.ue(1); p.ue(coded_w); p.ue(coded_h);
        const bool crop = coded_w != s.width || coded_h != s.height;
        p.u(1, crop); if (crop) { p.ue(0); p.ue((coded_w - s.width) / 2); p.ue(0); p.ue((coded_h - s.height) / 2); }
        p.ue(0); p.ue(0); p.ue(8); p.u(1, 1); p.ue(2); p.ue(0); p.ue(0);
        p.ue(log2(min_cb) - 3); p.ue(log2(ctu) - log2(min_cb)); p.ue(min_tb - 2); p.ue(max_tb - min_tb); p.ue(depth_inter); p.ue(depth_intra);
        p.u(1, 0); p.u(1, amp); p.u(1, sao); p.u(1, 0); p.ue(0); p.u(1, 0); p.u(1, 0); p.u(1, 0);
        p.u(1, 1); p.u(1, 0); p.u(1, 0); colours(p); p.u(1, 0); p.u(1, 0); p.u(1, 0); p.u(1, 0); p.u(1, 0);
        p.u(1, 1); p.u(32, 1); p.u(32, s.fps); p.u(1, 0); p.u(1, 0); p.u(1, 0); p.u(1, 0); p.stop();
        pp.u(16, 0x4401); pp.ue(0); pp.ue(0); pp.u(1, 0); pp.u(1, 0); pp.u(3, 0); pp.u(1, 0); pp.u(1, 0); pp.ue(0); pp.ue(0); pp.se(0); pp.u(1, 0); pp.u(1, skip);
        pp.u(1, 1); pp.ue(qp_depth); pp.se(0); pp.se(0); pp.u(1, 0); pp.u(1, 0); pp.u(1, 0); pp.u(1, 0); pp.u(1, 0); pp.u(1, 0); pp.u(1, 1);
        pp.u(1, 0); pp.u(1, 0); pp.u(1, 0); pp.ue(0); pp.u(1, 0); pp.u(1, 0); pp.stop();
        // The driver takes the video parameter set as part of the sequence's headers.
        auto [first, n1] = v.nal(); const auto [second, n2] = p.nal(); (void)n1; (void)n2;
        first.insert(first.end(), second.begin(), second.end());
        VAEncPackedHeaderParameterBuffer h{}; h.type = VAEncPackedHeaderSequence; h.bit_length = static_cast<uint32_t>(first.size() * 8); h.has_emulation_bytes = 1;
        return add(b, VAEncPackedHeaderParameterBufferType, &h, sizeof h) && add(b, VAEncPackedHeaderDataBufferType, first.data(), first.size()) && header(b, VAEncPackedHeaderPicture, pp);
    }
    bool amp = false, sao = false, skip = false;
    unsigned qp_depth = 0;
    VAPictureHEVC hevc_ref(const Picture& p, bool used) const {
        VAPictureHEVC v{}; v.picture_id = pictures[static_cast<size_t>(p.surface)]; v.pic_order_cnt = static_cast<int32_t>(p.order);
        v.flags = used ? VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE : 0;
        return v;
    }
    bool hevc_picture(std::vector<VABufferID>& b, const Picture& now, const Picture& ref, bool key, bool back) {
        VAPictureHEVC none{}; none.picture_id = VA_INVALID_SURFACE; none.flags = VA_PICTURE_HEVC_INVALID;
        VAEncPictureParameterBufferHEVC q{};
        q.decoded_curr_pic = hevc_ref(now, false);
        for (auto& r : q.reference_frames) r = none;
        if (!key) q.reference_frames[0] = hevc_ref(ref, true);
        q.coded_buf = coded; q.collocated_ref_pic_index = 0xff; q.pic_init_qp = 26; q.nal_unit_type = key ? 19 : 1;
        auto& f = q.pic_fields.bits;
        f.idr_pic_flag = key; f.coding_type = key ? 1 : 2; f.reference_pic_flag = 1; f.transform_skip_enabled_flag = skip; f.cu_qp_delta_enabled_flag = 1; q.diff_cu_qp_delta_depth = static_cast<uint8_t>(qp_depth); f.pps_loop_filter_across_slices_enabled_flag = 1;
        if (!add(b, VAEncPictureParameterBufferType, &q, sizeof q)) return false;
        const bool gpb = !key && both_ways;
        Bits p;
        p.u(16, key ? 0x2601 : 0x0201); p.u(1, 1); if (key) p.u(1, 0);
        p.ue(0); p.ue(key ? 2 : gpb ? 0 : 1);
        if (!key) {
            p.u(12, now.order & 0xfff); p.u(1, 0);
            // The pictures the client keeps: a repair names the kept one alone, as the last may never have come.
            struct Ref { unsigned back; bool used; }; std::vector<Ref> refs;
            if (!back && last.surface != kept.surface) refs.push_back({now.order - last.order, true});
            if (kept.surface >= 0) refs.push_back({now.order - kept.order, back || last.surface == kept.surface});
            p.ue(static_cast<uint32_t>(refs.size())); p.ue(0);
            unsigned at = 0;
            for (const auto& r : refs) { p.ue(r.back - at - 1); p.u(1, r.used); at = r.back; }
        }
        if (sao) { p.u(1, 1); p.u(1, 1); }
        if (!key) { p.u(1, 0); if (gpb) p.u(1, 0); p.ue(0); }
        p.se(0); p.u(1, 1);
        p.stop();
        if (!header(b, VAEncPackedHeaderSlice, p)) return false;
        VAEncSliceParameterBufferHEVC sl{};
        sl.num_ctu_in_slice = (coded_w + ctu - 1) / ctu * ((coded_h + ctu - 1) / ctu); sl.slice_type = key ? 2 : gpb ? 0 : 1; sl.max_num_merge_cand = 5;
        for (auto& r : sl.ref_pic_list0) r = none;
        for (auto& r : sl.ref_pic_list1) r = none;
        if (!key) { sl.ref_pic_list0[0] = hevc_ref(ref, true); if (gpb) sl.ref_pic_list1[0] = sl.ref_pic_list0[0]; }
        auto& x = sl.slice_fields.bits; x.last_slice_of_pic_flag = 1; x.slice_sao_luma_flag = x.slice_sao_chroma_flag = sao; x.slice_loop_filter_across_slices_enabled_flag = 1; x.collocated_from_l0_flag = 1;
        return add(b, VAEncSliceParameterBufferType, &sl, sizeof sl);
    }
};
}
