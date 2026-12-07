//! The Rust port of `src/org/openstreetmap/josm/command/SplitWayCommand.java`.
//!
//! The two accessors of the static `relationSpecialTypes` map (relation type → type it is
//! treated as). The Java map is a `HashMap`, so its iteration order is the JVM's bucket
//! order; `getSpecialRelationTypes` reproduces that order (see `java_hash_map_order`).

#![forbid(unsafe_code)]

use std::sync::{Mutex, OnceLock};

/// `relationSpecialTypes`, with the three entries of the Java static initializer.
fn special_types() -> &'static Mutex<Vec<(String, String)>> {
    static TYPES: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    TYPES.get_or_init(|| {
        Mutex::new(vec![
            ("restriction".to_string(), "restriction".to_string()),
            ("destination_sign".to_string(), "restriction".to_string()),
            ("connectivity".to_string(), "restriction".to_string()),
        ])
    })
}

/// Java `String.hashCode`: `s[0]*31^(n-1) + ... + s[n-1]` over UTF-16 code units.
fn java_string_hash(s: &str) -> u32 {
    let mut hash: i32 = 0;
    for unit in s.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    hash as u32
}

/// `HashMap` bucket index for a key at the given table capacity.
fn bucket(key: &str, capacity: u32) -> u32 {
    let hash = java_string_hash(key);
    (hash ^ (hash >> 16)) & (capacity - 1)
}

/// The iteration order of a `java.util.HashMap` holding `keys` in this insertion order:
/// bucket index ascending, insertion order within a bucket (no bin is treeified here).
fn java_hash_map_order(keys: &[String]) -> Vec<String> {
    let mut capacity = 16u32;
    while keys.len() as f64 > f64::from(capacity) * 0.75 {
        capacity *= 2;
    }
    let mut indexed: Vec<(u32, usize, &String)> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| (bucket(key, capacity), i, key))
        .collect();
    indexed.sort_by_key(|&(bucket, i, _)| (bucket, i));
    indexed.into_iter().map(|(_, _, key)| key.clone()).collect()
}

/// Port of `addSpecialRelationType` (`src/org/openstreetmap/josm/command/SplitWayCommand.java:919`).
pub fn add_special_relation_type(
    relation_type: String,
    treat_as: String,
) -> Result<Option<String>, String> {
    let mut types = special_types().lock().map_err(|e| e.to_string())?;
    match types.iter_mut().find(|(key, _)| *key == relation_type) {
        Some((_, value)) => Ok(Some(std::mem::replace(value, treat_as))),
        None => {
            types.push((relation_type, treat_as));
            Ok(None)
        }
    }
}

/// Port of `getSpecialRelationTypes` (`src/org/openstreetmap/josm/command/SplitWayCommand.java:928`).
pub fn get_special_relation_types() -> Result<serde_json::Value, String> {
    let types = special_types().lock().map_err(|e| e.to_string())?;
    let keys: Vec<String> = types.iter().map(|(key, _)| key.clone()).collect();
    let mut map = serde_json::Map::new();
    for key in java_hash_map_order(&keys) {
        let value = types
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        map.insert(key, serde_json::Value::String(value));
    }
    Ok(serde_json::Value::Object(map))
}
