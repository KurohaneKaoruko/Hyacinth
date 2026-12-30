//! 当前用户的设置页。控件使用原生下拉框，取消不写入文件。
#![allow(unsafe_op_in_unsafe_fn)]
use super::{ui::*, wide};
use ime_core::mode::{InputMode, ShuangpinScheme};
use ime_core::settings::{ConfigStore, Layout, Settings};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{PCWSTR, Result, w};
const WIDTH: i32 = 440;
const HEIGHT: i32 = 442;
const LABELS: [&str; 6] = [
    "输入模式",
    "双拼方案",
    "候选排列",
    "每页候选数",
    "候选字号",
    "Shift 切换中英文",
];
fn choices() -> [Vec<String>; 6] {
    [
        InputMode::ALL.map(|m| m.label().to_owned()).to_vec(),
        ShuangpinScheme::ALL.map(|m| m.label().to_owned()).to_vec(),
        vec!["竖向排列".into(), "横向排列".into()],
        (1..=9).map(|n| format!("{n} 个")).collect(),
        (14..=24).map(|n| n.to_string()).collect(),
        vec!["开启".into(), "关闭".into()],
    ]
}
fn selections(s: &Settings) -> [usize; 6] {
    [
        InputMode::ALL
            .iter()
            .position(|v| *v == s.mode)
            .unwrap_or(0),
        ShuangpinScheme::ALL
            .iter()
            .position(|v| *v == s.scheme)
            .unwrap_or(0),
        usize::from(s.layout == Layout::Horizontal),
        s.page_size.clamp(1, 9) as usize - 1,
        s.font_size.clamp(14, 24) as usize - 14,
        usize::from(!s.shift_toggle),
    ]
}
fn decode(v: [usize; 6]) -> Option<Settings> {
    Some(Settings {
        mode: *InputMode::ALL.get(v[0])?,
        scheme: *ShuangpinScheme::ALL.get(v[1])?,
        layout: *[Layout::Vertical, Layout::Horizontal].get(v[2])?,
        page_size: (v[3] + 1) as u32,
        font_size: (v[4] + 14) as u32,
        shift_toggle: v[5] == 0,
    })
}
unsafe fn select(hwnd: HWND, s: &Settings) {
    for (i, index) in selections(s).into_iter().enumerate() {
        SendDlgItemMessageW(hwnd, 100 + i as i32, CB_SETCURSEL, WPARAM(index), LPARAM(0));
    }
}
unsafe fn save(hwnd: HWND) -> std::io::Result<()> {
    let mut values = [0; 6];
    for (i, v) in values.iter_mut().enumerate() {
        let n = SendDlgItemMessageW(hwnd, 100 + i as i32, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
        if n < 0 {
            return Err(std::io::Error::other("请完成所有选项"));
        }
        *v = n as usize;
    }
    ConfigStore::default_store()
        .save(&decode(values).ok_or_else(|| std::io::Error::other("选项无效"))?)
}
unsafe fn init(hwnd: HWND, s: Scale) -> Result<()> {
    SetWindowTextW(hwnd, w!("Hyacinth 设置"))?;
    let (mut outer, mut client) = (RECT::default(), RECT::default());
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
    let font = CreateFontW(
        -s.px(15),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        w!("Microsoft YaHei UI"),
    );
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, font.0 as isize);
    let control = |class, title, style, x, y, width, height, id: usize| -> Result<HWND> {
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            title,
            WS_CHILD | WS_TABSTOP | WS_VISIBLE | WINDOW_STYLE(style),
            s.px(x),
            s.px(y),
            s.px(width),
            s.px(height),
            Some(hwnd),
            Some(HMENU(id as _)),
            None,
            None,
        )?;
        SendMessageW(
            h,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        Ok(h)
    };
    for (i, entries) in choices().iter().enumerate() {
        let combo = control(
            w!("COMBOBOX"),
            PCWSTR::null(),
            CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0,
            196,
            90 + i as i32 * 46,
            216,
            240,
            100 + i,
        )?;
        for label in entries {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                None,
                Some(LPARAM(wide(label).as_ptr() as isize)),
            );
        }
    }
    control(w!("BUTTON"), w!("恢复默认"), 0, 28, 384, 100, 34, 3)?;
    control(w!("BUTTON"), w!("修复输入法"), 0, 136, 384, 100, 34, 4)?;
    control(w!("BUTTON"), w!("取消"), 0, 244, 384, 68, 34, 2)?;
    control(
        w!("BUTTON"),
        w!("保存"),
        BS_DEFPUSHBUTTON as u32,
        320,
        384,
        92,
        34,
        1,
    )?;
    select(
        hwnd,
        &ConfigStore::default_store().load().unwrap_or_default(),
    );
    Ok(())
}
fn paint(c: &mut Canvas) {
    c.panel([0, 0, WIDTH, HEIGHT], 0, PAPER);
    c.panel([26, 19, 46, 46], 12, LILAC);
    c.flower(33, 22, 2);
    c.text([86, 14, 312, 33], "Hyacinth 设置", 20, 600, INK, DT_LEFT);
    c.text(
        [87, 45, 320, 22],
        "保存后，下次输入时生效。",
        13,
        400,
        MUTED,
        DT_LEFT,
    );
    for (i, label) in LABELS.iter().enumerate() {
        c.text(
            [28, 88 + i as i32 * 46, 166, 30],
            label,
            15,
            400,
            INK,
            DT_LEFT,
        );
    }
    c.panel([28, 363, 384, 1], 0, LINE);
}
unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> isize {
    let scale = Scale(GetDpiForWindow(hwnd).max(96) as i32);
    match msg {
        WM_INITDIALOG => {
            if init(hwnd, scale).is_err() {
                let _ = EndDialog(hwnd, -1);
            }
        }
        WM_COMMAND => match wp.0 & 0xffff {
            1 => match save(hwnd) {
                Ok(()) => {
                    let _ = EndDialog(hwnd, 1);
                }
                Err(e) => {
                    super::msg_box(&format!("设置保存失败：{e}"), MB_OK | MB_ICONERROR);
                }
            },
            2 => {
                let _ = EndDialog(hwnd, 2);
            }
            3 => select(hwnd, &Settings::default()),
            4 => {
                super::repair(false);
            }
            _ => return 0,
        },
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            buffered(dc, scale, WIDTH, HEIGHT, paint);
            let _ = EndPaint(hwnd, &ps);
        }
        WM_NCDESTROY => {
            let f = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if f != 0 {
                let _ = DeleteObject(HGDIOBJ(f as _));
            }
            return 0;
        }
        _ => return 0,
    }
    1
}
pub fn open() {
    if super::complete::run_dialog(Some(dialog)) == -1 {
        super::msg_box("无法打开 Hyacinth 设置。", MB_OK | MB_ICONERROR);
    }
}
#[test]
fn settings_controls_roundtrip() {
    let mut s = Settings::default();
    for mode in InputMode::ALL {
        s.mode = mode;
        s.layout = Layout::Horizontal;
        s.shift_toggle = false;
        s.font_size = 22;
        s.page_size = 5;
        assert_eq!(decode(selections(&s)).unwrap(), s);
    }
}
