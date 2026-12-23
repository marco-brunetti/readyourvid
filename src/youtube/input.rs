//! YouTube URL and video ID normalization (SPEC.md section 6.2 step 1).

use crate::error::{Error, Result};

const VIDEO_ID_LENGTH: usize = 11;
const SHORT_HOST: &str = "youtu.be";
const WATCH_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
];
const PATH_ID_PREFIXES: &[&str] = &["shorts", "embed", "live", "v", "e"];

/// Normalize a YouTube URL or bare ID to the 11-character video ID.
pub fn parse_video_id(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if is_valid_video_id(trimmed) {
        return Ok(trimmed.to_owned());
    }

    let without_scheme = strip_scheme(trimmed);
    let (host, rest) = without_scheme
        .split_once('/')
        .ok_or_else(|| invalid(trimmed))?;
    let host = host.to_ascii_lowercase();
    let path = rest.split(['?', '#']).next().unwrap_or_default();

    let candidate = if host == SHORT_HOST {
        first_segment(path)
    } else if WATCH_HOSTS.contains(&host.as_str()) {
        query_value(rest, "v")
            .map(str::to_owned)
            .or_else(|| path_video_id(path))
    } else {
        None
    };

    match candidate {
        Some(candidate) if is_valid_video_id(&candidate) => Ok(candidate),
        _ => Err(invalid(trimmed)),
    }
}

/// True when `value` is exactly an 11-character YouTube ID.
pub fn is_valid_video_id(value: &str) -> bool {
    value.len() == VIDEO_ID_LENGTH
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

fn strip_scheme(input: &str) -> &str {
    input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .unwrap_or(input)
}

fn first_segment(path: &str) -> Option<String> {
    path.trim_start_matches('/')
        .split('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
}

fn path_video_id(path: &str) -> Option<String> {
    let mut segments = path.trim_start_matches('/').split('/');
    let prefix = segments.next()?;
    if !PATH_ID_PREFIXES.contains(&prefix) {
        return None;
    }
    segments
        .next()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn query_value<'a>(rest: &'a str, key: &str) -> Option<&'a str> {
    let (_, query) = rest.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn invalid(input: &str) -> Error {
    Error::InvalidVideoInput {
        input: input.to_owned(),
    }
}
