//! Vectors as the index stores them: unit length, and half precision (IEEE 754 binary16, little endian) in a BLOB.
//!
//! Half precision halves the file and the memory a scan reads, and costs about three decimal digits per
//! coordinate, which does not move a cosine ranking. The conversions are written here, since `f16` is not
//! stable in the pinned toolchain and a crate for thirty lines is a bigger liability (foundations 4.10).

use super::StoreError;

/// Bytes one coordinate takes in a stored vector.
pub(super) const BYTES_PER_COORDINATE: usize = 2;

/// `vector` scaled to unit length and packed as half-precision floats. Refuses a vector with a coordinate that is not finite,
/// that has no length (all zeros), or whose unit form still has a coordinate half precision cannot hold (it cannot: a unit
/// vector's coordinates are at most 1).
pub(super) fn pack_unit(vector: &[f32]) -> Result<Vec<u8>, StoreError> {
    let unit = to_unit(vector).ok_or(StoreError::Invalid("a vector is empty, has a coordinate that is not a finite number, or has no length"))?;
    let mut bytes = Vec::with_capacity(unit.len() * BYTES_PER_COORDINATE);
    for coordinate in unit {
        bytes.extend_from_slice(&f32_to_f16_bits(coordinate).to_le_bytes());
    }
    Ok(bytes)
}

/// `vector` scaled to unit length, or `None` when it is empty, has a non-finite coordinate or has zero length.
pub(super) fn to_unit(vector: &[f32]) -> Option<Vec<f32>> {
    if vector.is_empty() || vector.iter().any(|x| !x.is_finite()) {
        return None;
    }
    // f64 so that squaring a large coordinate does not overflow before the scale is known.
    let norm = vector.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>().sqrt();
    if norm == 0.0 || !norm.is_finite() {
        return None;
    }
    Some(vector.iter().map(|x| (f64::from(*x) / norm) as f32).collect())
}

/// The dot product of a unit `query` with a stored vector, or `None` when the blob is not `query.len()` coordinates long.
pub(super) fn dot_packed(query: &[f32], blob: &[u8]) -> Option<f32> {
    if blob.len() != query.len() * BYTES_PER_COORDINATE {
        return None;
    }
    let sum = query
        .iter()
        .zip(blob.chunks_exact(BYTES_PER_COORDINATE))
        .map(|(q, pair)| q * f16_bits_to_f32(u16::from_le_bytes([pair[0], pair[1]])))
        .sum();
    Some(sum)
}

/// The nearest half-precision value to `value` (ties to even), as bits. A value past the half range becomes infinity, which
/// [`pack_unit`] never produces: a unit vector's coordinates are at most 1 in size.
pub(super) fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x007f_ffff;
    if exponent == 0xff {
        // Infinity or not a number (kept not a number: a payload bit is set).
        return sign | 0x7c00 | if mantissa != 0 { 0x0200 } else { 0 };
    }
    let half_exponent = exponent - 127 + 15;
    if half_exponent >= 0x1f {
        return sign | 0x7c00;
    }
    if half_exponent <= 0 {
        // A half-precision subnormal or zero. Below a quarter of the smallest subnormal it is zero.
        if half_exponent < -10 {
            return sign;
        }
        let significand = mantissa | 0x0080_0000;
        let shift = (14 - half_exponent) as u32;
        let mut half = (significand >> shift) as u16;
        let remainder = significand & ((1 << shift) - 1);
        let halfway = 1 << (shift - 1);
        if remainder > halfway || (remainder == halfway && half & 1 == 1) {
            half += 1;
        }
        return sign | half;
    }
    let mut half = (((half_exponent as u32) << 10) | (mantissa >> 13)) as u16;
    let remainder = mantissa & 0x1fff;
    if remainder > 0x1000 || (remainder == 0x1000 && half & 1 == 1) {
        // A carry out of the mantissa raises the exponent, and out of the top exponent gives infinity, as it should.
        half += 1;
    }
    sign | half
}

/// The value of half-precision bits. Exact: every half-precision value is an `f32`.
pub(super) fn f16_bits_to_f32(half: u16) -> f32 {
    let sign = u32::from(half & 0x8000) << 16;
    let exponent = u32::from((half >> 10) & 0x1f);
    let mantissa = u32::from(half & 0x03ff);
    let bits = match exponent {
        0 if mantissa == 0 => sign,
        0 => {
            // A subnormal is `mantissa * 2^-24`: shift its top bit up to the implicit one and lower the exponent to match.
            let mut exponent = 127 - 15 + 1;
            let mut mantissa = mantissa;
            while mantissa & 0x0400 == 0 {
                mantissa <<= 1;
                exponent -= 1;
            }
            sign | (exponent << 23) | ((mantissa & 0x03ff) << 13)
        }
        0x1f => sign | 0x7f80_0000 | (mantissa << 13),
        _ => sign | ((exponent + 127 - 15) << 23) | (mantissa << 13),
    };
    f32::from_bits(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values_convert_both_ways() {
        for (value, bits) in [(0.0_f32, 0x0000_u16), (1.0, 0x3c00), (-2.0, 0xc000), (0.5, 0x3800), (65504.0, 0x7bff), (2.0_f32.powi(-24), 0x0001), (-0.0, 0x8000)] {
            assert_eq!(f32_to_f16_bits(value), bits, "{value}");
            assert_eq!(f16_bits_to_f32(bits).to_bits(), value.to_bits(), "{value}");
        }
    }

    #[test]
    fn every_half_precision_value_survives_a_round_trip() {
        for bits in 0..=u16::MAX {
            let value = f16_bits_to_f32(bits);
            if value.is_nan() {
                assert!(f16_bits_to_f32(f32_to_f16_bits(value)).is_nan(), "{bits:#06x}");
            } else {
                assert_eq!(f32_to_f16_bits(value), bits, "{bits:#06x}");
            }
        }
    }

    #[test]
    fn rounding_goes_to_the_nearest_even_value_and_overflow_to_infinity() {
        // Halfway between 1.0 (0x3c00) and the next half value, 1 + 2^-10: ties to the even mantissa.
        assert_eq!(f32_to_f16_bits(1.0 + 2.0_f32.powi(-11)), 0x3c00);
        assert_eq!(f32_to_f16_bits(1.0 + 3.0 * 2.0_f32.powi(-11)), 0x3c02);
        assert_eq!(f32_to_f16_bits(65520.0), 0x7c00);
        assert_eq!(f32_to_f16_bits(1.0e-9), 0x0000);
        // Exactly half the smallest subnormal ties to zero, and a little over it rounds up to the smallest subnormal.
        assert_eq!(f32_to_f16_bits(2.0_f32.powi(-25)), 0x0000);
        assert_eq!(f32_to_f16_bits(2.0_f32.powi(-25) * 1.5), 0x0001);
    }

    #[test]
    fn a_packed_vector_is_unit_length_and_dots_with_itself_to_about_one() {
        let packed = pack_unit(&[3.0, 4.0, 0.0]).unwrap();
        assert_eq!(packed.len(), 6);
        let unit = to_unit(&[3.0, 4.0, 0.0]).unwrap();
        let dot = dot_packed(&unit, &packed).unwrap();
        assert!((dot - 1.0).abs() < 1e-3, "{dot}");
    }

    #[test]
    fn a_vector_that_cannot_be_a_direction_is_refused() {
        assert!(pack_unit(&[]).is_err());
        assert!(pack_unit(&[0.0, 0.0]).is_err());
        assert!(pack_unit(&[1.0, f32::NAN]).is_err());
        assert!(pack_unit(&[f32::INFINITY, 1.0]).is_err());
        // A huge but finite coordinate is scaled, not overflowed.
        let unit = to_unit(&[f32::MAX, f32::MAX]).unwrap();
        assert!((unit[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    #[test]
    fn a_blob_of_the_wrong_length_has_no_dot_product() {
        assert_eq!(dot_packed(&[1.0, 0.0], &[0, 0, 0]), None);
    }
}
