# 文档编辑能力增强

## 目标

完善 Parable 的 `doc_read` / `doc_create` / `doc_edit` 文档工具，使 `.docx` / `.xlsx` / `.pptx` / `.pdf` 能完成常见的原地编辑，并保证失败不破坏原文件。

## 新增能力

### xlsx

- `set_cells` / `doc_create` 中字符串以 `=` 开头时写成真正的 Excel 公式（如 `"=SUM(B2:B3)"`）。
- `delete_sheet`（禁止删除最后一张表）
- `append_rows` / `insert_rows` / `delete_rows`（1 基行号，越界有明确报错）
- `merge_cells` / `unmerge_cells`
- `set_column_width` / `set_row_height`

### docx

- `insert_blocks`：支持 `at`（0 基正文块下标）/ `before` / `after` 定位，插入任意支持的块。
- `set_paragraph_text`：按 `match` 改段落文本，保留段落样式与首个文本 run 的格式；`exact` 精确匹配，`all` 批量；命中多个且未传 `all` 时拒绝并提示。
- `delete_paragraphs`：同样的匹配选择器。
- `set_table_cell` / `add_table_row`：表格单元格与表格行编辑（1 基 `table` / `row` / `col`）。
- 新块类型：`h4`、`numbered`（有序列表，numbering id 901）、`page_break`（分页符）；`bullet`（900）与 `numbered` 共用增量补编号定义逻辑，不覆盖源文档已有定义。
- 返回的 H4 样式定义同步写入 `styles.xml`。

### pptx

- `replace_text`：跨全部/指定幻灯片替换文本；支持跨 run 合并，保留段落级格式，内容做 XML 转义。
- `delete_slide`：同步清理 `presentation.xml`、`presentation.xml.rels`、`[Content_Types].xml` 与 slide rels（禁止删最后一页）。
- `move_slide`：调整 `p:sldIdLst` 页序。
- `doc_read` 读取 pptx 时按 `presentation.xml` 的页序输出（此前按 `slideN.xml` 文件名排序，移动幻灯片后读回顺序不一致）。

### pdf

- `delete_pages`（`pages` 或 `from`/`to`，禁止删全部页）
- `rotate_pages`（`degrees` 须为 90 整数倍，支持负数）
- `reorder_pages`（`order` 须为全部页码的排列）
- 多操作统一在内存中执行，全部成功后才原子落盘；任一 op 失败时主文件保持原样。

### 工具描述与文档

- 更新 `crates/harness/src/tools/mod.rs` 的 `doc_create` / `doc_edit` 描述。
- README 增加文档工具操作清单。

## 验证

| 检查 | 结果 |
|---|---|
| `cargo test -p harness docs::` | 26 passed / 0 failed |
| 新增测试 | xlsx 创建/编辑公式与扩展 ops、docx 扩展 ops、pptx 扩展 ops + 跨 run 替换、pdf 扩展 ops + 多 op 原子性、扩展 blocks 解析 |