//! 系统原生的「选择文件」对话框（Windows）。
//!
//! 与 [`crate::pick_folder`] 同源：一样走 COM 的 `IFileDialog`，只是不设
//! `FOS_PICKFOLDERS`，而是用 `SetFileTypes` 收窄到几个扩展名。目前只有
//! skill 包导入用它（`*.zip` / `*.skill`），但接口是通用的：
//! 以后「从文件导入提示词」「打开某个 .json 配置」都能直接复用。
//!
//! 非 Windows 平台返回 `Ok(None)`，前端会退回「粘贴路径」的输入框。

use crate::error::HarnessError;

/// 弹系统「选择文件」对话框，返回绝对路径；用户取消返回 `Ok(None)`。
///
/// `filter_name` 是下拉框里显示的名字（如「SKILL 压缩包」），
/// `filter_spec` 是分号分隔的模式（如 `*.zip;*.skill`）。
#[cfg(windows)]
pub fn pick_file(
    filter_name: &str,
    filter_spec: &str,
    parent: Option<i64>,
) -> Result<Option<String>, HarnessError> {
    use windows::core::{PCWSTR, HSTRING};
    use windows::Win32::Foundation::{HWND, LocalFree, HLOCAL};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };

    let parent = parent.or_else(crate::pick_folder::own_main_window);

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let result = (|| -> Result<Option<String>, HarnessError> {
        let dialog: IFileOpenDialog = unsafe {
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| HarnessError::Tool(format!("failed to create file dialog: {e}")))?
        };

        // FOS_FORCEFILESYSTEM：即使文件在 OneDrive 云占位符上也要真实路径，
        // 否则导入拿到的是一张拿不到的虚拟路径。
        unsafe {
            dialog
                .SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)
                .map_err(|e| HarnessError::Tool(format!("failed to set dialog options: {e}")))?;
        }

        if !filter_spec.is_empty() {
            // HSTRING 必须活到 SetFileTypes 调用结束——PCWSTR 只是借用它的缓冲。
            let name = HSTRING::from(filter_name);
            let spec = HSTRING::from(filter_spec);
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(spec.as_ptr()),
            }];
            unsafe {
                dialog
                    .SetFileTypes(&filters)
                    .map_err(|e| HarnessError::Tool(format!("failed to set file filter: {e}")))?;
            }
        }

        let owner = parent
            .filter(|h| *h != 0)
            .map(|h| HWND(h as *mut core::ffi::c_void));

        unsafe {
            dialog
                .Show(owner)
                .map_err(|_| HarnessError::Tool("file dialog was dismissed".into()))?;
        }

        let item = unsafe {
            dialog
                .GetResult()
                .map_err(|e| HarnessError::Tool(format!("file dialog failed: {e}")))?
        };
        let path: windows::core::PWSTR = unsafe {
            item.GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| HarnessError::Tool(format!("failed to read selected file path: {e}")))?
        };
        let text = unsafe { path.to_string() }.unwrap_or_default();
        unsafe {
            LocalFree(Some(HLOCAL(path.0 as *mut core::ffi::c_void)));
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
pub fn pick_file(
    _filter_name: &str,
    _filter_spec: &str,
    _parent: Option<i64>,
) -> Result<Option<String>, HarnessError> {
    Ok(None)
}

/// 这个进程能不能弹出「有人能操作」的原生文件对话框。
pub fn available() -> bool {
    crate::pick_folder::available()
}
