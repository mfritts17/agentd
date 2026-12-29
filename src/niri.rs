//! niri IPC: the window list, focusing a window, and the event stream.

use crate::session::Wake;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Win {
    pub id: u64,
    pub focused: bool,
}

/// window id -> (pid, focused)
pub type Windows = HashMap<u64, (u32, bool)>;

/// The window list as niri's event stream last reported it; None until the
/// stream delivers one, and again after it ends.
pub type Followed = Arc<Mutex<Option<Windows>>>;

fn connect() -> Option<UnixStream> {
    UnixStream::connect(std::env::var_os("NIRI_SOCKET")?).ok()
}

fn niri_request(req: &Value) -> Option<Value> {
    let mut stream = connect()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream.write_all(format!("{req}\n").as_bytes()).ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

fn window(w: &Value) -> Option<(u64, (u32, bool))> {
    let focused = w.get("is_focused").and_then(Value::as_bool).unwrap_or(false);
    Some((w.get("id")?.as_u64()?, (w.get("pid")?.as_u64()? as u32, focused)))
}

fn windows_of(list: &Value) -> Windows {
    list.as_array().map(|l| l.iter().filter_map(window).collect()).unwrap_or_default()
}

/// pid -> windows owned by that pid
pub fn by_pid(windows: &Windows) -> HashMap<u32, Vec<Win>> {
    let mut map: HashMap<u32, Vec<Win>> = HashMap::new();
    for (id, (pid, focused)) in windows {
        map.entry(*pid).or_default().push(Win { id: *id, focused: *focused });
    }
    for wins in map.values_mut() {
        wins.sort_by_key(|w| w.id);
    }
    map
}

pub fn niri_windows() -> HashMap<u32, Vec<Win>> {
    let reply = niri_request(&json!("Windows"));
    by_pid(&reply.and_then(|r| r.pointer("/Ok/Windows").map(windows_of)).unwrap_or_default())
}

pub fn niri_focus(window: u64) -> bool {
    niri_request(&json!({"Action": {"FocusWindow": {"id": window}}}))
        .map(|r| r.get("Ok").is_some())
        .unwrap_or(false)
}

/// Follow niri's event stream on a thread. `wake` fires when a window opens,
/// closes or changes focus, but not on title changes, which terminals emit
/// constantly.
pub fn follow(wake: Sender<Wake>) -> Followed {
    let followed: Followed = Arc::new(Mutex::new(None));
    let shared = followed.clone();
    std::thread::spawn(move || {
        if let Some(stream) = connect() {
            stream_events(stream, &shared, &wake);
        }
        *shared.lock().unwrap() = None;
        let _ = wake.send(Wake::Windows);
    });
    followed
}

fn stream_events(mut stream: UnixStream, shared: &Followed, wake: &Sender<Wake>) -> Option<()> {
    stream.write_all(b"\"EventStream\"\n").ok()?;
    let mut windows = Windows::new();
    for line in BufReader::new(stream).lines() {
        let Ok(event) = serde_json::from_str::<Value>(&line.ok()?) else { continue };
        let before = windows.clone();
        if let Some(list) = event.pointer("/WindowsChanged/windows") {
            windows = windows_of(list);
        } else if let Some((id, (pid, focused))) = event.pointer("/WindowOpenedOrChanged/window").and_then(window) {
            if focused {
                windows.values_mut().for_each(|w| w.1 = false);
            }
            windows.insert(id, (pid, focused));
        } else if let Some(id) = event.pointer("/WindowClosed/id").and_then(Value::as_u64) {
            windows.remove(&id);
        } else if let Some(change) = event.get("WindowFocusChanged") {
            let id = change.get("id").and_then(Value::as_u64);
            windows.iter_mut().for_each(|(k, w)| w.1 = Some(*k) == id);
        } else {
            continue;
        }
        if windows != before || shared.lock().unwrap().is_none() {
            *shared.lock().unwrap() = Some(windows.clone());
            wake.send(Wake::Windows).ok()?;
        }
    }
    None
}
