pub const EFFORTS: [(&str, &str); 5] = [
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Maximum"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assistant {
    Claude,
    Codex,
}

pub const ASSISTANTS: [Assistant; 2] = [Assistant::Claude, Assistant::Codex];

impl Assistant {
    pub fn named(command: &str) -> Option<Self> {
        ASSISTANTS
            .into_iter()
            .find(|assistant| assistant.command() == command)
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }
}

/// Who writes, and how. An empty model or effort is picked automatically, and
/// raised when the first answers do not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantChoice {
    pub assistant: Assistant,
    pub model: String,
    pub effort: String,
}

/// What was asked for now, instead of what is saved.
#[derive(Debug, Clone, Default)]
pub struct AssistantRequest {
    pub assistant: Option<Assistant>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssistantModel {
    pub id: String,
    pub title: String,
    /// The efforts it knows.
    pub efforts: Vec<&'static str>,
}
