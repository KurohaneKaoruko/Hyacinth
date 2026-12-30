//! Hyacinth 安装包（单文件 setup.exe，GUI 弹窗交互）。
//!
//! 用法：
//! - 双击运行（或命令行直接运行）：安装；非管理员时自动弹 UAC 重启自身
//! - `hyacinth-setup.exe --uninstall`：卸载
//!
//! 自包含：DLL 与词典在编译期嵌入（见 `include_bytes!`），
//! 产物是单个 exe，可直接分发。
//! 全程写日志到 `%TEMP%\hyacinth-setup.log`，失败可据此定位步骤。

#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod complete;
mod preferences;
#[path = "../../../platforms/windows/src/ui.rs"]
mod ui;
use std::io::Write as _;
use std::path::PathBuf;

use windows::Win32::Foundation::{HANDLE, WIN32_ERROR};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfiles,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE,
    MessageBoxW, SW_SHOWNORMAL,
};
use windows_core::{Interface, PCWSTR, w};

/// 嵌入的输入法 DLL（由 build-installer.ps1 构建到 target\release，避免与已安装的 DLL 抢锁）。
const IME_DLL: &[u8] = include_bytes!("../../../target/release/hyacinth_windows.dll");
/// 嵌入的词典。
const DICTIONARY: &[u8] = include_bytes!("../../../assets/dicts/hyacinth.dict.bin");

#[path = "../../../platforms/windows/src/identity.rs"]
mod identity;
use identity::{LANGID_ZH_CN, PROFILE_GUID, TIP_CLSID, TIP_CLSID_STR};
const VERSION: &str = env!("CARGO_PKG_VERSION");

const TITLE: PCWSTR = w!("Hyacinth（风信子输入法）");

fn log(msg: &str) {
    let path = std::env::temp_dir().join("hyacinth-setup.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

fn msg_box(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide(text).as_ptr()),
            TITLE,
            MB_TOPMOST | MB_SETFOREGROUND | style,
        )
    }
}

/// 清理旧手写版本可能残留的注册表项（幂等）。
fn unregister_tip() {
    unsafe {
        let _ = reg_delete_tree(
            HKEY_LOCAL_MACHINE,
            &wide(&format!("SOFTWARE\\Microsoft\\CTF\\TIP\\{TIP_CLSID_STR}")),
        );
        let _ = reg_delete_tree(
            HKEY_LOCAL_MACHINE,
            &wide(&format!("SOFTWARE\\Classes\\CLSID\\{TIP_CLSID_STR}")),
        );
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() {
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--settings") {
        preferences::open();
        return;
    }
    let uninstall = args.iter().any(|a| a == "--uninstall");

    let silent = args.iter().any(|a| a == "--silent");
    if args.iter().any(|a| a == "--repair") {
        std::process::exit(repair(silent));
    }
    let child = args.iter().any(|a| a == "--machine");
    let code = if !is_elevated() {
        if child {
            1
        } else {
            relaunch_elevated().unwrap_or_else(|| {
                if !silent {
                    msg_box("无法获取安装权限。", MB_OK | MB_ICONERROR);
                }
                1
            })
        }
    } else if uninstall {
        uninstall_all()
    } else {
        install_all()
    };
    if code != 0 || child {
        std::process::exit(code);
    }
    if uninstall {
        if let Err(e) = layout(false) {
            log(&format!("移除用户配置失败 {e:?}"));
        }
    } else {
        if !enable(silent) {
            std::process::exit(2);
        }
        if !silent
            && complete::prompt()
            && let Err(e) = activate()
        {
            log(&format!("切换失败 {e:?}"));
            msg_box(
                &format!("无法立即切换，请按 Win + 空格选择 Hyacinth。\n{e}"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

// —— 安装 ——

fn install_all() -> i32 {
    log("== 安装开始 ==");
    println!("Hyacinth（风信子输入法）v{VERSION}");

    // 1) 安装目录（版本化）：%ProgramFiles%\Hyacinth\<版本>\
    //    每次安装进新目录、注册表指向新目录，绕开「旧 DLL 被系统加载导致无法覆盖」
    //    的文件锁；旧版本目录在安装末尾异步清理。
    let Some(program_files) = std::env::var_os("ProgramFiles").map(PathBuf::from) else {
        log("失败：无 ProgramFiles 环境变量");
        msg_box(
            "安装失败：未找到 ProgramFiles 环境变量。",
            MB_OK | MB_ICONERROR,
        );
        return 1;
    };
    let base_dir = program_files.join("Hyacinth");
    let install_dir = base_dir.join(VERSION);
    if let Err(e) = std::fs::create_dir_all(&install_dir) {
        log(&format!("失败：创建目录 {:?}: {e}", install_dir));
        msg_box(
            &format!("安装失败：无法创建目录 {}\n{e}", install_dir.display()),
            MB_OK | MB_ICONERROR,
        );
        return 1;
    }

    // 2) 释放 DLL 与词典
    let dll_path = install_dir.join("hyacinth_windows.dll");
    let dict_path = install_dir.join("dictionary.bin");

    if !std::fs::read(&dll_path).is_ok_and(|bytes| bytes == IME_DLL)
        && let Err(e) = std::fs::write(&dll_path, IME_DLL)
    {
        log(&format!("失败：写 DLL: {e}"));
        msg_box(
            &format!("安装失败：写入 DLL 失败\n{e}"),
            MB_OK | MB_ICONERROR,
        );
        return 1;
    }
    if !std::fs::read(&dict_path).is_ok_and(|bytes| bytes == DICTIONARY)
        && let Err(e) = std::fs::write(&dict_path, DICTIONARY)
    {
        log(&format!("失败：写词典: {e}"));
        msg_box(
            &format!("安装失败：写入词典失败\n{e}"),
            MB_OK | MB_ICONERROR,
        );
        return 1;
    }
    log("DLL 与词典已写入");

    // 3) 注册文本服务：调用 DLL 的 DllRegisterServer
    //    （InprocServer32 + TSF Profile + 全部键盘/环境类别，注册逻辑只维护这一份）
    unsafe {
        let lib = windows::Win32::System::LibraryLoader::LoadLibraryW(PCWSTR(
            wide(&dll_path.to_string_lossy()).as_ptr(),
        ))
        .unwrap_or_default();
        if lib.is_invalid() {
            let err = std::io::Error::last_os_error();

            log(&format!("失败：LoadLibraryW {err}"));
            msg_box(
                &format!("安装失败：加载输入法 DLL 失败\n{err}"),
                MB_OK | MB_ICONERROR,
            );
            return 1;
        }
        log("DLL 已加载");
        let proc_addr = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows_core::s!("DllRegisterServer"),
        );
        match proc_addr {
            Some(f) => {
                let register: unsafe extern "system" fn() -> windows_core::HRESULT =
                    std::mem::transmute(f);
                let hr = register();
                if hr.is_err() {
                    let _ = windows::Win32::Foundation::FreeLibrary(lib);

                    log(&format!("失败：DllRegisterServer hr={hr:?}"));
                    msg_box(
                        &format!("安装失败：文本服务注册失败\n{hr:?}"),
                        MB_OK | MB_ICONERROR,
                    );
                    return 1;
                }
                log("DllRegisterServer 成功");
            }
            None => {
                let _ = windows::Win32::Foundation::FreeLibrary(lib);

                log("失败：DLL 缺少 DllRegisterServer 导出");
                msg_box(
                    "安装失败：DLL 缺少 DllRegisterServer 导出。",
                    MB_OK | MB_ICONERROR,
                );
                return 1;
            }
        }
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
    }
    println!("✔ 文本服务已注册");

    // 5) 卸载入口（控制面板「应用和功能」）
    let setup_in_dir = install_dir.join("hyacinth-setup.exe");
    if let Err(err) = std::env::current_exe().and_then(|exe| std::fs::copy(exe, &setup_in_dir)) {
        log(&format!("复制卸载器失败: {err}"));
        msg_box(
            "文本服务已注册，但无法复制卸载器。可使用安装包的 --uninstall 参数卸载。",
            MB_OK | MB_ICONERROR,
        );
        return 1;
    }
    let uninstall_key =
        format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{TIP_CLSID_STR}");
    set_reg_str(&uninstall_key, "DisplayName", "Hyacinth（风信子输入法）");
    set_reg_str(&uninstall_key, "DisplayVersion", VERSION);
    set_reg_str(&uninstall_key, "Publisher", "Hyacinth Project");
    set_reg_str(
        &uninstall_key,
        "UninstallString",
        &format!("\"{}\" --uninstall", setup_in_dir.display()),
    );
    set_reg_str(
        &uninstall_key,
        "DisplayIcon",
        &setup_in_dir.display().to_string(),
    );
    set_reg_dword(&uninstall_key, "NoModify", 1);
    set_reg_dword(&uninstall_key, "NoRepair", 1);
    log("卸载入口已创建");

    if let Err(e) = shortcut(Some(&setup_in_dir)) {
        log(&format!("创建设置快捷方式失败 {e:?}"));
        msg_box(
            "无法创建开始菜单快捷方式，请使用 --settings 打开设置。",
            MB_OK | MB_ICONERROR,
        );
    }
    if let Ok(entries) = std::fs::read_dir(&base_dir) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir != install_dir
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
                && dir.join("hyacinth_windows.dll").is_file()
            {
                remove_payload(&dir);
            }
        }
    }
    log("== 安装完成 ==");
    0
}

// 只清理安装器写入的文件，文件占用时保留给后续清理。
fn remove_payload(dir: &std::path::Path) {
    for name in [
        "hyacinth_windows.dll",
        "dictionary.bin",
        "hyacinth-setup.exe",
    ] {
        if let Err(err) = std::fs::remove_file(dir.join(name))
            && err.kind() != std::io::ErrorKind::NotFound
        {
            log(&format!("无法删除 {name}: {err}"));
            if name == "hyacinth_windows.dll" {
                return;
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

// —— 卸载 ——

fn uninstall_all() -> i32 {
    log("== 卸载开始 ==");

    // 安装目录里的 DLL 路径（注销与文件删除都要用）
    let dll_path = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .map(|pf| {
            pf.join("Hyacinth")
                .join(VERSION)
                .join("hyacinth_windows.dll")
        });

    let _ = shortcut(None);
    // 移除卸载入口
    unsafe {
        let _ = reg_delete_tree(
            HKEY_LOCAL_MACHINE,
            &wide(&format!(
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{TIP_CLSID_STR}"
            )),
        );
    }

    // 文本服务注销（Profile / 类别 / CLSID 一次清掉）
    if let Some(dll) = dll_path.as_deref() {
        unsafe {
            if let Ok(lib) = windows::Win32::System::LibraryLoader::LoadLibraryW(PCWSTR(
                wide(&dll.to_string_lossy()).as_ptr(),
            )) {
                if let Some(f) = windows::Win32::System::LibraryLoader::GetProcAddress(
                    lib,
                    windows_core::s!("DllUnregisterServer"),
                ) {
                    let unregister: unsafe extern "system" fn() -> windows_core::HRESULT =
                        std::mem::transmute(f);
                    let _ = unregister();
                    log("DllUnregisterServer 成功");
                }
                let _ = windows::Win32::Foundation::FreeLibrary(lib);
            }
        }
    }

    unregister_tip();
    if let Some(program_files) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
        let dir = program_files.join("Hyacinth");
        remove_payload(&dir.join(VERSION));
        let _ = std::fs::remove_dir(dir);
    }
    log("== 卸载完成 ==");
    0
}

// —— TSF 语言配置 ——

fn with_com(f: impl FnOnce() -> windows_core::Result<()>) -> windows_core::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = f();
        windows::Win32::System::Com::CoUninitialize();
        result
    }
}
fn shortcut(exe: Option<&std::path::Path>) -> windows_core::Result<()> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    with_com(|| unsafe {
        let dir = SHGetKnownFolderPath(&FOLDERID_CommonPrograms, KF_FLAG_DEFAULT, None)?;
        let path = PathBuf::from(dir.to_string().unwrap_or_default()).join("Hyacinth 设置.lnk");
        CoTaskMemFree(Some(dir.0.cast()));
        if let Some(exe) = exe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(wide(&exe.to_string_lossy()).as_ptr()))?;
            link.SetArguments(w!("--settings"))?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(wide(&path.to_string_lossy()).as_ptr()), true)?;
        } else {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    })
}
fn layout(enable: bool) -> windows_core::Result<()> {
    use windows::Win32::System::LibraryLoader::*;
    let name = wide(&format!(
        "0x{LANGID_ZH_CN:04X}:{TIP_CLSID_STR}{{{PROFILE_GUID:?}}}"
    ));
    unsafe {
        let lib = LoadLibraryExW(w!("input.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let ok = GetProcAddress(lib, windows_core::s!("InstallLayoutOrTip")).is_some_and(|addr| {
            let install: unsafe extern "system" fn(PCWSTR, u32) -> windows_core::BOOL =
                std::mem::transmute(addr);
            const ILOT_UNINSTALL: u32 = 1;
            install(
                PCWSTR(name.as_ptr()),
                if enable { 0 } else { ILOT_UNINSTALL },
            )
            .as_bool()
        });
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        if !ok {
            return Err(windows_core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "InstallLayoutOrTip",
            ));
        }
    }
    Ok(())
}
fn profiles() -> windows_core::Result<ITfInputProcessorProfiles> {
    unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER) }
}
fn enable(silent: bool) -> bool {
    let result = with_com(|| unsafe {
        let p = profiles()?;
        layout(true)?;
        p.EnableLanguageProfile(&TIP_CLSID, LANGID_ZH_CN, &PROFILE_GUID, true)?;
        if !p
            .IsEnabledLanguageProfile(&TIP_CLSID, LANGID_ZH_CN, &PROFILE_GUID)?
            .as_bool()
        {
            return Err(windows_core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "Windows 未启用语言配置",
            ));
        }
        Ok(())
    });
    if let Err(e) = result {
        log(&format!("启用失败 {e:?}"));
        if !silent {
            msg_box(
                &format!("Hyacinth 未能启用，请重新安装或在设置中点击「修复输入法」。\n{e}"),
                MB_OK | MB_ICONERROR,
            );
        }
        return false;
    }
    log("已验证 Hyacinth 用户语言配置启用");
    true
}
fn repair(silent: bool) -> i32 {
    if !enable(silent) {
        return 2;
    }
    if !silent {
        msg_box("已启用 Hyacinth，请按 Win + 空格切换。", MB_OK);
    }
    0
}
fn activate() -> windows_core::Result<()> {
    use windows::Win32::UI::TextServices::*;
    with_com(|| unsafe {
        profiles()?
            .cast::<ITfInputProcessorProfileMgr>()?
            .ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                LANGID_ZH_CN,
                &TIP_CLSID,
                &PROFILE_GUID,
                Default::default(),
                TF_IPPMF_FORSESSION
                    | TF_IPPMF_ENABLEPROFILE
                    | TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE,
            )
    })
}

// —— 注册表辅助 ——

fn set_reg_str(subkey: &str, name: &str, value: &str) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(subkey).as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .is_ok()
        {
            let value_w = wide(value);
            let mut data: Vec<u8> = Vec::with_capacity(value_w.len() * 2 + 2);
            for c in &value_w {
                data.extend_from_slice(&c.to_le_bytes());
            }
            data.extend_from_slice(&[0, 0]);
            let _ = RegSetValueExW(hkey, PCWSTR(wide(name).as_ptr()), None, REG_SZ, Some(&data));
            let _ = RegCloseKey(hkey);
        }
    }
}

fn set_reg_dword(subkey: &str, name: &str, value: u32) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(subkey).as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .is_ok()
        {
            let _ = RegSetValueExW(
                hkey,
                PCWSTR(wide(name).as_ptr()),
                None,
                REG_DWORD,
                Some(&value.to_le_bytes()),
            );
            let _ = RegCloseKey(hkey);
        }
    }
}

unsafe fn reg_delete_tree(root: HKEY, subkey: &[u16]) -> WIN32_ERROR {
    unsafe { windows::Win32::System::Registry::RegDeleteTreeW(root, PCWSTR(subkey.as_ptr())) }
}

// —— 提权 ——

fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// 子进程只做机器级安装，返回后由发起安装的用户启用配置。
fn relaunch_elevated() -> Option<i32> {
    let exe = std::env::current_exe().ok()?;
    let params = if std::env::args().any(|a| a == "--uninstall") {
        "--machine --uninstall"
    } else {
        "--machine"
    };
    // 宽字符串缓冲区必须存活到 ShellExecuteExW 调用之后：
    // SHELLEXECUTEINFOW 只存裸指针，把临时 Vec 的指针存进结构体会变成悬垂指针。
    let exe_w = wide(&exe.to_string_lossy());
    let params_w = wide(&params);
    let verb = w!("runas");
    unsafe {
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: windows::Win32::UI::Shell::SEE_MASK_NOCLOSEPROCESS,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(exe_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        use windows::Win32::System::Threading::*;
        ShellExecuteExW(&mut sei).ok()?;
        let mut code = 1;
        if WaitForSingleObject(sei.hProcess, INFINITE) == windows::Win32::Foundation::WAIT_OBJECT_0
        {
            let _ = GetExitCodeProcess(sei.hProcess, &mut code);
        }
        let _ = windows::Win32::Foundation::CloseHandle(sei.hProcess);
        Some(code as i32)
    }
}
