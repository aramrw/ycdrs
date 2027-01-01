//! Pure-Rust generic HTML DOM + CSS-to-GPUI compiler for Yomitan dictionaries.

pub mod cascade;
pub mod dom;
pub mod parser;
pub mod renderer;

pub use dom::{DomNode, ElementNode, parse_html};
pub use parser::{Stylesheet, parse_stylesheet};
pub use renderer::{render_styled_dom, render_styled_dom_with_hover, render_styled_dom_with_order};
