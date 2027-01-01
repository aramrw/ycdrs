//! Pure-Rust generic HTML DOM + CSS-to-GPUI compiler for Yomitan dictionaries.

use std::sync::{Arc, LazyLock};

use arc_swap::ArcSwapOption;
use rapidhash::HashMapExt as _;
use ycdrs_core::SharedYomichan;

use crate::FastHashMap;

pub mod cascade;
pub use ycdrs_core::dom;
pub mod parser;
pub mod renderer;

pub use dom::{DomNode, ElementNode, parse_html};
pub use parser::{Stylesheet, parse_stylesheet};
pub use renderer::{render_styled_dom, render_styled_dom_with_hover, render_styled_dom_with_order};

/// Compiled dictionary stylesheet map keyed by dictionary title.
pub type StylesheetMap = FastHashMap<String, Arc<Stylesheet>>;

struct CachedCompiledStylesheets {
    version: u64,
    compiled: Arc<StylesheetMap>,
}

static COMPILED_CACHE: LazyLock<ArcSwapOption<CachedCompiledStylesheets>> =
    LazyLock::new(ArcSwapOption::empty);

/// Returns compiled dictionary [`Stylesheet`]s for `ycd`, cached lock-free against
/// `ycd.styles_version()`.
pub fn load_compiled_stylesheets(ycd: &SharedYomichan) -> Arc<StylesheetMap> {
    let version = ycd.styles_version();
    if let Some(cached) = COMPILED_CACHE.load_full() {
        if cached.version == version {
            return Arc::clone(&cached.compiled);
        }
    }
    let (raw_version, raw_styles) = ycd.raw_dictionary_styles();
    let mut compiled = StylesheetMap::with_capacity(raw_styles.len());
    for (title, raw_css) in raw_styles.iter() {
        compiled.insert(title.clone(), Arc::new(parse_stylesheet(raw_css)));
    }
    let compiled = Arc::new(compiled);
    COMPILED_CACHE.store(Some(Arc::new(CachedCompiledStylesheets {
        version: raw_version,
        compiled: Arc::clone(&compiled),
    })));
    compiled
}
