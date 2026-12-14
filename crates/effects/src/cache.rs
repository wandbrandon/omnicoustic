//! A cache for expensive, pure preparation results (synthesised impulses
//! and samples, resampled signals), so preparations that share them skip
//! the work. The process keeps the most recent [`MEMORY_BYTES`] of them in
//! memory (a player prepared again after a knob turns finds them there).
//!
//! On disk, two ways: [`keep_on_disk`] (the app and the plugin) keeps the
//! small, slow entries ([`KEPT_ON_DISK`]) in a folder per build of the
//! running code; with `OMNICOUSTIC_CACHE` naming a folder (the research
//! scripts) every entry is kept there.
//!
//! An entry is keyed by a 128-bit hash of a tag and the exact inputs, and on
//! disk also of the running code's identity, so any rebuild starts afresh.
//! Values are exact f32 bits: a cached result is bit-for-bit the computed one.
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// FNV-1a over 128 bits (two 64-bit lanes with different offsets).
#[derive(Debug, Clone, Copy)]
pub struct Hasher([u64; 2]);

impl Hasher {
    pub fn new() -> Self {
        Hasher([0xcbf2_9ce4_8422_2325, 0x6c62_272e_07bb_0142])
    }
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        for &x in b {
            self.0[0] = (self.0[0] ^ x as u64).wrapping_mul(0x100_0000_01b3);
            self.0[1] = (self.0[1] ^ x as u64).wrapping_mul(0x100_0000_01b3).rotate_left(5);
        }
        self
    }
    /// Hashes each float by its exact bit pattern (the key must change
    /// whenever any value does, so equal-comparing floats are not enough).
    pub fn floats(&mut self, v: &[f32]) -> &mut Self {
        self.bytes(&(v.len() as u64).to_le_bytes());
        for x in v {
            self.bytes(&x.to_bits().to_le_bytes());
        }
        self
    }
    pub fn hex(&self) -> String {
        format!("{:016x}{:016x}", self.0[0], self.0[1])
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

/// The tags [`keep_on_disk`] stores: the soundboard impulses (some 100 kB a
/// preset, and most of a first preparation's time). Percussion samples and
/// resampled signals would take a gigabyte for one preset per instrument.
pub const KEPT_ON_DISK: &[&str] = &["sbimpulse"];
/// What one build's folder may hold before its oldest entries go.
const DISK_BYTES: u64 = 256 * 1024 * 1024;
/// Other builds' folders unused for this long go.
const UNUSED_DAYS: u64 = 30;

/// In each build's folder, rewritten at every start: when it was last used.
const USED: &str = "used";

/// This build's folder, once [`keep_on_disk`] has set it, with no further
/// key (the folder names the build).
static KEPT: OnceLock<(PathBuf, Hasher)> = OnceLock::new();

/// Keeps the [`KEPT_ON_DISK`] entries under `root`, in a folder for the code
/// in the file `code` (the running executable or library), named by its
/// length and modification time. Starts clearing out the folders of builds
/// unused for `UNUSED_DAYS` days and this build's oldest entries beyond
/// `DISK_BYTES`. The first call wins; `OMNICOUSTIC_CACHE` takes precedence.
pub fn keep_on_disk(root: &Path, code: &Path) {
    if std::env::var_os("OMNICOUSTIC_CACHE").is_some() || KEPT.get().is_some() {
        return;
    }
    let Some(id) = code_identity(code) else { return };
    let dir = root.join(id.hex());
    if std::fs::create_dir_all(&dir).is_err() || std::fs::write(dir.join(USED), b"").is_err() {
        return;
    }
    if KEPT.set((dir.clone(), Hasher::new())).is_ok() {
        let root = root.to_owned();
        let _ = std::thread::Builder::new().name("omnicoustic-cache-trim".into()).spawn(move || trim(&root, &dir));
    }
}

fn code_identity(code: &Path) -> Option<Hasher> {
    let meta = std::fs::metadata(code).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    let mut h = Hasher::new();
    h.bytes(&meta.len().to_le_bytes()).bytes(&modified.as_nanos().to_le_bytes());
    Some(h)
}

/// Removes other builds' folders whose [`USED`] marker (else the folder)
/// is older than [`UNUSED_DAYS`] days, and this build's oldest entries
/// beyond [`DISK_BYTES`].
fn trim(root: &Path, own: &Path) {
    let now = std::time::SystemTime::now();
    let age = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .unwrap_or_default()
    };
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let p = entry.path();
        let used = if p.join(USED).exists() { p.join(USED) } else { p.clone() };
        if p != own && p.is_dir() && age(&used).as_secs() > UNUSED_DAYS * 86_400 {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(own)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name() != USED)
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= DISK_BYTES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

/// Where `tag` is kept on disk, with the code identity to key by.
fn disk(tag: &str) -> Option<&'static (PathBuf, Hasher)> {
    static RESEARCH: OnceLock<Option<(PathBuf, Hasher)>> = OnceLock::new();
    let research = RESEARCH
        .get_or_init(|| {
            let dir = PathBuf::from(std::env::var_os("OMNICOUSTIC_CACHE")?);
            std::fs::create_dir_all(&dir).ok()?;
            Some((dir, code_identity(&std::env::current_exe().ok()?)?))
        })
        .as_ref();
    if research.is_some() {
        return research;
    }
    KEPT.get().filter(|_| KEPT_ON_DISK.contains(&tag))
}

/// Serialises the floats by their exact bit patterns, so a stored signal
/// reads back identical to what was written.
fn encode(v: &[(Vec<f32>, f32)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((v.len() as u64).to_le_bytes());
    for (x, level) in v {
        out.extend(level.to_bits().to_le_bytes());
        out.extend((x.len() as u64).to_le_bytes());
        for s in x {
            out.extend(s.to_bits().to_le_bytes());
        }
    }
    out
}

/// What [`encode`] wrote, or `None` for a file that is cut short, too long
/// or holds a length past its end.
fn decode(b: &[u8]) -> Option<Vec<(Vec<f32>, f32)>> {
    let mut rest = b;
    let word = |s: [u8; 8]| u64::from_le_bytes(s) as usize;
    let count = word(take(&mut rest)?);
    let mut out = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        let level = f32::from_bits(u32::from_le_bytes(take(&mut rest)?));
        let n = word(take(&mut rest)?);
        let (raw, tail) = rest.split_at_checked(n.checked_mul(4)?)?;
        rest = tail;
        out.push((raw.as_chunks::<4>().0.iter().map(|c| f32::from_bits(u32::from_le_bytes(*c))).collect(), level));
    }
    rest.is_empty().then_some(out)
}

/// The next `N` bytes of `rest`, taken off it.
fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    let (head, tail) = rest.split_first_chunk::<N>()?;
    *rest = tail;
    Some(*head)
}

/// The most the in-memory cache holds; the least recently used entries go first.
pub const MEMORY_BYTES: usize = 256 * 1024 * 1024;

type Signals = Vec<(Vec<f32>, f32)>;

/// Entries by tag and key hash, least recently used first, and their size in bytes.
static MEMORY: Mutex<(VecDeque<(String, Signals)>, usize)> = Mutex::new((VecDeque::new(), 0));

fn size(v: &Signals) -> usize {
    v.iter().map(|(x, _)| x.len() * 4 + 8).sum()
}

fn remembered(name: &str) -> Option<Signals> {
    let mut memory = MEMORY.lock().ok()?;
    let at = memory.0.iter().position(|(n, _)| n == name)?;
    let entry = memory.0.remove(at)?;
    let v = entry.1.clone();
    memory.0.push_back(entry);
    Some(v)
}

fn remember(name: String, v: &Signals) {
    let bytes = size(v);
    if bytes > MEMORY_BYTES {
        return;
    }
    let Ok(mut memory) = MEMORY.lock() else { return };
    if memory.0.iter().any(|(n, _)| *n == name) {
        return;
    }
    memory.0.push_back((name, v.clone()));
    memory.1 += bytes;
    while memory.1 > MEMORY_BYTES {
        let Some((_, old)) = memory.0.pop_front() else { break };
        memory.1 -= size(&old);
    }
}

/// `compute()` through the cache: signals with a level each (a level of 0
/// where the caller has none). `key` must identify the inputs exactly.
///
/// # Errors
///
/// Only `compute`'s own error, when the signals are in neither the memory nor
/// the disk cache; a cache that cannot be read or written is skipped.
pub fn signals<E>(tag: &str, key: &Hasher, compute: impl FnOnce() -> Result<Signals, E>) -> Result<Signals, E> {
    let name = format!("{tag}-{}", key.hex());
    if let Some(v) = remembered(&name) {
        return Ok(v);
    }
    let v = match disk(tag) {
        None => compute()?,
        Some((dir, exe)) => {
            let mut h = *exe;
            h.bytes(tag.as_bytes()).bytes(&key.0[0].to_le_bytes()).bytes(&key.0[1].to_le_bytes());
            let path = dir.join(format!("{tag}-{}", h.hex()));
            match std::fs::read(&path).ok().and_then(|b| decode(&b)) {
                Some(v) => v,
                None => {
                    let v = compute()?;
                    // Written to a private name and renamed, so a concurrent
                    // reader never sees a partial entry.
                    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
                    if std::fs::write(&tmp, encode(&v)).is_ok() {
                        let _ = std::fs::rename(&tmp, &path);
                    }
                    v
                }
            }
        }
    };
    remember(name, &v);
    Ok(v)
}

/// One signal through the cache.
pub fn signal(tag: &str, key: &Hasher, compute: impl FnOnce() -> Vec<f32>) -> Vec<f32> {
    let Ok(mut v) = signals(tag, key, || Ok::<_, !>(vec![(compute(), 0.0)]));
    v.pop().map(|(x, _)| x).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_returns_the_computed_signals_once_computed() {
        let mut key = Hasher::new();
        key.bytes(b"memory test");
        let first: Result<_, ()> = signals("test", &key, || Ok(vec![(vec![1.5, -2.0], 0.5)]));
        let again: Result<_, ()> = signals("test", &key, || panic!("computed twice"));
        assert_eq!(first, again);
    }

    #[test]
    fn trimming_drops_unused_builds_and_the_oldest_entries() {
        let root = std::env::temp_dir().join(format!("omnicoustic-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (own, recent, stale) = (root.join("own"), root.join("recent"), root.join("stale"));
        for d in [&own, &recent, &stale] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join(USED), b"").unwrap();
        }
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs((UNUSED_DAYS + 1) * 86_400);
        std::fs::File::options().write(true).open(stale.join(USED)).unwrap().set_modified(old).unwrap();
        // Two entries over the limit together; the older goes.
        let half = DISK_BYTES as usize / 2 + 1;
        std::fs::write(own.join("a"), vec![0u8; half]).unwrap();
        std::fs::File::options().write(true).open(own.join("a")).unwrap().set_modified(old).unwrap();
        std::fs::write(own.join("b"), vec![0u8; half]).unwrap();
        trim(&root, &own);
        assert!(!stale.exists() && recent.exists());
        assert!(!own.join("a").exists() && own.join("b").exists() && own.join(USED).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn encoding_round_trips_exact_bits() {
        let v = vec![(vec![1.0, -0.0, f32::MIN_POSITIVE, 3.5e-41], 0.25), (vec![], 7.0)];
        let back = decode(&encode(&v)).unwrap();
        assert_eq!(back.len(), 2);
        for ((a, la), (b, lb)) in v.iter().zip(&back) {
            assert_eq!(la.to_bits(), lb.to_bits());
            assert_eq!(
                a.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                b.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
            );
        }
    }
}

#[cfg(test)]
mod regressions {
    use super::{decode, encode};
    use proptest::prelude::*;

    fn signals() -> impl Strategy<Value = Vec<(Vec<f32>, f32)>> {
        proptest::collection::vec((proptest::collection::vec(any::<f32>(), 0..20), any::<f32>()), 0..5)
    }

    fn bits(v: &[(Vec<f32>, f32)]) -> Vec<(Vec<u32>, u32)> {
        v.iter().map(|(x, level)| (x.iter().map(|s| s.to_bits()).collect(), level.to_bits())).collect()
    }

    proptest! {
        /// 0f75fe0: the cache decode never panics, and reads nothing past its buffer, for any byte string.
        #[test]
        fn decode_takes_any_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            if let Some(read) = decode(&bytes) {
                // What was read is all of the bytes: a count word, then a level and a length word per signal, and the floats.
                let size = 8 + read.iter().map(|(x, _)| 4 + 8 + 4 * x.len()).sum::<usize>();
                prop_assert_eq!(size, bytes.len());
            }
        }

        /// 0f75fe0: what encode wrote decodes to the same bits.
        #[test]
        fn decode_reads_what_encode_wrote(v in signals()) {
            let back = decode(&encode(&v)).expect("an encoded cache entry");
            prop_assert_eq!(bits(&back), bits(&v));
        }

        /// 0f75fe0: a file cut short, or with bytes after its end, is refused.
        #[test]
        fn decode_refuses_a_cut_or_a_longer_file(v in signals(), cut in 0usize..400, extra in proptest::collection::vec(any::<u8>(), 1..8)) {
            let bytes = encode(&v);
            let cut = cut % bytes.len();
            prop_assert!(decode(&bytes[..cut]).is_none());
            let mut longer = bytes;
            longer.extend(extra);
            prop_assert!(decode(&longer).is_none());
        }

        /// 0f75fe0: a length word that reaches past the end of the file is refused, whatever its size.
        #[test]
        fn decode_refuses_a_length_past_its_end(n in any::<u64>(), floats in 0usize..6) {
            prop_assume!(n as u128 * 4 > floats as u128 * 4);
            let mut bytes = Vec::new();
            bytes.extend(1u64.to_le_bytes());
            bytes.extend(0f32.to_bits().to_le_bytes());
            bytes.extend(n.to_le_bytes());
            bytes.extend(vec![0u8; floats * 4]);
            prop_assert!(decode(&bytes).is_none());
        }
    }

    /// 0f75fe0, the original failing input: a count and a length of u64::MAX, where the length times four wraps.
    #[test]
    fn decode_refuses_lengths_that_overflow() {
        let mut bytes = u64::MAX.to_le_bytes().to_vec();
        assert!(decode(&bytes).is_none());
        bytes = 1u64.to_le_bytes().to_vec();
        bytes.extend([0u8; 4]);
        bytes.extend(u64::MAX.to_le_bytes());
        assert!(decode(&bytes).is_none());
        bytes = 1u64.to_le_bytes().to_vec();
        bytes.extend([0u8; 4]);
        bytes.extend((1u64 << 62).to_le_bytes());
        assert!(decode(&bytes).is_none());
    }
}
