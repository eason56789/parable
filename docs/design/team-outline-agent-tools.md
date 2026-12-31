# 智能体团队结构 Agent 工具

让 Agent 可以查看与管理团队页「团队大纲」（全局多级队伍树 + 引用智能体库的成员节点）。

## 数据与并发

- 数据文件：`<home>/team-outline.json`（`team_outline.rs`），格式沿用 `GET/PUT /api/team-outline`。
- 进程级共享写锁：`team_outline::write_lock()`，HTTP `GET/PUT` 与 Agent 工具共用；工具在锁内读-改-写并原子落盘。
- `expected_revision` 为可选 CAS：与当前版本不一致返回 `stale revision`（与 UI 保存冲突处理一致）；省略时基于锁内最新版本应用。
- 每次成功 `team_outline_apply` 使 `revision + 1` 并更新 `updatedAt`。

## 工具

### `team_outline_get`（只读，走 gate_info）

返回 JSON：

```json
{
  "ok": true,
  "revision": 3,
  "updatedAt": 0,
  "stats": {"teams": 1, "agentNodes": 0},
  "teams": [
    {
      "id": "team-...", "name": "新队伍", "note": "", "collapsed": false,
      "teams": [],
      "agents": [
        {"id": "node-...", "agentId": "文档整理师", "scope": "user",
         "name": "文档整理师", "description": "...", "model": "", "enabled": true, "inLibrary": true}
      ]
    }
  ],
  "agentLibrary": [
    {"id": "文档整理师", "name": "文档整理师", "scope": "user", "description": "...", "enabled": true, "color": "blue", "model": ""}
  ],
  "agentLibraryProblems": 0
}
```

### `team_outline_apply`（写，`authorize(Risk::Write)`）

参数：`ops`（必填，1..200 条）、`expected_revision`（可选）、`label`（可选）。

| op | 字段 | 说明 |
|---|---|---|
| `create_team` | `name` 必填；`parent_id?`、`note?`、`collapsed?`、`index?`、`id?` | 不传 `parent_id` 建为顶层队伍；父队伍自动展开 |
| `update_team` | `team_id` 必填；`name?`、`note?`、`collapsed?` | 只更新出现的字段 |
| `delete_team` | `team_id` 必填 | 级联删除子队伍与成员节点，不影响智能体库；结果带 `removedTeams`/`removedAgents` |
| `move_team` | `team_id` 必填；`parent_id?`、`index?` | 省略/空 `parent_id` 移到顶层；禁止移入自身或后代 |
| `duplicate_team` | `team_id` 必填；`parent_id?`、`name?`、`index?` | 深拷贝整棵子树并为所有队伍/成员节点生成新 id；默认插在原队伍后成为同级兄弟 |
| `add_agent` | `team_id`、`agent`（名称或 id）或 `agent_id + scope?`；`index?`、`id?` | 必须引用智能体库中已有的 profile；同一 profile 可重复引用（节点 id 不同） |
| `remove_agent` | `node_id` 必填；`team_id?`（校验归属） | 只移除成员节点，智能体库保留 |
| `update_agent_node` | `node_id` 必填；`agent/agent_id/scope?`、`team_id?`、`index?` | 改引用、移动到其他队伍或重排 |

约定：

- `team_id` 也可传**唯一**的队伍名（同名多支时报错并给出 id 列表）；推荐显式 id。
- 单批次在副本上操作，所有 op 成功后统一 `validate_teams`（限制数量/深度/文本长度/全局 id 唯一）并写回；任意一条失败则整批不生效。
- 结果 `results[i]` 含 `op`、`index`，创建类 op 返回新 `id`/`nodeId`，`add_agent` 返回解析后的 `agentId`、`agentName`、`scope`。

## 系统提示词

`agent.rs` 的 `team_outline_policy()` 始终注入：告知模型团队大纲与运行期成员名单（`list_agents`/`spawn_agent`）是两套数据；用户要求查看/调整团队结构时先 `team_outline_get`，再用 `team_outline_apply` 直接修改，不删除用户未要求删除的内容。

## 测试

- `team_outline::tests::apply_ops_*`：创建/嵌套/引用智能体/重复引用、更新/移动/深拷贝/移出/删除统计、原子回滚与错误输入。
- `tools::tests::team_outline_tools_*`：工具声明与 schema、端到端走 `Registry::execute` 读写 `PARABLE_HOME/team-outline.json`、CAS 冲突与 revision 递增。
- `cargo test -p harness --lib team_outline`（9 passed）。