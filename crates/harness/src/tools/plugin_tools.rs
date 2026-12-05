//! Declarative plugin management: list / create / edit / toggle / delete.

use super::*;

/// Agent-facing plugin management: list / create / edit / toggle / delete.
/// 插件是声明式的（参考 dsh 的 manifest 半）：slash 命令模板 + shell 工具 +
/// 系统提示词段；JS 代码半不执行。
pub async fn plugin_admin(
    name: &str,
    args: &Value,
    ctx: &ToolCtx,
) -> Result<ToolOutcome, HarnessError> {
    use crate::plugin::{PluginCommand, PluginManifest, PluginStore, PluginTool};
    let store = PluginStore::new();
    match name {
        "plugin_list" => {
            ctx.authorize(name, "list plugins", Risk::ReadOnly).await?;
            let list = store.scan();
            if list.is_empty() {
                return Ok(ToolOutcome::text(
                    true,
                    "No plugins",
                    "没有已安装的插件。用 plugin_create 创建一个（manifest 形态）。",
                ));
            }
            let mut out = String::from("已安装插件:\n");
            for p in &list {
                out.push_str(&format!(
                    "- {} (id: {}, 来源: {}, {})\n  命令: {} | 工具: {}{}\n",
                    p.name,
                    p.id,
                    p.source,
                    if p.enabled { "已启用" } else { "已禁用" },
                    p.commands
                        .iter()
                        .map(|c| format!("/{}", c.name))
                        .collect::<Vec<_>>()
                        .join(", "),
                    p.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>().join(", "),
                    if p.source == "dsh" && !p.extractable {
                        " | 注意: dsh 包的 JS 不执行，仅声明可见"
                    } else {
                        ""
                    },
                ));
            }
            Ok(ToolOutcome::text(true, format!("{} plugins", list.len()), out))
        }
        "plugin_create" | "plugin_edit" => {
            // 授权放在 manifest 组装完成之后:面板能展示完整 manifest JSON,
            // 用户看清要装/改的命令与 prompt 段再放行。参数非法时直接报错,不弹面板。
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required".into()));
            }
            if name == "plugin_edit" && !store.scan().iter().any(|p| p.id == id) {
                return Err(HarnessError::NotFound(format!(
                    "plugin {id} 不存在——用 plugin_create 创建"
                )));
            }
            let parse_arr = |key: &str| -> Vec<Value> {
                args.get(key)
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
            };
            let mut commands = Vec::new();
            for c in parse_arr("commands") {
                let cname = c
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let template = c
                    .get("template")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if cname.is_empty() || template.is_empty() {
                    return Err(HarnessError::Tool(format!(
                        "command `{cname}` 缺少 name 或 template"
                    )));
                }
                commands.push(PluginCommand {
                    name: cname,
                    description: c
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    template,
                });
            }
            let mut tools = Vec::new();
            for t in parse_arr("tools") {
                let tname = t
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let command = t
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let code = t
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let language = t
                    .get("language")
                    .and_then(|v| v.as_str())
                    .unwrap_or("python")
                    .trim()
                    .to_ascii_lowercase();
                if tname.is_empty() {
                    return Err(HarnessError::Tool("tool `name` 不能为空".into()));
                }
                if command.is_empty() && code.trim().is_empty() {
                    return Err(HarnessError::Tool(format!(
                        "tool `{tname}` 需要 `command` 或 `code` 之一"
                    )));
                }
                if !tname
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                {
                    return Err(HarnessError::Tool(format!(
                        "tool 名 `{tname}` 只能含小写字母、数字、下划线"
                    )));
                }
                tools.push(PluginTool {
                    name: tname,
                    description: t
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    parameters: t.get("parameters").cloned().unwrap_or(json!({})),
                    command,
                    code,
                    language,
                    script: String::new(),
                });
            }
            let prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if commands.is_empty() && tools.is_empty() && prompt.is_empty() {
                return Err(HarnessError::Tool(
                    "插件至少要有 commands、tools 或 prompt 之一".into(),
                ));
            }
            let mut m = PluginManifest {
                name: args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&id)
                    .to_string(),
                version: args
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("0.1.0")
                    .to_string(),
                description: args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                commands,
                tools: tools.clone(),
                prompt,
            };
            // 与内置工具重名会被内置遮蔽，提前告知
            let builtin: Vec<String> = Registry::new(std::path::PathBuf::from("."))
                .specs()
                .iter()
                .map(|t| t.name.clone())
                .collect();
            let shadowed: Vec<&str> = tools
                .iter()
                .filter(|t| builtin.iter().any(|b| *b == t.name))
                .map(|t| t.name.as_str())
                .collect();
            // 完整 manifest JSON 进权限面板(diffPreview/reason 双通道展示)
            let manifest_json = serde_json::to_string_pretty(&m)
                .unwrap_or_else(|_| "(manifest 序列化失败)".into());
            ctx.authorize_with_reason(
                name,
                &id,
                Risk::Write,
                &format!(
                    "{} plugin manifest `{id}` (commands: {}, tools: {})",
                    if name == "plugin_create" { "create" } else { "edit" },
                    m.commands.len(),
                    tools.len()
                ),
                Some(&manifest_json),
            )
            .await?;
            let mut scripted = 0usize;
            for t in &mut m.tools {
                if !t.code.trim().is_empty() {
                    let (cmd, script) =
                        store.write_script(&id, &t.name, &t.language, &t.code)?;
                    t.command = cmd;
                    t.script = script;
                    scripted += 1;
                }
            }
            store.save_manifest(&id, &m)?;
            let mut note = format!(
                "插件 `{}` ({} 个命令, {} 个工具{}) 已{}。工具表已重载，本 turn 下一步即可调用；新增命令与提示词段下一次 turn 生效。",
                id,
                m.commands.len(),
                m.tools.len(),
                if scripted > 0 {
                    format!("，其中 {scripted} 个由内联代码生成")
                } else {
                    String::new()
                },
                if name == "plugin_create" { "创建" } else { "更新" }
            );
            if !shadowed.is_empty() {
                note.push_str(&format!(
                    " 警告: 工具 {} 与内置工具重名，内置优先。",
                    shadowed.join(", ")
                ));
            }
            Ok(ToolOutcome::text(
                true,
                format!(
                    "{} {}",
                    if name == "plugin_create" { "Created" } else { "Updated" },
                    id
                ),
                note,
            ))
        }
        "plugin_toggle" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required".into()));
            }
            ctx.authorize(name, &id, Risk::Write).await?;
            if !store.scan().iter().any(|p| p.id == id) {
                return Err(HarnessError::NotFound(format!(
                    "plugin {id} 不存在——用 plugin_list 查看已装插件"
                )));
            }
            let enabled = store.toggle(&id)?;
            Ok(ToolOutcome::text(
                true,
                format!("{} {}", id, if enabled { "enabled" } else { "disabled" }),
                format!(
                    "插件 `{}` 已{}。工具表已重载，立即生效。",
                    id,
                    if enabled { "启用" } else { "禁用" }
                ),
            ))
        }
        "plugin_delete" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return Err(HarnessError::Tool("`id` is required".into()));
            }
            ctx.authorize(name, &id, Risk::Destructive).await?;
            store.delete(&id)?;
            Ok(ToolOutcome::text(
                true,
                format!("Deleted {}", id),
                format!("插件 `{}` 已删除（目录、脚本与启用标记一并移除）。工具表已重载。", id),
            ))
        }
        _ => Err(HarnessError::Tool(format!(
            "unknown plugin admin tool: {name}"
        ))),
    }
}
