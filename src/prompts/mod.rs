//! Prompt files embedded at compile time (decision 25).
//!
//! The prompt hash is a short FNV-1a digest over a version tag and the three prompt files, so a
//! prose change is attributable from the article front matter.

pub const CHAPTERS: &str = include_str!("chapters.txt");
pub const SUMMARY: &str = include_str!("summary.txt");
pub const SECTION: &str = include_str!("section.txt");

const HASH_VERSION: &str = "readyourvid-prompts-v1";
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const FIELD_SEPARATOR: u8 = 0x1f;

/// Short, stable hash of the prompt set, recorded in front matter and `--json`.
pub fn prompt_hash() -> String {
    let mut hash = FNV_OFFSET_BASIS;
    for part in [HASH_VERSION, CHAPTERS, SUMMARY, SECTION] {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash ^= u64::from(FIELD_SEPARATOR);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}
