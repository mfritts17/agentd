//! Claude Code transcripts: context size, model, first prompt, and
//! interrupted turns.

use crate::session::{str_of, truncate};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::time::UNIX_EPOCH;

#[derive(Default)]
pub struct Usage {
    pub tokens: u64,
    pub model: String,
    pub first_prompt: String,
    /// the newest turn ends in an Esc interrupt, which fires no Stop hook
    pub interrupted: bool,
    pub mtime_ms: u64,
}

/// A transcript as far as it has been read; it only ever grows, so later reads
/// take just the new lines.
#[derive(Default)]
pub struct Reading {
    /// (length, mtime) at the last read
    seen: (u64, u64),
    offset: u64,
    usage: Usage,
}

pub type UsageCache = HashMap<String, Reading>;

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

/// Read the whole lines from `offset` on, the newest last.
fn read_from(path: &str, r: &mut Reading, offset: u64) -> Option<()> {
    let mut f = fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    r.offset = offset;
    let mut f = BufReader::new(f);
    let mut buf = Vec::new();
    while f.read_until(b'\n', &mut buf).ok()? > 0 && buf.ends_with(b"\n") {
        r.offset += buf.len() as u64;
        read_line(&String::from_utf8_lossy(&buf), &mut r.usage);
        buf.clear();
    }
    Some(())
}

/// Parses only the lines that matter: a tool result can hold megabytes of image.
fn read_line(line: &str, usage: &mut Usage) {
    let (user, assistant) = (line.contains("\"type\":\"user\""), line.contains("\"type\":\"assistant\""));
    if !(user || assistant) || line.contains("\"isSidechain\":true") {
        return;
    }
    if user && !assistant && !line.contains("[Request interrupted by user") {
        usage.interrupted = false;
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let kind = str_of(&v, "type");
    if !matches!(kind, "user" | "assistant") {
        return;
    }
    usage.interrupted = kind == "user" && is_interrupt(&v);
    if let (true, Some(u)) = (kind == "assistant", v.pointer("/message/usage")) {
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        usage.tokens = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
        usage.model = v.pointer("/message/model").and_then(Value::as_str).unwrap_or("").to_string();
    }
}

/// Context tokens and model of the last main-thread assistant turn, whether the
/// last main-thread message is an interrupt, and the first prompt.
pub fn transcript_usage<'a>(path: &str, cache: &'a mut UsageCache) -> Option<&'a Usage> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ms = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    let r = cache.entry(path.to_string()).or_default();
    if r.seen == (meta.len(), mtime_ms) {
        return Some(&r.usage);
    }
    if meta.len() < r.offset {
        *r = Reading::default();
    }
    if r.offset > 0 {
        read_from(path, r, r.offset)?;
    } else {
        // the end is enough, unless it is all one long turn
        let mut tail = 256 * 1024;
        loop {
            read_from(path, r, meta.len().saturating_sub(tail))?;
            if !r.usage.model.is_empty() || tail >= meta.len() {
                break;
            }
            tail *= 8;
        }
    }
    if r.usage.first_prompt.is_empty() {
        r.usage.first_prompt = first_prompt(path).unwrap_or_default();
    }
    r.usage.mtime_ms = mtime_ms;
    r.seen = (meta.len(), mtime_ms);
    Some(&r.usage)
}
