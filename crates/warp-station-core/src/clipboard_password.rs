//! Clipboard Password storage codec: the settings file keeps the password as
//! Base64 over UTF-8 — the exact legacy shape — and the hotkey and
//! drawer decode it right before the clipboard write.
//!
//! This module owns the crate's one Base64 implementation. Azure's Basic auth
//! header, the Formatter page and the password store all call it; a copy per
//! feature is how an alphabet or a padding rule drifts out of agreement.

/// The standard Base64 alphabet, padded.
const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 (standard alphabet, padded) over the input bytes.
pub fn encode_bytes(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// [`encode_bytes`] over a string's UTF-8 bytes.
pub fn encode(plain: &str) -> String {
    encode_bytes(plain.as_bytes())
}

/// Inverse of [`encode_bytes`]: any non-base64 byte is an error naming the
/// character, `=` and whitespace are skipped. The caller decides whether
/// invalid UTF-8 is acceptable (the password store refuses, the Formatter page
/// draws replacement characters).
pub fn decode_bytes(stored: &str) -> Result<Vec<u8>, String> {
    let value_of =
        |c: u8| -> Option<u32> { TABLE.iter().position(|&t| t == c).map(|ix| ix as u32) };
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for &c in stored.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        let Some(value) = value_of(c) else {
            return Err(format!("'{}' is not a base64 character", c as char));
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Ok(out)
}

/// Inverse of [`encode`]; `None` on any non-base64 byte or invalid UTF-8.
pub fn decode(stored: &str) -> Option<String> {
    String::from_utf8(decode_bytes(stored).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for plain in ["s3cret", "pä123 🎲", ""] {
            assert_eq!(decode(&encode(plain)).as_deref(), Some(plain));
        }
        assert_eq!(encode("hello warp-station"), "aGVsbG8gd2FycC1zdGF0aW9u");
        assert_eq!(decode("not@base64!"), None);
    }

    /// The known vectors the Basic auth header and the Formatter page depend
    /// on: the alphabet, the padding, and the empty input.
    #[test]
    fn encode_matches_known_vectors() {
        assert_eq!(encode_bytes(b":"), "Og==");
        assert_eq!(encode_bytes(b":pat123"), "OnBhdDEyMw==");
        assert_eq!(encode_bytes(b"abc"), "YWJj");
        assert_eq!(encode_bytes(b"a"), "YQ==");
        assert_eq!(encode_bytes(b""), "");
    }

    /// Every multiple of three that changes the padding case, and a byte
    /// sequence that is not UTF-8: the decode is over bytes, not text.
    #[test]
    fn decode_covers_the_padding_and_raw_bytes() {
        for (encoded, bytes) in [
            ("YQ==", &b"a"[..]),
            ("YWI=", b"ab"),
            ("YWJj", b"abc"),
            ("", b""),
            ("/w==", &[0xff][..]),
        ] {
            assert_eq!(decode_bytes(encoded).as_deref(), Ok(bytes));
        }
        // '=' and whitespace are skipped, so a wrapped form still decodes
        assert_eq!(
            decode_bytes("aGVsbG8g\nd2FycA==").as_deref(),
            Ok(&b"hello warp"[..])
        );
        assert_eq!(
            decode_bytes("not@base64!"),
            Err("'@' is not a base64 character".into())
        );
    }
}
