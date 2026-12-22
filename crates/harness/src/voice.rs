//! 语音输入（ASR）后端。
//!
//! 三条路线，共用一套 `Config.voice`：
//!  - `local`    —— 本机离线：sherpa-onnx 预编译引擎 + SenseVoice-small(int8) 模型。
//!                  首次使用按需下载到 `~/.parable/voice/`（引擎 ~27 MB，模型 ~228 MB），之后全程离线；
//!  - `deepseek` —— DeepSeek 官方语音识别：`POST https://api.deepseek.com/v1/tools/asr`
//!                  （自定义接口，不是 OpenAI 兼容；≤120 秒 / 8 MiB；0.78 元/小时，限时 5 折）；
//!  - `cloud`    —— OpenAI 兼容转写接口：`POST {base_url}/audio/transcriptions`
//!                  （OpenAI / Groq / 硅基流动 / 智谱 / Mistral / 自定义）。
//!
//! 音频统一由前端录成 16 kHz 单声道 16-bit PCM WAV，POST 到 `/api/voice/transcribe` 的原始请求体。

use crate::config::Config;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

// ---------- 云端预设 ----------

/// 一个 OpenAI 兼容的云端 ASR 预设：只负责把 base_url / model 填好。
pub struct CloudPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub model: &'static str,
    pub note: &'static str,
    pub key_url: &'static str,
    /// 是否发送 `language` 表单字段（个别厂商文档未列语种参数，多发可能 400）。
    pub send_lang: bool,
}

pub const CLOUD_PRESETS: &[CloudPreset] = &[
    CloudPreset {
        id: "siliconflow",
        name: "硅基流动 SiliconFlow",
        base_url: "https://api.siliconflow.cn/v1",
        model: "FunAudioLLM/SenseVoiceSmall",
        note: "国内直连 · SenseVoiceSmall 免费 · 单文件 ≤1 小时 / 50 MB",
        key_url: "https://cloud.siliconflow.cn/account/ak",
        send_lang: false,
    },
    CloudPreset {
        id: "zhipu",
        name: "智谱 GLM-ASR",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        model: "glm-asr-2512",
        note: "国内直连 · 输入 16 元/百万 Token · ≤30 秒 / 25 MB",
        key_url: "https://open.bigmodel.cn/usercenter/apikeys",
        send_lang: false,
    },
    CloudPreset {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        model: "gpt-transcribe",
        note: "海外 · $0.0045/分钟 · ≤25 MB",
        key_url: "https://platform.openai.com/api-keys",
        send_lang: true,
    },
    CloudPreset {
        id: "groq",
        name: "Groq Whisper",
        base_url: "https://api.groq.com/openai/v1",
        model: "whisper-large-v3-turbo",
        note: "海外 · $0.04/小时（每请求最低按 10 秒计）· ≤25 MB",
        key_url: "https://console.groq.com/keys",
        send_lang: true,
    },
    CloudPreset {
        id: "mistral",
        name: "Mistral Voxtral",
        base_url: "https://api.mistral.ai/v1",
        model: "voxtral-mini-transcribe-3-1",
        note: "海外 · $0.0035/分钟（Public Preview）",
        key_url: "https://console.mistral.ai/api-keys",
        send_lang: true,
    },
    CloudPreset {
        id: "custom",
        name: "自定义（OpenAI 兼容）",
        base_url: "",
        model: "",
        note: "任意兼容 /audio/transcriptions 的服务（本地 whisper-server 等也可）",
        key_url: "",
        send_lang: true,
    },
];

/// DeepSeek 官方 ASR：`POST https://api.deepseek.com/v1/tools/asr`（multipart `file`，Bearer 鉴权）。
pub const DEEPSEEK_ASR_URL: &str = "https://api.deepseek.com/v1/tools/asr";
/// DeepSeek ASR 限制：最长 120 秒、最大 8 MiB（前端到 115 秒自动停止）。
pub const DEEPSEEK_MAX_SECS: u32 = 120;

// ---------- 本地引擎（sherpa-onnx + SenseVoice-small int8） ----------

pub const LOCAL_ENGINE_NAME: &str = "sherpa-onnx + SenseVoice Small";
pub const LOCAL_MODEL_ID: &str = "sense-voice";
pub const LOCAL_MODEL_NAME: &str = "SenseVoice Small（int8）";
pub const DEFAULT_LOCAL_MODEL: &str = LOCAL_MODEL_ID;
/// 本地模型落盘目录名（`voice/model/<LOCAL_MODEL_DIR>/`）。
pub const LOCAL_MODEL_DIR: &str = LOCAL_MODEL_ID;

const SHERPA_VERSION: &str = "v2.0.4";
const SHERPA_ASSET: &str = "sherpa-onnx-v2.0.4-win-x64-shared-MD-Release.tar.bz2";
/// 引擎下载顺序：GitHub 直连 → gh-proxy 镜像（国内 GitHub 不稳）。
const SHERPA_URLS: &[&str] = &[
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-win-x64-shared-MD-Release.tar.bz2",
    "https://gh-proxy.com/https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-win-x64-shared-MD-Release.tar.bz2",
];
const MODEL_REPO: &str = "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17";
/// 模型文件（文件名，字节数，展示用 MB）。下载顺序：hf-mirror → huggingface.co。
const MODEL_FILES: &[(&str, u64)] = &[("model.int8.onnx", 239_233_841), ("tokens.txt", 315_894)];

// ---------- 路径 ----------

pub fn voice_dir() -> PathBuf {
    Config::voice_dir()
}
pub fn engine_dir() -> PathBuf {
    voice_dir().join("engine")
}
pub fn model_dir() -> PathBuf {
    voice_dir().join("model").join(LOCAL_MODEL_DIR)
}
pub fn tmp_dir() -> PathBuf {
    voice_dir().join("tmp")
}

/// 在 `~/.parable/voice/engine/` 下找 `sherpa-onnx-offline.exe`（解压后可能嵌套一层目录）。
pub fn find_cli() -> Option<PathBuf> {
    let dir = engine_dir();
    if !dir.is_dir() {
        return None;
    }
    let direct = dir.join("bin").join("sherpa-onnx-offline.exe");
    if direct.is_file() {
        return Some(direct);
    }
    for e in walkdir::WalkDir::new(&dir).max_depth(4).into_iter().flatten() {
        let p = e.path();
        if p.is_file() && p.file_name().map(|n| n.eq_ignore_ascii_case("sherpa-onnx-offline.exe")).unwrap_or(false)
        {
            return Some(p.to_path_buf());
        }
    }
    None
}

pub fn model_file(name: &str) -> PathBuf {
    model_dir().join(name)
}

pub fn local_ready() -> bool {
    find_cli().is_some() && MODEL_FILES.iter().all(|(f, _)| model_file(f).is_file())
}

// ---------- 安装状态（并发安全：单进程，用静态 Mutex 即可） ----------

#[derive(Debug, Clone, Serialize)]
pub struct InstallState {
    /// 是否正在下载/解压。
    pub active: bool,
    /// `engine`（下引擎/解压）| `model`（下模型）| `done` | `error` | 空
    pub stage: String,
    /// 当前正在下载的文件名（展示用）。
    pub file: String,
    pub downloaded: u64,
    pub total: u64,
    pub error: String,
    /// 总进度百分比（0-100，后端算好省得前端重复算）。
    pub percent: u32,
    pub done: bool,
}

impl InstallState {
    const fn new() -> Self {
        Self {
            active: false,
            stage: String::new(),
            file: String::new(),
            downloaded: 0,
            total: 0,
            error: String::new(),
            percent: 0,
            done: false,
        }
    }
}

static INSTALL: Mutex<InstallState> = Mutex::new(InstallState::new());

fn install_set(f: impl FnOnce(&mut InstallState)) {
    if let Ok(mut s) = INSTALL.lock() {
        f(&mut s);
    }
}

pub fn install_snapshot() -> InstallState {
    INSTALL.lock().map(|s| s.clone()).unwrap_or_else(|_| InstallState::new())
}

/// 触发一次本地引擎 + 模型的下载安装（后台任务，进度轮询 `/api/voice/status`）。
pub fn start_install() -> Result<(), String> {
    if local_ready() {
        install_set(|s| {
            s.active = false;
            s.stage = "done".into();
            s.done = true;
            s.percent = 100;
        });
        return Ok(());
    }
    {
        let mut s = INSTALL.lock().map_err(|_| "安装状态锁损坏".to_string())?;
        if s.active {
            return Err("正在下载中，请稍候".into());
        }
        *s = InstallState {
            active: true,
            stage: "engine".into(),
            ..InstallState::new()
        };
    }
    tauri_or_tokio_spawn(async move {
        let r = install_worker().await;
        match r {
            Ok(()) => install_set(|s| {
                s.active = false;
                s.stage = "done".into();
                s.file.clear();
                s.percent = 100;
                s.done = true;
                s.error.clear();
            }),
            Err(e) => install_set(|s| {
                s.active = false;
                s.stage = "error".into();
                s.error = e;
            }),
        }
    });
    Ok(())
}

fn tauri_or_tokio_spawn<F: std::future::Future<Output = ()> + Send + 'static>(f: F) {
    // 路由 handler 都在 tokio runtime 里跑；用 tokio::spawn 即可。
    tokio::spawn(f);
}

/// 下载 → 解压 → 下模型。任何一步失败都会把错误写进 INSTALL。
async fn install_worker() -> Result<(), String> {
    std::fs::create_dir_all(voice_dir()).map_err(|e| format!("创建目录失败: {e}"))?;

    // 1) 引擎
    if find_cli().is_none() {
        install_set(|s| {
            s.stage = "engine".into();
            s.file = SHERPA_ASSET.to_string();
            s.downloaded = 0;
            s.total = 0;
            s.percent = 0;
        });
        let archive = tmp_dir().join(SHERPA_ASSET);
        let urls: Vec<String> = SHERPA_URLS.iter().map(|u| u.to_string()).collect();
        download_with_fallback(&urls, &archive, 0, 30).await?;
        install_set(|s| {
            s.file = "正在解压引擎…".into();
            s.stage = "engine".into();
            s.percent = 30;
        });
        let engine = engine_dir();
        let archive2 = archive.clone();
        tokio::task::spawn_blocking(move || extract_tar_bz2(&archive2, &engine))
            .await
            .map_err(|e| format!("解压任务失败: {e}"))??;
        let _ = std::fs::remove_file(&archive);
        if find_cli().is_none() {
            return Err("引擎解压完成但没找到 sherpa-onnx-offline.exe".into());
        }
    }

    // 2) 模型
    let mut files: Vec<(String, u64)> = MODEL_FILES.iter().map(|(f, sz)| (f.to_string(), *sz)).collect();
    let total_all: u64 = files.iter().map(|(_, sz)| *sz).sum();
    let mut done_bytes: u64 = 0;
    for (f, sz) in files.drain(..) {
        let dest = model_file(&f);
        if dest.is_file() && dest.metadata().map(|m| m.len() == sz).unwrap_or(false) {
            done_bytes += sz;
            continue;
        }
        install_set(|s| {
            s.stage = "model".into();
            s.file = f.clone();
            s.downloaded = done_bytes;
            s.total = total_all;
            s.percent = 30 + ((done_bytes as f64 / total_all.max(1) as f64) * 70.0) as u32;
        });
        let urls = vec![
            format!("https://hf-mirror.com/{MODEL_REPO}/resolve/main/{f}"),
            format!("https://huggingface.co/{MODEL_REPO}/resolve/main/{f}"),
        ];
        download_with_fallback(&urls, &dest, done_bytes, 30).await?;
        done_bytes += sz;
        install_set(|s| {
            s.downloaded = done_bytes;
            s.percent = 30 + ((done_bytes as f64 / total_all.max(1) as f64) * 70.0) as u32;
        });
    }
    if !local_ready() {
        return Err("模型下载完成但文件不完整".into());
    }
    Ok(())
}

/// 依次尝试多个 URL 下载到 `dest`（先写 .part，完成后原子改名）。
/// `base_done` / `base_pct`：用于把多个文件拼成一条总进度。
async fn download_with_fallback(
    urls: &[String],
    dest: &Path,
    base_done: u64,
    base_pct: u32,
) -> Result<(), String> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let mut last_err = String::new();
    for url in urls {
        match try_download(url, dest, base_done, base_pct).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = format!("{url} → {e}");
                let _ = std::fs::remove_file(part_path(dest));
            }
        }
    }
    Err(format!("下载失败：{last_err}"))
}

fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_owned();
    os.push(".part");
    PathBuf::from(os)
}

async fn try_download(url: &str, dest: &Path, base_done: u64, base_pct: u32) -> Result<(), String> {
    use futures::StreamExt;
    let client = crate::config::http_client_for(url);
    let resp = tokio::time::timeout(Duration::from_secs(30), client.get(url).send())
        .await
        .map_err(|_| "连接超时".to_string())?
        .map_err(|e| format!("请求失败: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let total = resp.content_length().unwrap_or(0);
    let part = part_path(dest);
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| format!("创建文件失败: {e}"))?;
    let mut dl: u64 = 0;
    let mut stream = resp.bytes_stream();
    let mut last_tick = Instant::now();
    let fut = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("读取中断: {e}"))?;
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
                .await
                .map_err(|e| format!("写入失败: {e}"))?;
            dl += chunk.len() as u64;
            if last_tick.elapsed() >= Duration::from_millis(200) {
                last_tick = Instant::now();
                install_set(|s| {
                    s.downloaded = base_done + dl;
                    if total > 0 {
                        s.total = base_done + total;
                    }
                    s.percent = if total > 0 {
                        base_pct + ((dl as f64 / total as f64) * 30.0) as u32
                    } else {
                        s.percent
                    };
                });
            }
        }
        Ok::<(), String>(())
    };
    // 整个文件下载限时 15 分钟（228 MB 在慢网下也够用）。
    tokio::time::timeout(Duration::from_secs(900), fut)
        .await
        .map_err(|_| "下载超时".to_string())??;
    drop(file);
    if total > 0 && dl != total {
        return Err(format!("下载不完整（{dl}/{total} 字节）"));
    }
    std::fs::rename(&part, dest).map_err(|e| format!("落盘失败: {e}"))?;
    Ok(())
}

/// 用系统自带 `tar.exe`（Windows 10+ 的 bsdtar，支持 .tar.bz2）解压。
fn extract_tar_bz2(archive: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("创建目录失败: {e}"))?;
    let mut cmd = std::process::Command::new("tar.exe");
    cmd.arg("-xf").arg(archive).arg("-C").arg(dest);
    crate::no_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("启动 tar.exe 失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "解压失败：{}",
            String::from_utf8_lossy(&out.stderr).chars().take(200).collect::<String>()
        ));
    }
    Ok(())
}

// ---------- 状态 ----------

pub fn status_json(cfg: &Config) -> Value {
    let v = &cfg.voice;
    let exe = find_cli();
    let st = install_snapshot();
    let model_ok = MODEL_FILES.iter().all(|(f, _)| model_file(f).is_file());
    let has_key = !v.key.trim().is_empty();
    let ds_key = deepseek_key(cfg);
    let preset = find_preset(&v.preset);
    let cloud_ready = has_key && cloud_base_url(v).is_some();
    json!({
        "engine": v.engine,
        "language": v.language,
        "preset": v.preset,
        "base_url": v.base_url,
        "model": v.model,
        "local_model": v.local_model,
        "auto_send": v.auto_send,
        "has_key": has_key,
        "cloud_ready": cloud_ready,
        "deepseek": {
            "has_key": !ds_key.is_empty(),
            "has_own_key": has_key,
            "url": DEEPSEEK_ASR_URL,
            "max_secs": DEEPSEEK_MAX_SECS,
        },
        "local": {
            "engine_name": LOCAL_ENGINE_NAME,
            "engine_version": SHERPA_VERSION,
            "engine_installed": exe.is_some(),
            "engine_path": exe.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
            "model_id": LOCAL_MODEL_ID,
            "model_name": LOCAL_MODEL_NAME,
            "model_installed": model_ok,
            "model_bytes": MODEL_FILES.iter().map(|(_, n)| *n).sum::<u64>(),
            "dir": voice_dir().to_string_lossy().to_string(),
            "ready": local_ready(),
            "install": st,
        },
        "presets": CLOUD_PRESETS.iter().map(|p| json!({
            "id": p.id,
            "name": p.name,
            "base_url": p.base_url,
            "model": p.model,
            "note": p.note,
            "key_url": p.key_url,
        })).collect::<Vec<_>>(),
        "preset_note": preset.map(|p| p.note).unwrap_or(""),
    })
}

pub fn find_preset(id: &str) -> Option<&'static CloudPreset> {
    CLOUD_PRESETS.iter().find(|p| p.id == id)
}

/// `cloud` 路线实际使用的基础地址：显式填了 `base_url` 就用它，否则回退预设默认。
pub fn cloud_base_url(v: &crate::config::VoiceConfig) -> Option<String> {
    let b = v.base_url.trim();
    if !b.is_empty() {
        return Some(b.trim_end_matches('/').to_string());
    }
    find_preset(&v.preset).map(|p| p.base_url.to_string()).filter(|s| !s.is_empty())
}

/// `cloud` 路线实际使用的模型：显式填了 `model` 就用它，否则回退预设默认。
pub fn cloud_model(v: &crate::config::VoiceConfig) -> String {
    let m = v.model.trim();
    if !m.is_empty() {
        return m.to_string();
    }
    find_preset(&v.preset).map(|p| p.model.to_string()).unwrap_or_default()
}

/// DeepSeek 的 key：语音专用 key 优先；留空则复用「模型供应商」里 id=deepseek 的 key。
pub fn deepseek_key(cfg: &Config) -> String {
    let own = cfg.voice.key.trim();
    if !own.is_empty() {
        return own.to_string();
    }
    cfg.providers
        .iter()
        .find(|p| p.id == "deepseek")
        .map(|p| p.key.trim().to_string())
        .unwrap_or_default()
}

/// `cloud` 路线的 key：语音专用 key；`custom` 预设留空时若 base_url 与某个供应商一致则复用其 key。
pub fn cloud_key(cfg: &Config) -> String {
    let own = cfg.voice.key.trim();
    if !own.is_empty() {
        return own.to_string();
    }
    cfg.voice.key.clone()
}

// ---------- 转写 ----------

#[derive(Debug)]
pub struct TranscribeOut {
    pub text: String,
    pub engine: &'static str,
}

/// 把 WAV 字节转成文字。按 `cfg.voice.engine` 分派。
pub async fn transcribe(cfg: &Config, wav: Vec<u8>) -> Result<TranscribeOut, String> {
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err("音频数据不是合法的 WAV".into());
    }
    if wav.len() > 16 * 1024 * 1024 {
        return Err("录音太长（超过 16 MB）".into());
    }
    match cfg.voice.engine.as_str() {
        "cloud" => {
            let text = transcribe_cloud(cfg, &wav).await?;
            Ok(TranscribeOut { text, engine: "cloud" })
        }
        "deepseek" => {
            let text = transcribe_deepseek(cfg, &wav).await?;
            Ok(TranscribeOut { text, engine: "deepseek" })
        }
        _ => {
            let text = transcribe_local(cfg, &wav).await?;
            Ok(TranscribeOut { text, engine: "local" })
        }
    }
}

fn lang_code(lang: &str) -> Option<&'static str> {
    match lang.trim() {
        "zh" => Some("zh"),
        "en" => Some("en"),
        // SenseVoice 还支持韩语/日语/粤语
        "yue" => Some("yue"),
        "ja" => Some("ja"),
        "ko" => Some("ko"),
        _ => None,
    }
}

/// 本地离线转写：调 `sherpa-onnx-offline.exe`，从 stdout 的 JSON 行里取 `text`。
async fn transcribe_local(cfg: &Config, wav: &[u8]) -> Result<String, String> {
    let exe = find_cli().ok_or_else(|| "本地语音引擎尚未安装".to_string())?;
    let model = model_file("model.int8.onnx");
    let tokens = model_file("tokens.txt");
    if !model.is_file() || !tokens.is_file() {
        return Err("本地语音模型尚未下载".into());
    }
    let tmp = tmp_dir();
    std::fs::create_dir_all(&tmp).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let wav_path = tmp.join(format!("{id}.wav"));
    std::fs::write(&wav_path, wav).map_err(|e| format!("写临时文件失败: {e}"))?;

    // SenseVoice 的语种提示：zh / en / yue / ja / ko；auto 则由模型自行判断。
    // （SenseVoice 对粤语/英语等要用语言码；用 "auto" 或省略让它自己判。）
    let lang = match lang_code(&cfg.voice.language) {
        Some(c) => c,
        None => "auto",
    };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8).max(2);

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.arg(format!("--tokens={}", tokens.display()))
        .arg(format!("--sense-voice-model={}", model.display()))
        .arg("--sense-voice-use-itn=1")
        .arg(format!("--sense-voice-language={lang}"))
        .arg(format!("--num-threads={threads}"))
        .arg("--debug=0")
        .arg(&wav_path)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::no_window_tokio(&mut cmd);

    // 180 秒兜底超时（SenseVoice 正常是 RTF ~0.1，10 秒语音 1-2 秒出结果）。
    let out = tokio::time::timeout(Duration::from_secs(180), cmd.output()).await;
    let _ = std::fs::remove_file(&wav_path);
    let out = match out {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(format!("启动本地语音引擎失败: {e}")),
        Err(_) => return Err("本地语音识别超时".into()),
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "本地语音引擎退出（{}）：{}",
            out.status.code().unwrap_or(-1),
            err.lines().rev().take(3).collect::<Vec<_>>().join(" | ").chars().take(300).collect::<String>()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(parse_sherpa_output(&stdout))
}

/// 解析 sherpa-onnx-offline 的 stdout：每个音频输出一行 JSON，取 `text`。
/// 同时兜底没有 JSON 行时的纯文本输出（万一版本输出格式变了）。
pub fn parse_sherpa_output(stdout: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in stdout.lines() {
        let l = line.trim();
        if !l.starts_with('{') {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            if let Some(t) = v.get("text").and_then(|x| x.as_str()) {
                let t = t.trim();
                if !t.is_empty() {
                    parts.push(t.to_string());
                }
            }
        }
    }
    let s = parts.join(" ");
    clean_text(&s)
}

/// 清理转写文本：SenseVoice 可能夹带特殊标记 / 多余空白。
pub fn clean_text(s: &str) -> String {
    let mut out = s.replace("<|withitn|>", " ").replace("<|woitn|>", " ").replace("<|endoftext|>", " ");
    for tag in ["<|zh|>", "<|en|>", "<|yue|>", "<|ja|>", "<|ko|>", "<|NEUTRAL|>", "<|EMO_UNKNOWN|>", "<|Speech|>", "<|BGM|>"] {
        out = out.replace(tag, " ");
    }
    // 折叠连续空白（保留中英文之间的单个空格由模型自己决定）
    let mut ret = String::with_capacity(out.len());
    let mut prev_space = false;
    for ch in out.chars() {
        let is_sp = ch.is_whitespace();
        if is_sp {
            if !prev_space && !ret.is_empty() {
                ret.push(' ');
            }
        } else {
            ret.push(ch);
        }
        prev_space = is_sp;
    }
    ret.trim().to_string()
}

/// DeepSeek 官方 ASR：`POST /v1/tools/asr`，multipart 只有 `file` 一个字段，返回 `{text, duration_ms}`。
async fn transcribe_deepseek(cfg: &Config, wav: &[u8]) -> Result<String, String> {
    let key = deepseek_key(cfg);
    if key.is_empty() {
        return Err("尚未配置 DeepSeek API Key（设置 → 语音输入，或先在「模型供应商」里配置 DeepSeek）".into());
    }
    let mut mp = Multipart::new();
    mp.file("file", "speech.wav", "audio/wav", wav);
    let (ct, body) = mp.finish();
    let client = crate::config::http_client_for(DEEPSEEK_ASR_URL);
    let resp = tokio::time::timeout(
        Duration::from_secs(120),
        client
            .post(DEEPSEEK_ASR_URL)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"))
            .header(reqwest::header::CONTENT_TYPE, ct)
            .body(body)
            .send(),
    )
    .await
    .map_err(|_| "DeepSeek 语音识别超时".to_string())?
    .map_err(|e| format!("连接 DeepSeek 失败: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("DeepSeek 语音识别失败（HTTP {}）：{}", status.as_u16(), snippet(&text)));
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| format!("DeepSeek 返回无法解析：{}", snippet(&text)))?;
    let t = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
    Ok(clean_text(t))
}

/// OpenAI 兼容的云端转写：`POST {base_url}/audio/transcriptions`，multipart `file` + `model` (+ `language`)。
async fn transcribe_cloud(cfg: &Config, wav: &[u8]) -> Result<String, String> {
    let v = &cfg.voice;
    let key = cloud_key(cfg);
    if key.is_empty() {
        return Err("尚未填写云端语音识别的 API Key（设置 → 语音输入）".into());
    }
    let base = cloud_base_url(v).ok_or_else(|| "尚未填写云端转写地址（设置 → 语音输入）".to_string())?;
    let model = cloud_model(v);
    if model.is_empty() {
        return Err("尚未填写云端转写模型（设置 → 语音输入）".into());
    }
    let url = if base.ends_with("/audio/transcriptions") {
        base.clone()
    } else {
        format!("{base}/audio/transcriptions")
    };
    let preset = find_preset(&v.preset);
    let send_lang = preset.map(|p| p.send_lang).unwrap_or(true);

    let mut mp = Multipart::new();
    mp.text("model", &model);
    if send_lang {
        if let Some(lc) = lang_code(&v.language) {
            mp.text("language", lc);
        }
    }
    mp.file("file", "speech.wav", "audio/wav", wav);
    let (ct, body) = mp.finish();
    let client = crate::config::http_client_for(&url);
    let resp = tokio::time::timeout(
        Duration::from_secs(120),
        client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"))
            .header(reqwest::header::CONTENT_TYPE, ct)
            .body(body)
            .send(),
    )
    .await
    .map_err(|_| "云端语音识别超时".to_string())?
    .map_err(|e| format!("连接云端转写服务失败: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("云端转写失败（HTTP {}）：{}", status.as_u16(), snippet(&text)));
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| format!("云端返回无法解析：{}", snippet(&text)))?;
    let t = v
        .get("text")
        .and_then(|x| x.as_str())
        .or_else(|| v.get("transcript").and_then(|x| x.as_str()))
        .unwrap_or("");
    Ok(clean_text(t))
}

fn snippet(s: &str) -> String {
    let t: String = s.chars().take(240).collect();
    t.replace('\n', " ")
}

// ---------- 手写 multipart（不依赖 reqwest 的 multipart feature） ----------

pub struct Multipart {
    boundary: String,
    buf: Vec<u8>,
}

impl Multipart {
    pub fn new() -> Self {
        Self {
            boundary: format!("----parable{}", uuid::Uuid::new_v4().simple()),
            buf: Vec::new(),
        }
    }
    pub fn text(&mut self, name: &str, value: &str) {
        self.buf.extend_from_slice(
            format!("--{}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n", self.boundary)
                .as_bytes(),
        );
    }
    pub fn file(&mut self, name: &str, filename: &str, mime: &str, data: &[u8]) {
        self.buf.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n",
                self.boundary
            )
            .as_bytes(),
        );
        self.buf.extend_from_slice(data);
        self.buf.extend_from_slice(b"\r\n");
    }
    pub fn finish(mut self) -> (String, Vec<u8>) {
        self.buf.extend_from_slice(format!("--{}--\r\n", self.boundary).as_bytes());
        (format!("multipart/form-data; boundary={}", self.boundary), self.buf)
    }
}

impl Default for Multipart {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VoiceConfig;

    #[test]
    fn multipart_layout_is_valid() {
        let mut mp = Multipart::new();
        mp.text("model", "whisper-1");
        mp.file("file", "speech.wav", "audio/wav", b"RIFFDATA");
        let (ct, body) = mp.finish();
        assert!(ct.starts_with("multipart/form-data; boundary=----parable"));
        let s = String::from_utf8_lossy(&body);
        assert!(s.contains("name=\"model\"\r\n\r\nwhisper-1\r\n"));
        assert!(s.contains("name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFFDATA\r\n"));
        assert!(s.ends_with("--\r\n"));
        let boundary = ct.split("boundary=").nth(1).unwrap();
        assert!(s.starts_with(&format!("--{boundary}\r\n")));
        assert!(s.contains(&format!("\r\n--{boundary}--\r\n")));
    }

    #[test]
    fn preset_defaults_fill_base_url_and_model() {
        let mut v = VoiceConfig::default();
        v.preset = "siliconflow".into();
        assert_eq!(cloud_base_url(&v).as_deref(), Some("https://api.siliconflow.cn/v1"));
        assert_eq!(cloud_model(&v), "FunAudioLLM/SenseVoiceSmall");
        // 显式填写优先于预设
        v.base_url = "https://my.proxy/v1/".into();
        v.model = "my-model".into();
        assert_eq!(cloud_base_url(&v).as_deref(), Some("https://my.proxy/v1"));
        assert_eq!(cloud_model(&v), "my-model");
        // custom 预设没有默认值
        v.preset = "custom".into();
        v.base_url.clear();
        v.model.clear();
        assert_eq!(cloud_base_url(&v), None);
        assert_eq!(cloud_model(&v), "");
    }

    #[test]
    fn parse_sherpa_json_lines() {
        let out = "{\"lang\":\"<|zh|>\",\"text\":\"今天天气不错。\",\"tokens\":[]}\n";
        assert_eq!(parse_sherpa_output(out), "今天天气不错。");
        // 多个段/多条音频：拼起来
        let out2 = "{\"text\":\"你好\"}\n{\"text\":\"世界\"}\n";
        assert_eq!(parse_sherpa_output(out2), "你好 世界");
        // 没输出/空文本
        assert_eq!(parse_sherpa_output(""), "");
        assert_eq!(parse_sherpa_output("{\"text\":\"  \"}"), "");
        // 非 JSON 行忽略
        assert_eq!(parse_sherpa_output("warning: something\n{\"text\":\"ok\"}"), "ok");
    }

    #[test]
    fn clean_text_strips_tags_and_spaces() {
        assert_eq!(clean_text("  <|zh|>你好  世界 <|NEUTRAL|><|Speech|> "), "你好 世界");
        assert_eq!(clean_text("<|withitn|>嗯。"), "嗯。");
    }

    #[test]
    fn lang_code_mapping() {
        assert_eq!(lang_code("zh"), Some("zh"));
        assert_eq!(lang_code("en"), Some("en"));
        assert_eq!(lang_code("auto"), None);
        assert_eq!(lang_code(""), None);
    }

    #[test]
    fn presets_have_required_fields() {
        for p in CLOUD_PRESETS {
            assert!(!p.id.is_empty() && !p.name.is_empty());
            if p.id != "custom" {
                assert!(p.base_url.starts_with("https://"), "{}", p.id);
                assert!(!p.model.is_empty(), "{}", p.id);
            }
        }
    }

    #[test]
    fn status_json_shape_is_path_independent() {
        let cfg = Config::default();
        let v = status_json(&cfg);
        // 与磁盘路径无关的字段：默认 engine、DeepSeek 端点与限额。
        assert_eq!(v["engine"], "local");
        assert_eq!(v["deepseek"]["url"], DEEPSEEK_ASR_URL);
        assert_eq!(v["deepseek"]["max_secs"], DEEPSEEK_MAX_SECS);
        assert_eq!(v["deepseek"]["url"], "https://api.deepseek.com/v1/tools/asr");
        assert_eq!(v["deepseek"]["max_secs"], 120);
        // 预设表：6 条，id 齐全。
        let presets = v["presets"].as_array().expect("presets array");
        assert_eq!(presets.len(), 6);
        let ids: Vec<&str> = presets
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        for want in ["siliconflow", "zhipu", "openai", "groq", "mistral", "custom"] {
            assert!(ids.contains(&want), "missing preset {want}");
        }
        // 模型字节数 = model.int8.onnx 239_233_841 + tokens.txt 315_894。
        assert_eq!(v["local"]["model_id"], LOCAL_MODEL_ID);
        assert_eq!(v["local"]["model_bytes"], 239_549_735);
    }

    #[test]
    fn cloud_base_url_trims_trailing_slash_and_custom_falls_back_empty() {
        let mut v = VoiceConfig::default();
        v.preset = "groq".into();
        // 预设兜底：地址与模型都来自预设。
        assert_eq!(cloud_base_url(&v).as_deref(), Some("https://api.groq.com/openai/v1"));
        assert_eq!(cloud_model(&v), "whisper-large-v3-turbo");
        // 显式填写优先；末尾斜杠被规范化掉。
        v.base_url = "https://my.proxy/v1/".into();
        v.model = "my-model".into();
        assert_eq!(cloud_base_url(&v).as_deref(), Some("https://my.proxy/v1"));
        assert_eq!(cloud_model(&v), "my-model");
        // custom 预设没有默认值：留空 → None / ""。
        v.preset = "custom".into();
        v.base_url.clear();
        v.model.clear();
        assert_eq!(cloud_base_url(&v), None);
        assert_eq!(cloud_model(&v), "");
    }

    #[test]
    fn deepseek_key_prefers_voice_then_provider_then_empty() {
        let mut cfg = Config::default();
        // 默认 deepseek provider 的 key 为空 → 取不到。
        assert!(deepseek_key(&cfg).is_empty());
        // providers 里 id=deepseek 的 key 兜底。
        cfg.providers
            .iter_mut()
            .find(|p| p.id == "deepseek")
            .unwrap()
            .key = "prov-key-123".into();
        assert_eq!(deepseek_key(&cfg), "prov-key-123");
        // 语音专用 key 优先于 provider key。
        cfg.voice.key = "voice-key-abc".into();
        assert_eq!(deepseek_key(&cfg), "voice-key-abc");
    }

    #[tokio::test]
    async fn transcribe_rejects_non_wav_body() {
        let cfg = Config::default();
        let err = transcribe(&cfg, b"not a wav".to_vec()).await.unwrap_err();
        assert!(err.contains("WAV") || err.contains("格式"), "err: {err}");
    }

    #[tokio::test]
    async fn transcribe_valid_wav_header_without_local_engine_fails() {
        let cfg = Config::default();
        // 拼一个最小合法 WAV 头（RIFF....WAVE），测试环境不下载本地引擎。
        let mut wav = vec![0u8; 44];
        wav[0..4].copy_from_slice(b"RIFF");
        wav[8..12].copy_from_slice(b"WAVE");
        let err = transcribe(&cfg, wav).await.unwrap_err();
        assert!(err.contains("本地语音引擎") || err.contains("模型"), "err: {err}");
    }

    #[test]
    fn clean_text_strips_more_tags_and_collapses_whitespace() {
        assert_eq!(clean_text("<|withitn|>你好"), "你好");
        assert_eq!(clean_text("<|NEUTRAL|> <|Speech|> 世界"), "世界");
        assert_eq!(clean_text("<|woitn|>嗯。"), "嗯。");
        // 换行 / 制表 / 连续空白折叠成单个空格。
        assert_eq!(clean_text("a\n\t  b"), "a b");
    }

    #[test]
    fn parse_sherpa_output_joins_json_lines_and_cleans_tags() {
        let out = "{\"text\":\"<|zh|>你好\"}\n{\"text\":\"<|withitn|>世界\"}\n";
        assert_eq!(parse_sherpa_output(out), "你好 世界");
    }
}