//! Arithmetic over GF(2^8) for the error correction (fec.rs), with the processor's vector
//! instructions picked when the program runs: AVX2 or SSSE3 on x86-64, NEON on ARM.

use reed_solomon_erasure::galois_8;
use std::sync::OnceLock;

/// For each factor its products with 0..=15, then with 0x00, 0x10 .. 0xF0.
fn nibbles(factor: u8) -> &'static [u8; 32] {
    static TABLES: OnceLock<Vec<[u8; 32]>> = OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        (0..=255u8)
            .map(|f| std::array::from_fn(|i| galois_8::mul(f, if i < 16 { i as u8 } else { (i as u8 - 16) << 4 })))
            .collect()
    });
    &tables[factor as usize]
}

/// `out[i] ^= factor * src[i]` over the shorter of the two.
pub fn mul_add(factor: u8, src: &[u8], out: &mut [u8]) {
    let n = src.len().min(out.len());
    let (src, out) = (&src[..n], &mut out[..n]);
    if factor == 0 {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2; the slices are equally long.
            return unsafe { avx2(nibbles(factor), factor, src, out) };
        }
        if std::is_x86_feature_detected!("ssse3") {
            // SAFETY: the processor has SSSE3; the slices are equally long.
            return unsafe { ssse3(nibbles(factor), factor, src, out) };
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: every aarch64 processor has NEON; the slices are equally long.
        unsafe { neon(nibbles(factor), factor, src, out) }
    }
    #[cfg(not(target_arch = "aarch64"))]
    galois_8::mul_slice_xor(factor, src, out);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx2(t: &[u8; 32], factor: u8, src: &[u8], out: &mut [u8]) {
    use std::arch::x86_64::*;
    let whole = src.len() / 32 * 32;
    let low = _mm256_broadcastsi128_si256(_mm_loadu_si128(t.as_ptr().cast()));
    let high = _mm256_broadcastsi128_si256(_mm_loadu_si128(t.as_ptr().add(16).cast()));
    let mask = _mm256_set1_epi8(15);
    for i in (0..whole).step_by(32) {
        let s = _mm256_loadu_si256(src.as_ptr().add(i).cast());
        let o = out.as_mut_ptr().add(i).cast();
        let l = _mm256_shuffle_epi8(low, _mm256_and_si256(s, mask));
        let h = _mm256_shuffle_epi8(high, _mm256_and_si256(_mm256_srli_epi64::<4>(s), mask));
        _mm256_storeu_si256(o, _mm256_xor_si256(_mm256_loadu_si256(o), _mm256_xor_si256(l, h)));
    }
    galois_8::mul_slice_xor(factor, &src[whole..], &mut out[whole..]);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn ssse3(t: &[u8; 32], factor: u8, src: &[u8], out: &mut [u8]) {
    use std::arch::x86_64::*;
    let whole = src.len() / 16 * 16;
    let low = _mm_loadu_si128(t.as_ptr().cast());
    let high = _mm_loadu_si128(t.as_ptr().add(16).cast());
    let mask = _mm_set1_epi8(15);
    for i in (0..whole).step_by(16) {
        let s = _mm_loadu_si128(src.as_ptr().add(i).cast());
        let o = out.as_mut_ptr().add(i).cast();
        let l = _mm_shuffle_epi8(low, _mm_and_si128(s, mask));
        let h = _mm_shuffle_epi8(high, _mm_and_si128(_mm_srli_epi64::<4>(s), mask));
        _mm_storeu_si128(o, _mm_xor_si128(_mm_loadu_si128(o), _mm_xor_si128(l, h)));
    }
    galois_8::mul_slice_xor(factor, &src[whole..], &mut out[whole..]);
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn neon(t: &[u8; 32], factor: u8, src: &[u8], out: &mut [u8]) {
    use std::arch::aarch64::*;
    let whole = src.len() / 16 * 16;
    let (low, high) = (vld1q_u8(t.as_ptr()), vld1q_u8(t.as_ptr().add(16)));
    let mask = vdupq_n_u8(15);
    for i in (0..whole).step_by(16) {
        let s = vld1q_u8(src.as_ptr().add(i));
        let o = out.as_mut_ptr().add(i);
        let l = vqtbl1q_u8(low, vandq_u8(s, mask));
        let h = vqtbl1q_u8(high, vshrq_n_u8::<4>(s));
        vst1q_u8(o, veorq_u8(vld1q_u8(o), veorq_u8(l, h)));
    }
    galois_8::mul_slice_xor(factor, &src[whole..], &mut out[whole..]);
}

/// The inverse of a square matrix given by rows, or None when it has none.
pub fn invert(mut a: Vec<Vec<u8>>) -> Option<Vec<Vec<u8>>> {
    let n = a.len();
    let mut inv: Vec<Vec<u8>> = (0..n).map(|r| (0..n).map(|c| (r == c) as u8).collect()).collect();
    for c in 0..n {
        let pivot = (c..n).find(|&r| a[r][c] != 0)?;
        a.swap(c, pivot);
        inv.swap(c, pivot);
        let by = galois_8::div(1, a[c][c]);
        for row in [&mut a[c], &mut inv[c]] {
            row.iter_mut().for_each(|v| *v = galois_8::mul(*v, by));
        }
        let (top, itop) = (a[c].clone(), inv[c].clone());
        for r in (0..n).filter(|&r| r != c) {
            let f = a[r][c];
            mul_add(f, &top, &mut a[r]);
            mul_add(f, &itop, &mut inv[r]);
        }
    }
    Some(inv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_gives_the_same_bytes() {
        let src: Vec<u8> = (0..1152 + 13).map(|i| (i * 31 + i / 7) as u8).collect();
        for factor in 0..=255u8 {
            let mut plain = vec![0x5Au8; src.len()];
            galois_8::mul_slice_xor(factor, &src, &mut plain);
            let mut out = vec![0x5Au8; src.len()];
            mul_add(factor, &src, &mut out);
            assert_eq!(out, plain, "factor {factor}");
            #[cfg(target_arch = "x86_64")]
            if std::is_x86_feature_detected!("ssse3") {
                let mut out = vec![0x5Au8; src.len()];
                // SAFETY: checked above; equal lengths.
                unsafe { ssse3(nibbles(factor), factor, &src, &mut out) };
                assert_eq!(out, plain, "SSSE3, factor {factor}");
            }
        }
    }

    #[test]
    fn inverse_times_matrix_is_identity() {
        let a: Vec<Vec<u8>> = vec![vec![0, 3, 7], vec![5, 0, 9], vec![1, 200, 4]];
        let inv = invert(a.clone()).unwrap();
        for r in 0..3 {
            for c in 0..3 {
                let v = (0..3).fold(0, |s, i| s ^ galois_8::mul(inv[r][i], a[i][c]));
                assert_eq!(v, (r == c) as u8);
            }
        }
        assert!(invert(vec![vec![1, 2], vec![1, 2]]).is_none());
    }
}
