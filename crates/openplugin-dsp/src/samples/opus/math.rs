//! The fixed-point operations of SILK. They wrap on overflow, as the standard's decoder must on damaged streams.

/// `a * b >> 16` with the low 16 bits of `b`.
pub(super) fn smulwb(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b as i16)) >> 16) as i32
}

pub(super) fn smlawb(sum: i32, a: i32, b: i32) -> i32 {
    sum.wrapping_add(smulwb(a, b))
}

/// `a * b >> 16`.
pub(super) fn smulww(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 16) as i32
}

/// `a * b >> 32`.
pub(super) fn smmul(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 32) as i32
}

/// `x / 2^shift`, rounded, for a `shift` of at least 1.
pub(super) fn round(x: i32, shift: u32) -> i32 {
    round64(i64::from(x), shift) as i32
}

pub(super) fn round64(x: i64, shift: u32) -> i64 {
    ((x >> (shift - 1)) + 1) >> 1
}

pub(super) fn sat16(x: i32) -> i16 {
    x.clamp(-32768, 32767) as i16
}

fn shift_right(x: i32, shift: i32) -> i32 {
    if shift <= 0 {
        (i64::from(x) << (-shift).min(31)).clamp(i32::MIN.into(), i32::MAX.into()) as i32
    } else {
        x.checked_shr(shift as u32).unwrap_or(0)
    }
}

/// About `2^q / b`, for a positive `b`.
pub(super) fn inverse(b: i32, q: i32) -> i32 {
    let headroom = b.leading_zeros() as i32 - 1;
    let norm = b << headroom;
    let inv = (i32::MAX >> 2) / (norm >> 16);
    let error = ((1i32 << 29).wrapping_sub(smulwb(norm, inv))) << 3;
    let result = (inv << 16).wrapping_add(smulww(error, inv));
    shift_right(result, 61 - headroom - q)
}

/// About `(a << q) / b`, for positive `a` and `b`.
pub(super) fn divide(a: i32, b: i32, q: i32) -> i32 {
    let (a_room, b_room) = (a.leading_zeros() as i32 - 1, b.leading_zeros() as i32 - 1);
    let (a_norm, b_norm) = (a << a_room, b << b_room);
    let inv = (i32::MAX >> 2) / (b_norm >> 16);
    let result = smulwb(a_norm, inv);
    let rest = a_norm.wrapping_sub(smmul(b_norm, result) << 3);
    shift_right(smlawb(result, rest, inv), 29 + a_room - b_room - q)
}

/// About the square root of `x`.
pub(super) fn sqrt(x: i32) -> i32 {
    if x <= 0 {
        return 0;
    }
    let zeros = x.leading_zeros();
    let frac = (x as u32).rotate_right((24 + 32 - zeros) % 32) as i32 & 0x7f;
    let y = if zeros % 2 == 1 { 32768 } else { 46214 } >> (zeros / 2);
    smlawb(y, y, 213 * frac)
}

/// About `2^(x / 128)`.
pub(super) fn log2lin(x: i32) -> i32 {
    let whole = 1i32 << (x >> 7);
    let frac = x & 0x7f;
    let curve = smlawb(frac, frac * (128 - frac), -174);
    if x < 2048 { whole + ((whole * curve) >> 7) } else { whole + (whole >> 7) * curve }
}

/// The pseudo random numbers of SILK.
pub(super) fn random(seed: i32) -> i32 {
    seed.wrapping_mul(196_314_165).wrapping_add(907_633_515)
}
