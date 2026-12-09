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
    fn rejects_a_bad_adler32() {
        let mut compressed = zlib_store(b"checksum");
        let last = compressed.len() - 1;
        compressed[last] ^= 0xff;
        assert!(zlib_decompress(&compressed).is_err());
    }
}
