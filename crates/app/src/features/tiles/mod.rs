//! Tiled terminals: the open project's terminals share all the room between the header and the
//! status bar, as tiles of a split tree (`tree`). This module holds the model and its operations,
//! free of UI; the tiles are drawn by the terminal cards.

pub mod tree;

pub use tree::{Branch, Dir, Layout, LeafRect, Node, Path, Placed, Preset, Side, SplitRule, Splitter, Tiles};
