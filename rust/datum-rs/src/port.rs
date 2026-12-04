//! The Rust port of `src/org/openstreetmap/josm/data/projection/datum/`.
//!
//! Five `public static` NTv2 byte readers. The traps here:
//!   - Java `byte[]` elements are signed (`-128..=127`); the bridge hands them over as
//!     `i64`. The masks (`& 0xFF`, `& 0xFF00`, …) and the *unmasked* `<< 24` of the most
//!     significant byte reproduce Java's sign-extension exactly, so the result is the
//!     original signed 32-bit `int`.
//!   - `Float.intBitsToFloat` / `Double.longBitsToDouble` are bit reinterpretations:
//!     `f32::from_bits` / `f64::from_bits`.
//!   - Out-of-range array access throws `ArrayIndexOutOfBoundsException` in Java, so the
//!     port returns `Err("ArrayIndexOutOfBoundsException: …")`.

#![forbid(unsafe_code)]

const AIOOBE: &str = "ArrayIndexOutOfBoundsException: index out of range";

fn int_le(b: &[i64], i: i64) -> Result<i64, String> {
    if i < 0 || i as usize + 3 >= b.len() {
        return Err(AIOOBE.to_string());
    }
    let i = i as usize;
    let b0 = (b[i] & 0xFF) as i32;
    let b1 = ((b[i + 1] as i32) << 8) & 0xFF00;
    let b2 = ((b[i + 2] as i32) << 16) & 0xFF0000;
    let b3 = (b[i + 3] as i32) << 24;
    Ok((b0 | b1 | b2 | b3) as i64)
}

fn int_be(b: &[i64], i: i64) -> Result<i64, String> {
    if i < 0 || i as usize + 3 >= b.len() {
        return Err(AIOOBE.to_string());
    }
    let i = i as usize;
    let b0 = (b[i] as i32) << 24;
    let b1 = ((b[i + 1] as i32) << 16) & 0xFF0000;
    let b2 = ((b[i + 2] as i32) << 8) & 0xFF00;
    let b3 = (b[i + 3] & 0xFF) as i32;
    Ok((b0 | b1 | b2 | b3) as i64)
}

/// Port of `getIntLE` (`src/org/openstreetmap/josm/data/projection/datum/NTV2Util.java:38`).
pub fn get_int_le(b: Vec<i64>, i: i64) -> Result<i64, String> {
    int_le(&b, i)
}

/// Port of `getIntBE` (`src/org/openstreetmap/josm/data/projection/datum/NTV2Util.java:48`).
pub fn get_int_be(b: Vec<i64>, i: i64) -> Result<i64, String> {
    int_be(&b, i)
}

/// Port of `getInt` (`src/org/openstreetmap/josm/data/projection/datum/NTV2Util.java:59`).
pub fn get_int(b: Vec<i64>, big_endian: bool) -> Result<i64, String> {
    if big_endian {
        int_be(&b, 0)
    } else {
        int_le(&b, 0)
    }
}

/// Port of `getFloat` (`src/org/openstreetmap/josm/data/projection/datum/NTV2Util.java:73`).
pub fn get_float(b: Vec<i64>, big_endian: bool) -> Result<f64, String> {
    let i = if big_endian {
        int_be(&b, 0)?
    } else {
        int_le(&b, 0)?
    };
    Ok(f32::from_bits(i as u32) as f64)
}

/// Port of `getDouble` (`src/org/openstreetmap/josm/data/projection/datum/NTV2Util.java:90`).
pub fn get_double(b: Vec<i64>, big_endian: bool) -> Result<f64, String> {
    let (i, j) = if big_endian {
        (int_be(&b, 0)?, int_be(&b, 4)?)
    } else {
        (int_le(&b, 4)?, int_le(&b, 0)?)
    };
    let l = (i << 32) | (j & 0xFFFF_FFFF);
    Ok(f64::from_bits(l as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_le() {
        // 0x12345678 little-endian: 0x78 0x56 0x34 0x12
        assert_eq!(get_int_le(vec![0x78, 0x56, 0x34, 0x12], 0), Ok(0x1234_5678));
        // -1 as LE: FF FF FF FF
        assert_eq!(get_int_le(vec![-1, -1, -1, -1], 0), Ok(-1));
        // Integer.MIN_VALUE as LE: 00 00 00 80
        assert_eq!(get_int_le(vec![0, 0, 0, -128], 0), Ok(i32::MIN as i64));
    }

    #[test]
    fn int_be() {
        // 0x12345678 big-endian: 0x12 0x34 0x56 0x78
        assert_eq!(get_int_be(vec![0x12, 0x34, 0x56, 0x78], 0), Ok(0x1234_5678));
    }

    #[test]
    fn float_and_double() {
        // 1.0f = 0x3F800000, big-endian bytes 3F 80 00 00
        assert_eq!(get_float(vec![0x3F, -128, 0, 0], true), Ok(1.0));
        // 1.0 = 0x3FF0000000000000, big-endian bytes 3F F0 00 00 00 00 00 00
        assert_eq!(get_double(vec![0x3F, -16, 0, 0, 0, 0, 0, 0], true), Ok(1.0));
    }

    #[test]
    fn out_of_bounds() {
        assert!(get_int_le(vec![1, 2, 3], 0).is_err());
        assert!(get_int_le(vec![1, 2, 3, 4], -1).is_err());
        assert!(get_double(vec![1, 2, 3, 4, 5, 6, 7], false).is_err());
    }
}
