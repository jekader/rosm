//! The on-disk cache for imagery tiles.
//!
//! Tiles live under `<config>/rosm/tile-cache/<z>/<x>/<y>-<url-hash>.tile`, so
//! the statistics walk the tree once and clearing the tiles in the current
//! view only touches one zoom level's column directories. The cache is shared
//! by every imagery layer through an `Arc`; a mutex serialises the short file
//! operations so a clear may run while a fetch is in flight on another thread.
//!
//! Only `.tile` files under the cache root are ever removed. A stray config
//! file or plugin next to (or even inside) the tree is left alone.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::layers::{HttpTileFetcher, TileFetcher};

/// The cache directory name under the ROSM config directory.
pub const CACHE_DIR_NAME: &str = "tile-cache";
/// The extension of a cached tile file.
const TILE_EXTENSION: &str = "tile";

/// What one statistics walk found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileCacheStats {
    /// Cached tile files.
    pub files: usize,
    /// Their total size in bytes.
    pub bytes: u64,
}

impl TileCacheStats {
    /// A short one-line summary for the dialog.
    pub fn summary(&self) -> String {
        format!("{} tile(s), {}", self.files, byte_text(self.bytes))
    }
}

/// Human-readable byte sizes: B, KiB, MiB and GiB with one decimal.
pub fn byte_text(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < KIB * KIB {
        format!("{:.1} KiB", value / KIB)
    } else if value < KIB * KIB * KIB {
        format!("{:.1} MiB", value / (KIB * KIB))
    } else {
        format!("{:.1} GiB", value / (KIB * KIB * KIB))
    }
}

/// One directory of cached tiles, safe to share between threads.
pub struct TileCache {
    root: PathBuf,
    /// Serialises the short file operations; never held across a network
    /// fetch, so a clear cannot block on a slow tile server.
    io: Mutex<()>,
}

impl TileCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            io: Mutex::new(()),
        }
    }

    /// The default location: `ROSM_TILE_CACHE`, else `<config>/rosm/tile-cache`.
    /// `None` when there is no config directory at all.
    pub fn default_dir() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("ROSM_TILE_CACHE") {
            if !dir.is_empty() {
                return Some(PathBuf::from(dir));
            }
        }
        crate::settings::config_dir().map(|dir| dir.join("rosm").join(CACHE_DIR_NAME))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The file of one tile: zoom and column directories, the row and a hash
    /// of the URL in the name. The hash keeps two providers at the same
    /// coordinates apart without a second directory level.
    pub fn tile_path(&self, z: u32, x: u32, y: u32, url: &str) -> PathBuf {
        self.root
            .join(z.to_string())
            .join(x.to_string())
            .join(format!("{y}-{:016x}.{TILE_EXTENSION}", fnv1a(url)))
    }

    /// A cached tile's bytes, or `None` when it is missing or unreadable.
    pub fn get(&self, z: u32, x: u32, y: u32, url: &str) -> Option<Vec<u8>> {
        let _guard = self.lock();
        match fs::read(self.tile_path(z, x, y, url)) {
            Ok(bytes) if !bytes.is_empty() => Some(bytes),
            _ => None,
        }
    }

    /// Stores one tile. A concurrent clear may remove the directory first, so
    /// the parent is created every time; a write error is reported but never
    /// loses the fetched tile in memory.
    pub fn put(&self, z: u32, x: u32, y: u32, url: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let _guard = self.lock();
        let path = self.tile_path(z, x, y, url);
        let Some(parent) = path.parent() else {
            return Err("the tile cache path has no directory".to_owned());
        };
        fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "tile".to_owned());
        let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
        fs::write(&temporary, bytes)
            .map_err(|error| format!("{}: {error}", temporary.display()))?;
        fs::rename(&temporary, &path).map_err(|error| {
            let _ = fs::remove_file(&temporary);
            format!("{}: {error}", path.display())
        })
    }

    /// Counts the cached tiles and their size.
    pub fn stats(&self) -> TileCacheStats {
        let _guard = self.lock();
        self.stats_unlocked()
    }

    /// Removes every cached tile file and returns what was there. Empty
    /// directories are pruned; the root itself stays. A missing root is fine.
    pub fn clear(&self) -> Result<TileCacheStats, String> {
        let _guard = self.lock();
        let before = self.stats_unlocked();
        self.remove_tiles_unlocked()?;
        Ok(before)
    }

    /// Removes the cached tiles of one zoom level and tile rectangle (the
    /// current view). Only the listed column directories are read, so it is
    /// cheap. Returns how many files were removed.
    pub fn clear_view(
        &self,
        z: u32,
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
    ) -> Result<usize, String> {
        let _guard = self.lock();
        let mut removed = 0;
        for x in x0..=x1 {
            let dir = self.root.join(z.to_string()).join(x.to_string());
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("{}: {error}", dir.display())),
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !is_tile_file(&path) {
                    continue;
                }
                let Some(y) = tile_y(&path) else {
                    continue;
                };
                if (y0..=y1).contains(&y) && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        // A panic elsewhere must not turn every later cache access into one.
        self.io
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stats_unlocked(&self) -> TileCacheStats {
        let mut stats = TileCacheStats::default();
        walk(&self.root, &mut |path| {
            if is_tile_file(path) {
                stats.files += 1;
                stats.bytes += fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
            }
        });
        stats
    }

    fn remove_tiles_unlocked(&self) -> Result<(), String> {
        let mut dirs = Vec::new();
        let mut error = None;
        walk(&self.root, &mut |path| {
            if is_tile_file(path)
                && let Err(problem) = fs::remove_file(path)
                && error.is_none()
            {
                error = Some(format!("{}: {problem}", path.display()));
            }
        });
        collect_dirs(&self.root, &mut dirs);
        // Deepest first, so a column empties before its zoom directory.
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in dirs {
            if dir != self.root {
                let _ = fs::remove_dir(&dir);
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// The tile fetcher over a [`TileCache`]: a hit avoids the network, a miss
/// fetches and stores. The cache can be cleared between the lookup and the
/// store (or during a fetch on another thread); the store then simply
/// recreates the file, and a later clear makes the next request fetch again.
pub struct CachedTileFetcher {
    cache: Arc<TileCache>,
    inner: HttpTileFetcher,
}

impl CachedTileFetcher {
    pub fn new(cache: Arc<TileCache>) -> Self {
        Self {
            cache,
            inner: HttpTileFetcher,
        }
    }
}

impl TileFetcher for CachedTileFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        self.inner.fetch(url)
    }

    fn fetch_tile(&self, url: &str, z: u32, x: u32, y: u32) -> Result<Vec<u8>, String> {
        cached_fetch(&self.cache, &self.inner, url, z, x, y)
    }
}

/// Fetch one tile through a cache. Kept free-standing so tests (and a future
/// worker thread) can use it with any fetcher.
pub fn cached_fetch(
    cache: &TileCache,
    inner: &dyn TileFetcher,
    url: &str,
    z: u32,
    x: u32,
    y: u32,
) -> Result<Vec<u8>, String> {
    if let Some(bytes) = cache.get(z, x, y, url) {
        return Ok(bytes);
    }
    let bytes = inner.fetch(url)?;
    // A failed write must not fail the tile: it is still in memory.
    let _ = cache.put(z, x, y, url, &bytes);
    Ok(bytes)
}

fn is_tile_file(path: &Path) -> bool {
    path.is_file() && path.extension().and_then(|extension| extension.to_str()) == Some(TILE_EXTENSION)
}

/// The row number from `y-hash.tile`.
fn tile_y(path: &Path) -> Option<u32> {
    path.file_name()?.to_str()?.split_once('-')?.0.parse().ok()
}

fn walk(dir: &Path, visit: &mut dyn FnMut(&Path)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, visit);
        } else {
            visit(&path);
        }
    }
}

fn collect_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.push(path.clone());
            collect_dirs(&path, out);
        }
    }
}

/// 64-bit FNV-1a, enough to keep two URLs at one coordinate apart.
fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    fn base_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rosm-tile-cache-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sizes_and_counts_cover_the_cached_files_and_clear_keeps_siblings() {
        let base = base_dir("stats");
        let root = base.join("cache");
        let cache = TileCache::new(&root);
        assert_eq!(cache.stats(), TileCacheStats::default(), "a missing root is empty");

        cache.put(8, 127, 128, "https://a.test/{z}/{x}/{y}.png", &[1, 2, 3]).unwrap();
        cache.put(8, 127, 129, "https://a.test/{z}/{x}/{y}.png", &[4; 5]).unwrap();
        cache.put(9, 1, 2, "https://b.test/{z}/{x}/{y}.png", &[6; 7]).unwrap();
        assert_eq!(cache.stats(), TileCacheStats { files: 3, bytes: 15 });
        assert_eq!(cache.stats().summary(), "3 tile(s), 15 B");

        // A sibling config file and plugin are never touched by a clear.
        let config = base.join("config.toml");
        let plugin = base.join("plugins").join("guest.wasm");
        fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        fs::write(&config, "theme = \"dark\"\n").unwrap();
        fs::write(&plugin, b"wasm").unwrap();

        let removed = cache.clear().unwrap();
        assert_eq!(removed, TileCacheStats { files: 3, bytes: 15 });
        assert_eq!(cache.stats(), TileCacheStats::default());
        assert!(config.is_file(), "the config file stays");
        assert!(plugin.is_file(), "the plugin stays");
        assert!(root.is_dir(), "the cache root stays");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn clearing_the_current_view_removes_only_those_tiles() {
        let base = base_dir("view");
        let cache = TileCache::new(base.join("cache"));
        let url = "https://a.test/{z}/{x}/{y}.png";
        cache.put(8, 127, 127, url, &[1]).unwrap();
        cache.put(8, 127, 128, url, &[2]).unwrap();
        cache.put(8, 128, 127, url, &[3]).unwrap();
        cache.put(8, 127, 128, "https://other.test/{z}/{x}/{y}.png", &[4]).unwrap();
        cache.put(9, 255, 255, url, &[5]).unwrap();

        let removed = cache.clear_view(8, 127, 127, 127, 128).unwrap();
        assert_eq!(removed, 3, "both URLs of the listed coordinates go");
        assert_eq!(cache.stats(), TileCacheStats { files: 2, bytes: 2 });
        assert!(cache.get(9, 255, 255, url).is_some());
        // A view with no cached tiles is not an error.
        assert_eq!(cache.clear_view(20, 1, 1, 2, 2).unwrap(), 0);
        let _ = fs::remove_dir_all(&base);
    }

    struct CountingFetcher {
        calls: Cell<usize>,
    }

    impl TileFetcher for CountingFetcher {
        fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
            self.calls.set(self.calls.get() + 1);
            Ok(vec![9, 9, 9])
        }
    }

    #[test]
    fn the_cached_fetcher_refetches_after_a_clear() {
        let base = base_dir("fetch");
        let cache = TileCache::new(base.join("cache"));
        let fetcher = CountingFetcher { calls: Cell::new(0) };
        let url = "https://a.test/3/4/5.png";
        assert_eq!(cached_fetch(&cache, &fetcher, url, 3, 4, 5).unwrap(), vec![9, 9, 9]);
        assert_eq!(fetcher.calls.get(), 1);
        assert_eq!(cached_fetch(&cache, &fetcher, url, 3, 4, 5).unwrap(), vec![9, 9, 9]);
        assert_eq!(fetcher.calls.get(), 1, "the second request is a cache hit");
        assert_eq!(cache.stats().files, 1);

        cache.clear().unwrap();
        assert_eq!(cached_fetch(&cache, &fetcher, url, 3, 4, 5).unwrap(), vec![9, 9, 9]);
        assert_eq!(fetcher.calls.get(), 2, "a cleared tile is fetched again");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_cache_write_still_returns_the_tile() {
        let base = base_dir("write-failure");
        // The cache root is a regular file, so no directory can be made.
        let root = base.join("not-a-directory");
        fs::write(&root, b"x").unwrap();
        let cache = TileCache::new(&root);
        let fetcher = CountingFetcher { calls: Cell::new(0) };
        assert_eq!(
            cached_fetch(&cache, &fetcher, "https://a.test/1/2/3.png", 1, 2, 3).unwrap(),
            vec![9, 9, 9]
        );
        assert_eq!(fetcher.calls.get(), 1);
        let _ = fs::remove_dir_all(&base);
    }

    struct BlockingFetcher {
        started: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
        calls: AtomicUsize,
    }

    impl TileFetcher for BlockingFetcher {
        fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.started.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
            Ok(vec![7, 7])
        }
    }

    #[test]
    fn a_clear_during_a_background_fetch_is_safe_and_the_next_request_refetches() {
        let base = base_dir("concurrent-fetch");
        let cache = Arc::new(TileCache::new(base.join("cache")));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let fetcher = Arc::new(BlockingFetcher {
            started: started_tx,
            release: Mutex::new(release_rx),
            calls: AtomicUsize::new(0),
        });
        let url = "https://a.test/10/1/2.png";

        let worker = {
            let cache = cache.clone();
            let fetcher = fetcher.clone();
            let url = url.to_owned();
            std::thread::spawn(move || cached_fetch(&cache, &*fetcher, &url, 10, 1, 2))
        };
        // The fetch is now blocked inside the network call.
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Clearing while it runs must not panic or deadlock.
        cache.clear().unwrap();
        release_tx.send(()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap(), vec![7, 7]);

        // Whatever the racing store did, a clear leaves nothing behind...
        cache.clear().unwrap();
        assert_eq!(cache.get(10, 1, 2, url), None);
        // ...and the next request goes back to the fetcher.
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let fetcher = Arc::new(BlockingFetcher {
            started: started_tx,
            release: Mutex::new(release_rx),
            calls: AtomicUsize::new(0),
        });
        let worker = {
            let cache = cache.clone();
            let fetcher = fetcher.clone();
            let url = url.to_owned();
            std::thread::spawn(move || cached_fetch(&cache, &*fetcher, &url, 10, 1, 2))
        };
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        release_tx.send(()).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn concurrent_puts_and_clears_do_not_panic() {
        let base = base_dir("concurrent-many");
        let cache = Arc::new(TileCache::new(base.join("cache")));
        let workers: Vec<_> = (0..4)
            .map(|worker| {
                let cache = cache.clone();
                std::thread::spawn(move || {
                    for round in 0..50u32 {
                        let url = format!("https://{worker}.test/{{z}}/{{x}}/{{y}}.png");
                        let _ = cache.put(8, worker, round, &url, &[1, 2, 3]);
                        let _ = cache.get(8, worker, round, &url);
                    }
                })
            })
            .collect();
        for _ in 0..20 {
            cache.clear().unwrap();
        }
        for worker in workers {
            worker.join().expect("a worker never panics");
        }
        cache.clear().unwrap();
        assert_eq!(cache.stats(), TileCacheStats::default());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn byte_sizes_are_short_and_readable() {
        assert_eq!(byte_text(0), "0 B");
        assert_eq!(byte_text(1023), "1023 B");
        assert_eq!(byte_text(1024), "1.0 KiB");
        assert_eq!(byte_text(1536 * 1024), "1.5 MiB");
        assert_eq!(byte_text(3 * 1024 * 1024 * 1024), "3.0 GiB");
    }
}
