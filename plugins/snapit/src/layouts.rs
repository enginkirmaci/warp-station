//! The zone layouts warp-snapit reads from `<suite_root>/snapit/layouts`.
//!
//! The file shape belongs to the engine. A layout is its name, its design
//! size and its split lines; a line the plugin cannot read is skipped rather
//! than losing the whole layout, and a file that is not a layout is skipped
//! rather than losing the page. The folder is read-only here.

use std::path::{Path, PathBuf};

/// One layout reduced to what a preview draws: its design size and its splits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapLayout {
    pub name: String,
    pub width: f32,
    pub height: f32,
    pub lines: Vec<SnapLine>,
}

/// A split: zero wide or zero high, in the layout's own units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SnapLine {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The layouts folder warp-snapit reads.
pub fn folder(suite_root: &Path) -> PathBuf {
    suite_root.join("snapit").join("layouts")
}

/// `value` is "x,y" as the engine writes it.
fn pair(value: Option<&serde_json::Value>) -> Option<(f32, f32)> {
    let (first, second) = value?.as_str()?.split_once(',')?;
    Some((first.trim().parse().ok()?, second.trim().parse().ok()?))
}

/// Ports the engine's layout parser: an unreadable line is skipped, and a
/// document without a name or a size is not a layout at all.
pub fn parse(json: &str) -> Option<SnapLayout> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let (width, height) = pair(value.get("size"))?;
    let lines = value
        .get("layout_lines")
        .and_then(|lines| lines.as_array())
        .into_iter()
        .flatten()
        .filter_map(|line| {
            let (x, y) = pair(line.get("point"))?;
            let (width, height) = pair(line.get("size"))?;
            Some(SnapLine {
                x,
                y,
                width,
                height,
            })
        })
        .collect();
    Some(SnapLayout {
        name: value.get("name")?.as_str()?.to_string(),
        width,
        height,
        lines,
    })
}

/// Every `*.json` layout in `folder`, sorted by name. A missing folder reads
/// as no layouts; a malformed file is skipped.
pub fn layouts_in(folder: &Path) -> Vec<SnapLayout> {
    let mut layouts: Vec<SnapLayout> = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .filter_map(|path| std::fs::read_to_string(path).ok())
                .filter_map(|json| parse(&json))
                .collect()
        })
        .unwrap_or_default();
    layouts.sort_by(|a, b| a.name.cmp(&b.name));
    layouts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    const LAYOUT: &str = r#"{
        "schema_version": 1,
        "name": "3 Part Horizontal",
        "size": "2752,1104",
        "layout_lines": [
            {"point": "917.5,0", "size": "0,1104", "split_direction": "vertical"},
            {"point": "oops", "size": "0,1104"}
        ]
    }"#;

    fn write(dir: &TempDir, file: &str, body: &str) {
        std::fs::write(dir.path().join(file), body).unwrap();
    }

    #[test]
    fn a_layout_reads_its_size_and_lines() {
        let layout = parse(LAYOUT).expect("a layout");

        assert_eq!(layout.name, "3 Part Horizontal");
        assert_eq!((layout.width, layout.height), (2752.0, 1104.0));
        assert_eq!(layout.lines.len(), 1, "the unreadable line is skipped");
        assert_eq!(
            layout.lines[0],
            SnapLine {
                x: 917.5,
                y: 0.0,
                width: 0.0,
                height: 1104.0,
            }
        );
    }

    #[test]
    fn a_file_without_a_size_or_name_is_not_a_layout() {
        assert_eq!(parse(r#"{"name": "x"}"#), None);
        assert_eq!(parse(r#"{"size": "100,50"}"#), None);
        assert_eq!(parse(r#"{"name": 7, "size": "100,50"}"#), None);
        assert_eq!(parse(r#"{"name": "x", "size": "100;50"}"#), None);
        assert_eq!(parse("not json"), None);
    }

    #[test]
    fn a_layout_without_lines_or_with_a_bad_line_still_reads() {
        let no_lines = parse(r#"{"name": "Empty", "size": "100,50"}"#).expect("a layout");
        assert!(no_lines.lines.is_empty());

        let partial = parse(
            r#"{
                "name": "Partial",
                "size": " 100 , 50 ",
                "layout_lines": [
                    {"point": "10,0", "size": "0,50"},
                    {"point": "10,0"},
                    {"size": "0,50"},
                    "nope"
                ]
            }"#,
        )
        .expect("a layout");
        assert_eq!((partial.width, partial.height), (100.0, 50.0));
        assert_eq!(partial.lines.len(), 1);
        assert_eq!(partial.lines[0].y, 0.0);
    }

    #[test]
    fn the_folder_reads_json_layouts_sorted_by_name_and_skips_bad_files() {
        let dir = TempDir::new("layouts-sort");
        write(
            &dir,
            "b.json",
            r#"{"name": "Beta", "size": "200,100", "layout_lines": []}"#,
        );
        write(
            &dir,
            "a.json",
            r#"{"name": "Alpha", "size": "100,50", "layout_lines": [{"point": "50,0", "size": "0,50"}]}"#,
        );
        write(
            &dir,
            "c.json",
            r#"{"name": "Gamma", "size": "300,150", "layout_lines": []}"#,
        );
        write(&dir, "broken.json", r#"{"name": "Broken"}"#);
        write(&dir, "corrupt.json", "{ not json");
        write(&dir, "not-json.txt", LAYOUT);
        write(&dir, "unreadable.json.txt", "not a layout");

        let layouts = layouts_in(dir.path());
        let names: Vec<&str> = layouts.iter().map(|layout| layout.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "Beta", "Gamma"]);
        assert_eq!(layouts[0].lines.len(), 1);
        assert_eq!(layouts[0].lines[0].x, 50.0);
    }

    #[test]
    fn a_missing_folder_reads_as_no_layouts() {
        let dir = TempDir::new("layouts-missing");
        assert!(layouts_in(&dir.path().join("absent")).is_empty());
        assert!(layouts_in(dir.path()).is_empty());
    }

    #[test]
    fn the_folder_hangs_off_the_suite_root() {
        let root = Path::new("/tmp/suite-root");
        assert_eq!(folder(root), Path::new("/tmp/suite-root/snapit/layouts"));
    }
}
