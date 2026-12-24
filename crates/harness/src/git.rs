//! Git integration for the side pane's review tab.
//!
//! The harness had no git support at all — the model could run `git diff`
//! through the shell tool, but nothing parsed the output. This module shells
//! out to the `git` binary and returns structured status/diff data.
//!
//! Everything runs with `current_dir` pinned to the workspace and with
//! `-c core.quotepath=false` so paths are readable rather than escaped.

use crate::error::HarnessError;
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// git stdout 最大保留字节数（G-02）：超出截断，防超大 diff/status 撑爆内存。
const MAX_GIT_OUTPUT: usize = 2 * 1024 * 1024;

/// One changed file.
#[derive(Debug, Clone, Serialize)]
pub struct FileStatus {
    /// Path relative to the repository root, using `/` separators.
    pub path: String,
    /// Two-letter porcelain v2 code, e.g. `1.` (modified), `?` (untracked).
    pub code: String,
    /// Human-readable state: `modified` / `added` / `deleted` / `renamed` / `untracked`.
    pub state: String,
    /// `true` when the index has changes for this path (staged).
    pub staged: bool,
    /// `true` when the work tree has changes for this path (unstaged).
    pub worktree: bool,
    /// `true` for an untracked file.
    pub untracked: bool,
    /// `true` for a merge/rebase conflict entry.
    pub conflicted: bool,
    /// Original path for a rename/copy, when git reports one.
    pub orig: Option<String>,
}

/// Working-tree status of the repository.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    /// `false` when the workspace is not inside a git repository.
    pub is_repo: bool,
    /// Current branch name (`HEAD` when detached).
    pub branch: String,
    /// Absolute repository root (empty when not a repo).
    pub root: String,
    /// `true` when HEAD is detached.
    pub detached: bool,
    /// `false` on an unborn branch (a fresh repo with no commits yet).
    pub has_head: bool,
    /// Configured upstream, e.g. `origin/main` (empty when none).
    pub upstream: String,
    pub ahead: u32,
    pub behind: u32,
    /// In-progress merge/rebase/cherry-pick/revert/bisect, when any.
    pub operation: Option<String>,
    pub files: Vec<FileStatus>,
}

/// One line inside a diff hunk.
#[derive(Debug, Clone, Serialize)]
pub struct DiffLine {
    /// `+`, `-` or ` `.
    pub sign: char,
    pub text: String,
}

/// A contiguous region of change.
#[derive(Debug, Clone, Serialize)]
pub struct Hunk {
    pub header: String,
    pub old_start: u64,
    pub old_lines: u64,
    pub new_start: u64,
    pub new_lines: u64,
    pub lines: Vec<DiffLine>,
}

/// The diff for one file.
#[derive(Debug, Clone, Serialize)]
pub struct FileDiff {
    pub path: String,
    /// `true` when the change is staged (diff was taken from the index).
    pub staged: bool,
    /// Unified-diff hunks; empty when the file has no textual change.
    pub hunks: Vec<Hunk>,
    /// Lines added / removed in this diff.
    pub added: u64,
    pub removed: u64,
    /// Set when the file is binary or too large to diff as text.
    pub note: Option<String>,
}

/// Result of a network/remote git operation.
#[derive(Debug, Clone, Serialize)]
pub struct CommandOutput {
    pub ok: bool,
    pub output: String,
    pub operation: Option<String>,
}

/// One local or remote branch.
#[derive(Debug, Clone, Serialize)]
pub struct BranchInfo {
    pub name: String,
    pub current: bool,
    pub hash: String,
    pub upstream: String,
    pub date: String,
    pub subject: String,
    /// Remote-tracking branch (under `refs/remotes/`).
    pub remote: bool,
}

/// Branch listing split into local / remote-tracking refs.
#[derive(Debug, Clone, Serialize)]
pub struct Branches {
    pub current: String,
    pub detached: bool,
    pub local: Vec<BranchInfo>,
    pub remote: Vec<BranchInfo>,
    pub tags: Vec<TagInfo>,
}

/// One tag.
#[derive(Debug, Clone, Serialize)]
pub struct TagInfo {
    pub name: String,
    pub hash: String,
    pub subject: String,
    pub date: String,
}

/// One configured remote.
#[derive(Debug, Clone, Serialize)]
pub struct RemoteInfo {
    pub name: String,
    pub url: String,
}

/// One stash entry.
#[derive(Debug, Clone, Serialize)]
pub struct StashEntry {
    pub index: usize,
    pub reference: String,
    pub subject: String,
    pub date: String,
}

/// One file changed by a commit.
#[derive(Debug, Clone, Serialize)]
pub struct CommitFileStat {
    pub path: String,
    /// M/A/D/R/C/T
    pub status: String,
    pub added: u64,
    pub removed: u64,
}

/// Full detail for a single commit.
#[derive(Debug, Clone, Serialize)]
pub struct CommitDetail {
    pub hash: String,
    pub author: String,
    pub date: String,
    pub subject: String,
    pub body: String,
    pub parents: Vec<String>,
    pub files: Vec<CommitFileStat>,
    pub hunks: Vec<Hunk>,
}

/// One line of `git blame`.
#[derive(Debug, Clone, Serialize)]
pub struct BlameLine {
    pub line: u64,
    pub hash: String,
    pub author: String,
    pub date: String,
    pub content: String,
}

/// Locate the `git` binary.
///
/// On Windows the Git-for-Windows `cmd/git.exe` is preferred over the MSYS
/// `git` shim, because the shim's path translation mangles `-z` output.
fn git_exe() -> Option<std::path::PathBuf> {
    for candidate in [
        r"C:\Program Files\Git\cmd\git.exe",
        r"C:\Program Files (x86)\Git\cmd\git.exe",
    ] {
        let p = std::path::Path::new(candidate);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    // Fall back to PATH.
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join("git.exe"))
        .find(|p| p.is_file())
}

struct GitRun {
    ok: bool,
    stdout: String,
    stderr: String,
    code: Option<i32>,
}

fn decode_output(bytes: Vec<u8>) -> String {
    let mut s = bytes;
    if s.len() > MAX_GIT_OUTPUT {
        s.truncate(MAX_GIT_OUTPUT);
    }
    String::from_utf8_lossy(&s).to_string()
}

/// Run `git` with optional stdin, never blocking on credential prompts or
/// opening an editor. Returns raw stdout/stderr plus success flag so callers
/// that need to surface conflict output can do so.
fn git_run_full(
    workspace: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<GitRun, HarnessError> {
    let exe = git_exe().ok_or_else(|| {
        HarnessError::Tool("git executable not found; install Git for Windows".into())
    })?;
    let mut cmd = Command::new(&exe);
    // 桌面壳是 GUI 程序：不隐藏窗口的话，每次 git 调用都闪一个黑框。
    crate::no_window(&mut cmd);
    cmd.arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        .current_dir(workspace)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| HarnessError::Tool(format!("failed to run git: {e}")))?;
    if let Some(data) = stdin {
        if let Some(mut si) = child.stdin.take() {
            if let Err(e) = si.write_all(data) {
                return Err(HarnessError::Tool(format!("failed to write git stdin: {e}")));
            }
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| HarnessError::Tool(format!("failed to wait for git: {e}")))?;
    let ok = out.status.success();
    let code = out.status.code();
    let stdout = decode_output(out.stdout);
    let stderr = decode_output(out.stderr);
    Ok(GitRun {
        ok,
        stdout,
        stderr,
        code,
    })
}

fn run_failure(r: &GitRun) -> String {
    let err = r.stderr.trim();
    let out = r.stdout.trim();
    if !err.is_empty() {
        err.to_string()
    } else if !out.is_empty() {
        out.to_string()
    } else {
        format!("git exited with {:?}", r.code)
    }
}

/// Run `git` in the workspace and return stdout, failing on a non-zero exit.
fn git(workspace: &Path, args: &[&str]) -> Result<String, HarnessError> {
    let r = git_run_full(workspace, args, None)?;
    if !r.ok {
        return Err(HarnessError::Tool(run_failure(&r)));
    }
    Ok(r.stdout)
}

/// Run `git` and return stdout even on a non-zero exit (for status-like probes
/// where the caller inspects the exit code itself).
fn git_probe(workspace: &Path, args: &[&str]) -> Option<String> {
    let r = git_run_full(workspace, args, None).ok()?;
    if r.ok {
        Some(r.stdout)
    } else {
        None
    }
}

/// 校验相对路径落在 workspace 内（G-01）：拒绝绝对路径与 `..` 段；词法
/// 规范化后仍须以 workspace 为前缀，防止 `../../etc/...` 越界读文件。
fn check_within(workspace: &Path, path: &str) -> Result<PathBuf, HarnessError> {
    // PATH-9：入口先把反斜杠归一成 `/`，`..` 段检查收口在被调函数内，
    // 不依赖调用方预先归一。
    let trimmed = path.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return Err(HarnessError::Tool("path is required".into()));
    }
    // P3：pathspec 魔法串（`:(top)`、`:/foo`、`:!x` …）。git 会把 `:` 开头的
    // 参数当 pathspec 魔法解析，`:/` 直接锚定仓库根——越出 workspace 指向
    // 仓库内任意文件。词法校验挡不住它（`:/x` 拼进 workspace 后仍是合法
    // 相对路径），必须在进 git 之前显式拒绝。
    if trimmed.starts_with(':') {
        return Err(HarnessError::Tool(format!(
            "拒绝 git pathspec 魔法串（以 `:` 开头，可越出工作区锚定仓库根）: {trimmed}"
        )));
    }
    if Path::new(&trimmed).is_absolute() {
        return Err(HarnessError::Tool(format!("拒绝绝对路径: {trimmed}")));
    }
    if trimmed.split('/').any(|seg| seg == "..") {
        return Err(HarnessError::Tool(format!("路径含 `..`，已拒绝: {trimmed}")));
    }
    let joined = workspace.join(&trimmed);
    let ws_norm = lexical_normalize(workspace);
    let joined_norm = lexical_normalize(&joined);
    if !joined_norm.starts_with(&ws_norm) {
        return Err(HarnessError::Tool(format!("路径越出工作区: {trimmed}")));
    }
    // PATH-1：与 fs::resolve_within 同款逐级上探。最终分量不存在时，逃逸
    // 可能藏在中间目录的外向 junction / 失效重解析点里；从最长已存在前缀
    // 起逐个 canonicalize 复核。canonicalize 失败按拒绝，不静默跳过整段复核。
    if let Some(ws_real) = workspace.canonicalize().ok() {
        let mut probe = joined_norm.clone();
        loop {
            match std::fs::symlink_metadata(&probe) {
                Ok(_) => {
                    match probe.canonicalize() {
                        Ok(real) => {
                            if !real.starts_with(&ws_real) {
                                return Err(HarnessError::Tool(format!(
                                    "路径越出工作区: {trimmed}"
                                )));
                            }
                        }
                        Err(_) => {
                            return Err(HarnessError::Tool(format!(
                                "路径 {trimmed} 包含无法解析的符号链接/联接点，已拒绝"
                            )));
                        }
                    }
                    break; // 最长已存在前缀检查完毕
                }
                Err(_) => {
                    if !probe.pop() {
                        break;
                    }
                }
            }
        }
    }
    Ok(joined_norm)
}

/// 不依赖文件系统的词法路径规范化（解析 `.` / `..`）。
fn lexical_normalize(p: &Path) -> PathBuf {
    use std::path::Component::*;
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `true` when the workspace is inside a git work tree.
pub fn is_repo(workspace: &Path) -> bool {
    git(workspace, &["rev-parse", "--is-inside-work-tree"])
        .map(|s| s.trim() == "true")
        .unwrap_or(false)
}

/// Resolve a path inside the `.git` directory (`.git` may itself be a file in
/// linked worktrees, so `git rev-parse --git-path` is the reliable route).
fn git_path(workspace: &Path, rel: &str) -> PathBuf {
    if let Ok(s) = git(workspace, &["rev-parse", "--git-path", rel]) {
        let p = PathBuf::from(s.trim());
        if p.is_absolute() {
            return p;
        }
        return workspace.join(p);
    }
    workspace.join(".git").join(rel)
}

/// Which multi-step operation is currently paused (usually on conflicts).
pub fn operation_state(workspace: &Path) -> Option<String> {
    if !is_repo(workspace) {
        return None;
    }
    if git_path(workspace, "rebase-merge").is_dir()
        || git_path(workspace, "rebase-apply").is_dir()
    {
        return Some("rebase".into());
    }
    if git_path(workspace, "MERGE_HEAD").exists() {
        return Some("merge".into());
    }
    if git_path(workspace, "CHERRY_PICK_HEAD").exists() {
        return Some("cherry-pick".into());
    }
    if git_path(workspace, "REVERT_HEAD").exists() {
        return Some("revert".into());
    }
    if git_path(workspace, "BISECT_LOG").exists() {
        return Some("bisect".into());
    }
    None
}

fn has_head(workspace: &Path) -> bool {
    git_probe(workspace, &["rev-parse", "--verify", "HEAD"]).is_some()
}

fn branch_name_for_status(workspace: &Path) -> (String, bool) {
    if let Some(s) = git_probe(workspace, &["symbolic-ref", "-q", "--short", "HEAD"]) {
        let b = s.trim().to_string();
        if !b.is_empty() {
            return (b, false);
        }
    }
    let b = git_probe(workspace, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "HEAD".into());
    (b, true)
}

/// Read the working-tree status.
pub fn status(workspace: &Path) -> Result<Status, HarnessError> {
    if !is_repo(workspace) {
        return Ok(Status {
            is_repo: false,
            branch: String::new(),
            root: String::new(),
            detached: false,
            has_head: false,
            upstream: String::new(),
            ahead: 0,
            behind: 0,
            operation: None,
            files: Vec::new(),
        });
    }

    let (branch, detached) = branch_name_for_status(workspace);
    let head = has_head(workspace);
    let root = git_probe(workspace, &["rev-parse", "--show-toplevel"])
        .map(|s| s.trim().replace('\\', "/"))
        .unwrap_or_default();
    let upstream = if head {
        git_probe(
            workspace,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        )
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
    } else {
        String::new()
    };
    let (mut ahead, mut behind) = (0u32, 0u32);
    if !upstream.is_empty() {
        if let Some(ab) = git_probe(
            workspace,
            &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
        ) {
            let nums: Vec<u32> = ab
                .split_whitespace()
                .filter_map(|x| x.parse::<u32>().ok())
                .collect();
            if nums.len() >= 2 {
                ahead = nums[0];
                behind = nums[1];
            }
        }
    }

    // `--porcelain=v2 -z` is the machine-readable format: NUL-separated
    // records, each starting with a type tag.
    let raw = git(
        workspace,
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
    )?;

    let mut files: Vec<FileStatus> = Vec::new();
    let tokens: Vec<&str> = raw.split('\0').collect();
    let mut i = 0usize;
    while i < tokens.len() {
        let record = tokens[i];
        i += 1;
        if record.is_empty() {
            continue;
        }
        // Porcelain v2 record layouts — the path sits at a different index
        // for each record type:
        //   1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
        //   2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<orig>
        //   u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
        //   ? <path>
        //   ! <path>
        let mut parts = record.splitn(2, ' ');
        let tag = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("");

        let mut orig: Option<String> = None;
        let (xy, path) = match tag {
            "?" | "!" => ("??".to_string(), rest.to_string()),
            "1" => {
                let f: Vec<&str> = rest.split(' ').collect();
                let xy = f.first().copied().unwrap_or("..").to_string();
                // G-03：路径可能含空格，第 7 段之后整体拼回作为路径。
                let path = f.get(7).map(|_| f[7..].join(" ")).unwrap_or_default();
                (xy, path)
            }
            "2" => {
                let f: Vec<&str> = rest.split(' ').collect();
                let xy = f.first().copied().unwrap_or("..").to_string();
                let path = f.get(8).map(|_| f[8..].join(" ")).unwrap_or_default();
                // `-z` puts the pre-rename path in the following NUL token.
                if i < tokens.len() && !tokens[i].is_empty() {
                    orig = Some(tokens[i].replace('\\', "/"));
                    i += 1;
                }
                (xy, path)
            }
            "u" => {
                let f: Vec<&str> = rest.split(' ').collect();
                let xy = f.first().copied().unwrap_or("..").to_string();
                let path = f.get(9).map(|_| f[9..].join(" ")).unwrap_or_default();
                (xy, path)
            }
            _ => continue,
        };
        if path.is_empty() {
            continue;
        }

        // X is the index (staged) status, Y the work-tree status.
        let x = xy.chars().next().unwrap_or('.');
        let y = xy.chars().nth(1).unwrap_or('.');
        let untracked = tag == "?";
        let conflicted = tag == "u";
        let staged = !untracked && !conflicted && x != '.' && x != '?';
        let worktree = untracked || conflicted || (y != '.' && y != '?');
        let state = match tag {
            "?" => "untracked".to_string(),
            "!" => "ignored".to_string(),
            "u" => "conflicted".to_string(),
            _ => {
                let c = if x != '.' { x } else { y };
                match c {
                    'M' => "modified".into(),
                    'A' => "added".into(),
                    'D' => "deleted".into(),
                    'R' => "renamed".into(),
                    'C' => "copied".into(),
                    'T' => "typechange".into(),
                    _ => "modified".into(),
                }
            }
        };
        files.push(FileStatus {
            path: path.replace('\\', "/"),
            code: xy,
            state,
            staged,
            worktree,
            untracked,
            conflicted,
            orig,
        });
    }

    Ok(Status {
        is_repo: true,
        branch,
        root,
        detached,
        has_head: head,
        upstream,
        ahead,
        behind,
        operation: operation_state(workspace),
        files,
    })
}

// ------------------------------------------------------------------ 提交与历史

/// One commit in the history (`recent_commits` 的行)。
#[derive(Debug, Clone, Serialize)]
pub struct CommitInfo {
    /// Full commit hash.
    pub hash: String,
    /// Short commit hash.
    pub short: String,
    /// Author name.
    pub author: String,
    /// ISO-8601 author date.
    pub date: String,
    /// First line of the message.
    pub subject: String,
}

/// 新提交的落点信息（`commit_all` 的返回）。
#[derive(Debug, Clone, Serialize)]
pub struct CommitResult {
    /// Short hash of the new commit.
    pub commit: String,
    /// Branch the commit landed on.
    pub branch: String,
    /// The commit subject.
    pub subject: String,
}

/// Current branch name (`HEAD` when detached). Requires a git repository.
pub fn current_branch(workspace: &Path) -> Result<String, HarnessError> {
    if !is_repo(workspace) {
        return Err(HarnessError::Tool("not a git repository".into()));
    }
    Ok(git(workspace, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string())
}

/// 兜底身份参数：只在用户没配 user.name / user.email 时注入，避免无配置
/// 环境提交失败，也避免覆盖用户已有身份。
fn identity_args(workspace: &Path) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    for (key, fallback) in [("user.name", "Parable"), ("user.email", "parable@local")] {
        let configured = git(workspace, &["config", "--get", key])
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !configured {
            args.push("-c".into());
            args.push(format!("{key}={fallback}"));
        }
    }
    args
}

/// 组合身份参数 + 子命令参数，借给 git() 的 `&[&str]`。
fn with_identity(workspace: &Path, tail: &[&str]) -> Vec<String> {
    let mut args = identity_args(workspace);
    args.extend(tail.iter().map(|s| s.to_string()));
    args
}

fn run_identity(workspace: &Path, tail: &[&str]) -> Result<String, HarnessError> {
    let args = with_identity(workspace, tail);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    git(workspace, &refs)
}

/// Commit staged changes (optionally staging paths / everything first).
///
/// `paths` non-empty stages exactly those paths before committing; `add_all`
/// stages every change; otherwise only the existing index is committed.
/// `amend` rewrites the previous commit with the new message.
pub fn commit(
    workspace: &Path,
    message: &str,
    amend: bool,
    add_all: bool,
    paths: &[String],
) -> Result<CommitResult, HarnessError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(HarnessError::Tool("commit message is required".into()));
    }
    if !is_repo(workspace) {
        return Err(HarnessError::Tool("not a git repository".into()));
    }
    if amend && !has_head(workspace) {
        return Err(HarnessError::Tool("cannot amend: no commits yet".into()));
    }
    if !paths.is_empty() {
        let clean = validate_paths(workspace, paths)?;
        let mut args = vec!["add", "--"];
        args.extend(clean.iter().map(String::as_str));
        git(workspace, &args)?;
    } else if add_all {
        git(workspace, &["add", "-A"])?;
    }
    let mut tail: Vec<&str> = vec!["commit"];
    if amend {
        tail.push("--amend");
    }
    tail.push("-m");
    tail.push(message);
    run_identity(workspace, &tail)?;

    let commit = git(workspace, &["rev-parse", "--short", "HEAD"])?
        .trim()
        .to_string();
    let branch = current_branch(workspace)?;
    Ok(CommitResult {
        commit,
        branch,
        subject: message.lines().next().unwrap_or_default().to_string(),
    })
}

/// `git add -A`（可选）+ `git commit`（兼容既有模型工具）。
pub fn commit_all(
    workspace: &Path,
    message: &str,
    add_all: bool,
) -> Result<CommitResult, HarnessError> {
    commit(workspace, message, false, add_all, &[])
}

/// 最近 `n` 条提交（时间倒序）。字段用单元分隔符 `\x1f` 切开，主题里出现
/// `|` 之类的字符也不会切错。
pub fn recent_commits(workspace: &Path, n: usize) -> Result<Vec<CommitInfo>, HarnessError> {
    if !is_repo(workspace) {
        return Err(HarnessError::Tool("not a git repository".into()));
    }
    let n = n.clamp(1, 500);
    let raw = git(
        workspace,
        &[
            "log",
            "-n",
            &n.to_string(),
            "--pretty=format:%H%x1f%h%x1f%an%x1f%aI%x1f%s",
        ],
    )?;
    let mut out = Vec::new();
    for line in raw.lines() {
        let mut f = line.split('\u{1f}');
        let (Some(hash), Some(short), Some(author), Some(date), Some(subject)) =
            (f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        if hash.is_empty() {
            continue;
        }
        out.push(CommitInfo {
            hash: hash.to_string(),
            short: short.to_string(),
            author: author.to_string(),
            date: date.to_string(),
            subject: subject.to_string(),
        });
    }
    Ok(out)
}

// ------------------------------------------------------------------ worktree

/// One entry of `git worktree list`.
#[derive(Debug, Clone, Serialize)]
pub struct WorktreeInfo {
    /// 工作树绝对路径。
    pub path: String,
    /// 检出的分支短名（`refs/heads/` 已剥掉；detached 时为空）。
    pub branch: String,
    /// HEAD 短哈希（前 10 位）。
    pub head: String,
    /// 主工作树（porcelain 列表第一条）。
    pub is_main: bool,
    /// bare 仓库或 detached HEAD。
    pub bare: bool,
    pub detached: bool,
    /// `locked` 原因（未锁为空）。
    pub locked: String,
}

/// worktree 名字白名单（`^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$`）。
///
/// 名字会直接拼进 worktree 路径（`<root>/<name>`），必须保证拼出来的路径
/// 无法穿越：拒绝路径分隔符、`..`、空白与首字符非字母数字的写法。
pub fn valid_worktree_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 1
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_')
}

/// 分支名作为 `-b` 的参数值时的白名单：git 自己会做完整校验，这里只挡
/// 会被当成选项/路径穿越的形态（`-` 开头、`..`、空白与控制字符等）。
fn valid_branch_arg(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 200
        && !branch.starts_with('-')
        && !branch.starts_with('/')
        && !branch.ends_with('/')
        && !branch.contains("..")
        && !branch.ends_with(".lock")
        && branch != "@"
        && !branch.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// 路径等值比较：统一 `/` 分隔，Windows 下大小写不敏感（NTFS 语义）。
fn paths_equal(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/");
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

/// 解析 `git worktree list --porcelain` 输出。记录间以空行分隔：
///   worktree <path>
///   HEAD <sha>
///   branch refs/heads/<name>   | detached | bare
///   locked [reason]
fn parse_worktree_porcelain(raw: &str) -> Vec<WorktreeInfo> {
    let mut out: Vec<WorktreeInfo> = Vec::new();
    let mut cur: Option<WorktreeInfo> = None;
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if let Some(w) = cur.take() {
                out.push(w);
            }
            continue;
        }
        let (k, v) = line.split_once(' ').unwrap_or((line, ""));
        match k {
            "worktree" => {
                if let Some(w) = cur.take() {
                    out.push(w);
                }
                // porcelain 的第一条永远是主工作树。
                cur = Some(WorktreeInfo {
                    path: v.to_string(),
                    branch: String::new(),
                    head: String::new(),
                    is_main: out.is_empty(),
                    bare: false,
                    detached: false,
                    locked: String::new(),
                });
            }
            "HEAD" => {
                if let Some(w) = cur.as_mut() {
                    w.head = v.chars().take(10).collect();
                }
            }
            "branch" => {
                if let Some(w) = cur.as_mut() {
                    w.branch = v.strip_prefix("refs/heads/").unwrap_or(v).to_string();
                }
            }
            "bare" => {
                if let Some(w) = cur.as_mut() {
                    w.bare = true;
                }
            }
            "detached" => {
                if let Some(w) = cur.as_mut() {
                    w.detached = true;
                }
            }
            "locked" => {
                if let Some(w) = cur.as_mut() {
                    w.locked = v.to_string();
                }
            }
            _ => {}
        }
    }
    if let Some(w) = cur.take() {
        out.push(w);
    }
    out
}

/// worktree 的落点根：仓库工作树根（`rev-parse --show-toplevel`），
/// 取不到时退回 workspace 本身。
fn worktree_root(workspace: &Path) -> PathBuf {
    git(workspace, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.to_path_buf())
}

/// List all worktrees of the workspace's repository.
pub fn worktree_list(workspace: &Path) -> Result<Vec<WorktreeInfo>, HarnessError> {
    if !is_repo(workspace) {
        return Err(HarnessError::Tool("not a git repository".into()));
    }
    let raw = git(workspace, &["worktree", "list", "--porcelain"])?;
    Ok(parse_worktree_porcelain(&raw))
}

/// Create a linked worktree at `<repo root>/<name>` with a new branch.
///
/// `branch` 为空时复用 `name` 作为分支名。不带 `--force`：路径已存在时
/// git 自己会拒绝，不会覆盖。
pub fn worktree_add(
    workspace: &Path,
    name: &str,
    branch: &str,
) -> Result<WorktreeInfo, HarnessError> {
    if !is_repo(workspace) {
        return Err(HarnessError::Tool("not a git repository".into()));
    }
    if !valid_worktree_name(name) {
        return Err(HarnessError::Tool(format!(
            "worktree 名字 `{name}` 非法：只允许 1-64 位字母数字、`-`、`_`，且以字母数字开头"
        )));
    }
    let branch = branch.trim();
    let branch = if branch.is_empty() { name } else { branch };
    if !valid_branch_arg(branch) {
        return Err(HarnessError::Tool(format!(
            "分支名 `{branch}` 非法：不能以 `-` 开头、含 `..`、空白或控制字符"
        )));
    }
    let path = worktree_root(workspace).join(name);
    let path_str = path.to_string_lossy().to_string();
    git(
        workspace,
        &["worktree", "add", &path_str, "-b", branch],
    )?;
    Ok(WorktreeInfo {
        path: path_str,
        branch: branch.to_string(),
        head: String::new(),
        is_main: false,
        bare: false,
        detached: false,
        locked: String::new(),
    })
}

/// Remove a linked worktree by name. 主工作树一律拒绝删除。
///
/// 不带 `--force`：工作树里有未提交修改时 git 自己会拒绝——那是保护，
/// 不是缺陷；确要丢弃修改由用户手动 `git worktree remove --force`。
pub fn worktree_remove(workspace: &Path, name: &str) -> Result<(), HarnessError> {
    if !is_repo(workspace) {
        return Err(HarnessError::Tool("not a git repository".into()));
    }
    if !valid_worktree_name(name) {
        return Err(HarnessError::Tool(format!(
            "worktree 名字 `{name}` 非法：只允许 1-64 位字母数字、`-`、`_`，且以字母数字开头"
        )));
    }
    let list = worktree_list(workspace)?;
    let root = worktree_root(workspace);
    let target = root.join(name);
    let target_str = target.to_string_lossy().to_string();
    let Some(hit) = list.iter().find(|w| paths_equal(&w.path, &target_str)) else {
        return Err(HarnessError::Tool(format!(
            "worktree `{name}` 不存在（按 `{}` 匹配）",
            target_str
        )));
    };
    if hit.is_main {
        return Err(HarnessError::Tool(
            "禁止删除主工作树（main worktree）；如需清理请手动操作".into(),
        ));
    }
    git(workspace, &["worktree", "remove", &hit.path])?;
    Ok(())
}

/// Normalize and validate one path, returning the `/`-separated relative form.
fn clean_path(workspace: &Path, path: &str) -> Result<String, HarnessError> {
    let p = path.trim().replace('\\', "/");
    check_within(workspace, &p)?;
    Ok(p)
}

/// Validate a batch of paths; rejects empty lists.
fn validate_paths(workspace: &Path, paths: &[String]) -> Result<Vec<String>, HarnessError> {
    if paths.is_empty() {
        return Err(HarnessError::Tool("path is required".into()));
    }
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let clean = clean_path(workspace, p)?;
        if !out.contains(&clean) {
            out.push(clean);
        }
    }
    Ok(out)
}

/// Validate a branch/commit-ish argument. Git does the deep ref validation;
/// here we only block option injection and obvious path/revision injection.
fn valid_ref_arg(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('-')
        && !name.contains("..")
        && !name.contains(' ')
        && !name.contains('\t')
        && !name.contains('\n')
        && !name.chars().any(|c| c.is_control())
        && !name.contains('~')
        && !name.contains('^')
        && !name.contains(':')
        && !name.contains('?')
        && !name.contains('*')
        && !name.contains('[')
        && !name.contains('\\')
}

fn raw_diff(workspace: &Path, path: &str, staged: bool) -> Result<String, HarnessError> {
    let mut args = vec!["diff", "--no-color", "--no-ext-diff", "-U3"];
    if staged {
        args.push("--cached");
    }
    args.push("--");
    args.push(path);
    git(workspace, &args)
}

fn is_tracked(workspace: &Path, path: &str) -> bool {
    git_probe(workspace, &["ls-files", "--error-unmatch", "--", path]).is_some()
}

fn untracked_file_diff(path: &str, abs: &Path) -> FileDiff {
    let Ok(bytes) = std::fs::read(abs) else {
        return FileDiff {
            path: path.to_string(),
            staged: false,
            hunks: Vec::new(),
            added: 0,
            removed: 0,
            note: Some("unable to read file".into()),
        };
    };
    if bytes.len() > MAX_GIT_OUTPUT {
        return FileDiff {
            path: path.to_string(),
            staged: false,
            hunks: Vec::new(),
            added: 0,
            removed: 0,
            note: Some("file too large to diff".into()),
        };
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return FileDiff {
            path: path.to_string(),
            staged: false,
            hunks: Vec::new(),
            added: 0,
            removed: 0,
            note: Some("binary file".into()),
        };
    };
    let lines: Vec<DiffLine> = text
        .lines()
        .map(|l| DiffLine {
            sign: '+',
            text: l.to_string(),
        })
        .collect();
    let added = lines.len() as u64;
    FileDiff {
        path: path.to_string(),
        staged: false,
        hunks: vec![Hunk {
            header: format!("@@ -0,0 +1,{added} @@"),
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: added,
            lines,
        }],
        added,
        removed: 0,
        note: None,
    }
}

fn diff_from_raw(path: &str, staged: bool, raw: &str) -> FileDiff {
    let binary = raw.contains("Binary files ") || raw.contains("GIT binary patch");
    let hunks = if binary {
        Vec::new()
    } else {
        parse_unified(raw)
    };
    let mut added = 0u64;
    let mut removed = 0u64;
    for h in &hunks {
        for l in &h.lines {
            match l.sign {
                '+' => added += 1,
                '-' => removed += 1,
                _ => {}
            }
        }
    }
    FileDiff {
        path: path.to_string(),
        staged,
        hunks,
        added,
        removed,
        note: if binary { Some("binary file".into()) } else { None },
    }
}

/// Initialise a repository in the workspace when it is not one yet.
pub fn init_repo(workspace: &Path) -> Result<(), HarnessError> {
    if is_repo(workspace) {
        return Ok(());
    }
    git(workspace, &["init"])?;
    Ok(())
}

/// Read one file's diff. `scope` is `staged`, `unstaged`, or `auto` (the
/// historical behavior: prefer unstaged, fall back to staged, then untracked).
pub fn diff_scope(
    workspace: &Path,
    path: &str,
    scope: &str,
) -> Result<FileDiff, HarnessError> {
    let path = clean_path(workspace, path)?;
    let abs = workspace.join(&path);
    if !is_repo(workspace) {
        return Ok(FileDiff {
            path,
            staged: false,
            hunks: Vec::new(),
            added: 0,
            removed: 0,
            note: Some("not a git repository".into()),
        });
    }
    let scope = scope.trim().to_ascii_lowercase();
    match scope.as_str() {
        "staged" => {
            let raw = raw_diff(workspace, &path, true)?;
            if raw.trim().is_empty() {
                return Ok(diff_from_raw(
                    &path,
                    true,
                    "",
                ));
            }
            Ok(diff_from_raw(&path, true, &raw))
        }
        "unstaged" | "worktree" => {
            let raw = raw_diff(workspace, &path, false)?;
            if raw.trim().is_empty() {
                if abs.is_file() && !is_tracked(workspace, &path) {
                    return Ok(untracked_file_diff(&path, &abs));
                }
                return Ok(diff_from_raw(&path, false, ""));
            }
            Ok(diff_from_raw(&path, false, &raw))
        }
        _ => {
            let raw = raw_diff(workspace, &path, false)?;
            if !raw.trim().is_empty() {
                return Ok(diff_from_raw(&path, false, &raw));
            }
            let cached = raw_diff(workspace, &path, true)?;
            if !cached.trim().is_empty() {
                return Ok(diff_from_raw(&path, true, &cached));
            }
            if abs.is_file() && !is_tracked(workspace, &path) {
                return Ok(untracked_file_diff(&path, &abs));
            }
            Ok(diff_from_raw(&path, false, ""))
        }
    }
}

/// Read the diff for one file (legacy auto behavior).
pub fn diff(workspace: &Path, path: &str) -> Result<FileDiff, HarnessError> {
    diff_scope(workspace, path, "auto")
}

// ------------------------------------------------------------------ 暂存区

fn require_repo(workspace: &Path) -> Result<(), HarnessError> {
    if is_repo(workspace) {
        Ok(())
    } else {
        Err(HarnessError::Tool("not a git repository".into()))
    }
}

fn remove_untracked(workspace: &Path, path: &str) -> Result<(), HarnessError> {
    let abs = check_within(workspace, path)?;
    match std::fs::symlink_metadata(&abs) {
        Ok(md) => {
            let res = if md.is_dir() {
                std::fs::remove_dir_all(&abs)
            } else {
                std::fs::remove_file(&abs)
            };
            res.map_err(|e| HarnessError::Tool(format!("failed to remove {path}: {e}")))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(HarnessError::Tool(format!("failed to stat {path}: {e}"))),
    }
}

/// Stage one or more paths (including deletions and untracked files).
pub fn stage_paths(workspace: &Path, paths: &[String]) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let clean = validate_paths(workspace, paths)?;
    let mut args = vec!["add", "-A", "--"];
    args.extend(clean.iter().map(String::as_str));
    git(workspace, &args)?;
    Ok(())
}

/// Unstage one or more paths, leaving the working tree untouched.
pub fn unstage_paths(workspace: &Path, paths: &[String]) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let clean = validate_paths(workspace, paths)?;
    let st = status(workspace)?;
    let targets: Vec<String> = clean
        .into_iter()
        .filter(|p| {
            st.files
                .iter()
                .any(|f| paths_equal(&f.path, p) && (f.staged || f.conflicted))
        })
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = if has_head(workspace) {
        vec!["restore", "--staged", "--"]
    } else {
        vec!["rm", "--cached", "-r", "--quiet", "--"]
    };
    args.extend(targets.iter().map(String::as_str));
    git(workspace, &args)?;
    Ok(())
}

/// Discard all changes for one or more paths (staged + unstaged; untracked
/// files are deleted). Working tree is restored to HEAD.
pub fn discard_paths(workspace: &Path, paths: &[String]) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let clean = validate_paths(workspace, paths)?;
    let st = status(workspace)?;
    let head = has_head(workspace);
    for p in clean {
        let entry = st.files.iter().find(|f| paths_equal(&f.path, &p));
        let untracked = entry.map(|f| f.untracked).unwrap_or(false);
        if untracked {
            remove_untracked(workspace, &p)?;
            continue;
        }
        if head {
            git(
                workspace,
                &[
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    &p,
                ],
            )?;
        } else {
            // Unborn branch: unstage any staged add, then remove the file.
            let _ = git(workspace, &["rm", "--cached", "-r", "--quiet", "--", &p]);
            remove_untracked(workspace, &p)?;
        }
    }
    Ok(())
}

pub fn stage_all(workspace: &Path) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    git(workspace, &["add", "-A"])?;
    Ok(())
}

pub fn unstage_all(workspace: &Path) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let st = status(workspace)?;
    if !st.files.iter().any(|f| f.staged) {
        return Ok(());
    }
    if has_head(workspace) {
        git(workspace, &["reset", "--quiet"])?;
    } else {
        git(workspace, &["rm", "-r", "--cached", "--quiet", "--", "."])?;
    }
    Ok(())
}

pub fn discard_all(workspace: &Path, include_untracked: bool) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    if has_head(workspace) {
        git(
            workspace,
            &["restore", "--source=HEAD", "--staged", "--worktree", "--", "."],
        )?;
    } else {
        let _ = unstage_all(workspace);
    }
    if include_untracked {
        let st = status(workspace)?;
        for f in st.files.iter().filter(|f| f.untracked) {
            remove_untracked(workspace, &f.path)?;
        }
    }
    Ok(())
}

/// Split a unified diff into its file header and individual hunk chunks.
fn split_hunks(raw: &str) -> (String, Vec<String>) {
    let mut header = String::new();
    let mut hunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in raw.split_inclusive('\n') {
        if line.starts_with("@@") {
            if !cur.is_empty() {
                hunks.push(cur);
                cur = String::new();
            }
        }
        if hunks.is_empty() && cur.is_empty() && !line.starts_with("@@") {
            header.push_str(line);
        } else {
            cur.push_str(line);
        }
    }
    if !cur.is_empty() {
        hunks.push(cur);
    }
    (header, hunks)
}

fn extract_hunk_patch(raw: &str, index: usize) -> Result<String, HarnessError> {
    let (header, hunks) = split_hunks(raw);
    let Some(hunk) = hunks.get(index) else {
        return Err(HarnessError::Tool(format!(
            "hunk index {index} out of range ({} hunks)",
            hunks.len()
        )));
    };
    let mut patch = header;
    patch.push_str(hunk);
    if !patch.ends_with('\n') {
        patch.push('\n');
    }
    Ok(patch)
}

fn git_apply_patch(workspace: &Path, args: &[&str], patch: &str) -> Result<(), HarnessError> {
    let mut full = vec!["apply", "--whitespace=nowarn"];
    full.extend(args.iter().copied());
    full.push("-");
    let r = git_run_full(workspace, &full, Some(patch.as_bytes()))?;
    if !r.ok {
        return Err(HarnessError::Tool(run_failure(&r)));
    }
    Ok(())
}

/// Stage / unstage / discard a single hunk.
///
/// `scope`: `unstaged` (stage or discard a work-tree hunk) or `staged`
/// (unstage a cached hunk). `action`: `stage` | `unstage` | `discard`.
pub fn hunk_action(
    workspace: &Path,
    path: &str,
    scope: &str,
    index: usize,
    action: &str,
) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let path = clean_path(workspace, path)?;
    let scope = scope.trim().to_ascii_lowercase();
    let action = action.trim().to_ascii_lowercase();
    let abs = workspace.join(&path);
    let st = status(workspace)?;
    let untracked = st
        .files
        .iter()
        .find(|f| paths_equal(&f.path, &path))
        .map(|f| f.untracked)
        .unwrap_or(false)
        || (abs.is_file() && !is_tracked(workspace, &path));

    if untracked {
        if scope != "unstaged" {
            return Err(HarnessError::Tool("untracked file has no staged hunks".into()));
        }
        if index != 0 {
            return Err(HarnessError::Tool("untracked file has only one hunk".into()));
        }
        return match action.as_str() {
            "stage" => stage_paths(workspace, &[path]),
            "discard" => discard_paths(workspace, &[path]),
            _ => Err(HarnessError::Tool(format!("unsupported action: {action}"))),
        };
    }

    match (scope.as_str(), action.as_str()) {
        ("unstaged", "stage") | ("unstaged", "discard") => {
            let raw = raw_diff(workspace, &path, false)?;
            if raw.trim().is_empty() {
                return Err(HarnessError::Tool("no unstaged changes".into()));
            }
            let patch = extract_hunk_patch(&raw, index)?;
            if action == "stage" {
                git_apply_patch(workspace, &["--cached"], &patch)
            } else {
                git_apply_patch(workspace, &["--reverse"], &patch)
            }
        }
        ("staged", "unstage") => {
            let raw = raw_diff(workspace, &path, true)?;
            if raw.trim().is_empty() {
                return Err(HarnessError::Tool("no staged changes".into()));
            }
            let patch = extract_hunk_patch(&raw, index)?;
            git_apply_patch(workspace, &["--cached", "--reverse"], &patch)
        }
        _ => Err(HarnessError::Tool(format!(
            "unsupported hunk action: scope={scope} action={action}"
        ))),
    }
}

// ------------------------------------------------------------------ 分支 / 合并 / 变基

fn parse_branch_lines(raw: &str, remote: bool) -> Vec<BranchInfo> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let f: Vec<&str> = line.split('\u{1f}').collect();
        if f.len() < 6 {
            continue;
        }
        let name = f[1].trim();
        if name.is_empty() {
            continue;
        }
        if remote && (name.ends_with("/HEAD") || name == "HEAD") {
            continue;
        }
        out.push(BranchInfo {
            name: name.to_string(),
            current: f[0].trim() == "*",
            hash: f[2].trim().to_string(),
            upstream: f[3].trim().to_string(),
            date: f[4].trim().to_string(),
            subject: f[5].trim().to_string(),
            remote,
        });
    }
    out
}

/// List local branches, remote-tracking branches, and tags.
pub fn branches(workspace: &Path) -> Result<Branches, HarnessError> {
    require_repo(workspace)?;
    let (current, detached) = branch_name_for_status(workspace);
    let fmt = "%(HEAD)\u{1f}%(refname:short)\u{1f}%(objectname:short)\u{1f}%(upstream:short)\u{1f}%(committerdate:iso8601)\u{1f}%(subject)";
    let local_raw = git(
        workspace,
        &[
            "for-each-ref",
            &format!("--sort=-committerdate"),
            &format!("--format={fmt}"),
            "refs/heads",
        ],
    )?;
    let remote_raw = git(
        workspace,
        &[
            "for-each-ref",
            &format!("--sort=-committerdate"),
            &format!("--format={fmt}"),
            "refs/remotes",
        ],
    )
    .unwrap_or_default();
    Ok(Branches {
        current,
        detached,
        local: parse_branch_lines(&local_raw, false),
        remote: parse_branch_lines(&remote_raw, true),
        tags: tag_list(workspace)?,
    })
}

pub fn create_branch(
    workspace: &Path,
    name: &str,
    start: &str,
    checkout: bool,
) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid branch name: {name}")));
    }
    let start = start.trim();
    if !start.is_empty() && !valid_ref_arg(start) {
        return Err(HarnessError::Tool(format!("invalid start point: {start}")));
    }
    if checkout {
        let mut args = vec!["switch", "-c", name];
        if !start.is_empty() {
            args.push(start);
        }
        git(workspace, &args)?;
    } else {
        let mut args = vec!["branch", name];
        if !start.is_empty() {
            args.push(start);
        }
        git(workspace, &args)?;
    }
    Ok(())
}

/// Switch to a local branch; a remote-tracking name (`origin/feat`) creates a
/// local tracking branch when needed.
pub fn switch_branch(workspace: &Path, name: &str) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid branch name: {name}")));
    }
    let local_ref = format!("refs/heads/{name}");
    if git_probe(workspace, &["rev-parse", "--verify", "--quiet", &local_ref]).is_some() {
        git(workspace, &["switch", name])?;
        return Ok(());
    }
    let remote_ref = format!("refs/remotes/{name}");
    if git_probe(workspace, &["rev-parse", "--verify", "--quiet", &remote_ref]).is_some() {
        let local = name.split_once('/').map(|(_, b)| b).unwrap_or(name);
        if !valid_branch_arg(local) {
            return Err(HarnessError::Tool(format!("invalid local branch name derived from {name}")));
        }
        let local_ref2 = format!("refs/heads/{local}");
        if git_probe(workspace, &["rev-parse", "--verify", "--quiet", &local_ref2]).is_some() {
            git(workspace, &["switch", local])?;
        } else {
            git(workspace, &["switch", "-c", local, "--track", name])?;
        }
        return Ok(());
    }
    git(workspace, &["switch", name])?;
    Ok(())
}

pub fn delete_branch(workspace: &Path, name: &str, force: bool) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid branch name: {name}")));
    }
    let (current, detached) = branch_name_for_status(workspace);
    if !detached && current == name {
        return Err(HarnessError::Tool(
            "cannot delete the currently checked-out branch".into(),
        ));
    }
    if force {
        git(workspace, &["branch", "-D", name])?;
    } else {
        git(workspace, &["branch", "-d", name])?;
    }
    Ok(())
}

fn command_output(r: GitRun, workspace: &Path) -> CommandOutput {
    let mut parts: Vec<&str> = Vec::new();
    if !r.stdout.trim().is_empty() {
        parts.push(r.stdout.trim());
    }
    if !r.stderr.trim().is_empty() {
        parts.push(r.stderr.trim());
    }
    CommandOutput {
        ok: r.ok,
        output: parts.join("\n"),
        operation: operation_state(workspace),
    }
}

fn run_output(
    workspace: &Path,
    tail: &[&str],
    identity: bool,
) -> Result<CommandOutput, HarnessError> {
    let args = if identity {
        with_identity(workspace, tail)
    } else {
        tail.iter().map(|s| s.to_string()).collect()
    };
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = git_run_full(workspace, &refs, None)?;
    Ok(command_output(r, workspace))
}

pub fn merge_branch(workspace: &Path, target: &str) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let target = target.trim();
    if !valid_ref_arg(target) {
        return Err(HarnessError::Tool(format!("invalid merge target: {target}")));
    }
    run_output(workspace, &["merge", "--no-edit", target], true)
}

pub fn rebase_branch(workspace: &Path, target: &str) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let target = target.trim();
    if !valid_ref_arg(target) {
        return Err(HarnessError::Tool(format!("invalid rebase target: {target}")));
    }
    run_output(workspace, &["rebase", target], true)
}

pub fn cherry_pick(workspace: &Path, hash: &str) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let hash = hash.trim();
    if !valid_ref_arg(hash) {
        return Err(HarnessError::Tool(format!("invalid commit: {hash}")));
    }
    run_output(workspace, &["cherry-pick", hash], true)
}

pub fn operation_continue(workspace: &Path) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let Some(op) = operation_state(workspace) else {
        return Err(HarnessError::Tool("no operation in progress".into()));
    };
    match op.as_str() {
        "merge" => run_output(workspace, &["merge", "--continue"], true),
        "rebase" => run_output(workspace, &["rebase", "--continue"], true),
        "cherry-pick" => run_output(workspace, &["cherry-pick", "--continue"], true),
        "revert" => run_output(workspace, &["revert", "--continue"], true),
        other => Err(HarnessError::Tool(format!(
            "cannot continue operation: {other}"
        ))),
    }
}

pub fn operation_abort(workspace: &Path) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let Some(op) = operation_state(workspace) else {
        return Err(HarnessError::Tool("no operation in progress".into()));
    };
    match op.as_str() {
        "merge" => run_output(workspace, &["merge", "--abort"], false),
        "rebase" => run_output(workspace, &["rebase", "--abort"], false),
        "cherry-pick" => run_output(workspace, &["cherry-pick", "--abort"], false),
        "revert" => run_output(workspace, &["revert", "--abort"], false),
        other => Err(HarnessError::Tool(format!(
            "cannot abort operation: {other}"
        ))),
    }
}

/// Resolve one conflicted path: `stage` marks it resolved; `ours`/`theirs`
/// checks out that side and stages it.
pub fn resolve_path(workspace: &Path, path: &str, side: &str) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let path = clean_path(workspace, path)?;
    match side.trim().to_ascii_lowercase().as_str() {
        "stage" => stage_paths(workspace, &[path]),
        "ours" | "theirs" => {
            let flag = if side.trim().eq_ignore_ascii_case("ours") {
                "--ours"
            } else {
                "--theirs"
            };
            git(workspace, &["checkout", flag, "--", &path])?;
            stage_paths(workspace, &[path])
        }
        other => Err(HarnessError::Tool(format!("unknown resolution side: {other}"))),
    }
}

// ------------------------------------------------------------------ 历史 / blame

fn format_unix_date(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// Full detail (files, stats, patch hunks) for one commit.
pub fn commit_detail(workspace: &Path, hash: &str) -> Result<CommitDetail, HarnessError> {
    require_repo(workspace)?;
    let hash = hash.trim();
    if !valid_ref_arg(hash) {
        return Err(HarnessError::Tool(format!("invalid commit: {hash}")));
    }
    let meta = git(
        workspace,
        &["show", "-s", "--format=%H%x1f%an%x1f%aI%x1f%P%x1f%B", hash],
    )?;
    let mut mf = meta.splitn(5, '\u{1f}');
    let full_hash = mf.next().unwrap_or("").trim().to_string();
    let author = mf.next().unwrap_or("").trim().to_string();
    let date = mf.next().unwrap_or("").trim().to_string();
    let parents: Vec<String> = mf
        .next()
        .unwrap_or("")
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();
    let body = mf.next().unwrap_or("").trim().to_string();
    let subject = body.lines().next().unwrap_or("").to_string();

    let name_status = git(workspace, &["show", "--format=", "--name-status", hash])
        .unwrap_or_default();
    let numstat = git(workspace, &["show", "--format=", "--numstat", hash])
        .unwrap_or_default();

    let status_rows: Vec<(String, String)> = name_status
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let st = f.first().copied().unwrap_or("M").chars().next().unwrap_or('M');
            let path = f.last().copied().unwrap_or("").to_string();
            (st.to_string(), path)
        })
        .collect();
    let stat_rows: Vec<(u64, u64)> = numstat
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let a = f.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            let d = f.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            (a, d)
        })
        .collect();
    let mut files: Vec<CommitFileStat> = Vec::new();
    for (i, (st, path)) in status_rows.iter().enumerate() {
        let (added, removed) = stat_rows.get(i).copied().unwrap_or((0, 0));
        files.push(CommitFileStat {
            path: path.clone(),
            status: st.clone(),
            added,
            removed,
        });
    }

    let patch = git(
        workspace,
        &[
            "show",
            "--no-color",
            "--no-ext-diff",
            "-U3",
            "--format=",
            hash,
        ],
    )
    .unwrap_or_default();
    let hunks = parse_unified(&patch);
    Ok(CommitDetail {
        hash: full_hash,
        author,
        date,
        subject,
        body,
        parents,
        files,
        hunks,
    })
}

/// `git blame --line-porcelain` for a tracked file.
pub fn blame(workspace: &Path, path: &str) -> Result<Vec<BlameLine>, HarnessError> {
    require_repo(workspace)?;
    let path = clean_path(workspace, path)?;
    if !is_tracked(workspace, &path) {
        return Err(HarnessError::Tool(format!("file is not tracked: {path}")));
    }
    let raw = git(workspace, &["blame", "--line-porcelain", "--", &path])?;
    let mut out: Vec<BlameLine> = Vec::new();
    let mut hash = String::new();
    let mut line_no: u64 = 0;
    let mut author = String::new();
    let mut ts: i64 = 0;
    for line in raw.lines() {
        if let Some(content) = line.strip_prefix('\t') {
            out.push(BlameLine {
                line: line_no,
                hash: hash.chars().take(10).collect(),
                author: author.clone(),
                date: format_unix_date(ts),
                content: content.to_string(),
            });
            continue;
        }
        let mut parts = line.split_whitespace();
        if let Some(first) = parts.next() {
            if first.len() == 40 && first.chars().all(|c| c.is_ascii_hexdigit()) {
                hash = first.to_string();
                let _orig = parts.next();
                if let Some(fl) = parts.next() {
                    line_no = fl.parse().unwrap_or(line_no);
                }
                author.clear();
                ts = 0;
                continue;
            }
        }
        if let Some(v) = line.strip_prefix("author ") {
            author = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("author-time ") {
            ts = v.trim().parse().unwrap_or(0);
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ remote / tag / stash

/// Configured remotes (`name -> fetch URL`).
pub fn remotes(workspace: &Path) -> Result<Vec<RemoteInfo>, HarnessError> {
    require_repo(workspace)?;
    let raw = git(workspace, &["remote", "-v"])?;
    let mut out: Vec<RemoteInfo> = Vec::new();
    for line in raw.lines() {
        // `git remote -v` 输出 `name<TAB>url (fetch|push)`；URL（尤其本地路径）
        // 可能含空格，不能用 split_whitespace 取第二段。
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || out.iter().any(|r| r.name == name) {
            continue;
        }
        let mut url = rest.trim().to_string();
        for suffix in [" (fetch)", " (push)"] {
            if let Some(s) = url.strip_suffix(suffix) {
                url = s.trim().to_string();
                break;
            }
        }
        out.push(RemoteInfo {
            name: name.to_string(),
            url,
        });
    }
    Ok(out)
}

fn validate_remote_url(url: &str) -> bool {
    let u = url.trim();
    !u.is_empty()
        && u.len() <= 2000
        && !u.starts_with('-')
        && !u.chars().any(|c| c.is_control() || c == '\n' || c == '\r')
}

pub fn remote_add(workspace: &Path, name: &str, url: &str) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    let url = url.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid remote name: {name}")));
    }
    if !validate_remote_url(url) {
        return Err(HarnessError::Tool("invalid remote URL".into()));
    }
    git(workspace, &["remote", "add", name, url])?;
    Ok(())
}

pub fn remote_remove(workspace: &Path, name: &str) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid remote name: {name}")));
    }
    git(workspace, &["remote", "remove", name])?;
    Ok(())
}

pub fn remote_set_url(workspace: &Path, name: &str, url: &str) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    let url = url.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid remote name: {name}")));
    }
    if !validate_remote_url(url) {
        return Err(HarnessError::Tool("invalid remote URL".into()));
    }
    git(workspace, &["remote", "set-url", name, url])?;
    Ok(())
}

pub fn fetch(workspace: &Path, remote: &str) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let remote = remote.trim();
    if !remote.is_empty() && !valid_branch_arg(remote) {
        return Err(HarnessError::Tool(format!("invalid remote: {remote}")));
    }
    if remote.is_empty() {
        run_output(workspace, &["fetch", "--all", "--prune"], false)
    } else {
        run_output(workspace, &["fetch", "--prune", remote], false)
    }
}

pub fn pull(
    workspace: &Path,
    remote: &str,
    branch: &str,
) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let remote = remote.trim();
    let branch = branch.trim();
    if !remote.is_empty() && !valid_branch_arg(remote) {
        return Err(HarnessError::Tool(format!("invalid remote: {remote}")));
    }
    if !branch.is_empty() && !valid_branch_arg(branch) {
        return Err(HarnessError::Tool(format!("invalid branch: {branch}")));
    }
    if remote.is_empty() && !branch.is_empty() {
        return Err(HarnessError::Tool("remote is required when branch is set".into()));
    }
    let mut tail: Vec<&str> = vec!["pull", "--no-edit"];
    if !remote.is_empty() {
        tail.push(remote);
        if !branch.is_empty() {
            tail.push(branch);
        }
    }
    run_output(workspace, &tail, true)
}

pub fn push(
    workspace: &Path,
    remote: &str,
    branch: &str,
    set_upstream: bool,
    tags: bool,
) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let remote = remote.trim();
    let branch = branch.trim();
    if !remote.is_empty() && !valid_branch_arg(remote) {
        return Err(HarnessError::Tool(format!("invalid remote: {remote}")));
    }
    if !branch.is_empty() && !valid_branch_arg(branch) {
        return Err(HarnessError::Tool(format!("invalid branch: {branch}")));
    }
    if remote.is_empty() && !branch.is_empty() {
        return Err(HarnessError::Tool("remote is required when branch is set".into()));
    }
    let mut tail: Vec<&str> = vec!["push"];
    if set_upstream {
        tail.push("-u");
    }
    if tags {
        tail.push("--tags");
    }
    if !remote.is_empty() {
        tail.push(remote);
        if !branch.is_empty() {
            tail.push(branch);
        }
    }
    run_output(workspace, &tail, false)
}

pub fn tag_list(workspace: &Path) -> Result<Vec<TagInfo>, HarnessError> {
    require_repo(workspace)?;
    let raw = git(
        workspace,
        &[
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname:short)\u{1f}%(objectname:short)\u{1f}%(contents:subject)\u{1f}%(creatordate:iso8601)",
            "refs/tags",
        ],
    )?;
    let mut out = Vec::new();
    for line in raw.lines() {
        let f: Vec<&str> = line.split('\u{1f}').collect();
        if f.len() < 4 || f[0].trim().is_empty() {
            continue;
        }
        out.push(TagInfo {
            name: f[0].trim().to_string(),
            hash: f[1].trim().to_string(),
            subject: f[2].trim().to_string(),
            date: f[3].trim().to_string(),
        });
    }
    Ok(out)
}

pub fn tag_create(
    workspace: &Path,
    name: &str,
    message: &str,
    commit: &str,
) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid tag name: {name}")));
    }
    let commit = commit.trim();
    if !commit.is_empty() && !valid_ref_arg(commit) {
        return Err(HarnessError::Tool(format!("invalid commit: {commit}")));
    }
    let message = message.trim();
    let mut args: Vec<String> = Vec::new();
    if message.is_empty() {
        args.push("tag".into());
        args.push(name.to_string());
    } else {
        args.push("tag".into());
        args.push("-a".into());
        args.push(name.to_string());
        args.push("-m".into());
        args.push(message.to_string());
    }
    if !commit.is_empty() {
        args.push(commit.to_string());
    }
    let ident = identity_args(workspace);
    let mut all: Vec<String> = ident;
    all.extend(args);
    let refs: Vec<&str> = all.iter().map(String::as_str).collect();
    git(workspace, &refs)?;
    Ok(())
}

pub fn tag_delete(workspace: &Path, name: &str) -> Result<(), HarnessError> {
    require_repo(workspace)?;
    let name = name.trim();
    if !valid_branch_arg(name) {
        return Err(HarnessError::Tool(format!("invalid tag name: {name}")));
    }
    git(workspace, &["tag", "-d", name])?;
    Ok(())
}

pub fn stash_list(workspace: &Path) -> Result<Vec<StashEntry>, HarnessError> {
    require_repo(workspace)?;
    let raw = git(workspace, &["stash", "list", "--format=%gd%x1f%gs%x1f%cI"])?;
    let mut out = Vec::new();
    for (i, line) in raw.lines().enumerate() {
        let f: Vec<&str> = line.split('\u{1f}').collect();
        if f.len() < 3 {
            continue;
        }
        let reference = f[0].trim().to_string();
        let index = reference
            .trim_start_matches("stash@{")
            .trim_end_matches('}')
            .parse::<usize>()
            .unwrap_or(i);
        out.push(StashEntry {
            index,
            reference,
            subject: f[1].trim().to_string(),
            date: f[2].trim().to_string(),
        });
    }
    Ok(out)
}

pub fn stash_push(
    workspace: &Path,
    message: &str,
    include_untracked: bool,
) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let message = message.trim();
    let mut tail: Vec<&str> = vec!["stash", "push"];
    if include_untracked {
        tail.push("-u");
    }
    if !message.is_empty() {
        tail.push("-m");
        tail.push(message);
    }
    run_output(workspace, &tail, false)
}

pub fn stash_apply(
    workspace: &Path,
    index: usize,
    pop: bool,
) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let reference = format!("stash@{{{index}}}");
    let tail = vec!["stash", if pop { "pop" } else { "apply" }, &reference];
    run_output(workspace, &tail, false)
}

pub fn stash_drop(workspace: &Path, index: usize) -> Result<CommandOutput, HarnessError> {
    require_repo(workspace)?;
    let reference = format!("stash@{{{index}}}");
    run_output(workspace, &["stash", "drop", &reference], false)
}

/// Parse a unified diff into hunks.
fn parse_unified(raw: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut cur: Option<Hunk> = None;

    for line in raw.lines() {
        if line.starts_with("@@") {
            if let Some(h) = cur.take() {
                hunks.push(h);
            }
            cur = Some(parse_hunk_header(line));
            continue;
        }
        // Everything before the first hunk is file-level noise (`diff --git`,
        // `index`, `---`, `+++`).
        let Some(h) = cur.as_mut() else { continue };
        let (sign, text) = match line.chars().next() {
            Some('+') => ('+', &line[1..]),
            Some('-') => ('-', &line[1..]),
            Some('\\') => continue, // "\ No newline at end of file"
            _ => (' ', &line[1.min(line.len())..]),
        };
        h.lines.push(DiffLine {
            sign,
            text: text.to_string(),
        });
    }
    if let Some(h) = cur.take() {
        hunks.push(h);
    }
    hunks
}

/// Parse `@@ -a,b +c,d @@ optional section heading`.
fn parse_hunk_header(line: &str) -> Hunk {
    let mut h = Hunk {
        header: line.to_string(),
        old_start: 0,
        old_lines: 0,
        new_start: 0,
        new_lines: 0,
        lines: Vec::new(),
    };
    let nums: Vec<u64> = line
        .split(|c: char| !(c.is_ascii_digit()))
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    if nums.len() >= 4 {
        h.old_start = nums[0];
        h.old_lines = nums[1];
        h.new_start = nums[2];
        h.new_lines = nums[3];
    } else if nums.len() >= 2 {
        h.old_start = nums[0];
        h.new_start = nums[1];
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unified_diff_into_hunks() {
        let raw = "diff --git a/a.txt b/a.txt\nindex 111..222 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,4 @@\n one\n-two\n+TWO\n+extra\n three\n";
        let hunks = parse_unified(raw);
        assert_eq!(hunks.len(), 1);
        let h = &hunks[0];
        assert_eq!(h.old_start, 1);
        assert_eq!(h.old_lines, 3);
        assert_eq!(h.new_start, 1);
        assert_eq!(h.new_lines, 4);
        assert_eq!(h.lines.len(), 5);
        assert_eq!(h.lines[0].sign, ' ');
        assert_eq!(h.lines[0].text, "one");
        assert_eq!(h.lines[1].sign, '-');
        assert_eq!(h.lines[1].text, "two");
        assert_eq!(h.lines[2].sign, '+');
        assert_eq!(h.lines[2].text, "TWO");
    }

    #[test]
    fn parses_hunk_header_without_line_counts() {
        let h = parse_hunk_header("@@ -5 +7 @@");
        assert_eq!(h.old_start, 5);
        assert_eq!(h.new_start, 7);
    }

    #[test]
    fn multiple_hunks_are_split() {
        let raw = "@@ -1,1 +1,1 @@\n a\n@@ -10,1 +10,2 @@\n b\n+c\n";
        let hunks = parse_unified(raw);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[1].old_start, 10);
        assert_eq!(hunks[1].lines.len(), 2);
    }

    #[test]
    fn non_repo_reports_not_a_repo() {
        let dir = std::env::temp_dir().join(format!("parable-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = status(&dir).unwrap();
        assert!(!s.is_repo);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P3：pathspec 魔法串必须在进 git 之前被拒——`:/`、`:(top)` 都能锚定
    /// 仓库根越出 workspace，词法校验挡不住。
    #[test]
    fn diff_rejects_pathspec_magic() {
        let dir = std::env::temp_dir().join(format!("parable-git-magic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for p in [":/", ":(top)", ":!foo", ":(icase)README.md", ":/etc/passwd"] {
            let err = diff(&dir, p).unwrap_err();
            assert!(err.to_string().contains("pathspec"), "{p}: {err}");
        }
        // 普通路径不受影响（非 repo 只影响 diff 内容，不影响路径校验报错）。
        assert!(diff(&dir, "a.txt").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_within_rejects_pathspec_magic() {
        let dir = std::env::temp_dir().join(format!("parable-git-magic-cw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for p in [":/", ":(top)", ":!foo", ":(icase)README.md", ":/etc/passwd"] {
            let err = check_within(&dir, p).unwrap_err();
            assert!(err.to_string().contains("pathspec"), "{p}: {err}");
        }
        // 普通相对路径不受影响。
        assert!(check_within(&dir, "a.txt").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PATH-9：`check_within` 自身把 `\` 当分隔符，反斜杠写法的 `..` 段
    /// 不能绕过 `..` 检查（不依赖调用方预先归一）。
    #[test]
    fn check_within_rejects_backslash_parent_escape() {
        let dir = std::env::temp_dir().join(format!("parable-git-bs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(check_within(&dir, r"..\evil.txt").is_err());
        assert!(check_within(&dir, r"sub\..\..\evil.txt").is_err());
        assert!(check_within(&dir, "a.txt").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worktree_name_whitelist() {
        for ok in ["a", "task-1", "Feature_2", "Z", "x9-y_z"] {
            assert!(valid_worktree_name(ok), "{ok} should pass");
        }
        for bad in [
            "", "-lead", "_lead", ".dot", "a b", "a/b", "a\\b", "..", "a..b", "a:b", "a:b/c",
            "a\nb", "a'b", "中文",
        ] {
            assert!(!valid_worktree_name(bad), "{bad} should be rejected");
        }
        // 65 个字符超长拒绝。
        let long = "a".repeat(65);
        assert!(!valid_worktree_name(&long));
        assert!(valid_worktree_name(&"a".repeat(64)));
    }

    #[test]
    fn branch_arg_whitelist() {
        assert!(valid_branch_arg("feature/x"));
        assert!(valid_branch_arg("task-1"));
        for bad in ["", "-x", "/x", "x/", "a..b", "a b", "a\tb", "@", "p.lock", "a\x01b"] {
            assert!(!valid_branch_arg(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn parses_worktree_porcelain() {
        let raw = "worktree C:/repo/main\nHEAD 0123456789abcdef\nbranch refs/heads/main\n\n\
                   worktree C:/repo/wt1\nHEAD fedcba9876543210\nbranch refs/heads/feature/x\n\n\
                   worktree C:/repo/wt2\nHEAD 1111222233334444\ndetached\nlocked why\n\n\
                   worktree C:/bare.git\nbare\n";
        let wts = parse_worktree_porcelain(raw);
        assert_eq!(wts.len(), 4);
        assert!(wts[0].is_main);
        assert_eq!(wts[0].branch, "main");
        assert_eq!(wts[0].head, "0123456789");
        assert!(!wts[1].is_main);
        assert_eq!(wts[1].branch, "feature/x");
        assert!(wts[2].detached);
        assert!(wts[2].branch.is_empty());
        assert_eq!(wts[2].locked, "why");
        assert!(wts[3].bare);
        assert!(!wts[3].is_main);
    }

    /// worktree 全链路：init → add → list → 重复 add 拒绝 → 主工作树禁删 →
    /// remove。需要真实 git 可执行文件，找不到时跳过。
    #[test]
    fn worktree_add_list_remove_roundtrip() {
        if git_exe().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("parable-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
        git(&dir, &["init", "-q"]).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let mut args: Vec<&str> = id.to_vec();
        args.extend(["add", "-A"]);
        git(&dir, &args).unwrap();
        let mut cargs: Vec<&str> = id.to_vec();
        cargs.extend(["commit", "-q", "-m", "init"]);
        git(&dir, &cargs).unwrap();

        let wts = worktree_list(&dir).unwrap();
        assert_eq!(wts.len(), 1);
        assert!(wts[0].is_main);

        // add：branch 留空 → 复用 name。
        let wt = worktree_add(&dir, "task-1", "").unwrap();
        assert!(Path::new(&wt.path).is_dir());
        assert_eq!(wt.branch, "task-1");
        let wts = worktree_list(&dir).unwrap();
        assert_eq!(wts.len(), 2);
        assert!(wts.iter().any(|w| !w.is_main && w.branch == "task-1"));

        // 重复 add 同名 → git 拒绝（路径已存在）。
        assert!(worktree_add(&dir, "task-1", "").is_err());
        // 非法名字拒绝。
        assert!(worktree_add(&dir, "../escape", "b").is_err());
        // 主工作树禁删：主工作树目录名恰好也是合法 name 形态。
        let main_name = dir
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if valid_worktree_name(&main_name) {
            assert!(worktree_remove(&dir, &main_name).is_err());
        }
        // 不存在的名字拒绝。
        assert!(worktree_remove(&dir, "no-such-wt").is_err());
        // 正常 remove。
        worktree_remove(&dir, "task-1").unwrap();
        let wts = worktree_list(&dir).unwrap();
        assert_eq!(wts.len(), 1);
        assert!(!Path::new(&wt.path).exists(), "worktree dir should be gone");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
