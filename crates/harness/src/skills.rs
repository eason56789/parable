//! Skills — reusable workflow documents the agent loads on demand.
//!
//! A skill is a directory containing `SKILL.md`:
//!
//! ```text
//! ---
//! name: release-notes
//! description: Turn the git log into grouped Chinese release notes.
//! ---
//!
//! # Steps
//! 1. `git log --oneline <last-tag>..HEAD`
//! …
//! ```
//!
//! Two scopes exist, mirroring how Claude Code and dsh lay them out:
//!   - user:    `~/.parable/skills/<name>/SKILL.md`
//!   - project: `<workspace>/.parable/skills/<name>/SKILL.md`
//!
//! Only the YAML-ish front matter is parsed — we need `name`, `description` and
//! an optional `enabled: false`. The body stays opaque and is handed to the
//! model verbatim when the skill is loaded.
//!
//! Disabled skills are recorded in `<scope>/.disabled.json` as a name list
//! rather than by rewriting every SKILL.md, so the user's files stay untouched.
//!
//! The system prompt only carries each skill's name + description (a "menu");
//! the body is read by the `read_skill` tool when the model decides it needs it.
//! That keeps a big skill library from eating the context window every turn.

use crate::error::HarnessError;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// SKILL.md 最大读取字节数（SK-02）：超出跳过，防超大文件撑爆内存。
const MAX_SKILL_BYTES: usize = 256 * 1024;

/// Front matter + body of one skill file.
#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    /// Directory name, which is also the skill's stable id.
    pub id: String,
    pub name: String,
    pub description: String,
    /// "user" | "project"
    pub scope: String,
    pub enabled: bool,
    /// Absolute path to the `SKILL.md`.
    pub path: String,
    /// Markdown body after the front matter.
    pub body: String,
    /// Non-fatal problems found while loading (shown in the 诊断 panel).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
}

/// A file that failed to load at all.
#[derive(Debug, Clone, Serialize)]
pub struct SkillProblem {
    pub path: String,
    pub reason: String,
    /// "user" | "project" — which scope the bad file belongs to.
    pub scope: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillListing {
    pub skills: Vec<Skill>,
    pub problems: Vec<SkillProblem>,
}

/// Body of `POST /api/skills`.
#[derive(Debug, Deserialize)]
pub struct SkillInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub body: String,
    /// "user" | "project"; defaults to user.
    #[serde(default)]
    pub scope: Option<String>,
    /// Renaming: the directory name to replace. Empty when creating.
    #[serde(default)]
    pub rename_from: Option<String>,
}

/// 随二进制内置的技能（编译期嵌入）。首次启动会写入用户技能目录，
/// 之后与普通用户技能一样可查看、可禁用、可编辑；已存在同名文件时不覆盖。
pub const BUILTIN_SKILLS: &[(&str, &str)] = &[(
    "pdf",
    include_str!("../builtin_skills/pdf/SKILL.md"),
)];

/// 把内置技能落到指定的 skills 根目录（通常为用户 `~/.parable/skills`）。
///
/// 只补齐缺失的 `SKILL.md`：用户已经修改过或禁用的同名技能保持原样。
pub fn ensure_builtin_skills_in(dir: &Path) -> std::io::Result<()> {
    for (id, text) in BUILTIN_SKILLS {
        let skill_dir = dir.join(id);
        let file = skill_dir.join("SKILL.md");
        if file.exists() {
            continue;
        }
        std::fs::create_dir_all(&skill_dir)?;
        crate::atomic_write(&file, text.as_bytes())?;
        tracing::info!("installed built-in skill: {id} -> {}", file.display());
    }
    Ok(())
}

/// 将内置技能安装到当前用户的技能目录。
pub fn ensure_builtin_skills() -> std::io::Result<()> {
    ensure_builtin_skills_in(&user_dir())
}

/// Where the two scopes live for this process.
pub fn user_dir() -> PathBuf {
    crate::config::Config::skills_dir()
}

pub fn project_dir(workspace: &Path) -> PathBuf {
    workspace.join(".parable").join("skills")
}

fn scope_dir(scope: &str, workspace: &Path) -> PathBuf {
    match scope {
        "project" => project_dir(workspace),
        _ => user_dir(),
    }
}

/// Load every skill in both scopes.
///
/// A malformed file is reported in `problems` instead of aborting the listing —
/// one bad skill must not hide the rest.
pub fn list(workspace: &Path, scope: Option<&str>) -> SkillListing {
    let mut out = SkillListing {
        skills: Vec::new(),
        problems: Vec::new(),
    };
    let scopes: Vec<&str> = match scope {
        Some("user") => vec!["user"],
        Some("project") => vec!["project"],
        _ => vec!["user", "project"],
    };
    for s in scopes {
        let dir = scope_dir(s, workspace);
        let disabled = read_disabled(&dir);
        scan(&dir, s, &disabled, &mut out);
    }
    out.skills
        .sort_by(|a, b| a.scope.cmp(&b.scope).then(a.name.cmp(&b.name)));
    out
}

fn scan(dir: &Path, scope: &str, disabled: &[String], out: &mut SkillListing) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    // PATH-11：junction 不被 is_symlink() 识别，canonicalize 复核目标必须
    // 仍落在 skills 根内；根自身不可解析时保守跳过整个扫描。
    let Some(root_real) = dir.canonicalize().ok() else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        // SK-02：跳过符号链接目录，避免链接指向 skills 根之外的文件。
        if !p.is_dir() || p.is_symlink() {
            continue;
        }
        let Ok(real) = p.canonicalize() else {
            continue;
        };
        if !real.starts_with(&root_real) {
            continue;
        }
        let file = p.join("SKILL.md");
        if !file.exists() {
            continue;
        }
        let id = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let Ok(meta) = std::fs::metadata(&file) else {
            continue;
        };
        if meta.len() as usize > MAX_SKILL_BYTES {
            out.problems.push(SkillProblem {
                path: file.display().to_string(),
                reason: format!("SKILL.md 超过 {MAX_SKILL_BYTES} 字节，已跳过"),
                scope: scope.to_string(),
            });
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            out.problems.push(SkillProblem {
                path: file.display().to_string(),
                reason: "could not read the file".into(),
                scope: scope.to_string(),
            });
            continue;
        };
        match parse(&id, scope, &text) {
            Ok(mut skill) => {
                skill.path = file.display().to_string();
                skill.enabled = !disabled.iter().any(|d| d == &skill.id);
                out.skills.push(skill);
            }
            Err(reason) => out.problems.push(SkillProblem {
                path: file.display().to_string(),
                reason,
                scope: scope.to_string(),
            }),
        }
    }
}

/// Split `---` front matter from the body.
fn parse(id: &str, scope: &str, text: &str) -> Result<Skill, String> {
    // CRLF 行尾时 `lines()` 每行比磁盘字节少算 1 个 `\r`,body_start 按行
    // 累计会整体偏短,正文开头混进残留的 `--` 前缀;解析前统一归一为 `\n`。
    let text = text.replace("\r\n", "\n");
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("").trim();
    if first != "---" {
        return Err("SKILL.md must start with a `---` front matter block".into());
    }
    let mut name = String::new();
    let mut description = String::new();
    let mut enabled_flag: Option<bool> = None;
    let mut body_start = 0usize;
    let mut closed = false;
    let mut consumed = first.len() + 1;
    for line in lines.by_ref() {
        consumed += line.len() + 1;
        let t = line.trim();
        if t == "---" {
            closed = true;
            body_start = consumed;
            break;
        }
        let Some((k, v)) = t.split_once(':') else {
            continue;
        };
        let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
        match k.trim() {
            "name" => name = v,
            // SK-03：描述压成单行，避免 front matter 里的换行破坏菜单格式。
            "description" => description = v.lines().next().unwrap_or("").trim().to_string(),
            "enabled" => enabled_flag = Some(!matches!(v.as_str(), "false" | "no" | "0")),
            _ => {}
        }
    }
    if !closed {
        return Err("front matter is missing its closing `---`".into());
    }
    if description.is_empty() {
        return Err("front matter is missing the required `description` field".into());
    }
    let body = text.get(body_start..).unwrap_or("").trim_start().to_string();
    let mut warnings = Vec::new();
    if name.is_empty() {
        name = id.to_string();
        warnings.push("no `name` in front matter; using the directory name".into());
    }
    Ok(Skill {
        id: id.to_string(),
        name,
        description,
        scope: scope.to_string(),
        // `enabled: false` in the file is respected on top of the sidecar list.
        enabled: enabled_flag.unwrap_or(true),
        path: String::new(),
        body,
        warnings,
    })
}

/// Render a SKILL.md from its parts.
fn render(name: &str, description: &str, body: &str) -> String {
    let mut s = String::from("---\n");
    s.push_str(&format!("name: {name}\n"));
    s.push_str(&format!("description: {description}\n"));
    s.push_str("---\n\n");
    s.push_str(body.trim_start());
    s.push('\n');
    s
}

/// Create or update a skill. `rename_from` moves an existing directory.
pub fn save(
    workspace: &Path,
    input: &SkillInput,
) -> Result<Skill, HarnessError> {
    let slug = slugify(&input.name);
    if slug.is_empty() {
        return Err(HarnessError::Config(
            "skill name must contain lowercase letters, digits or dashes".into(),
        ));
    }
    if input.description.trim().is_empty() {
        return Err(HarnessError::Config("description is required".into()));
    }
    let scope = input.scope.as_deref().unwrap_or("user");
    let dir = scope_dir(scope, workspace);
    let target = dir.join(&slug);
    std::fs::create_dir_all(&target)?;

    // Renaming: drop the old directory once the new one is written.
    let old_slug = input
        .rename_from
        .as_deref()
        .map(slugify)
        .filter(|s| !s.is_empty() && *s != slug);

    let file = target.join("SKILL.md");
    let text = render(&slug, input.description.trim(), &input.body);
    crate::atomic_write(&file, text.as_bytes())?;

    if let Some(old) = old_slug {
        let old_dir = dir.join(&old);
        if old_dir.exists() && old_dir != target {
            let _ = std::fs::remove_dir_all(&old_dir);
        }
        let mut dis = read_disabled(&dir);
        dis.retain(|d| d != &old);
        let _ = write_disabled(&dir, &dis);
    }

    parse(&slug, scope, &text)
        .map(|mut s| {
            s.path = file.display().to_string();
            s
        })
        .map_err(|e| HarnessError::Config(e))
}

/* ------------------------------------------------------------------ *
 * 导入：skill 包（zip / 文件夹）与仓库地址
 *
 * 一个「skill 包」就是任意压缩包，只要里面某个目录含有 `SKILL.md`。
 * 仓库地址则是这条路径的线上版本：把 GitHub 仓库的 zipball 拉下来，
 * 按同样的规则找 `SKILL.md`。两种情况装完都是一个标准 skill 目录，
 * 之后与手写的 skill 没有区别（可禁用、可编辑、可删除）。
 *
 * 安全边界：
 *   - 只读取包内文件，绝不按包内路径写盘（防 zip-slip）；
 *   - 单文件 4 MB、整包 32 MB、最多 400 个文件、一次最多 40 个 skill；
 *   - 目标目录名一律 slug 化，`..`/`/`/`:` 这类字符进不了路径。
 * ------------------------------------------------------------------ */

const MAX_IMPORT_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMPORT_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_IMPORT_FILES: usize = 400;
const MAX_IMPORT_SKILLS: usize = 40;

struct ArchiveFile {
    /// 包内相对路径，统一用 `/` 分隔，已去掉开头的 `./`。
    name: String,
    data: Vec<u8>,
}

/// 读一个 zip 包到内存。只收普通文件，目录项与越界路径直接丢掉。
fn read_zip(bytes: &[u8]) -> Result<Vec<ArchiveFile>, HarnessError> {
    let cursor = std::io::Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(cursor)
        .map_err(|e| HarnessError::Config(format!("不是有效的 zip 包: {e}")))?;
    let mut out: Vec<ArchiveFile> = Vec::new();
    let mut total = 0usize;
    for i in 0..zip.len() {
        if out.len() >= MAX_IMPORT_FILES {
            break;
        }
        let Ok(mut f) = zip.by_index(i) else { continue };
        if f.is_dir() {
            continue;
        }
        // enclosed_name 会拒绝 `..`、绝对路径与盘符前缀，防 zip-slip。
        let Some(path) = f.enclosed_name() else { continue };
        let name = path
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let size = f.size() as usize;
        if size > MAX_IMPORT_FILE_BYTES {
            continue;
        }
        total += size;
        if total > MAX_IMPORT_TOTAL_BYTES {
            return Err(HarnessError::Config(
                "压缩包解压后超过 32 MB，已中止导入".into(),
            ));
        }
        let mut data = Vec::with_capacity(size.min(64 * 1024));
        use std::io::Read as _;
        if f.read_to_end(&mut data).is_err() {
            continue;
        }
        out.push(ArchiveFile { name, data });
    }
    Ok(out)
}

fn zip_stem(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.trim_end_matches(".zip").trim_end_matches(".ZIP").to_string()
}

/// 找包里所有「含有 SKILL.md 的目录」，返回 `(根前缀, 该 skill 的文件)`。
fn group_skills(files: Vec<ArchiveFile>) -> Vec<(String, Vec<ArchiveFile>)> {
    let mut roots: Vec<String> = Vec::new();
    for f in &files {
        if let Some(rest) = f.name.strip_suffix("SKILL.md") {
            let root = rest.trim_end_matches('/').to_string();
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    // 浅的在前：仓库根既是一个 skill、子目录里又是一个 skill 时，两者都装。
    roots.sort_by_key(|r| r.matches('/').count());
    let mut out = Vec::new();
    for root in roots {
        let prefix = if root.is_empty() {
            String::new()
        } else {
            format!("{root}/")
        };
        let members: Vec<ArchiveFile> = files
            .iter()
            .filter(|f| f.name.starts_with(&prefix))
            .map(|f| ArchiveFile {
                name: f.name[prefix.len()..].to_string(),
                data: f.data.clone(),
            })
            .filter(|f| !f.name.is_empty() && !f.name.split('/').any(|seg| seg == ".."))
            .collect();
        out.push((root, members));
    }
    out
}

/// 没有 front matter 的 SKILL.md 也照收：用目录名 + 首段文字补一段合法头部。
/// 导入的价值在于「别人写的东西能直接用」，不该因为少三行 YAML 就整包失败。
fn ensure_front_matter(text: &str, fallback_name: &str) -> String {
    if text.trim_start().starts_with("---") {
        return text.to_string();
    }
    let mut desc = String::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            if desc.is_empty() {
                continue;
            }
            break;
        }
        if !desc.is_empty() {
            desc.push(' ');
        }
        desc.push_str(l);
        if desc.chars().count() > 200 {
            break;
        }
    }
    if desc.is_empty() {
        desc = format!("Imported skill {fallback_name}");
    }
    let desc = desc.replace('\n', " ");
    fn yaml_quote(s: &str) -> String {
        let first = s.chars().next().unwrap_or('a');
        let needs = s.contains(':')
            || s.contains('#')
            || s.contains("  ")
            || matches!(
                first,
                '*' | '&' | '!' | '|' | '>' | '@' | '`' | '%' | '{' | '[' | '-' | '?'
            );
        if needs {
            format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
        } else {
            s.to_string()
        }
    }
    format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}",
        yaml_quote(fallback_name),
        yaml_quote(&desc),
        text.trim_start()
    )
}

fn write_skill_dir(
    scope: &str,
    workspace: &Path,
    members: &[ArchiveFile],
    dir_hint: &str,
) -> Result<Skill, HarnessError> {
    let skill_md = members
        .iter()
        .find(|f| f.name == "SKILL.md")
        .ok_or_else(|| HarnessError::Config("skill 目录里没有 SKILL.md".into()))?;
    let raw = String::from_utf8_lossy(&skill_md.data).to_string();
    let hinted = ensure_front_matter(&raw, &slugify(dir_hint));
    if let Ok(s) = parse(&slugify(dir_hint), scope, &hinted) {
        let slug = slugify(&s.name);
        if !slug.is_empty() {
            let root = scope_dir(scope, workspace).join(&slug);
            std::fs::create_dir_all(&root)?;
            for f in members {
                // 有些 zip 把目录项标成普通文件（名字以 `/` 结尾）或带空路径段；
                // 这类条目不是文件，跳过即可，别让一次导入因为设计脏数据整包失败。
                if f.name.ends_with('/')
                    || f.name.split('/').any(|seg| seg.is_empty() || seg == ".")
                {
                    continue;
                }
                let target = root.join(f.name.replace('\\', "/"));
                // 目标路径必须仍在 root 内（双保险，enclosed_name 已挡过一次）。
                if !target.starts_with(&root) {
                    continue;
                }
                if let Some(dir) = target.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let data = if f.name == "SKILL.md" {
                    hinted.as_bytes().to_vec()
                } else {
                    f.data.clone()
                };
                crate::atomic_write(&target, &data)?;
            }
            let mut skill = parse(&slug, scope, &hinted).map_err(HarnessError::Config)?;
            skill.path = root.join("SKILL.md").display().to_string();
            return Ok(skill);
        }
    }
    Err(HarnessError::Config(format!(
        "SKILL.md 无法解析（{dir_hint}）：需要有 name / description 头部"
    )))
}

/// 从一个 zip 包的字节导入一个或多个 skill。
pub fn install_archive_bytes(
    bytes: &[u8],
    scope: &str,
    workspace: &Path,
    name_hint: &str,
) -> Result<Vec<Skill>, HarnessError> {
    let files = read_zip(bytes)?;
    let groups = group_skills(files);
    if groups.is_empty() {
        return Err(HarnessError::Config(
            "压缩包里没有找到任何 SKILL.md".into(),
        ));
    }
    if groups.len() > MAX_IMPORT_SKILLS {
        return Err(HarnessError::Config(format!(
            "一次最多导入 {MAX_IMPORT_SKILLS} 个 skill，这个包里有 {} 个",
            groups.len()
        )));
    }
    let mut installed = Vec::new();
    for (root, members) in groups {
        let hint = if root.is_empty() {
            name_hint.to_string()
        } else {
            root.rsplit('/').next().unwrap_or(&root).to_string()
        };
        match write_skill_dir(scope, workspace, &members, &hint) {
            Ok(s) => installed.push(s),
            Err(e) => tracing::warn!("导入 skill {} 失败: {e}", root),
        }
    }
    if installed.is_empty() {
        return Err(HarnessError::Config(
            "包里的 SKILL.md 都没能导入（缺少 name/description 头部？）".into(),
        ));
    }
    Ok(installed)
}

/// 从本地 zip 文件导入。
pub fn install_zip_file(
    path: &Path,
    scope: &str,
    workspace: &Path,
) -> Result<Vec<Skill>, HarnessError> {
    let bytes = std::fs::read(path)?;
    if bytes.len() > MAX_IMPORT_TOTAL_BYTES {
        return Err(HarnessError::Config("文件超过 32 MB，已中止导入".into()));
    }
    let hint = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| zip_stem(&path.to_string_lossy()));
    install_archive_bytes(&bytes, scope, workspace, &hint)
}

/// 从一个本地目录导入（用户已经解压好、或直接把别人的 skill 目录拖进来）。
pub fn install_dir(path: &Path, scope: &str, workspace: &Path) -> Result<Vec<Skill>, HarnessError> {
    if !path.is_dir() {
        return Err(HarnessError::Config("不是文件夹".into()));
    }
    let mut files = Vec::new();
    let mut total = 0usize;
    let walker = walkdir::WalkDir::new(path)
        .max_depth(8)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(e.file_type().is_dir() && (n == ".git" || n == "node_modules" || n == ".parable"))
        });
    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        if files.len() >= MAX_IMPORT_FILES {
            break;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let size = meta.len() as usize;
        if size > MAX_IMPORT_FILE_BYTES {
            continue;
        }
        total += size;
        if total > MAX_IMPORT_TOTAL_BYTES {
            return Err(HarnessError::Config("目录内容超过 32 MB，已中止导入".into()));
        }
        let Ok(rel) = entry.path().strip_prefix(path) else { continue };
        let name = rel.to_string_lossy().replace('\\', "/");
        if name.is_empty() {
            continue;
        }
        if let Ok(data) = std::fs::read(entry.path()) {
            files.push(ArchiveFile { name, data });
        }
    }
    let hint = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "skill".into());
    let groups = group_skills(files);
    if groups.is_empty() {
        return Err(HarnessError::Config("这个文件夹里没有 SKILL.md".into()));
    }
    let mut installed = Vec::new();
    for (root, members) in groups {
        let hint = if root.is_empty() {
            hint.clone()
        } else {
            root.rsplit('/').next().unwrap_or(&root).to_string()
        };
        if let Ok(s) = write_skill_dir(scope, workspace, &members, &hint) {
            installed.push(s);
        }
    }
    if installed.is_empty() {
        return Err(HarnessError::Config("没有可导入的 skill".into()));
    }
    Ok(installed)
}

/// 把仓库地址翻译成「可以直接下载的 zip」。
///
/// 支持：
///   - `https://github.com/o/r`              → 默认分支 zipball
///   - `https://github.com/o/r/tree/b/sub`   → 指定分支 zipball（装整包，全部 skill）
///   - `https://api.github.com/repos/o/r/zipball/b` / `…/archive/refs/heads/b.zip`
///   - 任意以 `.zip` 结尾、或返回 zip 的直链
pub fn repo_zip_url(raw: &str) -> Result<String, HarnessError> {
    let url = raw.trim();
    if url.is_empty() {
        return Err(HarnessError::Config("仓库地址不能为空".into()));
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if let Some(rest) = lower
            .strip_prefix("https://github.com/")
            .or_else(|| lower.strip_prefix("http://github.com/"))
            .or_else(|| lower.strip_prefix("https://www.github.com/"))
        {
            // 保留原始大小写：owner/repo 不区分大小写，分支名区分。
            let orig_rest = &url[url.len() - rest.len()..];
            let mut parts = orig_rest.split('/');
            let owner = parts.next().unwrap_or("");
            let repo = parts.next().unwrap_or("").trim_end_matches(".git");
            if owner.is_empty() || repo.is_empty() {
                return Err(HarnessError::Config(
                    "仓库地址应形如 https://github.com/owner/repo".into(),
                ));
            }
            let tail: Vec<&str> = parts.collect();
            let branch = if tail.len() >= 2 && (tail[0] == "tree" || tail[0] == "blob") {
                Some(tail[1].to_string())
            } else if tail.len() == 1 && !tail[0].is_empty() && tail[0] != "tree" {
                Some(tail[0].to_string())
            } else {
                None
            };
            return Ok(match branch {
                Some(b) => format!("https://api.github.com/repos/{owner}/{repo}/zipball/{b}"),
                None => format!("https://api.github.com/repos/{owner}/{repo}/zipball"),
            });
        }
        if lower.ends_with(".zip")
            || lower.contains("/zipball")
            || lower.contains("/archive/refs/")
            || lower.contains("codeload.")
        {
            return Ok(url.to_string());
        }
        return Err(HarnessError::Config(
            "目前只支持 GitHub 仓库地址，或一个直接指向 zip 包的链接".into(),
        ));
    }
    // `owner/repo` 简写
    let shorth = url.trim_end_matches(".git");
    if shorth.split('/').count() == 2 && !shorth.contains(' ') {
        return Ok(format!("https://api.github.com/repos/{shorth}/zipball"));
    }
    Err(HarnessError::Config(
        "请填 https://github.com/owner/repo，或选择本地 zip 包".into(),
    ))
}

/// 下载仓库 zipball 并导入其中的 skill。
pub async fn install_from_repo(
    url: &str,
    scope: &str,
    workspace: &Path,
) -> Result<Vec<Skill>, HarnessError> {
    let zip_url = repo_zip_url(url)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .user_agent("parable-skill-import/1.0")
        .build()
        .map_err(|e| HarnessError::Other(format!("HTTP 客户端初始化失败: {e}")))?;
    let resp = client
        .get(&zip_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| HarnessError::Other(format!("下载仓库失败: {e}")))?;
    if !resp.status().is_success() {
        let code = resp.status();
        let hint = match code.as_u16() {
            404 => "（仓库不存在、是私有仓库，或分支名写错了）",
            403 => "（GitHub 限流或仓库不可访问）",
            _ => "",
        };
        return Err(HarnessError::Other(format!(
            "下载仓库失败: HTTP {code}{hint}"
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| HarnessError::Other(format!("读取仓库内容失败: {e}")))?;
    if bytes.len() > MAX_IMPORT_TOTAL_BYTES {
        return Err(HarnessError::Config("仓库压缩包超过 32 MB，已中止导入".into()));
    }
    let hint = url
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .rsplit('/')
        .next()
        .unwrap_or("skill")
        .to_string();
    install_archive_bytes(&bytes, scope, workspace, &hint)
}

/// Delete a skill directory.
pub fn remove(workspace: &Path, scope: &str, id: &str) -> Result<bool, HarnessError> {    let slug = slugify(id);
    if slug.is_empty() {
        return Err(HarnessError::Config("invalid skill id".into()));
    }
    let dir = scope_dir(scope, workspace).join(&slug);
    // Never delete outside the skills root, even if `id` contained `..`.
    if !dir.starts_with(scope_dir(scope, workspace)) {
        return Err(HarnessError::Config("invalid skill id".into()));
    }
    if !dir.exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&dir)?;
    let mut dis = read_disabled(&scope_dir(scope, workspace));
    dis.retain(|d| d != &slug);
    let _ = write_disabled(&scope_dir(scope, workspace), &dis);
    Ok(true)
}

/// Enable or disable a skill without touching its SKILL.md.
pub fn set_enabled(
    workspace: &Path,
    scope: &str,
    id: &str,
    enabled: bool,
) -> Result<bool, HarnessError> {
    let slug = slugify(id);
    if slug.is_empty() {
        return Err(HarnessError::Config("invalid skill id".into()));
    }
    let dir = scope_dir(scope, workspace);
    if !dir.join(&slug).join("SKILL.md").exists() {
        return Err(HarnessError::NotFound(format!("skill {slug}")));
    }
    let mut dis = read_disabled(&dir);
    let had = dis.iter().any(|d| d == &slug);
    if enabled {
        dis.retain(|d| d != &slug);
    } else if !had {
        dis.push(slug);
    }
    write_disabled(&dir, &dis)?;
    Ok(true)
}

/// Load one skill's full body, for the `read_skill` tool.
///
/// SK-01：被 sidecar 或 front matter 禁用的技能不可读，返回 None（与菜单
/// 里不出现保持一致），而不是绕过禁用把正文交给模型。
pub fn read_body(workspace: &Path, scope: &str, id: &str) -> Option<Skill> {
    let slug = slugify(id);
    let dir = scope_dir(scope, workspace);
    let disabled = read_disabled(&dir);
    if disabled.iter().any(|d| d == &slug) {
        return None;
    }
    let file = dir.join(&slug).join("SKILL.md");
    let meta = std::fs::metadata(&file).ok()?;
    if meta.len() as usize > MAX_SKILL_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&file).ok()?;
    let mut s = parse(&slug, scope, &text).ok()?;
    if !s.enabled {
        return None;
    }
    s.path = file.display().to_string();
    Some(s)
}

/// The "menu" appended to the system prompt: one line per enabled skill.
///
/// Deliberately short — the body is fetched with `read_skill` only when the
/// model decides the skill applies.
pub fn prompt_block(workspace: &Path) -> Option<String> {
    let listing = list(workspace, None);
    let enabled: Vec<&Skill> = listing.skills.iter().filter(|s| s.enabled).collect();
    if enabled.is_empty() {
        return None;
    }
    let mut s = String::from(
        "# Skills\n\
         Reusable procedures you can follow. When a request matches one of these, \
         call `read_skill` with its id first and follow the steps in the document \
         instead of improvising.\n\n",
    );
    for sk in enabled {
        s.push_str(&format!("- `{}` — {}\n", sk.id, sk.description));
    }
    Some(s)
}

// ---------------------------------------------------------------- helpers

/// Lowercase letters, digits and dashes only.
fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if (c == '-' || c == '_' || c == ' ') && !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

/// `/skill-id [补充要求]` → 给模型的显式技能调用指令。
///
/// 对齐 ZCode 的 skill mention：斜杠命令在正文里点名一个技能时，让模型先
/// 调 `read_skill` 读完整 SKILL.md 再照做，而不是靠模型从系统提示的技能菜单
/// 里自己猜。只有匹配到已启用技能才展开；否则返回 None，保持普通消息原样。
pub fn expand_slash_command(workspace: &Path, text: &str) -> Option<String> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('/')?.trim_start();
    if rest.is_empty() {
        return None;
    }
    let listing = list(workspace, None);
    let mut chosen: Option<(&Skill, String)> = None;

    // 1) 单 token：技能 id 或单 token 名称。
    let mut parts = rest.splitn(2, char::is_whitespace);
    let token = parts.next()?.trim();
    let args_after_token = parts.next().unwrap_or("").trim().to_string();
    if !token.is_empty() {
        // 与 read_skill 的查找顺序一致：用户技能优先于项目技能。
        for scope in ["user", "project"] {
            if let Some(sk) = listing.skills.iter().find(|s| {
                s.enabled
                    && s.scope == scope
                    && (s.id.eq_ignore_ascii_case(token)
                        || s.name.trim().eq_ignore_ascii_case(token))
            }) {
                chosen = Some((sk, args_after_token.clone()));
                break;
            }
        }
    }

    // 2) 显示名里含空格（例如 "Demo Skill"）或中文名：允许按完整名称前缀匹配。
    if chosen.is_none() {
        let mut candidates: Vec<&Skill> = listing.skills.iter().filter(|s| s.enabled).collect();
        candidates.sort_by(|a, b| {
            let rank = |s: &Skill| if s.scope == "user" { 0 } else { 1 };
            rank(a)
                .cmp(&rank(b))
                .then(b.name.trim().len().cmp(&a.name.trim().len()))
        });
        for sk in candidates {
            let name = sk.name.trim();
            if name.is_empty() || rest.len() < name.len() {
                continue;
            }
            let Some(head) = rest.get(..name.len()) else { continue };
            if !head.eq_ignore_ascii_case(name) {
                continue;
            }
            let after = &rest[name.len()..];
            let boundary = after
                .chars()
                .next()
                .map(|c| c.is_whitespace())
                .unwrap_or(true);
            if boundary {
                chosen = Some((sk, after.trim().to_string()));
                break;
            }
        }
    }

    let (sk, args) = chosen?;
    let arg_json = serde_json::json!({"id": sk.id, "scope": sk.scope}).to_string();
    let mut out = format!(
        "【技能调用】用户通过 `/{}` 明确指定使用已安装技能「{}」。\n\
         请先调用 `read_skill` 工具，参数 `{}`，完整读取该技能的 SKILL.md，并严格遵循其中的步骤、约束与输出要求执行；不要跳过读取，也不要凭经验自行改写流程。",
        sk.id, sk.name, arg_json
    );
    if args.is_empty() {
        out.push_str("\n\n用户没有附加说明，请按技能文档执行。");
    } else {
        out.push_str("\n\n用户补充要求：\n");
        out.push_str(&args);
    }
    Some(out)
}

fn disabled_path(dir: &Path) -> PathBuf {
    dir.join(".disabled.json")
}

fn read_disabled(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(disabled_path(dir)) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&text).unwrap_or_default()
}

fn write_disabled(dir: &Path, list: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let body = serde_json::to_vec_pretty(list).unwrap_or_default();
    crate::atomic_write(&disabled_path(dir), &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestHome;

    /// Every test here points the *user* scope at its own scratch dir through
    /// `PARABLE_HOME`, which is process-wide. The env lock / restore / cleanup
    /// live in the shared [`TestHome`] helper; without the lock the tests race
    /// on that variable and see each other's skills.
    struct Scratch(TestHome);

    impl Scratch {
        fn new(tag: &str) -> Self {
            Self(TestHome::new(tag))
        }
        fn ws(&self) -> PathBuf {
            self.0.root().join("ws")
        }
    }

    fn write_skill(dir: &Path, slug: &str, text: &str) {
        let d = dir.join(slug);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), text).unwrap();
    }

    #[test]
    fn parses_front_matter_and_body() {
        let text = "---\nname: demo\ndescription: does a thing\n---\n\n# Steps\n1. go\n";
        let s = parse("demo", "user", text).unwrap();
        assert_eq!(s.name, "demo");
        assert_eq!(s.description, "does a thing");
        assert!(s.body.starts_with("# Steps"));
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn rejects_a_missing_description() {
        let text = "---\nname: demo\n---\nbody\n";
        let e = parse("demo", "user", text).unwrap_err();
        assert!(e.contains("description"), "got: {e}");
    }

    #[test]
    fn rejects_unterminated_front_matter() {
        let text = "---\nname: demo\ndescription: x\n";
        let e = parse("demo", "user", text).unwrap_err();
        assert!(e.contains("closing"), "got: {e}");
    }

    #[test]
    fn falls_back_to_the_directory_name() {
        let text = "---\ndescription: x\n---\nbody\n";
        let s = parse("dir-name", "user", text).unwrap();
        assert_eq!(s.name, "dir-name");
        assert_eq!(s.warnings.len(), 1);
    }

    #[test]
    fn slugify_normalises() {
        assert_eq!(slugify("Release Notes"), "release-notes");
        assert_eq!(slugify("  a_b__c  "), "a-b-c");
        assert_eq!(slugify("---"), "");
        assert_eq!(slugify("中文"), "");
    }

    #[test]
    fn slash_skill_expands_to_explicit_read_skill_prompt() {
        let sc = Scratch::new("slash-skill");
        let ws = sc.ws();
        write_skill(
            &project_dir(&ws),
            "demo-skill",
            "---\nname: Demo Skill\ndescription: demo\n---\n\n# Steps\n1. do it\n",
        );
        let out = expand_slash_command(&ws, "/demo-skill 帮我处理这段文本").unwrap();
        assert!(out.contains("read_skill"), "got: {out}");
        assert!(out.contains("\"id\":\"demo-skill\""), "got: {out}");
        assert!(out.contains("\"scope\":\"project\""), "got: {out}");
        assert!(out.contains("帮我处理这段文本"), "got: {out}");
        // 也可以直接输入技能显示名（含空格时按完整名称前缀匹配）。
        let by_name = expand_slash_command(&ws, "/Demo Skill 你好").unwrap();
        assert!(by_name.contains("\"id\":\"demo-skill\""), "got: {by_name}");
        assert!(by_name.contains("你好"), "got: {by_name}");
        // 没有附加要求时也给出明确指令，不会退化成空提示。
        let bare = expand_slash_command(&ws, "/demo-skill").unwrap();
        assert!(bare.contains("请按技能文档执行"), "got: {bare}");
        // 未知命令 / 普通斜杠文本保持原样，交给原发送链路。
        assert!(expand_slash_command(&ws, "/unknown").is_none());
        assert!(expand_slash_command(&ws, "普通消息").is_none());
    }

    #[test]
    fn slash_skill_skips_disabled_skills() {
        let sc = Scratch::new("slash-disabled");
        let ws = sc.ws();
        write_skill(
            &project_dir(&ws),
            "off-skill",
            "---\nname: Off\ndescription: demo\n---\nbody\n",
        );
        set_enabled(&ws, "project", "off-skill", false).unwrap();
        assert!(expand_slash_command(&ws, "/off-skill").is_none());
    }

    #[tokio::test]
    async fn round_trips_through_disk() {
        let sc = Scratch::new("rt");
        let ws = sc.ws();
        let saved = save(
            &ws,
            &SkillInput {
                name: "Release Notes".into(),
                description: "group commits".into(),
                body: "# Steps\n1. git log".into(),
                scope: Some("project".into()),
                rename_from: None,
            },
        )
        .unwrap();
        assert_eq!(saved.id, "release-notes");
        let listing = list(&ws, Some("project"));
        assert_eq!(listing.skills.len(), 1);
        assert!(listing.skills[0].body.contains("git log"));
    }

    #[tokio::test]
    async fn disable_writes_a_sidecar_not_the_skill_file() {
        let sc = Scratch::new("dis");
        let ws = sc.ws();
        save(
            &ws,
            &SkillInput {
                name: "t".into(),
                description: "d".into(),
                body: "b".into(),
                scope: Some("project".into()),
                rename_from: None,
            },
        )
        .unwrap();
        set_enabled(&ws, "project", "t", false).unwrap();
        let listing = list(&ws, Some("project"));
        assert!(!listing.skills[0].enabled);
        // The SKILL.md itself is untouched.
        let text = std::fs::read_to_string(project_dir(&ws).join("t/SKILL.md")).unwrap();
        assert!(!text.contains("enabled"));
        // And the prompt menu skips it.
        assert!(prompt_block(&ws).is_none());
        set_enabled(&ws, "project", "t", true).unwrap();
        assert!(prompt_block(&ws).unwrap().contains("`t` — d"));
    }

    #[tokio::test]
    async fn rename_moves_the_directory() {
        let sc = Scratch::new("ren");
        let ws = sc.ws();
        save(
            &ws,
            &SkillInput {
                name: "old".into(),
                description: "d".into(),
                body: "b".into(),
                scope: Some("user".into()),
                rename_from: None,
            },
        )
        .unwrap();
        save(
            &ws,
            &SkillInput {
                name: "new".into(),
                description: "d2".into(),
                body: "b2".into(),
                scope: Some("user".into()),
                rename_from: Some("old".into()),
            },
        )
        .unwrap();
        let ids: Vec<String> = list(&ws, Some("user")).skills.into_iter().map(|s| s.id).collect();
        assert_eq!(ids, vec!["new".to_string()]);
    }

    #[tokio::test]
    async fn delete_removes_the_directory() {
        let sc = Scratch::new("rm");
        let ws = sc.ws();
        save(
            &ws,
            &SkillInput {
                name: "gone".into(),
                description: "d".into(),
                body: "b".into(),
                scope: Some("project".into()),
                rename_from: None,
            },
        )
        .unwrap();
        assert!(remove(&ws, "project", "gone").unwrap());
        assert!(!remove(&ws, "project", "gone").unwrap());
        assert!(list(&ws, Some("project")).skills.is_empty());
    }

    #[test]
    fn a_broken_file_does_not_hide_the_others() {
        let sc = Scratch::new("broken");
        let ws = sc.ws();
        let dir = project_dir(&ws);
        write_skill(&dir, "good", "---\ndescription: ok\n---\nbody\n");
        write_skill(&dir, "bad", "no front matter\n");
        let listing = list(&ws, Some("project"));
        assert_eq!(listing.skills.len(), 1);
        assert_eq!(listing.skills[0].id, "good");
        assert_eq!(listing.problems.len(), 1);
        assert!(listing.problems[0].reason.contains("front matter"));
    }

    #[test]
    fn rejects_traversal_ids() {
        let sc = Scratch::new("trav");
        let ws = sc.ws();
        assert!(remove(&ws, "project", "../../etc").unwrap_or(false) == false);
    }

    /* ---------------- 导入：zip 包 / 仓库地址 ---------------- */

    /// 造一个只含 `SKILL.md` 的最小 zip 包（可选多套一层目录）。
    fn zip_with(entries: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write as _;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, body) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(body.as_bytes()).unwrap();
            }
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn imports_a_skill_from_a_zip_under_a_wrapper_dir() {
        let sc = Scratch::new("impzip");
        let ws = sc.ws();
        let bytes = zip_with(&[
            (
                "toolkit-main/release/SKILL.md",
                "---\nname: release-notes\ndescription: turn git log into notes\n---\n\n# Steps\n",
            ),
            ("toolkit-main/release/extra.md", "# extra\n"),
            ("toolkit-main/README.md", "not a skill\n"),
        ]);
        let got = install_archive_bytes(&bytes, "user", &ws, "toolkit").unwrap();
        assert_eq!(got.len(), 1, "只有一个目录含 SKILL.md");
        assert_eq!(got[0].id, "release-notes");
        // 同目录的旁挂文件要跟着装（skill 常常依赖参考文档）
        let dir = user_dir().join("release-notes");
        assert!(dir.join("SKILL.md").exists());
        assert!(dir.join("extra.md").exists());
        // 装完能被正常列出
        let listing = list(&ws, Some("user"));
        assert!(listing.skills.iter().any(|s| s.id == "release-notes"));
    }

    #[test]
    fn imports_multiple_skills_and_synthesises_missing_front_matter() {
        let sc = Scratch::new("impmulti");
        let ws = sc.ws();
        let bytes = zip_with(&[
            (
                "repo-main/a/SKILL.md",
                "---\nname: alpha\ndescription: first\n---\nbody\n",
            ),
            (
                "repo-main/b/SKILL.md",
                "# Beta skill\n\nThis one has no front matter at all.\n",
            ),
        ]);
        let got = install_archive_bytes(&bytes, "user", &ws, "repo").unwrap();
        let ids: Vec<&str> = got.iter().map(|s| s.id.as_str()).collect();
        assert!(ids.contains(&"alpha"), "got {ids:?}");
        assert!(ids.contains(&"b"), "目录名兜底成 id，got {ids:?}");
        // 没有 front matter 的那个也必须补齐头部，否则下次 scan 会报 problem
        let listing = list(&ws, Some("user"));
        assert!(
            listing.problems.is_empty(),
            "imported skills must all parse: {:?}",
            listing.problems
        );
    }

    #[test]
    fn rejects_a_zip_without_any_skill() {
        let sc = Scratch::new("impnone");
        let ws = sc.ws();
        let bytes = zip_with(&[("x/README.md", "nothing here\n")]);
        let e = install_archive_bytes(&bytes, "user", &ws, "x").unwrap_err();
        assert!(e.to_string().contains("SKILL.md"), "got: {e}");
    }

    #[test]
    fn repo_url_maps_to_a_zipball() {
        assert_eq!(
            repo_zip_url("https://github.com/owner/repo").unwrap(),
            "https://api.github.com/repos/owner/repo/zipball"
        );
        assert_eq!(
            repo_zip_url("https://github.com/owner/repo.git").unwrap(),
            "https://api.github.com/repos/owner/repo/zipball"
        );
        assert_eq!(
            repo_zip_url("https://github.com/owner/repo/tree/dev/skills/x").unwrap(),
            "https://api.github.com/repos/owner/repo/zipball/dev"
        );
        // 直链原样透传
        let direct = "https://example.com/pkg.zip";
        assert_eq!(repo_zip_url(direct).unwrap(), direct);
        // owner/repo 简写
        assert_eq!(
            repo_zip_url("owner/repo").unwrap(),
            "https://api.github.com/repos/owner/repo/zipball"
        );
        // 不认识的站点要明确报错，而不是悄悄去下载别的东西
        assert!(repo_zip_url("https://gitee.com/owner/repo").is_err());
        assert!(repo_zip_url("").is_err());
    }

    #[test]
    fn zip_slip_entries_cannot_escape_the_skill_dir() {
        let sc = Scratch::new("zipslip");
        let ws = sc.ws();
        // enclosed_name 会把 `..` 条目挡在外面：文件被丢弃，剩下的 SKILL.md 正常导入
        let bytes = zip_with(&[
            (
                "s/SKILL.md",
                "---\nname: safe\ndescription: ok\n---\nbody\n",
            ),
            ("s/../../evil.txt", "pwned\n"),
        ]);
        let got = install_archive_bytes(&bytes, "user", &ws, "s").unwrap();
        assert_eq!(got.len(), 1);
        assert!(!ws.join("evil.txt").exists());
        assert!(!user_dir().join("evil.txt").exists());
    }

    #[test]
    fn builtin_pdf_skill_is_seeded_but_does_not_overwrite_user_edits() {
        let sc = Scratch::new("builtin-pdf");
        let ws = sc.ws();
        let dir = user_dir();
        ensure_builtin_skills_in(&dir).unwrap();

        let listing = list(&ws, Some("user"));
        let pdf = listing
            .skills
            .iter()
            .find(|s| s.id == "pdf")
            .expect("built-in pdf skill should be listed");
        assert!(pdf.enabled, "built-in pdf skill should be enabled by default");
        assert!(pdf.description.contains("HTML"), "description: {}", pdf.description);
        assert!(pdf.body.contains("--print-to-pdf"), "skill body should explain browser PDF export");
        assert!(pdf.body.contains("--screenshot"), "skill body should ask to render preview first");
        assert!(pdf.body.contains("doc_read"), "skill body should verify the exported PDF");

        // 用户改写后再次启动不能覆盖。
        let file = dir.join("pdf").join("SKILL.md");
        std::fs::write(&file, "---\nname: pdf\ndescription: custom\n---\n\ncustom body\n").unwrap();
        ensure_builtin_skills_in(&dir).unwrap();
        let edited = std::fs::read_to_string(&file).unwrap();
        assert!(edited.contains("custom body"), "user edits must survive seeding");
    }
}
