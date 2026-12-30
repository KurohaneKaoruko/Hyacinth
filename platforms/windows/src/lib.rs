//! Hyacinth Windows 前端：TSF 文本服务。
//!
//! 模块：
//! - [`engine`]：ime-core 桥接（词典 / 设置 / 组字器）
//! - [`composition`] / [`edit`]：组字与异步编辑会话
//! - [`key_sink`]：键盘事件池（按键状态机）
//! - [`candidate_window`]：候选窗（WS_POPUP 自绘）
//! - [`session`]：按键与编辑回调共享的组字会话状态
//! - [`registry`]：TSF 注册 / 注销
//!
//! **健壮性**：所有 COM 回调经 `state::catch` 拦截 panic——输入法崩溃
//! 不允许带走宿主应用。

#![cfg(windows)]

mod candidate_window;
mod composition;
mod edit;
mod engine;
mod key_sink;
mod registry;
mod session;
mod state;
mod ui;

use std::rc::Rc;

use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, E_POINTER, S_FALSE, S_OK};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::UI::TextServices::{
    ITfKeyEventSink, ITfKeystrokeMgr, ITfTextInputProcessor_Impl, ITfTextInputProcessorEx,
    ITfTextInputProcessorEx_Impl, ITfThreadMgr,
};
use windows_core::{BOOL, HRESULT, Interface, Result, implement};

mod identity;
pub use identity::*;
/// 文本服务对象：负责激活 / 停用。
#[implement(ITfTextInputProcessorEx)]
pub struct TipService {
    session: Rc<session::Session>,
    keys: std::cell::RefCell<Option<ITfKeystrokeMgr>>,
}

impl TipService {
    fn new() -> (Rc<session::Session>, Self) {
        let session = Rc::new(session::Session::new());
        let slf = Self {
            session: Rc::clone(&session),
            keys: Default::default(),
        };
        (session, slf)
    }
}

impl ITfTextInputProcessorEx_Impl for TipService_Impl {
    fn ActivateEx(
        &self,
        ptim: windows_core::Ref<'_, ITfThreadMgr>,
        tid: u32,
        _flags: u32,
    ) -> Result<()> {
        self.Activate(ptim, tid)
    }
}
impl ITfTextInputProcessor_Impl for TipService_Impl {
    fn Activate(&self, ptim: windows_core::Ref<'_, ITfThreadMgr>, tid: u32) -> Result<()> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let keys = ptim.ok()?.cast::<ITfKeystrokeMgr>()?;
            if self.keys.borrow().is_some() {
                self.Deactivate()?;
            }
            if !state::init_engine() {
                return Err(windows_core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "Hyacinth dictionary unavailable",
                ));
            }
            self.session.tid.set(tid);
            self.session.english.set(false);
            *self.session.sink.borrow_mut() = Some(composition::CompSink.into());
            let sink: ITfKeyEventSink = key_sink::KeySink::new(self.session.clone()).into();
            if let Err(e) = unsafe { keys.AdviseKeyEventSink(tid, &sink, true) } {
                state::drop_engine();
                self.session.sink.borrow_mut().take();
                return Err(e);
            }
            self.keys.replace(Some(keys));
            Ok(())
        }))
        .unwrap_or_else(|_| Err(windows::Win32::Foundation::E_FAIL.into()))
        .inspect_err(|e| edit::report_error("activation", e.code()))
    }

    fn Deactivate(&self) -> Result<()> {
        state::catch(|| {
            let Some(keys) = self.keys.take() else { return };
            unsafe {
                let _ = keys.UnadviseKeyEventSink(self.session.tid.get());
            }
            // 敲了一半的组字串原样落定，再收会话
            let raw = state::with_engine(|e| e.raw.clone()).unwrap_or_default();
            if !raw.is_empty()
                && let Some(context) = self.session.context.borrow().as_ref().cloned()
            {
                self.session.pending.borrow_mut().commit(&raw);
                let _ = edit::request_update(&self.session, &context);
            }
            self.session.sink.borrow_mut().take();
            candidate_window::destroy(self.session.hwnd.replace(0));
            self.session.anchor.set(None);
            state::drop_engine();
        });
        Ok(())
    }
}

// —— COM 自注册导出 ——

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    // 输入法 DLL 常驻宿主进程属正常形态；返回 S_FALSE 防止使用中被卸载
    S_FALSE
}

#[unsafe(no_mangle)]
extern "system" fn DllGetClassObject(
    rclsid: *const windows_core::GUID,
    riid: *const windows_core::GUID,
    ppv: *mut *mut core::ffi::c_void,
) -> HRESULT {
    unsafe {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_POINTER;
        }
        if *rclsid != TIP_CLSID {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = ClassFactory.into();
        factory.query(riid, ppv)
    }
}

const SELFREG_E_CLASS: HRESULT = HRESULT(0x8004_0211u32 as i32);

#[unsafe(no_mangle)]
extern "system" fn DllRegisterServer() -> HRESULT {
    if registry::register() {
        S_OK
    } else {
        SELFREG_E_CLASS
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllUnregisterServer() -> HRESULT {
    registry::unregister();
    S_OK
}

// —— IClassFactory ——

#[implement(IClassFactory)]
struct ClassFactory;

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(
        &self,
        _outer: windows_core::Ref<'_, windows_core::IUnknown>,
        riid: *const windows_core::GUID,
        ppv: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        unsafe {
            let (session, slf) = TipService::new();
            let tip: ITfTextInputProcessorEx = slf.into();
            // TipService 内部已持有会话引用，这里释放多余的一份
            drop(session);
            let hr = tip.query(riid, ppv);
            if hr.is_ok() {
                Ok(())
            } else {
                Err(windows_core::Error::from_hresult(hr))
            }
        }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[test]
#[ignore = "requires desktop TSF, HYACINTH_DICT and an isolated HYACINTH_CONFIG_DIR"]
fn native_tsf_input() -> Result<()> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::TextServices::*;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let mgr: ITfThreadMgr =
            CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).unwrap();
        let tid = mgr.Activate().unwrap();
        let (session, service) = TipService::new();
        let tip: ITfTextInputProcessorEx = service.into();
        let _base = tip.cast::<ITfTextInputProcessor>().unwrap();
        let doc = mgr.CreateDocumentMgr().unwrap();
        let mut context = None;
        let mut cookie = 0;
        doc.CreateContext(tid, 0, None, &mut context, &mut cookie)
            .unwrap();
        let ctx = context.unwrap();
        doc.Push(&ctx).unwrap();
        mgr.SetFocus(&doc).unwrap();
        assert!(state::init_engine());
        session.tid.set(tid);
        session.sink.replace(Some(composition::CompSink.into()));
        assert!(std::env::var_os("HYACINTH_CONFIG_DIR").is_some());
        for n in 1..=2 {
            use ime_core::settings::*;
            let settings = Settings {
                layout: if n == 1 {
                    Layout::Vertical
                } else {
                    Layout::Horizontal
                },
                page_size: 5,
                ..Default::default()
            };
            ConfigStore::default_store().save(&settings).unwrap();
            let sink: ITfKeyEventSink = key_sink::KeySink::new(session.clone()).into();
            for key in b"NIHAO" {
                assert!(
                    sink.OnKeyDown(&ctx, WPARAM(*key as usize), LPARAM(1))
                        .unwrap()
                        .as_bool()
                );
            }
            assert_ne!(session.hwnd.get(), 0);
            assert!(
                IsWindowVisible(windows::Win32::Foundation::HWND(session.hwnd.get() as _))
                    .as_bool()
            );
            assert_eq!(state::with_engine(|e| e.settings.clone()), Some(settings));
            assert_eq!(
                state::with_engine(|e| e.page_items().0[0].0.clone()).as_deref(),
                Some("你好")
            );
            assert!(
                sink.OnKeyDown(&ctx, WPARAM(32), LPARAM(1))
                    .unwrap()
                    .as_bool()
            );
            use windows::Win32::UI::WindowsAndMessaging::*;
            let mut msg = MSG::default();
            for _ in 0..50 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                if session.pending.borrow().preedit.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(read_document(&ctx, tid), "你好".repeat(n));
            candidate_window::destroy(session.hwnd.replace(0));
        }
        doc.Pop(TF_POPF_ALL).unwrap();
        mgr.Deactivate().unwrap();
    }
    Ok(())
}

#[cfg(test)]
fn read_document(ctx: &windows::Win32::UI::TextServices::ITfContext, tid: u32) -> String {
    use windows::Win32::UI::TextServices::*;
    unsafe {
        #[implement(ITfEditSession)]
        struct ReadText {
            ctx: ITfContext,
            text: Rc<std::cell::RefCell<String>>,
        }
        impl ITfEditSession_Impl for ReadText_Impl {
            fn DoEditSession(&self, ec: u32) -> Result<()> {
                unsafe {
                    let range = self.ctx.GetStart(ec)?;
                    range.ShiftEndToRange(ec, &self.ctx.GetEnd(ec)?, TF_ANCHOR_END)?;
                    let mut buf = [0u16; 32];
                    let mut count = 0;
                    range.GetText(ec, 0, &mut buf, &mut count)?;
                    self.text
                        .replace(String::from_utf16_lossy(&buf[..count as usize]));
                    Ok(())
                }
            }
        }
        let text = Rc::new(std::cell::RefCell::new(String::new()));
        let reader: ITfEditSession = ReadText {
            ctx: ctx.clone(),
            text: text.clone(),
        }
        .into();
        ctx.RequestEditSession(tid, &reader, TF_ES_SYNC | TF_ES_READ)
            .unwrap()
            .ok()
            .unwrap();

        let value = text.borrow().clone();
        value
    }
}

#[test]
#[ignore = "requires installed Hyacinth and isolated HYACINTH_CONFIG_DIR"]
fn registered_tsf() -> Result<()> {
    use ime_core::settings::*;
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Com::*,
        UI::{TextServices::*, WindowsAndMessaging::*},
    };
    assert!(std::env::var_os("HYACINTH_CONFIG_DIR").is_some());
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let mgr: ITfThreadMgr =
            CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).unwrap();
        let tid = mgr.Activate().unwrap();
        let host = CreateWindowExW(
            Default::default(),
            windows_core::w!("STATIC"),
            windows_core::w!("Hyacinth TSF Test"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            60,
            60,
            360,
            160,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let _ = SetForegroundWindow(host);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(host));
        let profiles: ITfInputProcessorProfileMgr =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER).unwrap();
        profiles
            .ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                LANGID_ZH_CN,
                &TIP_CLSID,
                &PROFILE_GUID,
                Default::default(),
                TF_IPPMF_FORPROCESS | TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE,
            )
            .unwrap();
        let doc = mgr.CreateDocumentMgr().unwrap();
        let mut context = None;
        let mut cookie = 0;
        doc.CreateContext(tid, 0, None, &mut context, &mut cookie)
            .unwrap();
        let ctx = context.unwrap();
        doc.Push(&ctx).unwrap();
        mgr.SetFocus(&doc).unwrap();
        let keys = mgr.cast::<ITfKeystrokeMgr>().unwrap();
        let pump = || {
            let mut msg = MSG::default();
            for _ in 0..10 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        pump();
        let mut active = TF_INPUTPROCESSORPROFILE::default();
        profiles
            .GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut active)
            .unwrap();
        assert_eq!(active.clsid, TIP_CLSID);
        eprintln!(
            "foreground {:?}, focus {:?}, module {:?}",
            keys.GetForeground(),
            mgr.IsThreadFocus(),
            windows::Win32::System::LibraryLoader::GetModuleHandleW(windows_core::w!(
                "hyacinth_windows.dll"
            ))
        );
        mgr.SetFocus(&doc).unwrap();
        for (i, layout) in [Layout::Vertical, Layout::Horizontal]
            .into_iter()
            .enumerate()
        {
            ConfigStore::default_store()
                .save(&Settings {
                    layout,
                    page_size: 5,
                    ..Default::default()
                })
                .unwrap();
            for &key in b"NIHAO " {
                let wp = WPARAM(key as usize);
                let lp = LPARAM(1);
                assert!(
                    keys.TestKeyDown(wp, lp).unwrap().as_bool(),
                    "TestKeyDown {key}"
                );
                assert!(keys.KeyDown(wp, lp).unwrap().as_bool(), "KeyDown {key}");
                pump();
                if key == b'O' {
                    let window = FindWindowW(
                        windows_core::w!("HyacinthCandidateWnd"),
                        windows_core::w!("Hyacinth 候选"),
                    )
                    .unwrap();
                    assert!(IsWindowVisible(window).as_bool());
                    let mut rect = Default::default();
                    GetWindowRect(window, &mut rect).unwrap();
                    eprintln!("{layout:?} {rect:?}");
                }
            }
            assert_eq!(read_document(&ctx, tid), "你好".repeat(i + 1));
        }
        doc.Pop(TF_POPF_ALL).unwrap();
        mgr.Deactivate().unwrap();
    }
    Ok(())
}
