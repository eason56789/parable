//! 系统原生的「选择文件夹」对话框（Windows）。
//!
//! 为什么不用内置的目录浏览器：系统对话框是用户熟悉的东西——它有地址栏、
//! 搜索框、收藏夹、OneDrive 位置，还能在对话框里新建文件夹。Parable 要做的
//! 只是「让用户指一个目录」，自己再造一个浏览器既不省事也不好用。
//!
//! 实现走 COM 的 `IFileDialog`（`FOS_PICKFOLDERS`），它就是资源管理器里
//! 「选择文件夹」用的那个对话框。COM 的 STA 初始化与 `CoCreateInstance` 的用法
//! 参照 `desktop.rs` 里的 UI Automation 初始化。
//!
//! 非 Windows 平台没有对应实现，返回 `None`——调用方（Web UI）会退回内置的
//! 目录浏览器。

use crate::error::HarnessError;

/// 找出本进程的主窗口句柄。
///
/// 服务端和桌面壳是同一个进程（Tauri 里跑 axum），所以不用让前端回传
/// hwnd——自己找自己的窗口就行。按「可见 + 有标题 + 属于本进程」筛，
/// 取面积最大的那个当主窗口。找不到就返回 None：对话框照样能弹，只是
/// 不挂在某个窗口上。
/// 枚举窗口时的收集状态。
struct WindowScan {
    pid: u32,
    /// (hwnd, 面积)：面积最大的那个当主窗口。
    best: Option<(i64, i64)>,
}

#[cfg(windows)]
pub(crate) fn own_main_window() -> Option<i64> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowTextLengthW, IsWindowVisible,
    };

    let pid = std::process::id();

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        use windows::core::BOOL;

        // lparam 是指向收集结构的指针。必须原样还原成指针再用——x64 上
        // LPARAM 是 64 位，直接截断成 u32 拿到的是指针低位，不是我们要的 pid，
        // 结果一个窗口都匹配不上（桌面壳里明明有主窗口）。
        let ctx = &mut *(lparam.0 as *mut WindowScan);

        unsafe {
            let mut window_pid = 0u32;
            if windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut window_pid))
                == 0
                || window_pid != ctx.pid
                || !IsWindowVisible(hwnd).as_bool()
                || GetWindowTextLengthW(hwnd) == 0
            {
                return BOOL(1);
            }

            let mut rect = windows::Win32::Foundation::RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok() {
                let area = ((rect.right - rect.left) as i64) * ((rect.bottom - rect.top) as i64);
                if ctx.best.map(|(_, a)| area > a).unwrap_or(true) {
                    ctx.best = Some((hwnd.0 as i64, area));
                }
            }
        }
        BOOL(1)
    }

    let mut ctx = WindowScan {
        pid,
        best: None,
    };
    unsafe {
        EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize)).ok()?;
    }
    ctx.best.map(|(h, _)| h)
}

/// 非 Windows：拿不到窗口句柄。
#[cfg(not(windows))]
pub(crate) fn own_main_window() -> Option<i64> {
    None
}

/// 这个进程能不能弹一个「有人能操作」的原生文件夹对话框。
///
/// 判断依据是有没有属于本进程的可见主窗口：桌面壳里跑服务时有一个，
/// 系统对话框会挂在它上面，用户能点；浏览器直连服务时没有，弹出来没人
/// 能操作（请求会一直挂着）。前端据此决定用系统对话框还是内置浏览器。
#[cfg(windows)]
pub fn available() -> bool {
    own_main_window().is_some()
}

/// 非 Windows：没有原生实现，永远退回内置浏览器。
#[cfg(not(windows))]
pub fn available() -> bool {
    false
}

/// 弹系统「选择文件夹」对话框，返回用户选中的目录（绝对路径）。
///
/// `parent` 是父窗口句柄（Windows 上是 Tauri 窗口的 hwnd）。给了它对话框
/// 才会以模态方式挂在 Parable 窗口上，而不是漂在任务栏里等点击。
///
/// 用户取消返回 `Ok(None)`；其它失败返回 `Err`。
#[cfg(windows)]
pub fn pick_folder(parent: Option<i64>) -> Result<Option<String>, HarnessError> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    // 父窗口：优先用调用方给的（将来多窗口时能指到具体那个），否则找本进程
    // 的主窗口。都没有就不设 owner——对话框照样弹，只是独立于主窗口。
    let parent = parent.or_else(own_main_window);

    // COM STA：IFileDialog 必须在单线程单元里创建与调用。
    // 这个函数跑在 axum 的工作线程上，不是主线程，所以自己初始化自己释放。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let result = (|| -> Result<Option<String>, HarnessError> {
        let dialog: IFileOpenDialog = unsafe {
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| HarnessError::Tool(format!("failed to create folder dialog: {e}")))?
        };

        // FOS_PICKFOLDERS：选文件夹而不是文件。
        // FOS_FORCEFILESYSTEM：即使系统有云占位符（OneDrive）也返回真实路径，
        // 否则 Agent 拿到的是一个不可用的虚拟路径。
        unsafe {
            dialog
                .SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                .map_err(|e| HarnessError::Tool(format!("failed to set dialog options: {e}")))?;
        }

        // 父窗口：Show 接受 owner HWND，给了它对话框才会以模态方式挂在
        // Parable 窗口上，而不是漂在任务栏里等点击。
        let owner = parent
            .filter(|h| *h != 0)
            .map(|h| HWND(h as *mut core::ffi::c_void));

        unsafe {
            dialog
                .Show(owner)
                .map_err(|_| HarnessError::Tool("folder dialog was dismissed".into()))?;
        }

        let item = unsafe {
            dialog
                .GetResult()
                .map_err(|e| HarnessError::Tool(format!("folder dialog failed: {e}")))?
        };
        let path: PWSTR = unsafe {
            item.GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| HarnessError::Tool(format!("failed to read selected folder path: {e}")))?
        };
        // PWSTR 指向的内存由 Shell 分配，必须 LocalFree 归还，否则每次选目录
        // 都漏一块。
        let text = unsafe { path.to_string() }.unwrap_or_default();
        unsafe {
            windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(
                path.0 as *mut core::ffi::c_void,
            )));
        }
        if text.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(text))
    })();

    unsafe {
        CoUninitialize();
    }
    result
}

/// 非 Windows：没有原生实现。
#[cfg(not(windows))]
pub fn pick_folder(_parent: Option<i64>) -> Result<Option<String>, HarnessError> {
    Ok(None)
}
