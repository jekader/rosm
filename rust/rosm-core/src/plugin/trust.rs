//! Plugin trust: a SHA-256 fingerprint per module and the allow-list the GUI
//! persists in the configuration file.
//!
//! A guest inside the user plugin directory is trusted by location. Anything
//! else (a module started with `ROSM_PLUGINS_DIR` pointing elsewhere, or one
//! downloaded into an arbitrary folder) is only trusted when its exact
//! content hash is on the allow-list. The allow-list is keyed by path so a
//! module that changes after it was trusted loses the trust: a different hash
//! at a known path is revoked and reported, never silently accepted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The raw SHA-256 digest of `bytes` (FIPS 180-4).
///
/// It lives here instead of pulling in another crate so the plugin host and
/// OAuth PKCE share one small self-contained implementation.
pub fn sha256_digest(bytes: &[u8]) -> [u8; 32] {
    let mut state = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut chunks = bytes.chunks_exact(64);
    for block in &mut chunks {
        compress(&mut state, block.try_into().expect("64-byte block"));
    }
    let remainder = chunks.remainder();
    let mut tail = [0u8; 128];
    tail[..remainder.len()].copy_from_slice(remainder);
    tail[remainder.len()] = 0x80;
    let tail_len = if remainder.len() < 56 { 64 } else { 128 };
    let bits = (bytes.len() as u64).saturating_mul(8);
    tail[tail_len - 8..tail_len].copy_from_slice(&bits.to_be_bytes());
    for block in tail[..tail_len].chunks_exact(64) {
        compress(&mut state, block.try_into().expect("64-byte block"));
    }
    let mut digest = [0u8; 32];
    for (chunk, word) in digest.chunks_exact_mut(4).zip(state) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// The SHA-256 digest of `bytes` as 64 lowercase hex characters.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for word in sha256_digest(bytes) {
        out.push_str(&format!("{word:02x}"));
    }
    out
}

/// One SHA-256 compression round over a 64-byte block.
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut w = [0u32; 64];
    for (index, word) in block.chunks_exact(4).enumerate() {
        w[index] = u32::from_be_bytes(word.try_into().expect("4-byte word"));
    }
    for index in 16..64 {
        let s0 = w[index - 15].rotate_right(7)
            ^ w[index - 15].rotate_right(18)
            ^ (w[index - 15] >> 3);
        let s1 = w[index - 2].rotate_right(17)
            ^ w[index - 2].rotate_right(19)
            ^ (w[index - 2] >> 10);
        w[index] = w[index - 16]
            .wrapping_add(s0)
            .wrapping_add(w[index - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for index in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let choose = (e & f) ^ (!e & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(choose)
            .wrapping_add(K[index])
            .wrapping_add(w[index]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(majority);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }
    for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *slot = slot.wrapping_add(value);
    }
}

/// A path as it is stored in the allow-list. Canonicalisation makes a trust
/// entry survive a symlinked plugin directory; a missing file keeps the given
/// path so a broken entry is still visible.
pub fn normalize_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The persisted allow-list: absolute module path to SHA-256 hex digest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustStore {
    entries: BTreeMap<PathBuf, String>,
}

impl TrustStore {
    /// Builds a store from `(path, hash)` pairs, such as the parsed config.
    ///
    /// Only a well-formed 64-character lowercase hex digest is kept, so a
    /// corrupted config can never widen the trust decision.
    pub fn from_pairs<I, P, H>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (P, H)>,
        P: AsRef<Path>,
        H: AsRef<str>,
    {
        let mut store = Self::default();
        for (path, hash) in pairs {
            let hash = hash.as_ref().trim().to_ascii_lowercase();
            if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                store.entries.insert(normalize_path(path.as_ref()), hash);
            }
        }
        store
    }

    /// The trusted digest for `path`, when the path is on the allow-list.
    pub fn trusted_hash(&self, path: &Path) -> Option<&str> {
        self.entries
            .get(&normalize_path(path))
            .map(String::as_str)
    }

    /// Whether `path` with exactly `hash` is trusted.
    pub fn is_trusted(&self, path: &Path, hash: &str) -> bool {
        self.trusted_hash(path)
            .is_some_and(|trusted| trusted.eq_ignore_ascii_case(hash))
    }

    /// Records `path` as trusted for exactly `hash`. Returns whether the store
    /// changed.
    pub fn trust(&mut self, path: &Path, hash: &str) -> bool {
        let hash = hash.trim().to_ascii_lowercase();
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
        let path = normalize_path(path);
        if self.entries.get(&path).is_some_and(|held| *held == hash) {
            return false;
        }
        self.entries.insert(path, hash);
        true
    }

    /// Removes `path` from the allow-list. Returns whether it was present.
    pub fn revoke(&mut self, path: &Path) -> bool {
        self.entries.remove(&normalize_path(path)).is_some()
    }

    /// Every entry, sorted by path, for the `[plugin_trust]` config table.
    pub fn pairs(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .map(|(path, hash)| (path.display().to_string(), hash.clone()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The outcome of checking one loaded module against the trust policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleTrust {
    Trusted,
    Untrusted { reason: String },
}

impl ModuleTrust {
    pub fn is_trusted(&self) -> bool {
        matches!(self, Self::Trusted)
    }

    /// Why the module may not run, for Preferences and the log.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Trusted => None,
            Self::Untrusted { reason } => Some(reason),
        }
    }
}

/// Decides whether a loaded module may run.
#[derive(Clone, Debug, Default)]
pub struct TrustPolicy {
    /// A module under this directory is trusted by location.
    trusted_dir: Option<PathBuf>,
    store: TrustStore,
    /// `false` only for the low-level loader used by tests and tools that
    /// deliberately load a module they just built.
    enforce: bool,
}

impl TrustPolicy {
    /// The production policy: modules in `trusted_dir` run; every other
    /// module needs an allow-list entry for its exact hash.
    pub fn sandboxed(trusted_dir: Option<PathBuf>, store: TrustStore) -> Self {
        Self {
            trusted_dir,
            store,
            enforce: true,
        }
    }

    /// Trusts every module, for the directory scanner that a caller uses on a
    /// folder it already controls. The GUI always uses [`Self::sandboxed`].
    pub fn permissive() -> Self {
        Self {
            trusted_dir: None,
            store: TrustStore::default(),
            enforce: false,
        }
    }

    pub fn store(&self) -> &TrustStore {
        &self.store
    }

    pub fn into_store(self) -> TrustStore {
        self.store
    }

    /// Checks `path` with `hash`, dropping a stale allow-list entry when the
    /// content changed. A previously trusted path whose bytes are different is
    /// therefore untrusted, not silently re-trusted.
    pub fn evaluate(&mut self, path: &Path, hash: &str) -> ModuleTrust {
        if !self.enforce {
            return ModuleTrust::Trusted;
        }
        match self.store.trusted_hash(path) {
            Some(trusted) if trusted.eq_ignore_ascii_case(hash) => ModuleTrust::Trusted,
            Some(_) => {
                self.store.revoke(path);
                ModuleTrust::Untrusted {
                    reason: format!(
                        "the module changed since it was trusted (SHA-256 {hash}); trust it again"
                    ),
                }
            }
            None if self
                .trusted_dir
                .as_deref()
                .is_some_and(|dir| path_is_inside(path, dir)) =>
            {
                ModuleTrust::Trusted
            }
            None => ModuleTrust::Untrusted {
                reason: format!(
                    "not in the trusted allow-list (SHA-256 {hash}); trust this exact build to run it"
                ),
            },
        }
    }
}

/// Whether `path` sits directly under `dir`, following symlinks when both
/// exist. A module in a subdirectory of the user plugin directory is trusted
/// too, matching how JOSM treats its plugin folder.
pub fn path_is_inside(path: &Path, dir: &Path) -> bool {
    let path = normalize_path(path);
    let dir = normalize_path(dir);
    path.starts_with(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_fips_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex(&[b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn store_round_trips_and_rejects_bad_hashes() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-trust-store-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let module = dir.join("guest.wasm");
        std::fs::write(&module, b"wasm").unwrap();
        let hash = sha256_hex(b"wasm");

        let mut store = TrustStore::default();
        assert!(!store.is_trusted(&module, &hash));
        assert!(store.trust(&module, &hash));
        assert!(store.is_trusted(&module, &hash));
        assert!(!store.is_trusted(&module, &sha256_hex(b"other")));
        assert!(!store.trust(&module, "not-a-digest"));
        assert_eq!(store.pairs(), vec![(normalize_path(&module).display().to_string(), hash.clone())]);

        let restored = TrustStore::from_pairs(store.pairs());
        assert_eq!(restored, store);
        assert!(TrustStore::from_pairs([(module.clone(), "bad")]).is_empty());

        assert!(store.revoke(&module));
        assert!(!store.revoke(&module));
        assert!(store.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sandboxed_policy_trusts_inside_the_directory_and_only_matching_hashes_outside() {
        let root = std::env::temp_dir().join(format!(
            "rosm-trust-policy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let inside = root.join("plugins");
        let outside = root.join("downloads");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let inside_module = inside.join("a.wasm");
        let outside_module = outside.join("b.wasm");
        std::fs::write(&inside_module, b"inside").unwrap();
        std::fs::write(&outside_module, b"outside").unwrap();

        let mut policy = TrustPolicy::sandboxed(Some(inside.clone()), TrustStore::default());
        assert_eq!(
            policy.evaluate(&inside_module, &sha256_hex(b"inside")),
            ModuleTrust::Trusted
        );
        let denied = policy.evaluate(&outside_module, &sha256_hex(b"outside"));
        assert!(!denied.is_trusted());
        assert!(denied.reason().unwrap().contains("not in the trusted allow-list"));

        let hash = sha256_hex(b"outside");
        policy.store.trust(&outside_module, &hash);
        assert_eq!(policy.evaluate(&outside_module, &hash), ModuleTrust::Trusted);
        assert!(policy.store.is_trusted(&outside_module, &hash));

        // The same path with different bytes loses the trust and its entry.
        let changed = policy.evaluate(&outside_module, &sha256_hex(b"outside-v2"));
        assert!(!changed.is_trusted());
        assert!(changed.reason().unwrap().contains("changed since it was trusted"));
        assert!(policy.store.trusted_hash(&outside_module).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn permissive_policy_trusts_everything() {
        let mut policy = TrustPolicy::permissive();
        assert_eq!(
            policy.evaluate(Path::new("/nowhere/guest.wasm"), "abc"),
            ModuleTrust::Trusted
        );
        assert!(policy.into_store().is_empty());
    }
}
