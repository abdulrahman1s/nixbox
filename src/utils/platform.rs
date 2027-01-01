//! The kind of computer this runs on, under the names that others use for it.

/// For Nix. Releases for other kinds than x86_64-linux are under these names in an
/// app.json (`assets`) and in the versions file (`hashes`).
pub const SYSTEM: &str = if cfg!(target_arch = "aarch64") {
    AARCH64
} else {
    X86_64
};

pub const X86_64: &str = "x86_64-linux";
pub const AARCH64: &str = "aarch64-linux";

/// In Anthropic's releases and the Visual Studio Marketplace.
pub fn node_name(system: &str) -> &'static str {
    if system == AARCH64 {
        "linux-arm64"
    } else {
        "linux-x64"
    }
}
