//! A window that asks DWM for a system backdrop and shows a frame with
//! transparent, half transparent and opaque columns, presented the way named
//! on the command line. It answers which way of presenting software drawn
//! pixels lets the backdrop show through.
#![cfg(windows)]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED,
    D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dwm::{
    DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DwmEnableBlurBehindWindow, DwmExtendFrameIntoClientArea,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE, DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter, IDXGIDevice,
    IDXGIFactory2, IDXGIOutput, IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, BeginPaint, BitBlt, CreateCompatibleDC,
    CreateDIBSection, CreateRectRgn, DIB_RGB_COLORS, DeleteObject, EndPaint, FillRect,
    GetStockObject, HBITMAP, HBRUSH, HDC, PAINTSTRUCT, SRCCOPY, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, IDC_ARROW, LoadCursorW, MSG, PostQuitMessage, RegisterClassW,
    SW_SHOW, SetForegroundWindow, SetTimer, ShowWindow, TranslateMessage, WINDOW_EX_STYLE,
    WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// A premultiplied flip model swap chain on a DirectComposition visual.
    Composition,
    /// The flip model swap chain for a window that the app presents through today.
    Hwnd,
    /// A 32 bit bitmap copied with GDI, as softbuffer does.
    Gdi,
}

struct Args {
    mode: Mode,
    backdrop: Option<i32>,
    dark: bool,
    extend: bool,
    no_redirection: bool,
    blur_behind: bool,
    erase_black: bool,
    seconds: u32,
    title: String,
    rect: (i32, i32, i32, i32),
}

fn args() -> Args {
    let mut args = Args {
        mode: Mode::Composition,
        backdrop: None,
        dark: false,
        extend: false,
        no_redirection: false,
        blur_behind: false,
        erase_black: false,
        seconds: 10,
        title: "mica-probe".into(),
        rect: (20, 20, 700, 460),
    };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        let mut value = || words.next().expect("a value");
        match word.as_str() {
            "--mode" => {
                args.mode = match value().as_str() {
                    "composition" => Mode::Composition,
                    "hwnd" => Mode::Hwnd,
                    "gdi" => Mode::Gdi,
                    other => panic!("unknown mode {other}"),
                }
            }
            "--backdrop" => {
                args.backdrop = match value().as_str() {
                    "unset" => None,
                    "auto" => Some(0),
                    "none" => Some(1),
                    "mica" => Some(2),
                    "acrylic" => Some(3),
                    "tabbed" => Some(4),
                    other => panic!("unknown backdrop {other}"),
                }
            }
            "--dark" => args.dark = true,
            "--extend" => args.extend = true,
            "--no-redirection" => args.no_redirection = true,
            "--blur-behind" => args.blur_behind = true,
            "--erase-black" => args.erase_black = true,
            "--seconds" => args.seconds = value().parse().expect("seconds"),
            "--title" => args.title = value(),
            "--rect" => {
                let numbers: Vec<i32> =
                    value().split(',').map(|n| n.parse().expect("a number")).collect();
                args.rect = (numbers[0], numbers[1], numbers[2], numbers[3]);
            }
            other => panic!("unknown argument {other}"),
        }
    }
    args
}

/// Premultiplied 0xAARRGGBB pixels, as the app's software renderer writes them.
fn frame(width: usize, height: usize, dark: bool) -> Vec<u32> {
    let layer = if dark { 0x4C11_1111 } else { 0x8080_8080 };
    let content = if dark { 0xFF27_2727 } else { 0xFFF9_F9F9 };
    let line = if dark { 0xFF90_9090 } else { 0xFF60_6060 };
    let mut pixels = vec![0u32; width * height];
    for y in 0..height {
        for x in 0..width {
            pixels[y * width + x] = if y < 8 && x < width / 2 {
                0xFFFF_0000
            } else if x < width / 4 {
                0
            } else if x < width / 2 {
                layer
            } else if x < width * 3 / 4 {
                if y % 40 < 2 { line } else { content }
            } else {
                0xFF00_67C0
            };
        }
    }
    pixels
}

struct Gdi {
    dc: HDC,
    _bitmap: HBITMAP,
    size: (i32, i32),
}

thread_local! {
    static GDI: RefCell<Option<Gdi>> = const { RefCell::new(None) };
    /// Fill the redirection bitmap with transparent black when Windows asks to erase it, as
    /// Slint's winit backend does for a renderer that presents with alpha.
    static ERASE_BLACK: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            if ERASE_BLACK.get() {
                let mut rect = RECT::default();
                unsafe {
                    if GetClientRect(hwnd, &mut rect).is_ok() {
                        FillRect(
                            HDC(wparam.0 as *mut c_void),
                            &rect,
                            HBRUSH(GetStockObject(BLACK_BRUSH).0),
                        );
                    }
                }
            }
            LRESULT(1)
        }
        WM_PAINT => {
            let painted = GDI.with_borrow(|gdi| {
                let Some(gdi) = gdi else { return false };
                let mut paint = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(hwnd, &mut paint) };
                let result =
                    unsafe { BitBlt(dc, 0, 0, gdi.size.0, gdi.size.1, Some(gdi.dc), 0, 0, SRCCOPY) };
                println!("BitBlt: {result:?}");
                let _ = unsafe { EndPaint(hwnd, &paint) };
                true
            });
            if painted { LRESULT(0) } else { unsafe { DefWindowProcW(hwnd, message, wparam, lparam) } }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

struct Presented {
    _device: ID3D11Device,
    _swap_chain: IDXGISwapChain1,
    _composition: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
}

fn present(hwnd: HWND, mode: Mode, pixels: &[u32], width: u32, height: u32) -> Result<Presented> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_SINGLETHREADED | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device: ID3D11Device = device.expect("a device");
    let context: ID3D11DeviceContext = context.expect("a context");
    let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory1()? };
    let alpha: DXGI_ALPHA_MODE =
        if mode == Mode::Composition { DXGI_ALPHA_MODE_PREMULTIPLIED } else { DXGI_ALPHA_MODE_IGNORE };
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: alpha,
        ..Default::default()
    };
    let (swap_chain, composition) = if mode == Mode::Composition {
        let swap_chain =
            unsafe { factory.CreateSwapChainForComposition(&device, &desc, None::<&IDXGIOutput>)? };
        println!("CreateSwapChainForComposition: ok");
        let composition: IDCompositionDevice =
            unsafe { DCompositionCreateDevice(None::<&IDXGIDevice>)? };
        let target = unsafe { composition.CreateTargetForHwnd(hwnd, true)? };
        let visual = unsafe { composition.CreateVisual()? };
        unsafe {
            visual.SetContent(&swap_chain)?;
            target.SetRoot(&visual)?;
            composition.Commit()?;
        }
        println!("DirectComposition target: ok");
        (swap_chain, Some((composition, target, visual)))
    } else {
        let swap_chain = unsafe {
            factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None::<&IDXGIOutput>)?
        };
        println!("CreateSwapChainForHwnd: ok");
        (swap_chain, None)
    };

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
    };
    let mut staging = None;
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging))? };
    let staging: ID3D11Texture2D = staging.expect("a staging texture");
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { context.Map(&staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))? };
    for y in 0..height as usize {
        let row = &pixels[y * width as usize..(y + 1) * width as usize];
        // SAFETY: the mapping holds `height` rows of `RowPitch` bytes, each at least a row wide.
        unsafe {
            core::ptr::copy_nonoverlapping(
                row.as_ptr().cast::<u8>(),
                mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize),
                row.len() * 4,
            )
        };
    }
    unsafe { context.Unmap(&staging, 0) };
    // Two presents, so that both flip model buffers hold the frame.
    for _ in 0..2 {
        let back_buffer: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0)? };
        unsafe { context.CopyResource(&back_buffer, &staging) };
        drop(back_buffer);
        let result = unsafe { swap_chain.Present(1, DXGI_PRESENT(0)) };
        println!("Present: {result:?}");
    }
    Ok(Presented { _device: device, _swap_chain: swap_chain, _composition: composition })
}

fn gdi_frame(pixels: &[u32], width: i32, height: i32) -> Result<Gdi> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = unsafe { CreateCompatibleDC(None) };
    let mut bits: *mut c_void = core::ptr::null_mut();
    let bitmap = unsafe { CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)? };
    // SAFETY: the section holds width * height pixels of 32 bits.
    unsafe { core::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), pixels.len()) };
    unsafe { SelectObject(dc, bitmap.into()) };
    Ok(Gdi { dc, _bitmap: bitmap, size: (width, height) })
}

fn main() -> Result<()> {
    let args = args();
    ERASE_BLACK.set(args.erase_black);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let instance = unsafe { GetModuleHandleW(None)? };
    let class = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        lpszClassName: w!("MicaProbe"),
        ..Default::default()
    };
    unsafe { RegisterClassW(&class) };
    let ex_style = if args.no_redirection { WS_EX_NOREDIRECTIONBITMAP } else { WINDOW_EX_STYLE(0) };
    let title = HSTRING::from(args.title.as_str());
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            w!("MicaProbe"),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            args.rect.0,
            args.rect.1,
            args.rect.2,
            args.rect.3,
            None,
            None,
            Some(instance.into()),
            None,
        )?
    };

    let dark = BOOL::from(args.dark);
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast::<c_void>(),
            size_of::<BOOL>() as u32,
        )
    };
    println!("DWMWA_USE_IMMERSIVE_DARK_MODE {}: {result:?}", args.dark);
    if let Some(backdrop) = args.backdrop {
        let result = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const backdrop).cast::<c_void>(),
                size_of::<i32>() as u32,
            )
        };
        println!("DWMWA_SYSTEMBACKDROP_TYPE {backdrop}: {result:?}");
    }
    let mut read_back = -1i32;
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw mut read_back).cast::<c_void>(),
            size_of::<i32>() as u32,
        )
    };
    println!("DWMWA_SYSTEMBACKDROP_TYPE read back {read_back}: {result:?}");
    if args.extend {
        let margins =
            MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let result = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) };
        println!("DwmExtendFrameIntoClientArea -1: {result:?}");
    }
    if args.blur_behind {
        let region = unsafe { CreateRectRgn(0, 0, -1, -1) };
        let blur = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: true.into(),
            hRgnBlur: region,
            fTransitionOnMaximized: false.into(),
        };
        let result = unsafe { DwmEnableBlurBehindWindow(hwnd, &blur) };
        println!("DwmEnableBlurBehindWindow: {result:?}");
        let _ = unsafe { DeleteObject(region.into()) };
    }

    let mut client = RECT::default();
    unsafe { GetClientRect(hwnd, &mut client)? };
    let (width, height) = ((client.right - client.left).max(1), (client.bottom - client.top).max(1));
    println!("client {width}x{height}, mode {:?}", args.mode);
    let pixels = frame(width as usize, height as usize, args.dark);

    let _presented = if args.mode == Mode::Gdi {
        GDI.set(Some(gdi_frame(&pixels, width, height)?));
        None
    } else {
        match present(hwnd, args.mode, &pixels, width as u32, height as u32) {
            Ok(presented) => Some(presented),
            Err(error) => {
                println!("presenting failed: {error:?}");
                None
            }
        }
    };

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), 1, args.seconds * 1000, None);
    }
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}
