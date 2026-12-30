//! 安装完成对话框。使用系统对话框消息循环处理键盘、Tab 和 Esc。
#![allow(unsafe_op_in_unsafe_fn)]
use crate::ui::*;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::w;
const WIDTH: i32 = 414;
const HEIGHT: i32 = 210;
const BUTTON_Y: i32 = 148;
const BUTTON_H: i32 = 38;
const BUTTON_W: i32 = 110;
const PRIMARY: i32 = 276;
const SECONDARY: i32 = 156;

#[repr(C, align(4))]
struct Template {
    header: DLGTEMPLATE,
    menu: u16,
    class: u16,
    title: u16,
}
pub(super) fn run_dialog(callback: DLGPROC) -> isize {
    unsafe {
        let template = Template {
            header: DLGTEMPLATE {
                style: WS_POPUP.0
                    | WS_CAPTION.0
                    | WS_SYSMENU.0
                    | WS_CLIPCHILDREN.0
                    | DS_CENTER as u32,
                cx: 220,
                cy: 110,
                ..Default::default()
            },
            menu: 0,
            class: 0,
            title: 0,
        };
        DialogBoxIndirectParamW(None, &template.header, None, callback, LPARAM(0))
    }
}
pub fn prompt() -> bool {
    match run_dialog(Some(dialog)) {
        1 => true,
        -1 => {
            super::msg_box(
                "Hyacinth 已安装。是否立即切换？\n\n稍后可按 Win + 空格 切换。",
                MB_YESNO | MB_ICONINFORMATION,
            ) == IDYES
        }
        _ => false,
    }
}
unsafe fn initialize(hwnd: HWND, s: Scale) -> windows_core::Result<()> {
    SetWindowTextW(hwnd, w!("Hyacinth 安装完成"))?;
    let mut outer = RECT::default();
    let mut client = RECT::default();
    GetWindowRect(hwnd, &mut outer)?;
    GetClientRect(hwnd, &mut client)?;
    let dx = s.px(WIDTH) - client.right;
    let dy = s.px(HEIGHT) - client.bottom;
    SetWindowPos(
        hwnd,
        None,
        outer.left - dx / 2,
        outer.top - dy / 2,
        outer.right - outer.left + dx,
        outer.bottom - outer.top + dy,
        SWP_NOZORDER,
    )?;
    for (x, id, title) in [
        (PRIMARY, IDOK, w!("立即切换")),
        (SECONDARY, IDCANCEL, w!("稍后")),
    ] {
        let button = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            title,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            s.px(x),
            s.px(BUTTON_Y),
            s.px(BUTTON_W),
            s.px(BUTTON_H),
            Some(hwnd),
            Some(HMENU(id.0 as usize as _)),
            None,
            None,
        )?;
        if id == IDOK {
            let _ = SetFocus(Some(button));
        }
    }
    Ok(())
}
unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    let scale = Scale(GetDpiForWindow(hwnd).max(96) as i32);
    match msg {
        WM_INITDIALOG => {
            if initialize(hwnd, scale).is_err() {
                let _ = EndDialog(hwnd, -1);
            }
            return 0;
        }
        WM_COMMAND => {
            let id = wp.0 & 0xffff;
            if id == 1 || id == 2 {
                let _ = EndDialog(hwnd, id as isize);
            } else {
                return 0;
            }
        }
        WM_CLOSE => {
            let _ = EndDialog(hwnd, 2);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            buffered(dc, scale, WIDTH, HEIGHT, body);
            let _ = EndPaint(hwnd, &ps);
        }
        WM_DRAWITEM if lp.0 != 0 => {
            let info = &*(lp.0 as *const DRAWITEMSTRUCT);
            let state = info.itemState;
            let mut c = Canvas::new(info.hDC, scale);
            button(&mut c, 0, 0, info.CtlID == 1, state.0 & ODS_SELECTED.0 != 0);
            if state.0 & ODS_FOCUS.0 != 0 && state.0 & ODS_NOFOCUSRECT.0 == 0 {
                let mut r = info.rcItem;
                let _ = InflateRect(&mut r, -4, -4);
                let _ = DrawFocusRect(info.hDC, &r);
            }
        }
        _ => return 0,
    }
    1
}
fn body(c: &mut Canvas) {
    c.panel([0, 0, WIDTH, HEIGHT], 0, PAPER);
    c.panel([28, 26, 54, 54], 15, LILAC);
    c.flower(39, 33, 2);
    c.text([99, 22, 295, 34], "Hyacinth 已安装", 22, 600, INK, DT_LEFT);
    c.text(
        [100, 56, 286, 26],
        "要立即开始使用吗？",
        14,
        400,
        MUTED,
        DT_LEFT,
    );
    c.text([28, 95, 52, 26], "也可按", 14, 400, MUTED, DT_LEFT);
    c.panel([78, 96, 47, 24], 6, LILAC);
    c.text([78, 96, 47, 24], "Win", 13, 600, ACCENT, DT_CENTER);
    c.text([125, 95, 22, 26], "+", 14, 400, MUTED, DT_CENTER);
    c.panel([147, 96, 48, 24], 6, LILAC);
    c.text([147, 96, 48, 24], "空格", 13, 600, ACCENT, DT_CENTER);
    c.text(
        [203, 95, 190, 26],
        "随时切换到 Hyacinth。",
        14,
        400,
        MUTED,
        DT_LEFT,
    );
}
fn button(c: &mut Canvas, x: i32, y: i32, primary: bool, pressed: bool) {
    let area = [x, y, BUTTON_W, BUTTON_H];
    c.panel(area, 0, PAPER);
    let fill = match (primary, pressed) {
        (true, true) => 0x413ba9,
        (true, false) => ACCENT,
        (false, true) => LINE,
        _ => 0xf2f3f9,
    };
    c.panel(area, 9, fill);
    c.text(
        area,
        if primary { "立即切换" } else { "稍后" },
        15,
        600,
        if primary { PAPER } else { INK },
        DT_CENTER,
    );
}
#[test]
fn preview_installer() {
    preview("installed", WIDTH, HEIGHT, |c| {
        body(c);
        button(c, PRIMARY, BUTTON_Y, true, false);
        button(c, SECONDARY, BUTTON_Y, false, false);
    });
}
