//! zlib/DEFLATE decoding and a small stored-block encoder.
//!
//! OSM PBF blobs are usually zlib-compressed. Decoding uses the pure-Rust
//! `miniz_oxide` decoder that is already in the dependency tree (through
//! `flate2`/`ureq`); it handles all three DEFLATE block types and validates the
//! zlib header and Adler-32 checksum. The encoder used by [`crate::pbf`] still
//! writes stored blocks (valid zlib), which keeps the writer small.

/// Decompresses a raw DEFLATE stream (no zlib wrapper), as stored in zip entries.
pub fn raw_inflate(input: &[u8]) -> Result<Vec<u8>, String> {
    miniz_oxide::inflate::decompress_to_vec(input).map_err(|error| error.to_string())
}

pub fn zlib_decompress(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.len() < 6 {
        return Err("zlib stream too short".to_string());
    }
    let cmf = input[0];
    let flg = input[1];
    if cmf & 0x0f != 8 {
        return Err(format!(
            "unsupported zlib compression method {}",
            cmf & 0x0f
        ));
    }
    if ((u16::from(cmf) << 8) | u16::from(flg)) % 31 != 0 {
        return Err("zlib header check failed".to_string());
    }
    if flg & 0x20 != 0 {
        return Err("zlib preset dictionaries are not supported".to_string());
    }
    miniz_oxide::inflate::decompress_to_vec_zlib(input).map_err(|error| error.to_string())
}

/// Decompresses one gzip member (RFC 1952): the 10-byte header and optional
/// FEXTRA/FNAME/FCOMMENT/FHCRC fields, then a raw DEFLATE body. The CRC-32 and
/// ISIZE trailer are verified. Trailing bytes after the member are ignored.
pub fn gzip_decompress(input: &[u8]) -> Result<Vec<u8>, String> {
    let (body, trailer) = gzip_parts(input)?;
    let out = raw_inflate(body)?;
    let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let expected_size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    if crc32(&out) != expected_crc {
        return Err("gzip CRC-32 mismatch".to_string());
    }
    if out.len() as u32 != expected_size {
        return Err("gzip size mismatch".to_string());
    }
    Ok(out)
}

/// Splits one gzip member into its raw DEFLATE body and 8-byte trailer,
/// validating the fixed and optional header fields.
fn gzip_parts(input: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if input.len() < 18 {
        return Err("gzip stream too short".to_string());
    }
    if input[0] != 0x1f || input[1] != 0x8b {
        return Err("not a gzip stream".to_string());
    }
    if input[2] != 8 {
        return Err(format!("unsupported gzip compression method {}", input[2]));
    }
    let flags = input[3];
    let mut pos = 10usize;
    if flags & 0x04 != 0 {
        // FEXTRA: little-endian length, then that many bytes.
        if pos + 2 > input.len() {
            return Err("gzip FEXTRA field is truncated".to_string());
        }
        let extra = usize::from(u16::from_le_bytes([input[pos], input[pos + 1]]));
        pos = pos.saturating_add(2 + extra);
    }
    if flags & 0x08 != 0 {
        // FNAME: zero-terminated original file name.
        pos = skip_zero_terminated(input, pos, "FNAME")?;
    }
    if flags & 0x10 != 0 {
        // FCOMMENT: zero-terminated comment.
        pos = skip_zero_terminated(input, pos, "FCOMMENT")?;
    }
    if flags & 0x02 != 0 {
        // FHCRC: two header checksum bytes (not verified; the body CRC is).
        pos = pos.saturating_add(2);
    }
    if pos + 8 > input.len() {
        return Err("gzip header is truncated".to_string());
    }
    Ok((&input[pos..input.len() - 8], &input[input.len() - 8..]))
}

/// Decompresses at most `limit` bytes from the start of one gzip member.
///
/// Used to sniff the payload of a file without inflating all of it. The CRC
/// and size trailer are not reached for a partial stream, so they are not
/// verified; a corrupt DEFLATE body still reports an error.
pub fn gzip_prefix(input: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let (body, _trailer) = gzip_parts(input)?;
    let mut out = vec![0u8; limit.max(1)];
    let mut state =
        miniz_oxide::inflate::stream::InflateState::new(miniz_oxide::DataFormat::Raw);
    let mut consumed = 0usize;
    let mut written = 0usize;
    while written < out.len() && consumed < body.len() {
        let result = miniz_oxide::inflate::stream::inflate(
            &mut state,
            &body[consumed..],
            &mut out[written..],
            miniz_oxide::MZFlush::None,
        );
        consumed += result.bytes_consumed;
        written += result.bytes_written;
        match result.status {
            Ok(miniz_oxide::MZStatus::StreamEnd) => break,
            Ok(miniz_oxide::MZStatus::Ok) => {}
            Ok(miniz_oxide::MZStatus::NeedDict) => {
                return Err("gzip body needs a preset dictionary".to_string());
            }
            Err(error) => return Err(format!("gzip body is corrupt: {error:?}")),
        }
        if result.bytes_consumed == 0 && result.bytes_written == 0 {
            break;
        }
    }
    out.truncate(written);
    Ok(out)
}

/// Compresses `input` into one gzip member (raw DEFLATE body, no file name,
/// mtime zero so the output is deterministic).
pub fn gzip_compress(input: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    out.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(input, 6));
    out.extend_from_slice(&crc32(input).to_le_bytes());
    out.extend_from_slice(&(input.len() as u32).to_le_bytes());
    out
}

fn skip_zero_terminated(input: &[u8], mut pos: usize, field: &str) -> Result<usize, String> {
    while pos < input.len() {
        let byte = input[pos];
        pos += 1;
        if byte == 0 {
            return Ok(pos);
        }
    }
    Err(format!("gzip {field} field is truncated"))
}

/// CRC-32 (IEEE 802.3, the gzip/zlib checksum) over `data`.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Compresses with zlib stored blocks (BTYPE=0). Output is a valid zlib stream; it is larger
/// than a real compressor's output but keeps the writer dependency-free.
pub fn zlib_store(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + 16);
    // CMF=0x78 (deflate, 32K window), FLG=0x01 (fastest, no dictionary, check bits).
    out.push(0x78);
    out.push(0x01);
    let mut rest = input;
    loop {
        let chunk = rest.len().min(65_535);
        let last = chunk == rest.len();
        out.push(if last { 1 } else { 0 });
        let len = chunk as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&rest[..chunk]);
        rest = &rest[chunk..];
        if last {
            break;
        }
    }
    out.extend_from_slice(&adler32(input).to_be_bytes());
    out
}

pub fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= 65_521;
        b %= 65_521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_zlib_round_trips() {
        let data = b"OpenStreetMap PBF stored block test".repeat(100);
        let compressed = zlib_store(&data);
        assert_eq!(zlib_decompress(&compressed).unwrap(), data);
    }

    #[test]
    fn decodes_raw_deflate() {
        // zlib.compressobj(wbits=-15): raw deflate of "raw deflate payload " * 8
        const HEX: &str = "2b4a2c5748494dcb492c49552848acccc94f4c51281a446200";
        let compressed: Vec<u8> = (0..HEX.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
            .collect();
        assert_eq!(
            raw_inflate(&compressed).unwrap(),
            b"raw deflate payload raw deflate payload raw deflate payload raw deflate payload raw deflate payload raw deflate payload raw deflate payload raw deflate payload ".to_vec()
        );
    }

    #[test]
    fn decodes_a_known_zlib_stream() {
        // zlib.compress(b"hello hello hello hello\n")
        let compressed = [
            0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x27, 0xb9, 0x00, 0x70,
            0xbe, 0x08, 0xbb,
        ];
        assert_eq!(
            zlib_decompress(&compressed).unwrap(),
            b"hello hello hello hello\n"
        );
    }

    #[test]
    fn decodes_dynamic_huffman_block() {
        // zlib.compress(b"OpenStreetMap PBF dynamic huffman test " * 40, 9)
        const HEX: &str = "78daf32f48cd0b2e294a4d2df14d2c500870725348a9cc4bcccd4c56c8284d4bcb4dcc5328492d2e51f01f5536aa6c54d9a8b2516523431900bc553687";
        let compressed: Vec<u8> = (0..HEX.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
            .collect();
        let expected = b"OpenStreetMap PBF dynamic huffman test ".repeat(40);
        assert_eq!(zlib_decompress(&compressed).unwrap(), expected);
    }

    #[test]
    fn decodes_a_known_gzip_member() {
        // gzip.compress(b"<osm version='0.6'/>\n", mtime=0)
        const HEX: &str =
            "1f8b08000000000002ffb3c92fce55284b2d2acecccfb35537d03353d7b7e30200c28fe66815000000";
        let compressed: Vec<u8> = (0..HEX.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
            .collect();
        assert_eq!(
            gzip_decompress(&compressed).unwrap(),
            b"<osm version='0.6'/>\n"
        );
    }

    #[test]
    fn gzip_skips_a_file_name_and_rejects_a_bad_crc() {
        // A member with FNAME (flag 0x08) and a stored raw DEFLATE body.
        let mut compressed = Vec::new();
        compressed.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x08, 0, 0, 0, 0, 0, 0xff]);
        compressed.extend_from_slice(b"map.osm\0");
        let body = raw_store(b"name");
        compressed.extend_from_slice(&body);
        compressed.extend_from_slice(&crc32(b"name").to_le_bytes());
        compressed.extend_from_slice(&4u32.to_le_bytes());
        assert_eq!(gzip_decompress(&compressed).unwrap(), b"name");
        let last = compressed.len() - 8;
        compressed[last] ^= 0xff;
        assert!(gzip_decompress(&compressed).is_err());
    }

    fn raw_store(data: &[u8]) -> Vec<u8> {
        let mut out = vec![1]; // BFINAL=1, BTYPE=00 (stored)
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(data.len() as u16)).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn rejects_a_bad_adler32() {
        let mut compressed = zlib_store(b"checksum");
        let last = compressed.len() - 1;
        compressed[last] ^= 0xff;
        assert!(zlib_decompress(&compressed).is_err());
    }

    #[test]
    fn gzip_compress_round_trips_and_prefixes_stop_at_the_limit() {
        let data = b"<osm version='0.6'/> ".repeat(1000);
        let compressed = gzip_compress(&data);
        assert_eq!(gzip_decompress(&compressed).unwrap(), data);
        assert_eq!(gzip_prefix(&compressed, 32).unwrap(), data[..32]);
        assert_eq!(gzip_prefix(&compressed, data.len()).unwrap(), data);
        // A truncated body yields the prefix decoded so far, not a panic.
        let truncated = &compressed[..compressed.len() / 3];
        assert!(gzip_prefix(truncated, data.len()).unwrap().len() < data.len());
    }
}
