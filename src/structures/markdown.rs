#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Heading,
    Item,
    Text,
    Code,
}

/// A paragraph, line of a list, heading or piece of code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    /// Of a heading or an indented item.
    pub level: usize,
    /// Pango markup.
    pub markup: String,
}

impl Block {
    pub fn new(kind: BlockKind, level: usize, markup: impl Into<String>) -> Self {
        Self {
            kind,
            level,
            markup: markup.into(),
        }
    }
}
