//! Reed-Solomon FEC over GF(2^8), compatible with Backblaze JavaReedSolomon.
//! Data shards are grouped into blocks of at most `BLOCK` shards, each with its own parity.

use super::{gf, SHARD};
use reed_solomon_erasure::galois_8::ReedSolomon;
use std::{collections::VecDeque, sync::{Arc, Mutex, OnceLock}};

/// The parity rows of the coding matrix: parity shard `i` is the sum of `rows[i][j]` times data
/// shard `j`.
type Rows = Vec<Vec<u8>>;

// Building the systematic coding matrix performs a matrix inversion. Repeating
// that for every encoded frame blocks both video delivery and cursor polling.
// Keep a bounded LRU shared by streams.
fn parity_rows(data: usize, parity: usize) -> Option<Arc<Rows>> {
    type Cache = VecDeque<((usize, usize), Arc<Rows>)>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    let key = (data, parity);
    {
        let mut entries = cache.lock().unwrap();
        if let Some(index) = entries.iter().position(|(k, _)| *k == key) {
            let entry = entries.remove(index).unwrap();
            let result = entry.1.clone();
            entries.push_back(entry);
            return Some(result);
        }
    }
    // The library doesn't show its matrix: encoding the identity gives it.
    let mut identity: Vec<Vec<u8>> = (0..data + parity).map(|r| (0..data).map(|c| (r == c) as u8).collect()).collect();
    ReedSolomon::new(data, parity).ok()?.encode(&mut identity).ok()?;
    let result = Arc::new(identity.split_off(data));
    let mut entries = cache.lock().unwrap();
    // Another stream may have populated it while this matrix was constructed.
    if let Some((_, existing)) = entries.iter().find(|(k, _)| *k == key) { return Some(existing.clone()); }
    if entries.len() >= 128 { entries.pop_front(); }
    entries.push_back((key, result.clone()));
    Some(result)
}

/// Fills in the missing data shards of one block; None when too few shards arrived.
fn repair(block: &mut [Option<Vec<u8>>], kb: usize) -> Option<()> {
    let missing: Vec<usize> = (0..kb).filter(|&j| block[j].is_none()).collect();
    let parity: Vec<usize> = (0..block.len() - kb).filter(|&i| block[kb + i].is_some()).take(missing.len()).collect();
    if parity.len() < missing.len() {
        return None;
    }
    let rows = parity_rows(kb, block.len() - kb)?;
    // Take what arrived off each parity shard; what is left is the missing shards' part.
    let mut left: Vec<Vec<u8>> = parity.iter().map(|&i| block[kb + i].clone().unwrap()).collect();
    for (j, shard) in block[..kb].iter().enumerate() {
        if let Some(shard) = shard {
            for (left, &i) in left.iter_mut().zip(&parity) {
                gf::mul_add(rows[i][j], shard, left);
            }
        }
    }
    let solve = gf::invert(parity.iter().map(|&i| missing.iter().map(|&j| rows[i][j]).collect()).collect())?;
    for (&j, solve) in missing.iter().zip(&solve) {
        let mut shard = vec![0u8; SHARD];
        for (&f, left) in solve.iter().zip(&left) {
            gf::mul_add(f, left, &mut shard);
        }
        block[j] = Some(shard);
    }
    Some(())
}

pub const BLOCK: usize = 64;

/// `(k_b, m_b)` for each block of a frame with `k` data shards at FEC percentage `p`.
pub fn layout(k: usize, p: usize) -> Vec<(usize, usize)> {
    (0..k.max(1))
        .step_by(BLOCK)
        .map(|start| {
            let kb = (k.max(1) - start).min(BLOCK);
            (kb, (kb * p).div_ceil(100).max(1))
        })
        .collect()
}

/// Splits `payload` into `k` zero-padded data shards plus per-block parity, in layout order.
pub fn shards(payload: &[u8], p: usize) -> (usize, Vec<[u8; SHARD]>) {
    let k = payload.len().div_ceil(SHARD).max(1);
    let mut chunks = payload.chunks(SHARD);
    let mut out = Vec::new();
    for (kb, mb) in layout(k, p) {
        let mut block = vec![[0u8; SHARD]; kb + mb];
        for s in block.iter_mut().take(kb) {
            if let Some(c) = chunks.next() {
                s[..c.len()].copy_from_slice(c);
            }
        }
        let rows = parity_rows(kb, mb).expect("kb ≤ 64, mb ≤ 64");
        let (data, parity) = block.split_at_mut(kb);
        for (row, out) in rows.iter().zip(parity) {
            for (&f, shard) in row.iter().zip(data.iter()) {
                gf::mul_add(f, shard, out);
            }
        }
        out.extend(block);
    }
    (k, out)
}

/// Rebuilds the `k` data shards (concatenated, still padded) from shards in layout order.
pub fn rebuild(k: usize, p: usize, mut shards: Vec<Option<Vec<u8>>>) -> Option<Vec<u8>> {
    let blocks = layout(k, p);
    if shards.len() != blocks.iter().map(|(kb, mb)| kb + mb).sum::<usize>()
        || shards.iter().flatten().any(|s| s.len() != SHARD)
    {
        return None;
    }
    let mut out = Vec::with_capacity(k * SHARD);
    let mut at = 0;
    for (kb, mb) in blocks {
        let block = &mut shards[at..at + kb + mb];
        if block.iter().take(kb).any(Option::is_none) {
            repair(block, kb)?;
        }
        for s in block.iter().take(kb) {
            out.extend_from_slice(s.as_ref()?);
        }
        at += kb + mb;
    }
    Some(out)
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    #[test]
    fn cached_encoder_preserves_uncached_wire_bytes() {
        for k in [1, 8, 32, 64, 65, 170] {
            let data=vec![42u8; k*SHARD-7];
            for p in [5, 15, 50] {
                let (_, actual)=shards(&data,p);
                let mut expected=Vec::new(); let mut input=data.chunks(SHARD);
                for (kb,mb) in layout(k,p) {
                    let mut block=vec![[0u8;SHARD];kb+mb];
                    for shard in block.iter_mut().take(kb) { if let Some(bytes)=input.next() { shard[..bytes.len()].copy_from_slice(bytes); } }
                    ReedSolomon::new(kb,mb).unwrap().encode(&mut block).unwrap(); expected.extend(block);
                }
                assert_eq!(actual,expected,"k={k},p={p}");
            }
        }
    }
    #[test]
    fn any_loss_parity_covers_is_repaired() {
        let data: Vec<u8> = (0..64 * SHARD).map(|i| (i * 7 + i / 251) as u8).collect();
        for (k, p) in [(1, 15), (5, 50), (33, 25), (64, 5), (64, 50)] {
            let (_, parts) = shards(&data[..k * SHARD], p);
            let m = parts.len() - k;
            for seed in 0..40usize {
                let mut got: Vec<_> = parts.iter().map(|s| Some(s.to_vec())).collect();
                for n in 0..m { got[(seed * 13 + n * (seed % 5 + 1)) % (k + m)] = None; }
                assert_eq!(rebuild(k, p, got).as_deref(), Some(&data[..k * SHARD]), "k={k} p={p} seed={seed}");
            }
        }
    }

    /// Prints the time for a 100 Mbps frame at 30%: `cargo test --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn frame_time() {
        let data = vec![42u8; 100_000_000 / 8 / 60];
        let (k, parts) = shards(&data, 30);
        let at = std::time::Instant::now();
        for _ in 0..500 { std::hint::black_box(shards(std::hint::black_box(&data), 30)); }
        println!("encode {:?}", at.elapsed() / 500);
        let lossy: Vec<_> = parts.iter().enumerate().map(|(i, s)| (i % 12 != 0).then(|| s.to_vec())).collect();
        let at = std::time::Instant::now();
        for _ in 0..500 { std::hint::black_box(rebuild(k, 30, lossy.clone())); }
        println!("rebuild {:?}", at.elapsed() / 500);
    }

    #[test]
    fn streams_can_encode_and_recover_concurrently() {
        let handles:Vec<_>=(0..4).map(|n|std::thread::spawn(move|| {
            for k in 1..=64 {
                let data=vec![n as u8;k*SHARD-1]; let (count,parts)=shards(&data,15);
                let mut received:Vec<_>=parts.into_iter().map(|p|Some(p.to_vec())).collect(); received[0]=None;
                let rebuilt=rebuild(count,15,received).unwrap(); assert_eq!(&rebuilt[..data.len()],&data);
            }
        })).collect();
        for handle in handles {handle.join().unwrap();}
    }
}
