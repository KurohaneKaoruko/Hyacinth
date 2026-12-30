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
    IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    MB_YESNO, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW, SW_SHOWNORMAL,
};
use windows_core::{PCWSTR, w};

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let uninstall = args.iter().any(|a| a == "--uninstall");

    // 非管理员 → 自提升（UAC）后退出当前实例
    if !is_elevated() {
        log("非管理员，请求提权…");
        if !relaunch_elevated() {
            log("提权被取消");
            msg_box(
                "安装需要管理员权限，但提权被取消。\n请右键选择「以管理员身份运行」后重试。",
                MB_OK | MB_ICONERROR,
            );
        }
        return;
    }

    let code = if uninstall {
        uninstall_all()
    } else {
        install_all()
    };

    if code == 0 {
        println!("\n✔ 操作成功完成。");
        if !uninstall {
            println!("  按 Win+空格 或点击任务栏语言「中」图标切换到 Hyacinth。");
        }
    }
    if !args.iter().any(|a| a == "--silent") {
        println!("\n按回车键退出…");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    std::process::exit(code);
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

    if let Err(e) = std::fs::write(&dll_path, IME_DLL) {
        log(&format!("失败：写 DLL: {e}"));
        msg_box(
            &format!("安装失败：写入 DLL 失败\n{e}"),
            MB_OK | MB_ICONERROR,
        );
        return 1;
    }
    if let Err(e) = std::fs::write(&dict_path, DICTIONARY) {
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

    // 4) 为当前用户启用语言配置（出现在 Win+空格 列表中；不改变当前激活的输入法）
    enable_profile_for_current_user();
    log("语言配置已启用");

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

    // 6) 询问是否设为当前输入法（默认不打扰——既有输入法不受影响，Win+空格 可随时切换）
    let set_current = msg_box(
        "✔ Hyacinth 安装完成！\n\n按 Win+空格 可随时在输入法间切换（搜狗等原输入法不受影响）。\n\n是否现在将输入切换为 Hyacinth？",
        MB_YESNO | MB_ICONQUESTION,
    ) == IDYES;

    if set_current {
        activate_profile_for_current_user();
        log("已激活为当前输入法（用户选择）");
        msg_box(
            "已切换到 Hyacinth。打开任意输入框（如记事本），直接打拼音即可：\n\n  • nihao → 候选窗数字选词，空格上屏\n  • 回车上屏原文，Esc 取消，Shift 切中英，Ctrl+` 切模式",
            MB_OK | MB_ICONINFORMATION,
        );
    } else {
        msg_box(
            "已保留你当前的输入法。需要时按 Win+空格 切换到 Hyacinth 即可。",
            MB_OK | MB_ICONINFORMATION,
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

    // 移除语言配置（对当前用户）
    disable_profile_for_current_user();
    log("语言配置已禁用");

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

/// 仅启用（出现在切换列表），不改变当前激活的输入法。
fn enable_profile_for_current_user() {
    set_profile_enabled(true, false);
}

fn disable_profile_for_current_user() {
    set_profile_enabled(false, false);
}

/// 激活为当前输入法（用户在弹窗中选择「是」时调用）。
fn activate_profile_for_current_user() {
    set_profile_enabled(true, true);
}

fn set_profile_enabled(enable: bool, activate: bool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(profiles) = CoCreateInstance::<_, ITfInputProcessorProfiles>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let _ = profiles.EnableLanguageProfile(&TIP_CLSID, LANGID_ZH_CN, &PROFILE_GUID, enable);
            if activate {
                let _ = profiles.ActivateLanguageProfile(&TIP_CLSID, LANGID_ZH_CN, &PROFILE_GUID);
            }
        }
        windows::Win32::System::Com::CoUninitialize();
    }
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

/// 以管理员身份重启自身（UAC），成功返回 true（父进程应随即退出）。
fn relaunch_elevated() -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let params = args.join(" ");
    // 宽字符串缓冲区必须存活到 ShellExecuteExW 调用之后：
    // SHELLEXECUTEINFOW 只存裸指针，把临时 Vec 的指针存进结构体会变成悬垂指针。
    let exe_w = wide(&exe.to_string_lossy());
    let params_w = wide(&params);
    let verb = w!("runas");
    unsafe {
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: windows::Win32::UI::Shell::SEE_MASK_DEFAULT,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(exe_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut sei).is_ok()
    }
}
