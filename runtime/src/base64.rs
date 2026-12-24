//! Base64, as in RFC 4648.

pub struct Form {
    digits: &'static [u8; 64],
    is_padded: bool,
}

pub const STANDARD: Form = Form {
    digits: b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
    is_padded: true,
};

pub const URL: Form = Form {
    digits: b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
    is_padded: false,
};

const UNKNOWN: u8 = 255;

impl Form {
    pub fn encode(&self, data: &[u8]) -> String {
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for group in data.chunks(3) {
            let byte = |index: usize| u32::from(group.get(index).copied().unwrap_or(0));
            let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
            for index in 0..4 {
                if index <= group.len() {
                    out.push(self.digits[(bits >> (18 - 6 * index) & 63) as usize] as char);
                } else if self.is_padded {
                    out.push('=');
                }
            }
        }
        out
    }

    /// Each value has only one text, so another text with the same bytes gives `None`.
    pub fn decode(&self, text: &str) -> Option<Vec<u8>> {
        let mut digits = text.as_bytes();
        if self.is_padded {
            if !digits.len().is_multiple_of(4) {
                return None;
            }
            for _ in 0..2 {
                digits = digits.strip_suffix(b"=").unwrap_or(digits);
            }
        }
        let mut values = [UNKNOWN; 256];
        for (value, digit) in (0..).zip(self.digits) {
            values[usize::from(*digit)] = value;
        }
        let mut out = Vec::with_capacity(digits.len() / 4 * 3 + 2);
        for group in digits.chunks(4) {
            let mut bits = 0;
            for digit in group {
                let value = values[usize::from(*digit)];
                if value == UNKNOWN {
                    return None;
                }
                bits = bits << 6 | u32::from(value);
            }
            bits <<= 6 * (4 - group.len());
            let count = group.len() * 6 / 8;
            let bytes = &bits.to_be_bytes()[1..];
            if count == 0 || bytes[count..].iter().any(|byte| *byte != 0) {
                return None;
            }
            out.extend_from_slice(&bytes[..count]);
        }
        Some(out)
    }
}
