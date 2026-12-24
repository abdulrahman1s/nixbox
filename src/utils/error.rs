use super::text::{find_all, group, regex};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("Cancelled")]
    Cancelled,
    #[error("{message}")]
    Failed { message: String, details: String },
    /// Installed all the same, but services failed to restart.
    #[error("{message}")]
    Unclean { message: String, details: String },
    #[error("{message}")]
    Status { code: u16, message: String },
    #[error("{0}")]
    Connection(String),
    /// The server works, but not for this file.
    #[error("{0}")]
    BadFile(String),
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self::with_details(message, "")
    }

    pub fn with_details(message: impl Into<String>, details: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            details: details.into(),
        }
    }

    pub fn unclean(done: &str, log: &[String]) -> Self {
        let text = log.join("\n");
        let units = find_all(regex!("the following units failed: (.*)"), &text).last();
        let names: Vec<&str> = units
            .iter()
            .flat_map(|found| group(found, 1).split(','))
            .map(|name| name.trim().trim_end_matches(".service"))
            .collect();
        let services = if names.is_empty() {
            "Some services did not start again cleanly".into()
        } else {
            format!("These services did not start again: {}", names.join(", "))
        };

        Self::Unclean {
            message: format!("{done}. {services}. Restarting the computer usually fixes that."),
            details: log_tail(log),
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub fn details(&self) -> &str {
        match self {
            Self::Failed { details, .. } | Self::Unclean { details, .. } => details,
            _ => "",
        }
    }
}

pub fn log_tail(log: &[String]) -> String {
    log[log.len().saturating_sub(60)..].join("\n")
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::new(format!("A file could not be read or written: {error}"))
    }
}

#[cfg(feature = "app")]
impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::new(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclean_names_the_services() {
        let log = ["warning: the following units failed: a.service, b.mount".to_owned()];
        let error = Error::unclean("Updated", &log);
        assert_eq!(
            error.to_string(),
            "Updated. These services did not start again: a, b.mount. \
             Restarting the computer usually fixes that."
        );
        assert!(
            Error::unclean("Updated", &[])
                .to_string()
                .contains("Some services")
        );
    }
}
