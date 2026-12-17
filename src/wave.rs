//! The waveform store of the window: every change of every signal on disk, and an index
//! in memory, so that the window reads only what it shows, however long the run.
//!
//! Each signal has blocks of its own, about `BLOCK` bytes of changes each, written to one
//! file as they fill. The index holds, for each block, the times of its first and last
//! change and where it is in the file. A view of a signal reads the blocks of the times it
//! shows; a block whose changes are all closer to each other than a point of the screen
//! is not read at all, it is drawn as "many changes". So a view costs what the screen can
//! show, not what the run wrote.
//!
//! The simulation does none of that itself: it appends each change as it is to a chunk
//! of memory, and a thread of the store's own sorts the chunks into the blocks. What a
//! view reads is what that thread has got to; `sync` waits for it.
//!
//! `save` writes a file to open later with `open`: the blocks as they are, then the index,
//! then where the index starts and `MAGIC`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};

use crate::rt::Kind;

const BLOCK: usize = 4096;
/// The last bytes of a saved file.
const MAGIC: &[u8; 8] = b"VDBGWAV2";
/// How much the simulation hands over at a time.
const CHUNK: usize = 1 << 16;
/// In a chunk, in place of a signal: the time of the changes that follow.
const TIME: u32 = u32::MAX;

/// A signal: its name from the root, `/top/dut/signal`, and the bytes of its value, which
/// are those of the kernel, `len` bytes from `off` in a net: one for each element of
/// `Logic`, the position for `Enum`, 8 for `Int`.
pub struct Sig {
    pub name: String,
    pub net: u32,
    pub off: usize,
    pub len: usize,
    pub kind: Kind,
    /// The index of the first element of a vector, and whether its range goes `downto`.
    pub left: i64,
    pub down: bool,
    /// A vector whose type counts as a signed number (`signed`, `sfixed`).
    pub signed: bool,
}

#[derive(Clone, Copy)]
struct Block {
    /// The times of the first and of the last change.
    first: u64,
    last: u64,
    /// The longest time between two of its changes.
    gap: u64,
    at: u64,
    len: u32,
}

/// The changes of one signal: the blocks in the file, and the block that is filling.
#[derive(Default)]
struct Track {
    blocks: Vec<Block>,
    tail: Vec<u8>,
    first: u64,
    last: u64,
    gap: u64,
}

struct Written {
    file: File,
    end: u64,
    tracks: Vec<Track>,
    now: u64,
    /// Why the file could not be written; nothing is recorded after that.
    failed: Option<String>,
}

/// What the simulation has recorded since the last chunk it handed over: for each change
/// the signal and its bytes, after the time when that differs from the change before.
struct Pending {
    chunk: Vec<u8>,
    time: Option<u64>,
    chunks: mpsc::SyncSender<Handed>,
}

enum Handed {
    Chunk(Vec<u8>),
    /// Answers when all that was handed over before is in the blocks.
    Sync(mpsc::Sender<()>),
}

impl Pending {
    fn hand_over(&mut self) {
        let chunk = std::mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK));
        self.time = None;
        if !chunk.is_empty() {
            // The thread is gone with the store only.
            let _ = self.chunks.send(Handed::Chunk(chunk));
        }
    }
}

pub struct Store {
    pub sigs: Vec<Sig>,
    /// The literals of the enumerations that `Kind::Enum` names.
    pub enums: Vec<Vec<String>>,
    /// The signals of each net: where their bytes start and end, and which they are.
    nets: Vec<Vec<(u32, u32, u32)>>,
    pending: Mutex<Pending>,
    written: Mutex<Written>,
    reader: Mutex<File>,
}

/// What a view shows from a time on, until the next one: the value, or none where changes
/// follow each other closer than a point and were not read.
#[derive(Debug, PartialEq)]
pub struct Seg {
    pub time: u64,
    pub value: Option<Vec<u8>>,
    /// More than one change falls on this point.
    pub many: bool,
}

/// The kernel's side: holds what is pending while the changes of a net are recorded.
pub struct Changes<'a> {
    nets: &'a [Vec<(u32, u32, u32)>],
    pending: MutexGuard<'a, Pending>,
}

fn varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

impl Changes<'_> {
    /// The bytes `lo..hi` of a net were written: records its signals that differ there
    /// from `prev`, or all of them without it. This runs at each event of the simulation:
    /// it looks at those bytes and no others.
    pub fn net(
        &mut self,
        net: usize,
        (lo, hi): (usize, usize),
        time: u64,
        cur: &[u8],
        prev: Option<&[u8]>,
    ) {
        let Some(sigs) = self.nets.get(net) else {
            return;
        };
        for &(start, end, sig) in sigs {
            let (from, to) = (lo.max(start as usize), hi.min(end as usize));
            if from < to && prev.is_none_or(|prev| cur[from..to] != prev[from..to]) {
                self.change(sig as usize, time, &cur[start as usize..end as usize]);
            }
        }
    }

    pub fn change(&mut self, sig: usize, time: u64, value: &[u8]) {
        let pending = &mut *self.pending;
        if pending.time != Some(time) {
            pending.time = Some(time);
            pending.chunk.extend_from_slice(&TIME.to_le_bytes());
            pending.chunk.extend_from_slice(&time.to_le_bytes());
        }
        pending.chunk.extend_from_slice(&(sig as u32).to_le_bytes());
        pending.chunk.extend_from_slice(value);
        if pending.chunk.len() >= CHUNK {
            pending.hand_over();
        }
    }
}

impl Written {
    /// The changes of a chunk, each to the block of its signal.
    fn index(&mut self, sigs: &[Sig], chunk: &[u8]) {
        let (mut at, mut time) = (0, 0);
        while at < chunk.len() {
            let sig = u32::from_le_bytes(chunk[at..at + 4].try_into().unwrap());
            at += 4;
            if sig == TIME {
                time = u64::from_le_bytes(chunk[at..at + 8].try_into().unwrap());
                at += 8;
                continue;
            }
            let sig = sig as usize;
            self.change(sig, &sigs[sig].kind, time, &chunk[at..at + sigs[sig].len]);
            at += sigs[sig].len;
        }
        // During a run, the time reached is at least that of what can be read.
        self.now = self.now.max(time);
    }

    /// A change is the time since the last one of the signal, twice, plus one when the
    /// value follows as it is; else the value is all '0' and '1' and follows as bits.
    fn change(&mut self, sig: usize, kind: &Kind, time: u64, value: &[u8]) {
        let w = self;
        if w.failed.is_some() {
            return;
        }
        let track = &mut w.tracks[sig];
        if track.tail.is_empty() {
            (track.first, track.last, track.gap) = (time, time, 0);
        }
        track.gap = track.gap.max(time - track.last);
        let bits = *kind == Kind::Logic && value.iter().all(|b| matches!(b, 2 | 3));
        varint(&mut track.tail, (time - track.last) << 1 | !bits as u64);
        if bits {
            let byte = |bits: &[u8]| bits.iter().fold(0, |byte, b| byte << 1 | (b & 1));
            track.tail.extend(value.chunks(8).map(byte));
        } else {
            track.tail.extend_from_slice(value);
        }
        track.last = time;
        w.now = w.now.max(time);
        if track.tail.len() >= BLOCK {
            let block = Block {
                first: track.first,
                last: track.last,
                gap: track.gap,
                at: w.end,
                len: track.tail.len() as u32,
            };
            match w.file.write_all(&track.tail) {
                Ok(()) => {
                    w.end += track.tail.len() as u64;
                    track.blocks.push(block);
                    track.tail.clear();
                }
                Err(e) => w.failed = Some(e.to_string()),
            }
        }
    }
}

/// Calls `each` with the changes of a block. The bytes may be those of a file that was
/// damaged since it was saved: what does not read as a change ends the block.
fn decode(sig: &Sig, first: u64, bytes: &[u8], mut each: impl FnMut(u64, &[u8])) {
    let (mut time, mut at, mut value) = (first, 0, vec![0; sig.len]);
    while at < bytes.len() {
        let (mut head, mut shift) = (0u64, 0);
        loop {
            let Some(&byte) = bytes.get(at).filter(|_| shift < 64) else {
                return;
            };
            at += 1;
            head |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
            if byte < 0x80 {
                break;
            }
        }
        time = time.saturating_add(head >> 1);
        let packed = sig.len.div_ceil(8);
        if head & 1 == 1 {
            let Some(raw) = bytes.get(at..at + sig.len) else {
                return;
            };
            value.copy_from_slice(raw);
            at += sig.len;
        } else if bytes.len() - at < packed {
            return;
        } else {
            for (bits, byte) in value.chunks_mut(8).zip(&bytes[at..]) {
                let n = bits.len();
                for (i, bit) in bits.iter_mut().enumerate() {
                    *bit = 2 + (byte >> (n - 1 - i) & 1);
                }
            }
            at += packed;
        }
        each(time, &value);
    }
}

fn put(out: &mut Vec<u8>, number: u64) {
    out.extend_from_slice(&number.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// The index of a saved file as it is read: nothing in it is trusted, a file that is cut
/// short or is something else gives an error.
struct Index<'a>(&'a [u8]);

impl Index<'_> {
    fn bad() -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a waveform file of vdbg",
        )
    }

    fn number(&mut self) -> std::io::Result<u64> {
        let (number, rest) = self.0.split_first_chunk::<8>().ok_or_else(Self::bad)?;
        self.0 = rest;
        Ok(u64::from_le_bytes(*number))
    }

    /// A count of things that take `each` bytes at least: no more than the file has.
    fn count(&mut self, each: usize) -> std::io::Result<usize> {
        let count = self.number()?;
        match count <= (self.0.len() / each) as u64 {
            true => Ok(count as usize),
            false => Err(Self::bad()),
        }
    }

    fn bytes(&mut self) -> std::io::Result<Vec<u8>> {
        let len = self.count(1)?;
        let (bytes, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(bytes.to_vec())
    }

    fn text(&mut self) -> std::io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| Self::bad())
    }
}

impl Store {
    /// Writes all that was recorded to a file that `open` reads.
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        self.sync();
        let w = self.written.lock().unwrap();
        let mut out = std::io::BufWriter::new(File::create(path)?);
        let mut reader = self.reader.lock().unwrap();
        reader.seek(SeekFrom::Start(0))?;
        std::io::copy(&mut (&mut *reader).take(w.end), &mut out)?;
        let mut index = vec![];
        put(&mut index, w.now);
        put(&mut index, self.enums.len() as u64);
        for literals in &self.enums {
            put(&mut index, literals.len() as u64);
            literals
                .iter()
                .for_each(|l| put_bytes(&mut index, l.as_bytes()));
        }
        put(&mut index, self.sigs.len() as u64);
        for (sig, track) in self.sigs.iter().zip(&w.tracks) {
            put_bytes(&mut index, sig.name.as_bytes());
            put(&mut index, sig.len as u64);
            put(&mut index, sig.left as u64);
            // Two flags in one number: files from before `signed` read as unsigned.
            put(&mut index, sig.down as u64 | (sig.signed as u64) << 1);
            put(
                &mut index,
                match sig.kind {
                    Kind::Logic => 0,
                    Kind::Int => 1,
                    Kind::Real => 2,
                    Kind::Enum(of) => 3 + of as u64,
                },
            );
            [track.first, track.last, track.gap]
                .into_iter()
                .for_each(|n| put(&mut index, n));
            put_bytes(&mut index, &track.tail);
            put(&mut index, track.blocks.len() as u64);
            for b in &track.blocks {
                [b.first, b.last, b.gap, b.at, b.len as u64]
                    .into_iter()
                    .for_each(|n| put(&mut index, n));
            }
        }
        out.write_all(&index)?;
        out.write_all(&w.end.to_le_bytes())?;
        out.write_all(MAGIC)?;
        out.flush()
    }

    /// The waveforms of a file that `save` wrote, to look at: nothing more is recorded.
    pub fn open(path: &std::path::Path) -> std::io::Result<Arc<Store>> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut foot = [0; 16];
        file.seek(SeekFrom::Start(
            size.checked_sub(16).ok_or_else(Index::bad)?,
        ))?;
        file.read_exact(&mut foot)?;
        let end = u64::from_le_bytes(foot[..8].try_into().unwrap());
        if &foot[8..] != MAGIC || end > size - 16 {
            return Err(Index::bad());
        }
        let mut index = vec![0; (size - 16 - end) as usize];
        file.seek(SeekFrom::Start(end))?;
        file.read_exact(&mut index)?;
        let mut index = Index(&index);
        let now = index.number()?;
        let mut enums = vec![];
        for _ in 0..index.count(8)? {
            let literals = (0..index.count(8)?).map(|_| index.text());
            enums.push(literals.collect::<Result<Vec<_>, _>>()?);
        }
        let (mut sigs, mut tracks) = (vec![], vec![]);
        for _ in 0..index.count(64)? {
            let name = index.text()?;
            let len = index.number()? as usize;
            let (left, flags) = (index.number()? as i64, index.number()?);
            let (down, signed) = (flags & 1 != 0, flags & 2 != 0);
            let kind = match index.number()? {
                0 => Kind::Logic,
                1 => Kind::Int,
                2 => Kind::Real,
                of if ((of - 3) as usize) < enums.len() => Kind::Enum((of - 3) as u32),
                _ => return Err(Index::bad()),
            };
            // A value is read into `len` bytes: more than a block has is not a value.
            let sized = match kind {
                Kind::Int | Kind::Real => len == 8,
                _ => len > 0 && len <= 1 << 24,
            };
            if !sized {
                return Err(Index::bad());
            }
            let (first, last, gap) = (index.number()?, index.number()?, index.number()?);
            let tail = index.bytes()?;
            let mut blocks = vec![];
            for _ in 0..index.count(40)? {
                let block = Block {
                    first: index.number()?,
                    last: index.number()?,
                    gap: index.number()?,
                    at: index.number()?,
                    len: index.number()? as u32,
                };
                if block
                    .at
                    .checked_add(block.len as u64)
                    .is_none_or(|to| to > end)
                {
                    return Err(Index::bad());
                }
                blocks.push(block);
            }
            sigs.push(Sig {
                name,
                net: 0,
                off: 0,
                len,
                kind,
                left,
                down,
                signed,
            });
            tracks.push(Track {
                blocks,
                tail,
                first,
                last,
                gap,
            });
        }
        // Nothing listens: what `sync` sends goes nowhere, and it does not wait.
        let (chunks, _) = mpsc::sync_channel(1);
        Ok(Arc::new(Store {
            sigs,
            enums,
            nets: vec![],
            pending: Mutex::new(Pending {
                chunk: vec![],
                time: None,
                chunks,
            }),
            written: Mutex::new(Written {
                file: file.try_clone()?,
                end,
                tracks,
                now,
                failed: None,
            }),
            reader: Mutex::new(file),
        }))
    }

    /// A new store in a file, which is the store's alone: nothing else finds it.
    pub fn create(
        path: &std::path::Path,
        sigs: Vec<Sig>,
        enums: Vec<Vec<String>>,
    ) -> std::io::Result<Arc<Store>> {
        let file = File::create(path)?;
        let reader = File::open(path)?;
        // Where an open file can lose its name, it goes away with the process, however that ends.
        let _ = std::fs::remove_file(path);
        let mut nets = vec![];
        for (i, sig) in sigs.iter().enumerate() {
            nets.resize(nets.len().max(sig.net as usize + 1), vec![]);
            nets[sig.net as usize].push((sig.off as u32, (sig.off + sig.len) as u32, i as u32));
        }
        let written = Written {
            file,
            end: 0,
            tracks: sigs.iter().map(|_| Track::default()).collect(),
            now: 0,
            failed: None,
        };
        // A few chunks ahead at most: a simulation that records faster than the blocks
        // are made waits, it does not fill the memory.
        let (chunks, handed) = mpsc::sync_channel(16);
        let pending = Pending {
            chunk: Vec::with_capacity(CHUNK),
            time: None,
            chunks,
        };
        let store = Arc::new(Store {
            sigs,
            enums,
            nets,
            pending: Mutex::new(pending),
            written: Mutex::new(written),
            reader: Mutex::new(reader),
        });
        // The thread ends when the store goes, and its side of the channel with it.
        let weak = Arc::downgrade(&store);
        std::thread::Builder::new().spawn(move || {
            for handed in handed {
                match (handed, weak.upgrade()) {
                    (Handed::Chunk(chunk), Some(store)) => {
                        store.written.lock().unwrap().index(&store.sigs, &chunk)
                    }
                    (Handed::Sync(done), _) => _ = done.send(()),
                    (_, None) => break,
                }
            }
        })?;
        Ok(store)
    }

    /// Hands what was recorded to the indexer without waiting: during a run, so that the
    /// window shows signals that change too seldom to fill a chunk.
    pub fn flush(&self) {
        self.pending.lock().unwrap().hand_over();
    }

    /// Waits until all that was recorded can be read. Not for each frame of a run that
    /// is going on, which this would hold back.
    pub fn sync(&self) {
        let (done, wait) = mpsc::channel();
        let mut pending = self.pending.lock().unwrap();
        pending.hand_over();
        let sent = pending.chunks.send(Handed::Sync(done));
        drop(pending);
        if sent.is_ok() {
            let _ = wait.recv();
        }
    }

    pub fn changes(&self) -> Changes<'_> {
        Changes {
            nets: &self.nets,
            pending: self.pending.lock().unwrap(),
        }
    }

    /// The time the simulation has reached.
    pub fn now(&self) -> u64 {
        self.written.lock().unwrap().now
    }

    pub fn set_now(&self, now: u64) {
        self.written.lock().unwrap().now = now;
    }

    pub fn failed(&self) -> Option<String> {
        self.written.lock().unwrap().failed.clone()
    }

    /// What a signal shows between two times, where `step` is the time of a point of the
    /// screen: the value at `from`, then the changes, one for each point at most.
    pub fn window(&self, sig: usize, from: u64, to: u64, step: u64) -> Vec<Seg> {
        // The kernel waits for this lock: it is held to copy the index, not to read the file.
        let (blocks, tail) = {
            let w = self.written.lock().unwrap();
            let track = &w.tracks[sig];
            let first = (track.blocks.partition_point(|b| b.first <= from)).saturating_sub(1);
            let last = track.blocks.partition_point(|b| b.first <= to);
            let tail = !track.tail.is_empty() && track.first <= to;
            (
                track.blocks[first..last.max(first)].to_vec(),
                tail.then(|| (track.first, track.tail.clone())),
            )
        };
        let mut out: Vec<Seg> = vec![];
        let mut add = |time: u64, value: Option<&[u8]>| {
            if time > to {
                return;
            }
            match out.last_mut() {
                // What is before the view is its first value.
                Some(seg) if time <= from => {
                    *seg = Seg {
                        time,
                        value: value.map(<[u8]>::to_vec),
                        many: value.is_none(),
                    }
                }
                Some(seg) if time < seg.time.max(from).saturating_add(step) => {
                    seg.many = true;
                    match (&mut seg.value, value) {
                        (Some(old), Some(new)) => old.copy_from_slice(new),
                        (old, new) => *old = new.map(<[u8]>::to_vec),
                    }
                }
                _ => out.push(Seg {
                    time,
                    value: value.map(<[u8]>::to_vec),
                    many: value.is_none(),
                }),
            }
        };
        let sig = &self.sigs[sig];
        let mut bytes = vec![];
        for (i, block) in blocks.iter().enumerate() {
            let next = (blocks.get(i + 1).map(|b| b.first)).or(tail.as_ref().map(|t| t.0));
            // Not read: a block where no value lasts for a point, its last one included.
            if block.gap < step && next.is_some_and(|n| n.saturating_sub(block.last) < step) {
                add(block.first, None);
                continue;
            }
            bytes.resize(block.len as usize, 0);
            let mut file = self.reader.lock().unwrap();
            let read = file.seek(SeekFrom::Start(block.at));
            if read.and_then(|_| file.read_exact(&mut bytes)).is_err() {
                add(block.first, None);
                continue;
            }
            decode(sig, block.first, &bytes, |time, value| {
                add(time, Some(value))
            });
        }
        if let Some((first, tail)) = tail {
            decode(sig, first, &tail, |time, value| add(time, Some(value)));
        }
        out
    }

    /// The time of the change of a signal that comes next after `time`, or last before it.
    pub fn edge(&self, sig: usize, time: u64, after: bool) -> Option<u64> {
        // The block that has it, or the one that is filling.
        let (first, block, tail) = {
            let w = self.written.lock().unwrap();
            let track = &w.tracks[sig];
            let filling = !track.tail.is_empty();
            let block = match after {
                true => track
                    .blocks
                    .get(track.blocks.partition_point(|b| b.last <= time)),
                false if filling && track.first < time => None,
                false => {
                    let before = track.blocks.partition_point(|b| b.first < time);
                    Some(track.blocks.get(before.checked_sub(1)?)?)
                }
            };
            match block {
                Some(block) => (block.first, Some(*block), vec![]),
                None if filling => (track.first, None, track.tail.clone()),
                None => return None,
            }
        };
        let bytes = match block {
            Some(block) => {
                let mut bytes = vec![0; block.len as usize];
                let mut file = self.reader.lock().unwrap();
                file.seek(SeekFrom::Start(block.at)).ok()?;
                file.read_exact(&mut bytes).ok()?;
                bytes
            }
            None => tail,
        };
        let mut found = None;
        decode(&self.sigs[sig], first, &bytes, |at, _| match after {
            true if at > time && found.is_none() => found = Some(at),
            false if at < time => found = Some(at),
            _ => {}
        });
        found
    }

    /// Times that cut the changes of a signal into parts of a few blocks each: what must
    /// read all of a long signal reads it part by part.
    pub fn marks(&self, sig: usize) -> Vec<u64> {
        let w = self.written.lock().unwrap();
        let blocks = w.tracks[sig].blocks.iter().step_by(16);
        blocks.map(|b| b.first).collect()
    }

    /// The value of a signal at a time.
    pub fn at(&self, sig: usize, time: u64) -> Option<Vec<u8>> {
        self.window(sig, time, time, 1).pop()?.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> Arc<Store> {
        let path = std::env::temp_dir().join(format!("vdbg-{name}-{}.waves", std::process::id()));
        let sig = |name: &str, off, len, kind| Sig {
            name: name.into(),
            net: 0,
            off,
            len,
            kind,
            left: len as i64 - 1,
            down: true,
            // The bus: kept by a saved file.
            signed: len == 11,
        };
        // One net: a clock, a bus, and a number that the bus overlaps.
        let sigs = vec![
            sig("/tb/clk", 0, 1, Kind::Logic),
            sig("/tb/bus", 1, 11, Kind::Logic),
            sig("/tb/n", 4, 8, Kind::Int),
        ];
        Store::create(&path, sigs, vec![]).unwrap()
    }

    /// The bits of `n` as the kernel has them, most significant first.
    fn bus(n: u64) -> Vec<u8> {
        (0..11).rev().map(|i| 2 + (n >> i & 1) as u8).collect()
    }

    #[test]
    fn values_come_back() {
        let store = store("values");
        let mut w = store.changes();
        w.change(1, 0, &[0; 11]); // all 'U'
        w.change(2, 0, &(-5i64).to_le_bytes());
        w.change(1, 10, &bus(0x5A5));
        w.change(1, 10, &bus(0x2C3)); // a second change at the same time
        w.change(1, 25, &[4; 11]); // all 'Z'
        drop(w);
        store.sync();
        assert_eq!(store.at(1, 0), Some(vec![0; 11]));
        assert_eq!(store.at(1, 9), Some(vec![0; 11]));
        assert_eq!(store.at(1, 10), Some(bus(0x2C3)));
        assert_eq!(store.at(1, 1000), Some(vec![4; 11]));
        assert_eq!(store.at(2, 7), Some((-5i64).to_le_bytes().to_vec()));
        assert_eq!(store.at(0, 7), None, "no change yet");
        assert_eq!(store.now(), 25);
        let seg = |time, value: Vec<u8>, many| Seg {
            time,
            value: Some(value),
            many,
        };
        assert_eq!(
            store.window(1, 5, 30, 1),
            [
                seg(0, vec![0; 11], false),
                seg(10, bus(0x2C3), true),
                seg(25, vec![4; 11], false)
            ]
        );
    }

    /// An event of a net records the signals whose bytes changed.
    #[test]
    fn events_of_a_net() {
        let store = store("net");
        let (prev, mut cur) = ([2u8; 12], [2u8; 12]);
        cur[2] = 3;
        // Bytes 0 to 3 were written, and byte 2 changed: the bus, not the clock.
        store.changes().net(0, (0, 3), 7, &cur, Some(&prev));
        store.sync();
        assert_eq!(store.at(0, 7), None);
        assert_eq!(store.at(1, 7), Some(cur[1..12].to_vec()));
        assert_eq!(store.at(2, 7), None, "its bytes were not written");
        cur[5] = 3;
        store.changes().net(0, (4, 12), 9, &cur, Some(&prev));
        store.changes().net(0, (0, 12), 11, &prev, None);
        store.sync();
        assert_eq!(
            store.at(0, 11),
            Some(vec![2]),
            "with no previous value, all are recorded"
        );
        assert_eq!(store.at(2, 9), Some(cur[4..12].to_vec()));
        assert_eq!(store.at(1, 9), Some(cur[1..12].to_vec()));
    }

    /// A clock of a million edges: the view reads what shows, at any zoom, and agrees
    /// with the clock.
    #[test]
    fn long_runs_are_read_in_part() {
        let store = store("long");
        let mut w = store.changes();
        for i in 0..1_000_000u64 {
            w.change(0, i * 5, &[2 + (i % 2) as u8]);
        }
        drop(w);
        store.sync();
        let blocks = store.written.lock().unwrap().tracks[0].blocks.len();
        assert!(blocks > 100, "{blocks} blocks");
        // Zoomed in: each edge.
        let near = store.window(0, 2_500_002, 2_500_020, 1);
        let times: Vec<u64> = near.iter().map(|s| s.time).collect();
        assert_eq!(
            times,
            [2_500_000, 2_500_005, 2_500_010, 2_500_015, 2_500_020]
        );
        assert_eq!(near[1].value, Some(vec![3]));
        assert!(near.iter().all(|s| !s.many));
        // The whole run on 1000 points: no more than a segment for each, and no block read
        // but the last, whose value shows after the end.
        let far = store.window(0, 0, 5_000_000, 5_000);
        assert!(far.len() <= 1001, "{} segments", far.len());
        assert!(far.iter().all(|s| s.many));
        assert!(far[..far.len() - 1].iter().all(|s| s.value.is_none()));
        assert_eq!(store.at(0, u64::MAX), Some(vec![3]));
        // From an edge to the next and back, in a block and from one to the other.
        let mut time = 0;
        for i in 1..5000u64 {
            time = store.edge(0, time, true).unwrap();
            assert_eq!(time, i * 5);
        }
        assert_eq!(store.edge(0, time, false), Some(time - 5));
        assert_eq!(store.edge(0, 12, false), Some(10));
        assert_eq!(store.edge(0, 0, false), None);
        assert_eq!(store.edge(0, 4_999_995, true), None);
        assert_eq!(store.edge(0, u64::MAX, false), Some(4_999_995));
        assert_eq!(store.edge(2, 100, true), None, "a signal with no change");
        assert_eq!(store.at(0, 4_999_994), Some(vec![2]));
        // Saved and opened again: the same to read.
        let path = std::env::temp_dir().join(format!("vdbg-saved-{}.waves", std::process::id()));
        store.save(&path).unwrap();
        let opened = Store::open(&path).unwrap();
        assert_eq!(opened.sigs[1].name, store.sigs[1].name);
        assert_eq!((opened.sigs[1].left, opened.sigs[1].down), (10, true));
        assert!(opened.sigs[1].signed && !opened.sigs[0].signed);
        assert_eq!(opened.now(), store.now());
        assert_eq!(opened.window(0, 2_500_002, 2_500_020, 1), near);
        assert_eq!(opened.window(0, 0, 5_000_000, 5_000), far);
        assert_eq!(opened.at(0, 4_999_994), Some(vec![2]));
        // A file that is cut short is refused, not read.
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 20]).unwrap();
        assert!(Store::open(&path).is_err());
        std::fs::write(&path, &bytes[bytes.len() - 30..]).unwrap();
        assert!(Store::open(&path).is_err());
        // Damaged anywhere: refused, or read as far as it goes, and no panic either way.
        let mut seed = 1u64;
        let mut random = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for _ in 0..300 {
            let mut damaged = bytes.clone();
            for _ in 0..1 + random() % 4 {
                // Half of the damage in the index, which is the end of the file.
                let at = match random() % 2 {
                    0 => damaged.len() - 1 - random() % 240,
                    _ => random() % damaged.len(),
                };
                damaged[at] = random() as u8;
            }
            std::fs::write(&path, &damaged).unwrap();
            if let Ok(opened) = Store::open(&path) {
                for sig in 0..opened.sigs.len() {
                    opened.window(sig, 0, 5_000_000, 5_000);
                    opened.window(sig, 2_500_002, 2_500_020, 1);
                    opened.edge(sig, 2_500_002, true);
                    opened.edge(sig, 2_500_002, false);
                    opened.at(sig, u64::MAX);
                }
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}
