//! Versioned JSON documents owned by the plugin inside its data directory.
//!
//! Every file carries a top-level `schema_version` next to its body. A
//! missing, unreadable, corrupt or unsupported document reads as absent: the
//! caller falls back to clean defaults and leaves the file alone until its own
//! next save. Writes go through a sibling temp file and a rename so a crash
//! never leaves a half-written document.

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

/// The schema version this build writes and reads.
pub const SCHEMA_VERSION: u32 = 1;

/// The reserved top-level key carrying the document version.
const VERSION_KEY: &str = "schema_version";

/// Reads a versioned JSON object. Missing, unreadable, corrupt or unsupported
/// documents yield `None`; the file on disk is not touched.
pub fn read_object(path: &Path) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let object = value.as_object()?.clone();
    if object.get(VERSION_KEY).and_then(Value::as_u64) != Some(u64::from(SCHEMA_VERSION)) {
        return None;
    }
    Some(object)
}

/// Serializes a document body into a JSON object.
pub fn body<T: Serialize>(value: &T) -> Result<Map<String, Value>, String> {
    match serde_json::to_value(value) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("the document body is not a JSON object".to_string()),
        Err(err) => Err(format!("could not serialize the document: {err}")),
    }
}

/// Writes `body` with the current `schema_version`, replacing `path`
/// atomically. The parent directory is expected to exist.
pub fn write_document(path: &Path, mut body: Map<String, Value>) -> Result<(), String> {
    body.insert(VERSION_KEY.to_string(), Value::from(SCHEMA_VERSION));
    let text = serde_json::to_string_pretty(&Value::Object(body))
        .map_err(|err| format!("could not serialize {}: {err}", path.display()))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|err| format!("could not write {}: {err}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|err| format!("could not replace {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn a_versioned_document_round_trips() {
        let dir = TempDir::new("store-roundtrip");
        let path = dir.path().join("settings.json");
        let mut body = Map::new();
        body.insert("work_minutes".to_string(), Value::from(30));
        write_document(&path, body).unwrap();

        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 1);
        assert_eq!(saved["work_minutes"], 30);

        let read = read_object(&path).expect("the document reads back");
        assert_eq!(read.get("work_minutes"), Some(&Value::from(30)));
        assert!(!dir.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn missing_corrupt_and_unsupported_documents_read_as_absent() {
        let dir = TempDir::new("store-absent");
        assert!(read_object(&dir.path().join("missing.json")).is_none());

        let corrupt = dir.path().join("corrupt.json");
        fs::write(&corrupt, "{ not json").unwrap();
        assert!(read_object(&corrupt).is_none());
        assert_eq!(
            fs::read_to_string(&corrupt).unwrap(),
            "{ not json",
            "an unreadable document is left alone"
        );

        let unversioned = dir.path().join("unversioned.json");
        fs::write(&unversioned, r#"{"work_minutes": 40}"#).unwrap();
        assert!(read_object(&unversioned).is_none());

        let newer = dir.path().join("newer.json");
        fs::write(&newer, r#"{"schema_version": 2, "work_minutes": 40}"#).unwrap();
        assert!(read_object(&newer).is_none());

        let array = dir.path().join("array.json");
        fs::write(&array, r#"{"schema_version": 1, "items": []}"#).unwrap();
        assert!(read_object(&array).is_some(), "a versioned object reads");
    }

    #[test]
    fn body_serializes_structs_and_rejects_non_objects() {
        #[derive(Serialize)]
        struct Small {
            flag: bool,
        }
        let object = body(&Small { flag: true }).unwrap();
        assert_eq!(object.get("flag"), Some(&Value::from(true)));
        assert!(body(&[1, 2, 3]).is_err());
    }
}
