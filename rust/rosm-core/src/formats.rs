//! File-format sniffing and transparent decompression.
//!
//! Real OSM downloads arrive as `.osm`, `.osm.gz`, `.osm.bz2`, `.pbf`, `.gpx`,
//! `.gpx.gz` and often with the wrong extension. ROSM decides the compression
//! from the magic bytes and the payload from the content (OSM XML, GPX or
//! PBF), so a file never has to be renamed. All readers and writers that take a
//! file path go through this module.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::model::DataSet;
use crate::xml::{self, PrimitiveRef};

/// How many raw bytes are read for one payload sniff.
pub const SNIFF_BYTES: usize = 64 * 1024;
/// How many decompressed bytes are produced for one payload sniff.
pub const SNIFF_OUTPUT: usize = 64 * 1024;

/// The compression wrapper around the payload, from the magic bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
    Bzip2,
}

/// The payload inside a (decompressed) file, from its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payload {
    OsmXml,
    Gpx,
    Pbf,
}

/// The compression of `bytes`: gzip (`1f 8b`), bzip2 (`BZh`) or none.
pub fn compression(bytes: &[u8]) -> Compression {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        Compression::Gzip
    } else if bytes.starts_with(b"BZh") {
        Compression::Bzip2
    } else {
        Compression::None
    }
}

/// Decompresses one file body, if it is compressed. The error text is the
/// reason (a truncated header, a checksum mismatch, ...), never a panic.
pub fn decompress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    match compression(bytes) {
        Compression::None => Ok(bytes.to_vec()),
        Compression::Gzip => crate::inflate::gzip_decompress(bytes),
        Compression::Bzip2 => bzip2_decompress(bytes),
    }
}

/// Decompresses one complete bzip2 stream.
pub fn bzip2_decompress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = bzip2::read::BzDecoder::new(bytes);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|error| format!("bzip2: {error}"))?;
    Ok(out)
}

/// The payload of decompressed `bytes`, if it is one ROSM knows.
pub fn payload(bytes: &[u8]) -> Option<Payload> {
    pbf_payload(bytes).or_else(|| xml_payload(bytes))
}

/// A PBF file starts with a big-endian BlobHeader length and a protobuf
/// BlobHeader whose type is `OSMHeader` or `OSMData`.
fn pbf_payload(bytes: &[u8]) -> Option<Payload> {
    let length = bytes.get(..4)?;
    let length = u32::from_be_bytes(length.try_into().ok()?) as usize;
    if length == 0 || length > 64 * 1024 || 4 + length > bytes.len() {
        return None;
    }
    let header = &bytes[4..4 + length];
    let has_type = header.windows(9).any(|window| window == b"OSMHeader")
        || header.windows(7).any(|window| window == b"OSMData");
    has_type.then_some(Payload::Pbf)
}

/// The root element of an XML document decides OSM XML versus GPX. The head is
/// scanned past the declaration, comments and doctype; a UTF-8 BOM is skipped.
fn xml_payload(bytes: &[u8]) -> Option<Payload> {
    let text = String::from_utf8_lossy(bytes);
    let mut rest = text.as_ref().trim_start_matches('\u{feff}');
    loop {
        rest = rest.trim_start();
        if rest.starts_with("<?") {
            rest = &rest[rest.find("?>")? + 2..];
        } else if rest.starts_with("<!--") {
            rest = &rest[rest.find("-->")? + 3..];
        } else if rest.starts_with("<!") {
            // Doctype (possibly with an internal subset) or another declaration.
            let mut depth = 0usize;
            let mut end = None;
            for (index, ch) in rest.char_indices() {
                match ch {
                    '[' => depth += 1,
                    ']' => depth = depth.saturating_sub(1),
                    '>' if depth == 0 => {
                        end = Some(index + 1);
                        break;
                    }
                    _ => {}
                }
            }
            rest = &rest[end?..];
        } else {
            break;
        }
    }
    let name: String = rest
        .strip_prefix('<')?
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':'))
        .collect();
    match name.as_str() {
        "osm" | "osmChange" => Some(Payload::OsmXml),
        "gpx" => Some(Payload::Gpx),
        _ => None,
    }
}

/// Reads a whole file and transparently decompresses it. Errors name the file
/// and the reason.
pub fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    if compression(&bytes) == Compression::None {
        // No copy: a country extract is already large.
        return Ok(bytes);
    }
    decompress(&bytes).map_err(|reason| corrupt(path, &reason))
}

/// Reads at most `limit` decompressed bytes from the start of a file, for a
/// payload sniff without inflating a whole extract.
pub fn read_head(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut head = Vec::new();
    (&mut file)
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut head)?;
    let kind = compression(&head);
    match kind {
        Compression::None => {
            head.truncate(limit);
            Ok(head)
        }
        Compression::Gzip => {
            crate::inflate::gzip_prefix(&head, limit).map_err(|reason| corrupt(path, &reason))
        }
        Compression::Bzip2 => {
            // The bytes already read plus the rest of the file form the stream.
            let stream = std::io::Cursor::new(head).chain(file);
            let decoder = bzip2::read::BzDecoder::new(stream);
            let mut out = Vec::new();
            decoder
                .take(limit as u64)
                .read_to_end(&mut out)
                .map_err(|error| corrupt(path, &format!("bzip2: {error}")))?;
            Ok(out)
        }
    }
}

/// The payload of a file from its first decompressed bytes.
pub fn payload_of_file(path: &Path) -> io::Result<Option<Payload>> {
    Ok(payload(&read_head(path, SNIFF_OUTPUT)?))
}

/// Parses decompressed OSM bytes: PBF by content, OSM XML otherwise.
pub fn parse_osm(bytes: &[u8]) -> Result<DataSet, String> {
    Ok(parse_osm_ordered(bytes)?.0)
}

/// [`parse_osm`] keeping the document order of the primitives. A PBF payload
/// that fails to parse is an error (OSM XML parsing is tolerant).
pub fn parse_osm_ordered(bytes: &[u8]) -> Result<(DataSet, Vec<PrimitiveRef>), String> {
    if payload(bytes) == Some(Payload::Pbf) {
        let data = crate::pbf::read_bytes(bytes)?;
        let order = data
            .node_order
            .iter()
            .map(|id| PrimitiveRef::Node(*id))
            .chain(data.way_order.iter().map(|id| PrimitiveRef::Way(*id)))
            .chain(
                data.relation_order
                    .iter()
                    .map(|id| PrimitiveRef::Relation(*id)),
            )
            .collect();
        return Ok((data, order));
    }
    Ok(xml::parse_bytes_ordered(bytes))
}

/// Reads an OSM file (any supported compression, OSM XML or PBF payload).
pub fn read_osm_file(path: &Path) -> io::Result<DataSet> {
    parse_osm(&read_file(path)?).map_err(|reason| corrupt(path, &reason))
}

/// [`read_osm_file`] keeping the document order of the primitives.
pub fn read_osm_file_ordered(path: &Path) -> io::Result<(DataSet, Vec<PrimitiveRef>)> {
    parse_osm_ordered(&read_file(path)?).map_err(|reason| corrupt(path, &reason))
}

/// True when `path` asks for gzip output (a case-insensitive `.gz` suffix).
pub fn is_gzip_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("gz"))
}

/// `path` without its `.gz` suffix, for choosing the payload format of a
/// compressed save (`map.osm.gz` is OSM XML, `map.pbf.gz` is PBF).
pub fn uncompressed_path(path: &Path) -> PathBuf {
    if is_gzip_path(path) {
        path.with_extension("")
    } else {
        path.to_path_buf()
    }
}

/// Writes `bytes`, gzip-compressing them when `path` ends in `.gz`.
pub fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if is_gzip_path(path) {
        std::fs::write(path, crate::inflate::gzip_compress(bytes))
    } else {
        std::fs::write(path, bytes)
    }
}

/// Writes an OSM data set: PBF for a `.pbf` name (before an optional `.gz`),
/// OSM XML otherwise, gzip-compressed when the name ends in `.gz`.
pub fn write_osm_file(path: &Path, data: &DataSet) -> io::Result<()> {
    let inner = uncompressed_path(path);
    let is_pbf = inner
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pbf"));
    if is_pbf {
        write_file(path, &crate::pbf::write_bytes(data))
    } else {
        write_file(path, xml::write_string(data).as_bytes())
    }
}

/// An [`io::Error`] naming the file and the reason.
fn corrupt(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {reason}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DataSet, Node};
    use std::io::Write as _;

    const OSM: &[u8] = b"<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>";
    const GPX: &[u8] = b"<gpx version='1.1'><trk><trkseg><trkpt lat='52.9' lon='8.4'/></trkseg></trk></gpx>";

    fn bzip2(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = bzip2::write::BzEncoder::new(
            Vec::new(),
            bzip2::Compression::best(),
        );
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn pbf() -> Vec<u8> {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.9, 8.4));
        crate::pbf::write_bytes(&data)
    }

    #[test]
    fn detects_every_supported_format_by_content() {
        let cases: [(&[u8], Payload); 3] = [
            (OSM, Payload::OsmXml),
            (GPX, Payload::Gpx),
            (&pbf(), Payload::Pbf),
        ];
        for (bytes, expected) in cases {
            assert_eq!(payload(bytes), Some(expected), "{expected:?} plain");
            let gz = crate::inflate::gzip_compress(bytes);
            assert_eq!(compression(&gz), Compression::Gzip);
            assert_eq!(payload(&decompress(&gz).unwrap()), Some(expected));
            let bz = bzip2(bytes);
            assert_eq!(compression(&bz), Compression::Bzip2);
            assert_eq!(payload(&decompress(&bz).unwrap()), Some(expected));
        }
    }

    #[test]
    fn magic_bytes_win_over_the_extension() {
        let dir = std::env::temp_dir().join("rosm-formats-mismatch");
        std::fs::create_dir_all(&dir).unwrap();
        // A GPX file gzipped but named .osm, an OSM file named .gpx, and a PBF
        // named .osm.gz.
        let gpx_named_osm = dir.join("track.osm");
        std::fs::write(&gpx_named_osm, crate::inflate::gzip_compress(GPX)).unwrap();
        assert_eq!(payload_of_file(&gpx_named_osm).unwrap(), Some(Payload::Gpx));
        let osm_named_gpx = dir.join("map.gpx");
        std::fs::write(&osm_named_gpx, OSM).unwrap();
        assert_eq!(payload_of_file(&osm_named_gpx).unwrap(), Some(Payload::OsmXml));
        let pbf_named_osm = dir.join("extract.osm.gz");
        std::fs::write(&pbf_named_osm, crate::inflate::gzip_compress(&pbf())).unwrap();
        assert_eq!(payload_of_file(&pbf_named_osm).unwrap(), Some(Payload::Pbf));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_compressed_files_error_with_the_file_and_reason() {
        let dir = std::env::temp_dir().join("rosm-formats-corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        let good = crate::inflate::gzip_compress(OSM);
        let cases: [(&str, Vec<u8>); 4] = [
            ("truncated.osm.gz", good[..good.len() / 2].to_vec()),
            ("short.osm.gz", good[..2].to_vec()),
            ("bad-magic.osm.bz2", b"BZh9not really bzip2".to_vec()),
            ("truncated.osm.bz2", bzip2(OSM)[..20].to_vec()),
        ];
        for (name, bytes) in cases {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            let error = read_file(&path).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}");
            let message = error.to_string();
            assert!(message.contains(name), "{name}: {message}");
            assert!(message.len() > name.len() + 2, "{name}: no reason in {message}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gz_round_trip_matches_the_plain_save() {
        let dir = std::env::temp_dir().join("rosm-formats-roundtrip");
        std::fs::create_dir_all(&dir).unwrap();
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.9, 8.4));
        data.insert_node(Node::new(2, 52.91, 8.41));
        let plain = dir.join("map.osm");
        let gzipped = dir.join("map.osm.gz");
        write_osm_file(&plain, &data).unwrap();
        write_osm_file(&gzipped, &data).unwrap();
        assert_ne!(std::fs::read(&plain).unwrap(), std::fs::read(&gzipped).unwrap());
        let from_plain = read_osm_file(&plain).unwrap();
        let from_gz = read_osm_file(&gzipped).unwrap();
        // DataSet has no PartialEq; its canonical XML form is the identity.
        assert_eq!(
            crate::xml::write_string(&from_gz),
            crate::xml::write_string(&from_plain)
        );
        assert_eq!(
            crate::xml::write_string(&from_gz),
            crate::xml::write_string(&data)
        );
        assert_eq!(from_gz.node(1).unwrap().lat, 52.9);
        // A .pbf.gz name keeps the PBF payload inside the gzip wrapper.
        let pbf_gz = dir.join("map.pbf.gz");
        write_osm_file(&pbf_gz, &data).unwrap();
        assert_eq!(
            compression(&std::fs::read(&pbf_gz).unwrap()),
            Compression::Gzip
        );
        assert_eq!(
            crate::xml::write_string(&read_osm_file(&pbf_gz).unwrap()),
            crate::xml::write_string(&data)
        );
        assert_eq!(uncompressed_path(&pbf_gz), dir.join("map.pbf"));
        assert_eq!(uncompressed_path(&plain), plain);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xml_declarations_comments_and_doctype_are_skipped() {
        let head = b"<?xml version='1.0'?>\n<!-- a comment -->\n<!DOCTYPE osm>\n<osm version='0.6'/>";
        assert_eq!(payload(head), Some(Payload::OsmXml));
        let gpx = b"\xef\xbb\xbf <?xml version='1.0'?><gpx version='1.1'/>";
        assert_eq!(payload(gpx), Some(Payload::Gpx));
        assert_eq!(payload(b"<?xml version='1.0'?><html/>"), None);
        assert_eq!(payload(b""), None);
    }
}
