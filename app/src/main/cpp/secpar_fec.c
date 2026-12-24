// GF(2^8) arithmetic for the stream's error correction (ReedSolomon.kt), 16 bytes at a time, as
// crates/secpar-stream/src/gf.rs.
#include <jni.h>
#include <stdint.h>
#if defined(__ARM_NEON)
#include <arm_neon.h>
#elif defined(__SSSE3__)
#include <tmmintrin.h>
#endif

// For each factor its products with 0..15, then with 0x00, 0x10 .. 0xF0.
static uint8_t nibbles[256][32];

static uint8_t mul(int a, int b) {
    int r = 0;
    for (; b; b >>= 1) {
        if (b & 1) r ^= a;
        a <<= 1;
        if (a & 0x100) a ^= 0x11D;
    }
    return (uint8_t)r;
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    for (int f = 0; f < 256; f++)
        for (int i = 0; i < 16; i++) {
            nibbles[f][i] = mul(f, i);
            nibbles[f][16 + i] = mul(f, i << 4);
        }
    return JNI_VERSION_1_6;
}

/** out[i] ^= factor * src[i] for the first [n] bytes; both arrays are at least that long. */
JNIEXPORT void JNICALL Java_com_pcremote_prs_FecNative_mulAdd(JNIEnv *env, jobject self, jint factor, jbyteArray src, jbyteArray out, jint n) {
    const uint8_t *t = nibbles[factor & 0xFF];
    uint8_t *s = (*env)->GetPrimitiveArrayCritical(env, src, 0);
    if (!s) return;
    uint8_t *o = (*env)->GetPrimitiveArrayCritical(env, out, 0);
    if (o) {
        int i = 0;
#if defined(__aarch64__)
        uint8x16_t low = vld1q_u8(t), high = vld1q_u8(t + 16), mask = vdupq_n_u8(15);
        for (; i + 16 <= n; i += 16) {
            uint8x16_t v = vld1q_u8(s + i);
            uint8x16_t p = veorq_u8(vqtbl1q_u8(low, vandq_u8(v, mask)), vqtbl1q_u8(high, vshrq_n_u8(v, 4)));
            vst1q_u8(o + i, veorq_u8(vld1q_u8(o + i), p));
        }
#elif defined(__ARM_NEON)
        uint8x8x2_t low = {{vld1_u8(t), vld1_u8(t + 8)}}, high = {{vld1_u8(t + 16), vld1_u8(t + 24)}};
        uint8x8_t mask = vdup_n_u8(15);
        for (; i + 8 <= n; i += 8) {
            uint8x8_t v = vld1_u8(s + i);
            uint8x8_t p = veor_u8(vtbl2_u8(low, vand_u8(v, mask)), vtbl2_u8(high, vshr_n_u8(v, 4)));
            vst1_u8(o + i, veor_u8(vld1_u8(o + i), p));
        }
#elif defined(__SSSE3__)
        __m128i low = _mm_loadu_si128((const __m128i *)t), high = _mm_loadu_si128((const __m128i *)(t + 16)), mask = _mm_set1_epi8(15);
        for (; i + 16 <= n; i += 16) {
            __m128i v = _mm_loadu_si128((const __m128i *)(s + i));
            __m128i p = _mm_xor_si128(_mm_shuffle_epi8(low, _mm_and_si128(v, mask)), _mm_shuffle_epi8(high, _mm_and_si128(_mm_srli_epi64(v, 4), mask)));
            _mm_storeu_si128((__m128i *)(o + i), _mm_xor_si128(_mm_loadu_si128((const __m128i *)(o + i)), p));
        }
#endif
        for (; i < n; i++) o[i] ^= t[s[i] & 15] ^ t[16 + (s[i] >> 4)];
        (*env)->ReleasePrimitiveArrayCritical(env, out, o, 0);
    }
    (*env)->ReleasePrimitiveArrayCritical(env, src, s, JNI_ABORT);
}
