//! WebVTT parsing for yt-dlp caption files.
//!
//! Parses cue blocks into [`Cue`] values, strips cue settings and inline tags, decodes the
//! entities YouTube emits, merges consecutive cues that repeat the same text (rolling ASR
//! lines), and drops empty cues. Malformed input returns [`Error::VttParse`]; nothing panics.

use crate::error::{Error, Result};

use super::Cue;

const TIMING_ARROW: &str = "-->";
const HEADER_PREFIX: &str = "WEBVTT";
const SKIPPED_BLOCK_PREFIXES: &[&str] = &["NOTE", "STYLE", "REGION"];
const MILLISECONDS_PER_SECOND: f64 = 1000.0;
const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3600;
const MILLISECOND_DIGITS: usize = 3;

/// Parse a WebVTT document into deduplicated cues in file order.
pub fn parse(input: &str) -> Result<Vec<Cue>> {
    let mut cues = Vec::new();
    for (start_line, block) in blocks(input) {
        if block.is_empty() || is_header(&block, start_line) || is_skipped(&block) {
            continue;
        }
        if let Some(cue) = parse_block(&block, start_line)? {
            cues.push(cue);
        }
    }
    Ok(merge_repeated(cues))
}

fn blocks(input: &str) -> Vec<(usize, Vec<&str>)> {
    let mut result = Vec::new();
    let mut current = Vec::new();
    let mut current_start = 1;

    for (index, line) in input.lines().enumerate() {
        let line_number = index + 1;
        // A cue ends at a truly empty line. A whitespace-only line is legitimate cue text (yt-dlp
        // writes a single space for silence), so it must not terminate the block.
        if line.is_empty() {
            close_block(&mut result, &mut current, current_start);
            continue;
        }
        // A timing line closes the open block when it already holds a timing line (whitespace
        // padding between cues) or is the file header (no blank line before the first cue). An
        // arrow-free block before the timing line is a cue identifier, not a boundary.
        let opens_new_cue = !current.is_empty()
            && line.contains(TIMING_ARROW)
            && (current
                .iter()
                .any(|existing| existing.contains(TIMING_ARROW))
                || is_header(&current, current_start));
        if opens_new_cue {
            close_block(&mut result, &mut current, current_start);
        }
        if current.is_empty() {
            current_start = line_number;
        }
        current.push(line);
    }

    close_block(&mut result, &mut current, current_start);
    result
}

/// Push a block only when it carries non-whitespace content. Whitespace-only padding between
/// cues is not a block, so it neither parses as a cue nor splits one.
fn close_block<'a>(
    result: &mut Vec<(usize, Vec<&'a str>)>,
    current: &mut Vec<&'a str>,
    start: usize,
) {
    if current.iter().any(|line| !line.trim().is_empty()) {
        result.push((start, std::mem::take(current)));
    } else {
        current.clear();
    }
}

fn is_header(block: &[&str], start_line: usize) -> bool {
    start_line == 1
        && block[0]
            .trim_start_matches('\u{feff}')
            .starts_with(HEADER_PREFIX)
}

fn is_skipped(block: &[&str]) -> bool {
    let first = block[0].trim();
    SKIPPED_BLOCK_PREFIXES
        .iter()
        .any(|prefix| first.starts_with(prefix))
}

fn parse_block(lines: &[&str], start_line: usize) -> Result<Option<Cue>> {
    let Some(timing_index) = lines.iter().position(|line| line.contains(TIMING_ARROW)) else {
        return Err(malformed(start_line, "cue block has no `-->` timing line"));
    };
    if timing_index > 1 {
        return Err(malformed(
            start_line,
            "cue block has more than one line before the timing line",
        ));
    }

    let timing_line = start_line + timing_index;
    let (start, end) = parse_timing(lines[timing_index], timing_line)?;
    if end < start {
        return Err(malformed(timing_line, "cue ends before it starts"));
    }

    let text = clean_text(&lines[timing_index + 1..]);
    if text.is_empty() {
        return Ok(None);
    }

    Ok(Some(Cue { start, end, text }))
}

fn parse_timing(line: &str, line_number: usize) -> Result<(f64, f64)> {
    let (start, rest) = line
        .split_once(TIMING_ARROW)
        .ok_or_else(|| malformed(line_number, "timing line has no `-->`"))?;
    let end = rest
        .split_whitespace()
        .next()
        .ok_or_else(|| malformed(line_number, "timing line has no end timestamp"))?;

    Ok((
        parse_timestamp(start.trim(), line_number)?,
        parse_timestamp(end, line_number)?,
    ))
}

fn parse_timestamp(value: &str, line_number: usize) -> Result<f64> {
    let parts: Vec<&str> = value.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [minutes, seconds] => (0u64, *minutes, *seconds),
        [hours, minutes, seconds] => (
            parse_component(hours, line_number, "hours")?,
            *minutes,
            *seconds,
        ),
        _ => {
            return Err(malformed(
                line_number,
                "timestamp must be `HH:MM:SS.mmm` or `MM:SS.mmm`",
            ));
        }
    };

    let minutes = parse_component(minutes, line_number, "minutes")?;
    let (seconds, milliseconds) = seconds.split_once('.').ok_or_else(|| {
        malformed(
            line_number,
            "seconds must carry a millisecond part, for example `00.500`",
        )
    })?;

    if milliseconds.len() != MILLISECOND_DIGITS {
        return Err(malformed(
            line_number,
            "milliseconds must have exactly three digits",
        ));
    }

    let seconds = parse_component(seconds, line_number, "seconds")?;
    let milliseconds = parse_component(milliseconds, line_number, "milliseconds")?;
    if minutes >= SECONDS_PER_MINUTE || seconds >= SECONDS_PER_MINUTE {
        return Err(malformed(
            line_number,
            "minutes and seconds must be below 60",
        ));
    }

    let total_seconds = hours * SECONDS_PER_HOUR + minutes * SECONDS_PER_MINUTE + seconds;
    Ok(total_seconds as f64 + milliseconds as f64 / MILLISECONDS_PER_SECOND)
}

fn parse_component(value: &str, line_number: usize, name: &str) -> Result<u64> {
    value.parse::<u64>().map_err(|_| {
        malformed(
            line_number,
            &format!("`{value}` is not a valid {name} component"),
        )
    })
}

fn clean_text(lines: &[&str]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let joined = lines.join(" ");
    let without_tags = strip_tags(&joined);
    let decoded = decode_entities(&without_tags);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_tags(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut is_inside_tag = false;

    for character in input.chars() {
        match character {
            '<' if !is_inside_tag => is_inside_tag = true,
            '>' if is_inside_tag => is_inside_tag = false,
            _ if is_inside_tag => {}
            _ => output.push(character),
        }
    }
    output
}

fn decode_entities(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn merge_repeated(cues: Vec<Cue>) -> Vec<Cue> {
    let mut merged: Vec<Cue> = Vec::with_capacity(cues.len());
    for cue in cues {
        if let Some(last) = merged.last_mut()
            && last.text == cue.text
        {
            last.end = last.end.max(cue.end);
            continue;
        }
        merged.push(cue);
    }
    merged
}

fn malformed(line: usize, reason: &str) -> Error {
    Error::VttParse {
        line,
        reason: reason.to_owned(),
    }
}
