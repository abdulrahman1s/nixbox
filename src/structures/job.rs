use crate::structures::Release;
use crate::utils::Control;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Active,
    Ready,
    Failed,
    Cancelled,
}

/// One app of a running update.
#[derive(Clone)]
pub struct Job {
    pub control: Control,
    pub state: JobState,
    pub release: Option<Release>,
    pub error: String,
}
