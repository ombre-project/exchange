// SPDX-License-Identifier: BSD-3-Clause
//! Amounts, addresses and times, as people read and write them. All arithmetic is exact.

use sha3::{Digest, Keccak256};
use swap_keys::EvmAddress;

/// How many digits an OMB amount has after the decimal point.
pub const OMB_DECIMALS: u8 = 9;

/// Reads an amount such as `12.5` in the smallest unit. `None` if it has more digits than the unit, or anything else in
/// it but digits and one point.
pub fn read_amount(text: &str, decimals: u8) -> Option<u128> {
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    let decimals = usize::from(decimals);
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit());
    if !digits(whole) || !digits(part) {
        return None;
    }
    let part = part.trim_end_matches('0');
    if part.len() > decimals {
        return None;
    }
    format!("{whole}{part:0<decimals$}").parse().ok()
}

/// Reads an OMB amount.
pub fn read_omb(text: &str) -> Option<u64> {
    read_amount(text, OMB_DECIMALS)?.try_into().ok()
}

/// Writes an amount without needless zeros.
pub fn show_amount(amount: u128, decimals: u8) -> String {
    let decimals = usize::from(decimals);
    let digits = format!("{amount:0>width$}", width = decimals + 1);
    let (whole, part) = digits.split_at(digits.len() - decimals);
    let part = part.trim_end_matches('0');
    if part.is_empty() {
        whole.into()
    } else {
        format!("{whole}.{part}")
    }
}

/// Writes an OMB amount with its unit.
pub fn show_omb(amount: u64) -> String {
    format!("{} OMB", show_amount(amount.into(), OMB_DECIMALS))
}

/// Writes an address of an EVM chain. Which letters are capitals follows from the address itself (EIP-55), so that
/// nearly every typing error can be noticed.
pub fn show_address(address: &EvmAddress) -> String {
    let digits: String = address.iter().map(|byte| format!("{byte:02x}")).collect();
    let hash = Keccak256::digest(digits.as_bytes());
    let capital = |i: usize| hash[i / 2] >> (4 * (1 - i % 2)) & 8 != 0;
    let mut text = String::from("0x");
    for (i, digit) in digits.chars().enumerate() {
        text.push(if capital(i) {
            digit.to_ascii_uppercase()
        } else {
            digit
        });
    }
    text
}

/// Reads an address of an EVM chain. Its capitals must be right. Without any, nobody can check it, but some programs
/// write addresses like that.
pub fn read_address(text: &str) -> Result<EvmAddress, String> {
    let digits = text.strip_prefix("0x").unwrap_or_default();
    if digits.len() != 40 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "{text} is no address: that is 0x and 40 digits or letters from a to f"
        ));
    }
    let mut address = [0; 20];
    for (byte, pair) in address.iter_mut().zip(digits.as_bytes().chunks(2)) {
        let pair = str::from_utf8(pair).unwrap_or_default();
        *byte = u8::from_str_radix(pair, 16).map_err(|error| error.to_string())?;
    }
    if digits.to_lowercase() != digits && show_address(&address) != text {
        return Err(format!(
            "{text} has a typing error: some of its capitals are wrong"
        ));
    }
    Ok(address)
}

/// Writes a time in seconds since 1970 as a date and a time of day, like `2027-01-03 10:00 UTC`.
pub fn show_time(time: u64) -> String {
    let (days, seconds) = (time / 86_400, time % 86_400);
    // http://howardhinnant.github.io/date_algorithms.html#civil_from_days: the years begin in March here, so that the
    // day that is not in every year is the last one.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    let year = era * 400 + year + next;
    let (hour, minute) = (seconds / 3600, seconds / 60 % 60);
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// Writes how long something takes, like `3 h 20 min`.
pub fn show_duration(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// Writes a moment in the future with the time that is left until then.
pub fn show_deadline(time: u64, now: u64) -> String {
    match time.checked_sub(now) {
        Some(left) => format!("{}, in {}", show_time(time), show_duration(left)),
        None => format!("{}, which has passed", show_time(time)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_exact() {
        for (text, decimals, expected) in [
            ("0", 6, 0),
            ("1", 6, 1_000_000),
            ("0.000001", 6, 1),
            ("12.5", 6, 12_500_000),
            ("12.500000000000", 6, 12_500_000),
            ("007", 0, 7),
            ("7.0", 0, 7),
            ("340282366920938463463.374607431768211455", 18, u128::MAX),
        ] {
            assert_eq!(read_amount(text, decimals), Some(expected), "{text}");
        }
        for wrong in [
            "",
            ".",
            "1.",
            ".5",
            "-1",
            "+1",
            "1e3",
            "1,5",
            "1.2.3",
            " 1",
            "1 ",
            "0x1",
            "0.0000001",
            "1_000",
            "\u{663}",
            "340282366920938463463374607431768211456",
        ] {
            assert_eq!(read_amount(wrong, 6), None, "{wrong}");
        }
        for (amount, decimals, expected) in [
            (0, 6, "0"),
            (1, 6, "0.000001"),
            (1_000_000, 6, "1"),
            (12_500_000, 6, "12.5"),
            (100, 0, "100"),
            (u128::MAX, 18, "340282366920938463463.374607431768211455"),
        ] {
            assert_eq!(show_amount(amount, decimals), expected);
            assert_eq!(read_amount(expected, decimals), Some(amount));
        }
        assert_eq!(read_omb("18446744073.709551615"), Some(u64::MAX));
        assert_eq!(read_omb("18446744073.709551616"), None);
        assert_eq!(show_omb(1_500_000_000), "1.5 OMB");
    }

    #[test]
    fn addresses_have_the_capitals_of_the_standard() {
        // The examples of EIP-55
        for text in [
            "0x52908400098527886E0F7030069857D2E4169EE7",
            "0x8617E340B3D01FA5F11F306F4090FD50E238070D",
            "0xde709f2102306220921060314715629080e2fb77",
            "0x27b1fdb04752bbc536007a920d24acb045561c26",
            "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
            "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
            "0xdbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB",
            "0xD1220A0cf47c7B9Be7A2E6BA89F429762e7b9aDb",
        ] {
            let address = read_address(text).unwrap();
            assert_eq!(show_address(&address), text);
            assert_eq!(read_address(&text.to_lowercase()), Ok(address));
        }
        for (wrong, why) in [
            ("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAeD", "typing error"),
            ("0x5AAEB6053F3E94C9B9A09F33669435E7EF1BEAED", "typing error"),
            ("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAe", "no address"),
            ("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAedd", "no address"),
            ("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAeg", "no address"),
            ("5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed", "no address"),
            ("0x", "no address"),
            ("", "no address"),
            ("0x+aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed", "no address"),
        ] {
            assert!(read_address(wrong).unwrap_err().contains(why), "{wrong}");
        }
    }

    #[test]
    fn times_are_those_of_the_calendar() {
        for (time, expected) in [
            (0, "1970-01-01 00:00 UTC"),
            (951_782_399, "2000-02-28 23:59 UTC"),
            (951_782_400, "2000-02-29 00:00 UTC"),
            (951_868_800, "2000-03-01 00:00 UTC"),
            (1_798_970_400, "2027-01-03 10:00 UTC"),
            (1_830_297_599, "2027-12-31 23:59 UTC"),
            (1_830_297_600, "2028-01-01 00:00 UTC"),
            (4_107_542_399, "2100-02-28 23:59 UTC"),
            (4_107_542_400, "2100-03-01 00:00 UTC"),
        ] {
            assert_eq!(show_time(time), expected);
        }
        assert_eq!(show_duration(59), "0 min");
        assert_eq!(show_duration(3 * 3600 + 20 * 60 + 59), "3 h 20 min");
        assert_eq!(
            show_deadline(1_798_970_400, 1_798_966_740),
            "2027-01-03 10:00 UTC, in 1 h 1 min"
        );
        assert_eq!(show_deadline(5, 6), "1970-01-01 00:00 UTC, which has passed");
    }
}
