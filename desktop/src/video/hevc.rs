//! What a GPU needs to know about an HEVC picture before it decodes it: the parameter sets, the
//! first slice header, and which earlier pictures it refers to. Main profile, as hosts send it;
//! a stream that uses more is refused, and the client asks for H.264 instead.
//!
//! Section numbers are those of ITU-T H.265.

#[derive(Debug, PartialEq)]
pub enum Error {
    /// The data doesn't parse, or refers to parameter sets that never came.
    Invalid,
    /// Valid, but not something this decoder handles.
    Unsupported,
}
use Error::{Invalid, Unsupported};

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}
impl Bits<'_> {
    fn u(&mut self, n: usize) -> Result<u32, Error> {
        let mut v = 0;
        for _ in 0..n {
            let byte = self.data.get(self.at / 8).ok_or(Invalid)?;
            v = v << 1 | (byte >> (7 - self.at % 8) & 1) as u32;
            self.at += 1;
        }
        Ok(v)
    }
    fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.u(1)? == 1)
    }
    fn skip(&mut self, n: usize) -> Result<(), Error> {
        self.at += n;
        if self.at <= self.data.len() * 8 { Ok(()) } else { Err(Invalid) }
    }
    fn ue(&mut self) -> Result<u32, Error> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return Err(Invalid);
            }
        }
        Ok((1u32 << zeros) - 1 + self.u(zeros)?)
    }
    /// An unsigned value no greater than `max`.
    fn upto(&mut self, max: u32) -> Result<u32, Error> {
        self.ue().and_then(|v| if v <= max { Ok(v) } else { Err(Invalid) })
    }
    fn se(&mut self) -> Result<i32, Error> {
        let v = self.ue()? as i64;
        Ok(if v % 2 == 1 { (v + 1) / 2 } else { -v / 2 } as i32)
    }
    fn small(&mut self) -> Result<i8, Error> {
        i8::try_from(self.se()?).map_err(|_| Invalid)
    }
}

/// The NAL units of an access unit, without their start codes.
pub fn units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).map_or(data.len(), |next| next - 3);
        // A four byte start code's first zero, and trailing zeros, belong to no unit.
        while end > start && data[end - 1] == 0 {
            end -= 1;
        }
        if end >= start + 2 {
            out.push(&data[start..end]);
        }
    }
    out
}

/// A unit's payload with the emulation prevention bytes taken out, at most `limit` bytes of it.
fn payload(unit: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(unit.len().min(limit));
    let mut zeros = 0;
    for &b in unit.iter().skip(2) {
        if out.len() >= limit {
            break;
        }
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// A short-term reference picture set (7.4.8): distances to earlier and later pictures, nearest
/// first, and whether the current picture itself uses them.
#[derive(Clone, Default, Debug, PartialEq)]
struct RefSet {
    before: Vec<(i32, bool)>,
    after: Vec<(i32, bool)>,
}
impl RefSet {
    fn len(&self) -> usize {
        self.before.len() + self.after.len()
    }
    /// Reads set `idx` of `sets.len()`-so-far (in an SPS) or the slice's own (`slice`). Also says how
    /// many distances the set it was predicted from has, 0 when it wasn't.
    fn read(b: &mut Bits, idx: usize, sets: &[RefSet], slice: bool) -> Result<(RefSet, usize), Error> {
        if idx > 0 && b.flag()? {
            let back = if slice { b.upto(idx as u32 - 1)? as usize + 1 } else { 1 };
            let from = &sets[idx - back];
            let negative = b.flag()?;
            let size = b.upto(32767)? as i32 + 1;
            let delta = if negative { -size } else { size };
            // For each distance of the other set and then the other picture itself.
            let mut flags = Vec::new();
            for _ in 0..=from.len() {
                let used = b.flag()?;
                flags.push((used, used || b.flag()?));
            }
            let (n0, all) = (from.before.len(), from.len());
            let mut set = RefSet::default();
            // Equations 7-61 and 7-62, nearest first.
            for i in (0..from.after.len()).rev() {
                let d = from.after[i].0 + delta;
                if d < 0 && flags[n0 + i].1 { set.before.push((d, flags[n0 + i].0)); }
            }
            if delta < 0 && flags[all].1 { set.before.push((delta, flags[all].0)); }
            for (i, f) in from.before.iter().enumerate() {
                let d = f.0 + delta;
                if d < 0 && flags[i].1 { set.before.push((d, flags[i].0)); }
            }
            for i in (0..n0).rev() {
                let d = from.before[i].0 + delta;
                if d > 0 && flags[i].1 { set.after.push((d, flags[i].0)); }
            }
            if delta > 0 && flags[all].1 { set.after.push((delta, flags[all].0)); }
            for (i, f) in from.after.iter().enumerate() {
                let d = f.0 + delta;
                if d > 0 && flags[n0 + i].1 { set.after.push((d, flags[n0 + i].0)); }
            }
            if set.len() > 16 { return Err(Invalid); }
            return Ok((set, all));
        }
        let (before, after) = (b.upto(16)?, b.upto(16)?);
        if before + after > 16 { return Err(Invalid); }
        let mut read = |n: u32, sign: i32| -> Result<Vec<(i32, bool)>, Error> {
            let mut at = 0;
            (0..n).map(|_| { at += sign * (b.upto(32767)? as i32 + 1); Ok((at, b.flag()?)) }).collect()
        };
        Ok((RefSet { before: read(before, -1)?, after: read(after, 1)? }, 0))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sps {
    /// Coded size, and the part of it to show (x, y, width, height).
    pub size: (u32, u32),
    pub visible: (u32, u32, u32, u32),
    /// Pictures the stream keeps at most, the one being decoded included.
    pub pictures: u32,
    min_cb: u32,
    diff_cb: u32,
    min_tb: u32,
    diff_tb: u32,
    depth_inter: u32,
    depth_intra: u32,
    poc_bits: u32,
    amp: bool,
    sao: bool,
    /// Bit depths less one (luma, chroma), smallest block, range of sizes, loop filter off.
    pcm: Option<(u32, u32, u32, u32, bool)>,
    sets: Vec<RefSet>,
    long_term: Option<u32>,
    temporal_mvp: bool,
    strong_intra: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Pps {
    sps: u32,
    dependent_slices: bool,
    output_flag: bool,
    extra_bits: u32,
    sign_hiding: bool,
    cabac_init: bool,
    refs: (u32, u32),
    init_qp: i8,
    constrained_intra: bool,
    transform_skip: bool,
    qp_delta: Option<u32>,
    qp_offsets: (i8, i8),
    slice_qp_offsets: bool,
    weighted: bool,
    weighted_bi: bool,
    lossless: bool,
    /// Column widths and row heights less one; empty lists for even spacing.
    tiles: Option<(u32, u32, Option<(Vec<u16>, Vec<u16>)>, bool)>,
    wavefronts: bool,
    filter_across_slices: bool,
    deblock_override: bool,
    deblock_off: bool,
    deblock: (i8, i8),
    lists_modified: bool,
    merge: u32,
    slice_extension: bool,
}

fn read_sps(data: &[u8]) -> Result<(u32, Sps), Error> {
    let mut b = Bits { data, at: 0 };
    b.skip(4)?;
    let layers = b.u(3)? as usize;
    b.skip(1)?;
    // profile_tier_level: 88 bits of profile, 8 of level, then what each sub-layer adds.
    b.skip(96)?;
    let present: Vec<(bool, bool)> = (0..layers).map(|_| Ok((b.flag()?, b.flag()?))).collect::<Result<_, Error>>()?;
    if layers > 0 {
        b.skip(2 * (8 - layers))?;
    }
    for (profile, level) in present {
        b.skip(if profile { 88 } else { 0 } + if level { 8 } else { 0 })?;
    }
    let id = b.upto(15)?;
    if b.upto(3)? != 1 {
        return Err(Unsupported);
    }
    let size = (b.upto(8192)?, b.upto(8192)?);
    let mut visible = (0, 0, size.0, size.1);
    if b.flag()? {
        // Offsets count chroma samples.
        let (l, r, t, d) = (b.upto(4096)? * 2, b.upto(4096)? * 2, b.upto(4096)? * 2, b.upto(4096)? * 2);
        if l + r >= size.0 || t + d >= size.1 {
            return Err(Invalid);
        }
        visible = (l, t, size.0 - l - r, size.1 - t - d);
    }
    if b.ue()? != 0 || b.ue()? != 0 {
        return Err(Unsupported);
    }
    let poc_bits = b.upto(12)? + 4;
    let each = b.flag()?;
    let mut pictures = 1;
    for _ in if each { 0 } else { layers }..=layers {
        pictures = b.upto(15)? + 1;
        b.ue()?;
        b.ue()?;
    }
    let (min_cb, diff_cb, min_tb, diff_tb) = (b.upto(3)?, b.upto(3)?, b.upto(3)?, b.upto(3)?);
    let (depth_inter, depth_intra) = (b.upto(4)?, b.upto(4)?);
    if size.0 == 0 || size.1 == 0 || size.0 % (8 << min_cb) != 0 || size.1 % (8 << min_cb) != 0 || min_cb + diff_cb > 3 {
        return Err(Invalid);
    }
    if b.flag()? {
        return Err(Unsupported); // scaling lists
    }
    let (amp, sao) = (b.flag()?, b.flag()?);
    let pcm = if b.flag()? { Some((b.u(4)?, b.u(4)?, b.upto(2)?, b.upto(2)?, b.flag()?)) } else { None };
    let count = b.upto(64)? as usize;
    let mut sets = Vec::with_capacity(count);
    for i in 0..count {
        let set = RefSet::read(&mut b, i, &sets, false)?.0;
        sets.push(set);
    }
    let long_term = if b.flag()? {
        let n = b.upto(32)?;
        b.skip(n as usize * (poc_bits as usize + 1))?;
        Some(n)
    } else {
        None
    };
    let (temporal_mvp, strong_intra) = (b.flag()?, b.flag()?);
    Ok((id, Sps { size, visible, pictures, min_cb, diff_cb, min_tb, diff_tb, depth_inter, depth_intra, poc_bits, amp, sao, pcm, sets, long_term, temporal_mvp, strong_intra }))
}

fn read_pps(data: &[u8]) -> Result<(u32, Pps), Error> {
    let mut b = Bits { data, at: 0 };
    let id = b.upto(63)?;
    let sps = b.upto(15)?;
    let (dependent_slices, output_flag, extra_bits) = (b.flag()?, b.flag()?, b.u(3)?);
    let (sign_hiding, cabac_init) = (b.flag()?, b.flag()?);
    let refs = (b.upto(14)?, b.upto(14)?);
    let init_qp = b.small()?;
    let (constrained_intra, transform_skip) = (b.flag()?, b.flag()?);
    let qp_delta = if b.flag()? { Some(b.upto(3)?) } else { None };
    let qp_offsets = (b.small()?, b.small()?);
    let (slice_qp_offsets, weighted, weighted_bi, lossless) = (b.flag()?, b.flag()?, b.flag()?, b.flag()?);
    let (tiled, wavefronts) = (b.flag()?, b.flag()?);
    let tiles = if tiled {
        let (columns, rows) = (b.upto(19)?, b.upto(21)?);
        let spaced = if b.flag()? {
            None
        } else {
            let mut read = |n: u32| (0..n).map(|_| b.upto(1023).map(|v| v as u16)).collect::<Result<Vec<u16>, Error>>();
            Some((read(columns)?, read(rows)?))
        };
        Some((columns, rows, spaced, b.flag()?))
    } else {
        None
    };
    let filter_across_slices = b.flag()?;
    let (mut deblock_override, mut deblock_off, mut deblock) = (false, false, (0, 0));
    if b.flag()? {
        deblock_override = b.flag()?;
        deblock_off = b.flag()?;
        if !deblock_off {
            deblock = (b.small()?, b.small()?);
        }
    }
    if b.flag()? {
        return Err(Unsupported); // scaling lists
    }
    let (lists_modified, merge, slice_extension) = (b.flag()?, b.upto(4)?, b.flag()?);
    Ok((id, Pps { sps, dependent_slices, output_flag, extra_bits, sign_hiding, cabac_init, refs, init_qp, constrained_intra, transform_skip, qp_delta, qp_offsets, slice_qp_offsets, weighted, weighted_bi, lossless, tiles, wavefronts, filter_across_slices, deblock_override, deblock_off, deblock, lists_modified, merge, slice_extension }))
}

/// What the first slice header says about its picture.
struct Slice {
    kind: u8,
    pps: u32,
    poc: i32,
    refs: RefSet,
    /// Bits the slice's own reference set takes, and the size of the set it was predicted from.
    set_bits: usize,
    predicted_from: usize,
}

/// One picture for the GPU.
pub struct Job<'a> {
    /// `DXVA_PicParams_HEVC`.
    pub params: [u8; PARAMS],
    /// Which surface it is decoded into.
    pub surface: u8,
    pub slices: Vec<&'a [u8]>,
}
pub const PARAMS: usize = 232;
const NONE: u8 = 0xff;

/// Follows a stream: its parameter sets and the pictures it can still refer to.
#[derive(Default)]
pub struct Stream {
    sps: [Option<Sps>; 16],
    pps: Vec<(u32, Pps)>,
    /// The parameter set the surfaces were made for.
    active: Option<Sps>,
    /// Count and surface of each picture kept for later ones. After a loss two can share a surface.
    kept: Vec<(i32, u8)>,
    last: Option<u8>,
    /// Count of the last picture others count from (8.3.1).
    previous: i32,
    report: u32,
    /// Pictures referred to that never came.
    pub missing: u32,
}

impl Stream {
    /// Forgets every picture; decoding goes on at the next key frame.
    pub fn flush(&mut self) {
        self.kept.clear();
        self.last = None;
    }

    /// The size and number of surfaces the stream needs now.
    pub fn active(&self) -> Option<&Sps> {
        self.active.as_ref()
    }

    pub fn surfaces(sps: &Sps) -> u32 {
        // The pictures kept, one to decode into, and the last one, which stands in for a lost one.
        sps.pictures + 2
    }

    /// Reads one access unit. `None` until a key frame has come.
    pub fn next<'a>(&mut self, data: &'a [u8]) -> Result<Option<Job<'a>>, Error> {
        let mut slices = Vec::new();
        for unit in units(data) {
            // Only the base layer.
            if unit[0] & 1 != 0 || unit[1] >> 3 != 0 {
                continue;
            }
            match unit[0] >> 1 & 0x3f {
                0..=9 | 16..=21 => slices.push(unit),
                33 => {
                    let (id, sps) = read_sps(&payload(unit, usize::MAX))?;
                    self.sps[id as usize] = Some(sps);
                }
                34 => {
                    let (id, pps) = read_pps(&payload(unit, usize::MAX))?;
                    self.pps.retain(|p| p.0 != id);
                    self.pps.push((id, pps));
                }
                _ => {}
            }
        }
        let Some(first) = slices.first() else { return Ok(None) };
        let key = first[0] >> 1 & 0x3f >= 16;
        if !key && self.last.is_none() {
            return Ok(None);
        }
        let slice = self.slice(first)?;
        let pps = self.pps.iter().find(|p| p.0 == slice.pps).ok_or(Invalid)?.1.clone();
        let sps = self.sps[pps.sps as usize].clone().ok_or(Invalid)?;
        // IDR and BLA pictures, and a CRA picture that starts the stream, refer to nothing before.
        if (key && slice.kind != 21) || self.last.is_none() {
            self.flush();
        }
        if self.active.as_ref() != Some(&sps) {
            if !key {
                return Err(Invalid);
            }
            self.flush();
            self.active = Some(sps.clone());
        }
        let temporal = first[1] & 7;
        if temporal == 1 && !(6..=9).contains(&slice.kind) && !(slice.kind < 16 && slice.kind % 2 == 0) {
            self.previous = slice.poc;
        }

        // 8.3.2: what the picture's reference set doesn't name is not needed any more.
        let mut kept: Vec<(i32, u8)> = Vec::new();
        let (mut before, mut after) = ([NONE; 8], [NONE; 8]);
        let refs = slice.refs.before.iter().map(|r| (r, true)).chain(slice.refs.after.iter().map(|r| (r, false)));
        let (mut nb, mut na) = (0, 0);
        for (&(distance, used), earlier) in refs {
            let poc = slice.poc.wrapping_add(distance);
            let surface = match self.kept.iter().find(|k| k.0 == poc) {
                Some(k) => k.1,
                // Lost on the way: the newest picture stands in, until a refresh or key frame heals it.
                None if used => {
                    self.missing += 1;
                    self.last.ok_or(Invalid)?
                }
                None => continue,
            };
            if kept.len() >= 15 {
                return Err(Invalid);
            }
            if used {
                let (list, n) = if earlier { (&mut before, &mut nb) } else { (&mut after, &mut na) };
                *list.get_mut(*n).ok_or(Invalid)? = kept.len() as u8;
                *n += 1;
            }
            kept.push((poc, surface));
        }
        self.kept = kept;
        let surface = (0..Self::surfaces(&sps) as u8)
            .find(|s| self.last != Some(*s) && !self.kept.iter().any(|k| k.1 == *s))
            .ok_or(Invalid)?;
        self.report = self.report.wrapping_add(1).max(1);
        let params = self.params(&sps, &pps, &slice, surface, key, before, after);
        self.kept.push((slice.poc, surface));
        self.last = Some(surface);
        Ok(Some(Job { params, surface, slices }))
    }

    /// 7.3.6.1, as far as the reference set.
    fn slice(&self, unit: &[u8]) -> Result<Slice, Error> {
        let kind = unit[0] >> 1 & 0x3f;
        let data = payload(unit, 512);
        let mut b = Bits { data: &data, at: 0 };
        if !b.flag()? {
            return Err(Invalid); // the picture's first slice is missing
        }
        if kind >= 16 {
            b.skip(1)?;
        }
        let id = b.upto(63)?;
        let pps = &self.pps.iter().find(|p| p.0 == id).ok_or(Invalid)?.1;
        let sps = self.sps[pps.sps as usize].as_ref().ok_or(Invalid)?;
        b.skip(pps.extra_bits as usize)?;
        b.upto(2)?;
        if pps.output_flag {
            b.skip(1)?;
        }
        let mut slice = Slice { kind, pps: id, poc: 0, refs: RefSet::default(), set_bits: 0, predicted_from: 0 };
        if kind == 19 || kind == 20 {
            return Ok(slice);
        }
        let low = b.u(sps.poc_bits as usize)? as i32;
        let range = 1 << sps.poc_bits;
        let start = (16..=18).contains(&kind) || self.last.is_none();
        let high = if start {
            0
        } else {
            let (old_low, old_high) = (self.previous & (range - 1), self.previous & !(range - 1));
            if low < old_low && old_low - low >= range / 2 {
                old_high.wrapping_add(range)
            } else if low > old_low && low - old_low > range / 2 {
                old_high.wrapping_sub(range)
            } else {
                old_high
            }
        };
        slice.poc = high.wrapping_add(low);
        if b.flag()? {
            let bits = usize::BITS - sps.sets.len().saturating_sub(1).leading_zeros();
            let idx = b.u(bits as usize)? as usize;
            slice.refs = sps.sets.get(idx).ok_or(Invalid)?.clone();
        } else {
            let from = b.at;
            (slice.refs, slice.predicted_from) = RefSet::read(&mut b, sps.sets.len(), &sps.sets, true)?;
            slice.set_bits = b.at - from;
        }
        if let Some(listed) = sps.long_term {
            if (listed > 0 && b.ue()? > 0) || b.ue()? > 0 {
                return Err(Unsupported);
            }
        }
        if start {
            slice.refs = RefSet::default();
        }
        Ok(slice)
    }

    #[allow(clippy::too_many_arguments)]
    fn params(&self, sps: &Sps, pps: &Pps, slice: &Slice, surface: u8, key: bool, before: [u8; 8], after: [u8; 8]) -> [u8; PARAMS] {
        let mut o: Vec<u8> = Vec::with_capacity(PARAMS);
        let min = 3 + sps.min_cb;
        // PicWidthInMinCbsY and PicHeightInMinCbsY.
        for v in [sps.size.0 >> min, sps.size.1 >> min, 1 | (sps.poc_bits - 4) << 9] {
            o.extend((v as u16).to_le_bytes());
        }
        o.push(surface);
        o.extend([sps.pictures - 1, sps.min_cb, sps.diff_cb, sps.min_tb, sps.diff_tb, sps.depth_inter, sps.depth_intra,
            sps.sets.len() as u32, sps.long_term.unwrap_or(0), pps.refs.0, pps.refs.1].map(|v| v as u8));
        o.push(pps.init_qp as u8);
        o.push(slice.predicted_from as u8);
        o.extend((slice.set_bits as u16).to_le_bytes());
        o.extend([0; 2]);
        // dwCodingParamToolFlags, lowest bit first.
        let pcm = sps.pcm.unwrap_or((0, 0, 0, 0, false));
        o.extend(flags(&[(0, 1), (sps.amp as u32, 1), (sps.sao as u32, 1), (sps.pcm.is_some() as u32, 1), (pcm.0, 4), (pcm.1, 4), (pcm.2, 2), (pcm.3, 2),
            (pcm.4 as u32, 1), (sps.long_term.is_some() as u32, 1), (sps.temporal_mvp as u32, 1), (sps.strong_intra as u32, 1),
            (pps.dependent_slices as u32, 1), (pps.output_flag as u32, 1), (pps.extra_bits, 3), (pps.sign_hiding as u32, 1), (pps.cabac_init as u32, 1)]));
        // dwCodingSettingPicturePropertyFlags.
        let tiles = pps.tiles.as_ref();
        let one = |b: bool| (b as u32, 1);
        o.extend(flags(&[one(pps.constrained_intra), one(pps.transform_skip), one(pps.qp_delta.is_some()), one(pps.slice_qp_offsets), one(pps.weighted),
            one(pps.weighted_bi), one(pps.lossless), one(tiles.is_some()), one(pps.wavefronts), one(tiles.is_some_and(|t| t.2.is_none())),
            one(tiles.is_some_and(|t| t.3)), one(pps.filter_across_slices), one(pps.deblock_override), one(pps.deblock_off), one(pps.lists_modified),
            one(pps.slice_extension), one(key), one(matches!(slice.kind, 19 | 20)), one(key)]));
        o.extend([pps.qp_offsets.0 as u8, pps.qp_offsets.1 as u8]);
        o.extend([tiles.map_or(0, |t| t.0 as u8), tiles.map_or(0, |t| t.1 as u8)]);
        let spaced = tiles.and_then(|t| t.2.as_ref());
        for i in 0..19 {
            o.extend(spaced.and_then(|s| s.0.get(i)).copied().unwrap_or(0).to_le_bytes());
        }
        for i in 0..21 {
            o.extend(spaced.and_then(|s| s.1.get(i)).copied().unwrap_or(0).to_le_bytes());
        }
        o.extend([pps.qp_delta.unwrap_or(0) as u8, pps.deblock.0 as u8, pps.deblock.1 as u8, pps.merge as u8]);
        o.extend(slice.poc.to_le_bytes());
        for i in 0..15 {
            o.push(self.kept.get(i).map_or(NONE, |k| k.1));
        }
        o.push(0);
        for i in 0..15 {
            o.extend(self.kept.get(i).map_or(0, |k| k.0).to_le_bytes());
        }
        o.extend(before);
        o.extend(after);
        o.extend([NONE; 8]);
        o.extend([0; 4]);
        o.extend(self.report.to_le_bytes());
        o.try_into().expect("DXVA_PicParams_HEVC is 232 bytes")
    }
}

fn flags(fields: &[(u32, u32)]) -> [u8; 4] {
    let (mut v, mut at) = (0, 0);
    for (value, bits) in fields {
        v |= value << at;
        at += bits;
    }
    v.to_le_bytes()
}

/// The slices as the GPU reads them: each after a start code, padded to 128 bytes at the end, with
/// a `DXVA_Slice_HEVC_Short` for each.
pub fn bitstream(slices: &[&[u8]]) -> (Vec<u8>, Vec<u8>) {
    let (mut data, mut control) = (Vec::with_capacity(slices.iter().map(|s| s.len() + 3).sum::<usize>() + 128), Vec::new());
    for (n, slice) in slices.iter().enumerate() {
        let at = data.len();
        data.extend([0, 0, 1]);
        data.extend(*slice);
        if n + 1 == slices.len() {
            data.resize(data.len().next_multiple_of(128), 0);
        }
        control.extend((at as u32).to_le_bytes());
        control.extend(((data.len() - at) as u32).to_le_bytes());
        control.extend([0; 2]);
    }
    (data, control)
}

/// Splits a stream into access units, each starting at its parameter sets or first slice.
#[cfg(test)]
pub fn frames(data: &[u8]) -> Vec<Vec<u8>> {
    let (mut out, mut slices): (Vec<Vec<u8>>, bool) = (vec![Vec::new()], false);
    for unit in units(data) {
        let kind = unit[0] >> 1 & 0x3f;
        let first = kind > 31 || unit[2] & 0x80 != 0;
        if slices && first {
            out.push(Vec::new());
            slices = false;
        }
        slices |= kind < 32;
        let frame = out.last_mut().unwrap();
        frame.extend([0, 0, 0, 1]);
        frame.extend(unit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A box moving 8 pixels a frame, 426 by 240, three references and two slices a picture.
    const MOVING: &[u8] = include_bytes!("moving.h265");
    /// The same with pictures out of order and a key frame every 12.
    const REORDER: &[u8] = include_bytes!("reorder.h265");

    fn int(p: &[u8], at: usize) -> i32 {
        i32::from_le_bytes(p[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn a_whole_stream_refers_only_to_pictures_that_came() {
        for (data, slices) in [(MOVING, 2), (REORDER, 1)] {
            let mut stream = Stream::default();
            let mut counts = Vec::new();
            for frame in frames(data) {
                let job = stream.next(&frame).unwrap().unwrap();
                assert_eq!(job.slices.len(), slices);
                let refs: Vec<u8> = (0..15).map(|i| job.params[124 + i]).filter(|r| *r != NONE).collect();
                assert!(!refs.contains(&job.surface), "a picture is never decoded over one it needs");
                counts.push(int(&job.params, 120));
            }
            assert_eq!(counts.len(), 24);
            assert_eq!(stream.missing, 0);
            if slices == 2 {
                assert_eq!(counts, (0..24).collect::<Vec<_>>());
            } else {
                assert!(counts.windows(2).any(|w| w[1] < w[0]), "out of order");
            }
            assert_eq!(stream.active().unwrap().visible, (0, 0, 426, 240));
            assert_eq!(stream.active().unwrap().size, (432, 240));
        }
    }

    #[test]
    fn the_newest_picture_stands_in_for_a_lost_one() {
        let all = frames(MOVING);
        let mut stream = Stream::default();
        assert!(stream.next(&all[3]).unwrap().is_none(), "nothing before a key frame");
        for (n, frame) in all.iter().enumerate() {
            if n == 6 {
                continue;
            }
            let last = stream.last;
            let job = stream.next(frame).unwrap().unwrap();
            if n == 7 {
                // Count 6 is asked for, and frame 5's surface is what there is.
                let entry = (0..15).find(|i| int(&job.params, 140 + 4 * i) == 6).unwrap();
                assert_eq!(Some(job.params[124 + entry]), last);
            }
        }
        assert!((1..=3).contains(&stream.missing), "{}", stream.missing);
        stream.flush();
        assert!(stream.next(&all[9]).unwrap().is_none());
        assert!(stream.next(&all[0]).unwrap().is_some());
    }

    #[test]
    fn broken_data_is_an_error_and_never_a_panic() {
        let all = frames(MOVING);
        let mut seed = 7u32;
        for round in 0..400 {
            let mut stream = Stream::default();
            for frame in &all[..4] {
                let mut frame = frame.clone();
                for _ in 0..1 + round % 5 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let at = seed as usize / 7 % frame.len().min(160);
                    frame[at] ^= 1 << (seed >> 29);
                }
                if round % 3 == 0 {
                    frame.truncate(seed as usize / 3 % frame.len());
                }
                let _ = stream.next(&frame);
            }
        }
    }

    #[test]
    fn slices_are_laid_out_for_the_gpu() {
        let (data, control) = bitstream(&[&[1, 2, 3], &[4; 200]]);
        assert_eq!(data.len() % 128, 0);
        assert_eq!(data[..6], [0, 0, 1, 1, 2, 3]);
        assert_eq!(data[6..10], [0, 0, 1, 4]);
        assert_eq!((int(&control, 0), int(&control, 4)), (0, 6));
        assert_eq!((int(&control, 10), int(&control, 14)), (6, data.len() as i32 - 6));
        assert_eq!(control.len(), 20);
    }
}
