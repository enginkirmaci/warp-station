//! Start/stop the SnapIt companion that snaps dragged windows into zone
//! layouts; it watches this process (--parent) and exits when Warp Station dies.
//! The binary comes from the suite's app registry.

#[cfg(windows)]
use std::process::{Child, Command};
#[cfg(windows)]
use std::sync::Mutex;

#[cfg(windows)]
static CHILD: Mutex<Option<Child>> = Mutex::new(None);

#[cfg(windows)]
pub fn is_running() -> bool {
    let Ok(mut slot) = CHILD.lock() else {
        return false;
    };
    let Some(child) = slot.as_mut() else {
        return false;
    };
    matches!(child.try_wait(), Ok(None))
}

#[cfg(windows)]
pub fn start() -> Result<(), String> {
    let mut slot = CHILD
        .lock()
        .map_err(|_| "SnapIt state poisoned".to_string())?;
    if let Some(child) = slot.as_mut() {
        if matches!(child.try_wait(), Ok(None)) {
            return Ok(());
        }
    }
    let path = warpui_kit_platform::sibling::launch_path("warp-snapit").ok_or_else(|| {
        "warp-snapit is not registered; run the suite installer or `warp-installer register`"
            .to_string()
    })?;

    let mut command = Command::new(&path);
    command.arg("--parent").arg(std::process::id().to_string());
    // no stray console window behind the companion
    crate::process::hide_console(&mut command);

    *slot = Some(
        command
            .spawn()
            .map_err(|err| format!("could not start SnapIt: {err}"))?,
    );
    Ok(())
}

#[cfg(windows)]
pub fn stop() -> Result<(), String> {
    let mut slot = CHILD
        .lock()
        .map_err(|_| "SnapIt state poisoned".to_string())?;
    if let Some(mut child) = slot.take() {
        child
            .kill()
            .map_err(|err| format!("could not stop SnapIt: {err}"))?;
        let _ = child.wait();
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn is_running() -> bool {
    false
}

#[cfg(not(windows))]
pub fn start() -> Result<(), String> {
    Err("SnapIt is Windows-only".to_string())
}

#[cfg(not(windows))]
pub fn stop() -> Result<(), String> {
    Ok(())
}

/// One layout the engine reads from `~/.warp/snapit/layouts`, reduced to what a
/// preview draws: its design size and its split lines.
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

/// `value` is "x,y" as the engine writes it.
fn pair(value: Option<&serde_json::Value>) -> Option<(f32, f32)> {
    let (first, second) = value?.as_str()?.split_once(',')?;
    Some((first.trim().parse().ok()?, second.trim().parse().ok()?))
}

/// The file's shape belongs to warp-snapit, and a line it can't read is skipped
/// rather than losing the layout.
fn parse_layout(json: &str) -> Option<SnapLayout> {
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

/// Every layout in `folder`, by name.
pub fn layouts_in(folder: &std::path::Path) -> Vec<SnapLayout> {
    let mut layouts: Vec<SnapLayout> = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .filter_map(|path| std::fs::read_to_string(path).ok())
                .filter_map(|json| parse_layout(&json))
                .collect()
        })
        .unwrap_or_default();
    layouts.sort_by(|a, b| a.name.cmp(&b.name));
    layouts
}

/// The layouts folder warp-snapit reads.
pub fn layouts_folder() -> std::path::PathBuf {
    warpui_kit_platform::paths::app_dir("snapit").join("layouts")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: &str = r#"{
        "schema_version": 1,
        "name": "3 Part Horizontal",
        "size": "2752,1104",
        "layout_lines": [
            {"point": "917.5,0", "size": "0,1104", "split_direction": "vertical"},
            {"point": "oops", "size": "0,1104"}
        ]
    }"#;

    #[test]
    fn a_layout_reads_its_size_and_lines() {
        let layout = parse_layout(LAYOUT).expect("a layout");

        assert_eq!(layout.name, "3 Part Horizontal");
        assert_eq!((layout.width, layout.height), (2752.0, 1104.0));
        assert_eq!(layout.lines.len(), 1, "the unreadable line is skipped");
        assert_eq!(layout.lines[0].x, 917.5);
    }

    #[test]
    fn a_file_without_a_size_is_not_a_layout() {
        assert_eq!(parse_layout(r#"{"name": "x"}"#), None);
    }
}
