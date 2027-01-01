# Parable 模型选择器移植 MeowCode（Codex 风格）— 2027-01-01

## 1. 用户反馈与根因

用户截图反馈模型弹层「浮空了」，并要求「那个模型选择直接搬 meowcode 的吧，那个是模仿的 codex 的」。

旧实现（`settings_core.rs::place_mm`）的问题：以模型胶囊外层 `.box` 的 `top0` 为基准，减去 `gap=6` 和 `h.max(320)` 硬编码最小高度定位；`.box` 矩形与 `#mb` 胶囊实际位置不一致时，弹层被顶到输入框上方很远处，形成「浮空」。旧 UI 还是 480px 双栏 ZCode 风格（左供应商、右模型清单、底部独立思考强度卡）。

## 2. 移植的 MeowCode ModelPopover 实现

先读取了 `MuLiuSaMa/MeowCode` 的 `desktop/src/components/ModelPopover.tsx`、`ModelPopover.css`、`Composer.tsx`，按源码移植：

- **定位**：portal 到 `body`，`position:fixed`；读取 `#mb` 的 `getBoundingClientRect()`，水平以按钮中心居中并夹在视口 8px 内，垂直使用 `bottom = innerHeight - rect.top + 10`，不写 `top`。视图切换只改高度，弹层自然向上伸展，始终紧贴按钮上方 10px。
- **默认视图**：思考强度滑杆。三列头部中央为可点击标题（档位 + 模型名 + 右箭头）；滑杆 30px 轨道、24px 填充、白色 30px 拇指、20 颗种子粒子（满档飞星）、原生透明 `input[type=range]` 驱动（支持拖动/点击/方向键）。
- **列表视图**：点击标题进入，按供应商分组（图标色块 + 组名），模型项带选中对勾，底部「管理模型」打开设置→模型设置页；选中模型后弹层保持打开并切回滑杆视图。
- **清理旧代码**：删除旧 `.pk*` CSS 与新旧 `pksl_*` 逻辑，`body.noanim` 同步改为禁用新粒子动画；新增请求防重入标记，避免无供应商/模型时反复拉取接口。

改动文件：

| 文件 | 改动 |
| --- | --- |
| `crates/ui/src/settings_core.rs` | 删除旧 `pk_groups/pk_html/pksl_*`，新增 `pk_list_view/pk_loading`、`pk_list_html/pk_slider_html/mcp_paint/pk_wire_slider/ensure_pk_data`；`pk_render_into` 改事件委托（滑杆列表切换、选模型、管理模型）；`place_mm` 重写为按钮锚定；`#mb` 打开时按模型是否为空决定初始视图。 |
| `web/index.html` | 删除 690–813 行旧 `.pk*`/`#mm` 样式，替换为 `.mcp-*` MeowCode 风格样式；`body.noanim` 粒子规则改为 `.mcp-slider__particle`。 |

## 3. 验证（安装版，CDP 真实鼠标事件）

隔离 `PARABLE_HOME=modelpop-home`（含 3 个供应商 / 12 个模型）、端口 7799、CDP 9334，脚本 `...\parable-opt\uitest\suite_modelpop.mjs`，安装版结果 **20/20 PASS**，全程 `__parablePanics = null`、JS 异常 0：

| 验证点 | 实测 |
| --- | --- |
| 默认打开 | 滑杆视图，档位「中」，模型「fake」，20 粒子、4 档点（关闭/低/中/高） |
| 锚定位置 | 弹层底边到 `#mb` 顶边 **9.73px**（目标 10px），宽度 **280px**，水平中心偏差 **-0.02px** |
| 滑杆交互 | 点右端到满档：档位「高」、`data-max=true`、粒子激活、填充宽 236px、拇指 x=1160（滑轨右 1175）；`ArrowLeft` 回到「中」，满档态清除 |
| 列表视图 | 点击标题仍保持打开且仍紧贴（gap 9.73px，高 319px），3 个分组、12 个模型、当前项 1 个对勾、底部「管理模型」 |
| 选择模型 | 点 `deepseek-reasoner` 后弹层不关闭并切回滑杆，标题与胶囊均为 `deepseek-reasoner`，档位显示「最大」（紫态），锚定仍 9.73px |
| 管理模型 | 关闭弹层并打开设置模态，定位到「模型设置」页 |
| 其他 | 重开列表高亮新模型；设置返回后重开默认滑杆；点击外部关闭；无旧 `.pk*` DOM；0 panic |

安装版截图（`...\parable-opt\uitest\`）：

- `modelpop-01-slider.png` — 默认滑杆视图，紧贴模型胶囊上方
- `modelpop-02-max.png` — 拖到满档，紫态填充与飞星粒子
- `modelpop-03-list.png` — 分组模型列表 + 管理模型
- `modelpop-04-model-switched.png` — 切换 `deepseek-reasoner` 后回到滑杆
- `modelpop-05-manage.png` — 点击管理模型打开模型设置
- `modelpop-06-closed-by-outside.png` — 点击外部关闭

## 4. 构建、打包与静默安装

| 产物 | 大小 | 时间 | SHA-256 |
| --- | --- | --- | --- |
| `web\pkg\app.js` | 85,946 B | — | 未变（本次仅 Rust/WASM 与内联 index.html 改动） |
| `web\pkg\app_bg.wasm` | 2,627,532 B（validate=true） | 2027-01-01 10:53 | `19513399765F3021A67260764B4493B993683829C3887427DA0563D3EEC98B1B` |
| `target\release\parable-app.exe` | 46,074,368 B | 2027-01-01 11:03:15 | `151233E3DFA7906BF76D4BD5DF386BC9ACF717594DDE6C935E150672ADDFA9ED` |
| `dist\Parable_0.5.58_x64-setup.exe` | 21,158,739 B（20.18 MB） | 2027-01-01 11:06:43 | `24ED5A8B3640ED4A10E4B74AA2F7AF9BC0A41E1769C0363BD8F996574C0AD47E` |
| 安装后 `C:\Users\Admin\AppData\Local\Parable\parable-app.exe` | 46,074,368 B | 2027-01-01 11:03:15 | `151233E3…A9ED`（与 target 一致） |

- WASM：`uitest\build-ui.ps1`（wasm-opt -O1：2,674,703 → 2,627,532 B，validate=true）。
- 原生：`cargo build --release -p app --bin parable-app` 重新编译 harness/app，内嵌新 WASM。
- NSIS：`makensis /DSTAGE=dist\installer\stage /DOUTFILE=dist\Parable_0.5.58_x64-setup.exe scripts\installer.nsi`，仍为 SimpChinese 单语言，Product=Parable 0.5.58。
- 静默安装 `/S` exit 0；安装目录 6 个文件 49,893,212 B，注册表 `DisplayVersion=0.5.58`、`EstimatedSize=48670`、`Installer Language=2052`。
- 安装版内嵌资源校验：从安装目录启动（无磁盘 `web\pkg` 依赖），`/pkg/app_bg.wasm` 实测 2,627,532 B、SHA-256 与本地 `web\pkg\app_bg.wasm` 完全一致。
- 收尾：测试实例已停止并清理临时 home；安装版以默认配置重新启动（pid 5980，`http://127.0.0.1:7789/` 返回 200）。
