//! The checked-out branch, read straight from git's files (no `git` per tick).

use std::fs;
use std::path::Path;

/// The branch checked out in `dir`, or the short commit when HEAD is detached.
pub fn branch(dir: &Path) -> Option<String> {
    let git = dir.ancestors().find_map(|d| {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        // a linked checkout or submodule: a file that points to its git dir
        Some(d.join(fs::read_to_string(&dot).ok()?.strip_prefix("gitdir:")?.trim()))
    })?;
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    Some(head.strip_prefix("ref: refs/heads/").map_or_else(|| head.chars().take(7).collect(), String::from))
}
