//! Syntax colouring of comparisons. Port of `Syntax/` (token kinds and the tree-sitter service; colours stay in the
//! views).

mod highlight;
mod languages;
mod lexical;
mod syntax_service;
#[cfg(test)]
mod tests;

pub use syntax_service::*;
