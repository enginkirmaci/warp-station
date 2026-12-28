//! Line-level Formatter conversions: Base64 and case transforms.
//!
//! The Base64 alphabet, padding and decoder rules mirror the host's
//! `clipboard_password` codec. They are copied here because a plugin crate
//! carries only `serde`/`serde_json` and must not depend on the host binary.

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

/// Inverse of [`encode_bytes`]: `=` and ASCII whitespace are skipped, and any
/// other non-alphabet byte is an error naming the character.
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

/// The four Formatter operations, in screen order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Base64Encode,
    Base64Decode,
    SnakeCase,
    PascalCase,
}

impl Mode {
    /// The modes in the segmented control's order.
    pub const ALL: [Mode; 4] = [
        Mode::Base64Encode,
        Mode::Base64Decode,
        Mode::SnakeCase,
        Mode::PascalCase,
    ];

    /// The initial mode of a fresh plugin session.
    pub const DEFAULT: Mode = Mode::Base64Encode;

    /// The stable interaction id used by the `choices` block and `invoke`.
    pub fn id(self) -> &'static str {
        match self {
            Mode::Base64Encode => "mode-base64-encode",
            Mode::Base64Decode => "mode-base64-decode",
            Mode::SnakeCase => "mode-snake",
            Mode::PascalCase => "mode-pascal",
        }
    }

    /// The visible label of the mode.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Base64Encode => "Base64 Encode",
            Mode::Base64Decode => "Base64 Decode",
            Mode::SnakeCase => "Snake Case",
            Mode::PascalCase => "Pascal Case",
        }
    }

    /// Resolves a mode interaction id; anything else is not a mode click.
    pub fn from_id(id: &str) -> Option<Mode> {
        Self::ALL.into_iter().find(|mode| mode.id() == id)
    }

    /// Runs one line (each non-empty line converts separately; invalid
    /// Base64 names the line).
    pub fn run_line(self, input: &str) -> Result<String, String> {
        match self {
            Mode::Base64Encode => Ok(encode_bytes(input.as_bytes())),
            Mode::Base64Decode => decode_bytes(input.trim())
                .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
                .map_err(|_| format!("[Invalid Base64: {input}]")),
            Mode::SnakeCase => Ok(to_snake_case(input)),
            Mode::PascalCase => Ok(to_pascal_case(input)),
        }
    }

    /// Runs the mode over every non-empty line of `input`, joining the
    /// converted lines with newlines. The first failing line aborts the batch.
    pub fn run(self, input: &str) -> Result<String, String> {
        let lines: Vec<Result<String, String>> = input
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| self.run_line(line))
            .collect();
        if lines.is_empty() {
            return Err(String::new());
        }
        let mut out = Vec::with_capacity(lines.len());
        for line in lines {
            out.push(line?);
        }
        Ok(out.join("\n"))
    }
}

/// Uppercase starts a new word: an underscore is inserted before every
/// uppercase character except the first, spaces and hyphens become
/// underscores, and everything else is kept as it is.
fn to_snake_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    for (index, ch) in input.chars().enumerate() {
        if ch.is_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.extend(ch.to_lowercase());
        } else if ch == ' ' || ch == '-' {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Spaces, underscores and hyphens separate words; the first character of the
/// result and every character after a separator is uppercased, every other
/// character is lowercased.
fn to_pascal_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut capitalize = true;
    for ch in input.chars() {
        if ch == ' ' || ch == '_' || ch == '-' {
            capitalize = true;
        } else if capitalize {
            out.extend(ch.to_uppercase());
            capitalize = false;
        } else {
            out.extend(ch.to_lowercase());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encode_matches_known_vectors() {
        assert_eq!(encode_bytes(b""), "");
        assert_eq!(encode_bytes(b"a"), "YQ==");
        assert_eq!(encode_bytes(b"abc"), "YWJj");
        assert_eq!(encode_bytes(b":pat123"), "OnBhdDEyMw==");
        assert_eq!(
            encode_bytes(b"hello warp-station"),
            "aGVsbG8gd2FycC1zdGF0aW9u"
        );
        assert_eq!(encode_bytes("pä123 🎲".as_bytes()), "cMOkMTIzIPCfjrI=");
        // Raw bytes, including one that is not valid UTF-8.
        assert_eq!(encode_bytes(&[0xff]), "/w==");
        assert_eq!(encode_bytes(&[0x00, 0xff, 0x10]), "AP8Q");
        assert_eq!(encode_bytes(&[0xfb, 0xff]), "+/8=");
    }

    #[test]
    fn base64_decode_covers_padding_alphabet_and_raw_bytes() {
        for (encoded, bytes) in [
            ("", &b""[..]),
            ("YQ==", b"a"),
            ("YWI=", b"ab"),
            ("YWJj", b"abc"),
            ("OnBhdDEyMw==", b":pat123"),
            ("aGVsbG8gd2FycC1zdGF0aW9u", b"hello warp-station"),
            ("/w==", &[0xff][..]),
            ("AP8Q", &[0x00, 0xff, 0x10][..]),
            ("+/8=", &[0xfb, 0xff][..]),
        ] {
            assert_eq!(decode_bytes(encoded).as_deref(), Ok(bytes), "{encoded}");
        }
    }

    #[test]
    fn base64_decode_skips_equals_and_whitespace_and_rejects_other_bytes() {
        assert_eq!(decode_bytes(" YQ = = ").as_deref(), Ok(&b"a"[..]));
        assert_eq!(decode_bytes("YQ==\r\n").as_deref(), Ok(&b"a"[..]));
        assert_eq!(
            decode_bytes("aGVsbG8g\nd2FycA==").as_deref(),
            Ok(&b"hello warp"[..])
        );
        assert_eq!(
            decode_bytes("not@base64!"),
            Err("'@' is not a base64 character".into())
        );
        assert_eq!(
            decode_bytes("YQ==!"),
            Err("'!' is not a base64 character".into())
        );
    }

    #[test]
    fn base64_modes_round_trip_utf8_and_raw_bytes() {
        assert_eq!(
            Mode::Base64Encode.run_line("pä123 🎲").unwrap(),
            "cMOkMTIzIPCfjrI="
        );
        assert_eq!(
            Mode::Base64Decode.run_line("cMOkMTIzIPCfjrI=").unwrap(),
            "pä123 🎲"
        );

        // Invalid UTF-8 becomes the replacement character, not an error.
        assert_eq!(Mode::Base64Decode.run_line("/w==").unwrap(), "\u{FFFD}");
        assert_eq!(
            Mode::Base64Decode.run_line("+/8=").unwrap(),
            "\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn base64_decode_errors_name_the_original_untrimmed_line() {
        assert_eq!(
            Mode::Base64Decode.run_line("not@base64!").unwrap_err(),
            "[Invalid Base64: not@base64!]"
        );
        assert_eq!(
            Mode::Base64Decode.run_line("  not@base64!  ").unwrap_err(),
            "[Invalid Base64:   not@base64!  ]"
        );
    }

    #[test]
    fn snake_case_matches_the_old_conversion() {
        for (input, expected) in [
            ("DeviceIdentifier", "device_identifier"),
            ("already snake", "already_snake"),
            ("FooBar", "foo_bar"),
            ("foo-bar", "foo_bar"),
            ("ABC", "a_b_c"),
            ("Hello2World", "hello2_world"),
            ("foo__bar", "foo__bar"),
            ("URLParser", "u_r_l_parser"),
            ("Äpfel", "äpfel"),
            ("aÄ", "a_ä"),
            ("", ""),
        ] {
            assert_eq!(to_snake_case(input), expected, "{input:?}");
        }
    }

    #[test]
    fn pascal_case_matches_the_old_conversion() {
        for (input, expected) in [
            ("device_identifier", "DeviceIdentifier"),
            ("hello world", "HelloWorld"),
            ("foo-bar", "FooBar"),
            ("FooBar", "Foobar"),
            ("foo_bar-baz", "FooBarBaz"),
            ("  hello", "Hello"),
            ("foo__bar", "FooBar"),
            ("ABC", "Abc"),
            ("hello2world", "Hello2world"),
            ("äpfel", "Äpfel"),
            ("über_test", "ÜberTest"),
            ("", ""),
        ] {
            assert_eq!(to_pascal_case(input), expected, "{input:?}");
        }
    }

    #[test]
    fn mode_ids_and_labels_match_the_screen_contract() {
        let expected = [
            ("mode-base64-encode", "Base64 Encode"),
            ("mode-base64-decode", "Base64 Decode"),
            ("mode-snake", "Snake Case"),
            ("mode-pascal", "Pascal Case"),
        ];
        assert_eq!(Mode::DEFAULT, Mode::Base64Encode);
        for (mode, (id, label)) in Mode::ALL.into_iter().zip(expected) {
            assert_eq!(mode.id(), id);
            assert_eq!(mode.label(), label);
            assert_eq!(Mode::from_id(id), Some(mode));
        }
        assert_eq!(Mode::from_id("mode-unknown"), None);
    }

    #[test]
    fn run_converts_each_non_empty_line_and_skips_blank_lines() {
        assert_eq!(
            Mode::Base64Encode.run("a\n\n  \n b ").unwrap(),
            "YQ==\nIGIg"
        );
        assert_eq!(Mode::Base64Decode.run("YQ==\n\nYg==").unwrap(), "a\nb");
        assert_eq!(
            Mode::SnakeCase.run("fooBar\n\nBaz-Qux").unwrap(),
            "foo_bar\nbaz__qux"
        );
        assert_eq!(
            Mode::PascalCase.run("foo_bar\n\nbaz-qux").unwrap(),
            "FooBar\nBazQux"
        );
    }

    #[test]
    fn run_stops_at_the_first_invalid_line() {
        assert_eq!(
            Mode::Base64Decode
                .run("YQ==\nnot@base64!\nYg==")
                .unwrap_err(),
            "[Invalid Base64: not@base64!]"
        );
        assert_eq!(Mode::Base64Encode.run("  \n\t\n"), Err(String::new()));
    }
}
