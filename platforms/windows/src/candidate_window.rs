//! 不激活宿主外的窗口。绘制只读取当前线程的候选快照。
#![allow(unsafe_op_in_unsafe_fn)]
use crate::ui::*;
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{PCWSTR, w};

const CLASS: PCWSTR = w!("HyacinthCandidateWnd");
const ROW: i32 = 33;
const HEAD: i32 = 42;
const FOOT: i32 = 38;
pub struct Candidates {
    pub raw: String,
    pub horizontal: bool,
    pub font: i32,
    pub words: Vec<String>,
    pub mode: &'static str,
    pub page: usize,
    pub total: usize,
}
struct Frame {
    data: Candidates,
    cells: Vec<(i32, i32, i32)>,
    scale: Scale,
    width: i32,
    height: i32,
}
thread_local! {static FRAME:RefCell<Option<Frame>>=const{RefCell::new(None)};}
fn handle(id: isize) -> HWND {
    HWND(id as _)
}
unsafe fn ensure(slot: &Cell<isize>) -> Option<HWND> {
    if slot.get() != 0 {
        return Some(handle(slot.get()));
    }
    let instance = GetModuleHandleW(PCWSTR::null()).ok()?.into();
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance,
        lpszClassName: CLASS,
        ..Default::default()
    });
    let window = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        CLASS,
        w!("Hyacinth 候选"),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance),
        None,
    )
    .inspect_err(|e| crate::edit::report_error("candidate window", e.code()))
    .ok()?;
    slot.set(window.0 as isize);
    Some(window)
}
fn place(a: RECT, work: RECT, w: i32, h: i32, gap: i32) -> (i32, i32) {
    let below = a.bottom + gap;
    let above = a.top - gap - h;
    let y = if below + h > work.bottom && above >= work.top {
        above
    } else {
        below
    };
    (
        a.left.clamp(work.left, (work.right - w).max(work.left)),
        y.clamp(work.top, (work.bottom - h).max(work.top)),
    )
}
pub fn show(slot: &Cell<isize>, data: Candidates, anchor: Option<RECT>) {
    unsafe {
        let Some(window) = ensure(slot) else { return };
        let a = anchor.unwrap_or_else(|| {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            RECT {
                left: p.x,
                right: p.x,
                top: p.y,
                bottom: p.y + 12,
            }
        });
        let monitor = MonitorFromRect(&a, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let work = info.rcWork;
        let scale = Scale(dx.clamp(96, 768) as i32);
        let dc = GetDC(Some(window));
        let mut canvas = Canvas::new(dc, scale);
        let (width, height, cells) =
            layout(&mut canvas, &data, scale.logical(work.right - work.left));
        drop(canvas);
        ReleaseDC(Some(window), dc);
        let max_dpi = ((work.bottom - work.top) * 96 / height).max(1);
        let scale = Scale(scale.0.min(max_dpi));
        let (w, h) = (scale.px(width), scale.px(height));
        let (x, y) = place(a, work, w, h, scale.px(6));
        let resized = FRAME.with(|f| {
            f.replace(Some(Frame {
                data,
                cells,
                scale,
                width,
                height,
            }))
            .is_none_or(|old| old.width != width || old.height != height || old.scale.0 != scale.0)
        });
        if resized {
            let r = scale.px(24);
            let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, r, r);
            if SetWindowRgn(window, Some(region), false) == 0 {
                let _ = DeleteObject(HGDIOBJ(region.0));
            }
        }
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
        .inspect_err(|e| crate::edit::report_error("show window", e.code()));
        let _ = InvalidateRect(Some(window), None, false);
    }
}
pub fn hide(id: isize) {
    if id != 0 {
        unsafe {
            let _ = ShowWindow(handle(id), SW_HIDE);
        }
    }
}
pub fn destroy(id: isize) {
    if id != 0 {
        unsafe {
            let _ = DestroyWindow(handle(id));
        }
        FRAME.with(|f| f.take());
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            FRAME.with(|f| {
                if let Some(frame) = f.borrow().as_ref() {
                    buffered(dc, frame.scale, frame.width, frame.height, |c| {
                        frame.draw(c)
                    });
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
fn layout(c: &mut Canvas, data: &Candidates, available: i32) -> (i32, i32, Vec<(i32, i32, i32)>) {
    let limit = available
        .min(if data.horizontal { 960 } else { 480 })
        .max(64);
    let mut width = (c.measure(&data.raw, 15, 600) + 72).max(222).min(limit);
    let mut cells = Vec::with_capacity(data.words.len());
    let (mut x, mut y) = (7, HEAD);
    for word in &data.words {
        let cell = (c.measure(word, data.font, 600) + 49).min(limit - 14);
        if x > 7 && (!data.horizontal || x + cell + 7 > limit) {
            x = 7;
            y += ROW;
        }
        cells.push((x, y, cell));
        x += cell;
        width = width.max(x + 7);
    }
    if !data.horizontal {
        for cell in &mut cells {
            cell.2 = width - 14;
        }
    }
    (width, y + ROW + FOOT, cells)
}
impl Frame {
    fn draw(&self, c: &mut Canvas) {
        let (w, h, d) = (self.width, self.height, &self.data);
        c.panel([0, 0, w, h], 0, 0xcacbdf);
        c.panel([1, 1, w - 2, h - 2], 11, PAPER);
        c.flower(15, 11, 1);
        c.text([40, 1, w - 54, 40], &d.raw, 15, 600, ACCENT, DT_LEFT);
        if d.words.is_empty() {
            c.text(
                [16, HEAD, w - 32, ROW],
                "回车输入原文",
                14,
                400,
                MUTED,
                DT_LEFT,
            );
        }
        for (i, text) in d.words.iter().enumerate() {
            let (x, y, cell) = self.cells[i];
            let first = i == 0;
            if first {
                c.panel([x, y, cell, ROW], 8, LILAC);
            }
            c.panel(
                [x + 8, y + 7, 20, 20],
                5,
                if first { ACCENT } else { 0xf3f4f9 },
            );
            c.text(
                [x + 8, y, 20, ROW],
                &(i + 1).to_string(),
                12,
                600,
                if first { PAPER } else { MUTED },
                DT_CENTER,
            );
            c.text(
                [x + 36, y, cell - 42, ROW],
                text,
                d.font,
                if first { 600 } else { 400 },
                if first { 0x4239b4 } else { INK },
                DT_LEFT,
            );
        }
        c.panel([14, h - FOOT + 3, w - 28, 1], 0, LINE);
        c.text([16, h - 34, 52, 32], d.mode, 12, 600, MUTED, DT_LEFT);
        if d.total > 1 {
            c.text(
                [70, h - 34, w - 86, 32],
                &format!("−   {} / {}   =", d.page + 1, d.total),
                12,
                400,
                MUTED,
                DT_RIGHT,
            );
        } else {
            c.text(
                [70, h - 34, w - 86, 32],
                "Hyacinth",
                12,
                400,
                MUTED,
                DT_RIGHT,
            );
        }
    }
}
#[test]
fn bottom_right_flips_on_secondary_display() {
    let a = RECT {
        left: -18,
        top: 700,
        right: 0,
        bottom: 722,
    };
    let area = RECT {
        left: -1280,
        top: 0,
        right: 0,
        bottom: 760,
    };
    assert_eq!(place(a, area, 222, 245, 6), (-222, 449));
}
#[test]
fn preview_candidates() {
    let data = Candidates {
        raw: "nihao".into(),
        horizontal: false,
        font: 17,
        words: ["你好", "拟好", "你号", "妮好", "倪浩"]
            .map(String::from)
            .to_vec(),
        mode: "全拼",
        page: 0,
        total: 3,
    };
    let mut frame = Frame {
        data,
        cells: (0..5).map(|i| (7, HEAD + i * ROW, 208)).collect(),
        scale: Scale(96),
        width: 222,
        height: HEAD + ROW * 5 + FOOT,
    };
    preview("candidates", frame.width, frame.height, |c| frame.draw(c));
    frame.data.horizontal = true;
    preview("horizontal", 460, 113, |c| {
        let (_, wrapped, cells) = layout(c, &frame.data, 222);
        assert!(wrapped > 113 && cells.iter().all(|(x, _, w)| x + w <= 215));
        (frame.width, frame.height, frame.cells) = layout(c, &frame.data, 460);
        assert_eq!(frame.height, 113);
        frame.width = 460; // 填满固定尺寸的预览画布。
        frame.draw(c);
    });
}
