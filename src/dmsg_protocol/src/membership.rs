//! Exact threshold arithmetic shared by membership and product contracts.
use dmsg_types::*;

/// Exact 128×128 -> 256-bit unsigned product returning `(hi, lo)`.
#[inline]
fn mul_wide(a: u128, b: u128) -> (u128, u128) {
    let a_lo = a & 0xffff_ffff_ffff_ffff;
    let a_hi = a >> 64;
    let b_lo = b & 0xffff_ffff_ffff_ffff;
    let b_hi = b >> 64;

    let p0 = a_lo * b_lo;
    let p1 = a_lo * b_hi;
    let p2 = a_hi * b_lo;
    let p3 = a_hi * b_hi;

    let mid = (p0 >> 64) + (p1 & 0xffff_ffff_ffff_ffff) + (p2 & 0xffff_ffff_ffff_ffff);
    let lo = (p0 & 0xffff_ffff_ffff_ffff) | (mid << 64);
    let hi = p3 + (p1 >> 64) + (p2 >> 64) + (mid >> 64);
    (hi, lo)
}

/// Divide a 256-bit integer `(hi, lo)` by `d > 0`, returning `(quotient, remainder != 0)`
/// when the quotient fits in `u128`.
fn div_wide(hi: u128, lo: u128, d: u128) -> Result<(u128, bool)> {
    // Quotient >= 2^128 iff hi >= d.
    ensure(hi < d, Error::QuotaExceeded)?;
    let mut rem = hi;
    let mut quot = 0u128;
    for shift in (0..128).rev() {
        let bit = (lo >> shift) & 1;
        let overflow = rem >> 127 != 0;
        rem = (rem << 1) | bit;
        if overflow || rem >= d {
            rem = rem.wrapping_sub(d);
            quot |= 1u128 << shift;
        }
    }
    Ok((quot, rem != 0))
}

/// Compute `a * b / denominator` exactly, rounding up when requested, otherwise down.
/// Intermediate overflow uses exact 256-bit integer arithmetic with no heap allocations;
/// an unrepresentable result returns `QuotaExceeded` and a zero denominator returns `InvalidInput`.
pub fn mul_div(a: u128, b: u128, denominator: u128, round_up: bool) -> Result<u128> {
    ensure_valid(denominator > 0, "zero denominator")?;
    if let Some(n) = a.checked_mul(b) {
        // A nonzero remainder implies denominator >= 2, so incrementing the
        // quotient cannot overflow. Avoid n + denominator - 1 at the boundary.
        return Ok(n / denominator + u128::from(round_up && n % denominator != 0));
    }
    let (hi, lo) = mul_wide(a, b);
    let (quot, has_rem) = div_wide(hi, lo, denominator)?;
    if round_up && has_rem {
        quot.checked_add(1).ok_or(Error::QuotaExceeded)
    } else {
        Ok(quot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_arithmetic_handles_boundaries_and_overflow() {
        assert_eq!(
            mul_div(u128::MAX, u128::MAX, u128::MAX, false),
            Ok(u128::MAX)
        );
        assert_eq!(
            mul_div(u128::MAX, u128::MAX, u128::MAX, true),
            Ok(u128::MAX)
        );
        assert_eq!(
            mul_div(u128::MAX, u128::MAX, u128::MAX - 1, false),
            Err(Error::QuotaExceeded)
        );
        // (2^128 - 1) * (2^128 - 2) / (2^128 - 1) == 2^128 - 2
        assert_eq!(
            mul_div(u128::MAX, u128::MAX - 1, u128::MAX, true),
            Ok(u128::MAX - 1)
        );
        // Round-up overflow right at u128::MAX + 1/d:
        // a = u128::MAX, b = 2, d = 2 -> exact u128::MAX.
        assert_eq!(mul_div(u128::MAX, 2, 2, true), Ok(u128::MAX));
        // (u128::MAX * 3) / 3 == u128::MAX; (u128::MAX * 3 + ...)
        // (2^128 - 1) * 4 / 4 = u128::MAX; (2^128 - 1) * 4 / 3 -> overflow
        assert_eq!(mul_div(u128::MAX, 4, 3, false), Err(Error::QuotaExceeded));
        // Largest case where floor == u128::MAX and rem == 1:
        // n = u128::MAX * (u128::MAX - 1) + 1? Use (2^128 - 1) * d + 1 via a=2^127, b=2^127, d=...
        assert_eq!(
            mul_div(1u128 << 127, 4, 2, false),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(mul_div(1u128 << 127, 3, 2, false), Ok(3u128 << 126));
        assert_eq!(mul_div(1u128 << 127, 3, 2, true), Ok(3u128 << 126));
        assert_eq!(
            mul_div((1u128 << 127) + 1, 3, 2, false),
            Ok((3u128 << 126) + 1)
        );
        assert_eq!(
            mul_div((1u128 << 127) + 1, 3, 2, true),
            Ok((3u128 << 126) + 2)
        );
        assert!(matches!(
            mul_div(1, 1, 0, false),
            Err(Error::InvalidInput(_))
        ));
    }

    #[cfg(feature = "full")]
    #[test]
    fn integer_fast_path_and_wide_intermediates_have_identical_rounding() {
        use num_bigint::BigUint;
        use num_traits::ToPrimitive;

        let values = [
            0,
            1,
            2,
            3,
            10_000,
            1_000_001,
            u64::MAX as u128,
            (u64::MAX as u128) + 1,
            1u128 << 127,
            u128::MAX - 1,
            u128::MAX,
        ];
        for a in values {
            for b in values {
                for denominator in values {
                    for up in [false, true] {
                        if denominator == 0 {
                            assert!(matches!(
                                mul_div(a, b, denominator, up),
                                Err(Error::InvalidInput(_))
                            ));
                            continue;
                        }
                        let n = BigUint::from(a) * BigUint::from(b);
                        let d = BigUint::from(denominator);
                        let mut expected = &n / &d;
                        if up && &n % &d != BigUint::from(0u8) {
                            expected += 1u8;
                        }
                        assert_eq!(
                            mul_div(a, b, denominator, up),
                            expected.to_u128().ok_or(Error::QuotaExceeded)
                        );
                    }
                }
            }
        }
    }
}
