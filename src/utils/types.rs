use serde_json::{Map, Value};

pub type Headers = Vec<(String, String)>;

/// The versions file: the pin of each app by its id.
pub type Pins = Map<String, Value>;
