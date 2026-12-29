//! Claude Code transcripts: context size, model, first prompt, and
//! interrupted turns.

use crate::session::{str_of, truncate};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::time::UNIX_EPOCH;

#[derive(Clone, Default)]
pub struct Usage {
    pub tokens: u64,
    pub model: String,
    pub first_prompt: String,
    /// the newest turn ends in an Esc interrupt, which fires no Stop hook
    pub interrupted: bool,
    pub mtime_ms: u64,
}

pub type UsageCache = HashMap<String, ((u64, u64), Usage)>;

fn text_of(v: &Value) -> &str {
    let content = v.pointer("/message/content");
    match content.and_then(Value::as_array) {
        Some(parts) => parts.iter().map(|p| str_of(p, "text")).find(|t| !t.is_empty()).unwrap_or(""),
        None => content.and_then(Value::as_str).unwrap_or(""),
    }
}

fn is_interrupt(v: &Value) -> bool {
    text_of(v).starts_with("[Request interrupted by user")
}

/// What you first asked, past slash commands and other `<tagged>` messages.
fn first_prompt(path: &str) -> Option<String> {
    let head = BufReader::new(fs::File::open(path).ok()?.take(1024 * 1024));
    head.lines().map_while(Result::ok).filter(|l| l.contains("\"type\":\"user\"")).find_map(|line| {
        let v = serde_json::from_str::<Value>(&line).ok()?;
        let set = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
        let text = text_of(&v);
        let typed = str_of(&v, "type") == "user" && !set("isMeta") && !set("isSidechain") && !set("isCompactSummary");
        (typed && !text.is_empty() && !text.starts_with('<') && !is_interrupt(&v)).then(|| truncate(text, 120))
    })
}

/// Context tokens and model of the last main-thread assistant turn, whether the
/// last main-thread message is an interrupt, and the first prompt.
pub fn transcript_usage(path: &str, cache: &mut UsageCache) -> Option<Usage> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ms = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    let key = (meta.len(), mtime_ms);
    let known = match cache.get(path) {
        Some((k, v)) if *k == key => return Some(v.clone()),
        Some((_, v)) => v.clone(),
        None => Usage::default(),
    };
    let mut f = fs::File::open(path).ok()?;
    let tail = 512 * 1024;
    f.seek(SeekFrom::Start(meta.len().saturating_sub(tail))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    // the tail can hold no assistant turn at all (images are long): keep the last one known
    let mut usage = Usage { mtime_ms, interrupted: false, ..known };
    if usage.first_prompt.is_empty() {
        usage.first_prompt = first_prompt(path).unwrap_or_default();
    }
    let mut newest = true;
    for line in text.lines().rev() {
        if !line.contains("\"type\":\"user\"") && !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let kind = str_of(&v, "type");
        if !matches!(kind, "user" | "assistant") || v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if newest {
            usage.interrupted = kind == "user" && is_interrupt(&v);
            newest = false;
        }
        if let (true, Some(u)) = (kind == "assistant", v.pointer("/message/usage")) {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            usage.tokens = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
            usage.model = v.pointer("/message/model").and_then(Value::as_str).unwrap_or("").to_string();
            break;
        }
    }
    cache.insert(path.to_string(), (key, usage.clone()));
    Some(usage)
}
