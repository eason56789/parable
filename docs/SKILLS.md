# 技能导入：压缩包 / 文件夹 / 仓库地址

设置 → 技能 → **导入技能…** 支持三种来源，落点都是 `~/.parable/skills/<id>/`
（或所选的「项目」作用域）。判定标准只有一条：**包里得有一个含 `SKILL.md`
的目录**——包本身可以有外层包装目录，也可以一次带多个技能。

## 三种来源

| 来源 | 你要给的 | 后端做什么 |
|---|---|---|
| 仓库地址 | `https://github.com/owner/repo`、`owner/repo`、带分支的 `…/tree/dev/skills/foo`、或直接的 `.zip` 链接 | 映射成 `api.github.com/repos/{o}/{r}/zipball[/branch]` 下载后按压缩包处理；gitee 等其它托管明确报错，不猜 |
| SKILL 压缩包 | 本机 `.zip` / `.skill` 文件（原生文件选择框，带类型过滤） | 解压 → 找所有 `SKILL.md` → 逐个落盘 |
| 技能文件夹 | 本机目录（复用工作区的文件夹选择框） | 该目录（或其一级子目录）里有 `SKILL.md` 即视为一个技能 |

## 上限与防护

- 单文件 ≤ 4 MB，整包 ≤ 32 MB，成员 ≤ 400 个，一次最多装 40 个技能。
- 解压用 `enclosed_name()` 逐条校验，`../`、绝对路径一律丢弃（zip-slip）。
- 写入前再确认目标路径仍在技能根目录下；`id` 走 slug 化，不接受 `..` 与分隔符。
- 缺 YAML front matter 时会用目录名 + 正文首段合成一个合法头，而不是让技能「装上但不显示」。
- 仓库下载 120 秒超时；404 / 403 给中文提示（私有库需要令牌，当前不支持）。

## 接口

```
POST /api/skills/import   { "source": "url" | "zip" | "dir", "value": "...", "scope": "user" | "project" }
POST /api/skills/pick-zip   → { "path": "C:\\...\\x.skill" }   # 原生选择框，前端拿到路径再走上面那个接口
```

返回 `{ ok, count, skills:[{ id, name, description, path, scope, enabled }] }`。

## 相关代码

- `crates/harness/src/skills.rs`：`read_zip` / `group_skills` / `ensure_front_matter` /
  `write_skill_dir` / `install_archive_bytes` / `install_from_repo` / `repo_zip_url`
- `crates/harness/src/pick_file.rs`：Windows 原生「选文件」对话框（`IFileOpenDialog`，不带 `FOS_PICKFOLDERS`）
- `web/index.html`：`skImport()` 弹窗与技能页的「导入技能…」入口
