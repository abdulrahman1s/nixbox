//! The window in front, as the compositor tells it.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

#[derive(Debug, PartialEq)]
pub struct Window {
    pub app: String,
    pub process: Option<u64>,
}

pub fn ask(socket: &Path, message: &[u8], enough: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    let mut line = UnixStream::connect(socket).ok()?;
    line.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    line.write_all(message).ok()?;
    let (mut answer, mut part) = (Vec::new(), [0; 8192]);
    while !enough(&answer) {
        match line.read(&mut part).ok()? {
            0 => break,
            count => answer.extend_from_slice(&part[..count]),
        }
    }
    Some(answer)
}

pub fn window(app: &Value, process: &Value) -> Option<Window> {
    Some(Window {
        app: app.as_str().filter(|app| !app.is_empty())?.into(),
        process: process.as_u64(),
    })
}

pub fn niri(answer: &[u8]) -> Option<Window> {
    let answer: Value = serde_json::from_slice(answer).ok()?;
    let found = &answer["Ok"]["FocusedWindow"];
    window(&found["app_id"], &found["pid"])
}

pub fn hyprland(answer: &[u8]) -> Option<Window> {
    let found: Value = serde_json::from_slice(answer).ok()?;
    window(&found["class"], &found["pid"])
}

/// The length that the head of an i3 message gives, with the head.
pub fn i3_length(answer: &[u8]) -> Option<usize> {
    Some(14 + u32::from_ne_bytes(answer.get(6..10)?.try_into().ok()?) as usize)
}

pub fn sway(answer: &[u8]) -> Option<Window> {
    let mut nodes: Vec<Value> = vec![serde_json::from_slice(answer.get(14..)?).ok()?];
    while let Some(mut node) = nodes.pop() {
        if node["focused"] == true {
            let app = if node["app_id"].is_string() {
                &node["app_id"]
            } else {
                &node["window_properties"]["class"]
            };
            return window(app, &node["pid"]);
        }
        for inside in ["nodes", "floating_nodes"] {
            if let Value::Array(more) = node[inside].take() {
                nodes.extend(more);
            }
        }
    }
    None
}

/// The window in front. None without one, or on a desktop that does not tell.
pub fn fetch_focused() -> Option<Window> {
    let variable = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    if let Some(socket) = variable("NIRI_SOCKET") {
        niri(&ask(
            Path::new(&socket),
            b"\"FocusedWindow\"\n",
            |answer| answer.ends_with(b"\n"),
        )?)
    } else if let Some(session) = variable("HYPRLAND_INSTANCE_SIGNATURE") {
        let socket = Path::new(&variable("XDG_RUNTIME_DIR")?)
            .join("hypr")
            .join(session)
            .join(".socket.sock");
        hyprland(&ask(&socket, b"j/activewindow", |_| false)?)
    } else {
        let tree = [&b"i3-ipc"[..], &0u32.to_ne_bytes(), &4u32.to_ne_bytes()].concat();
        sway(&ask(Path::new(&variable("SWAYSOCK")?), &tree, |answer| {
            i3_length(answer).is_some_and(|length| answer.len() >= length)
        })?)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn windows_of_each_compositor() {
        let found = |app: &str| {
            Some(Window {
                app: app.into(),
                process: Some(7),
            })
        };
        assert_eq!(
            niri(br#"{"Ok":{"FocusedWindow":{"app_id":"org.x","pid":7}}}"#),
            found("org.x")
        );
        assert_eq!(niri(br#"{"Ok":{"FocusedWindow":null}}"#), None);
        assert_eq!(hyprland(br#"{"class":"x","pid":7}"#), found("x"));
        assert_eq!(hyprland(b"{}"), None);
        let tree = json!({"nodes": [{"nodes": [{"app_id": "other", "pid": 1, "nodes": []}], "floating_nodes": [{"focused": true, "app_id": null, "pid": 7, "window_properties": {"class": "Steam"}}]}]}).to_string();
        let answer = [
            &b"i3-ipc"[..],
            &(tree.len() as u32).to_ne_bytes(),
            &4u32.to_ne_bytes(),
            tree.as_bytes(),
        ]
        .concat();
        assert_eq!(i3_length(&answer), Some(answer.len()));
        assert_eq!(sway(&answer), found("Steam"));
        assert_eq!(sway(b"i3"), None);
    }
}
