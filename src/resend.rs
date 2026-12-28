use anyhow::{Context, Error, Result, bail};
use std::fmt;
use std::str::FromStr;

use crate::fountain::{MAX_PACKETS, REPAIR_ID_WRAP};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResendCode {
    pub transfer_id: u32,
    pub symbol_size: u16,
    pub missing: u32,
    pub next_repair: u32,
}

impl fmt::Display for ResendCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08x}-{}-{}-{}", self.transfer_id, self.symbol_size, self.missing, self.next_repair)
    }
}

fn number(text: &str) -> Result<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        bail!("{text:?} is not a number");
    }
    text.parse().with_context(|| format!("{text} is too large"))
}

impl FromStr for ResendCode {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let parts: Vec<&str> = text.trim().split('-').collect();
        let [id, symbol_size, missing, next_repair] = parts[..] else {
            bail!("a resend code has four parts, like 9f3a21c4-832-45-0; copy it from the receiver");
        };
        if id.len() != 8 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("a resend code starts with 8 hexadecimal digits, got {id:?}");
        }
        let code = ResendCode {
            transfer_id: u32::from_str_radix(id, 16)?,
            symbol_size: u16::try_from(number(symbol_size)?).context("the packet size is too large")?,
            missing: number(missing)?,
            next_repair: number(next_repair)?,
        };
        if code.symbol_size == 0 || !(1..=MAX_PACKETS).contains(&(code.missing as u64)) || code.next_repair >= REPAIR_ID_WRAP {
            bail!("the resend code is out of range; copy it again from the receiver");
        }
        Ok(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_survives_being_written_down() {
        let code = ResendCode { transfer_id: 0x00F3_21C4, symbol_size: 832, missing: 45, next_repair: 16 };
        assert_eq!(code.to_string(), "00f321c4-832-45-16");
        assert_eq!(" 00F321C4-832-45-16\n".parse::<ResendCode>().unwrap(), code);
    }

    #[test]
    fn mistyped_codes_are_refused() {
        for text in [
            "",
            "00f321c4",
            "00f321c4-832-45",
            "00f321c4-832-45-16-1",
            "0f321c4-832-45-16",
            "+0f321c4-832-45-16",
            "00f321cg-832-45-16",
            "00f321c4-0-45-16",
            "00f321c4-65536-45-16",
            "00f321c4-832-0-16",
            "00f321c4-832-1048577-16",
            "00f321c4-832-+5-16",
            "00f321c4-832-45-8388608",
            "00f321c4-832-45-99999999999",
        ] {
            assert!(text.parse::<ResendCode>().is_err(), "{text}");
        }
    }
}
