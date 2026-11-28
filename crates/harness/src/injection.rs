//! 提示词注入：把用户配置的片段按位置塞进 system 字符串或消息列表。
//!
//! 规格对齐 RikkaHub 的 `PromptInjectionTransformer`：
//!
//!  - **两种落点**：`before_system` / `after_system` 拼进 system 文本；
//!    `top_of_chat` / `bottom_of_chat` / `at_depth` 往消息列表里插合成消息。
//!  - **优先级降序**：同一位置内 `priority` 大的排在前面（离「主提示词」更近）。
//!  - **同 role 合并**：同一位置的多条同 role 片段合成一条消息，而不是各发一条
//!    —— 多打几条 user 消息会让模型以为是用户在连珠炮追问。
//!  - **安全插入**：绝不插在「USER → ASSISTANT(带工具调用)」之间。某些上游
//!    （DeepSeek 尤其）要求 tool_call 的 ASSISTANT 必须紧跟在发起它的 USER 后面，
//!    中间插一条 message 会直接 400 或打断推理。
//!
//! 全部是纯函数：入参是切片和消息向量，没有 IO，便于单测。

use crate::config::{
    InjectionConfig, INJ_AFTER_SYSTEM, INJ_AT_DEPTH, INJ_BEFORE_SYSTEM, INJ_BOTTOM_OF_CHAT,
    INJ_TOP_OF_CHAT,
};
use crate::provider::{AsstPart, Msg, UserPart};

/// 启用且内容非空的片段，按优先级降序。
///
/// 顺序在这里定一次：后面所有位置都复用这个序列，避免每个位置各排一遍
/// （排法不一致的话，同一组片段在不同位置的表现会莫名其妙地不同）。
fn active_sorted(items: &[InjectionConfig]) -> Vec<&InjectionConfig> {
    let mut v: Vec<&InjectionConfig> = items
        .iter()
        .filter(|x| x.enabled && !x.content.trim().is_empty())
        .collect();
    // 稳定排序：优先级相同时保持用户在界面里的原有顺序。
    v.sort_by(|a, b| b.priority.cmp(&a.priority));
    v
}

/// 把 `before_system` / `after_system` 两类片段拼到 system 文本两端。
///
/// 用空行分隔而不是单换行：注入内容常是多段带小标题的文本，单换行会让它和
/// 主提示词的最后一个列表项粘在一起。
pub fn apply_to_system(system: String, items: &[InjectionConfig]) -> String {
    let all = active_sorted(items);
    let before: Vec<&str> = all
        .iter()
        .filter(|x| x.position == INJ_BEFORE_SYSTEM)
        .map(|x| x.content.as_str())
        .collect();
    let after: Vec<&str> = all
        .iter()
        .filter(|x| x.position == INJ_AFTER_SYSTEM)
        .map(|x| x.content.as_str())
        .collect();
    if before.is_empty() && after.is_empty() {
        return system;
    }
    let mut out = String::new();
    if !before.is_empty() {
        out.push_str(&before.join("\n\n"));
        out.push_str("\n\n");
    }
    out.push_str(&system);
    if !after.is_empty() {
        out.push_str("\n\n");
        out.push_str(&after.join("\n\n"));
    }
    out
}

/// 一条待插入的合成消息。
#[derive(Debug, Clone, PartialEq)]
pub struct Synthetic {
    pub role: String,
    pub content: String,
}

/// 把同一位置的片段按 role 合并（保持优先级降序，组内按出现顺序拼接）。
pub fn merge_by_role(items: &[&InjectionConfig]) -> Vec<Synthetic> {
    // 用 Vec 而不是 HashMap：role 只有两种，且必须保持确定性顺序
    // （user 组和 assistant 组谁先出现取决于优先级，不能被打乱）。
    let mut order: Vec<String> = Vec::new();
    let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
    for it in items {
        let role = if it.role.eq_ignore_ascii_case("assistant") {
            "assistant".to_string()
        } else {
            "user".to_string()
        };
        match groups.iter_mut().find(|(r, _)| *r == role) {
            Some((_, list)) => list.push(it.content.as_str()),
            None => {
                order.push(role.clone());
                groups.push((role, vec![it.content.as_str()]));
            }
        }
    }
    groups
        .into_iter()
        .map(|(role, list)| Synthetic {
            role,
            content: list.join("\n"),
        })
        .collect()
}

fn synthetic_to_msg(s: &Synthetic) -> Msg {
    if s.role == "assistant" {
        Msg::Assistant(vec![AsstPart::Text(s.content.clone())])
    } else {
        Msg::User(vec![UserPart::Text(s.content.clone())])
    }
}

/// 这条 Assistant 消息是否携带工具调用。
///
/// 判断依据是 `ToolUse` 部件，而不是「有没有工具结果」—— 结果在下一条
/// user 消息里，属于另一个方向。
fn has_tool_use(msg: &Msg) -> bool {
    matches!(msg, Msg::Assistant(parts)
        if parts.iter().any(|p| matches!(p, AsstPart::ToolUse { .. })))
}

fn is_user(msg: &Msg) -> bool {
    matches!(msg, Msg::User(_))
}

/// 把 `target` 往回挪，直到它不再落在「USER → ASSISTANT(带工具调用)」之间。
///
/// 只往前挪不往后挪：往后挪会越过 assistant 消息，等于把注入塞到模型回复
/// 之后，语义完全变了。
pub fn safe_insert_index(messages: &[Msg], target: usize) -> usize {
    let mut idx = target.min(messages.len());
    while idx > 0 {
        let prev = messages.get(idx - 1);
        let cur = messages.get(idx);
        let sandwiched = matches!(prev, Some(p) if is_user(p))
            && matches!(cur, Some(c) if has_tool_use(c));
        if sandwiched {
            idx -= 1;
        } else {
            break;
        }
    }
    idx
}

/// 往消息列表里插入三种「消息位置」的注入。
///
/// 处理顺序：先 top、再 bottom、最后 at_depth，且 at_depth 内部按 depth
/// 降序 —— 每次插入都会让后续下标漂移，从「离末尾最远」的开始插，后面的
/// 目标位置仍然有效。
pub fn apply_to_messages(history: &mut Vec<Msg>, items: &[InjectionConfig]) {
    let all = active_sorted(items);

    let top: Vec<&InjectionConfig> = all
        .iter()
        .copied()
        .filter(|x| x.position == INJ_TOP_OF_CHAT)
        .collect();
    if !top.is_empty() {
        let mut at = history
            .iter()
            .position(is_user)
            .unwrap_or(history.len());
        at = safe_insert_index(history, at);
        for s in merge_by_role(&top) {
            history.insert(at, synthetic_to_msg(&s));
            at += 1;
        }
    }

    let bottom: Vec<&InjectionConfig> = all
        .iter()
        .copied()
        .filter(|x| x.position == INJ_BOTTOM_OF_CHAT)
        .collect();
    if !bottom.is_empty() {
        let mut at = history.len().saturating_sub(1);
        at = safe_insert_index(history, at);
        for s in merge_by_role(&bottom) {
            history.insert(at, synthetic_to_msg(&s));
            at += 1;
        }
    }

    // at_depth：depth=1 表示「最后一条之前」，depth=2 表示「倒数第二条之前」。
    let mut depth_groups: Vec<(i32, Vec<&InjectionConfig>)> = Vec::new();
    for it in all.iter().copied().filter(|x| x.position == INJ_AT_DEPTH) {
        let d = it.inject_depth.max(1);
        match depth_groups.iter_mut().find(|(k, _)| *k == d) {
            Some((_, list)) => list.push(it),
            None => depth_groups.push((d, vec![it])),
        }
    }
    // 深的先插：插入点靠前的先落地，浅的插入点不会因此偏移。
    depth_groups.sort_by(|a, b| b.0.cmp(&a.0));
    for (depth, group) in depth_groups {
        let at = history.len().saturating_sub(depth as usize);
        let at = safe_insert_index(history, at);
        for s in merge_by_role(&group) {
            history.insert(at, synthetic_to_msg(&s));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inj(pos: &str, content: &str, prio: i32) -> InjectionConfig {
        InjectionConfig {
            id: format!("i-{content}"),
            name: content.to_string(),
            enabled: true,
            priority: prio,
            position: pos.to_string(),
            content: content.to_string(),
            inject_depth: 1,
            role: "user".to_string(),
        }
    }

    #[test]
    fn system_injections_wrap_the_prompt() {
        let items = vec![
            inj(INJ_BEFORE_SYSTEM, "PRE", 0),
            inj(INJ_AFTER_SYSTEM, "POST", 0),
        ];
        let out = apply_to_system("MAIN".into(), &items);
        assert!(out.starts_with("PRE\n\nMAIN"), "got {out:?}");
        assert!(out.ends_with("MAIN\n\nPOST"), "got {out:?}");
    }

    #[test]
    fn system_injections_sort_by_priority_desc() {
        let items = vec![
            inj(INJ_AFTER_SYSTEM, "low", 1),
            inj(INJ_AFTER_SYSTEM, "high", 9),
        ];
        let out = apply_to_system("MAIN".into(), &items);
        let hi = out.find("high").unwrap();
        let lo = out.find("low").unwrap();
        assert!(hi < lo, "higher priority must come first: {out:?}");
    }

    #[test]
    fn disabled_and_blank_injections_are_skipped() {
        let mut off = inj(INJ_AFTER_SYSTEM, "OFF", 0);
        off.enabled = false;
        let items = vec![off, inj(INJ_AFTER_SYSTEM, "   ", 0)];
        assert_eq!(apply_to_system("MAIN".into(), &items), "MAIN");
    }

    #[test]
    fn messages_merge_same_role_per_position() {
        let items = vec![
            inj(INJ_TOP_OF_CHAT, "scene A", 5),
            inj(INJ_TOP_OF_CHAT, "scene B", 3),
        ];
        let mut h = vec![Msg::user("hello"), Msg::assistant("hi")];
        apply_to_messages(&mut h, &items);
        // 一条合并消息，插在第一条 user 之前
        assert_eq!(h.len(), 3);
        match &h[0] {
            Msg::User(parts) => match &parts[0] {
                UserPart::Text(t) => assert_eq!(t, "scene A\nscene B"),
                _ => panic!("expected text"),
            },
            _ => panic!("expected user message"),
        }
    }

    #[test]
    fn distinct_roles_produce_distinct_messages() {
        let mut a = inj(INJ_TOP_OF_CHAT, "as user", 2);
        let mut b = inj(INJ_TOP_OF_CHAT, "as model", 1);
        b.role = "assistant".to_string();
        a.role = "user".to_string();
        let mut h = vec![Msg::user("hello")];
        apply_to_messages(&mut h, &[a, b]);
        assert_eq!(h.len(), 3);
        assert!(matches!(h[0], Msg::User(_)));
        assert!(matches!(h[1], Msg::Assistant(_)));
    }

    #[test]
    fn never_inserts_between_user_and_tool_call() {
        // USER → ASSISTANT(tool_use) 之间不允许插入
        let mut h = vec![
            Msg::user("please read the file"),
            Msg::Assistant(vec![
                AsstPart::ToolUse {
                    id: "c1".into(),
                    name: "read_file".into(),
                    args: serde_json::json!({}),
                },
            ]),
            Msg::user("thanks"),
        ];
        // depth=2 想插在索引 1 处（正好夹在中间）
        let mut it = inj(INJ_AT_DEPTH, "SHOULD MOVE UP", 0);
        it.inject_depth = 2;
        apply_to_messages(&mut h, &[it]);
        // 被挪到索引 0，仍在 USER 之前
        assert!(matches!(&h[0], Msg::User(p) if matches!(&p[0], UserPart::Text(t) if t.contains("SHOULD MOVE UP"))),
            "injection should land before the user message, got {h:?}");
        assert_eq!(safe_insert_index(&[Msg::user("a"), Msg::assistant("b")], 1), 1);
    }

    #[test]
    fn at_depth_counts_backwards_from_the_end() {
        let mut h = vec![
            Msg::user("m1"),
            Msg::assistant("m2"),
            Msg::user("m3"),
            Msg::assistant("m4"),
        ];
        let mut it = inj(INJ_AT_DEPTH, "DEPTH1", 0);
        it.inject_depth = 1;
        apply_to_messages(&mut h, &[it]);
        // depth=1 → 插在最后一条之前（索引 3）
        assert!(matches!(&h[3], Msg::User(p) if matches!(&p[0], UserPart::Text(t) if t == "DEPTH1")),
            "got {h:?}");
    }

    #[test]
    fn bottom_injection_lands_before_last_message() {
        let mut h = vec![Msg::user("q"), Msg::assistant("a")];
        apply_to_messages(&mut h, &[inj(INJ_BOTTOM_OF_CHAT, "NOTE", 0)]);
        assert_eq!(h.len(), 3);
        assert!(matches!(&h[1], Msg::User(p) if matches!(&p[0], UserPart::Text(t) if t == "NOTE")));
    }
}
