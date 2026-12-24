use std::collections::HashMap;

use crate::structures::{Grants, PermissionKind};

/// What an assistant would change of an app's permissions.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// With all of it applied.
    pub grants: Grants,
    /// Why, for each permission that changes.
    pub reasons: HashMap<(PermissionKind, String), String>,
    pub summary: String,
}
