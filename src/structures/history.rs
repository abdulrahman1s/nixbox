use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::utils::{format_time, json as js};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryKind {
    Update,
    System,
    Add,
    Remove,
    Change,
    Undo,
}

fn serialize_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    js::number(*value).serialize(serializer)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub kind: HistoryKind,
    /// Name, old version, new version; versions can be "".
    pub items: Vec<(String, String, String)>,
    /// Store path of the system.
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub after: String,
    /// {file: [old text, new text]}
    #[serde(default)]
    pub edits: Map<String, Value>,
    /// {app: [old pin, new pin]}
    #[serde(default)]
    pub pins: Map<String, Value>,
    /// `time` of the event this one took back.
    #[serde(default, serialize_with = "serialize_number")]
    pub undoes: f64,
    #[serde(default, serialize_with = "serialize_number")]
    pub time: f64,
}

/// An old and a new value, null for none.
pub fn pair(old: impl Into<Value>, new: impl Into<Value>) -> Value {
    json!([old.into(), new.into()])
}

/// The two sides of a `pair`.
pub fn split_pair(pair: &Value) -> (&Value, &Value) {
    (&pair[0], &pair[1])
}

impl HistoryEntry {
    pub fn new(kind: HistoryKind, items: Vec<(String, String, String)>) -> Self {
        Self {
            kind,
            items,
            before: String::new(),
            after: String::new(),
            edits: Map::new(),
            pins: Map::new(),
            undoes: 0.0,
            time: 0.0,
        }
    }

    /// About one app.
    pub fn about(kind: HistoryKind, name: &str, new: &str) -> Self {
        Self::new(kind, vec![(name.into(), String::new(), new.into())])
    }

    pub fn names(&self) -> String {
        let names: Vec<&str> = self
            .items
            .iter()
            .map(|(name, _, _)| name.as_str())
            .collect();
        if names.is_empty() {
            "System".into()
        } else {
            names.join(", ")
        }
    }

    pub fn title(&self) -> String {
        let verb = match self.kind {
            HistoryKind::System => return "Updated the system".into(),
            HistoryKind::Update => "Updated",
            HistoryKind::Add => "Added",
            HistoryKind::Remove => "Removed",
            HistoryKind::Change => "Changed",
            HistoryKind::Undo => "Took back:",
        };
        format!("{verb} {}", self.names())
    }

    pub fn detail(&self) -> String {
        let moved = self
            .items
            .iter()
            .filter(|(_, old, new)| !old.is_empty() && !new.is_empty());
        let moved = moved.map(|(name, old, new)| {
            if self.items.len() == 1 {
                format!("{old} → {new}")
            } else {
                format!("{name} {old} → {new}")
            }
        });
        std::iter::once(format_time(self.time, "%d %b %Y, %H:%M"))
            .chain(moved)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Whether single files or versions were changed, which can be taken back
    /// without the rest of the system.
    pub fn is_apart(&self) -> bool {
        !self.edits.is_empty() || !self.pins.is_empty()
    }
}
