//! A Matroska stream with its index (Cues) made up front, for renderers
//! that seek in a Matroska file only by its Cues (Samsung TVs): a cluster
//! every two seconds, cluster k at `base + k * slot`, each padded with an
//! EBML Void to its slot. ffmpeg's output ("live" Matroska, small
//! clusters, no index) is re-clustered at the key frames forced every two
//! seconds; a read from a byte is transcoded from its cluster's time.
//!
//! Subtitles and audio tracks are all in the stream, chosen on the
//! renderer (and subtitles switched off on its remote).

use std::io::{self, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;

/// Seconds a cluster.
pub const CLUSTER_SECONDS: u64 = 2;

const EBML: u32 = 0x1A45DFA3;
const SEGMENT: u32 = 0x18538067;
const SEEK_HEAD: u32 = 0x114D9B74;
const INFO: u32 = 0x1549A966;
const TRACKS: u32 = 0x1654AE6B;
const CUES: u32 = 0x1C53BB6B;
const CLUSTER: u32 = 0x1F43B675;
const TIMECODE: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
#[cfg(test)]
const VOID: u32 = 0xEC;

fn id_bytes(id: u32) -> Vec<u8> {
    let b = id.to_be_bytes();
    let skip = b.iter().position(|&x| x != 0).unwrap_or(3);
    b[skip..].to_vec()
}

/// A size as a vint of `n` bytes (the shortest when None).
pub fn size_vint(v: u64, n: Option<usize>) -> Vec<u8> {
    let n = n.unwrap_or_else(|| (1..=8).find(|&n| v < (1u64 << (7 * n)) - 1).unwrap_or(8));
    let x = v | (1u64 << (7 * n));
    x.to_be_bytes()[8 - n..].to_vec()
}

pub fn element(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = id_bytes(id);
    v.extend(size_vint(payload.len() as u64, None));
    v.extend_from_slice(payload);
    v
}

fn uint(id: u32, v: u64, n: usize) -> Vec<u8> {
    element(id, &v.to_be_bytes()[8 - n..])
}

/// An EBML Void of exactly `total` bytes (at least 2).
pub fn void(total: u64) -> Vec<u8> {
    assert!(total >= 2);
    for n in 1..=8usize {
        if let Some(data) = total.checked_sub(1 + n as u64) {
            if data < (1u64 << (7 * n)) - 1 {
                let mut v = vec![0xEC];
                v.extend(size_vint(data, Some(n)));
                v.resize(total as usize, 0);
                return v;
            }
        }
    }
    unreachable!()
}

fn vint_len(b: u8) -> usize {
    (b.leading_zeros() + 1) as usize
}

/// An element's id and size at `d[i..]`: (id, size (None: unknown), header
/// length), or None when `d` doesn't have all of the header yet.
fn header(d: &[u8], i: usize) -> Option<(u32, Option<u64>, usize)> {
    let il = vint_len(*d.get(i)?);
    if il > 4 || d.len() < i + il {
        return None;
    }
    let id = d[i..i + il].iter().fold(0u32, |a, &b| (a << 8) | b as u32);
    let sl = vint_len(*d.get(i + il)?);
    if sl > 8 || d.len() < i + il + sl {
        return None;
    }
    let mut v = (d[i + il] as u64) & (0xFF >> sl);
    for k in 1..sl {
        v = (v << 8) | d[i + il + k] as u64;
    }
    let unknown = v == (1u64 << (7 * sl)) - 1;
    Some((id, (!unknown).then_some(v), il + sl))
}

/// The layout of a stream: its head (EBML header to the first cluster) and
/// slots.
#[derive(Debug, Clone)]
pub struct Layout {
    pub head: Arc<Vec<u8>>,
    /// The first cluster's offset in the stream.
    pub base: u64,
    /// The bytes of a cluster's slot.
    pub slot: u64,
    pub clusters: u64,
    pub size: u64,
}

impl Layout {
    /// The layout for a stream of `duration` seconds at `rate` bytes a second,
    /// from ffmpeg's EBML header and Tracks.
    pub fn new(ebml: &[u8], tracks: &[u8], duration: f64, rate: u64) -> Layout {
        let clusters = ((duration / CLUSTER_SECONDS as f64).ceil() as u64).max(1);
        let slot = rate * CLUSTER_SECONDS;
        let info = {
            let mut p = uint(0x2AD7B1, 1_000_000, 4); // TimecodeScale 1 ms (TVs take only that)
            p.extend(element(0x4489, &(duration * 1000.0).to_be_bytes())); // Duration
            p.extend(element(0x4D80, b"Cast Relay")); // MuxingApp
            p.extend(element(0x5741, b"Cast Relay")); // WritingApp
            element(INFO, &p)
        };
        // positions fixed-size, so that the Cues' size is known before them
        let cues = |base: u64| {
            let mut p = Vec::new();
            for k in 0..clusters {
                let mut tp = uint(0xF7, 1, 1); // CueTrack: the video
                tp.extend(uint(0xF1, base + k * slot, 8)); // CueClusterPosition
                let mut cp = uint(0xB3, k * CLUSTER_SECONDS * 1000, 8); // CueTime
                cp.extend(element(0xB7, &tp));
                p.extend(element(0xBB, &cp));
            }
            element(CUES, &p)
        };
        let seek_head = |info_pos: u64, tracks_pos: u64, cues_pos: u64| {
            let mut p = Vec::new();
            for (id, pos) in [(INFO, info_pos), (TRACKS, tracks_pos), (CUES, cues_pos)] {
                let mut s = element(0x53AB, &id_bytes(id));
                s.extend(uint(0x53AC, pos, 8));
                p.extend(element(0x4DBB, &s));
            }
            element(SEEK_HEAD, &p)
        };
        let sh_len = seek_head(0, 0, 0).len() as u64;
        let cues_len = cues(0).len() as u64;
        let info_pos = sh_len;
        let tracks_pos = info_pos + info.len() as u64;
        let cues_pos = tracks_pos + tracks.len() as u64;
        // in the segment, past a Void of at least 2 bytes
        let base_in_segment = cues_pos + cues_len + 16;
        let mut seg = seek_head(info_pos, tracks_pos, cues_pos);
        seg.extend(&info);
        seg.extend_from_slice(tracks);
        seg.extend(cues(base_in_segment));
        let pad = base_in_segment - seg.len() as u64;
        seg.extend(void(pad));
        let segment_size = base_in_segment + clusters * slot;
        let mut head = ebml.to_vec();
        head.extend(id_bytes(SEGMENT));
        head.extend(size_vint(segment_size, Some(8)));
        let segment_data = head.len() as u64;
        head.extend(seg);
        let base = segment_data + base_in_segment;
        Layout { head: Arc::new(head), base, slot, clusters, size: segment_data + segment_size }
    }

    /// The cluster a byte offset is in (the head counts as cluster 0's).
    pub fn cluster_at(&self, offset: u64) -> u64 {
        if offset < self.base {
            0
        } else {
            ((offset - self.base) / self.slot).min(self.clusters - 1)
        }
    }
}

/// ffmpeg's EBML header and Tracks, from the start of its output.
pub fn head_of(out: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (id, size, hl) = header(out, 0)?;
    if id != EBML {
        return None;
    }
    let ebml_end = hl + size? as usize;
    let ebml = out.get(..ebml_end)?.to_vec();
    let (id, _, shl) = header(out, ebml_end)?;
    if id != SEGMENT {
        return None;
    }
    let mut i = ebml_end + shl;
    loop {
        let (id, size, hl) = header(out, i)?;
        let end = i + hl + size? as usize;
        if id == TRACKS {
            return Some((ebml, out.get(i..end)?.to_vec()));
        }
        if id == CLUSTER {
            return None;
        }
        i = end;
    }
}

/// Runs ffmpeg for its header: (EBML header, Tracks).
pub fn probe(ffmpeg: &str, args: &[String]) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut child = Command::new(crate::tools::ffmpeg(ffmpeg)).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
    let mut out = child.stdout.take().expect("piped");
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let r = loop {
        if let Some(h) = head_of(&buf) {
            break Ok(h);
        }
        let n = out.read(&mut chunk)?;
        if n == 0 || buf.len() > 16 << 20 {
            break Err(io::Error::other("no Matroska header from ffmpeg"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let _ = child.kill();
    let _ = child.wait();
    r
}

/// A block of ffmpeg's output: its time, whether it is a key frame of the
/// video, its element, and where its relative time is in it.
struct BlockEl {
    time: i64,
    key: bool,
    bytes: Vec<u8>,
    rel_at: usize,
}

/// Re-clusters ffmpeg's live Matroska from cluster `first` on: clusters of
/// two seconds starting at the video's key frames, each padded to its slot.
pub struct ClusterStream {
    child: Child,
    out: ChildStdout,
    layout: Layout,
    buf: Vec<u8>,
    pos: usize,
    in_segment: bool,
    /// The cluster being parsed: its end in `buf`, its time.
    cluster_end: Option<(usize, i64)>,
    /// The cluster being made: its index, time, blocks.
    current: Option<(u64, i64, Vec<u8>)>,
    ready: Vec<u8>,
    ready_at: usize,
    next: u64,
    done: bool,
    pub overflows: u64,
}

impl ClusterStream {
    pub fn start(ffmpeg: &str, args: &[String], layout: Layout, first: u64) -> io::Result<ClusterStream> {
        let mut child = Command::new(crate::tools::ffmpeg(ffmpeg)).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
        let out = child.stdout.take().expect("piped");
        Ok(ClusterStream {
            child,
            out,
            layout,
            buf: Vec::new(),
            pos: 0,
            in_segment: false,
            cluster_end: None,
            current: None,
            ready: Vec::new(),
            ready_at: 0,
            next: first,
            done: false,
            overflows: 0,
        })
    }

    /// Emits the cluster being made, padded to its slot with a Void.
    fn emit(&mut self) {
        let Some((k, time, blocks)) = self.current.take() else { return };
        let build = |tc_len: usize| {
            let mut payload = uint(TIMECODE, time.max(0) as u64, tc_len);
            payload.extend(&blocks);
            let mut c = id_bytes(CLUSTER);
            c.extend(size_vint(payload.len() as u64, Some(8)));
            c.extend(payload);
            c
        };
        let room = self.layout.slot;
        let mut c = build(8);
        if room.checked_sub(c.len() as u64) == Some(1) {
            // a Void can't be 1 byte: the timecode a byte shorter, a Void of 2
            c = build(7);
        }
        let len = c.len() as u64;
        self.ready.extend(&c);
        if len > room {
            self.overflows += 1;
            crate::info!("matroska: cluster {k} is {len} bytes, over its slot of {room}");
        } else if len < room {
            self.ready.extend(void(room - len));
        }
        self.next = k + 1;
    }

    /// Parses ffmpeg's output for blocks; false at its end.
    fn fill(&mut self) -> io::Result<bool> {
        let mut chunk = [0u8; 1 << 16];
        let n = self.out.read(&mut chunk)?;
        if n == 0 {
            return Ok(false);
        }
        self.buf.extend_from_slice(&chunk[..n]);
        loop {
            if !self.in_segment {
                let Some((id, size, hl)) = header(&self.buf, self.pos) else { break };
                if id == EBML {
                    let Some(size) = size else { break };
                    if self.buf.len() < self.pos + hl + size as usize {
                        break;
                    }
                    self.pos += hl + size as usize;
                } else if id == SEGMENT {
                    self.pos += hl;
                    self.in_segment = true;
                } else {
                    return Err(io::Error::other("not Matroska from ffmpeg"));
                }
                continue;
            }
            if let Some((end, ctime)) = self.cluster_end {
                if self.pos >= end {
                    self.cluster_end = None;
                    continue;
                }
                let Some((id, size, hl)) = header(&self.buf, self.pos) else { break };
                let Some(size) = size else { return Err(io::Error::other("a block of unknown size")) };
                let el_end = self.pos + hl + size as usize;
                if self.buf.len() < el_end {
                    break;
                }
                if id == TIMECODE {
                    let t = self.buf[self.pos + hl..el_end].iter().fold(0i64, |a, &b| (a << 8) | b as i64);
                    self.cluster_end = Some((end, t));
                } else if id == SIMPLE_BLOCK || id == BLOCK_GROUP {
                    let bstart = if id == SIMPLE_BLOCK {
                        Some(self.pos + hl)
                    } else {
                        let mut z = self.pos + hl;
                        let mut found = None;
                        while z < el_end {
                            let (zid, zsize, zhl) = header(&self.buf, z).ok_or_else(|| io::Error::other("a bad block group"))?;
                            if zid == BLOCK {
                                found = Some(z + zhl);
                                break;
                            }
                            z += zhl + zsize.unwrap_or(0) as usize;
                        }
                        found
                    };
                    if let Some(b) = bstart {
                        let tl = vint_len(self.buf[b]);
                        let track = (self.buf[b] & (0xFF >> tl)) as u64;
                        let rel = i16::from_be_bytes([self.buf[b + tl], self.buf[b + tl + 1]]) as i64;
                        let flags = self.buf[b + tl + 2];
                        let key = track == 1 && id == SIMPLE_BLOCK && flags & 0x80 != 0;
                        let blk = BlockEl {
                            time: ctime + rel,
                            key,
                            bytes: self.buf[self.pos..el_end].to_vec(),
                            rel_at: b + tl - self.pos,
                        };
                        self.add(blk);
                    }
                }
                self.pos = el_end;
                continue;
            }
            let Some((id, size, hl)) = header(&self.buf, self.pos) else { break };
            if id == CLUSTER {
                let Some(size) = size else { return Err(io::Error::other("a cluster of unknown size")) };
                self.cluster_end = Some((self.pos + hl + size as usize, 0));
                self.pos += hl;
            } else {
                let Some(size) = size else { return Err(io::Error::other("an element of unknown size")) };
                if self.buf.len() < self.pos + hl + size as usize {
                    break;
                }
                self.pos += hl + size as usize;
            }
        }
        // drop what is parsed
        if self.pos > 1 << 20 {
            self.buf.drain(..self.pos);
            if let Some((end, t)) = self.cluster_end {
                self.cluster_end = Some((end - self.pos, t));
            }
            self.pos = 0;
        }
        Ok(true)
    }

    /// A block into the clusters: a key frame of the video at or past the
    /// next cluster's time starts it.
    fn add(&mut self, b: BlockEl) {
        let boundary = |k: u64| (k * CLUSTER_SECONDS * 1000) as i64;
        let starts = match &self.current {
            None => true,
            Some((k, _, _)) => b.key && b.time >= boundary(k + 1) - 500,
        };
        if starts {
            let k = match &self.current {
                None => self.next,
                Some((k, _, _)) => k + 1,
            };
            self.emit();
            if k >= self.layout.clusters {
                return;
            }
            // the cluster's time its Cue's: blocks before it (subtitles
            // ffmpeg gives from before a seek, a key frame a little early)
            // at negative times in it
            self.current = Some((k, boundary(k), Vec::new()));
        }
        if let Some((_, ctime, blocks)) = self.current.as_mut() {
            let Ok(rel) = i16::try_from(b.time - *ctime) else {
                return; // too far from the cluster's time to be in it
            };
            let mut bytes = b.bytes;
            bytes[b.rel_at..b.rel_at + 2].copy_from_slice(&rel.to_be_bytes());
            blocks.extend(bytes);
        }
    }
}

impl Read for ClusterStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.ready_at >= self.ready.len() {
            self.ready.clear();
            self.ready_at = 0;
            if self.done {
                return Ok(0);
            }
            if !self.fill()? {
                // ffmpeg's end: the last cluster, then the slots left as Voids
                self.emit();
                while self.next < self.layout.clusters {
                    self.ready.extend(void(self.layout.slot));
                    self.next += 1;
                }
                self.done = true;
            }
        }
        let n = out.len().min(self.ready.len() - self.ready_at);
        out[..n].copy_from_slice(&self.ready[self.ready_at..self.ready_at + n]);
        self.ready_at += n;
        Ok(n)
    }
}

impl Drop for ClusterStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vints_and_voids() {
        assert_eq!(size_vint(5, None), [0x85]);
        assert_eq!(size_vint(200, None), [0x40, 200]);
        assert_eq!(size_vint(5, Some(8)), [1, 0, 0, 0, 0, 0, 0, 5]);
        for n in [2u64, 3, 128, 129, 130, 20000] {
            let v = void(n);
            assert_eq!(v.len() as u64, n);
            let (id, size, hl) = header(&v, 0).unwrap();
            assert_eq!(id, VOID);
            assert_eq!(hl as u64 + size.unwrap(), n);
        }
    }

    #[test]
    fn layout_slots() {
        let ebml = element(EBML, &element(0x4282, b"matroska"));
        let tracks = element(TRACKS, &[0u8; 100]);
        let l = Layout::new(&ebml, &tracks, 9.0, 1000);
        assert_eq!(l.clusters, 5);
        assert_eq!(l.slot, 2000);
        assert_eq!(l.size, l.base + 5 * 2000);
        assert_eq!(l.head.len() as u64, l.base);
        assert_eq!(l.cluster_at(0), 0);
        assert_eq!(l.cluster_at(l.base + 4100), 2);
        // the head parses: EBML, Segment, SeekHead, Info, Tracks, Cues, Void
        let (_, _, hl) = header(&l.head, ebml.len()).unwrap();
        let mut i = ebml.len() + hl;
        let mut ids = Vec::new();
        while i < l.head.len() {
            let (id, size, hl) = header(&l.head, i).unwrap();
            ids.push(id);
            i += hl + size.unwrap() as usize;
        }
        assert_eq!(ids, [SEEK_HEAD, INFO, TRACKS, CUES, VOID]);
        assert_eq!(i, l.head.len());
    }
}
