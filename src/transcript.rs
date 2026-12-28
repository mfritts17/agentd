//! Claude Code transcripts: context size, model, and interrupted turns.

use crate::session::str_of;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::time::UNIX_EPOCH;

#[derive(Clone, Default)]
pub struct Usage {
    pub tokens: u64,
    pub model: String,
    /// the newest turn ends in an Esc interrupt, which fires no Stop hook
    pub interrupted: bool,
    pub mtime_ms: u64,
}

pub type UsageCache = HashMap<String, ((u64, u64), Usage)>;

fn is_interrupt(v: &Value) -> bool {
    let content = v.pointer("/message/content");
    let text = match content.and_then(Value::as_array) {
        Some(parts) => parts.first().map(|p| str_of(p, "text")).unwrap_or(""),
        None => content.and_then(Value::as_str).unwrap_or(""),
    };
    text.starts_with("[Request interrupted by user")
}

/// Context tokens and model of the last main-thread assistant turn, and
/// whether the last main-thread message is an interrupt.
pub fn transcript_usage(path: &str, cache: &mut UsageCache) -> Option<Usage> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ms = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    let key = (meta.len(), mtime_ms);
    if let Some((k, v)) = cache.get(path) {
        if *k == key {
            return Some(v.clone());
        }
    }
    let mut f = fs::File::open(path).ok()?;
    let tail = 512 * 1024;
    f.seek(SeekFrom::Start(meta.len().saturating_sub(tail))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let mut usage = Usage { mtime_ms, ..Default::default() };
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
