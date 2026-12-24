use serde::{Deserialize, Serialize};

/// A known weakness of a program.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flaw {
    pub id: String,
    pub score: f64,
    /// Known to be used in attacks.
    pub attacked: bool,
    pub summary: String,
}

impl Flaw {
    pub fn link(&self) -> String {
        format!("https://nvd.nist.gov/vuln/detail/{}", self.id)
    }
}

/// An installed package with flaws.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub package: String,
    pub version: String,
    /// Version in the prepared system update that has no such flaw.
    pub fixed: Option<String>,
    /// Worst first.
    pub flaws: Vec<Flaw>,
    /// Apps.
    pub used_by: Vec<String>,
}

impl Finding {
    pub fn attacked(&self) -> bool {
        self.flaws.iter().any(|flaw| flaw.attacked)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecurityReport {
    pub checked: f64,
    /// Store path.
    pub system: String,
    pub findings: Vec<Finding>,
}
