//! The checked-out branch and its repository, read straight from git's files
//! (no `git` per tick).

use std::fs;
use std::path::Path;

#[derive(Clone, Default)]
pub struct Checkout {
    /// the short commit when HEAD is detached
    pub branch: String,
    /// the repository's main folder, the same for all its worktrees
    pub repo: String,
}

pub fn checkout(dir: &Path) -> Option<Checkout> {
    let git = dir.ancestors().find_map(|d| {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        // a worktree or submodule: a file that points to its git dir
        Some(d.join(fs::read_to_string(&dot).ok()?.strip_prefix("gitdir:")?.trim()))
    })?;
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    let branch = head.strip_prefix("ref: refs/heads/").map_or_else(|| head.chars().take(7).collect(), String::from);
    let common = fs::read_to_string(git.join("commondir")).map(|c| git.join(c.trim())).unwrap_or(git);
    let common = common.canonicalize().ok()?;
    let repo = if common.ends_with(".git") { common.parent()? } else { &common };
    Some(Checkout { branch, repo: repo.to_string_lossy().into() })
}
