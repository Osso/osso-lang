//! Exact arithmetic. A num that is an integer has the form of an int, so the conversion from int to
//! num does nothing.

use crate::divisor::{common_divisor, greatest_common_divisor, wide_common_divisor};
use crate::value::{Data, Ratio, Value};
use num_bigint::{BigInt, Sign};
use num_integer::Integer;
use num_traits::{One, Pow, Signed, ToPrimitive, Zero};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt::Display;

/// Numerator and denominator. The denominator is positive.
type Terms = (BigInt, BigInt);

/// A big int stays in its object, because a copy takes longer than most operations.
pub fn to_big(value: &Value) -> Cow<'_, BigInt> {
    if let Some(small) = value.as_small() {
        return Cow::Owned(small.into());
    }
    match (value.data(), value.as_wide()) {
        (Some(Data::Big(big)), _) => Cow::Borrowed(big),
        (_, Some(wide)) => Cow::Owned(wide.into()),
        _ => unreachable!("the type checker allows only an int here"),
    }
}

fn to_ratio(value: &Value) -> Terms {
    match value.data() {
        Some(Data::Ratio(Ratio::Small(a, b))) => ((*a).into(), (*b).into()),
        Some(Data::Ratio(Ratio::Big(terms))) => (**terms).clone(),
        _ => (to_big(value).into_owned(), BigInt::one()),
    }
}

/// Numerator and denominator when both fit in an `i64`. The product of two such numbers, and the sum
/// of two products, fit in an `i128`.
fn to_small_ratio(value: &Value) -> Option<(i128, i128)> {
    match (value.as_small(), value.data()) {
        (Some(small), _) => Some((small.into(), 1)),
        (_, Some(Data::Ratio(Ratio::Small(a, b)))) => Some(((*a).into(), (*b).into())),
        _ => None,
    }
}

fn small_ratios(left: &Value, right: &Value) -> Option<[(i128, i128); 2]> {
    Some([to_small_ratio(left)?, to_small_ratio(right)?])
}

pub(crate) const NANOS_PER_SECOND: i64 = 1_000_000_000;

/// Add the positive fractional part to signed Unix seconds or unsigned duration seconds.
pub(crate) fn seconds(whole: i128, nanos: i64) -> Value {
    if nanos == 0 {
        return Value::wide(whole);
    }
    let scale = i128::from(NANOS_PER_SECOND);
    from_small_ratio(whole * scale + i128::from(nanos), scale)
}

/// `from_ratio` without big numbers. The denominator is not zero.
fn from_small_ratio(numerator: i128, denominator: i128) -> Value {
    // Most fractions are here, and operations with 64 bits are much faster.
    if let (Ok(a), Ok(b @ 1..)) = (i64::try_from(numerator), i64::try_from(denominator)) {
        let common = common_divisor(a.unsigned_abs(), b.unsigned_abs()) as i64;
        let (a, b) = (a / common, b / common);
        return if b == 1 { Value::wide(a.into()) } else { small_ratio(a, b) };
    }
    let common = wide_common_divisor(numerator.unsigned_abs(), denominator.unsigned_abs());
    let common = common as i128 * denominator.signum();
    let (numerator, denominator) = (numerator / common, denominator / common);
    if denominator == 1 {
        return Value::wide(numerator);
    }
    match (i64::try_from(numerator), i64::try_from(denominator)) {
        (Ok(a), Ok(b)) => small_ratio(a, b),
        _ => big_ratio(numerator.into(), denominator.into()),
    }
}

fn small_ratio(numerator: i64, denominator: i64) -> Value {
    Value::object(Data::Ratio(Ratio::Small(numerator, denominator)))
}

fn big_ratio(numerator: BigInt, denominator: BigInt) -> Value {
    Value::object(Data::Ratio(Ratio::Big(Box::new((numerator, denominator)))))
}

/// The value in lowest terms. The denominator is not zero.
fn from_ratio(numerator: BigInt, denominator: BigInt) -> Value {
    from_lowest_terms(without_common_factor(numerator, denominator))
}

fn from_lowest_terms((numerator, denominator): Terms) -> Value {
    let (numerator, denominator) = if denominator.is_negative() {
        (-numerator, -denominator)
    } else {
        (numerator, denominator)
    };
    if denominator.is_one() {
        return Value::big(numerator);
    }
    match (numerator.to_i64(), denominator.to_i64()) {
        (Some(a), Some(b)) => small_ratio(a, b),
        _ => big_ratio(numerator, denominator),
    }
}

fn without_common_factor(left: BigInt, right: BigInt) -> Terms {
    let divisor = greatest_common_divisor(&left, &right);
    if divisor.is_one() { (left, right) } else { (left / &divisor, right / divisor) }
}

/// The product of two fractions in lowest terms, also in lowest terms. The common factors go
/// before the products, when the numbers are small. (Knuth, 4.5.1)
fn product((a, b): Terms, (c, d): Terms) -> Terms {
    let (a, d) = without_common_factor(a, d);
    let (c, b) = without_common_factor(c, b);
    (a * c, b * d)
}

/// The sum of two fractions in lowest terms, also in lowest terms.
fn sum((a, b): Terms, (c, d): Terms) -> Terms {
    let common = greatest_common_divisor(&b, &d);
    if common.is_one() {
        return (a * &d + c * &b, b * d);
    }
    let rest = b / &common;
    let numerator = a * (&d / &common) + c * &rest;
    // Only a factor of `common` can also be in the numerator.
    let divisor = greatest_common_divisor(&numerator, &common);
    if divisor.is_one() {
        (numerator, rest * d)
    } else {
        (numerator / &divisor, rest * (d / divisor))
    }
}

/// Both ints, when they fit in 128 bits.
fn wides(left: &Value, right: &Value) -> Option<(i128, i128)> {
    Some((left.as_wide()?, right.as_wide()?))
}

fn is_ratio(value: &Value) -> bool {
    matches!(value.data(), Some(Data::Ratio(_)))
}

/// Applies the operation for the form of the operands, which have the same type.
fn arithmetic(
    left: &Value,
    right: &Value,
    wide: impl Fn(i128, i128) -> Option<i128>,
    big: impl Fn(&BigInt, &BigInt) -> BigInt,
    small_ratio: impl Fn((i128, i128), (i128, i128)) -> (i128, i128),
    ratio: impl Fn(Terms, Terms) -> Terms,
    floats: impl Fn(f64, f64) -> f64,
) -> Value {
    if let Some((a, b)) = wides(left, right)
        && let Some(result) = wide(a, b)
    {
        return Value::wide(result);
    }
    if let (Some(a), Some(b)) = (left.as_float(), right.as_float()) {
        return Value::float(floats(a, b));
    }
    if is_ratio(left) || is_ratio(right) {
        if let Some([left, right]) = small_ratios(left, right) {
            let (numerator, denominator) = small_ratio(left, right);
            return from_small_ratio(numerator, denominator);
        }
        return from_lowest_terms(ratio(to_ratio(left), to_ratio(right)));
    }
    Value::big(big(&to_big(left), &to_big(right)))
}

pub fn add(left: &Value, right: &Value) -> Value {
    let small = |(a, b), (c, d)| if b == d { (a + c, b) } else { (a * d + c * b, b * d) };
    arithmetic(left, right, i128::checked_add, |a, b| a + b, small, sum, |a, b| a + b)
}

pub fn subtract(left: &Value, right: &Value) -> Value {
    let small = |(a, b), (c, d)| if b == d { (a - c, b) } else { (a * d - c * b, b * d) };
    let ratio = |left, (c, d): Terms| sum(left, (-c, d));
    arithmetic(left, right, i128::checked_sub, |a, b| a - b, small, ratio, |a, b| a - b)
}

pub fn multiply(left: &Value, right: &Value) -> Value {
    let small = |(a, b), (c, d)| (a * c, b * d);
    arithmetic(left, right, i128::checked_mul, |a, b| a * b, small, product, |a, b| a * b)
}

/// `/`: exact for int and num. `None` is a division by zero.
pub fn divide(left: &Value, right: &Value) -> Option<Value> {
    if let (Some(a), Some(b)) = (left.as_float(), right.as_float()) {
        return Some(Value::float(a / b));
    }
    if let Some([(a, b), (c, d)]) = small_ratios(left, right) {
        return (c != 0).then(|| from_small_ratio(a * d, b * c));
    }
    let (c, d) = to_ratio(right);
    (!c.is_zero()).then(|| from_lowest_terms(product(to_ratio(left), (d, c))))
}

/// The int quotient, rounded down.
pub fn floor_divide(left: &Value, right: &Value) -> Option<Value> {
    if let (Some(a), Some(b @ 1..)) = (left.as_small(), right.as_small()) {
        return Some(Value::int(a.div_euclid(b)));
    }
    if let Some((a, b @ 1..)) = wides(left, right) {
        return Some(Value::wide(a.div_euclid(b)));
    }
    let (a, b) = (to_big(left), to_big(right));
    (!b.is_zero()).then(|| Value::big(a.div_floor(&b)))
}

/// The floor quotient and its remainder. `None` is a division by zero.
pub fn div_rem(left: &Value, right: &Value) -> Option<(Value, Value)> {
    if let Some((a, b)) = wides(left, right)
        && let Some(quotient) = a.checked_div(b)
    {
        let remainder = a - quotient * b;
        let (quotient, remainder) = if remainder != 0 && (remainder < 0) != (b < 0) {
            (quotient - 1, remainder + b)
        } else {
            (quotient, remainder)
        };
        return Some((Value::wide(quotient), Value::wide(remainder)));
    }
    let divisor = to_big(right);
    (!divisor.is_zero()).then(|| {
        let (quotient, remainder) = to_big(left).div_mod_floor(&divisor);
        (Value::big(quotient), Value::big(remainder))
    })
}

/// `%`: the remainder of `floor_divide`, so it has the sign of the divisor. For a float it has the
/// sign of the dividend, as in IEEE 754 `fmod`.
pub fn remainder(left: &Value, right: &Value) -> Option<Value> {
    if let (Some(a), Some(b @ 1..)) = (left.as_small(), right.as_small()) {
        return Some(Value::int(a.rem_euclid(b)));
    }
    if let Some((a, b @ 1..)) = wides(left, right) {
        return Some(Value::wide(a.rem_euclid(b)));
    }
    if let (Some(a), Some(b)) = (left.as_float(), right.as_float()) {
        return Some(Value::float(a % b));
    }
    if !is_ratio(left) && !is_ratio(right) {
        let (a, b) = (to_big(left), to_big(right));
        return (!b.is_zero()).then(|| Value::big(a.mod_floor(&b)));
    }
    let ((a, b), (c, d)) = (to_ratio(left), to_ratio(right));
    let (left, right) = (a * &d, c * &b);
    (!right.is_zero()).then(|| from_ratio(left.mod_floor(&right), b * d))
}

pub fn negate(value: &Value) -> Value {
    match value.as_float() {
        Some(value) => Value::float(-value),
        None => subtract(&Value::int(0), value),
    }
}

/// `None` when a float is NaN.
pub fn compare(left: &Value, right: &Value) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (left.as_small(), right.as_small()) {
        return Some(a.cmp(&b));
    }
    if let Some((a, b)) = wides(left, right) {
        return Some(a.cmp(&b));
    }
    if let (Some(a), Some(b)) = (left.as_float(), right.as_float()) {
        return a.partial_cmp(&b);
    }
    if let Some([(a, b), (c, d)]) = small_ratios(left, right) {
        return Some((a * d).cmp(&(c * b)));
    }
    if !is_ratio(left) && !is_ratio(right) {
        return Some(to_big(left).cmp(&to_big(right)));
    }
    let ((a, b), (c, d)) = (to_ratio(left), to_ratio(right));
    Some((a * d).cmp(&(c * b)))
}

/// `None` for a negative exponent, or one that is too large for any memory.
pub fn power(base: &Value, exponent: &Value) -> Option<Value> {
    let exponent = u32::try_from(exponent.as_small()?).ok()?;
    if let Some(wide) = base.as_wide() {
        if let Some(result) = wide.checked_pow(exponent) {
            return Some(Value::wide(result));
        }
        if wide == 2 {
            return Some(Value::big(BigInt::one() << exponent));
        }
    }
    Some(Value::big(Pow::pow(&*to_big(base), exponent)))
}

/// A bit operation on two ints. A negative int is as in two's complement with endless ones, so the
/// result does not depend on a size.
fn bits(
    left: &Value,
    right: &Value,
    wide: impl Fn(i128, i128) -> i128,
    big: impl Fn(&BigInt, &BigInt) -> BigInt,
) -> Value {
    match wides(left, right) {
        Some((a, b)) => Value::wide(wide(a, b)),
        None => Value::big(big(&to_big(left), &to_big(right))),
    }
}

pub fn bit_and(left: &Value, right: &Value) -> Value {
    bits(left, right, |a, b| a & b, |a, b| a & b)
}

pub fn bit_or(left: &Value, right: &Value) -> Value {
    bits(left, right, |a, b| a | b, |a, b| a | b)
}

pub fn bit_xor(left: &Value, right: &Value) -> Value {
    bits(left, right, |a, b| a ^ b, |a, b| a ^ b)
}

/// `None` when `count` is negative or too large.
pub fn shift_left(value: &Value, count: &Value) -> Option<Value> {
    let count = u32::try_from(count.as_small()?).ok()?;
    if let Some(small) = value.as_small()
        && count < i64::BITS
        && (small << count) >> count == small
    {
        return Some(Value::int(small << count));
    }
    if let Some(wide) = value.as_wide()
        && count < i128::BITS
        && (wide << count) >> count == wide
    {
        return Some(Value::wide(wide << count));
    }
    Some(Value::big(&*to_big(value) << count))
}

/// Rounds down. `None` when `count` is negative or too large.
pub fn shift_right(value: &Value, count: &Value) -> Option<Value> {
    let count = u32::try_from(count.as_small()?).ok()?;
    Some(match value.as_wide() {
        Some(wide) => Value::wide(wide >> count.min(i128::BITS - 1)),
        None => Value::big(&*to_big(value) >> count),
    })
}

/// The bits of the absolute value.
pub fn bit_length(value: &Value) -> Value {
    let length = match value.as_wide() {
        Some(wide) => u64::from(wide.unsigned_abs().bit_width()),
        None => to_big(value).bits(),
    };
    Value::int(length as i64)
}

pub fn floor(value: &Value) -> Value {
    if let Some((numerator, denominator)) = to_small_ratio(value) {
        return Value::wide(numerator.div_euclid(denominator));
    }
    let (numerator, denominator) = to_ratio(value);
    Value::big(numerator.div_floor(&denominator))
}

pub fn ceil(value: &Value) -> Value {
    if let Some((numerator, denominator)) = to_small_ratio(value) {
        return Value::wide(-(-numerator).div_euclid(denominator));
    }
    let (numerator, denominator) = to_ratio(value);
    Value::big(numerator.div_ceil(&denominator))
}

/// The nearest integer; a half rounds away from zero.
pub fn round(value: &Value) -> Value {
    match to_small_ratio(value) {
        Some(terms) => Value::wide(round_ratio(terms)),
        None => Value::big(round_ratio(to_ratio(value))),
    }
}

fn round_ratio<T: Integer + Signed + Clone>((numerator, denominator): (T, T)) -> T {
    let twice = |value: T| value.clone() + value;
    let magnitude = (twice(numerator.abs()) + denominator.clone()).div_floor(&twice(denominator));
    if numerator.is_negative() { -magnitude } else { magnitude }
}

pub fn numerator(value: &Value) -> Value {
    match value.data() {
        Some(Data::Ratio(Ratio::Small(a, _))) => Value::wide((*a).into()),
        Some(Data::Ratio(Ratio::Big(terms))) => Value::big(terms.0.clone()),
        _ => value.clone(),
    }
}

pub fn denominator(value: &Value) -> Value {
    match value.data() {
        Some(Data::Ratio(Ratio::Small(_, b))) => Value::wide((*b).into()),
        Some(Data::Ratio(Ratio::Big(terms))) => Value::big(terms.1.clone()),
        _ => Value::wide(1),
    }
}

/// Two bits below the last place of the smallest float, 2^-1074, to round correctly.
const MAX_SHIFT: i64 = 1076;

/// The nearest float; a tie goes to the even one.
pub fn to_float(value: &Value) -> f64 {
    if let Some(small) = value.as_small() {
        return small as f64;
    }
    // One division of two exact floats gives the nearest float.
    if let Some((numerator, denominator)) = to_small_ratio(value)
        && numerator.abs().max(denominator) <= 1 << f64::MANTISSA_DIGITS
    {
        return numerator as f64 / denominator as f64;
    }
    let (numerator, denominator) = to_ratio(value);
    // The quotient gets 56 or 57 bits, or fewer when the result is below the normal floats.
    let shift = (56 + denominator.bits() as i64 - numerator.bits() as i64).min(MAX_SHIFT);
    let (top, bottom) = shift_ratio(numerator.abs(), denominator, shift);
    let (quotient, rest) = top.div_rem(&bottom);
    let magnitude = rounded_float(quotient, shift, !rest.is_zero());
    if numerator.is_negative() { -magnitude } else { magnitude }
}

/// Round the square root, not the radicand. Scaling the ratio by an even
/// number of bits leaves at least two rounding bits in the integer root.
pub(crate) fn sqrt_float(value: &Value) -> f64 {
    let (numerator, denominator) = to_ratio(value);
    match numerator.sign() {
        Sign::Minus => return f64::NAN,
        Sign::NoSign => return 0.0,
        Sign::Plus => {}
    }
    let bits = numerator.bits() as i64 - denominator.bits() as i64;
    let shift = (55 - bits.div_euclid(2)).min(MAX_SHIFT);
    let (top, bottom) = shift_ratio(numerator, denominator, 2 * shift);
    let (whole, rest) = top.div_rem(&bottom);
    let root = whole.sqrt();
    let truncated = !rest.is_zero() || &root * &root != whole;
    rounded_float(root, shift, truncated)
}

fn shift_ratio(top: BigInt, bottom: BigInt, shift: i64) -> Terms {
    if shift >= 0 { (top << shift, bottom) } else { (top, bottom << -shift) }
}

fn rounded_float(quotient: BigInt, shift: i64, truncated: bool) -> f64 {
    // The last bit records that something was cut off, so a tie is a real tie.
    let quotient = quotient.to_u64().expect("it has at most 57 bits") | u64::from(truncated);
    if shift == MAX_SHIFT && quotient < 1 << 55 {
        let rounds_up = quotient & 3 == 3 || quotient & 7 == 6;
        f64::from_bits((quotient >> 2) + u64::from(rounds_up))
    } else {
        scale(quotient as f64, -shift)
    }
}

/// ln(1 + x) - x without subtracting two nearly equal numbers near zero.
pub(crate) fn log1pmx(x: f64) -> f64 {
    if x == 0.0 {
        return 0.0;
    }
    if x == f64::INFINITY {
        return f64::NEG_INFINITY;
    }
    if !(-0.5..=1.0).contains(&x) {
        return x.ln_1p() - x;
    }
    // ln(1 + x) = 2 atanh(r), and 2r - x = -xr. Here |r| <= 1/3,
    // so successive terms in the remaining series shrink by at least 9.
    let r = x / (2.0 + x);
    let square = r * r;
    let mut power = square;
    let mut divisor = 3.0;
    let mut tail = 0.0;
    loop {
        let next = tail + power / divisor;
        if next == tail {
            return r * (2.0 * tail - x);
        }
        tail = next;
        power *= square;
        divisor += 2.0;
    }
}

pub(crate) fn hypot(x: f64, y: f64) -> f64 {
    // The host hypot can return NaN for infinity paired with a signaling NaN.
    if x.is_infinite() || y.is_infinite() {
        return f64::INFINITY;
    }
    x.hypot(y)
}

/// The signed fraction in [0.5, 1) in magnitude, and its binary exponent.
pub(crate) fn frexp(value: f64) -> (f64, i64) {
    if value == 0.0 || !value.is_finite() {
        return (value, 0);
    }
    // A shift by the number of fraction bits makes every subnormal normal.
    let shift = if value.is_subnormal() { 52 } else { 0 };
    let bits = scale(value, shift).to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i64;
    let fraction = (bits & !(0x7ff << 52)) | (1022 << 52);
    (f64::from_bits(fraction), exponent - 1022 - shift)
}

pub(crate) fn ldexp(value: f64, exponent: &Value) -> f64 {
    // Multiplication would quiet a signaling NaN and change its bits.
    if !value.is_finite() {
        return value;
    }
    // Even the smallest subnormal overflows after 2098 upward shifts. In the
    // other direction the largest finite value rounds to zero after 2099.
    let shift = match exponent.as_wide() {
        Some(n) => n.clamp(-2099, 2098) as i64,
        None if to_big(exponent).is_negative() => -2099,
        None => 2098,
    };
    scale(value, shift)
}

/// Leave at least 54 downward shifts for the final multiplication if we split
/// a negative exponent. Then any earlier subnormal can only round to zero.
fn scale(mut value: f64, mut exponent: i64) -> f64 {
    while exponent < -1022 {
        value *= 2f64.powi(-969);
        exponent += 969;
    }
    while exponent > 1023 {
        value *= 2f64.powi(1023);
        if !value.is_finite() {
            return value;
        }
        exponent -= 1023;
    }
    value * f64::from_bits(((exponent + 1023) as u64) << 52)
}

/// The exact value, or `None` for NaN and the infinities.
pub fn from_float(value: f64) -> Option<Value> {
    if !value.is_finite() {
        return None;
    }
    // Each integer below 2^62 fits in an i64.
    if value.fract() == 0.0 && value.abs() < 2f64.powi(62) {
        return Some(Value::int(value as i64));
    }
    let bits = value.to_bits();
    let raw_exponent = ((bits >> 52) & 0x7ff) as i64;
    let fraction = bits & ((1 << 52) - 1);
    let (mantissa, exponent) = if raw_exponent == 0 {
        (fraction, -1074)
    } else {
        (fraction | 1 << 52, raw_exponent - 1075)
    };
    let sign = if value.is_sign_negative() { Sign::Minus } else { Sign::Plus };
    let mantissa = BigInt::from_biguint(sign, mantissa.into());
    Some(if exponent >= 0 {
        Value::big(mantissa << exponent)
    } else {
        from_ratio(mantissa, BigInt::one() << -exponent)
    })
}

/// An exact decimal when there is one, otherwise a fraction.
pub fn show(value: &Value) -> String {
    if let Some(int) = value.as_small() {
        return int.to_string();
    }
    if let Some((numerator, denominator)) = to_small_ratio(value) {
        let Some(places) = decimal_places(denominator as u64) else {
            return format!("{numerator}/{denominator}");
        };
        if let Some(scaled) = scaled(numerator, places) {
            return decimal_text(&(scaled / denominator), places as usize);
        }
    }
    let (numerator, denominator) = to_ratio(value);
    if denominator.is_one() {
        return numerator.to_string();
    }
    let twos = denominator.trailing_zeros().expect("a positive denominator");
    let odd = &denominator >> twos;
    let Some(fives) = power_of_five(&odd) else {
        return format!("{numerator}/{denominator}");
    };
    // Supply the missing factors to make the denominator a power of ten.
    let digits = if twos > fives {
        numerator * BigInt::from(5).pow(twos - fives)
    } else {
        numerator << (fives - twos)
    };
    decimal_text(&digits, twos.max(fives) as usize)
}

/// `value * 10^places`, when twice of it and a small denominator still fit.
fn scaled(value: i128, places: u32) -> Option<i128> {
    let scaled = 10i128.checked_pow(places)?.checked_mul(value)?;
    (scaled.unsigned_abs() < 1 << 125).then_some(scaled)
}

/// The number of digits after the point, when the denominator has only the factors 2 and 5.
fn decimal_places(denominator: u64) -> Option<u32> {
    let twos = denominator.trailing_zeros();
    let mut odd = denominator >> twos;
    let mut fives = 0;
    while odd.is_multiple_of(5) {
        odd /= 5;
        fives += 1;
    }
    (odd == 1).then_some(twos.max(fives))
}

/// Return n only for 5^n. Its bit length puts n within 0.5 / log2(5) of the
/// estimate. Check the only candidate exactly instead of dividing n times.
fn power_of_five(odd: &BigInt) -> Option<u64> {
    let estimate = (odd.bits() as f64 - 0.5) / 5f64.log2();
    let n = estimate.round() as u64;
    // Reject other fractions by the low word before building a large power.
    if odd.iter_u32_digits().next()? != 5u32.wrapping_pow(n as u32) {
        return None;
    }
    (BigInt::from(5).pow(n) == *odd).then_some(n)
}

/// `digits` as a decimal with `places` digits after the point.
fn decimal_text(digits: &(impl Signed + Display), places: usize) -> String {
    let mut text = digits.abs().to_string();
    if places > 0 {
        if text.len() <= places {
            text.insert_str(0, &"0".repeat(places + 1 - text.len()));
        }
        text.insert(text.len() - places, '.');
    }
    if digits.is_negative() {
        text.insert(0, '-');
    }
    text
}

/// Rounded text with exactly `places` digits after the point.
pub fn fixed(value: &Value, places: u32) -> String {
    if let Some((numerator, denominator)) = to_small_ratio(value)
        && let Some(scaled) = scaled(numerator, places)
    {
        return decimal_text(&round_ratio((scaled, denominator)), places as usize);
    }
    let (numerator, denominator) = to_ratio(value);
    let digits = round_ratio((numerator * BigInt::from(10).pow(places), denominator));
    decimal_text(&digits, places as usize)
}

/// Puts the separator between groups of three digits before the point.
pub fn with_thousands(text: &str, separator: &str) -> String {
    let end = text.find('.').unwrap_or(text.len());
    let start = usize::from(text.starts_with('-'));
    let mut result = text[..start].to_string();
    for (index, digit) in text[start..end].char_indices() {
        if index > 0 && (end - start - index).is_multiple_of(3) {
            result.push_str(separator);
        }
        result.push(digit);
    }
    result + &text[end..]
}

pub fn parse_int(text: &str) -> Option<Value> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let valid = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    if !valid {
        return None;
    }
    text.parse().map(Value::int).ok().or_else(|| text.parse().ok().map(Value::big))
}

pub fn to_hex(value: &Value) -> String {
    match value.as_small() {
        Some(small) if small >= 0 => format!("{small:x}"),
        _ => format!("{:x}", &*to_big(value)),
    }
}

pub fn to_octal(value: &Value) -> String {
    format!("{:o}", &*to_big(value))
}

pub fn radix(value: &Value) -> Option<u32> {
    let base = value.as_small()?;
    (2..=36).contains(&base).then_some(base as u32)
}

pub fn parse_radix(text: &str, radix: u32) -> Option<Value> {
    match text.strip_prefix('-') {
        Some(digits) => Some(negate(&parse_digits(digits, radix)?)),
        None => parse_digits(text, radix),
    }
}

/// Reads digits of the base `radix`, without a sign.
pub fn parse_digits(text: &str, radix: u32) -> Option<Value> {
    let valid = !text.is_empty() && text.chars().all(|digit| digit.is_digit(radix));
    if !valid { None } else { BigInt::parse_bytes(text.as_bytes(), radix).map(Value::big) }
}

/// A larger exponent in a text would make a number with millions of digits.
pub const MAX_EXPONENT: u32 = 10_000;

/// The signed exponent of an exact decimal, after removing source separators.
pub fn parse_exponent(text: &str) -> Option<i32> {
    text.parse().ok().filter(|value: &i32| value.unsigned_abs() <= MAX_EXPONENT)
}

/// Reads `12`, `-0.5`, `1e-3` or `1/3`.
pub fn parse_num(text: &str) -> Option<Value> {
    if let Some((numerator, denominator)) = text.split_once('/') {
        let denominator = parse_int(denominator).filter(|value| !to_big(value).is_zero())?;
        return divide(&parse_int(numerator)?, &denominator);
    }
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, parse_exponent(exponent)?),
        None => (text, 0),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if number.contains('.') && !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if number.ends_with('.') {
        return None;
    }
    parse_int(whole)?;
    let digits = parse_int(&format!("{whole}{fraction}"))?;
    let exponent = exponent.checked_sub(i32::try_from(fraction.len()).ok()?)?;
    if let (Some(small), -18..=0) = (digits.as_small(), exponent) {
        return Some(from_small_ratio(small.into(), 10i128.pow(exponent.unsigned_abs())));
    }
    let digits = to_big(&digits).into_owned();
    let power = BigInt::from(10).pow(exponent.unsigned_abs());
    Some(if exponent >= 0 { Value::big(digits * power) } else { from_ratio(digits, power) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(text: &str) -> Value {
        parse_num(text).unwrap_or_else(|| panic!("{text} is not a num"))
    }

    #[test]
    fn timestamps_keep_nanoseconds_across_the_epoch_and_wide_seconds() {
        for (whole, nanos, expected) in [
            (-1, 999_999_999, "-0.000000001"),
            (1_700_000_000, 500_000_000, "1700000000.5"),
            (9_223_372_036, 854_775_809, "9223372036.854775809"),
            (i128::from(i64::MIN), 1, "-9223372036854775807.999999999"),
            (i128::from(u64::MAX), 0, "18446744073709551615"),
            (i128::from(u64::MAX), 1, "18446744073709551615.000000001"),
        ] {
            assert_eq!(show(&seconds(whole, nanos)), expected);
        }
    }

    #[test]
    fn arithmetic_is_exact() {
        assert_eq!(show(&add(&num("0.1"), &num("0.2"))), "0.3");
        assert_eq!(show(&divide(&num("1"), &num("3")).unwrap()), "1/3");
        assert_eq!(show(&add(&num("1/3"), &num("1/6"))), "0.5");
        assert_eq!(show(&multiply(&num("-2/3"), &num("3/2"))), "-1");
        assert!(multiply(&num("1/3"), &num("3")).is_small(), "an integer num has the int form");
        assert!(divide(&num("1"), &num("0")).is_none());
    }

    #[test]
    fn small_and_big_fractions_agree() {
        let largest = i64::MAX.to_string();
        let smallest = i64::MIN.to_string();
        let texts = [
            "0",
            "7",
            "-3",
            "0.5",
            "-2/3",
            "1/9223372036854775807",
            "123456789.123456789",
            "9223372036854775807/2",
            "-9223372036854775807/9223372036854775806",
            &largest,
            &smallest,
            "-9223372036854775808/3",
            "1/9223372036854775808",
            "-0.0000000000000000000001",
            "1180591620717411303424/3486784401",
            "-3486784401/1180591620717411303424",
            "12157665459056928801/2361183241434822606848",
        ];
        let big = |(a, b): Terms| from_ratio(a, b);
        for left in texts.map(num) {
            for right in texts.map(num) {
                let ((a, b), (c, d)) = (to_ratio(&left), to_ratio(&right));
                assert!(add(&left, &right) == big((&a * &d + &c * &b, &b * &d)));
                assert!(subtract(&left, &right) == big((&a * &d - &c * &b, &b * &d)));
                assert!(multiply(&left, &right) == big((&a * &c, &b * &d)));
                assert_eq!(compare(&left, &right), Some((&a * &d).cmp(&(&c * &b))));
                let quotient = (!c.is_zero()).then(|| big((&a * &d, &b * &c)));
                assert!(divide(&left, &right) == quotient);
            }
        }
    }

    #[test]
    fn a_fraction_has_two_parts_in_all_forms() {
        let huge = "1267650600228229401496703205376";
        for (text, above, below) in [
            ("-7", "-7", "1"),
            ("-6/8", "-3", "4"),
            (huge, huge, "1"),
            (&format!("1/{huge}"), "1", huge),
            (&format!("-{huge}/3"), &format!("-{huge}"), "3"),
        ] {
            let value = num(text);
            assert!(numerator(&value) == num(above) && denominator(&value) == num(below), "{text}");
        }
    }

    #[test]
    fn rounding_and_texts_of_small_fractions() {
        let largest = i64::MAX;
        for (text, results) in [
            ("7/2", ["3", "4", "4", "3.50", "3.5"]),
            ("-7/2", ["-4", "-3", "-4", "-3.50", "-3.5"]),
            ("-1/3", ["-1", "0", "0", "-0.33", "-1/3"]),
            ("1/200", ["0", "1", "0", "0.01", "0.005"]),
            ("-1/200", ["-1", "0", "0", "-0.01", "-0.005"]),
            ("-1/1000", ["-1", "0", "0", "0.00", "-0.001"]),
            (
                &format!("{largest}/2"),
                [
                    "4611686018427387903",
                    "4611686018427387904",
                    "4611686018427387904",
                    "4611686018427387903.50",
                    "4611686018427387903.5",
                ],
            ),
        ] {
            let value = num(text);
            let found = [
                show(&floor(&value)),
                show(&ceil(&value)),
                show(&round(&value)),
                fixed(&value, 2),
                show(&value),
            ];
            assert_eq!(found, results, "{text}");
        }
        // These need more than 128 bits on the way.
        let tiny = divide(&num("1"), &Value::int(1 << 61)).unwrap();
        assert!(parse_num(&show(&tiny)).unwrap() == tiny);
        assert_eq!(fixed(&num("1/3"), 50), format!("0.{}", "3".repeat(50)));
        assert_eq!(fixed(&num("2/3"), 36), format!("0.{}7", "6".repeat(35)));
        assert_eq!(to_float(&num("-1/3")), -1.0 / 3.0);
    }

    #[test]
    fn ints_grow_and_shrink() {
        let big = add(&Value::int(i64::MAX >> 1), &Value::int(1));
        assert_eq!(show(&big), "4611686018427387904");
        assert!(subtract(&big, &Value::int(1)).is_small());
        assert_eq!(
            show(&power(&Value::int(2), &Value::int(100)).unwrap()),
            "1267650600228229401496703205376"
        );
        assert_eq!(show(&negate(&Value::int(i64::MIN >> 1))), "4611686018427387904");
    }

    #[test]
    fn division_rounds_down_and_the_remainder_fits() {
        for a in -7..=7 {
            for b in [-3, -2, 2, 3] {
                let (left, right) = (Value::int(a), Value::int(b));
                let quotient = floor_divide(&left, &right).unwrap();
                let rest = remainder(&left, &right).unwrap();
                assert_eq!(quotient.as_small().unwrap(), (a as f64 / b as f64).floor() as i64);
                assert!(add(&multiply(&quotient, &right), &rest) == left);
            }
        }
        assert_eq!(show(&remainder(&num("7.5"), &num("2")).unwrap()), "1.5");
        for (a, b, rest) in [
            ("1180591620717411303429", "1180591620717411303424", "5"),
            ("-1180591620717411303429", "1180591620717411303424", "1180591620717411303419"),
            ("7", "-1180591620717411303424", "-1180591620717411303417"),
            ("1180591620717411303424", "-3", "-2"),
        ] {
            assert_eq!(show(&remainder(&num(a), &num(b)).unwrap()), rest);
        }
        assert!(remainder(&num("1180591620717411303424"), &Value::int(0)).is_none());
    }

    #[test]
    fn rounding_and_fixed_text() {
        assert_eq!(fixed(&num("2/3"), 2), "0.67");
        assert_eq!(fixed(&num("-0.005"), 2), "-0.01");
        assert_eq!(fixed(&num("5"), 2), "5.00");
        assert_eq!(fixed(&num("2.5"), 0), "3");
        assert_eq!(show(&round(&num("-2.5"))), "-3");
        assert_eq!(
            (show(&floor(&num("-0.5"))), show(&ceil(&num("-0.5")))),
            ("-1".into(), "0".into())
        );
    }

    #[test]
    fn long_decimal_text() {
        assert_eq!(show(&num("1e-10000")), format!("0.{}1", "0".repeat(9999)));
        let twos = BigInt::one() << 100usize;
        let fives = BigInt::from(5).pow(100u32);
        assert_eq!(show(&num(&format!("-1/{twos}"))), format!("-0.{fives:0>100}"));
        assert_eq!(show(&num(&format!("1/{fives}"))), format!("0.{twos:0>100}"));
        for offset in [2, 1u64 << 32] {
            let fraction = format!("1/{}", &fives + offset);
            assert_eq!(show(&num(&fraction)), fraction);
        }
    }

    #[test]
    fn text_reads_back() {
        for text in ["0", "-12", "0.001", "-1/3", "123456789012345678901234567890.5"] {
            assert_eq!(show(&num(text)), text);
        }
        assert_eq!(show(&num("1.5e3")), "1500");
        assert_eq!(show(&num("25e-1")), "2.5");
        for text in ["", "-", "1.", ".5", "1/0", "1/", "a", "1.-5", "+1", "1e", "--1"] {
            assert!(parse_num(text).is_none(), "{text}");
        }
    }

    #[test]
    fn floats_convert_with_one_rounding() {
        let cases = [
            "0.1",
            "1/3",
            "2.5",
            "123456789.123456789",
            "1e300",
            "1e-300",
            "4.9e-324",
            "2.2250738585072011e-308",
            "9007199254740993",
        ];
        for text in cases {
            let expected: f64 = match text.split_once('/') {
                Some(_) => 1.0 / 3.0,
                None => text.parse().unwrap(),
            };
            assert_eq!(to_float(&num(text)).to_bits(), expected.to_bits(), "{text}");
        }
        assert_eq!(to_float(&num("-0.1")), -0.1);
        assert_eq!(show(&from_float(0.5).unwrap()), "0.5");
        for value in [0.1, 5e-324, f64::MAX, -1.5] {
            assert_eq!(to_float(&from_float(value).unwrap()), value);
        }
        assert!(from_float(f64::NAN).is_none());
    }

    #[test]
    fn comparison_spans_the_forms() {
        assert_eq!(compare(&num("1/3"), &num("0.333")), Some(Ordering::Greater));
        assert_eq!(compare(&num("1"), &num("3/2")), Some(Ordering::Less));
        assert_eq!(compare(&Value::float(f64::NAN), &Value::float(1.0)), None);
    }
}
