#![allow(dead_code)] // used by the session reader/writer

//! A minimal ZIP reader/writer, enough for `.joz` session archives: central-directory
//! reading with stored and deflated entries, and stored-entry writing.

const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_SIGNATURE: u32 = 0x0403_4b50;

#[derive(Clone, Debug)]
pub struct ZipEntry {
    pub name: String,
    pub method: u16,
    pub compressed_size: usize,
    pub uncompressed_size: usize,
    pub crc: u32,
    pub local_offset: usize,
}

/// The central directory of a zip archive (the bytes stay with the caller).
#[derive(Clone, Debug, Default)]
pub struct ZipArchive {
    pub entries: Vec<ZipEntry>,
}

impl ZipArchive {
    pub fn read(bytes: &[u8]) -> Result<ZipArchive, String> {
        let eocd = (0..bytes.len().saturating_sub(21))
            .rev()
            .find(|&offset| read_u32(bytes, offset) == Some(EOCD_SIGNATURE))
            .ok_or("zip: end of central directory not found")?;
        let count = read_u16(bytes, eocd + 10).ok_or("zip: truncated EOCD")? as usize;
        let directory_offset = read_u32(bytes, eocd + 16).ok_or("zip: truncated EOCD")? as usize;
        let mut entries = Vec::with_capacity(count);
        let mut offset = directory_offset;
        for _ in 0..count {
            if read_u32(bytes, offset) != Some(CENTRAL_SIGNATURE) {
                return Err("zip: bad central directory entry".to_string());
            }
            let method = read_u16(bytes, offset + 10).ok_or("zip: truncated entry")?;
            let crc = read_u32(bytes, offset + 16).ok_or("zip: truncated entry")?;
            let compressed_size =
                read_u32(bytes, offset + 20).ok_or("zip: truncated entry")? as usize;
            let uncompressed_size =
                read_u32(bytes, offset + 24).ok_or("zip: truncated entry")? as usize;
            let name_len = read_u16(bytes, offset + 28).ok_or("zip: truncated entry")? as usize;
            let extra_len = read_u16(bytes, offset + 30).ok_or("zip: truncated entry")? as usize;
            let comment_len = read_u16(bytes, offset + 32).ok_or("zip: truncated entry")? as usize;
            let local_offset = read_u32(bytes, offset + 42).ok_or("zip: truncated entry")? as usize;
            let name = String::from_utf8_lossy(
                bytes
                    .get(offset + 46..offset + 46 + name_len)
                    .ok_or("zip: truncated name")?,
            )
            .to_string();
            entries.push(ZipEntry {
                name,
                method,
                compressed_size,
                uncompressed_size,
                crc,
                local_offset,
            });
            offset += 46 + name_len + extra_len + comment_len;
        }
        Ok(ZipArchive { entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.name.as_str())
    }

    pub fn read_entry(&self, bytes: &[u8], name: &str) -> Result<Vec<u8>, String> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| format!("zip: no entry {name}"))?;
        if read_u32(bytes, entry.local_offset) != Some(LOCAL_SIGNATURE) {
            return Err("zip: bad local header".to_string());
        }
        let name_len =
            read_u16(bytes, entry.local_offset + 26).ok_or("zip: truncated header")? as usize;
        let extra_len =
            read_u16(bytes, entry.local_offset + 28).ok_or("zip: truncated header")? as usize;
        let start = entry.local_offset + 30 + name_len + extra_len;
        let compressed = bytes
            .get(start..start + entry.compressed_size)
            .ok_or("zip: truncated data")?;
        let data = match entry.method {
            0 => compressed.to_vec(),
            8 => rosm_core::inflate::raw_inflate(compressed)?,
            other => return Err(format!("zip: unsupported compression method {other}")),
        };
        if data.len() != entry.uncompressed_size {
            return Err("zip: size mismatch".to_string());
        }
        if crc32(&data) != entry.crc {
            return Err("zip: crc mismatch".to_string());
        }
        Ok(data)
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// Writes a zip archive with stored (uncompressed) entries.
pub fn write_entries(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_len = name.len() as u16;
        // Local file header.
        out.extend_from_slice(&LOCAL_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra length
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        // Central directory entry.
        central.extend_from_slice(&CENTRAL_SIGNATURE.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method
        central.extend_from_slice(&0u16.to_le_bytes()); // time
        central.extend_from_slice(&0u16.to_le_bytes()); // date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let directory_offset = out.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory.
    out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // central dir disk
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&directory_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment length
    out
}

/// CRC-32 (IEEE), as used by zip entries.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_stored_entries() {
        let entries = vec![
            ("session.jos".to_string(), b"<josm-session/>".to_vec()),
            ("layers/01/data.osm".to_string(), b"<osm/>".to_vec()),
        ];
        let bytes = write_entries(&entries);
        let archive = ZipArchive::read(&bytes).unwrap();
        assert_eq!(
            archive.names().collect::<Vec<_>>(),
            vec!["session.jos", "layers/01/data.osm"]
        );
        assert_eq!(
            archive.read_entry(&bytes, "session.jos").unwrap(),
            b"<josm-session/>"
        );
        assert_eq!(
            archive.read_entry(&bytes, "layers/01/data.osm").unwrap(),
            b"<osm/>"
        );
    }

    #[test]
    fn reads_a_deflated_entry() {
        // Written by Python's zipfile with ZIP_DEFLATED: one entry "a.txt" containing
        // "hello hello hello".
        let hex = "504b03041400000008004ea9865d8088f9e50a0000001100000005000000612e747874cb48cdc9c957c8409000504b010214031400000008004ea9865d8088f9e50a00000011000000050000000000000000000000800100000000612e747874504b05060000000001000100330000002d0000000000";
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect();
        let archive = ZipArchive::read(&bytes).unwrap();
        assert_eq!(archive.names().collect::<Vec<_>>(), vec!["a.txt"]);
        assert_eq!(
            archive.read_entry(&bytes, "a.txt").unwrap(),
            b"hello hello hello"
        );
        assert!(archive.read_entry(&bytes, "missing").is_err());
    }

    #[test]
    fn truncated_archives_are_errors_not_panics() {
        for bytes in [&b""[..], &b"PK"[..], &b"PK\x03\x04"[..]] {
            assert!(ZipArchive::read(bytes).is_err());
        }
        let bytes = write_entries(&[("a".to_string(), b"hello".to_vec())]);
        assert!(ZipArchive::read(&bytes[..bytes.len() / 2]).is_err());
    }
}
