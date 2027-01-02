use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use ycdrs_ipc::{
    CardUpdated, DraftNotePayload, IpcClient, IpcResponse, TermDictionaryEntry,
    UpdateLastCardTarget, payload_from_entry,
};

use crate::config::{MediaImageFormat, MpvConfig};
use crate::mpv_ipc::MpvState;

/// Exact media extraction range and format parameters for a mined note.
#[derive(Clone, Debug)]
pub struct ClipExtractOptions {
    pub start_sec: f64,
    pub end_sec: f64,
    pub image_format: MediaImageFormat,
    pub anim_fps: u32,
    pub media_width: u32,
    pub anim_max_duration_ms: u32,
    pub record_audio: bool,
    pub record_image: bool,
}

impl ClipExtractOptions {
    /// Builds default capture bounds from `mpv_state`'s current subtitle timing and `config`.
    pub fn from_mpv_state(mpv_state: &MpvState, config: &MpvConfig) -> Option<Self> {
        let (start, end) = (mpv_state.sub_start?, mpv_state.sub_end?);
        if end <= start {
            return None;
        }
        let pad = f64::from(config.audio_padding_ms) / 1000.0;
        Some(Self {
            start_sec: (start - pad).max(0.0),
            end_sec: end + pad,
            image_format: config.image_format,
            anim_fps: config.anim_fps,
            media_width: config.media_width,
            anim_max_duration_ms: config.anim_max_duration_ms,
            record_audio: config.record_audio,
            record_image: config.record_image,
        })
    }
}

/// Computes the effective end timestamp for GIF / Animated WebP captures,
/// honoring `anim_max_duration_ms` (`0` = full clip).
pub fn effective_anim_end(start: f64, end: f64, anim_max_duration_ms: u32) -> f64 {
    let min_end = start + 0.05;
    let clamped_end = end.max(min_end);
    if anim_max_duration_ms == 0 {
        clamped_end
    } else {
        let max_dur = f64::from(anim_max_duration_ms) / 1000.0;
        (start + max_dur).min(clamped_end).max(min_end)
    }
}

const MEDIA_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "webm", "mov", "avi", "m4v", "ts", "m2ts", "flv", "wmv", "ogv", "mpg", "mpeg",
    "mp3", "m4a", "flac", "ogg", "opus", "wav",
];

/// Formats seconds to `MM:SS.cc` (or `H:MM:SS.cc`) with 10ms precision.
pub fn format_ts_10ms(sec: f64) -> String {
    let clamped = sec.max(0.0);
    let total_cs = (clamped * 100.0).round() as u64;
    let cs = total_cs % 100;
    let total_secs = total_cs / 100;
    let s = total_secs % 60;
    let m = (total_secs / 60) % 60;
    let h = total_secs / 3600;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{cs:02}")
    } else {
        format!("{m:02}:{s:02}.{cs:02}")
    }
}

/// Formats seconds to `MM:SS` (or `H:MM:SS`) rounded to the nearest whole second for Anki tags.
pub fn format_tag_time(sec: f64) -> String {
    let clamped = sec.max(0.0);
    let total_secs = clamped.round() as u64;
    let s = total_secs % 60;
    let m = (total_secs / 60) % 60;
    let h = total_secs / 3600;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn strip_extension(name: &str, known_only: bool) -> &str {
    let path = Path::new(name);
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return name;
    };
    let should_strip = if known_only {
        MEDIA_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    } else {
        !ext.is_empty() && ext.len() <= 5 && ext.chars().all(|c| c.is_ascii_alphanumeric())
    };
    if should_strip {
        path.file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(name)
    } else {
        name
    }
}

pub(crate) fn extract_video_name(mpv_state: &MpvState) -> Option<&str> {
    if let Some(path) = mpv_state
        .media_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains("://"))
    {
        if let Some(file_name) = Path::new(path).file_name().and_then(|n| n.to_str()) {
            let stripped = strip_extension(file_name, false);
            if !stripped.is_empty() {
                return Some(stripped);
            }
        }
    }

    mpv_state
        .media_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|title| strip_extension(title, true))
        .filter(|s| !s.is_empty())
}

fn sanitize_tag_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_underscore = false;

    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_underscore = false;
        } else if !out.is_empty() && !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }

    if prev_underscore {
        out.pop();
    }
    out
}

/// Builds a `<sanitized_video_name>_<MM:SS>` Anki tag (or just `<sanitized_video_name>` when
/// no finite timestamp is available).
pub fn video_source_tag(mpv_state: &MpvState, timestamp_sec: Option<f64>) -> Option<String> {
    let name = sanitize_tag_segment(extract_video_name(mpv_state)?);
    if name.is_empty() {
        return None;
    }
    match timestamp_sec.filter(|s| s.is_finite()) {
        Some(sec) => Some(format!("{name}_{}", format_tag_time(sec))),
        None => Some(name),
    }
}

/// Builds deduplicated tags (`["mpv", "<video>_<time>"]`) for a note mined from `mpv`.
pub fn build_mpv_tags(mpv_state: &MpvState, timestamp_sec: Option<f64>) -> Vec<String> {
    let mut tags = vec!["mpv".to_string()];
    if let Some(source_tag) = video_source_tag(mpv_state, timestamp_sec) {
        if !tags.contains(&source_tag) {
            tags.push(source_tag);
        }
    }
    tags
}

/// Host IPC backend connecting `yomichan-mpv` to a running `yomichan-app` instance.
#[derive(Clone)]
pub struct LookupBackend {
    client: IpcClient,
    stats_reporter: Option<crate::stats_reporter::MpvStatsReporter>,
}

impl LookupBackend {
    pub fn new(client: IpcClient) -> Self {
        Self {
            client,
            stats_reporter: None,
        }
    }

    pub fn with_stats_reporter(
        mut self,
        reporter: crate::stats_reporter::MpvStatsReporter,
    ) -> Self {
        self.stats_reporter = Some(reporter);
        self
    }

    pub fn client(&self) -> &IpcClient {
        &self.client
    }

    pub fn stats_reporter(&self) -> Option<&crate::stats_reporter::MpvStatsReporter> {
        self.stats_reporter.as_ref()
    }

    pub fn lookup_query(&self, query: &str) -> anyhow::Result<Vec<TermDictionaryEntry>> {
        match self.client.lookup(query, None)? {
            IpcResponse::LookupResult { entries, .. } => Ok(entries),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected IPC lookup response: {other:?}"),
        }
    }

    pub fn mine_entry(
        &self,
        entry: &TermDictionaryEntry,
        sentence: Option<&str>,
        mpv_state: &MpvState,
        config: &MpvConfig,
        clip: Option<&ClipExtractOptions>,
    ) -> anyhow::Result<String> {
        let effective_clip = clip
            .cloned()
            .or_else(|| ClipExtractOptions::from_mpv_state(mpv_state, config));
        let media = match effective_clip.as_ref() {
            Some(c) => extract_media(mpv_state, c),
            None => ExtractedMedia::default(),
        };
        let timestamp_sec = clip
            .map(|c| c.start_sec)
            .or(mpv_state.sub_start)
            .or(mpv_state.time_pos);
        let tags = build_mpv_tags(mpv_state, timestamp_sec);

        self.submit_entry_with_media(
            entry,
            sentence,
            &media,
            tags,
            extract_video_name(mpv_state),
        )
    }

    fn build_clip_payload(
        &self,
        entry: Option<&TermDictionaryEntry>,
        term: &str,
        sentence: &str,
        media: &ExtractedMedia,
        tags: Vec<String>,
    ) -> DraftNotePayload {
        let trimmed_term = term.trim();
        let sentence_opt = (!sentence.trim().is_empty()).then_some(sentence);
        let audio_str = media.audio.as_deref().and_then(|p| p.to_str());
        let image_str = media.image.as_deref().and_then(|p| p.to_str());

        let append_tags = |payload: &mut DraftNotePayload, tags: Vec<String>| {
            for tag in tags {
                if !payload.tags.contains(&tag) {
                    payload.tags.push(tag);
                }
            }
        };

        if let Some(entry) = entry {
            let mut payload = payload_from_entry(entry, sentence_opt, audio_str, image_str);
            append_tags(&mut payload, tags);
            return payload;
        }

        if !trimmed_term.is_empty() {
            if let Ok(entries) = self.lookup_query(trimmed_term) {
                if let Some(entry) = entries.into_iter().next() {
                    let mut payload = payload_from_entry(&entry, sentence_opt, audio_str, image_str);
                    append_tags(&mut payload, tags);
                    return payload;
                }
            }
        }

        DraftNotePayload {
            term: trimmed_term.to_string(),
            reading: String::new(),
            definition: String::new(),
            sentence: sentence_opt.map(ToOwned::to_owned),
            audio_path: audio_str.map(ToOwned::to_owned),
            image_path: image_str.map(ToOwned::to_owned),
            tags,
            serialized_entry_json: None,
            profile: None,
        }
    }

    pub fn mine_clip_card(
        &self,
        term: &str,
        sentence: &str,
        mpv_state: &MpvState,
        config: &MpvConfig,
        clip: &ClipExtractOptions,
    ) -> anyhow::Result<String> {
        let _ = config;
        let tags = build_mpv_tags(mpv_state, Some(clip.start_sec));
        let media = extract_media(mpv_state, clip);
        let payload = self.build_clip_payload(None, term, sentence, &media, tags);
        self.client.queue_anki_draft(payload)?;
        if let (Some(rep), Some(subj)) = (&self.stats_reporter, extract_video_name(mpv_state)) {
            rep.record_mine(subj.to_string());
        }
        Ok("Sent to Host".to_string())
    }

    pub fn overwrite_anki_note(
        &self,
        note_id: i64,
        entry: Option<&TermDictionaryEntry>,
        term: &str,
        sentence: &str,
        mpv_state: &MpvState,
        clip: &ClipExtractOptions,
    ) -> anyhow::Result<String> {
        let tags = build_mpv_tags(mpv_state, Some(clip.start_sec));
        let media = extract_media(mpv_state, clip);
        let payload = self.build_clip_payload(entry, term, sentence, &media, tags);
        let CardUpdated { term, .. } = self.client.overwrite_anki_note(note_id, payload)?;
        if term.trim().is_empty() {
            Ok(format!("Overwrote Anki Note ({note_id})"))
        } else {
            Ok(format!("Overwrote {} in Anki", term.trim()))
        }
    }

    pub fn update_last_card(
        &self,
        sentence: &str,
        mpv_state: &MpvState,
        clip: &ClipExtractOptions,
        target: UpdateLastCardTarget,
    ) -> anyhow::Result<String> {
        let media = extract_media(mpv_state, clip);
        let tags = build_mpv_tags(mpv_state, Some(clip.start_sec));
        let sentence_opt = (!sentence.trim().is_empty()).then(|| sentence.to_string());
        let audio_path = media
            .audio
            .as_deref()
            .and_then(|p| p.to_str())
            .map(ToOwned::to_owned);
        let image_path = media
            .image
            .as_deref()
            .and_then(|p| p.to_str())
            .map(ToOwned::to_owned);

        let CardUpdated {
            target: resolved_target,
            id: _id,
            term,
        } = self.client.update_last_card_with_target(
            sentence_opt,
            audio_path,
            image_path,
            tags,
            target,
        )?;
        let base = if resolved_target == "draft" {
            "Updated Saved Note"
        } else {
            "Updated Anki Note"
        };
        if term.trim().is_empty() {
            Ok(base.to_string())
        } else {
            Ok(format!("{base}: {}", term.trim()))
        }
    }

    fn submit_entry_with_media(
        &self,
        entry: &TermDictionaryEntry,
        sentence: Option<&str>,
        media: &ExtractedMedia,
        tags: Vec<String>,
        subject: Option<&str>,
    ) -> anyhow::Result<String> {
        let mut payload = payload_from_entry(
            entry,
            sentence,
            media.audio.as_deref().and_then(|p| p.to_str()),
            media.image.as_deref().and_then(|p| p.to_str()),
        );
        for tag in tags {
            if !payload.tags.contains(&tag) {
                payload.tags.push(tag);
            }
        }
        self.client.queue_anki_draft(payload)?;
        if let (Some(rep), Some(subj)) = (&self.stats_reporter, subject) {
            rep.record_mine(subj.to_string());
        }
        Ok("Sent to Host".to_string())
    }
}

#[derive(Default)]
struct ExtractedMedia {
    audio: Option<PathBuf>,
    image: Option<PathBuf>,
}

fn extract_media(mpv_state: &MpvState, clip: &ClipExtractOptions) -> ExtractedMedia {
    let Some(media_path) = mpv_state.resolved_media_path() else {
        return ExtractedMedia::default();
    };
    if !media_path.is_file() {
        return ExtractedMedia::default();
    }
    let media_path_cow = media_path.to_string_lossy();
    let media_path_str = media_path_cow.as_ref();

    let start = clip.start_sec.max(0.0);
    let end = clip.end_sec.max(start + 0.05);

    let out_dir = std::env::temp_dir().join("yomichan_mpv_media");
    if fs::create_dir_all(&out_dir).is_err() {
        return ExtractedMedia::default();
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let audio = if clip.record_audio {
        let audio_path = out_dir.join(format!("clip_{stamp}.mp3"));
        let ok = run_tool(
            "ffmpeg",
            &[
                "-y".to_string(),
                "-ss".to_string(),
                format!("{start:.3}"),
                "-to".to_string(),
                format!("{end:.3}"),
                "-i".to_string(),
                media_path_str.to_string(),
                "-vn".to_string(),
                "-acodec".to_string(),
                "libmp3lame".to_string(),
                "-ab".to_string(),
                "128k".to_string(),
                audio_path.to_string_lossy().into_owned(),
            ],
        );
        ok.then_some(audio_path)
    } else {
        None
    };

    let image = if clip.record_image {
        let width = clip.media_width.clamp(240, 1920);
        let fps = clip.anim_fps.clamp(4, 30);
        let anim_end = effective_anim_end(start, end, clip.anim_max_duration_ms);
        match clip.image_format {
            MediaImageFormat::StillJpeg => {
                extract_still_jpeg(media_path_str, &out_dir, stamp, start, end, width)
            }
            MediaImageFormat::Gif => {
                extract_gif(media_path_str, &out_dir, stamp, start, anim_end, width, fps)
            }
            MediaImageFormat::AnimatedWebp => extract_animated_webp(
                media_path_str,
                &out_dir,
                stamp,
                start,
                anim_end,
                width,
                fps,
            ),
        }
    } else {
        None
    };

    ExtractedMedia { audio, image }
}

fn extract_still_jpeg(
    media_path: &str,
    out_dir: &Path,
    stamp: u128,
    start: f64,
    end: f64,
    width: u32,
) -> Option<PathBuf> {
    let mid = (start + end) * 0.5;
    let image_path = out_dir.join(format!("frame_{stamp}.jpg"));
    let ok = run_tool(
        "ffmpeg",
        &[
            "-y".to_string(),
            "-ss".to_string(),
            format!("{mid:.3}"),
            "-i".to_string(),
            media_path.to_string(),
            "-vframes".to_string(),
            "1".to_string(),
            "-vf".to_string(),
            format!("scale={width}:-1"),
            image_path.to_string_lossy().into_owned(),
        ],
    );
    ok.then_some(image_path)
}

fn extract_gif(
    media_path: &str,
    out_dir: &Path,
    stamp: u128,
    start: f64,
    end: f64,
    width: u32,
    fps: u32,
) -> Option<PathBuf> {
    let gif_path = out_dir.join(format!("clip_{stamp}.gif"));
    let vf = format!(
        "fps={fps},scale={width}:-1:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3"
    );
    let ok = run_tool(
        "ffmpeg",
        &[
            "-y".to_string(),
            "-ss".to_string(),
            format!("{start:.3}"),
            "-to".to_string(),
            format!("{end:.3}"),
            "-i".to_string(),
            media_path.to_string(),
            "-vf".to_string(),
            vf,
            "-loop".to_string(),
            "0".to_string(),
            gif_path.to_string_lossy().into_owned(),
        ],
    );
    ok.then_some(gif_path)
}

fn extract_animated_webp(
    media_path: &str,
    out_dir: &Path,
    stamp: u128,
    start: f64,
    end: f64,
    width: u32,
    fps: u32,
) -> Option<PathBuf> {
    let webp_path = out_dir.join(format!("clip_{stamp}.webp"));
    let vf = format!("fps={fps},scale={width}:-1:flags=lanczos");

    // 1. Try direct ffmpeg libwebp_anim encoder if available in user's ffmpeg build.
    let direct_ok = run_tool(
        "ffmpeg",
        &[
            "-y".to_string(),
            "-ss".to_string(),
            format!("{start:.3}"),
            "-to".to_string(),
            format!("{end:.3}"),
            "-i".to_string(),
            media_path.to_string(),
            "-vcodec".to_string(),
            "libwebp_anim".to_string(),
            "-vf".to_string(),
            vf.clone(),
            "-lossless".to_string(),
            "0".to_string(),
            "-compression_level".to_string(),
            "4".to_string(),
            "-q:v".to_string(),
            "75".to_string(),
            "-loop".to_string(),
            "0".to_string(),
            "-an".to_string(),
            "-vsync".to_string(),
            "0".to_string(),
            webp_path.to_string_lossy().into_owned(),
        ],
    );
    if direct_ok && webp_path.is_file() {
        return Some(webp_path);
    }

    // 2. Homebrew ffmpeg often lacks libwebp; extract PNG frames + assemble with img2webp.
    let frames_dir = out_dir.join(format!("frames_{stamp}"));
    if fs::create_dir_all(&frames_dir).is_ok() {
        let pattern = frames_dir.join("frame_%04d.png");
        let frames_ok = run_tool(
            "ffmpeg",
            &[
                "-y".to_string(),
                "-ss".to_string(),
                format!("{start:.3}"),
                "-to".to_string(),
                format!("{end:.3}"),
                "-i".to_string(),
                media_path.to_string(),
                "-vf".to_string(),
                vf,
                pattern.to_string_lossy().into_owned(),
            ],
        );

        let mut frame_paths: Vec<PathBuf> = if frames_ok {
            fs::read_dir(&frames_dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
                .collect()
        } else {
            Vec::new()
        };
        frame_paths.sort();

        if !frame_paths.is_empty() {
            let frame_ms = (1000 / fps.max(1)).max(20);
            let mut args = vec![
                "-loop".to_string(),
                "0".to_string(),
                "-lossy".to_string(),
                "-q".to_string(),
                "75".to_string(),
                "-m".to_string(),
                "4".to_string(),
                "-d".to_string(),
                frame_ms.to_string(),
            ];
            for fp in &frame_paths {
                args.push(fp.to_string_lossy().into_owned());
            }
            args.push("-o".to_string());
            args.push(webp_path.to_string_lossy().into_owned());

            let img2webp_ok = run_tool("img2webp", &args);
            let _ = fs::remove_dir_all(&frames_dir);
            if img2webp_ok && webp_path.is_file() {
                return Some(webp_path);
            }
        } else {
            let _ = fs::remove_dir_all(&frames_dir);
        }
    }

    // 3. Fallback: generate GIF and convert with gif2webp if installed, otherwise keep GIF.
    let gif_path = extract_gif(media_path, out_dir, stamp, start, end, width, fps)?;
    let gif2webp_ok = run_tool(
        "gif2webp",
        &[
            "-q".to_string(),
            "75".to_string(),
            "-m".to_string(),
            "4".to_string(),
            gif_path.to_string_lossy().into_owned(),
            "-o".to_string(),
            webp_path.to_string_lossy().into_owned(),
        ],
    );
    if gif2webp_ok && webp_path.is_file() {
        let _ = fs::remove_file(&gif_path);
        Some(webp_path)
    } else {
        Some(gif_path)
    }
}

fn run_tool(program: &str, args: &[String]) -> bool {
    match Command::new(program).args(args).output() {
        Ok(out) => {
            if !out.status.success() {
                tracing::debug!(
                    "{program} failed ({}): {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                false
            } else {
                true
            }
        }
        Err(err) => {
            tracing::debug!("failed to run {program}: {err}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use ycdrs_ipc::{
        DraftNotePayload, IpcClient, IpcRequest, IpcResponse, IpcServer, UpdateLastCardTarget,
    };

    use super::{
        ClipExtractOptions, LookupBackend, build_mpv_tags, effective_anim_end, format_tag_time,
        format_ts_10ms, video_source_tag,
    };
    use crate::config::{MediaImageFormat, MpvConfig};
    use crate::mpv_ipc::MpvState;

    #[test]
    fn formats_timestamps_to_10ms() {
        assert_eq!(format_ts_10ms(-1.0), "00:00.00");
        assert_eq!(format_ts_10ms(12.345), "00:12.35");
        assert_eq!(format_ts_10ms(65.4), "01:05.40");
        assert_eq!(format_ts_10ms(3723.4), "1:02:03.40");
    }

    #[test]
    fn formats_tag_times_to_whole_seconds() {
        assert_eq!(format_tag_time(-2.5), "00:00");
        assert_eq!(format_tag_time(0.0), "00:00");
        assert_eq!(format_tag_time(12.4), "00:12");
        assert_eq!(format_tag_time(12.6), "00:13");
        assert_eq!(format_tag_time(323.0), "05:23");
        assert_eq!(format_tag_time(3723.4), "1:02:03");
    }

    #[test]
    fn builds_video_source_tags_for_local_streams_and_edge_cases() {
        let local = MpvState {
            media_path: Some("/Videos/Full Metal Alchemist Episode 1.mkv".to_string()),
            media_title: Some("Ignored Title".to_string()),
            ..Default::default()
        };
        assert_eq!(
            build_mpv_tags(&local, Some(323.0)),
            vec![
                "mpv".to_string(),
                "full_metal_alchemist_episode_1_05:23".to_string()
            ]
        );

        let release_style = MpvState {
            media_path: Some("[SubsPlease] Fullmetal Alchemist - 01 (1080p).mkv".to_string()),
            ..Default::default()
        };
        assert_eq!(
            video_source_tag(&release_style, Some(65.0)).as_deref(),
            Some("subsplease_fullmetal_alchemist_01_1080p_01:05")
        );

        let stream = MpvState {
            media_path: Some("https://example.com/watch?v=abc123".to_string()),
            media_title: Some("Full Metal Alchemist Episode 1.mkv".to_string()),
            ..Default::default()
        };
        assert_eq!(
            video_source_tag(&stream, Some(323.0)).as_deref(),
            Some("full_metal_alchemist_episode_1_05:23")
        );

        let title_with_dots = MpvState {
            media_path: Some("https://example.com/stream".to_string()),
            media_title: Some("Dr. Stone Vol.1".to_string()),
            ..Default::default()
        };
        assert_eq!(
            video_source_tag(&title_with_dots, Some(90.0)).as_deref(),
            Some("dr_stone_vol_1_01:30")
        );

        let unicode = MpvState {
            media_path: Some("鋼の錬金術師 第1話.mkv".to_string()),
            ..Default::default()
        };
        assert_eq!(
            video_source_tag(&unicode, Some(125.0)).as_deref(),
            Some("鋼の錬金術師_第1話_02:05")
        );

        assert_eq!(
            build_mpv_tags(&local, None),
            vec!["mpv".to_string(), "full_metal_alchemist_episode_1".to_string()]
        );
        assert_eq!(
            build_mpv_tags(&local, Some(f64::NAN)),
            vec!["mpv".to_string(), "full_metal_alchemist_episode_1".to_string()]
        );
        assert_eq!(build_mpv_tags(&MpvState::default(), Some(323.0)), vec!["mpv".to_string()]);

        let named_mpv = MpvState {
            media_path: Some("/tmp/mpv.mkv".to_string()),
            ..Default::default()
        };
        assert_eq!(build_mpv_tags(&named_mpv, None), vec!["mpv".to_string()]);
    }

    #[test]
    fn caps_animation_end_duration() {
        assert!((effective_anim_end(10.0, 16.0, 0) - 16.0).abs() < 1e-6);
        assert!((effective_anim_end(10.0, 11.2, 2500) - 11.2).abs() < 1e-6);
        assert!((effective_anim_end(10.0, 16.0, 2500) - 12.5).abs() < 1e-6);
    }

    #[test]
    fn mine_clip_card_sends_video_and_timestamp_tag_over_ipc() {
        let captured: Arc<Mutex<Vec<DraftNotePayload>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_srv = captured.clone();

        let server = IpcServer::start(
            "127.0.0.1:0",
            Arc::new(move |req| match req {
                IpcRequest::Lookup { text, .. } => IpcResponse::LookupResult {
                    query: text,
                    matched_text: String::new(),
                    matched_byte_len: 0,
                    entries: Vec::new(),
                },
                IpcRequest::QueueAnkiDraft { draft } => {
                    captured_srv.lock().unwrap().push(draft);
                    IpcResponse::DraftQueued { id: 1 }
                }
                other => IpcResponse::Error {
                    message: format!("unexpected request: {other:?}"),
                },
            }),
        )
        .expect("start mock IPC server");

        let backend = LookupBackend::new(IpcClient::new(server.local_addr().to_string()));
        let mpv_state = MpvState {
            media_path: Some("/anime/Full Metal Alchemist Episode 1.mkv".to_string()),
            ..Default::default()
        };
        let config = MpvConfig::default();
        let clip = ClipExtractOptions {
            start_sec: 323.0,
            end_sec: 326.0,
            image_format: MediaImageFormat::StillJpeg,
            anim_fps: 12,
            media_width: 640,
            anim_max_duration_ms: 0,
            record_audio: false,
            record_image: false,
        };

        let status = backend
            .mine_clip_card("錬金術", "等価交換だ", &mpv_state, &config, &clip)
            .expect("mine_clip_card succeeds");
        assert_eq!(status, "Sent to Host");

        let drafts = captured.lock().unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(
            drafts[0].tags,
            vec![
                "mpv".to_string(),
                "full_metal_alchemist_episode_1_05:23".to_string()
            ]
        );
    }

    #[test]
    fn update_last_card_sends_sentence_and_tags_over_ipc() {
        let captured: Arc<Mutex<Vec<(Option<String>, Vec<String>, UpdateLastCardTarget)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let captured_srv = captured.clone();

        let server = IpcServer::start(
            "127.0.0.1:0",
            Arc::new(move |req| match req {
                IpcRequest::UpdateLastCard {
                    sentence,
                    tags,
                    target,
                    ..
                } => {
                    captured_srv.lock().unwrap().push((sentence, tags, target));
                    match target {
                        UpdateLastCardTarget::Anki => IpcResponse::CardUpdated {
                            target: "anki".to_string(),
                            id: 99,
                            term: String::new(),
                        },
                        UpdateLastCardTarget::SavedNote | UpdateLastCardTarget::Auto => {
                            IpcResponse::CardUpdated {
                                target: "draft".to_string(),
                                id: 7,
                                term: "paradero".to_string(),
                            }
                        }
                    }
                }
                other => IpcResponse::Error {
                    message: format!("unexpected request: {other:?}"),
                },
            }),
        )
        .expect("start mock IPC server");

        let backend = LookupBackend::new(IpcClient::new(server.local_addr().to_string()));
        let mpv_state = MpvState {
            media_path: Some("/anime/Full Metal Alchemist Episode 1.mkv".to_string()),
            ..Default::default()
        };
        let clip = ClipExtractOptions {
            start_sec: 323.0,
            end_sec: 326.0,
            image_format: MediaImageFormat::StillJpeg,
            anim_fps: 12,
            media_width: 640,
            anim_max_duration_ms: 0,
            record_audio: false,
            record_image: false,
        };

        let status = backend
            .update_last_card(
                "¿Se conoce ya su paradero?",
                &mpv_state,
                &clip,
                UpdateLastCardTarget::SavedNote,
            )
            .expect("update_last_card SavedNote succeeds");
        assert_eq!(status, "Updated Saved Note: paradero");

        let anki_status = backend
            .update_last_card(
                "¿Se conoce ya su paradero?",
                &mpv_state,
                &clip,
                UpdateLastCardTarget::Anki,
            )
            .expect("update_last_card Anki succeeds");
        assert_eq!(anki_status, "Updated Anki Note");

        let updates = captured.lock().unwrap();
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].0.as_deref(), Some("¿Se conoce ya su paradero?"));
        assert_eq!(
            updates[0].1,
            vec![
                "mpv".to_string(),
                "full_metal_alchemist_episode_1_05:23".to_string()
            ]
        );
        assert_eq!(updates[0].2, UpdateLastCardTarget::SavedNote);
        assert_eq!(updates[1].2, UpdateLastCardTarget::Anki);
    }

    #[test]
    fn overwrite_anki_note_sends_note_id_and_payload_over_ipc() {
        let captured: Arc<Mutex<Vec<(i64, DraftNotePayload)>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_srv = captured.clone();

        let server = IpcServer::start(
            "127.0.0.1:0",
            Arc::new(move |req| match req {
                IpcRequest::Lookup { text, .. } => IpcResponse::LookupResult {
                    query: text,
                    matched_text: String::new(),
                    matched_byte_len: 0,
                    entries: Vec::new(),
                },
                IpcRequest::OverwriteAnkiNote { note_id, draft } => {
                    captured_srv.lock().unwrap().push((note_id, draft.clone()));
                    IpcResponse::CardUpdated {
                        target: "anki".to_string(),
                        id: note_id,
                        term: draft.term,
                    }
                }
                other => IpcResponse::Error {
                    message: format!("unexpected request: {other:?}"),
                },
            }),
        )
        .expect("start mock IPC server");

        let backend = LookupBackend::new(IpcClient::new(server.local_addr().to_string()));
        let mpv_state = MpvState {
            media_path: Some("/anime/Full Metal Alchemist Episode 1.mkv".to_string()),
            ..Default::default()
        };
        let clip = ClipExtractOptions {
            start_sec: 120.0,
            end_sec: 123.0,
            image_format: MediaImageFormat::StillJpeg,
            anim_fps: 12,
            media_width: 640,
            anim_max_duration_ms: 0,
            record_audio: false,
            record_image: false,
        };

        let status = backend
            .overwrite_anki_note(555, None, "錬金術", "等価交換だ", &mpv_state, &clip)
            .expect("overwrite_anki_note succeeds");
        assert_eq!(status, "Overwrote 錬金術 in Anki");

        let sent = captured.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, 555);
        assert_eq!(sent[0].1.term, "錬金術");
        assert_eq!(sent[0].1.sentence.as_deref(), Some("等価交換だ"));
        assert_eq!(
            sent[0].1.tags,
            vec![
                "mpv".to_string(),
                "full_metal_alchemist_episode_1_02:00".to_string()
            ]
        );
    }
}
