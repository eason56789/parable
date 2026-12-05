//! File tools: read / write / edit / list / glob / grep.
//!
//! Path resolution, image sniffing and the base64 encoder the read tool needs
//! live here too - they have no other callers.

use super::*;
use super::fs as fs_impl;
use super::search as search_impl;

// ------------------------------------------------------------------ images

/// 扩展名 → 图片 MIME。只认常见的截图/网页图片格式。
fn image_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

/// 魔数校验：扩展名说它是图，文件头也得像。防呆，不做完整解码。
fn magic_matches(bytes: &[u8], mime: &str) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "image/bmp" => bytes.starts_with(b"BM"),
        _ => false,
    }
}

/// 零依赖 base64（标准字母表 + padding），与项目"不引入编解码依赖"的取向一致。
fn base64_encode(data: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[(n >> 18) as usize & 63] as char);
        out.push(TBL[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TBL[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TBL[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 读取一张图片：base64 后以图像块回传，视觉模型直接看图。
/// 前端工具卡与视觉管线（与 computer_screenshot 相同）都已就绪。
fn read_image(path: &Path, mime: &str) -> Result<ToolOutcome, HarnessError> {
    const MAX_IMAGE: u64 = 5 * 1024 * 1024;
    let meta = std::fs::metadata(path)
        .map_err(|e| HarnessError::Tool(format!("cannot read {}: {e}", path.display())))?;
    if meta.len() > MAX_IMAGE {
        return Err(HarnessError::Tool(format!(
            "image too large: {} bytes (limit 5 MB); downscale or crop it first",
            meta.len()
        )));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| HarnessError::Tool(format!("cannot read {}: {e}", path.display())))?;
    if !magic_matches(&bytes, mime) {
        return Err(HarnessError::Tool(format!(
            "{} does not look like a valid {} file (magic bytes mismatch)",
            path.display(),
            mime
        )));
    }
    let data = base64_encode(&bytes);
    let kb = (meta.len() + 1023) / 1024;
    Ok(ToolOutcome {
        ok: true,
        title: format!("Read image {} · {} KB", path.display(), kb),
        display: DisplayKind::Image { media_type: mime.to_string(), data: data.clone() },
        for_model: format!(
            "[image attached: {} ({}), {} KB — the picture is embedded in this tool result; describe or analyze it directly]",
            path.display(),
            mime,
            kb
        ),
    })
}

impl Registry {
    // ---------------------------------------------------------------- fs helpers

    /// Resolve a caller-supplied path against the workspace (and extra allowed
    /// roots) and reject escapes.
    pub fn resolve(&self, raw: &str) -> Result<PathBuf, HarnessError> {
        fs::resolve_within_roots(&self.workspace, &self.extra_dirs, raw)
    }

    pub(super) async fn read_file(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let path = fs_impl::resolve_readonly(&self.workspace, a["path"].as_str().unwrap_or(""))?;
        ctx.authorize("read_file", &path.to_string_lossy(), Risk::ReadOnly)
            .await?;
        // 图片按扩展名识别：base64 后作为图像块回传，视觉模型直接看图。
        if let Some(mime) = image_mime(&path) {
            return read_image(&path, mime);
        }
        let offset = a["offset"].as_u64().unwrap_or(1).max(1);
        // limit=0 会被当成"从头读全部"之外的三不像,归一成默认值
        let limit = a["limit"]
            .as_u64()
            .filter(|l| *l > 0)
            .map(|l| l.min(20000))
            .unwrap_or(2000);
        fs_impl::read_file(&path, offset, limit)
    }
    pub(super) async fn write_file(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let path = self.resolve(a["path"].as_str().unwrap_or(""))?;
        let content = a["content"].as_str().ok_or_else(|| {
            HarnessError::Tool("`content` is required and must be a string".into())
        })?;
        // Show a diff preview in the permission panel when the file already exists.
        let preview = std::fs::read_to_string(&path)
            .ok()
            .map(|old| crate::tools::fs::preview_diff(&old, content, 200))
            .unwrap_or_default();
        // 覆盖已有文件是不可逆的破坏性操作:ws/ask 模式下必须确认(auto_allow
        // 对 Destructive 一律送确认),只有新建文件才是普通 Write。
        let risk = if path.exists() { Risk::Destructive } else { Risk::Write };
        ctx.authorize_with_preview(
            "write_file",
            &path.to_string_lossy(),
            risk,
            &preview,
        )
        .await?;
        // 文件检查点：写前快照旧内容；新建文件记 None，回退时应删除。
        // 此前只有 edit_file 记检查点，新建的文件一直无法回退。
        {
            let cur = std::fs::read(&path).ok();
            if let Some(cp) = &ctx.checkpoint {
                let _ = cp
                    .record(&ctx.session_id, &ctx.turn_id, &path, cur.as_deref())
                    .await;
            }
        }
        fs_impl::write_file(&path, content)
    }
    pub(super) async fn edit_file(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let path = self.resolve(a["path"].as_str().unwrap_or(""))?;
        let old = a["old_string"].as_str().ok_or_else(|| {
            HarnessError::Tool("`old_string` is required and must be a string".into())
        })?;
        let new = a["new_string"].as_str().ok_or_else(|| {
            HarnessError::Tool("`new_string` is required and must be a string".into())
        })?;
        let replace_all = a["replace_all"].as_bool().unwrap_or(false);
        if old.is_empty() {
            // 空串在 `text.matches("")` 里处处命中,等于全文替换——参数错误直接拦
            return Err(HarnessError::Tool(
                "`old_string` must not be empty; use write_file to replace a whole file".into(),
            ));
        }
        let preview = fs_impl::preview_replace(&path, old, new, replace_all)?;
        ctx.authorize_with_preview("edit_file", &path.to_string_lossy(), Risk::Write, &preview)
            .await?;
        // 文件检查点：改前快照旧内容（同 turn 同路径保留最早状态）
        {
            let cur = std::fs::read(&path).ok();
            if let Some(cp) = &ctx.checkpoint {
                let _ = cp
                    .record(&ctx.session_id, &ctx.turn_id, &path, cur.as_deref())
                    .await;
            }
        }
        fs_impl::edit_file(&path, old, new, replace_all)
    }
    pub(super) async fn list_dir(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let raw = a["path"].as_str().unwrap_or(".");
        let path = if raw.is_empty() || raw == "." {
            self.workspace.clone()
        } else {
            fs_impl::resolve_readonly(&self.workspace, raw)?
        };
        ctx.authorize("list_dir", &path.to_string_lossy(), Risk::ReadOnly)
            .await?;
        fs_impl::list_dir(&path)
    }
    pub(super) async fn glob(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let pattern = a["pattern"].as_str().ok_or_else(|| {
            HarnessError::Tool("`pattern` is required".into())
        })?;
        let root = match a["path"].as_str() {
            Some(p) if !p.is_empty() && p != "." => {
                fs_impl::resolve_readonly(&self.workspace, p)?
            }
            _ => self.workspace.clone(),
        };
        ctx.authorize("glob", &root.to_string_lossy(), Risk::ReadOnly)
            .await?;
        search_impl::glob(&root, pattern)
    }
    pub(super) async fn grep(&self, a: &Value, ctx: &ToolCtx) -> Result<ToolOutcome, HarnessError> {
        let pattern = a["pattern"].as_str().ok_or_else(|| {
            HarnessError::Tool("`pattern` is required".into())
        })?;
        let root = match a["path"].as_str() {
            Some(p) if !p.is_empty() && p != "." => {
                fs_impl::resolve_readonly(&self.workspace, p)?
            }
            _ => self.workspace.clone(),
        };
        ctx.authorize("grep", &root.to_string_lossy(), Risk::ReadOnly)
            .await?;
        let glob_filter = a["glob"].as_str();
        let icase = a["ignore_case"].as_bool().unwrap_or(false);
        let max = a["max_results"].as_u64().unwrap_or(200).min(2000) as usize;
        search_impl::grep(&root, pattern, glob_filter, icase, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn image_mime_by_extension() {
        assert_eq!(image_mime(Path::new("a.PNG")), Some("image/png"));
        assert_eq!(image_mime(Path::new("b.Jpg")), Some("image/jpeg"));
        assert_eq!(image_mime(Path::new("c.webp")), Some("image/webp"));
        assert_eq!(image_mime(Path::new("d.txt")), None);
        assert_eq!(image_mime(Path::new("noext")), None);
    }

    #[test]
    fn magic_checks_headers() {
        let png = b"\x89PNG\r\n\x1a\n rest";
        assert!(magic_matches(png, "image/png"));
        assert!(!magic_matches(png, "image/jpeg"));
        assert!(magic_matches(b"\xff\xd8\xff\xe0xx", "image/jpeg"));
        assert!(magic_matches(b"GIF89a...", "image/gif"));
        assert!(magic_matches(b"RIFF1234WEBPVP8 ", "image/webp"));
        assert!(magic_matches(b"BM...", "image/bmp"));
    }

    #[test]
    fn read_image_rejects_bad_magic() {
        let dir = std::env::temp_dir().join("parable-img-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("fake.png");
        std::fs::write(&p, b"definitely not a png").unwrap();
        let err = read_image(&p, "image/png").unwrap_err();
        assert!(err.to_string().contains("magic bytes"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
