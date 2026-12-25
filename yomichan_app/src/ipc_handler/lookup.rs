use yomichan_gpui::{
    LookupOutcome, SharedYomichan, lookup_at_byte_offset, snap_byte_offset_to_word_start,
};

pub(super) fn resolve_offset_lookup(
    ycd: &SharedYomichan,
    text: &str,
    byte_offset: usize,
) -> (usize, String, usize, LookupOutcome, String) {
    match lookup_at_byte_offset(ycd, text, byte_offset) {
        Ok(Some((start, outcome))) if !outcome.matched_text.is_empty() => (
            start,
            outcome.matched_text.clone(),
            outcome.matched_byte_len,
            outcome.clone(),
            outcome.matched_text,
        ),
        _ => {
            let snapped = snap_byte_offset_to_word_start(text, byte_offset);
            let token = hovered_token_at(text, snapped);
            let fallback_outcome = LookupOutcome {
                query: token.to_string(),
                matched_text: token.to_string(),
                matched_byte_len: token.len(),
                entries: Vec::new(),
                segments: Vec::new(),
                parsed_doms: None,
            };
            (
                snapped,
                token.to_string(),
                token.len(),
                fallback_outcome,
                token.to_string(),
            )
        }
    }
}

fn hovered_token_at(text: &str, start_byte: usize) -> &str {
    let Some(rest) = text.get(start_byte..) else {
        return "";
    };
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if idx == 0 {
            if ch.is_alphanumeric() {
                end = ch.len_utf8();
                if (ch as u32) >= 0x3000 {
                    break;
                }
            } else {
                break;
            }
        } else if ch.is_alphanumeric() && (ch as u32) < 0x3000 {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    &rest[..end]
}
