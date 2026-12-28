//! The plugin's stored password document: `<data_dir>/settings.json` holds
//! only the Base64 form, never the plaintext.
//!
//! The document is `{"schema_version":1,"encoded_password":"<base64>"|null}`.
//! A missing, unreadable, corrupt, differently versioned or invalid-base64
//! document reads as "no stored password" and is left untouched until the
//! next save. Saves go through a sibling temp file and a rename so a crash
//! never leaves a half-written document.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::codec;

/// The file name inside the plugin data directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// The schema version this build writes and reads.
pub const SCHEMA_VERSION: u32 = 1;

/// The sibling temp file a save writes before renaming over the document.
const TEMP_FILE: &str = "settings.json.tmp";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema_version: u32,
    encoded_password: Option<String>,
}

/// Reads the stored encoded password. Any missing, corrupt, unsupported or
/// invalid document yields `None`; the file on disk is never rewritten.
pub fn load(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join(SETTINGS_FILE)).ok()?;
    let document: Document = serde_json::from_str(&text).ok()?;
    if document.schema_version != SCHEMA_VERSION {
        return None;
    }
    let encoded = document.encoded_password?;
    if encoded.is_empty() || codec::decode(&encoded).is_none() {
        return None;
    }
    Some(encoded)
}

/// Writes the `encoded_password` document (or `null` to clear it) atomically.
/// The caller passes the encoded form only; the plaintext is never written.
pub fn save(dir: &Path, encoded_password: Option<&str>) -> Result<(), String> {
    let document = Document {
        schema_version: SCHEMA_VERSION,
        encoded_password: encoded_password.map(str::to_owned),
    };
    let text = serde_json::to_string(&document)
        .map_err(|err| format!("could not serialize the clipboard password document: {err}"))?;
    fs::create_dir_all(dir).map_err(|err| format!("could not prepare {}: {err}", dir.display()))?;
    let path = dir.join(SETTINGS_FILE);
    let temp = dir.join(TEMP_FILE);
    fs::write(&temp, text).map_err(|err| format!("could not write {}: {err}", temp.display()))?;
    fs::rename(&temp, &path).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("could not replace {}: {err}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::{Value, json};

    #[test]
    fn the_document_round_trips_with_the_exact_shape() {
        let dir = TempDir::new("settings-roundtrip");
        let encoded = codec::encode(":pat123");
        assert_eq!(encoded, "OnBhdDEyMw==");
        save(dir.path(), Some(&encoded)).unwrap();

        let raw = fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            value,
            json!({"schema_version": 1, "encoded_password": "OnBhdDEyMw=="})
        );
        assert_eq!(load(dir.path()).as_deref(), Some("OnBhdDEyMw=="));
        assert!(!dir.path().join(TEMP_FILE).exists());

        save(dir.path(), None).unwrap();
        let raw = fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            value,
            json!({"schema_version": 1, "encoded_password": null})
        );
        assert_eq!(load(dir.path()), None);
        assert!(!dir.path().join(TEMP_FILE).exists());
    }

    #[test]
    fn saving_replaces_the_previous_document_atomically() {
        let dir = TempDir::new("settings-atomic");
        let first = codec::encode("first");
        let second = codec::encode("second");
        save(dir.path(), Some(&first)).unwrap();
        save(dir.path(), Some(&second)).unwrap();

        assert_eq!(load(dir.path()).as_deref(), Some(second.as_str()));
        let mut entries: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec![SETTINGS_FILE.to_string()]);
        let raw = fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap();
        assert!(!raw.contains("first"));
        assert!(!raw.contains("second"));
    }

    #[test]
    fn a_document_holds_only_the_version_and_encoded_password() {
        let dir = TempDir::new("settings-only-encoded");
        let plain = "hunter2! hello warp-station";
        let encoded = codec::encode(plain);
        save(dir.path(), Some(&encoded)).unwrap();

        let raw = fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap();
        assert!(!raw.contains(plain));
        assert!(!raw.contains("hunter2"));
        let value: Value = serde_json::from_str(&raw).unwrap();
        let object = value.as_object().unwrap();
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["encoded_password", "schema_version"]);
        assert_eq!(object["encoded_password"].as_str(), Some(encoded.as_str()));
        assert_eq!(object["schema_version"], 1);
    }

    #[test]
    fn missing_corrupt_and_unsupported_documents_read_as_no_password() {
        let dir = TempDir::new("settings-absent");
        assert_eq!(load(dir.path()), None, "missing file");

        let path = dir.path().join(SETTINGS_FILE);
        let untouched = [
            "{ not json",
            "[]",
            r#"{"schema_version":2,"encoded_password":"YWJj"}"#,
            r#"{"encoded_password":"YWJj"}"#,
            r#"{"schema_version":1,"encoded_password":7}"#,
            r#"{"schema_version":1,"encoded_password":"not@base64!"}"#,
            r#"{"schema_version":1,"encoded_password":"/w=="}"#,
            r#"{"schema_version":1,"encoded_password":""}"#,
            r#"{"schema_version":1,"encoded_password":null}"#,
            r#"{"schema_version":1}"#,
            r#"{"schema_version":1,"encoded_password":"YWJj","extra":1}"#,
        ];
        for text in untouched {
            fs::write(&path, text).unwrap();
            assert_eq!(load(dir.path()), None, "{text}");
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                text,
                "a read leaves the document untouched"
            );
        }

        fs::write(&path, r#"{"schema_version":1,"encoded_password":"YWJj"}"#).unwrap();
        assert_eq!(load(dir.path()).as_deref(), Some("YWJj"));
    }

    #[test]
    fn invalid_utf8_base64_is_not_a_stored_password() {
        let dir = TempDir::new("settings-bad-utf8");
        let encoded = codec::encode_bytes(&[0xff, 0xfe]);
        let text = format!(r#"{{"schema_version":1,"encoded_password":"{encoded}"}}"#);
        fs::write(dir.path().join(SETTINGS_FILE), text).unwrap();
        assert_eq!(load(dir.path()), None);
    }
}
