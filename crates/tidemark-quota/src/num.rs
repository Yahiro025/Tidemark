//! Numbers as the C# interpolations print them (`quota/num.go`,
//! `internal/core/json.go`'s `DotnetDouble`).
//!
//! `custom` reproduces .NET's custom numeric format: first take the value to 15
//! significant digits, then round that decimal half away from zero. `dotnet_double`
//! is `double.ToString()` on .NET Core 3.0 and later: shortest round-trip digits
//! in plain notation from 0.0001 up to (not including) 1E+15, else `d.dddE+XX`.

use std::fmt::Write as _;

/// .NET's custom format of `"0"` and up to `hashes` `"#"` decimals.
pub fn custom(v: f64, hashes: usize) -> String {
    if v.is_infinite() || v.is_nan() {
        return dotnet_double(v);
    }
    let neg = v < 0.0;
    // d.dddddddddddddde±x: 15 significant digits.
    let sci = format!("{:.14e}", v.abs());
    let (mant, exp_text) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp_text.parse().unwrap_or(0);
    let mut digits: Vec<u8> = Vec::with_capacity(15);
    for b in mant.bytes() {
        if b.is_ascii_digit() {
            digits.push(b - b'0');
        }
    }
    // The value is 0.d1d2d3… × 10^(exp+1): split it into integer and fraction digits.
    let point = exp + 1;
    let mut whole: Vec<u8> = Vec::new();
    let mut frac: Vec<u8> = Vec::new();
    if point > 0 {
        let take = (point as usize).min(digits.len());
        whole.extend_from_slice(&digits[..take]);
        while whole.len() < point as usize {
            whole.push(0);
        }
        if (point as usize) < digits.len() {
            frac.extend_from_slice(&digits[point as usize..]);
        }
    } else {
        frac.resize((-point) as usize, 0);
        frac.extend_from_slice(&digits);
    }
    let next = if hashes < frac.len() { frac[hashes] } else { 0 };
    while frac.len() < hashes {
        frac.push(0);
    }
    let mut kept = whole;
    kept.extend_from_slice(&frac[..hashes]);
    if next >= 5 {
        // Away from zero: carry through the kept digits.
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, 1);
                break;
            }
            i -= 1;
            if kept[i] == 9 {
                kept[i] = 0;
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let int_len = kept.len().saturating_sub(hashes);
    let to_text = |ds: &[u8]| -> String { ds.iter().map(|d| (b'0' + d) as char).collect() };
    let mut s = to_text(&kept[..int_len])
        .trim_start_matches('0')
        .to_string();
    if s.is_empty() {
        s.push('0');
    }
    let f = to_text(&kept[int_len..]);
    let f = f.trim_end_matches('0');
    if !f.is_empty() {
        s.push('.');
        s.push_str(f);
    }
    // .NET Core 3.0+ keeps the sign of a negative value that rounds to zero ("-0").
    if neg {
        s.insert(0, '-');
    }
    s
}

/// `double.ToString()` on .NET Core 3.0 and later, and what `Utf8JsonWriter`
/// writes.
pub fn dotnet_double(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-Infinity" } else { "Infinity" }.to_string();
    }
    // Shortest round-trip digits, in scientific notation.
    let sci = format!("{:e}", x.abs());
    let (mant, exp_text) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp_text.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    if !(-4..15).contains(&exp) {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let sign = if exp < 0 { '-' } else { '+' };
        let _ = write!(out, "E{sign}{:02}", exp.abs());
    } else if exp >= 0 {
        let int_len = (exp + 1) as usize;
        if digits.len() <= int_len {
            out.push_str(&digits);
            for _ in 0..(int_len - digits.len()) {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..int_len]);
            out.push('.');
            out.push_str(&digits[int_len..]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exp - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    }
    out
}

/// `math.RoundToEven`, for Codex's hour labels.
pub fn round_to_even(v: f64) -> f64 {
    v.round_ties_even()
}

/// `char.ToUpperInvariant(s[0]) + s[1..]`, on the first scalar value. A
/// non-BMP first scalar is returned unchanged, as the Go port does.
pub fn capital(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if first as u32 > 0xFFFF {
        return s.to_string();
    }
    // Go's unicode.ToUpper is the simple mapping: a scalar with no single-scalar
    // uppercase (ß) is left alone, where Rust's full mapping would expand it.
    let mut upper = first.to_uppercase();
    let mapped = match (upper.next(), upper.next()) {
        (Some(one), None) => one,
        _ => first,
    };
    let mut out = String::with_capacity(s.len());
    out.push(mapped);
    out.push_str(chars.as_str());
    out
}

/// `strconv.FormatFloat(v, 'f', -1, 64)`: the shortest decimal that reads back
/// the same, never in exponent form. Used for credit balances.
pub fn format_float_f(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-Infinity" } else { "Infinity" }.to_string();
    }
    let sci = format!("{:e}", v.abs());
    let (mant, exp_text) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp_text.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::new();
    if v < 0.0 {
        out.push('-');
    }
    if exp >= 0 {
        let int_len = (exp + 1) as usize;
        if digits.len() <= int_len {
            out.push_str(&digits);
            for _ in 0..(int_len - digits.len()) {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..int_len]);
            out.push('.');
            out.push_str(&digits[int_len..]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exp - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vectors from `quota/num_test.go`.
    #[test]
    fn custom_matches_go_vectors() {
        let cases: &[(f64, usize, &str)] = &[
            (37.5, 0, "38"),
            (36.5, 0, "37"),
            (12.0, 0, "12"),
            (0.4, 0, "0"),
            (99.5, 0, "100"),
            (21.0, 2, "21"),
            (50.0, 2, "50"),
            (10.5, 2, "10.5"),
            (2.675, 2, "2.68"),
            (0.125, 2, "0.13"),
            (33.4, 0, "33"),
            (1.005, 2, "1.01"),
            (0.0, 0, "0"),
            (123456.789, 2, "123456.79"),
            (0.004, 2, "0"),
            (0.005, 2, "0.01"),
            (9.999, 2, "10"),
            (-1.5, 0, "-2"),
        ];
        for (v, hashes, want) in cases {
            assert_eq!(&custom(*v, *hashes), want, "{v} with {hashes}");
        }
    }

    #[test]
    fn negative_zero_keeps_its_sign() {
        // A negative value that rounds to zero keeps the sign; a literal -0.0
        // is not "less than zero" in Go either, so it prints "0".
        assert_eq!(custom(-0.001, 2), "-0");
        assert_eq!(custom(-0.4, 0), "-0");
        assert_eq!(custom(-0.0, 0), "0");
    }

    /// Vectors from `internal/core/json_test.go`.
    #[test]
    fn dotnet_double_matches_go_vectors() {
        let a = 0.1_f64;
        let b = 0.2_f64;
        let cases: &[(f64, &str)] = &[
            (42.0, "42"),
            (3.37, "3.37"),
            (a + b, "0.30000000000000004"),
            (-1.5, "-1.5"),
            (100.0, "100"),
            (1e14, "100000000000000"),
            (1e15, "1E+15"),
            (1.2345678901234567e16, "1.2345678901234568E+16"),
            (0.0001, "0.0001"),
            (0.00001, "1E-05"),
            (1.5e-7, "1.5E-07"),
            (123456789012345.67, "123456789012345.67"),
            (-0.0, "-0"),
            (1e300, "1E+300"),
        ];
        for (v, want) in cases {
            assert_eq!(&dotnet_double(*v), want, "{v}");
        }
    }

    #[test]
    fn capital_uppercases_only_the_first_scalar() {
        assert_eq!(capital("pro"), "Pro");
        assert_eq!(capital(""), "");
        assert_eq!(capital("éclair"), "Éclair");
        assert_eq!(capital("😀x"), "😀x");
    }

    #[test]
    fn format_float_f_is_plain_notation() {
        assert_eq!(format_float_f(21.0), "21");
        assert_eq!(format_float_f(1.66), "1.66");
        assert_eq!(format_float_f(0.0), "0");
        assert_eq!(format_float_f(1e-7), "0.0000001");
        assert_eq!(format_float_f(1e21), "1000000000000000000000");
    }
}
