---
name: pdf
description: 创建 PDF 文档时使用：先编写排版好的 HTML，用浏览器渲染预览确认，再用无头浏览器把 HTML 打印渲染为 PDF。
---

# PDF 文档生成（HTML → 浏览器 → PDF）

当用户要求**创建、生成、导出、制作 PDF**（报告、简历、方案、合同、证书、海报、发票、手册等）时，必须按本技能执行：**先写 HTML 文件 → 用浏览器实际渲染并检查 → 再由浏览器渲染成 PDF → 校验 PDF**。禁止跳过浏览器渲染直接交付，也禁止把 `.html` 改后缀伪装成 PDF。

## 1. 先规划版式

- 明确纸张大小（默认 A4 纵向）、页边距、页眉页脚、页码、是否需要封面/目录/分页。
- 中文字体使用本机常见字体回退链，例如：
  `"Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC", "Noto Sans SC", "SimSun", sans-serif`
- 复杂版式（分栏、表格、卡片、时间线、封面、图表）优先用 HTML + CSS 实现，不要用 `doc_create` 生成纯文本 PDF 来凑版式。

## 2. 编写自包含的 HTML 源文件

用 `write_file` 在工作区写出 HTML（建议放在 `out/<名称>.html`），保留这份 HTML 作为可编辑源文件。

要求：

- 单文件、内联 CSS；图片/图标用本地相对路径、SVG 或 data URI，避免离线打开裂图。
- 必须写打印样式，保证浏览器打印与屏幕预览一致：

```css
@page {
  size: A4;
  margin: 16mm 14mm;
}
html {
  -webkit-print-color-adjust: exact;
  print-color-adjust: exact;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  font-family: "Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC", "Noto Sans SC", sans-serif;
  line-height: 1.65;
}
@media print {
  .page-break { break-after: page; page-break-after: always; }
  .avoid-break { break-inside: avoid; page-break-inside: avoid; }
  table, figure, blockquote, .card { break-inside: avoid; }
  a { color: inherit; text-decoration: none; }
}
```

- 需要精确分页/满版封面时，可改用固定 `.page` 容器（A4 约 `210mm × 297mm`），配合 `@page { margin: 0 }` 并逐页控制分页，避免内容溢出。
- 宽表格、长代码行、大图要设置 `max-width: 100%`、`overflow-wrap: anywhere` 或横向缩放，防止打印时被裁切。
- 页脚页码可用 `@page` 的 `@bottom-center { content: counter(page); }` 或固定页脚元素实现；如无头浏览器不支持页边距盒，改用固定页脚排版。

## 3. 用浏览器渲染并检查 HTML

先实际打开 HTML 渲染确认版式，不允许只写代码不检查：

- 优先用 Parable 内置浏览器：`browser_navigate` 打开该 HTML 的 `file:///` 绝对地址，再用 `browser_screenshot` / `browser_snapshot` 检查首屏与关键页。
- 或使用系统 Edge/Chrome 无头截图：

```powershell
$html = (Resolve-Path 'out\demo.html').Path
$url = ([Uri]$html).AbsoluteUri
$edge = @(
  'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
  'C:\Program Files\Microsoft\Edge\Application\msedge.exe',
  'C:\Program Files\Google\Chrome\Application\chrome.exe',
  'C:\Program Files (x86)\Google\Chrome\Application\chrome.exe'
) | Where-Object { Test-Path $_ } | Select-Object -First 1
$tmp = Join-Path $env:TEMP ("parable-pdf-" + [guid]::NewGuid().ToString('N'))
& $edge --headless=new --disable-gpu --hide-scrollbars --window-size=1240,1754 `
  --user-data-dir="$tmp" --screenshot="out\demo-preview.png" $url
```

重点检查：中文是否缺字/乱码、图片是否裂图、表格是否横向溢出、内容是否被裁切、分页处标题/表格是否被拦腰截断。发现问题就改 HTML 并重新渲染，直到预览正常。

## 4. 将 HTML 渲染为 PDF

用同一个浏览器内核的无头 `--print-to-pdf` 导出（Windows PowerShell 示例）：

```powershell
$html = (Resolve-Path 'out\demo.html').Path
$url = ([Uri]$html).AbsoluteUri
$pdf = Join-Path (Get-Location) 'out\demo.pdf'
$edge = @(
  'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
  'C:\Program Files\Microsoft\Edge\Application\msedge.exe',
  'C:\Program Files\Google\Chrome\Application\chrome.exe',
  'C:\Program Files (x86)\Google\Chrome\Application\chrome.exe'
) | Where-Object { Test-Path $_ } | Select-Object -First 1
$tmp = Join-Path $env:TEMP ("parable-pdf-" + [guid]::NewGuid().ToString('N'))
& $edge --headless=new --disable-gpu --no-pdf-header-footer `
  --print-to-pdf="$pdf" --user-data-dir="$tmp" $url
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $pdf) -or (Get-Item $pdf).Length -lt 4096) {
  throw "PDF 导出失败：exit=$LASTEXITCODE pdf=$pdf"
}
```

- macOS / Linux 使用对应的 `Google Chrome` / `google-chrome` / `chromium` / `chromium-browser` 可执行文件，参数相同（Linux 无头环境可按需加 `--no-sandbox`）。
- 也可以使用 Playwright：`page.pdf({ path, format: 'A4', printBackground: true, preferCSSPageSize: true })`。
- 每次导出都使用独立的临时 `--user-data-dir`，不要碰用户正在使用的浏览器配置目录；必须等待命令结束并检查退出码和 PDF 文件大小。
- 如需保留 PDF 页眉页脚，去掉 `--no-pdf-header-footer` 并自行控制 `@page` 边距。

## 5. 校验并交付

- 用 `doc_read` 读取生成的 PDF，确认页数合理、正文可提取、关键标题/字段/数字齐全。
- 检查 PDF 是否空白、缺页、中文乱码、内容被裁切；有问题回到 HTML 修改并重新导出，不能交付损坏文件。
- 最终回复同时提供 **PDF 成品**和 **HTML 源文件**（按工作区 Markdown 文件链接/文件卡片形式），说明 PDF 是由该 HTML 经浏览器渲染导出，方便用户后续改稿重导。