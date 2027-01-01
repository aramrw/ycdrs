use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::process::Command;

use crate::mpv_ipc::MpvState;

/// A single timed subtitle cue loaded from `.srt`, `.vtt`, `.ass`, or an embedded video track.
#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleCue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

fn parse_timestamp_sec(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().split_whitespace().next()?;
    let norm = trimmed.replace(',', ".");
    let mut parts = norm.rsplit(':');
    let sec: f64 = parts.next()?.parse().ok()?;
    let min: f64 = parts.next()?.parse().ok()?;
    let hour: f64 = match parts.next() {
        Some(h) => h.parse().ok()?,
        None => 0.0,
    };
    Some(hour * 3600.0 + min * 60.0 + sec)
}

fn strip_markup_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_angle = false;
    let mut in_brace = false;
    for ch in line.chars() {
        match ch {
            '<' if !in_brace => in_angle = true,
            '>' if in_angle => in_angle = false,
            '{' if !in_angle => in_brace = true,
            '}' if in_brace => in_brace = false,
            _ if !in_angle && !in_brace => out.push(ch),
            _ => {}
        }
    }
    out
}

fn strip_ass_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut drawing = false;
    let mut rest = line;

    while let Some(open) = rest.find('{') {
        if !drawing {
            out.push_str(&rest[..open]);
        }
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            return out;
        };
        let block = &after_open[..close];
        for tag in block.split('\\').skip(1) {
            if let Some(after_p) = tag.strip_prefix('p') {
                let digits: String = after_p
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if !digits.is_empty() {
                    if let Ok(level) = digits.parse::<u32>() {
                        drawing = level > 0;
                    }
                }
            }
        }
        rest = &after_open[close + 1..];
    }

    if !drawing {
        out.push_str(rest);
    }
    out
}

/// Parses `.srt` or `.vtt` subtitle text into sorted [`SubtitleCue`] entries.
pub fn parse_srt_or_vtt(content: &str) -> Vec<SubtitleCue> {
    let clean = content
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut cues = Vec::new();
    let mut block: Vec<&str> = Vec::new();

    let mut flush_block = |lines: &mut Vec<&str>| {
        if lines.is_empty() {
            return;
        }
        if let Some((ts_idx, ts_line)) = lines.iter().enumerate().find(|(_, l)| l.contains("-->")) {
            if let Some((lhs, rhs)) = ts_line.split_once("-->") {
                if let (Some(start), Some(end)) =
                    (parse_timestamp_sec(lhs), parse_timestamp_sec(rhs))
                {
                    let text = lines[ts_idx + 1..]
                        .iter()
                        .map(|l| strip_markup_tags(l).trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !text.is_empty() && end > start {
                        cues.push(SubtitleCue { start, end, text });
                    }
                }
            }
        }
        lines.clear();
    };

    for raw_line in clean.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            flush_block(&mut block);
        } else {
            block.push(trimmed);
        }
    }
    flush_block(&mut block);

    cues.sort_by(|a, b| a.start.total_cmp(&b.start).then_with(|| a.end.total_cmp(&b.end)));
    cues
}

/// Parses `.ass` / `.ssa` subtitle text into sorted [`SubtitleCue`] entries.
pub fn parse_ass(content: &str) -> Vec<SubtitleCue> {
    let clean = content.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut cues = Vec::new();
    let mut in_events = false;
    let mut start_col = 1usize;
    let mut end_col = 2usize;
    let mut text_col = 9usize;
    let mut total_cols = 10usize;

    for raw_line in clean.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[events]");
            continue;
        }
        if !in_events {
            continue;
        }

        if let Some(fmt) = line.strip_prefix("Format:") {
            let cols: Vec<&str> = fmt.split(',').map(str::trim).collect();
            total_cols = cols.len().max(1);
            for (idx, col) in cols.iter().enumerate() {
                if col.eq_ignore_ascii_case("Start") {
                    start_col = idx;
                } else if col.eq_ignore_ascii_case("End") {
                    end_col = idx;
                } else if col.eq_ignore_ascii_case("Text") {
                    text_col = idx;
                }
            }
            continue;
        }

        let Some(body) = line.strip_prefix("Dialogue:") else {
            continue;
        };
        let fields: Vec<&str> = body.splitn(total_cols, ',').collect();
        if fields.len() <= text_col || fields.len() <= start_col || fields.len() <= end_col {
            continue;
        }
        let Some(start) = parse_timestamp_sec(fields[start_col]) else {
            continue;
        };
        let Some(end) = parse_timestamp_sec(fields[end_col]) else {
            continue;
        };

        let raw_text = fields[text_col]
            .replace("\\N", " ")
            .replace("\\n", " ")
            .replace("\\h", " ");
        let cleaned = strip_ass_tags(&raw_text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !cleaned.is_empty() && end > start {
            cues.push(SubtitleCue {
                start,
                end,
                text: cleaned,
            });
        }
    }

    cues.sort_by(|a, b| a.start.total_cmp(&b.start).then_with(|| a.end.total_cmp(&b.end)));
    cues
}

fn read_text_lossy(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    Some(match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    })
}

fn parse_sub_file(path: &Path) -> Vec<SubtitleCue> {
    let Some(content) = read_text_lossy(path) else {
        return Vec::new();
    };
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if matches!(ext.as_str(), "ass" | "ssa") {
        parse_ass(&content)
    } else {
        parse_srt_or_vtt(&content)
    }
}

fn is_bitmap_sub_codec(codec: Option<&str>) -> bool {
    let Some(codec) = codec else {
        return false;
    };
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub" | "pgssub"
    )
}

/// Loads all subtitle cues for the currently active `mpv` subtitle track
/// (from the external subtitle file, matching sidecar, or extracted embedded track).
pub fn load_subtitle_cues(mpv_state: &MpvState) -> Vec<SubtitleCue> {
    let media_path = mpv_state.resolved_media_path();

    if let Some(track) = &mpv_state.active_sub_track {
        if let Some(ext_name) = track.external_filename.as_deref() {
            let ext_path = Path::new(ext_name);
            let mut candidates = Vec::with_capacity(2);
            candidates.push(mpv_state.resolve_path(ext_name));
            if ext_path.is_relative() {
                if let Some(parent) = media_path.as_deref().and_then(|p| p.parent()) {
                    let sidecar = parent.join(ext_path);
                    if !candidates.contains(&sidecar) {
                        candidates.push(sidecar);
                    }
                }
            }
            for resolved in candidates {
                if resolved.is_file() {
                    let cues = parse_sub_file(&resolved);
                    if !cues.is_empty() {
                        return cues;
                    }
                }
            }
        }

        if !is_bitmap_sub_codec(track.codec.as_deref()) {
            if let Some(media) = media_path.as_deref().filter(|p| p.is_file()) {
                let map_spec = if let Some(ff_idx) = track.ff_index {
                    Some(format!("0:{ff_idx}"))
                } else {
                    track.track_id.map(|id| format!("0:s:{}", id.saturating_sub(1)))
                };
                if let Some(map_arg) = map_spec {
                    let is_ass = track
                        .codec
                        .as_deref()
                        .is_some_and(|c| matches!(c.to_ascii_lowercase().as_str(), "ass" | "ssa"));
                    let ext = if is_ass { "ass" } else { "srt" };

                    let mut hasher = DefaultHasher::new();
                    media.to_string_lossy().hash(&mut hasher);
                    map_arg.hash(&mut hasher);
                    ext.hash(&mut hasher);
                    if let Ok(meta) = fs::metadata(media) {
                        meta.len().hash(&mut hasher);
                    }
                    let hash = hasher.finish();
                    let cache_dir = std::env::temp_dir().join("yomichan_mpv_subs");
                    let _ = fs::create_dir_all(&cache_dir);
                    let cached_path = cache_dir.join(format!("track_{hash:016x}.{ext}"));
                    if !cached_path.is_file() {
                        let tmp_path = cache_dir.join(format!("track_{hash:016x}.{ext}.tmp"));
                        let media_str = media.to_string_lossy();
                        let tmp_str = tmp_path.to_string_lossy();
                        let ok = if is_ass {
                            Command::new("ffmpeg")
                                .args([
                                    "-y",
                                    "-i",
                                    media_str.as_ref(),
                                    "-map",
                                    &map_arg,
                                    "-c:s",
                                    "copy",
                                    "-f",
                                    "ass",
                                    tmp_str.as_ref(),
                                ])
                                .output()
                        } else {
                            Command::new("ffmpeg")
                                .args([
                                    "-y",
                                    "-i",
                                    media_str.as_ref(),
                                    "-map",
                                    &map_arg,
                                    "-f",
                                    "srt",
                                    tmp_str.as_ref(),
                                ])
                                .output()
                        };
                        let valid = ok.is_ok_and(|out| out.status.success())
                            && fs::metadata(&tmp_path).is_ok_and(|m| m.len() > 0);
                        if valid {
                            let _ = fs::rename(&tmp_path, &cached_path);
                        } else {
                            let _ = fs::remove_file(&tmp_path);
                        }
                    }
                    if cached_path.is_file() {
                        let cues = parse_sub_file(&cached_path);
                        if !cues.is_empty() {
                            return cues;
                        }
                    }
                }
            }
        }
    }

    if let Some(media) = media_path.as_deref() {
        if let Some(parent) = media.parent() {
            if let Some(stem) = media.file_stem().and_then(|s| s.to_str()) {
                for ext in ["srt", "ass", "ssa", "vtt"] {
                    let candidate = parent.join(format!("{stem}.{ext}"));
                    if candidate.is_file() {
                        let cues = parse_sub_file(&candidate);
                        if !cues.is_empty() {
                            return cues;
                        }
                    }
                }
            }
        }
    }

    Vec::new()
}

fn is_cjk_char(ch: char) -> bool {
    ch as u32 >= 0x3000
}

fn join_subtitle_parts(parts: &[&str]) -> String {
    if parts.is_empty() {
        return String::new();
    }
    let mut joined = String::from(parts[0]);
    for part in &parts[1..] {
        let prev_cjk = joined.chars().last().is_some_and(is_cjk_char);
        let next_cjk = part.chars().next().is_some_and(is_cjk_char);
        if !(prev_cjk && next_cjk) {
            joined.push(' ');
        }
        joined.push_str(part);
    }
    joined
}

/// Target timestamp and joined subtitle text for a subtitle-seek stop.
#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleSeekStop {
    pub target_pos: f64,
    pub text: String,
}

/// Merges all cues overlapping `[start_sec, end_sec]` (after shifting cue timings by `sub_delay`),
/// returning `(joined_text, cue_count)`.
pub fn merge_cues_in_range(
    cues: &[SubtitleCue],
    start_sec: f64,
    end_sec: f64,
    sub_delay: f64,
) -> (String, usize) {
    let mut parts: Vec<&str> = Vec::new();
    for cue in cues {
        let cs = cue.start + sub_delay;
        let ce = cue.end + sub_delay;
        let overlap = ce.min(end_sec) - cs.max(start_sec);
        if overlap <= 0.0 {
            continue;
        }
        let cue_dur = (ce - cs).max(0.0);
        let mid = (cs + ce) * 0.5;
        let significant = overlap >= 0.20
            || (cue_dur > 0.0 && overlap / cue_dur >= 0.25)
            || (mid >= start_sec && mid <= end_sec);
        if !significant {
            continue;
        }
        let text = cue.text.trim();
        if text.is_empty() {
            continue;
        }
        if parts.last().is_some_and(|prev| *prev == text) {
            continue;
        }
        parts.push(text);
    }

    if parts.is_empty() {
        return (String::new(), 0);
    }

    let count = parts.len();
    let joined = join_subtitle_parts(&parts);

    (joined, count)
}

fn normalize_subtitle_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn build_subtitle_stops(cues: &[SubtitleCue], sub_delay: f64) -> Vec<(f64, f64, String)> {
    let mut shifted: Vec<(f64, f64, &str)> = cues
        .iter()
        .filter_map(|cue| {
            let s = (cue.start + sub_delay).max(0.0);
            let e = cue.end + sub_delay;
            if e <= 0.0 || e <= s {
                return None;
            }
            Some((s, e, cue.text.trim()))
        })
        .collect();
    if shifted.is_empty() {
        return Vec::new();
    }
    shifted.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

    let mut stops: Vec<(f64, f64, Vec<&str>)> = Vec::with_capacity(shifted.len());
    for (s, e, text) in shifted {
        if let Some(prev) = stops.last_mut() {
            if (s - prev.0).abs() < 0.06 {
                prev.1 = prev.1.max(e);
                if !text.is_empty() && !prev.2.contains(&text) {
                    prev.2.push(text);
                }
                continue;
            }
        }
        let texts = if text.is_empty() {
            Vec::new()
        } else {
            vec![text]
        };
        stops.push((s, e, texts));
    }

    stops
        .into_iter()
        .map(|(s, e, texts)| (s, e, join_subtitle_parts(&texts)))
        .collect()
}

fn format_surrounding_context(before: &[String], after: &[String]) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();
    if !before.is_empty() {
        let mut s = String::from("Previous lines:");
        for line in before {
            s.push_str("\n- ");
            s.push_str(line);
        }
        sections.push(s);
    }
    if !after.is_empty() {
        let header = if after.len() == 1 {
            "Next line:"
        } else {
            "Next lines:"
        };
        let mut s = String::from(header);
        for line in after {
            s.push_str("\n- ");
            s.push_str(line);
        }
        sections.push(s);
    }
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n"))
    }
}

/// Extracts surrounding subtitle dialogue lines around `current_pos` (shifted by `sub_delay`)
/// for read-only LLM disambiguation context.
pub fn surrounding_subtitle_context(
    cues: &[SubtitleCue],
    current_pos: f64,
    sub_delay: f64,
    current_text: &str,
    before_count: usize,
    after_count: usize,
) -> Option<String> {
    if (before_count == 0 && after_count == 0) || cues.is_empty() {
        return None;
    }
    let stops = build_subtitle_stops(cues, sub_delay);
    if stops.is_empty() {
        return None;
    }

    let cur_norm = normalize_subtitle_line(current_text);
    let overlapping: Vec<usize> = stops
        .iter()
        .enumerate()
        .filter_map(|(idx, (s, e, _))| {
            (*s <= current_pos + 0.05 && current_pos <= *e + 0.05).then_some(idx)
        })
        .collect();

    let cur_idx = if !overlapping.is_empty() {
        let matched = if !cur_norm.is_empty() {
            overlapping.iter().copied().find(|&idx| {
                let stop_norm = normalize_subtitle_line(&stops[idx].2);
                !stop_norm.is_empty()
                    && (stop_norm == cur_norm
                        || stop_norm.contains(&cur_norm)
                        || cur_norm.contains(&stop_norm))
            })
        } else {
            None
        };
        matched.unwrap_or_else(|| *overlapping.last().unwrap())
    } else {
        stops.iter().rposition(|(s, _, _)| *s <= current_pos + 0.05)?
    };

    let mut before: Vec<String> = Vec::new();
    let mut prev_anchor_start = stops[cur_idx].0;
    for idx in (0..cur_idx).rev() {
        if before.len() >= before_count {
            break;
        }
        let (cs, ce, ref raw_text) = stops[idx];
        if prev_anchor_start - ce > 45.0 {
            break;
        }
        let norm = normalize_subtitle_line(raw_text);
        if norm.is_empty() || norm == cur_norm {
            continue;
        }
        if before.last().is_some_and(|last| last == &norm) {
            prev_anchor_start = prev_anchor_start.min(cs);
            continue;
        }
        before.push(norm);
        prev_anchor_start = prev_anchor_start.min(cs);
    }
    before.reverse();

    let mut after: Vec<String> = Vec::new();
    let mut prev_anchor_end = stops[cur_idx].1;
    for &(cs, ce, ref raw_text) in &stops[(cur_idx + 1)..] {
        if after.len() >= after_count {
            break;
        }
        if cs - prev_anchor_end > 20.0 {
            break;
        }
        let norm = normalize_subtitle_line(raw_text);
        if norm.is_empty() || norm == cur_norm {
            continue;
        }
        if after.last().is_some_and(|last| last == &norm) {
            prev_anchor_end = prev_anchor_end.max(ce);
            continue;
        }
        after.push(norm);
        prev_anchor_end = prev_anchor_end.max(ce);
    }

    format_surrounding_context(&before, &after)
}

/// Formats up to `before_count` recent subtitle history lines (used as a fallback when
/// timed cues cannot be loaded, e.g. bitmap/PGS tracks).
pub fn format_recent_history_context(
    history: &[String],
    current_text: &str,
    before_count: usize,
) -> Option<String> {
    if before_count == 0 || history.is_empty() {
        return None;
    }
    let cur_norm = normalize_subtitle_line(current_text);
    let mut before: Vec<String> = Vec::new();
    for raw in history.iter().rev() {
        if before.len() >= before_count {
            break;
        }
        let norm = normalize_subtitle_line(raw);
        if norm.is_empty() {
            continue;
        }
        if before.is_empty() && norm == cur_norm {
            continue;
        }
        if before.last().is_some_and(|last| last == &norm) {
            continue;
        }
        before.push(norm);
    }
    before.reverse();
    format_surrounding_context(&before, &[])
}

/// Computes the exact seek timestamp (in seconds) and deduplicated subtitle text for jumping
/// `delta` subtitle cues relative to `current_pos`, shifting cue timings by `sub_delay`.
///
/// Merges near-simultaneous cues (e.g., stacked ASS layers) into single seek stops and adds
/// a tiny lead-in past the cue boundary so `mpv` immediately displays the subtitle while paused.
pub fn find_subtitle_seek_stop(
    cues: &[SubtitleCue],
    current_pos: f64,
    sub_delay: f64,
    delta: i32,
) -> Option<SubtitleSeekStop> {
    if delta == 0 || cues.is_empty() {
        return None;
    }

    let stops = build_subtitle_stops(cues, sub_delay);
    if stops.is_empty() {
        return None;
    }

    let stop_at = |idx: usize| -> SubtitleSeekStop {
        let (s, e, ref text) = stops[idx];
        let dur = (e - s).max(0.0);
        let mut lead = (dur * 0.25).min(0.05);
        if let Some(&(next_s, _, _)) = stops.get(idx + 1) {
            lead = lead.min(((next_s - s) * 0.4).max(0.0));
        }
        SubtitleSeekStop {
            target_pos: (s + lead).max(0.0),
            text: text.clone(),
        }
    };

    let last_started = stops.iter().rposition(|(s, _, _)| *s <= current_pos + 0.005);

    if delta > 0 {
        let first_after = last_started.map_or(0, |i| i + 1);
        let target_idx = first_after.saturating_add((delta - 1) as usize);
        if target_idx < stops.len() {
            Some(stop_at(target_idx))
        } else {
            None
        }
    } else {
        let last_idx = last_started?;
        let steps = delta.unsigned_abs() as usize;
        let (s, e, _) = stops[last_idx];
        let inside_current = current_pos <= e || (current_pos - s) <= 0.25;
        let target_idx = if inside_current {
            last_idx.saturating_sub(steps)
        } else {
            last_idx.saturating_sub(steps - 1)
        };
        Some(stop_at(target_idx))
    }
}

/// Computes the exact seek timestamp (in seconds) for jumping `delta` subtitle cues
/// relative to `current_pos`, shifting cue timings by `sub_delay`.
#[cfg(test)]
pub fn find_subtitle_seek_target(
    cues: &[SubtitleCue],
    current_pos: f64,
    sub_delay: f64,
    delta: i32,
) -> Option<f64> {
    find_subtitle_seek_stop(cues, current_pos, sub_delay, delta).map(|s| s.target_pos)
}

#[cfg(test)]
mod tests {
    use super::{
        SubtitleCue, find_subtitle_seek_stop, find_subtitle_seek_target,
        format_recent_history_context, merge_cues_in_range, parse_ass, parse_srt_or_vtt,
        surrounding_subtitle_context,
    };

    #[test]
    fn parses_srt_and_merges_across_extended_bounds() {
        let srt = "\u{feff}1\r\n00:14:21,000 --> 00:14:23,500\r\n<i>hello</i> my name is\r\n\r\n2\r\n00:14:23,700 --> 00:14:29,800\r\nahmed al raquim\nal salim\r\n";
        let cues = parse_srt_or_vtt(srt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "hello my name is");
        assert_eq!(cues[1].text, "ahmed al raquim al salim");

        // Initial padding shouldn't swallow the second cue
        let (single, count1) = merge_cues_in_range(&cues, 860.85, 863.65, 0.0);
        assert_eq!(count1, 1);
        assert_eq!(single, "hello my name is");

        // Extending End across 14:23 -> 14:30 appends the second cue seamlessly
        let (merged, count2) = merge_cues_in_range(&cues, 861.0, 870.0, 0.0);
        assert_eq!(count2, 2);
        assert_eq!(merged, "hello my name is ahmed al raquim al salim");

        // Sub-delay shift moves cues forward (861..863.5 -> 863..865.5, next at 865.7)
        let (shifted, count_shift) = merge_cues_in_range(&cues, 863.2, 865.2, 2.0);
        assert_eq!(count_shift, 1);
        assert_eq!(shifted, "hello my name is");
    }

    #[test]
    fn parses_ass_dedups_layers_and_joins_cjk() {
        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:10.00,0:00:12.00,Default,,0,0,0,,{\\an8}日本語が\nDialogue: 1,0:00:10.00,0:00:12.00,Border,,0,0,0,,日本語が\nDialogue: 0,0:00:12.10,0:00:14.00,Default,,0,0,0,,上手\\Nですね\n";
        let cues = parse_ass(ass);
        assert_eq!(cues.len(), 3);
        let (merged, count) = merge_cues_in_range(&cues, 10.0, 14.0, 0.0);
        assert_eq!(count, 2);
        assert_eq!(merged, "日本語が上手 ですね");
    }

    #[test]
    fn strips_ass_vector_drawings_while_keeping_pos_text() {
        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.00,Sign,,0,0,0,,{\\p1}m 0 0 l 100 0 100 100{\\p0}\nDialogue: 0,0:00:04.00,0:00:06.00,Default,,0,0,0,,{\\pos(320,200)}看板テキスト\nDialogue: 0,0:00:07.00,0:00:09.00,Mix,,0,0,0,,{\\p1}m 0 0{\\p0}本物\n";
        let cues = parse_ass(ass);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "看板テキスト");
        assert!((cues[0].start - 4.0).abs() < 1e-6);
        assert_eq!(cues[1].text, "本物");
    }

    #[test]
    fn seeks_forward_and_backward_reliably_across_edges() {
        let cues = vec![
            SubtitleCue {
                start: 10.0,
                end: 12.0,
                text: "one".into(),
            },
            // Duplicate simultaneous ASS layer
            SubtitleCue {
                start: 10.02,
                end: 12.5,
                text: "one shadow".into(),
            },
            // Back-to-back cue with zero gap
            SubtitleCue {
                start: 12.5,
                end: 15.0,
                text: "two".into(),
            },
            // Overlapping long sign + dialogue
            SubtitleCue {
                start: 20.0,
                end: 30.0,
                text: "sign".into(),
            },
            SubtitleCue {
                start: 22.0,
                end: 24.0,
                text: "three".into(),
            },
        ];

        // Zero delta -> None
        assert_eq!(find_subtitle_seek_target(&cues, 11.0, 0.0, 0), None);

        // Before first cue -> next goes to first cue (+lead)
        let t0 = find_subtitle_seek_target(&cues, 2.0, 0.0, 1).unwrap();
        assert!((t0 - 10.05).abs() < 1e-6, "got {t0}");
        // Prev before first cue -> None
        assert_eq!(find_subtitle_seek_target(&cues, 2.0, 0.0, -1), None);

        // Chain forward through every distinct stop
        let t1 = find_subtitle_seek_target(&cues, t0, 0.0, 1).unwrap();
        assert!((t1 - 12.55).abs() < 1e-6, "got {t1}");
        let t2 = find_subtitle_seek_target(&cues, t1, 0.0, 1).unwrap();
        assert!((t2 - 20.05).abs() < 1e-6, "got {t2}");
        let t3 = find_subtitle_seek_target(&cues, t2, 0.0, 1).unwrap();
        assert!((t3 - 22.05).abs() < 1e-6, "got {t3}");
        // After last stop -> forward returns None
        assert_eq!(find_subtitle_seek_target(&cues, t3, 0.0, 1), None);
        assert_eq!(find_subtitle_seek_target(&cues, 50.0, 0.0, 1), None);

        // Chain backward from inside last cue
        let b2 = find_subtitle_seek_target(&cues, t3, 0.0, -1).unwrap();
        assert!((b2 - 20.05).abs() < 1e-6, "got {b2}");
        let b1 = find_subtitle_seek_target(&cues, b2, 0.0, -1).unwrap();
        assert!((b1 - 12.55).abs() < 1e-6, "got {b1}");
        let b0 = find_subtitle_seek_target(&cues, b1, 0.0, -1).unwrap();
        assert!((b0 - 10.05).abs() < 1e-6, "got {b0}");
        // Prev from inside first cue clamps to first cue
        let b_clamp = find_subtitle_seek_target(&cues, b0, 0.0, -1).unwrap();
        assert!((b_clamp - 10.05).abs() < 1e-6, "got {b_clamp}");

        // In gap after cue (17.0, after stop [12.5..15.0]): prev goes to that just-passed cue
        let gap_prev = find_subtitle_seek_target(&cues, 17.0, 0.0, -1).unwrap();
        assert!((gap_prev - 12.55).abs() < 1e-6, "got {gap_prev}");

        // After all cues (50.0): prev goes to last cue
        let end_prev = find_subtitle_seek_target(&cues, 50.0, 0.0, -1).unwrap();
        assert!((end_prev - 22.05).abs() < 1e-6, "got {end_prev}");

        // Multi-step delta
        let jump2 = find_subtitle_seek_target(&cues, t0, 0.0, 2).unwrap();
        assert!((jump2 - 20.05).abs() < 1e-6, "got {jump2}");
        let back2 = find_subtitle_seek_target(&cues, t3, 0.0, -2).unwrap();
        assert!((back2 - 12.55).abs() < 1e-6, "got {back2}");

        // Sub delay shifts stops forward by +1.5s
        let delayed = find_subtitle_seek_target(&cues, 11.0, 1.5, 1).unwrap();
        assert!((delayed - 11.55).abs() < 1e-6, "got {delayed}");
    }

    #[test]
    fn find_subtitle_seek_stop_returns_deduped_text_and_target() {
        let latin_cues = vec![
            SubtitleCue {
                start: 1.0,
                end: 3.0,
                text: "Ich weiß nicht,".into(),
            },
            SubtitleCue {
                start: 3.1,
                end: 5.0,
                text: "ob er morgen".into(),
            },
            SubtitleCue {
                start: 3.12,
                end: 5.0,
                text: "ob er morgen".into(),
            },
            SubtitleCue {
                start: 3.13,
                end: 5.0,
                text: "kommt.".into(),
            },
        ];
        let stop = find_subtitle_seek_stop(&latin_cues, 1.5, 0.0, 1).unwrap();
        assert!((stop.target_pos - 3.15).abs() < 1e-6);
        assert_eq!(stop.text, "ob er morgen kommt.");

        let cjk_cues = vec![
            SubtitleCue {
                start: 1.0,
                end: 2.5,
                text: "今日は".into(),
            },
            SubtitleCue {
                start: 2.6,
                end: 4.5,
                text: "雨が".into(),
            },
            SubtitleCue {
                start: 2.62,
                end: 4.5,
                text: "雨が".into(),
            },
            SubtitleCue {
                start: 2.64,
                end: 4.5,
                text: "降る。".into(),
            },
        ];
        let cjk_stop = find_subtitle_seek_stop(&cjk_cues, 1.5, 0.0, 1).unwrap();
        assert!((cjk_stop.target_pos - 2.65).abs() < 1e-6);
        assert_eq!(cjk_stop.text, "雨が降る。");
    }

    #[test]
    fn extracts_surrounding_subtitle_context_and_respects_gaps() {
        let cues = vec![
            SubtitleCue {
                start: 1.0,
                end: 3.0,
                text: "Too far back".into(),
            },
            SubtitleCue {
                start: 60.0,
                end: 62.0,
                text: "Vegeta...".into(),
            },
            SubtitleCue {
                start: 62.5,
                end: 64.5,
                text: "Ese poder es increíble.".into(),
            },
            // Duplicate simultaneous ASS layer
            SubtitleCue {
                start: 62.52,
                end: 64.5,
                text: "Ese poder es increíble.".into(),
            },
            SubtitleCue {
                start: 65.0,
                end: 66.5,
                text: "No puedo creerlo.".into(),
            },
            SubtitleCue {
                start: 67.0,
                end: 68.5,
                text: "¡Vacinante!".into(),
            },
            SubtitleCue {
                start: 69.0,
                end: 71.0,
                text: "¿Cómo es posible?".into(),
            },
            SubtitleCue {
                start: 100.0,
                end: 102.0,
                text: "Too far ahead".into(),
            },
        ];

        let ctx = surrounding_subtitle_context(&cues, 67.5, 0.0, "¡Vacinante!", 3, 1).unwrap();
        assert_eq!(
            ctx,
            "Previous lines:\n- Vegeta...\n- Ese poder es increíble.\n- No puedo creerlo.\nNext line:\n- ¿Cómo es posible?"
        );

        // Gap > 45s before stops backward walk even when asking for more lines
        let ctx_more = surrounding_subtitle_context(&cues, 67.5, 0.0, "¡Vacinante!", 5, 2).unwrap();
        assert!(!ctx_more.contains("Too far back"));
        assert!(!ctx_more.contains("Too far ahead"));

        // Zero before & after -> None
        assert_eq!(
            surrounding_subtitle_context(&cues, 67.5, 0.0, "¡Vacinante!", 0, 0),
            None
        );
    }

    #[test]
    fn anchors_surrounding_context_on_matching_overlapping_dialogue() {
        let cues = vec![
            SubtitleCue {
                start: 10.0,
                end: 20.0,
                text: "Long episode sign".into(),
            },
            SubtitleCue {
                start: 11.0,
                end: 13.0,
                text: "First spoken line".into(),
            },
            SubtitleCue {
                start: 13.5,
                end: 15.5,
                text: "Current spoken line".into(),
            },
            SubtitleCue {
                start: 16.0,
                end: 18.0,
                text: "Next spoken line".into(),
            },
        ];

        let ctx =
            surrounding_subtitle_context(&cues, 14.0, 0.0, "Current spoken line", 2, 1).unwrap();
        assert_eq!(
            ctx,
            "Previous lines:\n- Long episode sign\n- First spoken line\nNext line:\n- Next spoken line"
        );
    }

    #[test]
    fn formats_recent_history_skipping_current_tail() {
        let history = vec![
            "Line 1".to_string(),
            "Line 2".to_string(),
            "Line 2".to_string(),
            "Line 3".to_string(),
            "Current line".to_string(),
        ];
        assert_eq!(
            format_recent_history_context(&history, "Current   line", 2),
            Some("Previous lines:\n- Line 2\n- Line 3".to_string())
        );
        assert_eq!(format_recent_history_context(&history, "Current line", 0), None);
    }
}
