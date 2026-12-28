//! Git worktrees, read straight from the repository's files (no `git` per
//! tick), and `agentd worktree add|remove`, which run git.

use crate::procfs::{base, output};
use crate::watch::{collect, Ctx};
use crate::fail;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Worktree {
    pub path: String,
    pub branch: String,
}

#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Repo {
    pub name: String,
    pub root: String,
    pub worktrees: Vec<Worktree>,
}

/// The worktree of the folder you're in, and its repository.
#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Here {
    pub worktree: String,
    pub branch: String,
    pub repo: Repo,
}

/// Where a directory sits in git: its worktree's root, that worktree's git
/// dir, and the repository's common git dir.
#[derive(Clone)]
pub struct Place {
    pub worktree: PathBuf,
    pub git: PathBuf,
    pub common: PathBuf,
}

pub fn locate(dir: &Path) -> Option<Place> {
    for d in dir.ancestors() {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some(Place { worktree: d.into(), git: dot.clone(), common: dot.canonicalize().ok()? });
        }
        if let Ok(text) = fs::read_to_string(&dot) {
            let git = d.join(text.strip_prefix("gitdir:")?.trim());
            let common = fs::read_to_string(git.join("commondir")).map(|c| git.join(c.trim())).unwrap_or_else(|_| git.clone());
            return Some(Place { worktree: d.into(), git, common: common.canonicalize().ok()? });
        }
    }
    None
}

/// The checked-out branch, or the short commit when HEAD is detached.
pub fn branch(git: &Path) -> String {
    let head = fs::read_to_string(git.join("HEAD")).unwrap_or_default();
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(b) => b.to_string(),
        None => head.chars().take(7).collect(),
    }
}

fn main_root(common: &Path) -> Option<&Path> {
    // a bare repository has no main worktree
    (common.file_name()? == ".git").then(|| common.parent()).flatten()
}

/// The repository and all its worktrees: the main one first, then the rest by path.
pub fn repo(common: &Path) -> Option<Repo> {
    let root = main_root(common)?;
    let mut worktrees = vec![];
    for e in fs::read_dir(common.join("worktrees")).into_iter().flatten().flatten() {
        let Ok(dot) = fs::read_to_string(e.path().join("gitdir")) else { continue };
        match Path::new(dot.trim()).parent() {
            Some(path) if path.is_dir() => {
                worktrees.push(Worktree { path: path.to_string_lossy().into(), branch: branch(&e.path()) })
            }
            _ => {}
        }
    }
    worktrees.sort_by(|a, b| a.path.cmp(&b.path));
    worktrees.insert(0, Worktree { path: root.to_string_lossy().into(), branch: branch(common) });
    Some(Repo { name: base(&root.to_string_lossy()).to_string(), root: root.to_string_lossy().into(), worktrees })
}

/// Its stdout, or the last line of its stderr ("fatal: ..."), past git's progress lines.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    output(Command::new("git").arg("-C").arg(dir).args(args)).map_err(|e| e.lines().last().unwrap_or("git failed").to_string())
}

/// `agentd worktree add <dir> <branch>`: a worktree for `branch` beside the
/// repository's main checkout, as `<repo>-<branch>`; prints its path. A new
/// branch starts from what `dir` has checked out.
/// `agentd worktree remove <path>`: git refuses one with uncommitted changes.
pub fn cmd_worktree(args: &[String]) -> ExitCode {
    let arg = |i: usize| args.get(i).map(String::as_str);
    match (arg(0), arg(1), arg(2)) {
        (Some("add"), Some(dir), Some(name)) => add(Path::new(dir), name),
        (Some("remove"), Some(path), None) => remove(Path::new(path)),
        _ => {
            eprintln!("usage: agentd worktree add <dir> <branch> | agentd worktree remove <path>");
            ExitCode::from(2)
        }
    }
}

fn add(dir: &Path, name: &str) -> ExitCode {
    let Some(root) = locate(dir).and_then(|p| main_root(&p.common).map(Path::to_path_buf)) else {
        return fail(format!("{} is not in a git checkout", dir.display()));
    };
    if name.starts_with('-') || git(&root, &["check-ref-format", "--branch", name]).is_err() {
        return fail(format!("{name:?} is not a valid branch name"));
    }
    let path = root.with_file_name(format!("{}-{}", base(&root.to_string_lossy()), name.replace('/', "-")));
    let path_arg = path.to_string_lossy();
    let exists = git(&root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).is_ok();
    let result = if exists {
        git(&root, &["worktree", "add", &path_arg, name])
    } else {
        git(dir, &["worktree", "add", "-b", name, &path_arg])
    };
    match result {
        Ok(_) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn remove(path: &Path) -> ExitCode {
    let Some(place) = locate(path) else { return fail(format!("{} is not a git worktree", path.display())) };
    let Some(root) = main_root(&place.common).map(Path::to_path_buf) else {
        return fail("bare repositories are not supported".into());
    };
    if place.worktree == root {
        return fail("the main worktree can't be removed".into());
    }
    if collect(&mut Ctx::default(), false).iter().any(|s| Path::new(&s.cwd).starts_with(&place.worktree)) {
        return fail("an agent is running in it; end it first".into());
    }
    match git(&root, &["worktree", "remove", &place.worktree.to_string_lossy()]) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}
