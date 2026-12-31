#!/usr/bin/env python3
"""Generate web/index.html — the Rust/WASM frontend shell.

Keeps the legacy visual layer (the <style> block + static <body> markup) verbatim and
replaces the old inline JavaScript + /mm/*.js script tags with the WASM loader.
Legacy JS is archived in the git history (0.5.58) and in ../legacy-index.html for reference.
"""
import re, pathlib

root = pathlib.Path(__file__).resolve().parent.parent
legacy = (root.parent / "legacy-index.html").read_text(encoding="utf-8")
lines = legacy.split("\n")
# 1..3897 = doctype .. closing </script> of the inline script (file lines, 1-based)
body_start = next(i for i, l in enumerate(lines) if l.startswith("<body>"))
mm_start = next(i for i, l in enumerate(lines) if l.startswith('<script src="/mm/core.js">'))
head = "\n".join(lines[:body_start])
body = "\n".join(lines[body_start:mm_start])

# 1) CSP: allow wasm (WebAssembly.instantiateStreaming checks script-src for 'wasm-unsafe-eval').
head = head.replace("script-src 'self' 'unsafe-inline';", "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval';")
# 2) drop the two comments about the single-file inline script; keep everything else.
tail = """
<script type="module">
  // Rust/WASM frontend (crates/ui, built by scripts/build-ui.sh into /pkg/app.js + /pkg/app_bg.wasm).
  import init from '/pkg/app.js';
  init().then(() => { window.__PARABLE_UI = 'rust'; }).catch(e => {
    console.error('parable-ui init failed', e);
    document.title = 'Parable';
  });
</script>
</body>
</html>
"""
out = head + "\n" + body + tail
(root / "web" / "index.html").write_text(out, encoding="utf-8")
print("web/index.html:", len(out), "chars,", out.count("\n"), "lines")
