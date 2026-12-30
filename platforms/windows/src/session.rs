//! 组字会话共享状态。
//!
//! 编辑会话是**异步**的：回调可能在按键处理返回之后才执行，所以组字相关的
//! 全部状态放在 `Rc<Session>` 里，由按键处理与编辑回调共享；编辑回调总是
//! 读取「最新」的待落定内容全量应用（快速连打时自然合并）。

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::TextServices::{
    ITfComposition, ITfCompositionSink, ITfContext, ITfContextView,
};
use windows_core::BOOL;

/// 每输入线程的组字会话状态。
pub struct Session {
    /// 客户端 id（TSF Activate 给出的 tid）。
    pub tid: Cell<u32>,
    /// 候选窗句柄。
    pub hwnd: Cell<isize>,
    pub anchor: Cell<Option<RECT>>,
    /// 英文直通模式。
    pub english: Cell<bool>,
    /// Shift 单击判定。
    pub shift_down: Cell<bool>,
    pub shift_tainted: Cell<bool>,
    /// 活动视图（候选窗锚定用）。
    pub view: RefCell<Option<ITfContextView>>,
    /// 活动组字对象。
    pub composition: RefCell<Option<ITfComposition>>,
    /// 组字终止监听（TSF 持有，结束组字时回调）。
    pub sink: RefCell<Option<ITfCompositionSink>>,
    /// 组字所属上下文（停用时把剩余组字原样落定用）。
    pub context: RefCell<Option<ITfContext>>,
    pub pending: RefCell<PendingEdit>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            tid: Cell::new(0),
            hwnd: Cell::new(0),
            anchor: Cell::new(None),
            english: Cell::new(false),

            shift_down: Cell::new(false),
            shift_tainted: Cell::new(false),
            view: RefCell::new(None),
            composition: RefCell::new(None),
            sink: RefCell::new(None),
            context: RefCell::new(None),
            pending: RefCell::default(),
        }
    }

    /// 缓存活动视图。
    pub fn set_active_view(&self, view: ITfContextView) {
        *self.view.borrow_mut() = Some(view);
    }

    /// 缓存按键事件带来的上下文。
    pub fn cache_context(&self, context: &ITfContext) {
        *self.context.borrow_mut() = Some(context.clone());
    }

    /// 缓存按键事件带来的活动视图。
    pub fn cache_active_view(&self, context: &ITfContext) {
        if let Ok(view) = unsafe { context.GetActiveView() } {
            self.set_active_view(view);
        }
    }

    /// 组字区间矩形（候选窗锚定）。
    pub fn composition_rect(&self, ec: u32) -> Option<RECT> {
        let view = self.view.borrow().as_ref()?.clone();
        let composition = self.composition.borrow().as_ref()?.clone();
        let range = unsafe { composition.GetRange() }.ok()?;
        let mut rect = RECT::default();
        let mut clipped = BOOL::default();
        unsafe {
            view.GetTextExt(ec, &range, &mut rect, &mut clipped).ok()?;
        }
        (!clipped.as_bool() && rect.bottom > rect.top).then_some(rect)
    }
}

/// None 表示无需编辑，Some(空串) 明确要求撤销组字。
#[derive(Default)]
pub struct PendingEdit {
    pub committed: String,
    pub preedit: Option<String>,
}
impl PendingEdit {
    pub fn commit(&mut self, text: &str) {
        self.committed.push_str(text);
        self.preedit = Some(String::new());
    }
}

#[test]
fn consecutive_edits_preserve_commits_and_explicit_cancel() {
    let mut edit = PendingEdit::default();
    assert!(edit.preedit.is_none());
    edit.commit("你");
    edit.commit("好");
    assert_eq!(edit.committed, "你好");
    assert_eq!(edit.preedit.as_deref(), Some(""));
    edit.preedit = Some("ma".into());
    let batch = std::mem::take(&mut edit);
    assert_eq!(batch.committed, "你好");
    assert_eq!(batch.preedit.as_deref(), Some("ma"));
    assert!(edit.preedit.is_none());
}
