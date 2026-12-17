//! 生成接管指示器的「四边彩虹流光」视频素材（离线烘焙，产物已提交进仓库）。
//!
//! 以前 /overlay 页用 4 条 CSS 渐变条带 + mask + filter:blur + 无限
//! background-position 动画在 WebView2 里实时渲染，空转就能把 GPU 吃满。
//! 现在改成两段预渲染好的透明 WebM 条带（横向 / 纵向），页面只负责按视口
//! 尺寸拉伸摆放 `<video>`，不同分辨率/宽高比都能贴边适配（见 server.rs 的
//! overlay_page）。
//!
//! 重新生成：
//!   cargo run -p harness --release --example gen_overlay_glow
//!
//! 产物（写到 crates/harness/assets/）：
//!   overlay-glow-h.webm  顶部条带：彩虹沿水平方向流动、向下衰减到透明
//!   overlay-glow-v.webm  左侧条带：彩虹沿垂直方向流动、向右衰减到透明
//! 底部/右侧由页面把同一段视频镜像翻转（scaleY(-1) / scaleX(-1)）复用。
//!
//! 视觉参数对齐原 CSS：条带高 17vmin（含 2vmin 屏外 overscan，掩码按原
//! linear-gradient 的 0/22/48/72/100% 停靠点衰减），模糊半径 1.1vmin，
//! 整体不透明度 0.72（四角重叠处略亮，贴近原来「组内合成再乘 0.75」的观感），
//! 横向/纵向统一用 8s 一个循环（首尾同色 + 位移恰好一个彩虹周期 → 无缝）。

use std::io::Write;
use std::process::{Command, Stdio};

/// 一个循环的时长（秒）。
const PERIOD_SECS: f64 = 8.0;
const FPS: u32 = 24;
/// 条带分辨率（宽/高）——软渐变 + 页面拉伸，不需要更大。
const LONG: usize = 1280;
const THICK: usize = 160;
/// 模糊半径 1.1vmin，条带对应 17vmin。
const BLUR_VMIN: f64 = 1.1;
const BAND_VMIN: f64 = 17.0;
/// 条纹整体不透明度（原来是 .glow{opacity:.75}，四角重叠是按组合成；这里
/// 每段视频自带上限，稍降一点让重叠角不至于过曝）。
const GROUP_OPACITY: f64 = 0.72;

/// 9 个停靠点的彩虹色（#ff4d4d,#ff9d2e,#ffe14d,#6fe86f,#4dd7ff,#5b7cff,#b55cff,#ff4dd2,#ff4d4d）。
const STOPS: [[f64; 3]; 9] = [
    [255.0, 77.0, 77.0],
    [255.0, 157.0, 46.0],
    [255.0, 225.0, 77.0],
    [111.0, 232.0, 111.0],
    [77.0, 215.0, 255.0],
    [91.0, 124.0, 255.0],
    [181.0, 92.0, 255.0],
    [255.0, 77.0, 210.0],
    [255.0, 77.0, 77.0],
];

/// 掩码停靠点（对应原 linear-gradient(#fff 0%, .72 22%, .4 48%, .15 72%, transparent 100%)）。
const MASK_STOPS: [(f64, f64); 5] = [(0.0, 1.0), (0.22, 0.72), (0.48, 0.40), (0.72, 0.15), (1.0, 0.0)];

fn rainbow(t: f64) -> [f64; 3] {
    let t = t.rem_euclid(1.0);
    let pos = t * 8.0;
    let i = (pos.floor() as usize).min(7);
    let f = pos - pos.floor();
    let a = STOPS[i];
    let b = STOPS[i + 1];
    [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f]
}

fn mask_at(f: f64) -> f64 {
    let f = f.clamp(0.0, 1.0);
    for w in MASK_STOPS.windows(2) {
        let (p0, a0) = w[0];
        let (p1, a1) = w[1];
        if f <= p1 {
            let k = if p1 > p0 { (f - p0) / (p1 - p0) } else { 0.0 };
            return a0 + (a1 - a0) * k.clamp(0.0, 1.0);
        }
    }
    MASK_STOPS[MASK_STOPS.len() - 1].1
}

/// 一维高斯模糊。`outside_zero=true` 时界外按透明（0）处理（掩码方向），
/// 否则按边界复制（颜色方向，避免条带两端发暗）。
fn blur_1d(src: &[f64], sigma: f64, outside_zero: bool) -> Vec<f64> {
    let n = src.len();
    let radius = (sigma * 3.0).ceil() as isize;
    let mut kernel: Vec<f64> = (0..=radius)
        .map(|d| (-(d as f64) * (d as f64) / (2.0 * sigma * sigma)).exp())
        .collect();
    let norm: f64 = kernel[0] + 2.0 * kernel[1..].iter().sum::<f64>();
    for k in kernel.iter_mut() {
        *k /= norm;
    }
    let mut out = vec![0.0; n];
    for i in 0..n {
        let mut acc = src[i] * kernel[0];
        for d in 1..=radius {
            let w = kernel[d as usize];
            let l = i as isize - d;
            let r = i as isize + d;
            let lv = if l >= 0 { src[l as usize] } else if outside_zero { 0.0 } else { src[0] };
            let rv = if r < n as isize { src[r as usize] } else if outside_zero { 0.0 } else { src[n - 1] };
            acc += (lv + rv) * w;
        }
        out[i] = acc;
    }
    out
}

/// 生成一段条带：`horizontal=true` 时宽 LONG 高 THICK（彩虹沿 x 流动、
/// alpha 沿 y 衰减）；否则旋转 90°（宽 THICK 高 LONG）。
fn render_strip(horizontal: bool) -> Vec<u8> {
    let (w, h) = if horizontal { (LONG, THICK) } else { (THICK, LONG) };
    let frames = (PERIOD_SECS * FPS as f64).round() as usize;
    let sigma = BLUR_VMIN / BAND_VMIN * THICK as f64;
    let mut raw: Vec<u8> = Vec::with_capacity(w * h * 4 * frames);
    for k in 0..frames {
        let phase = k as f64 / frames as f64;
        // 沿「流动轴」的每个像素：颜色 = 彩虹(周期 2 条带长)，再按模糊半径平滑
        let along_len = if horizontal { w } else { h };
        let mut c = vec![[0.0f64; 3]; along_len];
        for i in 0..along_len {
            // 原 CSS：背景图宽 200%，位移一个图宽（2 条带宽）循环 → 任一时刻
            // 条带内只看到半个彩虹周期，颜色随 time 平移。
            c[i] = rainbow((i as f64 / along_len as f64) * 0.5 + phase);
        }
        for ch in 0..3 {
            let line: Vec<f64> = c.iter().map(|p| p[ch]).collect();
            let blurred = blur_1d(&line, sigma, false);
            for i in 0..along_len {
                c[i][ch] = blurred[i];
            }
        }
        // 沿「衰减轴」：掩码 + 模糊 + 整体不透明度
        let mut a: Vec<f64> = (0..THICK)
            .map(|j| mask_at((j as f64 + 0.5) / THICK as f64))
            .collect();
        let ab = blur_1d(&a, sigma, true);
        for j in 0..THICK {
            a[j] = (ab[j] * GROUP_OPACITY).clamp(0.0, 1.0);
        }
        // 写像素（预乘前的直通 RGBA：RGB 是模糊后的颜色，A 是掩码 × 透明度）
        if horizontal {
            for y in 0..h {
                for x in 0..w {
                    raw.push(c[x][0].round().clamp(0.0, 255.0) as u8);
                    raw.push(c[x][1].round().clamp(0.0, 255.0) as u8);
                    raw.push(c[x][2].round().clamp(0.0, 255.0) as u8);
                    raw.push((a[y] * 255.0).round().clamp(0.0, 255.0) as u8);
                }
            }
        } else {
            for y in 0..h {
                for x in 0..w {
                    raw.push(c[y][0].round().clamp(0.0, 255.0) as u8);
                    raw.push(c[y][1].round().clamp(0.0, 255.0) as u8);
                    raw.push(c[y][2].round().clamp(0.0, 255.0) as u8);
                    raw.push((a[x] * 255.0).round().clamp(0.0, 255.0) as u8);
                }
            }
        }
    }
    raw
}

fn encode(horizontal: bool, out_path: &std::path::Path) -> Result<(), String> {
    let (w, h) = if horizontal { (LONG, THICK) } else { (THICK, LONG) };
    let raw = render_strip(horizontal);
    let ffmpeg = std::env::var("FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string());
    let mut child = Command::new(&ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{w}x{h}"),
            "-r",
            &FPS.to_string(),
            "-i",
            "-",
            "-an",
            "-c:v",
            "libvpx-vp9",
            "-pix_fmt",
            "yuva420p",
            "-b:v",
            "0",
            "-crf",
            "26",
            "-g",
            "48",
            "-row-mt",
            "1",
            "-deadline",
            "good",
            "-cpu-used",
            "4",
            "-auto-alt-ref",
            "0",
            "-metadata:s:v:0",
            "alpha_mode=1",
        ])
        .arg(out_path)
        .stdin(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("启动 ffmpeg 失败（可用 FFMPEG 环境变量指定路径）: {e}"))?;
    child
        .stdin
        .take()
        .expect("stdin piped")
        .write_all(&raw)
        .map_err(|e| format!("写入 ffmpeg stdin 失败: {e}"))?;
    let status = child.wait().map_err(|e| format!("等待 ffmpeg 失败: {e}"))?;
    if !status.success() {
        return Err(format!("ffmpeg 退出码 {status}"));
    }
    Ok(())
}

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    std::fs::create_dir_all(&dir).expect("create assets dir");
    let jobs = [("overlay-glow-h.webm", true), ("overlay-glow-v.webm", false)];
    for (name, horizontal) in jobs {
        let path = dir.join(name);
        match encode(horizontal, &path) {
            Ok(()) => {
                let kb = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) / 1024;
                println!("wrote {} ({kb} KB)", path.display());
            }
            Err(e) => {
                eprintln!("生成 {name} 失败: {e}");
                std::process::exit(1);
            }
        }
    }
}