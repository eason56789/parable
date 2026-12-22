//! 语音输入（ASR）路由：状态 / 触发本地引擎安装 / 转写。
//! 鉴权由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;

/// GET /api/voice/status —— 语音输入配置 + 本地引擎/模型安装状态 + 云端预设表。
/// 设置 → 语音输入 页 与 composer 麦克风按钮共用这一份数据。
pub(crate) async fn voice_status(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    Json(crate::voice::status_json(&cfg)).into_response()
}

/// POST /api/voice/install —— 开始下载本地引擎（sherpa-onnx）+ 模型（SenseVoice int8）。
/// 后台任务，进度轮询 `/api/voice/status` 的 `local.install`。
pub(crate) async fn voice_install(State(_state): State<SharedState>) -> Response {
    match crate::voice::start_install() {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e}))).into_response(),
    }
}

/// POST /api/voice/transcribe —— 请求体是前端录好的 16 kHz 单声道 16-bit PCM WAV 原始字节。
/// 返回 `{ ok, text, engine, ms }`；失败返回 4xx/5xx + `{ error }`。
pub(crate) async fn voice_transcribe(
    State(state): State<SharedState>,
    body: axum::body::Bytes,
) -> Response {
    if body.is_empty() {
        return bad_request("empty audio body");
    }
    if body.len() > 16 * 1024 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"error": "录音太长（超过 16 MB）"})),
        )
            .into_response();
    }
    // 取一份配置快照再转写，不长时间占着配置读锁（本地转写可能几秒）。
    let cfg = { state.config.read().await.clone() };
    let t0 = std::time::Instant::now();
    match crate::voice::transcribe(&cfg, body.to_vec()).await {
        Ok(out) => Json(json!({
            "ok": true,
            "text": out.text,
            "engine": out.engine,
            "ms": t0.elapsed().as_millis() as u64,
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}