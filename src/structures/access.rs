/// A use of something that a permission allows.
pub struct AccessKind {
    pub kind: &'static str,
    pub title: &'static str,
    /// The permission in app.json.
    pub permission: &'static str,
}

const fn new(kind: &'static str, title: &'static str, permission: &'static str) -> AccessKind {
    AccessKind {
        kind,
        title,
        permission,
    }
}

pub const ACCESS_KINDS: [AccessKind; 7] = [
    new("camera", "Camera", "webcam"),
    new("microphone", "Microphone", "microphone"),
    new("screen", "Screen sharing", "portals"),
    new("usb", "USB devices", "usb"),
    new("u2f", "Security keys", "u2f"),
    new("controller", "Game controllers", "controller"),
    new("kvm", "Virtual machines", "kvm"),
];

pub fn find_access_kind(kind: &str) -> Option<&'static AccessKind> {
    ACCESS_KINDS.iter().find(|access| access.kind == kind)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Access {
    pub app: String,
    pub kind: String,
    pub start: f64,
    pub end: f64,
}
