//! Immutable audio blocks on disk.
//!
//! Each block is one file holding up to [`BLOCK_FRAMES`] frames of planar 32-bit float audio.
//! Blocks are written once (to a temporary name, then renamed, so a crash never leaves a
//! half-written block under a real name) and never changed afterwards. Recently used blocks
//! are kept in a small in-memory cache.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::{Error, Result};

pub type BlockId = u64;

/// Frames per block: 2^17 = 131072, about 2.7 s at 48 kHz (1 MB per stereo block).
pub const BLOCK_FRAMES: usize = 1 << 17;

/// The first bytes of every block file. Changing them makes unfinished work saved by earlier
/// versions unreadable.
const MAGIC: &[u8; 4] = b"CNDB";
const EXT: &str = "blk";
/// Blocks kept in memory (64 stereo blocks = 64 MB).
const CACHE_BLOCKS: usize = 64;

/// One block of planar audio: `ch[channel][frame]`.
#[derive(Debug, PartialEq)]
pub struct Block {
    pub ch: Vec<Vec<f32>>,
}

impl Block {
    pub fn frames(&self) -> usize {
        self.ch.first().map_or(0, Vec::len)
    }
}

pub struct BlockStore {
    dir: PathBuf,
    next: AtomicU64,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    map: HashMap<BlockId, Arc<Block>>,
    order: VecDeque<BlockId>,
}

impl BlockStore {
    /// Opens (or creates) a block store in `dir`. New block ids continue after the highest
    /// existing one, so an existing store can be reopened after a crash.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let mut max = 0;
        for e in fs::read_dir(&dir)? {
            let p = e?.path();
            if let Some(id) = id_from_path(&p) {
                max = max.max(id);
            } else if p.extension().is_some_and(|x| x == "tmp") {
                let _ = fs::remove_file(&p); // left over from a crash during a write
            }
        }
        Ok(Self {
            dir,
            next: AtomicU64::new(max + 1),
            cache: Mutex::default(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: BlockId) -> PathBuf {
        self.dir.join(format!("{id:012x}.{EXT}"))
    }

    /// Writes a new block and returns its id. All channels must have the same length.
    pub fn write(&self, ch: Vec<Vec<f32>>) -> Result<BlockId> {
        let frames = ch.first().map_or(0, Vec::len);
        if ch.iter().any(|c| c.len() != frames) {
            return Err(Error::Mismatch("channels of different length".into()));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let path = self.path(id);
        let tmp = path.with_extension("tmp");
        {
            let mut w = BufWriter::new(fs::File::create(&tmp)?);
            w.write_all(MAGIC)?;
            w.write_all(&(ch.len() as u32).to_le_bytes())?;
            w.write_all(&(frames as u32).to_le_bytes())?;
            for c in &ch {
                let mut bytes = Vec::with_capacity(c.len() * 4);
                for v in c {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
                w.write_all(&bytes)?;
            }
            w.into_inner().map_err(|e| e.into_error())?.sync_data()?;
        }
        fs::rename(&tmp, &path)?;
        self.remember(id, Arc::new(Block { ch }));
        Ok(id)
    }

    /// Reads a block (from the cache when possible).
    pub fn get(&self, id: BlockId) -> Result<Arc<Block>> {
        if let Some(b) = self.cache.lock().unwrap().map.get(&id) {
            return Ok(b.clone());
        }
        let path = self.path(id);
        let bad = |msg: &str| Error::BadBlock {
            path: path.clone(),
            msg: msg.into(),
        };
        let mut data = Vec::new();
        fs::File::open(&path)?.read_to_end(&mut data)?;
        if data.len() < 12 || &data[..4] != MAGIC {
            return Err(bad("not a Cut'n'Duck block"));
        }
        let channels = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        let frames = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
        if data.len() != 12 + channels * frames * 4 {
            return Err(bad("wrong size"));
        }
        let ch = (0..channels)
            .map(|c| {
                let start = 12 + c * frames * 4;
                data[start..start + frames * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect()
            })
            .collect();
        let block = Arc::new(Block { ch });
        self.remember(id, block.clone());
        Ok(block)
    }

    fn remember(&self, id: BlockId, b: Arc<Block>) {
        let mut c = self.cache.lock().unwrap();
        if c.map.insert(id, b).is_none() {
            c.order.push_back(id);
        }
        while c.order.len() > CACHE_BLOCKS {
            if let Some(old) = c.order.pop_front() {
                c.map.remove(&old);
            }
        }
    }

    /// Ids of all blocks on disk.
    pub fn ids(&self) -> Result<Vec<BlockId>> {
        let mut v = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            if let Some(id) = id_from_path(&e?.path()) {
                v.push(id);
            }
        }
        v.sort_unstable();
        Ok(v)
    }

    /// Deletes every block not in `live` (blocks no clip or undo step refers to any more).
    /// Returns how many were removed.
    pub fn collect_garbage(&self, live: &HashSet<BlockId>) -> Result<usize> {
        let mut n = 0;
        for id in self.ids()? {
            if !live.contains(&id) {
                fs::remove_file(self.path(id))?;
                self.cache.lock().unwrap().map.remove(&id);
                n += 1;
            }
        }
        Ok(n)
    }

    /// Total size of the block files in bytes.
    pub fn disk_usage(&self) -> Result<u64> {
        let mut total = 0;
        for e in fs::read_dir(&self.dir)? {
            let e = e?;
            if id_from_path(&e.path()).is_some() {
                total += e.metadata()?.len();
            }
        }
        Ok(total)
    }
}

fn id_from_path(p: &Path) -> Option<BlockId> {
    if p.extension()? != EXT {
        return None;
    }
    BlockId::from_str_radix(p.file_stem()?.to_str()?, 16).ok()
}
