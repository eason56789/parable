//! Parable desktop shell — a Tauri v2 window over the local harness server.
//!
//! The architecture stays what the spec mandates: this process boots the axum
//! server in-process (`harness::server::serve`, 127.0.0.1 + random port +
//! per-run token) and points the webview at `http://127.0.0.1:<port>/?token=…`.
//! No Tauri IPC is used; the page is the same single-file UI a browser tab
//! would load. Closing the main window does not kill the process: it hides to
//! the system tray and keeps serving in the background (agent turn keeps
//! running, phone pairing keeps working); clicking the tray icon or launching
//! the app again brings the window back, and only the tray's "退出" item (or
//! process exit from elsewhere) tears everything down.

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
/// 窗口位置/尺寸变化代数 + 通知：毛玻璃采样改为事件驱动，不再阻塞线程 1ms 轮询。
static GLASS_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GLASS_NOTIFY: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
/// 侧栏子 webview 惰性创建串行化（避免并发 IPC/事件同时触发两次 add_child）。
static BROWSER_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// 覆盖窗创建串行化：权限弹窗预热与 takeover.active 可能几乎同时触发。
static OVERLAY_CREATE_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// 覆盖窗当前是否已显示：轮询兜底会反复发 takeover.active，已显示时直接短路。
static OVERLAY_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 用户是否真的要求退出（托盘菜单「退出 Parable」）。
/// 为 false 时主窗收到 CloseRequested 只隐藏到托盘，不结束进程。
static QUIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 主窗是否处于后台态（隐藏到托盘或最小化）。后台态延迟一段时间后把整个
/// 进程树的 working set 清空：私有工作集可从 ~150MB 降到 ~20-50MB，任务管理器
/// 显示的内存随之下降；再次显示/操作时按需换回物理页。
static WINDOW_BACKGROUNDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// 主窗当前是否有前台焦点：切到别的窗口（例如任务管理器 / 浏览器）后
/// 也会触发一次 working set 裁剪，切回来时按需换入。
static WINDOW_FOCUSED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);
static TRIM_SCHEDULED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn main() {
    // 内存：Tokio 默认按 CPU 核数起 worker 线程（16 核机器上会多出十几个
    // 线程及其栈/分配器缓存），桌面壳的并发几乎全是 I/O，2 个 worker 足够；
    // 保留外部显式覆盖能力，便于排查。
    if std::env::var_os("TOKIO_WORKER_THREADS").is_none() {
        std::env::set_var("TOKIO_WORKER_THREADS", "2");
    }

    // 单实例：第二次启动只负责把已运行的实例叫到前台（哪怕它缩在托盘里），
    // 自己立刻退出——否则固定端口 7789 冲突会让「再点一次图标」毫无反应。
    if single_instance::notify_existing() {
        return;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let app = tauri::Builder::default()
        .setup(|app| {
            // 系统托盘：关闭主窗后缩到这里继续在后台跑。
            if let Err(e) = setup_tray(app.handle()) {
                tracing::warn!("tray icon unavailable: {e}");
            }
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
            // 侧栏原生浏览器的调试端口：必须在 serve() 之前定好——harness 的
            // ComputerBridge 在服务启动时读这个变量，晚一步它就会以为「没有
            // 桌面壳」，自己去拉一个外置 Edge，侧栏和 agent 就各看各的。
            let bw_port: u16 = std::net::TcpListener::bind(("127.0.0.1", 0))
                .and_then(|l| l.local_addr())
                .map(|a| a.port())
                .unwrap_or(9223);
            std::env::set_var("PARABLE_BROWSER_CDP_PORT", bw_port.to_string());
            let _ = Config::ensure_home();
            // V8 老生代上限：additional_browser_args 的 --js-flags 只作用于
            // 浏览器级进程，渲染进程要靠这个 WebView2 环境变量（必须在任何
            // WebView2 创建之前设置）。48MB 上限会在打开几十 MB 的历史会话
            // （大量截图 + 工具输出）时直接 OOM 崩掉渲染进程；默认放宽到
            // 128MB，同时保留后台 working-set 裁剪来控制驻留内存。
            // PARABLE_JS_HEAP_MB 可在排查/测试时覆盖，生产默认 128。
            let heap_mb = std::env::var("PARABLE_JS_HEAP_MB")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| (32..=2048).contains(n))
                .unwrap_or(128);
            let js_flags = format!("--js-flags=\"--max-old-space-size={heap_mb} --expose-gc\"");
            #[cfg(windows)]
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", &js_flags);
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
                let desktop_port: u16 = std::env::var("PARABLE_DESKTOP_PORT")
                    .ok().and_then(|p| p.parse().ok()).unwrap_or(7789);
                match server::serve(token.clone(), config, desktop_port).await {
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
                        // - in-process-gpu + NetworkServiceInProcess2：GPU 与
                        //   网络服务并入 browser 进程，少 2 个进程，硬件加速和
                        //   原生 Acrylic 毛玻璃都保留（实测空闲 CPU 反而更低）
                        // - enable-low-end-device-mode：降低图片/合成缓存与后台
                        //   任务常驻内存
                        // - disable-features：
                        //     CalculateNativeWinOcclusion  遮挡计算在无边框窗口
                        //                                  上反复重排
                        //     BackForwardCache             不再为后退历史常驻
                        //                                 整页快照（几十 MB）
                        //     MediaRouter / OptimizationHints
                        //                                  用不到的后台服务
                        //     HardwareMediaKeyHandling     不额外挂媒体键监听
                        //     msWebOOUI / msPdfOOUI / msSmartScreenProtection
                        //                                  WebView2 官方启动/内存
                        //                                  优化建议，关掉用不到的
                        //                                  Edge UI 与 SmartScreen
                        // - disable-background-networking / component-update /
                        //   sync / extensions / default-apps：桌面壳不是浏览器，
                        //   不跑这些后台常驻服务
                        // - js-flags=--max-old-space-size=128 --expose-gc：老生代
                        //   上限放到 128MB（48MB 会在大历史会话重放时 OOM）；
                        //   暴露 window.gc 供页面在流式/重放结束后主动回收
                        // - disable-gpu-shader-disk-cache：省掉着色器磁盘索引的
                        //   常驻映射（界面只有简单 2D 合成，用不上）
                        let mut ui_args = format!(
                            "--renderer-process-limit=1 \
                            --in-process-gpu \
                            --enable-features=NetworkServiceInProcess2 \
                            --enable-low-end-device-mode \
                            --disable-features=CalculateNativeWinOcclusion,BackForwardCache,MediaRouter,OptimizationHints,HardwareMediaKeyHandling,msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                            --disable-background-networking \
                            --disable-component-update \
                            --disable-sync \
                            --disable-extensions \
                            --disable-default-apps \
                            --js-flags=\"--max-old-space-size={heap_mb} --expose-gc\" \
                            --disable-gpu-shader-disk-cache \
                            --disable-background-timer-throttling=false"
                        );
                        // 调试钩子：带上 PARABLE_MAIN_CDP=<port> 启动时，主窗口开
                        // 远程调试端口，可以用 CDP 直接检查页面（验证 ACL 是否放行
                        // 窗口控制这类问题）。不设该变量时行为与发布版一致。
                        if let Ok(p) = std::env::var("PARABLE_MAIN_CDP") {
                            ui_args.push_str(&format!(" --remote-debugging-port={p}"));
                        }
                        // 先趁窗口还没建，把整张桌面抓进毛玻璃的世界图：之后
                        // 窗口盖住的那块也有真实内容，不会拿自己照自己。
                        glass::seed();
                        let mut wb = WebviewWindowBuilder::new(
                            &handle,
                            "main",
                            WebviewUrl::External(parsed),
                        );
                        // 调试/测试隔离用：同一账号下并行跑多个实例时指定独立 WebView2 数据目录。
                        if let Ok(dir) = std::env::var("PARABLE_MAIN_DATA_DIR") {
                            if !dir.is_empty() {
                                wb = wb.data_directory(dir.into());
                            }
                        }
                        let win_built = wb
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
                        // 麦克风权限（语音输入）：页面里 getUserMedia 录麦克风时，
                        // WebView2 会抛 PermissionRequested。无边框窗口下原生提示不可靠
                        // （可能不弹/直接拒成 NotAllowedError），这里对麦克风明确放行；
                        // 其它权限维持默认行为。
                        .on_permission_request(|_w, kind| {
                            use tauri::webview::{PermissionKind, PermissionResponse};
                            match kind {
                                PermissionKind::Microphone => PermissionResponse::Allow,
                                _ => PermissionResponse::Default,
                            }
                        })
                        // 导航守卫：主窗只放行本机服务页与内部 scheme；外部
                        // http(s) 链接交给系统默认浏览器，阻止 WebView 自己跳走。
                        .on_navigation(move |url: &tauri::Url| {
                            match url.scheme() {
                                "http" | "https" => {
                                    let host = url.host_str().unwrap_or("");
                                    let is_local = (host == "127.0.0.1" || host == "localhost")
                                        && url.port() == Some(port);
                                    if is_local {
                                        return true;
                                    }
                                    tracing::info!(
                                        "[nav] external link -> system browser: {}",
                                        url.as_str()
                                    );
                                    let _ = harness::computer::spawn_system_browser(url.as_str());
                                    // 阻止 WebView 自身导航到外部站点。
                                    false
                                }
                                "about" | "tauri" => true,
                                _ => false,
                            }
                        })
                        // 去掉系统标题栏长条：窗口内容直接顶到最上沿，
                        // 拖拽/双击最大化由 #tb 的 drag region 承担，
                        // 最小化/最大化/关闭用 web 里的自绘按钮（#winctl）。
                        .decorations(false)
                        // 告诉页面「你在桌面壳里」：前端据此显示窗口控制
                        // 按钮与拖拽区；浏览器里访问同一个页面时没有这个
                        // 标记，不显示（浏览器自带窗口边框）。
                        .initialization_script("window.__PARABLE_DESKTOP = true;")
                        // 透明窗口：WebView2 的默认底色必须是全透明，DWM 的
                        // Acrylic 背板才能从网页下面透出来（见文件末尾 glass 模块）。
                        // 页面侧靠 body.glass 把各个「面」降成半透明，
                        // 否则一层不透明底色会把毛玻璃彻底盖住。
                        .transparent(true)
                        .build();
                        match &win_built {
                            Ok(w) => glass::apply(w),
                            Err(e) => {
                                tracing::error!("failed to create window: {e}");
                                handle.exit(1);
                            }
                        }

                        // ── 侧栏内置浏览器改为按需创建（见 ensure_browser_blocking）──
                        // 不再随启动常驻一个独立 profile 的 WebView2 进程组：只有真正打开侧栏
                        // 浏览器或 agent 调用 browser_* 工具时才创建，后台省 ~300MB 内存。
                        // ── 接管指示器覆盖窗 ─────────────────────────────
                        // harness 的 TakeoverGate 在 desktop_* 工具获批时发 takeover.* 事件。
                        // 覆盖窗不再启动时预建：独立 WebView2 常驻太吃内存（后台多出几百 MB）。
                        // 收到权限确认弹窗（takeover.request）时隐藏态预热；首个真实接管事件
                        // 到来时缺窗补建；结束宽限期后销毁窗口、释放渲染进程内存。创建走
                        // 阻塞线程池（build 内部会调度主线程），显隐回主线程执行。
                        {
                            let ov_handle = handle.clone();
                            let ov_url = format!("http://127.0.0.1:{port}/overlay?token={token}");
                            let ov_state = Arc::clone(&state);
                            // 订阅之前若已有接管在进行（订阅晚于首个事件），
                            // 用当前状态补一次显隐，避免漏掉这次。
                            let already = ov_state.agent.desktop.takeover.is_active();
                            if already {
                                overlay_open_async(&ov_handle, &ov_url);
                            }
                            tauri::async_runtime::spawn(async move {
                                let mut rx = ov_state.hub.subscribe();
                                loop {
                                    match rx.recv().await {
                                        Ok(ev) => {
                                            if ev.kind == "tool.call" {
                                                let tool = ev.payload.get("tool")
                                                    .and_then(|v| v.as_str()).unwrap_or("");
                                                if tool.starts_with("browser_") || tool.starts_with("desktop_") {
                                                    let h = ov_handle.clone();
                                                    tauri::async_runtime::spawn_blocking(move || {
                                                        let _ = ensure_browser_blocking(&h, "browser");
                                                    });
                                                }
                                                continue;
                                            }
                                            match ev.kind.as_str() {
                                                "takeover.request" => {
                                                    // 权限确认弹窗出现时预热覆盖窗：用户点「允许」
                                                    // 通常要几秒，足够把页面与素材加载好。
                                                    // 注意：build() 内部要回主线程创建窗口，若在
                                                    // 主线程上调用会死锁，必须丢到阻塞线程池。
                                                    let h = ov_handle.clone();
                                                    let url = ov_url.clone();
                                                    tauri::async_runtime::spawn_blocking(move || {
                                                        if h.get_webview_window("overlay").is_none() {
                                                            overlay_ensure(&h, &url);
                                                        }
                                                    });
                                                    // 若一直没批准（取消/拒绝），45s 后回收渲染进程。
                                                    let ver = OVERLAY_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                                    let st = Arc::clone(&ov_state);
                                                    let h2 = ov_handle.clone();
                                                    tauri::async_runtime::spawn(async move {
                                                        tokio::time::sleep(std::time::Duration::from_secs(45)).await;
                                                        if OVERLAY_GEN.load(std::sync::atomic::Ordering::SeqCst) != ver { return; }
                                                        if st.agent.desktop.takeover.is_active() { return; }
                                                        let hh = h2.clone();
                                                        let _ = h2.run_on_main_thread(move || overlay_close(&hh));
                                                    });
                                                    continue;
                                                }
                                                "takeover.active" => {
                                                    let on = ev.payload.get("active")
                                                        .and_then(|v| v.as_bool()).unwrap_or(false);
                                                    // active=false 由 takeover.ended 负责延时收尾；
                                                    // 这里只处理点亮，避免把结束倒计时提前打断。
                                                    if !on { continue; }
                                                    OVERLAY_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                                    overlay_open_async(&ov_handle, &ov_url);
                                                    continue;
                                                }
                                                "takeover.ended" => {
                                                    let g = ev.payload.get("graceMs")
                                                        .and_then(|v| v.as_u64()).unwrap_or(5000);
                                                    let ver = OVERLAY_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                                    let h2 = ov_handle.clone();
                                                    tauri::async_runtime::spawn(async move {
                                                        // 等前端淡出播完再销毁窗口，把渲染进程内存还给系统。
                                                        tokio::time::sleep(std::time::Duration::from_millis(g + 700)).await;
                                                        if OVERLAY_GEN.load(std::sync::atomic::Ordering::SeqCst) != ver { return; }
                                                        let hh = h2.clone();
                                                        let _ = h2.run_on_main_thread(move || overlay_close(&hh));
                                                    });
                                                    continue;
                                                }
                                                _ => continue,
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
        // 毛玻璃背板：页面用 invoke('glass_bg') 每帧向原生要一张「窗口正后方
        // 的桌面快照（已缩小=>天然模糊）」。WebView2 的内容走 DirectComposition，
        // 任何 DWM 背板（Mica/Acrylic）都会把 webview 整个盖掉（实测两种
        // API 都是白屏），所以只能反过来让页面自己画这层模糊。
        // 点主窗关闭（#wc-x）或系统关闭（Alt+F4 / 任务栏）→ 不直接退出也不
        // 直接隐藏，先交给页面按「关闭窗口时」设置处理：弹窗让用户选「后台
        // 运行 / 直接关闭」（可记住），页面再回调 app_hide / app_quit。
        // 页面尚未就绪时兜底隐藏到托盘，保证不丢「关窗即后台」的默认行为。
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                tauri::WindowEvent::Moved(_)
                | tauri::WindowEvent::Resized(_)
                | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                    GLASS_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if let Some(n) = GLASS_NOTIFY.get() { n.notify_waiters(); }
                    if matches!(event, tauri::WindowEvent::Resized(_)) {
                        let min = window.is_minimized().unwrap_or(false);
                        WINDOW_BACKGROUNDED.store(min, std::sync::atomic::Ordering::SeqCst);
                        if min {
                            working_set::schedule_trim();
                        }
                        if let Some(wv) = window.app_handle().get_webview("main") {
                            let _ = wv.eval(&format!(
                                "window.__parableSetHidden&&window.__parableSetHidden({})", min
                            ));
                        }
                    }
                }
                tauri::WindowEvent::Focused(focused) => {
                    WINDOW_FOCUSED.store(*focused, std::sync::atomic::Ordering::SeqCst);
                    if !*focused {
                        working_set::schedule_trim();
                    }
                }
                _ => {}
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if !QUIT_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
                    api.prevent_close();
                    // Window 本身没有 eval；主 webview（window "main" 的默认
                    // webview，label 也是 "main"）才有。注意不能用
                    // get_webview_window("main")（挂了 browser 子 webview 会返回 None）。
                    if let Some(wv) = window.app_handle().get_webview("main") {
                        let _ = wv.eval(
                            "if(window.__parableCloseRequest){window.__parableCloseRequest()}\
                             else{try{window.__TAURI_INTERNALS__.invoke('app_hide')}catch(e){}}",
                        );
                    } else {
                        // 极端兜底：拿不到主 webview 时退回旧行为（隐藏到托盘），
                        // 否则 prevent_close 后没有任何动作会让窗口关不掉。
                        let _ = window.hide();
                        WINDOW_BACKGROUNDED.store(true, std::sync::atomic::Ordering::SeqCst);
                        working_set::schedule_trim();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            glass_native,
            glass_pos,
            glass_pos_wait,
            glass_shot,
            browser_rect,
            browser_load,
            browser_ensure,
            browser_close,
        touch_drag_begin,
        touch_drag_move,
            app_hide,
            app_quit,
            app_idle_trim,
            open_external
        ])
        .build(tauri::generate_context!())
        .expect("failed to build tauri application");

    // 后台线程等待「第二个实例请求显示」的信号，转到主线程把主窗叫出来。
    {
        let wake_handle = app.handle().clone();
        single_instance::watch(move || {
            let h = wake_handle.clone();
            let hh = h.clone();
            let _ = h.run_on_main_thread(move || show_main_window(&hh));
        });
    }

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

/// 系统托盘（主线程 setup 时调用）：菜单两项——显示主窗口 / 退出 Parable，
/// 左键单击图标也直接唤回主窗口（不弹菜单）。托盘建不出来只记日志，
/// 主窗口仍可正常使用（只是关窗隐藏后没法从托盘恢复，故仍会隐藏）。
fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{MenuBuilder, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    // 图标优先用 exe 里嵌的应用图标（Windows 上 generate_context! 会从
    // 资源加载默认图标）；万一拿不到，退回编译期打包的 32×32 原始 RGBA。
    static TRAY_ICON_RGBA: &[u8] = include_bytes!("../icons/tray-32.rgba");
    let icon = app
        .default_window_icon()
        .cloned()
        .unwrap_or_else(|| tauri::image::Image::new(TRAY_ICON_RGBA, 32, 32));

    let show_item = MenuItem::with_id(app, "tray-show", "显示主窗口", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "tray-quit", "退出 Parable", true, None::<&str>)?;
    let menu = MenuBuilder::new(app)
        .item(&show_item)
        .separator()
        .item(&quit_item)
        .build()?;

    TrayIconBuilder::with_id("parable-tray")
        .icon(icon)
        .tooltip("Parable")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "tray-show" => show_main_window(app),
            "tray-quit" => {
                QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// 把主窗口从隐藏 / 最小化 / 背后叫到前台并聚焦（托盘点击、二次启动唤醒共用）。
/// 用 get_window 而不是 get_webview_window：主窗里还挂了 "browser" 子 webview，
/// 后者要求窗口内所有 webview 都同标签才认，会返回 None。
fn show_main_window(app: &tauri::AppHandle) {
    WINDOW_BACKGROUNDED.store(false, std::sync::atomic::Ordering::SeqCst);
    WINDOW_FOCUSED.store(true, std::sync::atomic::Ordering::SeqCst);
    let Some(win) = app.get_window("main") else {
        return;
    };
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
    if let Some(wv) = app.get_webview("main") {
        let _ = wv.eval("window.__parableSetHidden&&window.__parableSetHidden(false)");
    }
}

/// 空闲 / 后台态下的 working set 裁剪。
///
/// Windows 的「私有工作集」只统计当前驻留在物理内存里的私有页；进程树
/// 空闲后大量页面仍留在 RAM 里只是最近用过。把整棵进程树（主进程 + WebView2
/// 的 browser / renderer / storage / crashpad）用
/// `SetProcessWorkingSetSize(-1, -1)` 换出后，任务管理器口径的内存会从
/// ~150MB 降到 ~20-50MB；页面没有被释放，重新交互时按需 page-in，DOM、
/// 会话和后台回合都继续保留。触发时机：隐藏到托盘、最小化、失焦 1.5s
/// 后，或前台挂机 30s 无交互（页面通过 app_idle_trim 主动通知）。
mod working_set {
    use super::{TRIM_SCHEDULED, WINDOW_BACKGROUNDED, WINDOW_FOCUSED};
    use std::sync::atomic::Ordering;

    pub fn schedule_trim() {
        if TRIM_SCHEDULED.swap(true, Ordering::SeqCst) {
            return;
        }
        std::thread::spawn(|| {
            // 等窗口隐藏/最小化/失焦动画落定，并给后台流式输出一点稳定时间。
            std::thread::sleep(std::time::Duration::from_millis(1500));
            if WINDOW_BACKGROUNDED.load(Ordering::SeqCst) || !WINDOW_FOCUSED.load(Ordering::SeqCst) {
                imp::trim_process_tree();
            }
            TRIM_SCHEDULED.store(false, Ordering::SeqCst);
        });
    }

    /// 页面长时间无操作（前台挂机）时按需调用：直接后台线程裁剪，不阻塞 UI 线程。
    pub fn trim_now() {
        std::thread::spawn(|| imp::trim_process_tree());
    }

    #[cfg(windows)]
    mod imp {
        type Handle = isize;
        const INVALID_HANDLE_VALUE: Handle = -1;
        const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
        const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
        const PROCESS_SET_QUOTA: u32 = 0x0100;

        #[repr(C)]
        struct ProcessEntry32W {
            dw_size: u32,
            cnt_usage: u32,
            th32_process_id: u32,
            th32_default_heap_id: usize,
            th32_module_id: u32,
            cnt_threads: u32,
            th32_parent_process_id: u32,
            pc_pri_class_base: i32,
            dw_flags: u32,
            sz_exe_file: [u16; 260],
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
            fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
            fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
            fn SetProcessWorkingSetSize(
                process: Handle,
                min_working_set_size: usize,
                max_working_set_size: usize,
            ) -> i32;
            fn CloseHandle(handle: Handle) -> i32;
        }

        pub fn trim_process_tree() {
            let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
            if snapshot == 0 || snapshot == INVALID_HANDLE_VALUE {
                return;
            }
            let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            let mut procs: Vec<(u32, u32)> = Vec::new();
            unsafe {
                if Process32FirstW(snapshot, &mut entry) != 0 {
                    loop {
                        procs.push((entry.th32_process_id, entry.th32_parent_process_id));
                        if Process32NextW(snapshot, &mut entry) == 0 {
                            break;
                        }
                    }
                }
                CloseHandle(snapshot);
            }

            let mut tree = vec![std::process::id()];
            let mut i = 0;
            while i < tree.len() {
                let parent = tree[i];
                for &(pid, ppid) in &procs {
                    if ppid == parent && !tree.contains(&pid) {
                        tree.push(pid);
                    }
                }
                i += 1;
            }

            for pid in tree {
                if pid == 0 {
                    continue;
                }
                unsafe {
                    // 系统进程/受保护进程会 OpenProcess 失败，跳过即可。
                    let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
                    if h != 0 {
                        // (usize::MAX, usize::MAX) == (-1, -1)：尽量换出 working set。
                        SetProcessWorkingSetSize(h, usize::MAX, usize::MAX);
                        CloseHandle(h);
                    }
                }
            }
        }
    }

    #[cfg(not(windows))]
    mod imp {
        pub fn trim_process_tree() {}
    }
}

/// 单实例（Windows 命名内核对象，不引第三方 crate）：
/// 首个实例创建 `Local\ParableDesktopInstance` 互斥量并保持打开；后续启动
/// 的进程发现互斥量已存在 → 打开 `Local\ParableDesktopShow` 事件并 SetEvent
/// → 立即退出。首个实例有一条后台线程在等这个事件，收到后把主窗叫到前台。
mod single_instance {
    #[cfg(windows)]
    mod imp {
        use std::sync::atomic::{AtomicIsize, Ordering};

        type Handle = isize;
        const ERROR_ALREADY_EXISTS: i32 = 183;
        const EVENT_MODIFY_STATE: u32 = 0x0002;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_OBJECT_0: u32 = 0;
        const INFINITE: u32 = 0xFFFF_FFFF;

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateMutexW(
                attrs: *const std::ffi::c_void,
                owner: i32,
                name: *const u16,
            ) -> Handle;
            fn CreateEventW(
                attrs: *const std::ffi::c_void,
                manual_reset: i32,
                initial: i32,
                name: *const u16,
            ) -> Handle;
            fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
            fn SetEvent(ev: Handle) -> i32;
            fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
        }

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        /// 首个实例创建的自动复位事件句柄（0 表示未创建）。
        static SHOW_EVENT: AtomicIsize = AtomicIsize::new(0);

        /// 返回 true = 已有实例在运行（已尝试唤醒它），调用方应退出。
        pub fn notify_existing() -> bool {
            let suffix = std::env::var("PARABLE_INSTANCE_SUFFIX").unwrap_or_default();
            let name = wide(&format!("Local\\ParableDesktopInstance{suffix}"));
            let event_name = wide(&format!("Local\\ParableDesktopShow{suffix}"));
            unsafe {
                let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
                let already =
                    std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ALREADY_EXISTS);
                if !already && mutex != 0 {
                    // 本进程是唯一实例：句柄故意不关，进程存活期间一直持有。
                    let ev = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
                    SHOW_EVENT.store(ev, Ordering::SeqCst);
                    return false;
                }
                // 已有实例：它刚启动时可能还没来得及建事件，重试一会儿再放弃。
                for _ in 0..40 {
                    let ev = OpenEventW(SYNCHRONIZE | EVENT_MODIFY_STATE, 0, event_name.as_ptr());
                    if ev != 0 {
                        SetEvent(ev);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                true
            }
        }

        /// 起后台线程等唤醒信号；每次收到信号调一次 `on_show`。
        pub fn watch<F: FnMut() + Send + 'static>(mut on_show: F) {
            let ev = SHOW_EVENT.load(Ordering::SeqCst);
            if ev == 0 {
                return;
            }
            std::thread::spawn(move || loop {
                let r = unsafe { WaitForSingleObject(ev, INFINITE) };
                if r == WAIT_OBJECT_0 {
                    on_show();
                }
            });
        }
    }

    #[cfg(not(windows))]
    mod imp {
        pub fn notify_existing() -> bool {
            false
        }
        pub fn watch<F: FnMut() + Send + 'static>(_on_show: F) {}
    }

    pub use imp::{notify_existing, watch};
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

/// 异步拉起覆盖窗：在阻塞线程池里确保窗口已创建（build 内部会调度回主线程，
/// 绝不能从主线程直接调），再回主线程显示。所有「打开覆盖窗」路径统一走这里。
fn overlay_open_async(handle: &tauri::AppHandle, url: &str) {
    if OVERLAY_SHOWN.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let h = handle.clone();
    let u = url.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        if h.get_webview_window("overlay").is_none() {
            overlay_ensure(&h, &u);
        }
        if h.get_webview_window("overlay").is_some() {
            let h2 = h.clone();
            let u2 = u.clone();
            let _ = h.run_on_main_thread(move || overlay_set_visible(&h2, &u2, true));
        } else {
            tracing::error!("overlay unavailable after ensure; skip show");
        }
    });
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
                OVERLAY_SHOWN.store(true, std::sync::atomic::Ordering::SeqCst);
                tracing::info!("overlay shown at {:?}", w.outer_position());
            } else {
                // 结束就销毁窗口并释放渲染进程内存，不再屏幕外常驻。
                OVERLAY_SHOWN.store(false, std::sync::atomic::Ordering::SeqCst);
                let _ = w.destroy();
                tracing::info!("overlay window destroyed (memory released)");
            }
        }
        None => {
            // 窗口不在时不要在主线程里补建：build() 会等主线程，直接死锁。
            // 调用方（takeover.active / overlay_open_async）已在后台线程先 ensure。
            if active {
                tracing::warn!("overlay show requested but window is missing; reopening asynchronously");
                overlay_open_async(handle, url);
            }
        }
    }
}

fn overlay_close(handle: &tauri::AppHandle) {
    OVERLAY_SHOWN.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Some(w) = handle.get_webview_window("overlay") {
        let _ = w.destroy();
        tracing::info!("overlay window destroyed (memory released)");
    }
}

/// 创建覆盖窗（屏幕外预热）。收到权限确认弹窗时首次创建；事件到达前若
/// 窗口不存在会补建一次，绝不允许操作电脑时没有框。
fn overlay_ensure(handle: &tauri::AppHandle, url: &str) {
    if handle.get_webview_window("overlay").is_some() {
        return;
    }
    let _guard = OVERLAY_CREATE_GUARD.lock().unwrap_or_else(|p| p.into_inner());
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
    // 独立 data directory + 精简参数：只在接管期间存活，结束后销毁释放。
    let data_dir = Config::home_dir().join("parable-overlay");
    let _ = std::fs::create_dir_all(&data_dir);
    #[cfg(windows)]
    let args = "--no-first-run --no-default-browser-check --renderer-process-limit=1 --disable-gpu-shader-disk-cache --js-flags=--max-old-space-size=64".to_string();
    #[cfg(not(windows))]
    let args = "--no-first-run --no-default-browser-check --renderer-process-limit=1 --js-flags=--max-old-space-size=64".to_string();
    match WebviewWindowBuilder::new(handle, "overlay", WebviewUrl::External(parsed))
        .title("Parable takeover")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        // 先停到屏幕外：visible(false) 的窗口在 WebView2 里不会正常合成，
        // show() 之后常常一片空白；停在屏幕外既能预热渲染管线又不打扰用户。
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
            tracing::info!("takeover overlay window created off-screen (lazy, destroyed after use)");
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

/// 窗口透明毛玻璃（Windows）。
///
/// Windows 11 22H2（build 22621+）走原生 Acrylic：
///   `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW (3)` 交给 DWM 在窗口
///   背后实时合成模糊材料，面板半透明后就能直接透出真实桌面，拖动零延迟、
///   静止时没有抓图开销。窗口需要 `transparent(true)`，WebView2 的透明底色
///   不会盖掉这层材料（在 build 28000 + WebView2 上实测内容与模糊都正常）。
///
/// 更老的系统（Windows 10 / Win11 21H2）退回页面自绘的截图方案：
///   1. 页面向原生要一张「窗口正后方的桌面快照」：GDI 直接 StretchBlt 缩到
///      1/10 再编码成 BMP，缩小本身就是模糊，页面再叠一层 CSS blur；
///   2. 跳过窗口自己盖住的那块，把整屏缩略图维护成一张世界图，窗口移动时
///      页面按位移平移上一张图，跟手且不闪；
///   3. 页面把面板降到半透明（web 侧 body.glass），这层快照就是「玻璃后面」。
/// 原生侧如果发现当前系统不支持 backdrop type，会保持 NATIVE=false，页面
/// 仍然走截图路径，不会出现空白窗口。
#[cfg(windows)]
mod glass {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::WebviewWindow;

    /// 当前窗口是否已经启用 DWM 原生 Acrylic 背板（仅在 apply() 成功后置真）。
    /// 页面通过 glass_native 查询：为真时不再启动截图协程，避免不透明快照把
    /// 原生背板盖住，也省掉采样开销。
    static NATIVE: AtomicBool = AtomicBool::new(false);

    pub fn is_native() -> bool {
        NATIVE.load(Ordering::SeqCst)
    }

    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        csd_version: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
    }

    /// Windows 11 22H2（22621）起支持 DWMWA_SYSTEMBACKDROP_TYPE 的系统背板。
    /// Win10 / Win11 21H2 返回 false，继续走截图玻璃。
    fn native_supported() -> bool {
        let mut info = OsVersionInfoW {
            size: std::mem::size_of::<OsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform_id: 0,
            csd_version: [0; 128],
        };
        let ok = unsafe { RtlGetVersion(&mut info) } == 0;
        ok && info.major >= 10 && info.build >= 22621
    }

    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels: i32,
        y_pels: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 1],
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, dc: isize) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn ClientToScreen(hwnd: isize, point: *mut Point) -> i32;
    }

    /// ClientToScreen 用的点（左上角坐标的原点换算）。
    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(dc: isize) -> isize;
        fn CreateCompatibleBitmap(dc: isize, w: i32, h: i32) -> isize;
        fn SelectObject(dc: isize, obj: isize) -> isize;
        fn DeleteObject(obj: isize) -> i32;
        fn DeleteDC(dc: isize) -> i32;
        fn StretchBlt(
            dst: isize,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: isize,
            sx: i32,
            sy: i32,
            sw: i32,
            sh: i32,
            rop: u32,
        ) -> i32;
        fn SetStretchBltMode(dc: isize, mode: i32) -> i32;
        fn GetDIBits(
            dc: isize,
            bmp: isize,
            start: u32,
            lines: u32,
            bits: *mut c_void,
            info: *mut BitmapInfo,
            usage: u32,
        ) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const c_void, size: u32) -> i32;
    }

    const SRCCOPY: u32 = 0x00CC_0020;
    // 虚拟屏幕范围（把所有显示器合起来算一个矩形，多屏也不会抓出黑边）
    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;
    const HALFTONE: i32 = 4;
    const COLORONCOLOR: i32 = 3;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMSBT_TRANSIENTWINDOW: i32 = 3; // Acrylic
    const DWMWCP_ROUND: i32 = 2;

    /// 快照缩小倍数：1/8 已经足够糊，再大只是白白多传几十 KB。
    const SHRINK: i32 = 10;

    fn hwnd_of(w: &tauri::Window) -> Option<isize> {
        match w.hwnd() {
            Ok(h) => Some(h.0 as isize),
            Err(e) => {
                tracing::warn!("glass: no hwnd ({e})");
                None
            }
        }
    }

    /// 建窗口时调用：深色边框语义 + 圆角。
    pub fn apply(w: &WebviewWindow) {
        // 这里拿的是刚建好的主窗口，直接用它自己的 hwnd；hwnd_of 走的是
        // &Window（命令侧的类型），两者不通用。
        let Some(hwnd) = w.hwnd().ok().map(|h| h.0 as isize) else { return };
        unsafe {
            let dark: i32 = 1;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const i32 as *const c_void,
                4,
            );
            let corner = DWMWCP_ROUND;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const i32 as *const c_void,
                4,
            );
            // Windows 11 22H2+：直接用 DWM 的原生 Acrylic 背板（实时模糊桌面），
            // 页面侧探测到 glass_native() 后就不再截图。
            if native_supported() {
                let backdrop = DWMSBT_TRANSIENTWINDOW;
                let hr = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    &backdrop as *const i32 as *const c_void,
                    4,
                );
                if hr >= 0 {
                    NATIVE.store(true, Ordering::SeqCst);
                    tracing::info!(target: "parable::glass", "native acrylic backdrop enabled");
                } else {
                    tracing::warn!(
                        target: "parable::glass",
                        "native backdrop refused (hr=0x{hr:08x}), falling back to snapshot glass"
                    );
                }
            }
        }
    }

    /// 页面每一帧都要问一次窗口在哪：只读窗口客户区矩形，微秒级，不碰 GDI。
    ///
    /// 用客户区而不是 GetWindowRect：页面里的一切坐标都是相对客户区原点的，
    /// 无边框窗口的窗口矩形比客户区大一圈（外阴影边），混用会让背板整体偏移。
    pub fn window_rect(w: &tauri::Window) -> Option<(i32, i32, i32, i32)> {
        let hwnd = hwnd_of(w)?;
        let mut rect = Rect::default();
        let mut origin = Point::default();
        unsafe {
            if GetClientRect(hwnd, &mut rect) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
                return None;
            }
        }
        let cw = rect.right - rect.left;
        let ch = rect.bottom - rect.top;
        if cw <= 0 || ch <= 0 {
            return None;
        }
        Some((origin.x, origin.y, cw, ch))
    }

    /// 抓图在窗口四周外扩的比例。外扩出来的边就是"平移余量"：页面在两次
    /// 抓图之间靠平移这张图跟着窗口走，走到余量边缘才需要重抓。
    const PAD: f32 = 0.28;

    /// 桌面背板的「世界图」：整个虚拟屏幕缩到 1/SHRINK 的 BGRA 位图。
    ///
    /// 早先的做法是每次抓图前 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`
    /// 把自己从屏幕捕获里摘出去，抓完再还原 —— 这样截出来的图直接就是「背后的桌面」。
    /// 代价是每抓一张都要动一次窗口的捕获亲和性，窗口在移动/重绘时会被 DWM 重组，
    /// 肉眼看到的就是整块界面闪一下、像消失了一瞬。
    ///
    /// 现在不碰亲和性：抓到的图里当然有我们自己，但只把**窗口矩形以外**的像素
    /// 并进这张世界图；窗口盖住的那块保留上一次（它还没盖住时）的真实桌面。
    /// 图在世界坐标里，窗口怎么移动都能直接裁出正确的一块，永远不需要排除自己。
    struct GlassMap {
        vx: i32,
        vy: i32,
        s: i32,
        w: i32,
        h: i32,
        px: Vec<u8>,
    }

    static MAP: std::sync::Mutex<Option<GlassMap>> = std::sync::Mutex::new(None);

    /// 启动时（窗口还没建）先抓一张整屏当底图：这样窗口屁股底下那块一开始
    /// 就有真实内容，不会出现「自己照自己」的重影。
    pub fn seed() {
        // 新版系统走原生 Acrylic，不需要预抓整屏底图（省一次全屏 GDI 拷贝与内存）。
        if native_supported() {
            return;
        }
        let mut guard = MAP.lock().unwrap();
        if guard.is_none() {
            *guard = build_map();
        }
    }

    fn build_map() -> Option<GlassMap> {
        unsafe {
            let (vx, vy, vw, vh) = (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            );
            if vw <= 0 || vh <= 0 {
                return None;
            }
            let w = (vw / SHRINK).max(1);
            let h = (vh / SHRINK).max(1);
            let px = grab(vx, vy, vw, vh, w, h)?;
            Some(GlassMap {
                vx,
                vy,
                s: SHRINK,
                w,
                h,
                px,
            })
        }
    }

    /// StretchBlt 一块屏幕区域，缩到 dw×dh，返回 BGRA（自顶向下）。
    fn grab(x: i32, y: i32, w: i32, h: i32, dw: i32, dh: i32) -> Option<Vec<u8>> {
        unsafe {
            let screen = GetDC(0);
            if screen == 0 {
                return None;
            }
            let mem = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, dw, dh);
            if mem == 0 || bmp == 0 {
                if bmp != 0 {
                    DeleteObject(bmp);
                }
                if mem != 0 {
                    DeleteDC(mem);
                }
                ReleaseDC(0, screen);
                return None;
            }
            let old = SelectObject(mem, bmp);
            // 这一层最后还要过 CSS blur，用最便宜的缩放模式就够。
            SetStretchBltMode(mem, COLORONCOLOR);
            let blitted = StretchBlt(mem, 0, 0, dw, dh, screen, x, y, w, h, SRCCOPY);

            let mut info = BitmapInfo::default();
            info.header.size = 40;
            info.header.width = dw;
            info.header.height = -dh; // 负高度 = 自顶向下，省一次翻转
            info.header.planes = 1;
            info.header.bit_count = 32;
            info.header.compression = 0;
            info.header.size_image = (dw * dh * 4) as u32;

            let mut pixels = vec![0u8; (dw * dh * 4) as usize];
            let lines = GetDIBits(
                mem,
                bmp,
                0,
                dh as u32,
                pixels.as_mut_ptr() as *mut c_void,
                &mut info,
                0,
            );

            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(0, screen);

            if blitted == 0 || lines == 0 {
                return None;
            }
            Some(pixels)
        }
    }

    /// 把这次抓到的图并进世界图，跳过窗口自己盖住的那块。
    fn merge(
        map: &mut GlassMap,
        x0: i32,
        y0: i32,
        px: &[u8],
        dw: i32,
        dh: i32,
        win: (i32, i32, i32, i32),
    ) {
        let s = map.s;
        // 窗口边缘留两像素余量：圆角、抗锯齿、外发光都不并进去，
        // 否则背板上会出现一圈自己的边。
        let m = 2 * s;
        let (wx0, wy0) = (win.0 - m, win.1 - m);
        let (wx1, wy1) = (win.0 + win.2 + m, win.1 + win.3 + m);
        for j in 0..dh {
            let wy = y0 + j * s;
            let gy = (wy - map.vy) / s;
            if gy < 0 || gy >= map.h {
                continue;
            }
            for i in 0..dw {
                let wx = x0 + i * s;
                if wx >= wx0 && wx <= wx1 && wy >= wy0 && wy <= wy1 {
                    continue;
                }
                let gx = (wx - map.vx) / s;
                if gx < 0 || gx >= map.w {
                    continue;
                }
                let si = ((j * dw + i) * 4) as usize;
                let di = ((gy * map.w + gx) * 4) as usize;
                map.px[di..di + 4].copy_from_slice(&px[si..si + 4]);
            }
        }
    }

    /// 从世界图裁出 (x0,y0) 起 dw×dh 的一块。
    fn crop(map: &GlassMap, x0: i32, y0: i32, dw: i32, dh: i32) -> Vec<u8> {
        let mut out = vec![0u8; (dw * dh * 4) as usize];
        let s = map.s;
        for j in 0..dh {
            let gy = ((y0 + j * s) - map.vy) / s;
            if gy < 0 || gy >= map.h {
                continue;
            }
            for i in 0..dw {
                let gx = ((x0 + i * s) - map.vx) / s;
                if gx < 0 || gx >= map.w {
                    continue;
                }
                let si = ((gy * map.w + gx) * 4) as usize;
                let di = ((j * dw + i) * 4) as usize;
                out[di..di + 4].copy_from_slice(&map.px[si..si + 4]);
            }
        }
        out
    }

    /// 抓一张「窗口 + 四周留白」的桌面快照（缩到 1/SHRINK）。
    /// 返回 (覆盖的世界矩形, 抓图时的窗口矩形, data URL)。
    pub fn snapshot_padded(
        w: &tauri::Window,
    ) -> Option<((i32, i32, i32, i32), (i32, i32, i32, i32), String)> {
        // 原生 Acrylic 已启用：不再抓截图，避免旧路径的静态快照盖住实时背板。
        if NATIVE.load(Ordering::SeqCst) {
            return None;
        }
        let (wx, wy, ww, wh) = window_rect(w)?;
        let padx = (ww as f32 * PAD) as i32;
        let pady = (wh as f32 * PAD) as i32;
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        // 外扩不能越出虚拟屏幕（多屏也覆盖得到）
        let x0 = (wx - padx).max(vx);
        let y0 = (wy - pady).max(vy);
        let x1 = (wx + ww + padx).min(vx + vw);
        let y1 = (wy + wh + pady).min(vy + vh);
        let cw = x1 - x0;
        let ch = y1 - y0;
        if cw <= 0 || ch <= 0 {
            return None;
        }
        let dw = (cw / SHRINK).max(16);
        let dh = (ch / SHRINK).max(16);
        let trace = std::env::var_os("PARABLE_GLASS_TRACE").is_some();
        let t0 = std::time::Instant::now();

        let mut guard = MAP.lock().unwrap();
        // 屏幕几何变了（插拔显示器 / 改分辨率 / 旋转）就重建世界图
        let stale = match guard.as_ref() {
            Some(m) => {
                m.vx != vx
                    || m.vy != vy
                    || m.w * SHRINK + SHRINK < vw
                    || m.h * SHRINK + SHRINK < vh
            }
            None => true,
        };
        if stale {
            *guard = build_map();
        }
        let Some(map) = guard.as_mut() else { return None };
        if let Some(px) = grab(x0, y0, cw, ch, dw, dh) {
            merge(map, x0, y0, &px, dw, dh, (wx, wy, ww, wh));
        }
        let pixels = crop(map, x0, y0, dw, dh);
        drop(guard);

        let file = encode_bmp24(&pixels, dw, dh)?;
        let b64 = base64(&file);
        if trace {
            tracing::info!(
                target: "parable::glass",
                "shot {}x{} area {}x{} took {:?}",
                dw,
                dh,
                cw,
                ch,
                t0.elapsed()
            );
        }
        Some((
            (x0, y0, cw, ch),
            (wx, wy, ww, wh),
            format!("data:image/bmp;base64,{}", b64),
        ))
    }

    /// BGRA（自顶向下）→ 24 位 BMP（自底向上，行按 4 字节对齐）。
    fn encode_bmp24(bgra: &[u8], w: i32, h: i32) -> Option<Vec<u8>> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let row = ((w * 3) + 3) & !3;
        let image_size = (row as usize) * (h as usize);
        let mut out = Vec::with_capacity(54 + image_size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + image_size) as u32).to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(image_size as u32).to_le_bytes());
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for y in (0..h).rev() {
            let start = out.len();
            let base = (y as usize) * (w as usize) * 4;
            for x in 0..w as usize {
                let i = base + x * 4;
                out.push(bgra[i]); // B
                out.push(bgra[i + 1]); // G
                out.push(bgra[i + 2]); // R
            }
            out.resize(start + row as usize, 0);
        }
        Some(out)
    }

    /// 标准 base64（带 padding）。只为这一处，不想多一个依赖。
    fn base64(data: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
        for chunk in data.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            if chunk.len() > 1 {
                out.push(T[(n >> 6) as usize & 63] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(T[n as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
        out
    }
}

// 注意：这三个命令一律用 AppHandle 自己去拿主窗口，**不能**声明成
// `window: WebviewWindow`。同窗口挂了子 webview（侧栏 browser）之后，
// Tauri 的 IPC 会把调用方解析成普通 Webview，取 WebviewWindow 会直接失败
// （"current webview is not a WebviewWindow"），毛玻璃整层就没了。
#[cfg(windows)]
#[tauri::command]
async fn glass_native(app: tauri::AppHandle) -> bool {
    // 正常情况下 apply() 在窗口建好后就已经执行完；这里兜一次并发竞态：
    // 页面脚本若比 apply() 更早问到，补应用一次再返回结果。
    if !glass::is_native() {
        if let Some(w) = app.get_webview_window("main") {
            glass::apply(&w);
        }
    }
    glass::is_native()
}

#[cfg(not(windows))]
#[tauri::command]
fn glass_native() -> bool {
    false
}

#[cfg(windows)]
#[tauri::command]
async fn glass_pos(app: tauri::AppHandle) -> Option<Vec<i32>> {
    let window = app.get_window("main")?;
    let (x, y, w, h) = glass::window_rect(&window)?;
    Some(vec![x, y, w, h])
}

#[cfg(not(windows))]
#[tauri::command]
async fn glass_pos(_app: tauri::AppHandle) -> Option<Vec<i32>> {
    None
}

/// 长轮询：窗口位置一变就立刻返回，没变就等到 timeout 毫秒。
/// 事件由 on_window_event 的 Moved/Resized 触发（Notify），不再开阻塞线程每
/// 1ms 忙等，后台/静止时几乎没有唤醒。
#[cfg(windows)]
#[tauri::command]
async fn glass_pos_wait(app: tauri::AppHandle, timeout: Option<u64>) -> Option<Vec<i32>> {
    let win = app.get_window("main")?;
    let limit = timeout.unwrap_or(1000).min(5000);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(limit);
    let notify = GLASS_NOTIFY.get_or_init(tokio::sync::Notify::new);
    loop {
        let gen = GLASS_GEN.load(std::sync::atomic::Ordering::SeqCst);
        let cur = glass::window_rect(&win)?;
        if GLASS_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
            return Some(vec![cur.0, cur.1, cur.2, cur.3]);
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Some(vec![cur.0, cur.1, cur.2, cur.3]);
        }
        let fut = notify.notified();
        tokio::pin!(fut);
        fut.as_mut().enable();
        if GLASS_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
            continue;
        }
        let _ = tokio::time::timeout_at(deadline, fut).await;
    }
}

#[cfg(not(windows))]
#[tauri::command]
async fn glass_pos_wait(_app: tauri::AppHandle, _timeout: Option<u64>) -> Option<Vec<i32>> {
    None
}

/// 抓图放到阻塞线程池：一次 10ms 上下，绝不能压在主线程上让拖窗掉帧。
#[cfg(windows)]
#[tauri::command]
async fn glass_shot(
    app: tauri::AppHandle,
) -> Option<(Vec<i32>, Vec<i32>, String)> {
    let win = app.get_window("main")?;
    tauri::async_runtime::spawn_blocking(move || glass::snapshot_padded(&win))
        .await
        .ok()
        .flatten()
        .map(|(cap, w, url)| (vec![cap.0, cap.1, cap.2, cap.3], vec![w.0, w.1, w.2, w.3], url))
}

#[cfg(not(windows))]
#[tauri::command]
async fn glass_shot(
    _app: tauri::AppHandle,
) -> Option<(Vec<i32>, Vec<i32>, String)> {
    None
}

/// 合法的浏览器子 webview 标签：`browser` 或 `browser-<字母数字/_-/>`。
/// 前端每个侧栏浏览器标签对应一个独立子 WebView2，全部挂在主窗口下。
fn is_browser_label(label: &str) -> bool {
    label == "browser"
        || (label.starts_with("browser-")
            && label.len() <= 48
            && label[8..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

/// 允许缺省（默认 `browser`）并校验标签，防止前端误传任意 label 操作到主界面 webview。
fn browser_label(tab: Option<&str>) -> Result<String, String> {
    let raw = tab.map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return Ok("browser".to_string());
    }
    if is_browser_label(raw) {
        Ok(raw.to_string())
    } else {
        Err(format!("invalid browser tab label: {raw}"))
    }
}

/// 把一块子 webview 停到屏幕外：保持 900×700 的正常渲染视口（WebView2 被
/// hide 会暂停合成/渲染，CDP 截图会卡死；缩到 1×1 又会截出 1 像素图）。
fn park_browser_webview(webview: &tauri::Webview) {
    webview
        .set_position(tauri::Position::Logical(tauri::LogicalPosition::new(
            -4000.0, -4000.0,
        )))
        .ok();
    webview
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(900.0, 700.0)))
        .ok();
    webview.show().ok();
}

/// 把除 `except` 外的所有浏览器子 webview 都停到屏幕外。多个子 WebView2 是
/// 同窗口的独立 HWND，必须保证同一时刻只有当前激活标签那一块盖在侧栏上。
fn park_other_browser_webviews(app: &tauri::AppHandle, except: Option<&str>) {
    use tauri::Manager;
    for (label, wv) in app.webviews() {
        if !is_browser_label(&label) || Some(label.as_str()) == except {
            continue;
        }
        park_browser_webview(&wv);
    }
}

/// 把侧栏里的「浏览器视口」矩形告诉对应标签的原生子 webview。
///
/// 参数都是相对窗口客户区的 CSS 像素（`getBoundingClientRect` 直接可用）。
/// `visible=false` 时不销毁 webview，而是全部挪到屏幕外保持同样尺寸——销毁会
/// 丢掉页面状态，缩到 1×1 又会让 agent 截到一张 1 像素的图。
#[tauri::command]
fn browser_rect(
    app: tauri::AppHandle,
    tab: Option<String>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    visible: bool,
) -> Result<(), String> {
    use tauri::Manager;
    if !visible || w < 8.0 || h < 8.0 {
        park_other_browser_webviews(&app, None);
        return Ok(());
    }
    let label = browser_label(tab.as_deref())?;
    let Some(webview) = app.get_webview(&label) else {
        return Ok(());
    };
    park_other_browser_webviews(&app, Some(&label));
    webview
        .set_position(tauri::Position::Logical(tauri::LogicalPosition::new(x, y)))
        .map_err(|e| e.to_string())?;
    webview
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(w, h)))
        .map_err(|e| e.to_string())?;
    webview.show().map_err(|e| e.to_string())?;
    Ok(())
}

/// 触屏拖动窗口（Windows 10 2004 等旧版 WebView2 的 `start_dragging` 依赖
/// 鼠标按键状态，触摸指针无法驱动原生标题栏拖动循环）。这里由页面把手指
/// 的屏幕坐标传进来，壳层直接 SetWindowPos 移动窗口，不依赖原生拖动。
#[cfg(windows)]
mod touch_drag {
    use std::sync::{Mutex, OnceLock};

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }

    struct State {
        hwnd: isize,
        wx: i32,
        wy: i32,
        sx: f64,
        sy: f64,
    }

    static STATE: OnceLock<Mutex<Option<State>>> = OnceLock::new();
    fn slot() -> &'static Mutex<Option<State>> {
        STATE.get_or_init(|| Mutex::new(None))
    }

    pub fn begin(hwnd: isize, sx: f64, sy: f64) -> bool {
        if hwnd == 0 {
            return false;
        }
        unsafe {
            // 最大化时先还原，用户从标题栏一拉就回到普通窗口，符合系统行为。
            if IsZoomed(hwnd) != 0 {
                ShowWindow(hwnd, 9); // SW_RESTORE
            }
            let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(hwnd, &mut r) == 0 {
                return false;
            }
            let mut g = slot().lock().unwrap_or_else(|p| p.into_inner());
            *g = Some(State { hwnd, wx: r.left, wy: r.top, sx, sy });
            true
        }
    }

    pub fn mv(hwnd: isize, sx: f64, sy: f64, scale: f64) -> bool {
        let scale = if scale.is_finite() && scale > 0.1 { scale } else { 1.0 };
        let mut g = slot().lock().unwrap_or_else(|p| p.into_inner());
        let Some(st) = g.as_mut() else { return false };
        if st.hwnd != hwnd {
            return false;
        }
        let dx = ((sx - st.sx) * scale).round() as i32;
        let dy = ((sy - st.sy) * scale).round() as i32;
        unsafe {
            // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
            SetWindowPos(hwnd, 0, st.wx + dx, st.wy + dy, 0, 0, 0x0001 | 0x0004 | 0x0010);
        }
        true
    }
}

#[cfg(windows)]
#[tauri::command]
fn touch_drag_begin(app: tauri::AppHandle, sx: f64, sy: f64) -> bool {
    use tauri::Manager;
    let Some(win) = app.get_window("main") else { return false };
    let Ok(h) = win.hwnd() else { return false };
    touch_drag::begin(h.0 as isize, sx, sy)
}

#[cfg(not(windows))]
#[tauri::command]
fn touch_drag_begin(_app: tauri::AppHandle, _sx: f64, _sy: f64) -> bool {
    false
}

#[cfg(windows)]
#[tauri::command]
fn touch_drag_move(app: tauri::AppHandle, sx: f64, sy: f64, scale: f64) -> bool {
    use tauri::Manager;
    let Some(win) = app.get_window("main") else { return false };
    let Ok(h) = win.hwnd() else { return false };
    touch_drag::mv(h.0 as isize, sx, sy, scale)
}

#[cfg(not(windows))]
#[tauri::command]
fn touch_drag_move(_app: tauri::AppHandle, _sx: f64, _sy: f64, _scale: f64) -> bool {
    false
}

/// 关闭窗口时用户选「后台运行」：只隐藏主窗口，进程、托盘、任务与手机连接
/// 全部继续运行（由页面关闭弹窗 invoke）。
#[tauri::command]
fn app_hide(app: tauri::AppHandle) {
    use tauri::Manager;
    WINDOW_BACKGROUNDED.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Some(wv) = app.get_webview("main") {
        let _ = wv.eval("window.__parableSetHidden&&window.__parableSetHidden(true)");
    }
    if let Some(win) = app.get_window("main") {
        let _ = win.hide();
    }
    working_set::schedule_trim();
}

/// 校验外链 URL：只认 http/https，挡掉控制字符。返回 trim 后的 URL。
fn validate_external_url(url: &str) -> Result<&str, String> {
    let u = url.trim();
    let l = u.to_ascii_lowercase();
    if !(l.starts_with("http://") || l.starts_with("https://")) {
        return Err("only http(s) URLs may be opened".into());
    }
    if u.chars().any(|c| c.is_control()) {
        return Err("invalid URL".into());
    }
    Ok(u)
}

/// 用系统默认浏览器打开一个 http(s) 外链（前端 openExternal 在桌面壳里的直连通道）。
#[tauri::command]
fn open_external(url: String) -> Result<(), String> {
    let u = validate_external_url(&url)?;
    harness::computer::spawn_system_browser(u)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// 关闭窗口时用户选「直接关闭」（或设置里记住直接关闭）：放行退出，
/// RunEvent::Exit 会中断正在运行的回合（由页面关闭弹窗 invoke）。
#[tauri::command]
fn app_quit(app: tauri::AppHandle) {
    QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    app.exit(0);
}

/// 页面长时间无操作时调用：把整个进程树的 working set 换出，
/// 任务管理器显示的私有工作集随之下降；下一次交互自动按需换入。
#[tauri::command]
fn app_idle_trim() {
    working_set::trim_now();
}

/// 惰性创建指定标签的侧栏子 webview（同步版本，只能在非主线程调用；
/// 内部转到主线程 add_child）。
///
/// 多标签页共用同一个 WebView2 user-data-directory 和完全一致的启动参数：
/// 这样所有子 webview 共享同一个浏览器进程（同一个 CDP 调试端口），但各自
/// 拥有独立的页面 target、历史与 DOM；CDP 侧用 initialization_script 注入
/// 的 `window.__parableTab` 把 target 与标签一一对应起来。
fn ensure_browser_blocking(handle: &tauri::AppHandle, tab: &str) -> Result<(), String> {
    use tauri::Manager;
    let label = browser_label(Some(tab))?;
    if handle.get_webview(&label).is_some() {
        return Ok(());
    }
    let _guard = BROWSER_GUARD.lock().unwrap_or_else(|p| p.into_inner());
    if handle.get_webview(&label).is_some() {
        return Ok(());
    }
    let bw_port: u16 = std::env::var("PARABLE_BROWSER_CDP_PORT")
        .ok().and_then(|p| p.parse().ok()).unwrap_or(9223);
    let bw_dir = Config::home_dir().join("parable-webview");
    let _ = std::fs::create_dir_all(&bw_dir);
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let h = handle.clone();
    let h2 = h.clone();
    let dir = bw_dir.clone();
    let lbl2 = label.clone();
    let args = format!(
        "--remote-debugging-port={bw_port} \
         --no-first-run --no-default-browser-check \
         --disable-backgrounding-occluded-windows \
         --renderer-process-limit=1 \
         --disable-gpu-shader-disk-cache \
         --disable-features=CalculateNativeWinOcclusion,BackForwardCache,MediaRouter,OptimizationHints,HardwareMediaKeyHandling \
         --js-flags=--max-old-space-size=256"
    );
    h.run_on_main_thread(move || {
        let Some(win) = h2.get_window("main") else {
            let _ = tx.send(Err("main window missing".into()));
            return;
        };
        let url: tauri::Url = "about:blank".parse().expect("about:blank must parse");
        let marker = format!("window.__parableTab = \"{lbl2}\";");
        let marker_eval = marker.clone();
        let res = win.add_child(
            tauri::webview::WebviewBuilder::new(lbl2.as_str(), WebviewUrl::External(url))
                .initialization_script(marker)
                .data_directory(dir)
                .additional_browser_args(&args),
            tauri::Position::Logical(tauri::LogicalPosition::new(-4000.0, -4000.0)),
            tauri::Size::Logical(tauri::LogicalSize::new(900.0, 700.0)),
        );
        match res {
            Ok(wv) => {
                // 不要 hide：被隐藏的 WebView2 会暂停合成/渲染，agent 通过 CDP
                // 调用 Page.captureScreenshot 时经常卡到 45s 超时。停在屏幕外
                // (-4000,-4000) 并保持可见，既有内容可截，又不打扰用户。
                let _ = wv.show();
                // initialization_script 对文档创建时注入，但 WebView2 控制器
                // 刚建好时的初始 about:blank 文档早于脚本注册，不会带标记；
                // 手工补一次，否则 harness 第一次就识别不出该标签的 page target。
                let _ = wv.eval(&marker_eval);
                tracing::info!("child webview '{}' created lazily (cdp {bw_port})", lbl2);
                let _ = tx.send(Ok(()));
            }
            Err(e) => {
                tracing::error!("child webview '{}' failed: {e}", lbl2);
                let _ = tx.send(Err(e.to_string()));
            }
        }
    }).map_err(|e| format!("dispatch browser creation: {e}"))?;
    match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(r) => r,
        Err(_) => Err("browser webview creation timeout".into()),
    }
}

/// 页面 / 壳层事件触发的惰性创建入口（幂等）。
#[tauri::command]
async fn browser_ensure(app: tauri::AppHandle, tab: Option<String>) -> Result<(), String> {
    let label = browser_label(tab.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || ensure_browser_blocking(&app, &label))
        .await
        .map_err(|e| e.to_string())?
}

/// 让指定标签的子 webview 自己导航（恢复会话、初始化地址等；agent 走 CDP）。
/// 首次调用前若该标签还没建，先按需创建再导航。
#[tauri::command]
async fn browser_load(app: tauri::AppHandle, url: String, tab: Option<String>) -> Result<(), String> {
    use tauri::Manager;
    let label = browser_label(tab.as_deref())?;
    let app2 = app.clone();
    let lbl2 = label.clone();
    tauri::async_runtime::spawn_blocking(move || ensure_browser_blocking(&app2, &lbl2))
        .await
        .map_err(|e| e.to_string())??;
    let Some(webview) = app.get_webview(&label) else {
        return Err("browser webview unavailable".into());
    };
    let u = tauri::Url::parse(&url).map_err(|e| e.to_string())?;
    webview.navigate(u).map_err(|e| e.to_string())
}

/// 关闭一个侧栏浏览器标签对应的子 webview，释放它的渲染进程内存。
#[tauri::command]
fn browser_close(app: tauri::AppHandle, tab: String) -> Result<(), String> {
    use tauri::Manager;
    let label = browser_label(Some(&tab))?;
    if let Some(webview) = app.get_webview(&label) {
        webview.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_external_url_accepts_http_s() {
        assert!(validate_external_url("https://example.com/a?x=1&y=2").is_ok());
        assert!(validate_external_url("http://127.0.0.1:7789/").is_ok());
        assert!(validate_external_url("  HTTPS://Example.COM/ ").is_ok());
    }

    #[test]
    fn validate_external_url_rejects_bad_scheme_and_control() {
        assert!(validate_external_url("file:///C:/Windows").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("about:blank").is_err());
        assert!(validate_external_url("https://example.com/a\tb").is_err());
        assert!(validate_external_url("").is_err());
    }
}

