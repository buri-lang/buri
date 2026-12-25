//! `core/math` — the twenty-two functions the runtime answers.
//!
//! `squareRoot`, `absoluteFloat`, the four rounding functions and the three
//! classifiers are exact: IEEE 754 fixes each answer, so `f64::sqrt` here and
//! `Math.sqrt` in JavaScript give the same bits everywhere.
//!
//! The thirteen transcendentals are fdlibm's (FreeBSD's msun), written out
//! here and again in `runtime.js` with the same steps. IEEE 754 doesn't fix
//! their last bit, so the platform's libm and each engine's `Math.*` differ in
//! it: musl, glibc, Apple's libm and V8 disagree at points like `tan(1.0)`,
//! `asin(0.5)` and `atan2`. These use IEEE arithmetic, `sqrt`, `floor` and
//! word operations only, so every platform and every JavaScript engine gets
//! the same bits, each within one unit in the last place of the true value.
//!
//! # `round` is not `f64::round`
//!
//! `Math.round` (ECMA-262 §21.3.2.28) rounds a tie **toward positive
//! infinity**: `Math.round(-0.5)` is `-0` and `Math.round(0.5)` is `1`. Rust's
//! `f64::round` rounds a tie *away from zero*, so it answers `-1`.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "the integers are a float's exponent, its words and fdlibm's 24-bit pieces of 2/pi, \
              each well inside `i32`"
)]
#![expect(
    clippy::excessive_precision,
    clippy::approx_constant,
    reason = "fdlibm's constants, as its C writes them"
)]
#![expect(
    clippy::indexing_slicing,
    reason = "the long reduction indexes fixed tables by counts fdlibm bounds: at most 20 \
              pieces, and 66 words of 2/pi cover every double"
)]

/// `math.squareRoot` — correctly rounded, by IEEE 754 §5.4.1.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_square_root(x: f64) -> f64 {
    x.sqrt()
}

/// `math.absoluteFloat`. `abs(-0.0)` is `0.0` and `abs(NaN)` is `NaN`, which is what
/// clearing the sign bit does and what `Math.abs` does.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_absolute_float(x: f64) -> f64 {
    x.abs()
}

/// `math.floor` — toward negative infinity.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_floor(x: f64) -> f64 {
    x.floor()
}

/// `math.ceiling` — toward positive infinity.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_ceiling(x: f64) -> f64 {
    x.ceil()
}

/// `math.truncate` — toward zero.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_truncate(x: f64) -> f64 {
    x.trunc()
}

/// `math.round` — ECMA-262 §21.3.2.28, tie toward **positive infinity**.
///
/// The specification's four early returns and then `floor(x + 0.5)`. The early
/// returns are not an optimization: without the third, `-0.4` would answer
/// `0` where JavaScript answers `-0`, and the two print differently
/// (`cli/runtime/fmt.rs` puts the sign back on `-0.0`).
///
/// `floor(x + 0.5)` is exact above `2^52`, where every double is already an
/// integer and adding a half rounds back to the value itself.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_round(x: f64) -> f64 {
    if x.is_nan() || x == 0.0 || x.is_infinite() {
        return x;
    }
    if x > 0.0 && x < 0.5 {
        return 0.0;
    }
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    (x + 0.5).floor()
}

/// `math.isNan` — `Number.isNaN`, which is the value test and not the coercing
/// global `isNaN`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_is_nan(x: f64) -> u8 {
    u8::from(x.is_nan())
}

/// `math.isInfinite` — `x === Infinity || x === -Infinity`
/// (`runtime.js:910-912`), which is false for `NaN`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_is_infinite(x: f64) -> u8 {
    u8::from(x.is_infinite())
}

/// `math.isFinite` — `Number.isFinite`, false for both infinities and for
/// `NaN`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_is_finite(x: f64) -> u8 {
    u8::from(x.is_finite())
}

/// A float's high word, signed, as fdlibm reads it.
fn high(x: f64) -> i32 {
    (x.to_bits() >> 32) as i32
}

fn low(x: f64) -> u32 {
    x.to_bits() as u32
}

fn words(high: i32, low: u32) -> f64 {
    f64::from_bits((u64::from(high as u32) << 32) | u64::from(low))
}

fn drop_low(x: f64) -> f64 {
    words(high(x), 0)
}

/// `x * 2^n`, as musl's `scalbn`.
fn scale(mut x: f64, mut n: i32) -> f64 {
    if n > 1023 {
        x *= 8.98846567431158e307;
        n -= 1023;
        if n > 1023 {
            x *= 8.98846567431158e307;
            n = (n - 1023).min(1023);
        }
    } else if n < -1022 {
        x *= 2.004168360008973e-292;
        n += 969;
        if n < -1022 {
            x *= 2.004168360008973e-292;
            n = (n + 969).max(-1022);
        }
    }
    x * words((0x3ff + n) << 20, 0)
}

/// `math.power` — fdlibm's `e_pow.c`, the same steps as `runtime.js`'s
/// `$math_power`.
///
/// Not libm's `pow`, nor `Math.pow`: their last bit differs between macOS,
/// musl, glibc, Bun and each node version. This uses IEEE arithmetic and bit
/// operations only, so every platform and every JavaScript engine gets the same
/// bits. The first line is ECMA-262's `power(1, NaN)` and `power(±1, ±∞)`,
/// which are `NaN` where fdlibm answers `1`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_power(x: f64, y: f64) -> f64 {
    if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) {
        return f64::NAN;
    }
    let (hx, lx, hy, ly) = (high(x), low(x), high(y), low(y));
    let mut ix = hx & 0x7fffffff;
    let iy = hy & 0x7fffffff;
    if iy as u32 | ly == 0 {
        return 1.0;
    }
    if hx == 0x3ff00000 && lx == 0 {
        return 1.0;
    }
    if ix > 0x7ff00000 || (ix == 0x7ff00000 && lx != 0) {
        return f64::NAN;
    }
    // Whether y is an odd whole number (1), an even one (2) or neither (0).
    let mut yisint = 0;
    if hx < 0 {
        if iy >= 0x43400000 {
            yisint = 2;
        } else if iy >= 0x3ff00000 {
            let k = (iy >> 20) - 0x3ff;
            if k > 20 {
                let j = ly >> (52 - k);
                if j << (52 - k) == ly {
                    yisint = 2 - (j & 1) as i32;
                }
            } else if ly == 0 {
                let j = iy >> (20 - k);
                if j << (20 - k) == iy {
                    yisint = 2 - (j & 1);
                }
            }
        }
    }
    if ly == 0 {
        if iy == 0x7ff00000 {
            if ix >= 0x3ff00000 {
                return if hy >= 0 { y } else { 0.0 };
            }
            return if hy < 0 { -y } else { 0.0 };
        }
        if iy == 0x3ff00000 {
            return if hy < 0 { 1.0 / x } else { x };
        }
        if hy == 0x40000000 {
            return x * x;
        }
        if hy == 0x3fe00000 && hx >= 0 {
            return x.sqrt();
        }
    }
    let mut ax = x.abs();
    if lx == 0 && (ix == 0x7ff00000 || ix == 0 || ix == 0x3ff00000) {
        let mut z = if hy < 0 { 1.0 / ax } else { ax };
        if hx < 0 {
            if (ix - 0x3ff00000) | yisint == 0 {
                z = f64::NAN;
            } else if yisint == 1 {
                z = -z;
            }
        }
        return z;
    }
    let mut n = (hx as u32 >> 31) as i32 - 1;
    if n | yisint == 0 {
        return f64::NAN;
    }
    let s = if n | (yisint - 1) == 0 { -1.0 } else { 1.0 };
    // log2(x) as t1 + t2, t1 with its low word cleared.
    let (t1, t2);
    if iy > 0x41e00000 {
        if iy > 0x43f00000 {
            if ix <= 0x3fefffff {
                return if hy < 0 { f64::INFINITY } else { 0.0 };
            }
            return if hy > 0 { f64::INFINITY } else { 0.0 };
        }
        if ix < 0x3fefffff {
            return s * if hy < 0 { f64::INFINITY } else { 0.0 };
        }
        if ix > 0x3ff00000 {
            return s * if hy > 0 { f64::INFINITY } else { 0.0 };
        }
        let t = ax - 1.0;
        let w = t * t * (0.5 - t * (3.3333333333333331e-1 - t * 0.25));
        let u = 1.44269502162933349609 * t;
        let v = t * 1.92596299112661746887e-8 - w * std::f64::consts::LOG2_E;
        t1 = drop_low(u + v);
        t2 = v - (t1 - u);
    } else {
        n = 0;
        if ix < 0x00100000 {
            ax *= 9007199254740992.0;
            n -= 53;
            ix = high(ax);
        }
        n += (ix >> 20) - 0x3ff;
        let j = ix & 0x000fffff;
        ix = j | 0x3ff00000;
        let mut k = 0;
        if j > 0x3988e && j < 0xbb67a {
            k = 1;
        } else if j >= 0xbb67a {
            n += 1;
            ix -= 0x00100000;
        }
        ax = words(ix, low(ax));
        let (bp, dp_h, dp_l) = if k == 0 {
            (1.0, 0.0, 0.0)
        } else {
            (1.5, 5.84962487220764160156e-1, 1.35003920212974897128e-8)
        };
        let mut u = ax - bp;
        let mut v = 1.0 / (ax + bp);
        let ss = u * v;
        let s_h = drop_low(ss);
        let mut t_h = words(((ix >> 1) | 0x20000000) + 0x00080000 + (k << 18), 0);
        let mut t_l = ax - (t_h - bp);
        let s_l = v * (u - s_h * t_h - s_h * t_l);
        let mut s2 = ss * ss;
        let mut r = s2
            * s2
            * (5.99999999999994648725e-1
                + s2 * (4.28571428578550184252e-1
                    + s2 * (3.33333329818377432918e-1
                        + s2 * (2.72728123808534006489e-1
                            + s2 * (2.30660745775561754067e-1 + s2 * 2.06975017800338417784e-1)))));
        r += s_l * (s_h + ss);
        s2 = s_h * s_h;
        t_h = drop_low(3.0 + s2 + r);
        t_l = r - (t_h - 3.0 - s2);
        u = s_h * t_h;
        v = s_l * t_h + t_l * ss;
        let p_h = drop_low(u + v);
        let p_l = v - (p_h - u);
        let z_h = 9.61796700954437255859e-1 * p_h;
        let z_l = -7.02846165095275826516e-9 * p_h + p_l * 9.61796693925975554329e-1 + dp_l;
        let t = f64::from(n);
        t1 = drop_low(z_h + z_l + dp_h + t);
        t2 = z_l - (t1 - t - dp_h - z_h);
    }
    // y * log2(x) as p_h + p_l, then 2 to that.
    let y1 = drop_low(y);
    let p_l = (y - y1) * t1 + y * t2;
    let mut p_h = y1 * t1;
    let mut z = p_l + p_h;
    let j = high(z);
    let i = low(z);
    if j >= 0x40900000 {
        if (j - 0x40900000) as u32 | i != 0 || p_l + 8.0085662595372944372e-17 > z - p_h {
            return s * f64::INFINITY;
        }
    } else if j & 0x7fffffff >= 0x4090cc00
        && ((j as u32).wrapping_sub(0xc090cc00) | i != 0 || p_l <= z - p_h)
    {
        return s * 0.0;
    }
    let i = j & 0x7fffffff;
    let mut k = (i >> 20) - 0x3ff;
    n = 0;
    if i > 0x3fe00000 {
        n = j + (0x00100000 >> (k + 1));
        k = ((n & 0x7fffffff) >> 20) - 0x3ff;
        let t = words(n & !(0x000fffff >> k), 0);
        n = ((n & 0x000fffff) | 0x00100000) >> (20 - k);
        if j < 0 {
            n = -n;
        }
        p_h -= t;
    }
    let t = drop_low(p_l + p_h);
    let u = t * 6.93147182464599609375e-1;
    let v = (p_l - (t - p_h)) * std::f64::consts::LN_2 + t * -1.90465429995776804525e-9;
    z = u + v;
    let w = v - (z - u);
    let t = z * z;
    let t1 = z - t
        * (1.66666666666666019037e-1
            + t * (-2.77777777770155933842e-3
                + t * (6.61375632143793436117e-5
                    + t * (-1.65339022054652515390e-6 + t * 4.13813679705723846039e-8))));
    let r = (z * t1) / (t1 - 2.0) - (w + z * w);
    z = 1.0 - (r - z);
    let j = high(z).wrapping_add(n << 20);
    z = if j >> 20 <= 0 {
        scale(z, n)
    } else {
        words(j, low(z))
    };
    s * z
}

// ---------------------------------------------------------------------------
// The other twelve transcendentals, from FreeBSD's msun
// ---------------------------------------------------------------------------
//
// Copyright (C) 1993, 2004 by Sun Microsystems, Inc. All rights reserved.
// Permission to use, copy, modify, and distribute this software is freely
// granted, provided that this notice is preserved.
//
// Each is fdlibm's C, by way of the `libm` crate's transcription, and each has
// a twin in `runtime.js` that takes the same steps. Only IEEE arithmetic,
// `sqrt`, `floor` and word operations are used, so both give the same bits on
// every platform.

const TWO_54: f64 = 18014398509481984.0;
const TWO_24: f64 = 16777216.0;
const TWO_NEG_24: f64 = 5.9604644775390625e-8;
const PIO2_HI: f64 = 1.57079632679489655800e+00;
const PIO2_LO: f64 = 6.12323399573676603587e-17;

/// `math.cubeRoot` — FreeBSD's `s_cbrt.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_cube_root(x: f64) -> f64 {
    const B1: u32 = 715094163;
    const B2: u32 = 696219795;
    const P0: f64 = 1.87595182427177009643;
    const P1: f64 = -1.88497979543377169875;
    const P2: f64 = 1.621429720105354466140;
    const P3: f64 = -0.758397934778766047437;
    const P4: f64 = 0.145996192886612446982;
    let hx = high(x) as u32;
    let sign = hx & 0x80000000;
    let hx = hx ^ sign;
    if hx >= 0x7ff00000 {
        return x + x;
    }
    let mut t = if hx < 0x00100000 {
        if hx | low(x) == 0 {
            return x;
        }
        let t = x * TWO_54;
        words((sign | ((high(t) as u32 & 0x7fffffff) / 3 + B2)) as i32, 0)
    } else {
        words((sign | (hx / 3 + B1)) as i32, 0)
    };
    // 23 bits from a polynomial in t^3 / x, rounded away from zero to 23 bits.
    let r = (t * t) * (t / x);
    t *= (P0 + r * (P1 + r * P2)) + ((r * r) * r) * (P3 + r * P4);
    t = f64::from_bits((t.to_bits() + 0x80000000) & 0xffffffffc0000000);
    // One Newton step to 53 bits.
    let s = t * t;
    let r = x / s;
    let w = t + t;
    let r = (r - t) / (w + r);
    t + t * r
}

/// `math.exp` — fdlibm's `e_exp.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_exp(x: f64) -> f64 {
    const LN2_HI: f64 = 6.93147180369123816490e-01;
    const LN2_LO: f64 = 1.90821492927058770002e-10;
    const INV_LN2: f64 = 1.44269504088896338700e+00;
    let hx = high(x) & 0x7fffffff;
    let negative = x.is_sign_negative();
    if hx >= 0x4086232b {
        if x.is_nan() {
            return x;
        }
        if x > 709.782712893383973096 {
            return x * 8.98846567431158e307;
        }
        if x < -745.13321910194110842 {
            return 0.0;
        }
    }
    let (k, hi, lo) = if hx > 0x3fd62e42 {
        let k = if hx >= 0x3ff0a2b2 {
            (INV_LN2 * x + if negative { -0.5 } else { 0.5 }) as i32
        } else if negative {
            -1
        } else {
            1
        };
        let hi = x - f64::from(k) * LN2_HI;
        (k, hi, f64::from(k) * LN2_LO)
    } else if hx > 0x3e300000 {
        (0, x, 0.0)
    } else {
        return 1.0 + x;
    };
    let x = hi - lo;
    let xx = x * x;
    let c = x - xx
        * (1.66666666666666019037e-01
            + xx * (-2.77777777770155933842e-03
                + xx * (6.61375632143793436117e-05
                    + xx * (-1.65339022054652515390e-06 + xx * 4.13813679705723846039e-08))));
    let y = 1.0 + (x * c / (2.0 - c) - lo + hi);
    if k == 0 { y } else { scale(y, k) }
}

/// What the three logarithms share: `x` as `2^k * (1 + f)` with `1 + f` in
/// `[sqrt(2)/2, sqrt(2)]`, and `log(1 + f)` split as `f - hfsq + s * (hfsq + r)`.
/// `Err` is the answer itself, for zero, a negative, an infinity, `NaN` and one.
struct LogParts {
    k: f64,
    f: f64,
    hfsq: f64,
    s: f64,
    r: f64,
}

fn log_parts(x: f64) -> Result<LogParts, f64> {
    let mut x = x;
    let mut hx = high(x) as u32;
    let mut k: i32 = 0;
    if hx < 0x00100000 || hx >> 31 != 0 {
        if x == 0.0 {
            return Err(f64::NEG_INFINITY);
        }
        if hx >> 31 != 0 {
            return Err(f64::NAN);
        }
        k -= 54;
        x *= TWO_54;
        hx = high(x) as u32;
    } else if hx >= 0x7ff00000 {
        return Err(x);
    } else if hx == 0x3ff00000 && low(x) == 0 {
        return Err(0.0);
    }
    hx += 0x3ff00000 - 0x3fe6a09e;
    k += (hx >> 20) as i32 - 0x3ff;
    hx = (hx & 0x000fffff) + 0x3fe6a09e;
    let f = words(hx as i32, low(x)) - 1.0;
    let hfsq = 0.5 * f * f;
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w
        * (3.999999999940941908e-01
            + w * (2.222219843214978396e-01 + w * 1.531383769920937332e-01));
    let t2 = z
        * (6.666666666666735130e-01
            + w * (2.857142874366239149e-01
                + w * (1.818357216161805012e-01 + w * 1.479819860511658591e-01)));
    Ok(LogParts {
        k: f64::from(k),
        f,
        hfsq,
        s,
        r: t2 + t1,
    })
}

/// `math.ln` — fdlibm's `e_log.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_ln(x: f64) -> f64 {
    const LN2_HI: f64 = 6.93147180369123816490e-01;
    const LN2_LO: f64 = 1.90821492927058770002e-10;
    match log_parts(x) {
        Err(answer) => answer,
        Ok(LogParts { k, f, hfsq, s, r }) => s * (hfsq + r) + k * LN2_LO - hfsq + f + k * LN2_HI,
    }
}

/// `math.log10` — fdlibm's `e_log10.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_log10(x: f64) -> f64 {
    const IVLN10_HI: f64 = 4.34294481878168880939e-01;
    const IVLN10_LO: f64 = 2.50829467116452752298e-11;
    const LOG10_2_HI: f64 = 3.01029995663611771306e-01;
    const LOG10_2_LO: f64 = 3.69423907715893078616e-13;
    match log_parts(x) {
        Err(answer) => answer,
        Ok(LogParts { k, f, hfsq, s, r }) => {
            let hi = drop_low(f - hfsq);
            let lo = f - hi - hfsq + s * (hfsq + r);
            let val_hi = hi * IVLN10_HI;
            let y = k * LOG10_2_HI;
            let mut val_lo = k * LOG10_2_LO + (lo + hi) * IVLN10_LO + lo * IVLN10_HI;
            let w = y + val_hi;
            val_lo += (y - w) + val_hi;
            val_lo + w
        }
    }
}

/// `math.log2` — fdlibm's `e_log2.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_log2(x: f64) -> f64 {
    const IVLN2_HI: f64 = 1.44269504072144627571e+00;
    const IVLN2_LO: f64 = 1.67517131648865118353e-10;
    match log_parts(x) {
        Err(answer) => answer,
        Ok(LogParts { k, f, hfsq, s, r }) => {
            let hi = drop_low(f - hfsq);
            let lo = f - hi - hfsq + s * (hfsq + r);
            let val_hi = hi * IVLN2_HI;
            let mut val_lo = (lo + hi) * IVLN2_LO + lo * IVLN2_HI;
            let w = k + val_hi;
            val_lo += (k - w) + val_hi;
            val_lo + w
        }
    }
}

/// fdlibm's `__kernel_sin`: `sin(x + y)` for `|x| <= pi/4`, `y` the tail of
/// `x`, which `tail` says is zero when false.
fn kernel_sin(x: f64, y: f64, tail: bool) -> f64 {
    const S1: f64 = -1.66666666666666324348e-01;
    let z = x * x;
    let w = z * z;
    let r = 8.33333333332248946124e-03
        + z * (-1.98412698298579493134e-04 + z * 2.75573137070700676789e-06)
        + z * w * (-2.50507602534068634195e-08 + z * 1.58969099521155010221e-10);
    let v = z * x;
    if tail {
        x - ((z * (0.5 * y - v * r) - y) - v * S1)
    } else {
        x + v * (S1 + z * r)
    }
}

/// fdlibm's `__kernel_cos`: `cos(x + y)` for `|x| <= pi/4`.
fn kernel_cos(x: f64, y: f64) -> f64 {
    let z = x * x;
    let w = z * z;
    let r = z
        * (4.16666666666666019037e-02
            + z * (-1.38888888888741095749e-03 + z * 2.48015872894767294178e-05))
        + w * w
            * (-2.75573143513906633035e-07
                + z * (2.08757232129817482790e-09 + z * -1.13596475577881948265e-11));
    let hz = 0.5 * z;
    let w = 1.0 - hz;
    w + (((1.0 - w) - hz) + (z * r - x * y))
}

/// fdlibm's `__kernel_tan`: `tan(x + y)` for `|x| <= pi/4`, or `-1/tan` when
/// `odd`.
fn kernel_tan(x: f64, y: f64, odd: bool) -> f64 {
    const T: [f64; 13] = [
        3.33333333333334091986e-01,
        1.33333333333201242699e-01,
        5.39682539762260521377e-02,
        2.18694882948595424599e-02,
        8.86323982359930005737e-03,
        3.59207910759131235356e-03,
        1.45620945432529025516e-03,
        5.88041240820264096874e-04,
        2.46463134818469906812e-04,
        7.81794442939557092300e-05,
        7.14072491382608190305e-05,
        -1.85586374855275456654e-05,
        2.59073051863633712884e-05,
    ];
    const PIO4: f64 = 7.85398163397448278999e-01;
    const PIO4_LO: f64 = 3.06161699786838301793e-17;
    let (mut x, mut y) = (x, y);
    let negative = x.is_sign_negative();
    let big = high(x) & 0x7fffffff >= 0x3fe59428;
    if big {
        if negative {
            x = -x;
            y = -y;
        }
        x = (PIO4 - x) + (PIO4_LO - y);
        y = 0.0;
    }
    let z = x * x;
    let w = z * z;
    let r = T[1] + w * (T[3] + w * (T[5] + w * (T[7] + w * (T[9] + w * T[11]))));
    let v = z * (T[2] + w * (T[4] + w * (T[6] + w * (T[8] + w * (T[10] + w * T[12])))));
    let s = z * x;
    let r = y + z * (s * (r + v) + y) + s * T[0];
    let w = x + r;
    if big {
        let s = if odd { -1.0 } else { 1.0 };
        let v = s - 2.0 * (x + (r - w * w / (w + s)));
        return if negative { -v } else { v };
    }
    if !odd {
        return w;
    }
    // -1/(x + r) to under a unit in the last place.
    let w0 = drop_low(w);
    let v = r - (w0 - x);
    let a = -1.0 / w;
    let a0 = drop_low(a);
    a0 + a * (1.0 + a0 * w0 + a0 * v)
}

/// fdlibm's `__ieee754_rem_pio2`: `x` as `n * pi/2 + (y0 + y1)` with
/// `|y0 + y1| <= pi/4`, for a finite `x` past pi/4.
fn rem_pio2(x: f64) -> (i32, f64, f64) {
    const TO_INT: f64 = 6755399441055744.0;
    const INV_PIO2: f64 = 6.36619772367581382433e-01;
    const PIO2_1: f64 = 1.57079632673412561417e+00;
    const PIO2_1T: f64 = 6.07710050650619224932e-11;
    const PIO2_2: f64 = 6.07710050630396597660e-11;
    const PIO2_2T: f64 = 2.02226624879595063154e-21;
    const PIO2_3: f64 = 2.02226624871116645580e-21;
    const PIO2_3T: f64 = 8.47842766036889956997e-32;
    let negative = x.is_sign_negative();
    let ix = high(x) & 0x7fffffff;
    let medium = || {
        let f_n = x * INV_PIO2 + TO_INT - TO_INT;
        let n = f_n as i32;
        let mut r = x - f_n * PIO2_1;
        let mut w = f_n * PIO2_1T;
        let mut y0 = r - w;
        let ex = ix >> 20;
        if ex - ((high(y0) >> 20) & 0x7ff) > 16 {
            let t = r;
            w = f_n * PIO2_2;
            r = t - w;
            w = f_n * PIO2_2T - ((t - r) - w);
            y0 = r - w;
            if ex - ((high(y0) >> 20) & 0x7ff) > 49 {
                let t = r;
                w = f_n * PIO2_3;
                r = t - w;
                w = f_n * PIO2_3T - ((t - r) - w);
                y0 = r - w;
            }
        }
        (n, y0, (r - y0) - w)
    };
    // Below 9pi/4 and away from the multiples of pi/2 where it cancels, one
    // subtraction of n * pi/2 is enough.
    let near = |n: i32| {
        let m = f64::from(n);
        if negative {
            let z = x + m * PIO2_1;
            let y0 = z + m * PIO2_1T;
            (-n, y0, (z - y0) + m * PIO2_1T)
        } else {
            let z = x - m * PIO2_1;
            let y0 = z - m * PIO2_1T;
            (n, y0, (z - y0) - m * PIO2_1T)
        }
    };
    if ix <= 0x400f6a7a {
        if ix & 0xfffff == 0x921fb {
            return medium();
        }
        return near(if ix <= 0x4002d97c { 1 } else { 2 });
    }
    if ix <= 0x401c463b {
        if ix <= 0x4015fdbc {
            if ix == 0x4012d97c {
                return medium();
            }
            return near(3);
        }
        if ix == 0x401921fb {
            return medium();
        }
        return near(4);
    }
    if ix < 0x413921fb {
        return medium();
    }
    // The long reduction, on x's mantissa cut into three 24-bit pieces.
    let mut z = words((ix & 0xfffff) | ((0x3ff + 23) << 20), low(x));
    let mut tx = [0.0; 3];
    for t in tx.iter_mut().take(2) {
        *t = f64::from(z as i32);
        z = (z - *t) * TWO_24;
    }
    tx[2] = z;
    let mut nx = 3;
    while nx > 1 && tx[nx - 1] == 0.0 {
        nx -= 1;
    }
    let (n, y0, y1) = rem_pio2_large(&tx[..nx], (ix >> 20) - (0x3ff + 23));
    if negative {
        (-n, -y0, -y1)
    } else {
        (n, y0, y1)
    }
}

/// fdlibm's `__kernel_rem_pio2` at double precision: `x * 2^e0`, given as up
/// to three 24-bit pieces, reduced by pi/2 against 1584 bits of 2/pi.
fn rem_pio2_large(x: &[f64], e0: i32) -> (i32, f64, f64) {
    const IPIO2: [i32; 66] = [
        0xA2F983, 0x6E4E44, 0x1529FC, 0x2757D1, 0xF534DD, 0xC0DB62, 0x95993C, 0x439041, 0xFE5163,
        0xABDEBB, 0xC561B7, 0x246E3A, 0x424DD2, 0xE00649, 0x2EEA09, 0xD1921C, 0xFE1DEB, 0x1CB129,
        0xA73EE8, 0x8235F5, 0x2EBB44, 0x84E99C, 0x7026B4, 0x5F7E41, 0x3991D6, 0x398353, 0x39F49C,
        0x845F8B, 0xBDF928, 0x3B1FF8, 0x97FFDE, 0x05980F, 0xEF2F11, 0x8B5A0A, 0x6D1F6D, 0x367ECF,
        0x27CB09, 0xB74F46, 0x3F669E, 0x5FEA2D, 0x7527BA, 0xC7EBE5, 0xF17B3D, 0x0739F7, 0x8A5292,
        0xEA6BFB, 0x5FB11F, 0x8D5D08, 0x560330, 0x46FC7B, 0x6BABF0, 0xCFBC20, 0x9AF436, 0x1DA9E3,
        0x91615E, 0xE61B08, 0x659985, 0x5F14A0, 0x68408D, 0xFFD880, 0x4D7327, 0x310606, 0x1556CA,
        0x73A8C9, 0x60E27B, 0xC08C6B,
    ];
    const PIO2: [f64; 5] = [
        1.57079625129699707031e+00,
        7.54978941586159635335e-08,
        5.39030252995776476554e-15,
        3.28200341580791294123e-22,
        1.27065575308067607349e-29,
    ];
    const JK: usize = 4;
    let jx = x.len() - 1;
    let jv = ((e0 - 3) / 24).max(0);
    let mut q0 = e0 - 24 * (jv + 1);
    let jv = jv as usize;
    let mut f = [0.0; 20];
    let mut q = [0.0; 20];
    let mut iq = [0i32; 20];
    for (i, slot) in f.iter_mut().enumerate().take(jx + JK + 1) {
        *slot = match (jv + i).checked_sub(jx) {
            Some(j) => f64::from(IPIO2[j]),
            None => 0.0,
        };
    }
    let product = |f: &[f64; 20], i: usize| {
        (0..=jx)
            .map(|j| x[j] * f[jx + i - j])
            .fold(0.0, |a, b| a + b)
    };
    for (i, slot) in q.iter_mut().enumerate().take(JK + 1) {
        *slot = product(&f, i);
    }
    let mut jz = JK;
    let (mut z, mut n, mut ih);
    loop {
        // q[0..=jz] into 24-bit pieces, most significant last.
        z = q[jz];
        for (i, j) in (1..=jz).rev().enumerate() {
            let fw = f64::from((TWO_NEG_24 * z) as i32);
            iq[i] = (z - TWO_24 * fw) as i32;
            z = q[j - 1] + fw;
        }
        z = scale(z, q0);
        z -= 8.0 * (z * 0.125).floor();
        n = z as i32;
        z -= f64::from(n);
        ih = 0;
        if q0 > 0 {
            let i = iq[jz - 1] >> (24 - q0);
            n += i;
            iq[jz - 1] -= i << (24 - q0);
            ih = iq[jz - 1] >> (23 - q0);
        } else if q0 == 0 {
            ih = iq[jz - 1] >> 23;
        } else if z >= 0.5 {
            ih = 2;
        }
        if ih > 0 {
            n += 1;
            let mut carry = false;
            for piece in iq.iter_mut().take(jz) {
                if carry {
                    *piece = 0xffffff - *piece;
                } else if *piece != 0 {
                    carry = true;
                    *piece = 0x1000000 - *piece;
                }
            }
            if q0 == 1 {
                iq[jz - 1] &= 0x7fffff;
            } else if q0 == 2 {
                iq[jz - 1] &= 0x3fffff;
            }
            if ih == 2 {
                z = 1.0 - z;
                if carry {
                    z -= scale(1.0, q0);
                }
            }
        }
        // A zero fraction may be cancellation: take more terms of 2/pi.
        if z == 0.0 && iq[JK..jz].iter().all(|&p| p == 0) {
            let mut k = 1;
            while iq[JK - k] == 0 {
                k += 1;
            }
            for i in jz + 1..=jz + k {
                f[jx + i] = f64::from(IPIO2[jv + i]);
                q[i] = product(&f, i);
            }
            jz += k;
            continue;
        }
        break;
    }
    if z == 0.0 {
        jz -= 1;
        q0 -= 24;
        while iq[jz] == 0 {
            jz -= 1;
            q0 -= 24;
        }
    } else {
        z = scale(z, -q0);
        if z >= TWO_24 {
            let fw = f64::from((TWO_NEG_24 * z) as i32);
            iq[jz] = (z - TWO_24 * fw) as i32;
            jz += 1;
            q0 += 24;
            iq[jz] = fw as i32;
        } else {
            iq[jz] = z as i32;
        }
    }
    let mut fw = scale(1.0, q0);
    for i in (0..=jz).rev() {
        q[i] = fw * f64::from(iq[i]);
        fw *= TWO_NEG_24;
    }
    let mut fq = [0.0; 20];
    for i in (0..=jz).rev() {
        let mut fw = 0.0;
        for k in 0..=JK.min(jz - i) {
            fw += PIO2[k] * q[i + k];
        }
        fq[jz - i] = fw;
    }
    let mut fw = 0.0;
    for i in (0..=jz).rev() {
        fw += fq[i];
    }
    let y0 = if ih == 0 { fw } else { -fw };
    fw = fq[0] - fw;
    for piece in &fq[1..=jz] {
        fw += piece;
    }
    let y1 = if ih == 0 { fw } else { -fw };
    (n & 7, y0, y1)
}

/// `math.sin` — fdlibm's `s_sin.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_sin(x: f64) -> f64 {
    let ix = high(x) & 0x7fffffff;
    if ix <= 0x3fe921fb {
        if ix < 0x3e500000 {
            return x;
        }
        return kernel_sin(x, 0.0, false);
    }
    if ix >= 0x7ff00000 {
        return f64::NAN;
    }
    let (n, y0, y1) = rem_pio2(x);
    match n & 3 {
        0 => kernel_sin(y0, y1, true),
        1 => kernel_cos(y0, y1),
        2 => -kernel_sin(y0, y1, true),
        _ => -kernel_cos(y0, y1),
    }
}

/// `math.cos` — fdlibm's `s_cos.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_cos(x: f64) -> f64 {
    let ix = high(x) & 0x7fffffff;
    if ix <= 0x3fe921fb {
        if ix < 0x3e46a09e {
            return 1.0;
        }
        return kernel_cos(x, 0.0);
    }
    if ix >= 0x7ff00000 {
        return f64::NAN;
    }
    let (n, y0, y1) = rem_pio2(x);
    match n & 3 {
        0 => kernel_cos(y0, y1),
        1 => -kernel_sin(y0, y1, true),
        2 => -kernel_cos(y0, y1),
        _ => kernel_sin(y0, y1, true),
    }
}

/// `math.tan` — fdlibm's `s_tan.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_tan(x: f64) -> f64 {
    let ix = high(x) & 0x7fffffff;
    if ix <= 0x3fe921fb {
        if ix < 0x3e400000 {
            return x;
        }
        return kernel_tan(x, 0.0, false);
    }
    if ix >= 0x7ff00000 {
        return f64::NAN;
    }
    let (n, y0, y1) = rem_pio2(x);
    kernel_tan(y0, y1, n & 1 == 1)
}

/// The rational approximation `asin` and `acos` share.
fn asin_ratio(z: f64) -> f64 {
    let p = z
        * (1.66666666666666657415e-01
            + z * (-3.25565818622400915405e-01
                + z * (2.01212532134862925881e-01
                    + z * (-4.00555345006794114027e-02
                        + z * (7.91534994289814532176e-04 + z * 3.47933107596021167570e-05)))));
    let q = 1.0
        + z * (-2.40339491173441421878e+00
            + z * (2.02094576023350569471e+00
                + z * (-6.88283971605453293030e-01 + z * 7.70381505559019352791e-02)));
    p / q
}

/// `math.asin` — fdlibm's `e_asin.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_asin(x: f64) -> f64 {
    let ix = high(x) & 0x7fffffff;
    if ix >= 0x3ff00000 {
        if ix == 0x3ff00000 && low(x) == 0 {
            return x * PIO2_HI;
        }
        return f64::NAN;
    }
    if ix < 0x3fe00000 {
        if (0x00100000..0x3e500000).contains(&ix) {
            return x;
        }
        return x + x * asin_ratio(x * x);
    }
    let z = (1.0 - x.abs()) * 0.5;
    let s = z.sqrt();
    let r = asin_ratio(z);
    let y = if ix >= 0x3fef3333 {
        PIO2_HI - (2.0 * (s + s * r) - PIO2_LO)
    } else {
        let f = drop_low(s);
        let c = (z - f * f) / (s + f);
        0.5 * PIO2_HI - (2.0 * s * r - (PIO2_LO - 2.0 * c) - (0.5 * PIO2_HI - 2.0 * f))
    };
    if x.is_sign_negative() { -y } else { y }
}

/// `math.acos` — fdlibm's `e_acos.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_acos(x: f64) -> f64 {
    let ix = high(x) & 0x7fffffff;
    if ix >= 0x3ff00000 {
        if ix == 0x3ff00000 && low(x) == 0 {
            return if x.is_sign_negative() {
                2.0 * PIO2_HI
            } else {
                0.0
            };
        }
        return f64::NAN;
    }
    if ix < 0x3fe00000 {
        if ix <= 0x3c600000 {
            return PIO2_HI;
        }
        return PIO2_HI - (x - (PIO2_LO - x * asin_ratio(x * x)));
    }
    if x.is_sign_negative() {
        let z = (1.0 + x) * 0.5;
        let s = z.sqrt();
        let w = asin_ratio(z) * s - PIO2_LO;
        return 2.0 * (PIO2_HI - (s + w));
    }
    let z = (1.0 - x) * 0.5;
    let s = z.sqrt();
    let df = drop_low(s);
    let c = (z - df * df) / (s + df);
    let w = asin_ratio(z) * s + c;
    2.0 * (df + w)
}

/// `math.atan` — fdlibm's `s_atan.c`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_atan(x: f64) -> f64 {
    const ATAN_HI: [f64; 4] = [
        4.63647609000806093515e-01,
        7.85398163397448278999e-01,
        9.82793723247329054082e-01,
        1.57079632679489655800e+00,
    ];
    const ATAN_LO: [f64; 4] = [
        2.26987774529616870924e-17,
        3.06161699786838301793e-17,
        1.39033110312309984516e-17,
        6.12323399573676603587e-17,
    ];
    const AT: [f64; 11] = [
        3.33333333333329318027e-01,
        -1.99999999998764832476e-01,
        1.42857142725034663711e-01,
        -1.11111104054623557880e-01,
        9.09088713343650656196e-02,
        -7.69187620504482999495e-02,
        6.66107313738753120669e-02,
        -5.83357013379057348645e-02,
        4.97687799461593236017e-02,
        -3.65315727442169155270e-02,
        1.62858201153657823623e-02,
    ];
    let negative = x.is_sign_negative();
    let ix = high(x) & 0x7fffffff;
    if ix >= 0x44100000 {
        if x.is_nan() {
            return x;
        }
        return if negative { -ATAN_HI[3] } else { ATAN_HI[3] };
    }
    let (id, x) = if ix < 0x3fdc0000 {
        if ix < 0x3e400000 {
            return x;
        }
        (None, x)
    } else {
        let x = x.abs();
        if ix < 0x3fe60000 {
            (Some(0), (2.0 * x - 1.0) / (2.0 + x))
        } else if ix < 0x3ff30000 {
            (Some(1), (x - 1.0) / (x + 1.0))
        } else if ix < 0x40038000 {
            (Some(2), (x - 1.5) / (1.0 + 1.5 * x))
        } else {
            (Some(3), -1.0 / x)
        }
    };
    let z = x * x;
    let w = z * z;
    let s1 = z * (AT[0] + w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
    let s2 = w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
    let Some(id) = id else {
        return x - x * (s1 + s2);
    };
    let z = ATAN_HI[id] - (x * (s1 + s2) - ATAN_LO[id] - x);
    if negative { -z } else { z }
}

/// `math.atan2` — fdlibm's `e_atan2.c`, `y` first.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_math_atan2(y: f64, x: f64) -> f64 {
    const PI: f64 = 3.1415926535897931160E+00;
    const PI_LO: f64 = 1.2246467991473531772E-16;
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if x == 1.0 {
        return buri_rt_math_atan(y);
    }
    let (ix, iy) = (high(x) as u32 & 0x7fffffff, high(y) as u32 & 0x7fffffff);
    let (x_negative, y_negative) = (x.is_sign_negative(), y.is_sign_negative());
    let signed = |z: f64| if y_negative { -z } else { z };
    if y == 0.0 {
        return if x_negative { signed(PI) } else { y };
    }
    if x == 0.0 {
        return signed(PI / 2.0);
    }
    if ix == 0x7ff00000 {
        return signed(match (iy == 0x7ff00000, x_negative) {
            (true, false) => PI / 4.0,
            (true, true) => 3.0 * PI / 4.0,
            (false, false) => 0.0,
            (false, true) => PI,
        });
    }
    if ix + (64 << 20) < iy || iy == 0x7ff00000 {
        return signed(PI / 2.0);
    }
    let z = if x_negative && iy + (64 << 20) < ix {
        0.0
    } else {
        buri_rt_math_atan((y / x).abs())
    };
    signed(if x_negative { PI - (z - PI_LO) } else { z })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ties, at both signs — the whole reason `round` is written out rather
    /// than forwarded to `f64::round`.
    #[test]
    fn round_breaks_a_tie_toward_positive_infinity() {
        assert_eq!(buri_rt_math_round(0.5), 1.0);
        assert_eq!(buri_rt_math_round(1.5), 2.0);
        assert_eq!(buri_rt_math_round(-1.5), -1.0);
        assert_eq!(buri_rt_math_round(2.5), 3.0);
        // Rust's own `round` answers `-1.0` and `-2.0` for these two.
        assert_ne!(buri_rt_math_round(-0.5), (-0.5f64).round());
        assert_ne!(buri_rt_math_round(-1.5), (-1.5f64).round());
    }

    /// `-0` is not `0`: they print differently, so the sign has to survive.
    #[test]
    fn round_keeps_a_negative_zero() {
        assert!(buri_rt_math_round(-0.5).is_sign_negative());
        assert!(buri_rt_math_round(-0.4).is_sign_negative());
        assert!(buri_rt_math_round(-0.0).is_sign_negative());
        assert!(buri_rt_math_round(0.4).is_sign_positive());
    }

    #[test]
    fn the_non_finite_cases_pass_through() {
        assert!(buri_rt_math_round(f64::NAN).is_nan());
        assert_eq!(buri_rt_math_round(f64::INFINITY), f64::INFINITY);
        assert_eq!(buri_rt_math_is_nan(f64::NAN), 1);
        assert_eq!(buri_rt_math_is_infinite(f64::NAN), 0);
        assert_eq!(buri_rt_math_is_infinite(f64::NEG_INFINITY), 1);
        assert_eq!(buri_rt_math_is_finite(f64::INFINITY), 0);
        assert_eq!(buri_rt_math_is_finite(0.0), 1);
    }

    /// How many doubles lie between `a` and `b`, with the two zeros as one and
    /// two `NaN`s as equal.
    fn units_apart(a: f64, b: f64) -> u64 {
        if a.is_nan() && b.is_nan() {
            return 0;
        }
        let ordered = |x: f64| {
            let bits = x.to_bits() as i64;
            if bits < 0 { i64::MIN - bits } else { bits }
        };
        ordered(a).abs_diff(ordered(b))
    }

    /// Every port is within one unit in the last place of the platform libm,
    /// which is how the ports are known to be accurate and not only alike.
    /// Each function gets 150,000 doubles from anywhere (random bit patterns,
    /// so every exponent, the subnormals and the long reduction) and 150,000
    /// from the range where its answers are interesting.
    ///
    /// Apple's `tan` is the one exception: about one answer in a hundred is two
    /// or three units from fdlibm's, and at those it is Apple's that is off.
    /// [`tan_is_correctly_rounded_where_apples_is_not`] has four of them.
    /// glibc's `log10` is the other: it can be two units off, as in
    /// [`log10_is_correctly_rounded_where_glibcs_is_not`].
    #[test]
    fn each_transcendental_is_within_a_unit_of_libm() {
        type Pair = (
            &'static str,
            extern "C" fn(f64) -> f64,
            fn(f64) -> f64,
            f64,
            f64,
        );
        let unary: [Pair; 11] = [
            ("cubeRoot", buri_rt_math_cube_root, f64::cbrt, -1e3, 1e3),
            ("exp", buri_rt_math_exp, f64::exp, -746.0, 710.0),
            ("ln", buri_rt_math_ln, f64::ln, 0.0, 4.0),
            ("log10", buri_rt_math_log10, f64::log10, 0.0, 4.0),
            ("log2", buri_rt_math_log2, f64::log2, 0.0, 4.0),
            ("sin", buri_rt_math_sin, f64::sin, -1e4, 1e4),
            ("cos", buri_rt_math_cos, f64::cos, -1e4, 1e4),
            ("tan", buri_rt_math_tan, f64::tan, -1e4, 1e4),
            ("asin", buri_rt_math_asin, f64::asin, -1.0, 1.0),
            ("acos", buri_rt_math_acos, f64::acos, -1.0, 1.0),
            ("atan", buri_rt_math_atan, f64::atan, -20.0, 20.0),
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let uniform = |bits: u64, lo: f64, hi: f64| {
            lo + (hi - lo) * ((bits >> 11) as f64 / (1u64 << 53) as f64)
        };
        let samples = if cfg!(miri) { 64 } else { 300_000 };
        for (name, port, libm, lo, hi) in unary {
            for i in 0..samples {
                let x = if i % 2 == 0 {
                    f64::from_bits(next())
                } else {
                    uniform(next(), lo, hi)
                };
                let (ours, theirs) = (port(x), libm(x));
                let allowed = match name {
                    "tan" if cfg!(target_vendor = "apple") => 3,
                    "log10" if cfg!(target_env = "gnu") => 2,
                    _ => 1,
                };
                assert!(
                    units_apart(ours, theirs) <= allowed,
                    "{name}({x:e}) is {ours:e}, and libm says {theirs:e}"
                );
            }
        }
        for i in 0..samples {
            let (y, x) = if i % 2 == 0 {
                (f64::from_bits(next()), f64::from_bits(next()))
            } else {
                (uniform(next(), -10.0, 10.0), uniform(next(), -10.0, 10.0))
            };
            let (ours, theirs) = (buri_rt_math_atan2(y, x), y.atan2(x));
            assert!(
                units_apart(ours, theirs) <= 1,
                "atan2({y:e}, {x:e}) is {ours:e}, and libm says {theirs:e}"
            );
        }
    }

    /// The true values, from a 500-digit evaluation, at four points where
    /// Apple's `tan` is two or three units away.
    #[test]
    fn tan_is_correctly_rounded_where_apples_is_not() {
        assert_eq!(buri_rt_math_tan(14.986056979268252), -0.8804462500096637);
        assert_eq!(buri_rt_math_tan(9.072599915484729e211), 0.9564462199157994);
        assert_eq!(buri_rt_math_tan(-7.921934302366824e136), 1.3725177591503577);
        assert_eq!(
            buri_rt_math_tan(-1.1067375578619106e257),
            -0.9325269415002064
        );
    }

    /// The true value is 0.2453458182131024598…; glibc answers
    /// 0.24534581821310242, two units below.
    #[test]
    fn log10_is_correctly_rounded_where_glibcs_is_not() {
        assert_eq!(buri_rt_math_log10(1.759323963558689), 0.24534581821310247);
    }
}
