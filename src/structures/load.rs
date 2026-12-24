/// CPU and memory use, of the Nix builds and of the whole computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Load {
    /// Cores' worth of time.
    pub build_cores: f64,
    pub build_memory: u64,
    /// 0 to 1, of the whole computer.
    pub cpu: f64,
    pub memory: u64,
    pub memory_total: u64,
}
