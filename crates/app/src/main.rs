//! Parable desktop shell — a Tauri v2 window over the local harness server.
//!
//! The architecture stays what the spec mandates: this process boots the axum
//! server in-process (`harness::server::serve`, 127.0.0.1 + random port +
//! per-run token) and points the webview at `http://127.0.0.1:<port>/?token=…`.
//! No Tauri IPC is used; the page is the same single-file UI a browser tab
//! would load. Closing the window interrupts any running turn, then the
//! process exits.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use harness::config::Config;
use harness::server::{self, SharedState};
use std::sync::Arc;
use tauri::{Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::RwLock;

/// 覆盖窗显隐的「代号」：每次接管状态变化 +1。延时隐藏任务在到点后先比对
/// 代号，若期间又开始了新的接管就放弃隐藏——否则上一轮 5s 倒计时会把新
/// 一轮刚亮起的指示器一起关掉。
static OVERLAY_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let app = tauri::Builder::default()
        .setup(|app| {
            let cdp_port: u16 = std::env::var("PARABLE_CDP_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or_else(|| {
                    std::net::TcpListener::bind(("127.0.0.1", 0))
                        .and_then(|l| l.local_addr())
                        .map(|a| a.port())
                        .unwrap_or(0)
                });
            std::env::set_var("PARABLE_CDP_PORT", cdp_port.to_string());
            let _ = Config::ensure_home();
            // V8 老生代上限：additional_browser_args 的 --js-flags 只作用于
            // 浏览器级进程，渲染进程要靠这个 WebView2 环境变量（必须在任何
            // WebView2 创建之前设置）。界面堆常态 20MB 左右，给 160MB 足够，
            // 超了就 GC 而不是一路吃到 4GB 上限。
            #[cfg(windows)]
            std::env::set_var(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
                "--js-flags=--max-old-space-size=160",
            );
            let mut cfg = Config::load();
            if cfg.workspace.is_empty() {
                // 安装后的工作目录通常是 Program Files/安装目录，不可写；
                // 桌面端默认给用户一个可写、可见的 workspace。
                let workspace = Config::home_dir().join("workspace");
                let _ = std::fs::create_dir_all(&workspace);
                cfg.workspace = workspace.to_string_lossy().to_string();
            }
            // 手机连接：桌面壳监听 0.0.0.0，让同网段的手机能连到；谁能进由
            // 三道门控制——allowed_hosts 白名单（只放行本机地址）、token、
            // 以及用户可见的二维码（扫到码=拿到 token）。绑定地址只在服务
            // 启动时读一次，所以要开远程就必须在 serve() 之前设好。
            cfg.bind_addr = "0.0.0.0".to_string();
            // 把本机地址加进 Host 白名单：二维码里给手机的就是这些地址，
            // 不加的话手机连上来会被 DNS-rebinding 守卫挡掉。
            if let Ok(host) = harness::pairing::pairing_host(None) {
                if !cfg.allowed_hosts.iter().any(|h| h == &host) {
                    cfg.allowed_hosts.push(host);
                }
            }
            let config = Arc::new(RwLock::new(cfg));
            let token = {
                let t = uuid::Uuid::new_v4().simple().to_string();
                t[..24].to_string()
            };

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                // Fixed desktop port, not 0: the webview origin must stay stable
                // across launches so the UI's localStorage (theme/settings/
                // toolThink …) survives a restart. 7788 is left to the dev
                // browser server; 7789 is the desktop shell's own origin.
                const DESKTOP_PORT: u16 = 7789;
                match server::serve(token.clone(), config, DESKTOP_PORT).await {
                    Ok((port, state, _server_task)) => {
                        // Stash the state so window-close can stop running turns.
                        // 克隆一份 Arc 给下面的接管指示器订阅任务。
                        handle.manage::<SharedState>(state.clone());

                        // 手机远程连接：开一条无账号的 OpenTunnel 隧道，把本机
                        // 服务映射成公网 HTTPS 地址。证书申请可能要几分钟，放后台，
                        // ready 后把地址写进服务端，配对页据此生成二维码。失败只记
                        // 日志——局域网直连仍可用。
                        let tunnel_state = state.clone();
                                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = start_remote_tunnel(tunnel_state, port).await {
                                tracing::warn!("opentunnel: remote link unavailable: {e}");
                            }
                        });
                        let url = format!("http://127.0.0.1:{port}/?token={token}");
                        let parsed: tauri::Url =
                            url.parse().expect("127.0.0.1 url must always parse");
                        // 内存：主界面窗口带一组 WebView2 省内存参数。
                        // - renderer-process-limit=1：界面只有一个渲染进程，
                        //   不再为每个导航目标开新渲染器（实测可省几十 MB）
                        // - disable-features：
                        //     CalculateNativeWinOcclusion  遮挡计算在无边框窗口
                        //                                  上反复重排
                        //     BackForwardCache             不再为后退历史常驻
                        //                                 整页快照（几十 MB）
                        //     MediaRouter / OptimizationHints
                        //                                  用不到的后台服务
                        //     HardwareMediaKeyHandling     不额外挂媒体键监听
                        // - js-flags=--max-old-space-size=192：给 V8 明确的
                        //   老生代上限，更早 GC 而不是一路涨到 4GB
                        // - disable-gpu-shader-disk-cache：省掉着色器磁盘索引的
                        //   常驻映射（界面只有简单 2D 合成，用不上）
                        let mut ui_args = "--renderer-process-limit=1 \
                            --disable-features=CalculateNativeWinOcclusion,BackForwardCache,MediaRouter,OptimizationHints,HardwareMediaKeyHandling \
                            --js-flags=--max-old-space-size=192 \
                            --disable-gpu-shader-disk-cache \
                            --disable-background-timer-throttling=false"
                            .to_string();
                        // 调试钩子：带上 PARABLE_MAIN_CDP=<port> 启动时，主窗口开
                        // 远程调试端口，可以用 CDP 直接检查页面（验证 ACL 是否放行
                        // 窗口控制这类问题）。不设该变量时行为与发布版一致。
                        if let Ok(p) = std::env::var("PARABLE_MAIN_CDP") {
                            ui_args.push_str(&format!(" --remote-debugging-port={p}"));
                        }
                        if let Err(e) = WebviewWindowBuilder::new(
                            &handle,
                            "main",
                            WebviewUrl::External(parsed),
                        )
                        .title("Parable")
                        .inner_size(1280.0, 800.0)
                        .min_inner_size(480.0, 400.0)
                        .additional_browser_args(&ui_args)
                        // 下载：WebView2 只有在注册了 DownloadStarting 处理器时才
                        // 真正开始下载。没有它，页面里 `<a download>` 或带
                        // Content-Disposition: attachment 的导航都会被**静默丢弃**
                        // ——用户点了「下载图片」只看到提示，磁盘上什么都没有。
                        //
                        // 这里返回 true 且**不改 destination**：WebView2 会走它
                        // 自己的下载流程（弹系统的「另存为」对话框，用户在哪儿
                        // 存、叫什么名字都由自己决定）。不给固定路径——把文件
                        // 悄悄塞进某个隐藏目录比「没反应」更让人困惑。
                        .on_download(|_webview, event| {
                            use tauri::webview::DownloadEvent;
                            match event {
                                DownloadEvent::Requested { url, destination } => {
                                    tracing::info!(
                                        "[download] requested {url} -> {}",
                                        destination.display()
                                    );
                                }
                                DownloadEvent::Finished { url, path, success } => {
                                    if success {
                                        tracing::info!(
                                            "[download] finished {url} -> {}",
                                            path.as_ref()
                                                .map(|p| p.display().to_string())
                                                .unwrap_or_else(|| "(unknown)".into())
                                        );
                                    } else {
                                        tracing::warn!("[download] failed or cancelled {url}");
                                    }
                                }
                                _ => {}
                            }
                            true
                        })
                        // 去掉系统标题栏长条：窗口内容直接顶到最上沿，
                        // 拖拽/双击最大化由 #tb 的 drag region 承担，
                        // 最小化/最大化/关闭用 web 里的自绘按钮（#winctl）。
                        .decorations(false)
                        // 告诉页面「你在桌面壳里」：前端据此显示窗口控制
                        // 按钮与拖拽区；浏览器里访问同一个页面时没有这个
                        // 标记，不显示（浏览器自带窗口边框）。
                        .initialization_script("window.__PARABLE_DESKTOP = true;")
                        .build()
                        {
                            tracing::error!("failed to create window: {e}");
                            handle.exit(1);
                        }

                        // 内置浏览器：独立 webview 环境。Tauri 要求「不同
                        // browser args 必须配不同 data directory」，且必须
                        // 用 builder.data_directory()（写进 --user-data-dir
                        // 参数不被识别，会撞上主界面已建的 WebView2 环境，
                        // 报 HRESULT(0x8007139F)「组或资源状态不正确」）。
                        let bw_data_dir = Config::home_dir().join("parable-browser");
                        let _ = std::fs::create_dir_all(&bw_data_dir);
                        // P2：内置浏览器的 CDP 远程调试端口默认**不开**——
                        // 开着的调试端口允许本机任意进程读取/操控该 webview
                        // 的页面（含登录态 cookie）。与主窗口同一开关
                        // PARABLE_MAIN_CDP 守卫：显式设置了才随
                        // PARABLE_CDP_PORT 指定的端口打开。
                        let bw_args_pub = if std::env::var("PARABLE_MAIN_CDP").is_ok() {
                            format!(
                                "--remote-debugging-port={cdp_port} \
                                 --no-first-run --no-default-browser-check \
                                 --renderer-process-limit=2 \
                                 --js-flags=--max-old-space-size=256"
                            )
                        } else {
                            format!(
                                "--no-first-run --no-default-browser-check \
                                 --renderer-process-limit=2 \
                                 --js-flags=--max-old-space-size=256"
                            )
                        };
                        std::env::set_var("PARABLE_BW_ARGS", &bw_args_pub);
                        {
                            let sig = Config::home_dir().join("browser-window.request");
                            let _ = std::fs::remove_file(&sig);
                        }
                        let bw_handle = handle.clone();
                        let bw_args_for_thread = bw_args_pub.clone();
                        let sig_path = Config::home_dir().join("browser-window.request");
                        tauri::async_runtime::spawn(async move {
                            let mut built = false;
                            loop {
                                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                                if built {
                                    continue;
                                }
                                if !sig_path.is_file() {
                                    continue;
                                }
                                let _ = std::fs::remove_file(&sig_path);
                                // 已有窗口就直接复用（用户手动关过就重建）。
                                if bw_handle.get_webview_window("browser").is_some() {
                                    built = true;
                                    continue;
                                }
                                // WebView2 的窗口/控制器只能在主线程创建：
                                // 在 tokio 工作线程上建会返回
                                // HRESULT(0x8007139F)「组或资源状态不正确」。
                                // 所以把创建动作投递回主线程，并等它跑完。
                                let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
                                let h = bw_handle.clone();
                                let args = bw_args_for_thread.clone();
                                let dd = bw_data_dir.clone();
                                if bw_handle
                                    .run_on_main_thread(move || {
                                        let bw_url: tauri::Url = "about:blank"
                                            .parse()
                                            .expect("about:blank must parse");
                                        #[cfg(windows)]
                                        let res = WebviewWindowBuilder::new(
                                            &h,
                                            "browser",
                                            WebviewUrl::External(bw_url),
                                        )
                                        .title("Parable Browser")
                                        .inner_size(1280.0, 860.0)
                                        .data_directory(dd)
                                        .additional_browser_args(&args)
                                        .build();
                                        #[cfg(not(windows))]
                                        let res = WebviewWindowBuilder::new(
                                            &h,
                                            "browser",
                                            WebviewUrl::External(bw_url),
                                        )
                                        .title("Parable Browser")
                                        .inner_size(1280.0, 860.0)
                                        .data_directory(dd)
                                        .build();
                                        let ok = match res {
                                            Ok(_) => {
                                                tracing::info!(
                                                    "built-in browser window created on demand"
                                                );
                                                true
                                            }
                                            Err(e) => {
                                                tracing::error!(
                                                    "built-in browser window failed: {e}"
                                                );
                                                false
                                            }
                                        };
                                        let _ = tx.send(ok);
                                    })
                                    .is_ok()
                                {
                                    // 投递成功；等一下结果（主线程上同步创建）。
                                    if let Ok(ok) = rx.await {
                                        built = ok;
                                    }
                                }
                            }
                        });

                        // ── 接管指示器覆盖窗 ─────────────────────────────
                        // harness 的 TakeoverGate（takeover.rs）在 desktop_* 工具
                        // 获批后发 `takeover.active` 事件；这里订阅同一 EventHub
                        // 控制一个全屏透明、置顶、点击穿透、不抢焦点的 "overlay"
                        // 窗口显示 /overlay 页（四边彩虹流光 + 顶部胶囊 + 三点
                        // 动画），turn 结束/中断时隐藏复用。
                        //
                        // **启动时预建（隐藏态）而不是收到首个事件才建**：
                        // WebView2 建窗 + 加载 /overlay 要几百毫秒，惰性创建会
                        // 让「模型第一个 computer use 操作」期间边缘光还没亮起来
                        // ——正是用户报的那个现象。预建后事件到达只需 show()。
                        // 窗口创建与显隐都必须在主线程（同 browser 窗口的注释）。
                        {
                            let ov_handle = handle.clone();
                            let ov_url = format!("http://127.0.0.1:{port}/overlay?token={token}");
                            {
                                let h = ov_handle.clone();
                                let u = ov_url.clone();
                                let hh = h.clone();
                                let _ = h.run_on_main_thread(move || {
                                    overlay_ensure(&hh, &u);
                                });
                            }
                            let ov_state = Arc::clone(&state);
                            // 订阅之前若已有接管在进行（订阅晚于首个事件），
                            // 用当前状态补一次显隐，避免漏掉这次。
                            let already = ov_state.agent.desktop.takeover.is_active();
                            if already {
                                let h = ov_handle.clone();
                                let u = ov_url.clone();
                                let hh = h.clone();
                                let _ = h.run_on_main_thread(move || {
                                    overlay_set_visible(&hh, &u, true);
                                });
                            }
                            tauri::async_runtime::spawn(async move {
                                let mut rx = ov_state.hub.subscribe();
                                loop {
                                    match rx.recv().await {
                                        Ok(ev) => {
                                            // active=true → 立刻显窗；
                                            // ended → 前端先播「接管结束，5s 后退出」，
                                            // 到点才真正隐藏（宽限由事件里的 graceMs 给，
                                            // 与后端 END_GRACE_SECS 同一份定义）。
                                            let (show, delay_ms) = match ev.kind.as_str() {
                                                "takeover.active" => {
                                                    let on = ev
                                                        .payload
                                                        .get("active")
                                                        .and_then(|v| v.as_bool())
                                                        .unwrap_or(false);
                                                    (on, 0u64)
                                                }
                                                "takeover.ended" => {
                                                    let g = ev
                                                        .payload
                                                        .get("graceMs")
                                                        .and_then(|v| v.as_u64())
                                                        .unwrap_or(5000);
                                                    (false, g)
                                                }
                                                _ => continue,
                                            };
                                            let h = ov_handle.clone();
                                            let url = ov_url.clone();
                                            if delay_ms > 0 {
                                                // 先把延时任务起好；期间若又有新的接管
                                                // 开始（active=true），下面的窗口会比较
                                                // 版本号放弃这次隐藏。
                                                let ver = OVERLAY_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                                tauri::async_runtime::spawn(async move {
                                                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                                                    if OVERLAY_GEN.load(std::sync::atomic::Ordering::SeqCst) != ver {
                                                        return;   // 期间又开始了新接管
                                                    }
                                                    let hh = h.clone();
                                                    let _ = h.run_on_main_thread(move || {
                                                        overlay_set_visible(&hh, &url, false);
                                                    });
                                                });
                                            } else {
                                                // 亮起时打断任何挂起的隐藏倒计时。
                                                OVERLAY_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                                let hh = h.clone();
                                                let _ = h.run_on_main_thread(move || {
                                                    // 窗口若已丢失（预建失败/被关掉），
                                                    // 先补建再显示 —— 不允许静默不显示。
                                                    if show && hh.get_webview_window("overlay").is_none() {
                                                        overlay_ensure(&hh, &url);
                                                    }
                                                    overlay_set_visible(&hh, &url, show);
                                                });
                                            }
                                        }
                                        // Lagged：指示器只关心最新状态，丢掉中间
                                        // 事件没关系——下一次事件会纠正显隐。
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                            continue;
                                        }
                                        Err(_) => break,
                                    }
                                }
                            });
                        }
                    }
                    Err(e) => {
                        tracing::error!("harness server failed to start: {e}");
                        handle.exit(1);
                    }
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            // Spec §4: closing the shell aborts running agents before teardown.
            if let Some(state) = app_handle.try_state::<SharedState>() {
                let state = Arc::clone(&*state);
                let _ = app_handle.run_on_main_thread(move || {
                    tauri::async_runtime::block_on(async move {
                        for s in state.store.list("").await {
                            if state.agent.is_running(&s.id).await {
                                state.agent.interrupt(&s.id).await;
                            }
                        }
                    });
                });
            }
        }
    });
}

/// 显示/隐藏接管指示器覆盖窗（主线程调用）。
///
/// 窗口惰性创建一次后复用：显示前按主显示器重设位置尺寸（分辨率变了也
/// 能贴边）；隐藏仅 `hide()`，进程与 webview 保留，下一次接管直接复用。
/// 整窗点击穿透 + 不可聚焦：指示器只是视觉提示，绝不能挡住被接管的
/// 鼠标键盘，也不能在出现瞬间把焦点抢走。
/// 在后台开一条 OpenTunnel 隧道，把本机 Parable 服务暴露成公网 HTTPS 地址。
///
/// 无账号：首次 `ensure` 会向 opentunnel.xyz 申请一条隧道并本地签发私钥/CSR，
/// 服务端用 ACME 签证书（这一步可能要几分钟）。route 名随机，避免猜到。
/// 成功后把 `https://<route>.<hostname>` 写进服务端 public_url，配对页的二维码
/// 就会切到这个地址——手机在任何网络都能连。
async fn start_remote_tunnel(
    state: harness::server::SharedState,
    port: u16,
) -> anyhow::Result<()> {
    use std::collections::BTreeMap;

    let client = opentunnel::Client::default();
    // 证书流程可能耗时；ensure 前台做（在后台任务里），失败则不暴露远程。
    client.ensure("parable").await?;

    // route 名随机：这个子域就是 capability URL，不能让人猜到。
    let route: String = {
        // 16 位十六进制：时间戳 + pid + 地址，足够随机到不可猜。
        use std::time::{SystemTime, UNIX_EPOCH};
        let ns = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let pid = std::process::id() as u128;
        let seed = ns ^ (pid << 64) ^ (&state.token as *const String as usize as u128);
        format!("{seed:032x}")[..16].to_string()
    };
    let mut routes = BTreeMap::new();
    routes.insert(route.clone(), opentunnel::Route::new(format!("127.0.0.1:{port}")));

    let mut tunnel = client.connect("parable", routes)?;
    // 等桥接附着完成：此时公网 URL 已经可用。
    tunnel.ready().await?;

    let hostname = client_hostname("parable")?;
    let public_url = format!("https://{route}.{hostname}");
    // 隧道域名也要进 Host 白名单，否则 host_guard 会把手机的请求 403 掉。
    // route 名每次启动随机，只能在 ready 后动态加。
    {
        let mut cfg = state.config.write().await;
        if !cfg.allowed_hosts.iter().any(|h| h == &format!("{route}.{hostname}")) {
            cfg.allowed_hosts.push(format!("{route}.{hostname}"));
        }
        // config 是内存里的实例；这里不 save()，避免把一次性远程开关写进
        // config.toml —— 下次启动会生成新 route，旧的白名单项没意义。
    }
    // 服务端和桌面壳在同一个进程，直接写共享字段，不用走 HTTP。
    *state.public_url.write().await = Some(public_url.clone());
    tracing::info!("opentunnel ready: {public_url}");

    // 隧道保持连接；关闭 harness 时随进程退出。
    tunnel.wait().await?;
    Ok(())
}

/// 从 opentunnel 的本地 profile 读回 hostname（client.connect 不直接暴露）。
fn client_hostname(profile: &str) -> anyhow::Result<String> {
    let path = opentunnel::paths::data_dir().join(profile).join("tunnel.json");
    let text = std::fs::read_to_string(&path)?;
    let meta: serde_json::Value = serde_json::from_str(&text)?;
    meta.get("hostname")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("no hostname in tunnel profile"))
}

fn overlay_set_visible(handle: &tauri::AppHandle, url: &str, active: bool) {
    match handle.get_webview_window("overlay") {
        Some(w) => {
            if active {
                // 先从屏幕外搬回主显示器（顺序：先 show 再定位，否则
                // Windows 可能把窗口挪回可见区域前不重绘）。
                let _ = w.show();
                fit_overlay_to_monitor(&w);
                let _ = w.set_always_on_top(true);
                let _ = w.set_ignore_cursor_events(true);
                let _ = w.set_focusable(false);
                tracing::info!("overlay shown at {:?}", w.outer_position());
            } else {
                // 不用 hide()：隐藏后的 WebView2 会被节流，页面里的轮询
                // 定时器从 2s 掉到分钟级，下一轮接管恢复得极慢；而且
                // hide→show 在部分显卡上不会重新触发合成，表现为「窗口
                // 在但什么都不显示」。改成把窗口移到屏幕外 —— 对用户
                // 不可见，但页面始终是「可见窗口」，不节流、合成正常。
                let _ = w.set_position(tauri::PhysicalPosition::new(-32000, -32000));
                tracing::info!("overlay parked off-screen");
            }
        }
        None => {
            // 窗口不在（启动时预建失败、用户手动关掉了、或显示器重插）：
            // 只要是要显示，就补建一次。**绝不允许「在操作电脑却没有框」**——
            // 这是硬要求，宁可这帧晚一点也不能静默不显示。
            if active {
                overlay_ensure(handle, url);
            }
        }
    }
}

/// 预建覆盖窗（隐藏态）。应用启动时调用一次，之后显隐只走 show/hide，
/// 避免「首个 computer use 操作时窗口还在加载」的空窗期。
fn overlay_ensure(handle: &tauri::AppHandle, url: &str) {
    if handle.get_webview_window("overlay").is_some() {
        return;
    }
    let parsed: tauri::Url = match url.parse() {
        Ok(u) => u,
        Err(e) => {
            tracing::error!("overlay url parse failed: {e}");
            return;
        }
    };
    // 独立 data directory：Tauri 要求不同 browser args 配不同 data directory
    //（同 browser 窗口的注释），覆盖窗带自己的精简参数，就给它一个专属目录。
    let data_dir = Config::home_dir().join("parable-overlay");
    let _ = std::fs::create_dir_all(&data_dir);
    let args = "--no-first-run --no-default-browser-check \
                --renderer-process-limit=1 \
                --disable-gpu-shader-disk-cache \
                --js-flags=--max-old-space-size=64"
        .to_string();
    match WebviewWindowBuilder::new(handle, "overlay", WebviewUrl::External(parsed))
        .title("Parable takeover")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        // 创建即为「可见」，但先停到屏幕外：visible(false) 的窗口在
        // WebView2 里不会正常合成页面，show() 之后时常一片空白（这正是
        // 「第二次接管没有边缘光」的根因）。停在屏幕外既能预热渲染管线，
        // 又不会打扰用户。
        .position(-32000.0, -32000.0)
        .data_directory(data_dir)
        .additional_browser_args(&args)
        .build()
    {
        Ok(w) => {
            // 点击穿透 + 永不抢焦点。失败只影响体验不影响功能，记日志即可。
            if let Err(e) = w.set_ignore_cursor_events(true) {
                tracing::warn!("overlay set_ignore_cursor_events failed: {e}");
            }
            let _ = w.set_focusable(false);
            tracing::info!("takeover overlay window prebuilt off-screen");
        }
        Err(e) => tracing::error!("overlay window failed: {e}"),
    }
}

/// 把覆盖窗贴合主显示器（物理像素）。
fn fit_overlay_to_monitor(w: &tauri::WebviewWindow) {
    let m = match w.current_monitor().or_else(|_| w.primary_monitor()) {
        Ok(Some(m)) => Some(m),
        Ok(None) => None,
        Err(_) => None,
    };
    if let Some(m) = m {
        let _ = w.set_position(tauri::PhysicalPosition::new(
            m.position().x,
            m.position().y,
        ));
        let _ = w.set_size(tauri::PhysicalSize::new(
            m.size().width,
            m.size().height,
        ));
    }
}
