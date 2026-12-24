//! Who uses the microphone, the camera, the screen and other devices.

use std::collections::{HashMap, HashSet};
use std::fs;

use serde_json::Value;

use super::names::find_app;
use super::units::read;
use crate::utils::json;

/// (kind, properties of the client) of the running streams in pw-dump's answer.
pub fn fetch_streams(dump: &Value) -> Vec<(&'static str, Value)> {
    let things: HashMap<u64, &Value> = dump
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|thing| Some((thing["id"].as_u64()?, thing)))
        .collect();
    let about = |id: &Value| {
        id.as_u64()
            .and_then(|id| things.get(&id))
            .map_or(&Value::Null, |thing| &thing["info"]["props"])
    };
    let mut found = Vec::new();
    for thing in things.values().filter(|thing| {
        json::text(thing, "type").ends_with(":Link") && thing["info"]["state"] == "active"
    }) {
        let (source, target) = (
            about(&thing["info"]["output-node-id"]),
            about(&thing["info"]["input-node-id"]),
        );
        let what = json::text(source, "media.class");
        let kind = if what.starts_with("Audio/Source") {
            "microphone"
        } else if !what.contains("Video") {
            continue; // Sound that is played, or a recording of it.
        } else if ["v4l2", "libcamera"].contains(&json::text(source, "device.api"))
            || json::text(source, "media.role") == "Camera"
        {
            "camera"
        } else {
            "screen"
        };
        let mut client = about(&target["client.id"])
            .as_object()
            .cloned()
            .unwrap_or_default();
        client.extend(target.as_object().cloned().unwrap_or_default());
        found.push((kind, client.into()));
    }
    found
}

pub fn device_kind(file: &str) -> Option<&'static str> {
    let of_input = |name: &str| name.starts_with("event") || name.starts_with("js");
    let (folder, name) = file
        .strip_prefix("/dev/")?
        .rsplit_once('/')
        .unwrap_or(("", file.strip_prefix("/dev/")?));
    match folder {
        "" if name.starts_with("video") => Some("camera"),
        "" if name.starts_with("hidraw") => Some("u2f"),
        "" if name == "kvm" => Some("kvm"),
        "snd" if name.starts_with("pcm") && name.ends_with('c') => Some("microphone"),
        "input" | "sandbox-input" if of_input(name) => Some("controller"),
        _ if folder == "bus/usb" || folder.starts_with("bus/usb/") => Some("usb"),
        _ => None,
    }
}

/// A process as /proc tells it: its name, and its numbers inside sandboxes.
pub struct Process {
    pub name: String,
    pub numbers: Vec<String>,
}

pub fn fetch_process(number: &str) -> Process {
    let text = read(format!("/proc/{number}/status"));
    let value = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap_or_default()
            .trim()
    };
    Process {
        name: value("Name:").into(),
        numbers: value("NSpid:")
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
    }
}

/// The app that a client of PipeWire belongs to. One in a sandbox gives the
/// number that its process has in there. An app could lie about it, and then
/// another one is blamed.
pub fn fetch_app(
    client: &Value,
    apps: &HashMap<&str, &str>,
    look_up: impl Fn(&str) -> Process,
) -> Option<String> {
    let number = |name: &str| {
        client[name]
            .as_u64()
            .map(|number| number.to_string())
            .or_else(|| client[name].as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    if let Some(app) = apps.get(number("pipewire.sec.pid").as_str()) {
        return Some((*app).into());
    }
    let inside = number("application.process.id");
    let program: String = json::text(client, "application.process.binary")
        .chars()
        .take(15)
        .collect(); // as much as Linux keeps
    let mut found: Vec<&str> = Vec::new();
    for (process, app) in apps {
        let about = look_up(process);
        if about.numbers.contains(&inside)
            && (program.is_empty() || about.name == program)
            && !found.contains(app)
        {
            found.push(app);
        }
    }
    if let [app] = found[..] {
        return Some(app.into());
    }
    let name = [
        json::text(client, "pipewire.access.portal.app_id"),
        json::text(client, "application.id"),
    ]
    .into_iter()
    .find(|name| !name.is_empty())?;
    find_app(name.strip_prefix("com.sandboxed.")?)
}

/// The device files that the app's processes have open. Those of an app that
/// runs as its own user cannot be seen.
pub fn fetch_devices<'a>(apps: &HashMap<&str, &'a str>) -> HashSet<(&'a str, &'static str)> {
    let mut found = HashSet::new();
    for (process, app) in apps {
        for file in fs::read_dir(format!("/proc/{process}/fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Some(kind) = fs::read_link(file.path())
                .ok()
                .and_then(|target| device_kind(&target.to_string_lossy()))
            {
                found.insert((*app, kind));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn devices_and_what_they_are_for() {
        let kinds = [
            "/dev/video0",
            "/dev/hidraw3",
            "/dev/kvm",
            "/dev/snd/pcmC0D0c",
            "/dev/snd/pcmC0D0p",
            "/dev/input/event5",
            "/dev/bus/usb/001/002",
            "/dev/dri/card1",
            "/home/a/video0",
        ]
        .map(device_kind);
        assert_eq!(
            kinds,
            [
                Some("camera"),
                Some("u2f"),
                Some("kvm"),
                Some("microphone"),
                None,
                Some("controller"),
                Some("usb"),
                None,
                None
            ]
        );
    }

    #[test]
    fn who_records() {
        let node = |id: u64, class: &str, more: Value| json!({"id": id, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": class, "client.id": id + 100, "x": more, "device.api": more}}});
        let link = |from: u64, to: u64, state: &str| json!({"id": from * 1000 + to, "type": "PipeWire:Interface:Link", "info": {"state": state, "output-node-id": from, "input-node-id": to}});
        let client = json!({"id": 110, "type": "PipeWire:Interface:Client", "info": {"props": {"pipewire.sec.pid": 1, "application.process.id": 783, "application.process.binary": "brave"}}});
        let dump = json!([
            node(1, "Audio/Source", json!("alsa")),
            node(2, "Audio/Sink", json!("alsa")),
            node(3, "Video/Source", json!("v4l2")),
            node(4, "Stream/Output/Video", json!(null)),
            node(10, "Stream/Input/Audio", json!(null)),
            node(11, "Stream/Input/Video", json!(null)),
            client,
            link(1, 10, "active"),
            link(2, 10, "active"),
            link(3, 11, "paused"),
            link(4, 11, "active"),
        ]);
        let mut found = fetch_streams(&dump);
        found.sort_by_key(|(kind, _)| *kind);
        assert_eq!(
            found.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            ["microphone", "screen"]
        );

        // 783 is the number inside the sandbox; two sandboxes have one like it.
        let apps = HashMap::from([
            ("17507", "brave-origin"),
            ("900", "editor"),
            ("901", "game"),
        ]);
        let look_up = |number: &str| match number {
            "17507" => Process {
                name: "brave".into(),
                numbers: vec!["17507".into(), "783".into()],
            },
            "900" => Process {
                name: "editor".into(),
                numbers: vec!["900".into(), "783".into()],
            },
            _ => Process {
                name: "game".into(),
                numbers: vec!["901".into(), "5".into()],
            },
        };
        assert_eq!(
            fetch_app(&found[0].1, &apps, look_up).as_deref(),
            Some("brave-origin")
        );
        assert_eq!(
            fetch_app(&json!({"application.process.id": 783}), &apps, look_up),
            None
        );
        assert_eq!(
            fetch_app(&json!({"pipewire.sec.pid": 901}), &apps, look_up).as_deref(),
            Some("game")
        );
    }
}
