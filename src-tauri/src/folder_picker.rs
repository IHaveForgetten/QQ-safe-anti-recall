//! Native Windows folder picker using `IFileOpenDialog` (`FOS_PICKFOLDERS`).
//!
//! Runs on a dedicated STA thread because COM file dialogs require a
//! single-threaded apartment, while async worker pools may already be MTA.

use std::path::PathBuf;

/// Open a modal folder selection dialog. Returns `Ok(None)` when the user cancels.
#[cfg(windows)]
pub fn pick_folder(owner_hwnd: Option<isize>, title: &str, initial_dir: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    let title = title.to_string();
    std::thread::Builder::new()
        .name("qq-safe-anti-recall-folder-picker".into())
        .spawn(move || pick_folder_sta(owner_hwnd, &title, initial_dir))
        .map_err(|e| format!("无法打开文件夹选择窗口：{e}"))?
        .join()
        .map_err(|_| "文件夹选择窗口意外中止".to_string())?
}

#[cfg(windows)]
fn pick_folder_sta(owner_hwnd: Option<isize>, title: &str, initial_dir: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    use windows::core::{IUnknown, PCWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, S_FALSE, S_OK};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IBindCtx, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM,
        FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let should_uninit = hr == S_OK || hr == S_FALSE;
    if hr.is_err() && !should_uninit {
        return Err(format!("无法初始化文件夹选择组件：{hr}"));
    }
    let _com = ComGuard(should_uninit);

    let dialog: IFileOpenDialog = unsafe { CoCreateInstance(&FileOpenDialog, None::<&IUnknown>, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("无法创建文件夹选择对话框：{e}"))?;

    unsafe {
        let opts = dialog.GetOptions().map_err(|e| format!("无法读取对话框选项：{e}"))?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
            .map_err(|e| format!("无法配置文件夹选择对话框：{e}"))?;

        let wide_title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let _ = dialog.SetTitle(PCWSTR(wide_title.as_ptr()));

        if let Some(dir) = initial_dir.filter(|p| p.is_dir()) {
            let wide_dir: Vec<u16> = dir.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
            if let Ok(folder) = SHCreateItemFromParsingName::<_, Option<&IBindCtx>, IShellItem>(PCWSTR(wide_dir.as_ptr()), None) {
                let _ = dialog.SetFolder(&folder);
            }
        }

        let owner = owner_hwnd.map(|h| HWND(h as *mut _));
        if let Err(err) = dialog.Show(owner) {
            if err.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(format!("选择文件夹失败：{err}"));
        }

        let item = dialog.GetResult().map_err(|e| format!("无法读取所选文件夹：{e}"))?;
        let raw = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|e| format!("无法获取文件夹路径：{e}"))?;
        let text = raw.to_string().map_err(|e| format!("文件夹路径无效：{e}"));
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some(PathBuf::from(text?)))
    }
}

#[cfg(not(windows))]
pub fn pick_folder(_owner_hwnd: Option<isize>, _title: &str, _initial_dir: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    Err("仅支持 Windows".into())
}
