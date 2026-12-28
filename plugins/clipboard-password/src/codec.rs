//! Clipboard Password storage codec: the settings file keeps the password as
//! standard padded Base64 over its UTF-8 bytes, and the plugin decodes it only
//! right before a clipboard write.
//!
//! This crate is standalone, so it owns its own copy of the alphabet and
//! padding rules (the same vectors as `warp-station-core`). Decoding is over
//! bytes, not text: `decode` is the strict inverse that also requires UTF-8.

/// The standard Base64 alphabet, padded.
const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 (standard alphabet, padded) over the input bytes.
pub fn encode_bytes(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let bytes = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let number = ((bytes[0] as u32) << 16) | ((bytes[1] as u32) << 8) | bytes[2] as u32;
        out.push(TABLE[(number >> 18) as usize & 63] as char);
        out.push(TABLE[(number >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(number >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[number as usize & 63] as char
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
/// character, while `=` padding and whitespace are skipped. The caller decides
/// whether invalid UTF-8 is acceptable; the password store refuses it.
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
    fn encode_matches_known_vectors() {
        assert_eq!(encode(""), "");
        assert_eq!(encode("a"), "YQ==");
        assert_eq!(encode("abc"), "YWJj");
        assert_eq!(encode(":pat123"), "OnBhdDEyMw==");
        assert_eq!(encode("hello warp-station"), "aGVsbG8gd2FycC1zdGF0aW9u");
        assert_eq!(encode_bytes(b""), "");
        assert_eq!(encode_bytes(b"a"), "YQ==");
        assert_eq!(encode_bytes(b"ab"), "YWI=");
        assert_eq!(encode_bytes(b"abc"), "YWJj");
    }

    #[test]
    fn encode_and_decode_round_trip_utf8() {
        for plain in ["", "a", "abc", ":pat123", "hello warp-station", "pä123 🎲"] {
            let encoded = encode(plain);
            assert_eq!(decode(&encoded).as_deref(), Some(plain), "{plain:?}");
        }
    }

    #[test]
    fn decode_skips_padding_and_whitespace() {
        assert_eq!(decode_bytes("YQ==").as_deref(), Ok(&b"a"[..]));
        assert_eq!(decode_bytes("YWI=").as_deref(), Ok(&b"ab"[..]));
        assert_eq!(decode_bytes("YWJj").as_deref(), Ok(&b"abc"[..]));
        assert_eq!(decode_bytes("").as_deref(), Ok(&b""[..]));
        assert_eq!(decode_bytes("=").as_deref(), Ok(&b""[..]));
        assert_eq!(
            decode_bytes("aGVsbG8g\nd2FycA==").as_deref(),
            Ok(&b"hello warp"[..])
        );
        assert_eq!(decode_bytes(" YWJj\t\r\n").as_deref(), Ok(&b"abc"[..]));
    }

    #[test]
    fn decode_covers_raw_non_utf8_bytes_and_invalid_input() {
        assert_eq!(decode_bytes("/w==").as_deref(), Ok(&[0xff][..]));
        assert_eq!(decode("/w=="), None, "bytes that are not UTF-8 are refused");
        assert_eq!(
            decode_bytes("not@base64!"),
            Err("'@' is not a base64 character".into())
        );
        assert_eq!(decode("not@base64!"), None);
        assert_eq!(decode("not base64"), None);
    }

    #[test]
    fn every_byte_round_trips_through_bytes() {
        let bytes: Vec<u8> = (0..=255).collect();
        let encoded = encode_bytes(&bytes);
        assert_eq!(decode_bytes(&encoded), Ok(bytes));
    }
}
