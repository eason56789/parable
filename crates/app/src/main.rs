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

/// 用户是否真的要求退出（托盘菜单「退出 Parable」）。
/// 为 false 时主窗收到 CloseRequested 只隐藏到托盘，不结束进程。
static QUIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn main() {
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
                        // 先趁窗口还没建，把整张桌面抓进毛玻璃的世界图：之后
                        // 窗口盖住的那块也有真实内容，不会拿自己照自己。
                        glass::seed();
                        let win_built = WebviewWindowBuilder::new(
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

                        // ── 侧栏内置浏览器：同窗口子 WebView2 ─────────────
                        // 主窗口本身就是 WebView2，这里再挂一块**子 webview**：
                        // 它才是真正的浏览器视图，agent 通过 CDP 控制的也是它。
                        // 侧栏不再用「截图 + 坐标回放」镜像，选中/输入法/视频/
                        // DevTools 都回归原生行为，也去掉了整条抓图轮询。
                        //
                        // 两个已知约束（都是踩过的坑）：
                        //  1. Windows 上 add_child 必须在主线程执行（WebView2 的
                        //     「组或资源状态不正确」），且不能写在同步命令/事件
                        //     回调里 —— 所以起一个线程 + run_on_main_thread。
                        //  2. Tauri 要求「不同 browser args 必须配不同 data
                        //     directory」，子 webview 用独立 profile 目录，
                        //     和主窗口的 WebView2 环境互不影响。
                        //
                        // CDP 端口只绑 127.0.0.1，随机取空闲端口；harness 通过
                        // PARABLE_BROWSER_CDP_PORT 连它，而不是自己去拉 Edge。
                        // （端口和变量都在 setup 顶部就定好了。）
                        let bw_dir = Config::home_dir().join("parable-webview");
                        let _ = std::fs::create_dir_all(&bw_dir);
                        {
                            let h = handle.clone();
                            let dir = bw_dir.clone();
                            std::thread::spawn(move || {
                                let (tx, rx) = std::sync::mpsc::channel::<bool>();
                                let args = format!(
                                    "--remote-debugging-port={bw_port} \
                                     --no-first-run --no-default-browser-check \
                                     --disable-backgrounding-occluded-windows \
                                     --renderer-process-limit=1 \
                                     --js-flags=--max-old-space-size=256"
                                );
                                let h2 = h.clone();
                                if h.run_on_main_thread(move || {
                                    let url: tauri::Url = "about:blank"
                                        .parse()
                                        .expect("about:blank must parse");
                                    let res = {
                                        let Some(win) = h2.get_window("main") else {
                                            let _ = tx.send(false);
                                            return;
                                        };
                                        win.add_child(
                                            tauri::webview::WebviewBuilder::new(
                                                "browser",
                                                WebviewUrl::External(url),
                                            )
                                            .data_directory(dir)
                                            .additional_browser_args(&args),
                                            tauri::Position::Logical(
                                                tauri::LogicalPosition::new(-4000.0, -4000.0),
                                            ),
                                            tauri::Size::Logical(tauri::LogicalSize::new(
                                                900.0, 700.0,
                                            )),
                                        )
                                    };
                                    match res {
                                        Ok(wv) => {
                                            let _ = wv.hide();
                                            tracing::info!(
                                                "child webview 'browser' created (cdp {bw_port})"
                                            );
                                            let _ = tx.send(true);
                                        }
                                        Err(e) => {
                                            tracing::error!("child webview failed: {e}");
                                            let _ = tx.send(false);
                                        }
                                    }
                                })
                                .is_err()
                                {
                                    tracing::error!("failed to dispatch child webview creation");
                                };
                                // 等主线程跑完，确保 harness 起来之前 webview 已经在。
                                let _ = rx.recv_timeout(std::time::Duration::from_secs(20));
                            });
                        }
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
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            glass_pos,
            glass_pos_wait,
            glass_shot,
            browser_rect,
            browser_load,
            app_hide,
            app_quit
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
    let Some(win) = app.get_window("main") else {
        return;
    };
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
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
            let name = wide("Local\\ParableDesktopInstance");
            let event_name = wide("Local\\ParableDesktopShow");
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

/// 窗口透明毛玻璃（Windows）。
///
/// 走过的弯路，写在这里免得以后有人再踩：
///   - `DWMWA_SYSTEMBACKDROP_TYPE = Acrylic`（Win11）和
///     `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)`（Win10）
///     都会把窗口客户区替换成 DWM 的磨砂材料，而 WebView2 的内容走的是
///     DirectComposition / 子 HWND，被这层材料整个盖掉 —— 实测两种 API
///     都只剩一片均匀的模糊，界面完全不可见（重启、隐藏后再应用、去掉
///     extend-frame 都试过）。所以原生背板这条路在 WebView2 上走不通。
///
/// 现在采用的等价方案：让页面自己画这层玻璃。
///   1. SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) 把自己从屏幕捕获里
///      排除——截图时窗口位置露出的是它**背后**的桌面，而不是自己；
///   2. 页面通过 invoke('glass_bg') 要一张「窗口正后方的桌面快照」：GDI 直接
///      StretchBlt 缩到 1/8 再编码成 BMP，缩小本身就是模糊，页面再叠一层
///      CSS blur 抹掉锯齿；
///   3. 页面把面板降到半透明（web 侧 body.glass），这层快照就是"玻璃后面"。
/// 窗口移动/缩放后页面会重新要一张，所以跟着走。代价是快照有几十毫秒延迟，
/// 桌面在动的极端情况会看到一点点滞后——比起"整块界面消失"这个取舍很划算。
#[cfg(windows)]
mod glass {
    use std::ffi::c_void;
    use tauri::WebviewWindow;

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
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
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

/// 长轮询：窗口位置一变就立刻返回，没变就挂着（最多等 timeout 毫秒）。
///
/// 页面那边就不需要「每 5ms 问一次」了 —— 那 5ms 平均就是 2.5ms 的盲区，
/// 拖窗时肉眼能看出来。挂在阻塞线程里每 1ms 读一次 GetClientRect，几乎不占
/// CPU，但发现变化到 JS 拿到只有 1ms + 一次 IPC。
#[cfg(windows)]
#[tauri::command]
async fn glass_pos_wait(app: tauri::AppHandle, timeout: Option<u64>) -> Option<Vec<i32>> {
    let win = app.get_window("main")?;
    let limit = timeout.unwrap_or(1000).min(5000);
    tauri::async_runtime::spawn_blocking(move || {
        let first = glass::window_rect(&win)?;
        let mut last = first;
        let start = std::time::Instant::now();
        loop {
            let cur = glass::window_rect(&win)?;
            if cur != last {
                last = cur;
                break;
            }
            if start.elapsed().as_millis() as u64 >= limit {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Some(vec![last.0, last.1, last.2, last.3])
    })
    .await
    .ok()
    .flatten()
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

/// 把侧栏里的「浏览器视口」矩形告诉原生子 webview。
///
/// 参数都是相对窗口客户区的 CSS 像素（`getBoundingClientRect` 直接可用）。
/// `visible=false` 时不销毁 webview，而是挪到屏幕外保持同样尺寸——销毁会丢掉
/// 页面状态，缩到 1×1 又会让 agent 截到一张 1 像素的图。
#[tauri::command]
fn browser_rect(
    app: tauri::AppHandle,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    visible: bool,
) -> Result<(), String> {
    use tauri::Manager;
    let Some(webview) = app.get_webview("browser") else {
        return Ok(());
    };
    if visible && w >= 8.0 && h >= 8.0 {
        webview
            .set_position(tauri::Position::Logical(tauri::LogicalPosition::new(x, y)))
            .map_err(|e| e.to_string())?;
        webview
            .set_size(tauri::Size::Logical(tauri::LogicalSize::new(w, h)))
            .map_err(|e| e.to_string())?;
        webview.show().map_err(|e| e.to_string())?;
    } else {
        // 离屏停靠：保持一个正常的渲染视口，agent 截图仍然有内容。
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
    Ok(())
}

/// 关闭窗口时用户选「后台运行」：只隐藏主窗口，进程、托盘、任务与手机连接
/// 全部继续运行（由页面关闭弹窗 invoke）。
#[tauri::command]
fn app_hide(app: tauri::AppHandle) {
    use tauri::Manager;
    if let Some(win) = app.get_window("main") {
        let _ = win.hide();
    }
}

/// 关闭窗口时用户选「直接关闭」（或设置里记住直接关闭）：放行退出，
/// RunEvent::Exit 会中断正在运行的回合（由页面关闭弹窗 invoke）。
#[tauri::command]
fn app_quit(app: tauri::AppHandle) {
    QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    app.exit(0);
}

/// 让子 webview 自己导航（侧栏地址栏用；agent 走 CDP，不需要这个）。
#[tauri::command]
fn browser_load(app: tauri::AppHandle, url: String) -> Result<(), String> {
    use tauri::Manager;
    let Some(webview) = app.get_webview("browser") else {
        return Ok(());
    };
    let u = tauri::Url::parse(&url).map_err(|e| e.to_string())?;
    webview.navigate(u).map_err(|e| e.to_string())
}

