// ACN / SN3D real spherical harmonics and geometry helpers.
//
// Shared by `examples/build_data.rs` and `tests/ambisonics.rs` via
// `include!`, so every target uses the same encoder convention. Coordinates:
// x = front, y = left, z = up (right-handed); azimuth runs anticlockwise from
// front (90 degrees is left) and elevation is positive up. Real SH without
// Condon-Shortley sign (`(-1)^m` cancelled) and SN3D factor
// `sqrt((2 - delta_m0) * (n-|m|)! / (n+|m|)!)`, ACN index `c = n(n+1) + m`, so
// ACN 0 = 1, ACN 1 = y (left), ACN 2 = z (up), ACN 3 = x (front), and
// `int Y_a Y_b dOmega = 4*pi/(2n+1) delta_ab`.
// Reference: F. Zotter and M. Frank, "Ambisonics", Springer, 2019,
// doi:10.1007/978-3-030-17207-7.

#[allow(dead_code)]
fn fact(n: usize) -> f64 {
    (1..=n).fold(1.0, |a, b| a * b as f64)
}

#[allow(dead_code)]
fn associated_p(n: usize, m: usize, x: f64) -> f64 {
    let mut p_mm = 1.0;
    for k in 1..=m {
        p_mm *= (2 * k - 1) as f64;
    }
    p_mm *= (1.0 - x * x).max(0.0).powf(m as f64 * 0.5);
    if n == m {
        return p_mm;
    }
    let mut p_prev = p_mm;
    let mut p_cur = x * (2 * m + 1) as f64 * p_mm;
    if n == m + 1 {
        return p_cur;
    }
    for k in (m + 2)..=n {
        let next = ((2 * k - 1) as f64 * x * p_cur - (k + m - 1) as f64 * p_prev) / (k - m) as f64;
        p_prev = p_cur;
        p_cur = next;
    }
    p_cur
}

#[allow(dead_code)]
fn acn_nm(c: usize) -> (usize, i32) {
    let mut n = 0usize;
    while (n + 1) * (n + 1) <= c {
        n += 1;
    }
    let m = c as i32 - (n * (n + 1)) as i32;
    (n, m)
}

/// SN3D real spherical harmonic of ACN channel `c` at `az_rad` (anticlockwise
/// from front) and `el_rad` (up).
#[allow(dead_code)]
pub fn sh_acn(c: usize, az_rad: f64, el_rad: f64) -> f64 {
    let (n, m) = acn_nm(c);
    let k = m.unsigned_abs() as usize;
    let norm = (((2 - usize::from(k == 0)) as f64) * fact(n - k) / fact(n + k)).sqrt();
    let trig = if m >= 0 { (k as f64 * az_rad).cos() } else { (k as f64 * az_rad).sin() };
    norm * associated_p(n, k, el_rad.sin()) * trig
}

/// Fills `out[..(order+1)^2]` with the SN3D ACN encoding of a unit plane wave
/// from `(az_deg, el_deg)` in degrees. Does not touch the rest of `out`.
#[allow(dead_code)]
pub fn encode_direction(order: u8, az_deg: f64, el_deg: f64, out: &mut [f64]) {
    let ch = (usize::from(order) + 1).pow(2);
    assert!(out.len() >= ch);
    let az = az_deg.to_radians();
    let el = el_deg.to_radians();
    for (c, slot) in out.iter_mut().take(ch).enumerate() {
        *slot = sh_acn(c, az, el);
    }
}
