//! Minimal zlib/DEFLATE decoder.
//!
//! OSM PBF blobs are usually zlib-compressed. The core keeps no compression dependency, so
//! this module implements the subset of RFC 1950/1951 needed to read both stored and
//! Huffman-compressed blobs. The encoder used by [`crate::pbf`] writes stored blocks (valid
//! zlib), which keeps the writer small; readers handle all three DEFLATE block types.

/// Decompresses a raw DEFLATE stream (no zlib wrapper), as stored in zip entries.
pub fn raw_inflate(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = BitReader::new(input);
    inflate(&mut reader)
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
    let body_end = input.len() - 4;
    let mut reader = BitReader::new(&input[2..body_end]);
    let out = inflate(&mut reader)?;
    let expected = u32::from_be_bytes(
        input[body_end..]
            .try_into()
            .map_err(|_| "truncated adler32".to_string())?,
    );
    if adler32(&out) != expected {
        return Err("zlib adler32 mismatch".to_string());
    }
    Ok(out)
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

struct BitReader<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte: 0,
            bit: 0,
        }
    }

    fn read_bit(&mut self) -> Result<u32, String> {
        let Some(byte) = self.data.get(self.byte) else {
            return Err("unexpected end of deflate stream".to_string());
        };
        let value = (byte >> self.bit) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
        }
        Ok(u32::from(value))
    }

    fn read_bits(&mut self, count: u32) -> Result<u32, String> {
        let mut value = 0;
        for index in 0..count {
            value |= self.read_bit()? << index;
        }
        Ok(value)
    }

    fn align(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.byte += 1;
        }
    }
}

struct Huffman {
    /// Indexed by the bit-reversed code; the entry carries its code length so a shorter code
    /// is not matched before all of its bits have been read.
    codes: Vec<Option<(u16, u8)>>,
    max_bits: u8,
}

impl Huffman {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let max_bits = lengths.iter().copied().max().unwrap_or(0);
        if max_bits == 0 {
            return Ok(Self {
                codes: Vec::new(),
                max_bits: 0,
            });
        }
        let mut counts = [0u16; 16];
        for &length in lengths {
            if length > 0 {
                counts[length as usize] += 1;
            }
        }
        let mut next_code = [0u16; 16];
        let mut code = 0u16;
        for bits in 1..=15usize {
            code = (code + counts[bits - 1]) << 1;
            next_code[bits] = code;
        }
        let size = 1usize << max_bits;
        let mut codes = vec![None; size];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length == 0 {
                continue;
            }
            let code = next_code[length as usize];
            next_code[length as usize] += 1;
            // Store the code bit-reversed because the decoder accumulates bits MSB-first.
            let reversed = reverse_bits(code, length);
            let start = usize::from(reversed);
            let step = 1usize << length;
            let mut index = start;
            while index < size {
                codes[index] = Some((symbol as u16, length));
                index += step;
            }
        }
        Ok(Self { codes, max_bits })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        if self.max_bits == 0 {
            return Err("empty huffman table".to_string());
        }
        let mut code = 0usize;
        for length in 1..=self.max_bits {
            code |= usize::try_from(reader.read_bit()?).unwrap_or(0) << (length - 1);
            if let Some((symbol, symbol_length)) = self.codes.get(code).copied().flatten()
                && symbol_length == length
            {
                return Ok(symbol);
            }
        }
        Err("invalid huffman code".to_string())
    }
}

fn reverse_bits(mut value: u16, count: u8) -> u16 {
    let mut out = 0;
    for _ in 0..count {
        out = (out << 1) | (value & 1);
        value >>= 1;
    }
    out
}

fn inflate(reader: &mut BitReader<'_>) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let last = reader.read_bit()? == 1;
        match reader.read_bits(2)? {
            0 => stored_block(reader, &mut out)?,
            1 => {
                let (literals, distances) = fixed_tables()?;
                compressed_block(reader, &mut out, &literals, &distances)?;
            }
            2 => {
                let (literals, distances) = dynamic_tables(reader)?;
                compressed_block(reader, &mut out, &literals, &distances)?;
            }
            other => return Err(format!("invalid deflate block type {other}")),
        }
        if last {
            break;
        }
    }
    Ok(out)
}

fn stored_block(reader: &mut BitReader<'_>, out: &mut Vec<u8>) -> Result<(), String> {
    reader.align();
    let len = reader.read_bits(16)? as usize;
    let nlen = reader.read_bits(16)? as usize;
    if len != (!nlen & 0xffff) {
        return Err("invalid stored block length".to_string());
    }
    for _ in 0..len {
        out.push(reader.read_bits(8)? as u8);
    }
    Ok(())
}

fn fixed_tables() -> Result<(Huffman, Huffman), String> {
    let mut literals = [0u8; 288];
    for (symbol, slot) in literals.iter_mut().enumerate() {
        *slot = match symbol {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let distances = [5u8; 32];
    Ok((
        Huffman::from_lengths(&literals)?,
        Huffman::from_lengths(&distances)?,
    ))
}

fn dynamic_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman), String> {
    let literal_count = reader.read_bits(5)? as usize + 257;
    let distance_count = reader.read_bits(5)? as usize + 1;
    let code_count = reader.read_bits(4)? as usize + 4;
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut code_lengths = [0u8; 19];
    for &slot in ORDER.iter().take(code_count) {
        code_lengths[slot] = reader.read_bits(3)? as u8;
    }
    let code_table = Huffman::from_lengths(&code_lengths)?;

    let total = literal_count + distance_count;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let symbol = code_table.decode(reader)?;
        match symbol {
            0..=15 => lengths.push(symbol as u8),
            16 => {
                let previous = *lengths.last().ok_or("repeat with no previous length")?;
                let count = reader.read_bits(2)? as usize + 3;
                lengths.extend(std::iter::repeat_n(previous, count));
            }
            17 => {
                let count = reader.read_bits(3)? as usize + 3;
                lengths.extend(std::iter::repeat_n(0u8, count));
            }
            18 => {
                let count = reader.read_bits(7)? as usize + 11;
                lengths.extend(std::iter::repeat_n(0u8, count));
            }
            _ => return Err("invalid code length symbol".to_string()),
        }
        if lengths.len() > total {
            return Err("too many code lengths".to_string());
        }
    }
    let (literal_lengths, distance_lengths) = lengths.split_at(literal_count);
    Ok((
        Huffman::from_lengths(literal_lengths)?,
        Huffman::from_lengths(distance_lengths)?,
    ))
}

fn compressed_block(
    reader: &mut BitReader<'_>,
    out: &mut Vec<u8>,
    literals: &Huffman,
    distances: &Huffman,
) -> Result<(), String> {
    const LENGTH_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LENGTH_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DISTANCE_BASE: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DISTANCE_EXTRA: [u32; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    loop {
        let symbol = literals.decode(reader)?;
        match symbol {
            0..=255 => out.push(symbol as u8),
            256 => return Ok(()),
            257..=285 => {
                let index = usize::from(symbol - 257);
                let length = LENGTH_BASE[index] + reader.read_bits(LENGTH_EXTRA[index])? as usize;
                let distance_symbol = usize::from(distances.decode(reader)?);
                let distance = DISTANCE_BASE[distance_symbol]
                    + reader.read_bits(DISTANCE_EXTRA[distance_symbol])? as usize;
                if distance == 0 || distance > out.len() {
                    return Err("invalid deflate distance".to_string());
                }
                let start = out.len() - distance;
                for offset in 0..length {
                    let byte = out[start + offset];
                    out.push(byte);
                }
            }
            _ => return Err("invalid deflate length symbol".to_string()),
        }
    }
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
}
