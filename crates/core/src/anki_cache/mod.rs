mod session;
mod term_cache;

#[cfg(test)]
mod tests;

use crate::drafts::DEFAULT_PROFILE;

pub use session::{SessionMineKind, SessionTermActivity, SharedSessionMinedTerms};
pub use term_cache::{
    AnkiCacheScope, CachedKnowledgeState, CachedTermMeta, SharedAnkiTermCache,
    active_anki_cache_scope, default_anki_cache_path,
};

pub(crate) fn normalize_profile(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        DEFAULT_PROFILE.to_string()
    } else {
        trimmed.to_string()
    }
}
