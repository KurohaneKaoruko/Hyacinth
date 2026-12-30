//! 安装完成页与候选窗共用的 GDI 绘制工具。坐标按 96 DPI 设计。
#![allow(unsafe_op_in_unsafe_fn)]
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows_core::w;

pub const PAPER: u32 = 0xffffff;
pub const INK: u32 = 0x242439;
pub const MUTED: u32 = 0x666981;
pub const ACCENT: u32 = 0x5852cb;
pub const LILAC: u32 = 0xefefff;
pub const LINE: u32 = 0xe5e6f0;
fn color(rgb: u32) -> COLORREF {
    COLORREF(rgb.swap_bytes() >> 8)
}

#[derive(Clone, Copy)]
pub struct Scale(pub i32);
impl Scale {
    pub fn px(self, n: i32) -> i32 {
        (n * self.0 + 48) / 96
    }
    pub fn logical(self, n: i32) -> i32 {
        (n * 96 + self.0 / 2) / self.0
    }
}

pub struct Canvas {
    pub dc: HDC,
    pub scale: Scale,
    saved: i32,
    fonts: Vec<(i32, i32, HFONT)>,
}
impl Canvas {
    pub unsafe fn new(dc: HDC, scale: Scale) -> Self {
        let saved = SaveDC(dc);
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(NULL_PEN));
        SetBkMode(dc, TRANSPARENT);
        Self {
            dc,
            scale,
            saved,
            fonts: Vec::new(),
        }
    }
    fn bounds(&self, [x, y, width, height]: [i32; 4]) -> RECT {
        let px = |v| self.scale.px(v);
        RECT {
            left: px(x),
            top: px(y),
            right: px(x + width),
            bottom: px(y + height),
        }
    }
    pub fn panel(&self, area: [i32; 4], radius: i32, fill: u32) {
        let r = self.bounds(area);
        let d = self.scale.px(radius * 2);
        unsafe {
            SetDCBrushColor(self.dc, color(fill));
            if radius == 0 {
                FillRect(self.dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
            } else {
                let _ = RoundRect(self.dc, r.left, r.top, r.right + 1, r.bottom + 1, d, d);
            }
        }
    }
    fn font(&mut self, size: i32, weight: i32) {
        unsafe {
            let font = if let Some((_, _, font)) =
                self.fonts.iter().find(|v| v.0 == size && v.1 == weight)
            {
                *font
            } else {
                let font = CreateFontW(
                    -self.scale.px(size),
                    0,
                    0,
                    0,
                    weight,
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
                self.fonts.push((size, weight, font));
                font
            };
            SelectObject(self.dc, HGDIOBJ(font.0));
        }
    }
    #[allow(dead_code)] // 仅候选窗需要测量可变长度的词条。
    pub fn measure(&mut self, text: &str, size: i32, weight: i32) -> i32 {
        self.font(size, weight);
        let mut extent = SIZE::default();
        unsafe {
            let _ = GetTextExtentPoint32W(
                self.dc,
                &text.encode_utf16().collect::<Vec<_>>(),
                &mut extent,
            );
        }
        self.scale.logical(extent.cx)
    }
    pub fn text(
        &mut self,
        area: [i32; 4],
        value: &str,
        size: i32,
        weight: i32,
        ink: u32,
        align: DRAW_TEXT_FORMAT,
    ) {
        self.font(size, weight);
        let mut rect = self.bounds(area);
        let mut text: Vec<_> = value.encode_utf16().collect();
        unsafe {
            SetTextColor(self.dc, color(ink));
            DrawTextW(
                self.dc,
                &mut text,
                &mut rect,
                align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    }
    // 三层花穗及两片叶子。
    pub fn flower(&self, x: i32, y: i32, k: i32) {
        for (dx, dy, w, h, c) in [
            (7, 9, 2, 10, 0x328479),
            (1, 14, 7, 4, 0x45a79b),
            (8, 16, 7, 4, 0x328479),
            (5, 0, 6, 6, 0x9991ff),
            (2, 4, 6, 6, 0x7972ea),
            (8, 4, 6, 6, 0x635bdd),
            (1, 9, 6, 5, 0x5852cb),
            (9, 9, 6, 5, 0x847df4),
            (5, 7, 6, 6, 0xaaa6ff),
        ] {
            self.panel([x + dx * k, y + dy * k, w * k, h * k], 3 * k, c);
        }
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = RestoreDC(self.dc, self.saved);
            for (_, _, font) in self.fonts.drain(..) {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
}

/// 先绘制到内存，整帧复制，避免按键时闪烁。
pub unsafe fn buffered(
    dc: HDC,
    scale: Scale,
    width: i32,
    height: i32,
    draw: impl FnOnce(&mut Canvas),
) {
    let (w, h) = (scale.px(width), scale.px(height));
    let mem = CreateCompatibleDC(Some(dc));
    let bmp = CreateCompatibleBitmap(dc, w, h);
    if mem.is_invalid() || bmp.is_invalid() {
        if !mem.is_invalid() {
            let _ = DeleteDC(mem);
        }
        if !bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
        }
        draw(&mut Canvas::new(dc, scale));
        return;
    }
    let old = SelectObject(mem, HGDIOBJ(bmp.0));
    draw(&mut Canvas::new(mem, scale));
    let _ = BitBlt(dc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    let _ = DeleteDC(mem);
}

#[cfg(test)]
pub fn preview(name: &str, w: i32, h: i32, render: impl FnOnce(&mut Canvas)) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut ptr = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut ptr, None, 0).unwrap();
        let old = SelectObject(dc, HGDIOBJ(bmp.0));
        render(&mut Canvas::new(dc, Scale(96)));
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts(ptr as *const u8, (w * h * 4) as usize);
        for key in [PAPER, ACCENT, LILAC] {
            assert!(
                pixels
                    .chunks_exact(4)
                    .any(|p| p[..3] == key.to_le_bytes()[..3]),
                "{name}: missing {key:x}"
            );
        }
        if let Some(dir) = std::env::var_os("HYACINTH_PREVIEW_DIR") {
            std::fs::write(
                std::path::PathBuf::from(dir).join(format!("{name}-{w}x{h}.bgra")),
                pixels,
            )
            .unwrap();
        }
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(dc);
    }
}
