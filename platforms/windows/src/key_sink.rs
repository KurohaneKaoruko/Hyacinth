//! 键盘事件池：按键状态机（组字 / 选词 / 翻页 / 中英切换 / 模式热键）。
//!
//! **职责划分**：本模块只做「按键 → 引擎状态 + 待落定内容」的翻译，
//! 写文档交给异步编辑会话（`edit`）；每个回调只做一次引擎访问
//!（`state::with_engine`），并以 `state::catch` 拦截 panic。

use std::rc::Rc;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::TextServices::{ITfContext, ITfKeyEventSink, ITfKeyEventSink_Impl};
use windows_core::{BOOL, Result, implement};

use crate::engine::Engine;
use crate::session::Session;
use crate::{candidate_window, edit, state};

#[implement(ITfKeyEventSink)]
pub struct KeySink {
    session: Rc<Session>,
}

impl KeySink {
    pub fn new(session: Rc<Session>) -> Self {
        Self { session }
    }
}

impl ITfKeyEventSink_Impl for KeySink_Impl {
    fn OnSetFocus(&self, foreground: BOOL) -> Result<()> {
        state::catch(|| {
            if !foreground.as_bool() {
                candidate_window::hide(self.session.hwnd.get());
            }
            self.session.shift_down.set(false);
            self.session.shift_tainted.set(false);
        });
        Ok(())
    }

    fn OnTestKeyDown(
        &self,
        _context: windows_core::Ref<'_, ITfContext>,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        let vk = (wparam.0 & 0xFF) as u32;
        if vk == 0x10 {
            if !self.session.shift_down.replace(true) {
                self.session
                    .shift_tainted
                    .set(ctrl_down() || unsafe { GetKeyState(0x12) < 0 });
            }
        } else if self.session.shift_down.get() {
            self.session.shift_tainted.set(true);
        }
        let want = state::catch(|| {
            state::with_engine(|engine| wants_key(&self.session, engine, vk)).unwrap_or(false)
        });
        Ok(BOOL::from(want))
    }

    fn OnTestKeyUp(
        &self,
        _context: windows_core::Ref<'_, ITfContext>,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        Ok(BOOL::from(
            wparam.0 == 0x10 && self.session.shift_down.get(),
        ))
    }

    fn OnKeyDown(
        &self,
        context: windows_core::Ref<'_, ITfContext>,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        let handled = state::catch(|| {
            let Some(context) = context.ok().ok().cloned() else {
                return false;
            };
            let vk = (wparam.0 & 0xFF) as u32;
            self.session.cache_active_view(&context);
            self.session.cache_context(&context);
            let handled =
                state::with_engine(|engine| handle_key(&self.session, engine, &context, vk))
                    .unwrap_or(false);
            // 有待落定内容（组字串或上屏文本）就请求异步编辑会话
            let pending = self.session.pending.borrow().preedit.is_some();
            if pending {
                if let Err(err) = edit::request_update(&self.session, &context) {
                    edit::report_failure(err.code());
                    self.session.pending.take();
                    state::with_engine(|e| e.clear());
                    candidate_window::hide(self.session.hwnd.get());
                    return false;
                }
            }
            handled
        });
        Ok(BOOL::from(handled))
    }

    fn OnKeyUp(
        &self,
        _context: windows_core::Ref<'_, ITfContext>,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        let vk = (wparam.0 & 0xFF) as u32;
        if vk == 0x10 {
            // 单击 Shift：按下期间无其他按键 → 中英切换
            state::catch(|| {
                let toggle = {
                    let was_down = self.session.shift_down.get();
                    let tainted = self.session.shift_tainted.get();
                    self.session.shift_down.set(false);
                    self.session.shift_tainted.set(false);
                    was_down && !tainted
                };
                if toggle
                    && state::with_engine(|e| {
                        if e.is_empty() {
                            e.reload_settings();
                        }
                        e.settings.shift_toggle
                    })
                    .unwrap_or(false)
                {
                    self.session.english.set(!self.session.english.get());
                    state::with_engine(|engine| refresh(&self.session, engine));
                }
            });
        }
        Ok(BOOL::from(false))
    }

    fn OnPreservedKey(
        &self,
        _context: windows_core::Ref<'_, ITfContext>,
        _rguidkey: *const windows_core::GUID,
    ) -> Result<BOOL> {
        Ok(BOOL::from(false))
    }
}

/// 该键是否打算吃掉（OnTestKeyDown 用）。
fn wants_key(session: &Session, engine: &mut Engine, vk: u32) -> bool {
    if vk == 0xC0 && ctrl_down() {
        return true;
    }
    if session.english.get() && (0x41..=0x5A).contains(&vk) {
        engine.reload_settings();
        if !engine.settings.shift_toggle {
            session.english.set(false);
        }
    }
    if session.english.get() || ctrl_down() || unsafe { GetKeyState(0x12) < 0 } {
        return false;
    }
    match vk {
        0x41..=0x5A => true,
        0x08 | 0x31..=0x39 | 0x20 | 0x0D | 0x1B | 0xBD | 0xBB => !engine.is_empty(),
        _ => false,
    }
}

fn handle_key(session: &Session, engine: &mut Engine, _context: &ITfContext, vk: u32) -> bool {
    if !wants_key(session, engine, vk) {
        return false;
    }
    // Ctrl+` 循环切换输入模式（模式名在候选窗页脚显示）
    if vk == 0xC0 && ctrl_down() {
        engine.cycle_mode();
        session.pending.borrow_mut().preedit = Some(String::new());
        candidate_window::hide(session.hwnd.get());
        return true;
    }

    match vk {
        // 字母 → 组字
        0x41..=0x5A => {
            let ch = (b'a' + (vk - 0x41) as u8) as char;
            engine.push(ch);
            session.pending.borrow_mut().preedit = Some(engine.raw.clone());
            refresh(session, engine);
            true
        }
        // 数字 1-9 → 选词
        0x31..=0x39 => {
            let pick = (vk - 0x31) as usize;
            let Some((text, _)) = engine.page_items().0.get(pick) else {
                return false;
            };
            session.pending.borrow_mut().commit(text);
            engine.clear();
            refresh(session, engine);
            true
        }
        0x20 | 0x0D => {
            let selected = if vk == 0x20 {
                engine.page_items().0.first().map(|item| item.0.clone())
            } else {
                None
            };
            session
                .pending
                .borrow_mut()
                .commit(selected.as_deref().unwrap_or(&engine.raw));
            engine.clear();
            refresh(session, engine);
            true
        }
        0x1B | 0x08 => {
            if vk == 0x1B {
                engine.clear()
            } else {
                engine.backspace()
            }
            session.pending.borrow_mut().preedit = Some(engine.raw.clone());
            refresh(session, engine);
            true
        }
        // 翻页：`-` 上一页、`=` 下一页
        0xBD | 0xBB => {
            engine.turn_page(vk == 0xBB);
            refresh(session, engine);
            true
        }
        _ => false,
    }
}

/// 候选窗刷新（按键路径与编辑会话回调共用）。
pub fn refresh(session: &Session, engine: &mut Engine) {
    if engine.is_empty() || session.english.get() {
        candidate_window::hide(session.hwnd.get());
        return;
    }
    let mode = engine.settings.mode.label();
    let raw = engine.raw.clone();
    let horizontal = engine.settings.layout == ime_core::settings::Layout::Horizontal;
    let font = engine.settings.font_size.clamp(14, 24) as i32;
    let (items, page, total) = engine.page_items();
    let words = items.iter().map(|(text, _)| text.clone()).collect();
    candidate_window::show(
        &session.hwnd,
        candidate_window::Candidates {
            raw,
            words,
            horizontal,
            font,
            mode,
            page,
            total,
        },
        session.anchor.get(),
    );
}

/// 编辑会话写入完成后重新定位候选窗（此时组字矩形才是最新位置）。
pub fn reposition_candidates(session: &Session) {
    state::with_engine(|engine| refresh(session, engine));
}

fn ctrl_down() -> bool {
    (unsafe { GetKeyState(0x11) } as u16) & 0x8000 != 0
}
