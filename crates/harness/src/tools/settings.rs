//! Live settings the model may read and change (`settings_get` / `settings_set`).
//!
//! The advertised key list, the reader and the validating writer live together
//! so adding a setting cannot leave one of the three behind.

use super::*;

// ---------------------------------------------------------------- live settings

/// 模型可以读写的设置键：(键, 当前值, 说明)。
///
/// 刻意不含 providers / model / key / proxy / mcp_servers / hooks：这些改错
/// 一次就能让应用不可用，只能由用户自己在设置里动。
fn settings_snapshot(cfg: &crate::config::Config) -> Vec<(String, String, String)> {
    let b = |x: bool| if x { "true" } else { "false" }.to_string();
    vec![
        ("theme".into(), cfg.theme.clone(), "light | dark | auto".into()),
        ("font".into(), cfg.font.clone(), "serif | sans | mono".into()),
        ("size".into(), cfg.size.to_string(), "chat font size 14-20".into()),
        ("ui_size".into(), cfg.ui_size.to_string(), "interface font size 11-18".into()),
        ("line_height".into(), format!("{}", cfg.line_height), "line height 1.2-2.4".into()),
        ("density".into(), cfg.density.clone(), "airy | cozy | compact".into()),
        ("width".into(), cfg.width.to_string(), "content width 600-960".into()),
        ("accent".into(), cfg.accent.clone(), "accent color, hex".into()),
        ("lang".into(), cfg.lang.clone(), "zh | en".into()),
        ("name".into(), cfg.name.clone(), "how the assistant addresses the user".into()),
        ("think".into(), b(cfg.think), "show reasoning blocks".into()),
        ("stream".into(), b(cfg.stream), "stream the answer as it is generated".into()),
        ("side".into(), b(cfg.side), "show the session sidebar".into()),
        ("thinking_level".into(), cfg.thinking_level.to_string(), "0-3, 0 = thinking off".into()),
        ("permission_mode".into(), cfg.permission_mode.clone(), "ask | ws | full".into()),
        ("followup_mode".into(), cfg.followup_mode.clone(), "queue | steer".into()),
        ("compaction_enabled".into(), b(cfg.compaction_enabled), "auto-compact long contexts".into()),
        ("compaction_pct".into(), cfg.compaction_pct.to_string(), "compact at this % of context (50-95)".into()),
        ("max_steps".into(), cfg.max_steps.to_string(), "tool steps per turn (20-500)".into()),
        ("ctx_warn_pct".into(), cfg.ctx_warn_pct.to_string(), "context warning threshold (50-95)".into()),
        ("notify".into(), b(cfg.notify), "system notification when a turn ends".into()),
        ("notify_sound".into(), b(cfg.notify_sound), "play a sound with the notification".into()),
        ("ask_auto_resolve".into(), b(cfg.ask_auto_resolve), "auto-pick the first answer after 120s".into()),
        ("keep_awake".into(), b(cfg.keep_awake), "keep the machine awake during a turn".into()),
        ("auto_archive_days".into(), cfg.auto_archive_days.to_string(), "archive idle sessions after N days (0=off)".into()),
        ("code_line_numbers".into(), b(cfg.code_line_numbers), "line numbers in code blocks".into()),
        ("code_wrap".into(), b(cfg.code_wrap), "wrap long code lines".into()),
        ("link_target".into(), cfg.link_target.clone(), "where clicked links open: side | window | system".into()),
        ("prefs".into(), cfg.prefs.clone(), "free-form user preferences, injected into the prompt".into()),
    ]
}

fn settings_value(cfg: &crate::config::Config, key: &str) -> String {
    settings_snapshot(cfg)
        .into_iter()
        .find(|(k, _, _)| k == key)
        .map(|(_, v, _)| v)
        .unwrap_or_default()
}

/// 把一个外部值写进配置，校验规则与设置面板一致：越界即拒绝，不做静默截断。
fn apply_setting(
    cfg: &mut crate::config::Config,
    key: &str,
    v: &serde_json::Value,
) -> Result<(), String> {
    let as_str = || {
        v.as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| "expected a string".to_string())
    };
    // 模型读到的当前值是字符串（settings_get 的文本形式），照着改回来时
    // 也常给字符串。数字/布尔键同时接受原生类型与字符串形式，省掉
    // 「类型不对」这种对模型毫无意义的报错。
    let as_bool = || match v {
        serde_json::Value::Bool(b) => Ok(*b),
        serde_json::Value::String(s) => match s.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(format!("expected true/false, got `{other}`")),
        },
        _ => Err("expected true/false".to_string()),
    };
    let as_u32 = |lo: u32, hi: u32| -> Result<u32, String> {
        let n = match v {
            serde_json::Value::Number(n) => n
                .as_u64()
                .ok_or_else(|| "expected a whole number".to_string())? as u32,
            serde_json::Value::String(s) => s
                .trim()
                .parse::<u32>()
                .map_err(|_| format!("expected a whole number, got `{s}`"))?,
            _ => return Err("expected a number".to_string()),
        };
        if n < lo || n > hi {
            return Err(format!("must be between {lo} and {hi}"));
        }
        Ok(n)
    };
    let one_of = |opts: &[&str]| -> Result<String, String> {
        let s = as_str()?;
        if opts.contains(&s.as_str()) {
            Ok(s)
        } else {
            Err(format!("must be one of {}", opts.join(" | ")))
        }
    };
    match key {
        "theme" => cfg.theme = one_of(&["light", "dark", "auto"])?,
        "font" => cfg.font = one_of(&["serif", "sans", "mono"])?,
        "size" => cfg.size = as_u32(10, 32)?,
        "ui_size" => cfg.ui_size = as_u32(11, 18)?,
        "line_height" => {
            let n = match v {
                serde_json::Value::Number(n) => n.as_f64(),
                serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }
            .ok_or_else(|| "expected a number".to_string())?;
            if !(1.2..=2.4).contains(&n) {
                return Err("must be between 1.2 and 2.4".into());
            }
            cfg.line_height = n as f32;
        }
        "density" => cfg.density = one_of(&["airy", "cozy", "compact"])?,
        "width" => cfg.width = as_u32(600, 960)?,
        "accent" => {
            let s = as_str()?;
            if !s.starts_with('#') || s.len() != 7 {
                return Err("must be a hex color like #d97757".into());
            }
            cfg.accent = s;
        }
        "lang" => cfg.lang = one_of(&["zh", "en"])?,
        "name" => cfg.name = as_str()?,
        "think" => cfg.think = as_bool()?,
        "stream" => cfg.stream = as_bool()?,
        "side" => cfg.side = as_bool()?,
        "thinking_level" => cfg.thinking_level = as_u32(0, 3)?,
        "permission_mode" => cfg.permission_mode = one_of(&["ask", "ws", "full"])?,
        "followup_mode" => cfg.followup_mode = one_of(&["queue", "steer"])?,
        "compaction_enabled" => cfg.compaction_enabled = as_bool()?,
        "compaction_pct" => cfg.compaction_pct = as_u32(50, 95)?,
        "max_steps" => cfg.max_steps = as_u32(20, 500)?,
        "ctx_warn_pct" => cfg.ctx_warn_pct = as_u32(50, 95)?,
        "notify" => cfg.notify = as_bool()?,
        "notify_sound" => cfg.notify_sound = as_bool()?,
        "ask_auto_resolve" => cfg.ask_auto_resolve = as_bool()?,
        "keep_awake" => cfg.keep_awake = as_bool()?,
        "auto_archive_days" => {
            let n = match v {
                serde_json::Value::Number(n) => n.as_u64(),
                serde_json::Value::String(s) => s.trim().parse::<u64>().ok(),
                _ => None,
            }
            .ok_or_else(|| "expected a number".to_string())? as u32;
            if n != 0 && !(1..=365).contains(&n) {
                return Err("must be 0 (off) or 1-365 days".into());
            }
            cfg.auto_archive_days = n;
        }
        "code_line_numbers" => cfg.code_line_numbers = as_bool()?,
        "code_wrap" => cfg.code_wrap = as_bool()?,
        "link_target" => cfg.link_target = one_of(&["side", "window", "system"])?,
        "prefs" => cfg.prefs = as_str()?,
        other => return Err(format!("unknown setting key `{other}`")),
    }
    Ok(())
}

impl Registry {
    pub(super) async fn settings_get(
        &self,
        a: &Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let cfg = crate::config::Config::load();
        let want: Vec<String> = a["keys"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let all = settings_snapshot(&cfg);
        let picked: Vec<(String, String, String)> = if want.is_empty() {
            all
        } else {
            let missing: Vec<String> = want
                .iter()
                .filter(|k| !all.iter().any(|(n, _, _)| n == *k))
                .cloned()
                .collect();
            if !missing.is_empty() {
                return Err(HarnessError::Tool(format!(
                    "unknown setting key(s): {}. Call settings_get with no arguments to list them.",
                    missing.join(", ")
                )));
            }
            all.into_iter().filter(|(n, _, _)| want.contains(n)).collect()
        };
        let mut body = String::from("Current settings (key = value — description):\n");
        for (k, v, d) in &picked {
            body.push_str(&format!("  {k} = {v}   ({d})\n"));
        }
        body.push_str("\nChange them with settings_set; changes apply to the next turn immediately.");
        Ok(ToolOutcome {
            ok: true,
            title: format!("Read {} setting(s)", picked.len()),
            display: DisplayKind::Plain(body.clone()),
            for_model: body,
        })
    }
    /// `settings_set` —— 改设置并立即生效。
    ///
    /// 直接改共享的 `Arc<RwLock<Config>>`，再落盘：agent 与 server 读的是
    /// 同一份内存，所以下一轮模型调用、下一次 UI 读取都会看到新值，不需要
    /// 重启，也不需要用户再点一次保存。
    pub(super) async fn settings_set(
        &self,
        a: &Value,
        ctx: &ToolCtx,
    ) -> Result<ToolOutcome, HarnessError> {
        let Some(config) = ctx.config.as_ref() else {
            return Err(HarnessError::Tool("settings are not mounted in this context".into()));
        };
        let Some(vals) = a["values"].as_object() else {
            return Err(HarnessError::Tool("`values` must be an object of key → value".into()));
        };
        if vals.is_empty() {
            return Err(HarnessError::Tool("`values` is empty — nothing to change".into()));
        }
        // C-02：`permission_mode` 是提权键——一次弱审批即可自提权到 full 并落盘。
        // 升级为 Destructive 风险，审批理由列出键名与旧→新值；其余键维持 Write。
        let escalated = vals.contains_key("permission_mode");
        let before_snap = settings_snapshot(&crate::config::Config::load());
        let detail: Vec<String> = vals
            .iter()
            .map(|(k, v)| {
                let old = before_snap
                    .iter()
                    .find(|(n, _, _)| n == k)
                    .map(|(_, x, _)| x.clone())
                    .unwrap_or_default();
                format!("{k}: {old} → {v}")
            })
            .collect();
        let risk = if escalated { Risk::Destructive } else { Risk::Write };
        ctx.authorize_with_reason(
            "settings_set",
            &detail.join("; "),
            risk,
            &detail.join("\n"),
            None,
        )
        .await?;
        let known = settings_snapshot(&crate::config::Config::load());
        // 未知键直接拒绝：默默忽略会让模型以为改成功了。
        let unknown: Vec<&String> = vals
            .keys()
            .filter(|k| !known.iter().any(|(n, _, _)| n == *k))
            .collect();
        if !unknown.is_empty() {
            return Err(HarnessError::Tool(format!(
                "unknown setting key(s): {}",
                unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            )));
        }
        let mut applied: Vec<String> = Vec::new();
        {
            let mut cfg = config.write().await;
            // 别的进程（开发网关 / CLI）可能刚改过配置：先取盘上最新，别把
            // 用户的供应商用旧快照盖掉（与 PATCH /config 同一条规则）。
            cfg.refresh_from_disk();
            for (k, v) in vals {
                let before = settings_value(&cfg, k);
                if let Err(e) = apply_setting(&mut cfg, k, v) {
                    return Err(HarnessError::Tool(format!("`{k}`: {e}")));
                }
                let after = settings_value(&cfg, k);
                if before != after {
                    applied.push(format!("{k}: {before} → {after}"));
                }
            }
            // 归一 + 落盘；代理这类运行时全局项立刻推下去。
            cfg.normalize();
            crate::config::set_proxy(cfg.http_proxy.clone(), cfg.http_no_proxy.clone());
            if let Err(e) = cfg.save() {
                return Err(HarnessError::Tool(format!("saving settings failed: {e}")));
            }
        }
        let body = if applied.is_empty() {
            "No values changed (they already had these values).".to_string()
        } else {
            format!(
                "Applied {} change(s), effective from the next model call:\n  {}\n\n\
The settings panel picks these up on its next read; no restart needed.",
                applied.len(),
                applied.join("\n  ")
            )
        };
        Ok(ToolOutcome {
            ok: true,
            title: format!("Changed {} setting(s)", applied.len()),
            display: DisplayKind::Plain(body.clone()),
            for_model: body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 模型可读写的设置键必须真实存在于 `apply_setting`：列表里多一个键
    /// 就会让 `settings_set` 报 unknown，少一个则模型永远改不到。
    #[test]
    fn every_advertised_setting_key_is_writable() {
        let cfg = crate::config::Config::default();
        let allowed = [
            "theme", "font", "size", "ui_size", "line_height", "density", "width", "accent",
            "lang", "name", "think", "stream", "side", "thinking_level", "permission_mode",
            "followup_mode", "compaction_enabled", "compaction_pct", "max_steps", "ctx_warn_pct",
            "notify", "notify_sound", "ask_auto_resolve", "keep_awake", "auto_archive_days",
            "code_line_numbers", "code_wrap", "link_target", "prefs",
        ];
        for (k, v, _) in settings_snapshot(&cfg) {
            assert!(allowed.contains(&k.as_str()), "snapshot advertises `{k}`");
            // 值原样回写必须被接受：settings_get 给模型看的当前值是字符串，
            // 模型照着写回来时也常是字符串，两种形式都得认。
            let probe = serde_json::json!(v);
            let mut c = crate::config::Config::default();
            assert!(
                apply_setting(&mut c, &k, &probe).is_ok(),
                "`{k}` must accept its own current value (probe {probe})"
            );
        }
    }

    /// 危险键永远不进可写列表：模型不该能改供应商、模型选择与网络代理。
    #[test]
    fn settings_tools_never_expose_dangerous_keys() {
        let cfg = crate::config::Config::default();
        let keys: Vec<String> = settings_snapshot(&cfg).into_iter().map(|(k, _, _)| k).collect();
        for banned in ["providers", "model", "key", "http_proxy", "search_key", "hooks"] {
            assert!(!keys.iter().any(|k| k == banned), "`{banned}` must stay user-only");
        }
        // 反过来：apply_setting 对未知键必须拒绝，而不是静默忽略。
        let mut c = crate::config::Config::default();
        assert!(apply_setting(&mut c, "model", &serde_json::json!("x/y")).is_err());
    }

    #[test]
    fn settings_values_are_validated_not_clamped() {
        let mut c = crate::config::Config::default();
        // 越界直接拒绝；静默 clamp 会让模型以为它设成了想要的值。
        assert!(apply_setting(&mut c, "ui_size", &serde_json::json!(99)).is_err());
        assert!(apply_setting(&mut c, "theme", &serde_json::json!("neon")).is_err());
        assert!(apply_setting(&mut c, "accent", &serde_json::json!("red")).is_err());
        assert!(apply_setting(&mut c, "thinking_level", &serde_json::json!(7)).is_err());
        assert!(apply_setting(&mut c, "notify", &serde_json::json!("yes")).is_err());
        // 合法值正常写入
        assert!(apply_setting(&mut c, "ui_size", &serde_json::json!(14)).is_ok());
        assert_eq!(c.ui_size, 14);
        assert!(apply_setting(&mut c, "theme", &serde_json::json!("light")).is_ok());
        assert_eq!(c.theme, "light");
    }
}
