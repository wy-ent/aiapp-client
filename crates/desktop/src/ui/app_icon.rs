//! 应用图标：窗口 / 任务栏图标（Windows）与 Dock 图标（macOS）。
//!
//! 图标只在 `assets/icon.png` 存一份，各平台在启动时从它生成系统要的格式：
//!
//! * **macOS**：裸二进制启动时 Dock 上是通用可执行文件图标，启动后要显式设一次
//!   `NSApplication.applicationIconImage`（.app 包由 `package-macos.sh` 组装，
//!   图标同样取自这份 PNG）；
//! * **Windows**：exe 里没有图标资源（内嵌资源要在构建期跑 `rc.exe`），gpui 建窗口
//!   时按资源 ID 1 去 load，取不到就留空 —— 窗口类没有图标，任务栏按钮就是一片空白。
//!   这里在窗口建好之后用 `WM_SETICON` 自己设上大 / 小两个图标，图标用内置 PNG
//!   现场生成（`CreateDIBSection` + `CreateIconIndirect`）；
//! * 其它平台由发行包里的 `aiapp.desktop` / `aiapp.png` 决定，不用管。

/// 图标源文件（512×512 PNG），macOS / Windows 都从这里取。
const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

/// macOS：把 Dock 图标换成应用自己的图标。
#[cfg(target_os = "macos")]
pub fn set_dock_icon() {
    use objc2::AllocAnyThread as _;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let data = NSData::with_bytes(APP_ICON_PNG);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        // SAFETY: 主线程上改 NSApplication 的图标，图像由 AppKit 持有。
        unsafe {
            app.setApplicationIconImage(Some(&image));
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_dock_icon() {}

/// Windows：给窗口设上应用图标（大图标给 Alt+Tab，小图标给任务栏按钮）。
///
/// 其它平台空实现：图标由系统从 .desktop 文件读。
pub fn apply_to_window(window: &gpui_kit::Window) {
    #[cfg(windows)]
    platform::apply_to_window(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// 把内置 PNG 缩到 `size × size`，返回 RGBA 像素（`size * size * 4` 字节）。
///
/// 解不开 PNG 时返回 `None`：图标设不上只是难看，不该让应用起不来。
fn icon_rgba(size: u32) -> Option<Vec<u8>> {
    let decoded = image::load_from_memory_with_format(APP_ICON_PNG, image::ImageFormat::Png).ok()?;
    let rgba = decoded.to_rgba8();
    Some(downscale_rgba(rgba.as_raw(), rgba.width(), rgba.height(), size))
}

/// 等比缩小到 `size × size` 的 RGBA 缓冲（盒式滤波）。
///
/// 按 alpha 预乘之后再平均、最后除掉平均 alpha：直接对非预乘的像素求平均时，
/// 透明像素里存的 RGB（通常是黑色）会渗进边缘，小尺寸的图标边上会有一圈灰黑。
fn downscale_rgba(src: &[u8], src_w: u32, src_h: u32, size: u32) -> Vec<u8> {
    let (src_w_u, src_h_u, size_u) = (src_w as usize, src_h as usize, size as usize);
    let mut out = vec![0u8; size_u * size_u * 4];
    if src_w_u == 0 || src_h_u == 0 || size_u == 0 {
        return out;
    }
    // 尺寸一样就没有可缩的；源比目标还小时也走同一条路（源列会被重复取），
    // 保证输出一定是 size × size，调用方不用分情况。
    for dy in 0..size_u {
        let y0 = dy * src_h_u / size_u;
        let y1 = ((dy + 1) * src_h_u / size_u).max(y0 + 1).min(src_h_u);
        for dx in 0..size_u {
            let x0 = dx * src_w_u / size_u;
            let x1 = ((dx + 1) * src_w_u / size_u).max(x0 + 1).min(src_w_u);
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut sum_a = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * src_w_u + x) * 4;
                    let a = src[i + 3] as u64;
                    // 预乘：颜色乘 alpha，透明像素自然不参与颜色平均。
                    sum_r += src[i] as u64 * a;
                    sum_g += src[i + 1] as u64 * a;
                    sum_b += src[i + 2] as u64 * a;
                    sum_a += a;
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as u64;
            let o = (dy * size_u + dx) * 4;
            let a = sum_a / n;
            if sum_a > 0 {
                out[o] = (sum_r / sum_a) as u8;
                out[o + 1] = (sum_g / sum_a) as u8;
                out[o + 2] = (sum_b / sum_a) as u8;
            }
            out[o + 3] = a as u8;
        }
    }
    out
}

/// Windows 上的 Win32 调用：`WM_SETICON` 设图标，图标由 RGBA 像素现造。
///
/// 这里只用到 5 个老 API，直接声明 `extern "system"` 免得为它引一个 windows 绑定
/// crate（依赖树 954 个 crate，少一个是一个）。
#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// `WM_SETICON`：给窗口设大 / 小图标。
    const WM_SETICON: u32 = 0x0080;
    /// `ICON_BIG` / `ICON_SMALL`：`WM_SETICON` 的 wparam。
    const ICON_BIG: usize = 1;
    const ICON_SMALL: usize = 0;
    /// `CreateDIBSection` 的 iUsage：像素值就是 RGB 三元组。
    const DIB_RGB_COLORS: u32 = 0;
    /// `BI_RGB`：不压缩的位图。
    const BI_RGB: u32 = 0;

    type Handle = *mut c_void;

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        /// 32 位图不用调色板，留一格只为和 C 的 `BITMAPINFO` 对齐。
        colors: [u32; 1],
    }

    #[repr(C)]
    struct IconInfo {
        f_icon: i32,
        x_hotspot: u32,
        y_hotspot: u32,
        hbm_mask: Handle,
        hbm_color: Handle,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SendMessageW(hwnd: Handle, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn CreateIconIndirect(piconinfo: *const IconInfo) -> Handle;
        fn GetDC(hwnd: Handle) -> Handle;
        fn ReleaseDC(hwnd: Handle, hdc: Handle) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateDIBSection(
            hdc: Handle,
            pbmi: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: Handle,
            offset: u32,
        ) -> Handle;
        fn CreateBitmap(width: i32, height: i32, planes: u32, bit_count: u32, bits: *const c_void)
            -> Handle;
        fn DeleteObject(obj: Handle) -> i32;
    }

    /// 造好的两个图标（大 / 小）。进程活着就一直留着：窗口存的是句柄，
    /// 句柄背后的图标被删掉窗口就画不出图标了。
    struct WindowIcons {
        big: Handle,
        small: Handle,
    }

    // SAFETY: 句柄只在主线程上用（窗口的 `WM_SETICON`），`OnceLock` 只用来存一次。
    unsafe impl Send for WindowIcons {}
    unsafe impl Sync for WindowIcons {}

    pub(super) fn apply_to_window(window: &gpui_kit::Window) {
        let Some(icons) = icons() else {
            return;
        };
        // `Window::window_handle()` 是 gpui 自己的方法（返回窗口 id），拿原生句柄要
        // 走 `HasWindowHandle` 这个 trait，所以这里用全路径调。
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = win32.hwnd.get() as Handle;
        // SAFETY: hwnd 是这个窗口的句柄，图标句柄在进程生命周期内一直有效。
        unsafe {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG, icons.big as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL, icons.small as isize);
        }
    }

    /// 大图标 256（Alt+Tab、任务栏的大图标场景），小图标 32（任务栏按钮，100% 缩放下
    /// 系统再自己缩到 16）。
    fn icons() -> Option<&'static WindowIcons> {
        static ICONS: OnceLock<Option<WindowIcons>> = OnceLock::new();
        ICONS
            .get_or_init(|| {
                let big = super::icon_rgba(256).and_then(|rgba| hicon_from_rgba(&rgba, 256));
                let small = super::icon_rgba(32).and_then(|rgba| hicon_from_rgba(&rgba, 32));
                match (big, small) {
                    (Some(big), Some(small)) => Some(WindowIcons { big, small }),
                    // 只造出一个就用它顶两个（总比完全没有图标强）。
                    (Some(icon), None) => Some(WindowIcons { big: icon, small: icon }),
                    (None, Some(icon)) => Some(WindowIcons { big: icon, small: icon }),
                    (None, None) => None,
                }
            })
            .as_ref()
    }

    /// 用 RGBA 像素造一个 `size × size` 的 HICON。
    fn hicon_from_rgba(rgba: &[u8], size: u32) -> Option<Handle> {
        let size_i = i32::try_from(size).ok()?;
        let pixels = (size as usize) * (size as usize) * 4;
        if rgba.len() < pixels {
            return None;
        }
        // SAFETY: 下面只碰刚造出来的 GDI 对象；每个对象用完都配对释放，
        // 句柄为空时立刻返回。
        unsafe {
            let mut bmi = BitmapInfo {
                header: BitmapInfoHeader {
                    bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    bi_width: size_i,
                    // 正数 = 自下而上（GDI 的常规布局）：写像素的时候要按行倒着写。
                    bi_height: size_i,
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: BI_RGB,
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                colors: [0],
            };
            let screen_dc = GetDC(std::ptr::null_mut());
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color = CreateDIBSection(
                screen_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            if color.is_null() || bits.is_null() {
                if !color.is_null() {
                    DeleteObject(color);
                }
                return None;
            }
            // DIB 是 BGRA 且自下而上，PNG 解出来是 RGBA 且自上而下。
            let dst = std::slice::from_raw_parts_mut(bits as *mut u8, pixels);
            let row = (size as usize) * 4;
            for y in 0..size as usize {
                let src_row = &rgba[y * row..(y + 1) * row];
                let dst_row = &mut dst[(size as usize - 1 - y) * row..(size as usize - y) * row];
                for (src_px, dst_px) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = src_px[3];
                }
            }
            // 掩码位图全 0：32 位图标靠 alpha 通道决定透明度，掩码只是必须给一个。
            // 每行按 word 对齐，一行的位数是 size，位图本身按字节取整（16/32 都整）。
            let mask_bits = vec![0u8; (size as usize * size as usize).div_ceil(8).max(2)];
            let mask = CreateBitmap(
                size_i,
                size_i,
                1,
                1,
                mask_bits.as_ptr() as *const c_void,
            );
            if mask.is_null() {
                DeleteObject(color);
                return None;
            }
            let info = IconInfo {
                f_icon: 1,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask: mask,
                hbm_color: color,
            };
            let icon = CreateIconIndirect(&info);
            DeleteObject(mask);
            DeleteObject(color);
            if icon.is_null() {
                None
            } else {
                Some(icon)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内置 PNG 解得开，而且是一张方图（图标要按它缩出几个尺寸）。
    #[test]
    fn bundled_icon_png_decodes_to_a_square() {
        let image = image::load_from_memory_with_format(APP_ICON_PNG, image::ImageFormat::Png)
            .expect("assets/icon.png 解不开");
        assert_eq!(image.width(), image.height());
        assert!(image.width() >= 256, "源图太小，缩到 256 会糊");
    }

    /// 缩放出来的缓冲大小对得上，且中间的图案是不透明的（图标的实体部分）。
    #[test]
    fn downscale_produces_the_requested_size() {
        let rgba = icon_rgba(32).expect("缩不出 32×32");
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // 图标的中心一定是实体像素：alpha 满值。
        let center = ((16 * 32) + 16) * 4;
        assert_eq!(rgba[center + 3], 255);
        // 圆角之外的左上角是透明的（否则缩完会在任务栏上留个白方块）。
        assert!(
            rgba[3] < 32,
            "左上角应当基本透明，实际 alpha={}",
            rgba[3]
        );
    }

    /// 透明像素里的 RGB（通常是黑色）不能渗进结果：纯色 + 半透明边的图缩完颜色不变。
    #[test]
    fn downscale_does_not_bleed_transparent_pixels_into_the_color() {
        // 4×4：前三列是纯红不透明，最后一列全透明（RGB 还是 0，正是会渗色的那种像素）。
        let mut src = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..3 {
                let i = (y * 4 + x) * 4;
                src[i] = 200;
                src[i + 3] = 255;
            }
        }
        let out = downscale_rgba(&src, 4, 4, 2);
        // 左上角那个像素平均的是四块不透明的红：颜色、alpha 都是原样。
        assert_eq!(out[0], 200);
        assert_eq!(out[3], 255);
        // 右上角平均的是「两红 + 两透明」：alpha 掉到一半，颜色仍是红 200
        //（不预乘直接平均会得到 100，边上就是一圈灰黑）。
        assert_eq!(out[4], 200);
        assert_eq!(out[7], 127);
    }

    /// 源图比目标还小时也给出 size × size 的结果（调用方不用分情况）。
    #[test]
    fn downscale_handles_an_upscale_too() {
        let src = vec![255u8; 2 * 2 * 4];
        let out = downscale_rgba(&src, 2, 2, 4);
        assert_eq!(out.len(), 4 * 4 * 4);
        assert!(out.chunks_exact(4).all(|px| px == [255, 255, 255, 255]));
    }
}
