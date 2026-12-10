//! 子：プラグイン自身の画面の窓（プラグインの仕様 2.6）。
//!
//! - 子が自分で作った普通の窓（タスクバーにも出る）に、プラグインの画面（`IPlugView`。`HWND` の種類）を付ける。
//!   **本体の窓を親にしない**（要件）。同じプラグインの窓が出ていれば前に出す
//! - 大きさはプラグインが決める（`getSize`・`IPlugFrame::resizeView`）。プラグインが変えられると言えば（`canResize`）、
//!   窓の端で変えられる（`onSize` で知らせる）
//! - 閉じる（×）と、画面だけを外す（`removed`）。プラグインは動き続ける。閉じたことは隠し窓へ知らせ、UI スレッドの
//!   ふだんの処理（`host_main`）が窓を壊して状態を本体へ送る（5.3「窓を閉じたとき」）
//! - 表示の拡大率：プラグインが `IPlugViewContentScaleSupport` を持っていれば、窓の DPI の倍率を渡す
//! - 位置と大きさは覚えない（A21）。新しく開く窓は、本体の窓のある画面の、本体の窓の真ん中に置く（4段目のあとの直し。本体が頼みに窓の
//!   ハンドルを付ける。無い・閉じた窓なら Windows の既定の位置）。作業領域（タスクバーを除く）からはみ出さない
//! - 前に出す：`SetForegroundWindow` が断られたら（本体がくれた許しは、ユーザーが本体へ入力すると消える）、活性にはせず、
//!   重なりの順だけ最前面でない窓のいちばん上へ上げる（4段目のあとの直し。前は主の画面のほかの窓の後ろに出ることがあった）

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use vst3::Steinberg::Vst::{IEditController, IEditControllerTrait};
use vst3::Steinberg::{
    kPlatformTypeHWND, tresult, IPlugFrame, IPlugFrameTrait, IPlugView, IPlugViewContentScaleSupport,
    IPlugViewContentScaleSupportTrait, IPlugViewTrait, ViewRect,
};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultOk, kResultTrue};
use vst3::{Class, ComPtr, ComRef, ComWrapper};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowRect, IsIconic, IsWindow,
    LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowPos, ShowWindow, CW_USEDEFAULT, HWND_NOTOPMOST,
    HWND_TOPMOST, IDC_ARROW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SIZE_MINIMIZED, SW_RESTORE, SW_SHOWNORMAL,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_SIZE, WNDCLASSW, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_THICKFRAME,
};

use super::host_main::plugin_call;
use super::limits::EDITOR_MAX_PX;

/// 窓の × を押した（`lparam` はプラグインの通し番号）。隠し窓が受ける
pub(crate) const WM_EDITOR_CLOSE: u32 = WM_APP + 3;
const CLASS_NAME: PCWSTR = w!("PLPlayerPluginEditor");

/// 開いている窓1つ
pub(crate) struct Editor {
    hwnd: HWND,
    view: ComPtr<IPlugView>,
    frame: ComWrapper<Frame>,
}

/// 窓の処理が見るもの（窓ごと）
struct Win {
    key: u64,
    view: ComPtr<IPlugView>,
    can_resize: bool,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<isize, Win>> = RefCell::new(HashMap::new());
    /// こちらから大きさを変えている間（`WM_SIZE` でプラグインへ知らせ返さない）
    static RESIZING: Cell<bool> = const { Cell::new(false) };
}

/// `IPlugFrame`：プラグインが自分で大きさを変える
struct Frame {
    hwnd: AtomicIsize,
}

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        if view.is_null() || new_size.is_null() {
            return kInvalidArgument;
        }
        let h = self.hwnd.load(Ordering::Acquire);
        if h == 0 {
            return kResultFalse;
        }
        let mut r = unsafe { *new_size };
        set_client_size(HWND(h as *mut c_void), &r);
        if let Some(v) = unsafe { ComRef::from_raw(view) } {
            plugin_call(|| unsafe { v.onSize(&mut r) });
        }
        kResultOk
    }
}

/// プラグインが言う大きさを、1〜`EDITOR_MAX_PX` に収める（子から来る値は信じない。3.14）
fn clamp_size(r: &ViewRect) -> (i32, i32) {
    let w = (r.right as i64 - r.left as i64).clamp(1, EDITOR_MAX_PX as i64) as i32;
    let h = (r.bottom as i64 - r.top as i64).clamp(1, EDITOR_MAX_PX as i64) as i32;
    (w, h)
}

fn style(can_resize: bool) -> WINDOW_STYLE {
    let s = WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX;
    if can_resize {
        s
    } else {
        s & !WS_THICKFRAME
    }
}

/// 窓の中身（クライアント）の大きさを `r` にする（こちらから変える間は `WM_SIZE` をプラグインへ返さない）
fn set_client_size(hwnd: HWND, r: &ViewRect) {
    let can = WINDOWS.with(|w| w.borrow().get(&(hwnd.0 as isize)).map(|x| x.can_resize)).unwrap_or(true);
    let (w, h) = clamp_size(r);
    let mut wr = RECT { left: 0, top: 0, right: w, bottom: h };
    unsafe {
        let _ = AdjustWindowRectEx(&mut wr, style(can), false, WINDOW_EX_STYLE::default());
    }
    RESIZING.with(|c| c.set(true));
    unsafe {
        let _ = SetWindowPos(hwnd, None, 0, 0, wr.right - wr.left, wr.bottom - wr.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
    RESIZING.with(|c| c.set(false));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            // 窓はここでは壊さない（UI スレッドのふだんの処理が、画面を外してから壊す）
            if let Some(key) = WINDOWS.with(|w| w.borrow().get(&(hwnd.0 as isize)).map(|x| x.key)) {
                let ui = super::vst3_host::ui_hwnd();
                unsafe {
                    let _ = PostMessageW(Some(ui), WM_EDITOR_CLOSE, WPARAM(0), LPARAM(key as isize));
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            // 最小化は大きさの変更ではない（0×0 をプラグインへ渡さない）
            if !RESIZING.with(|c| c.get()) && wp.0 != SIZE_MINIMIZED as usize {
                let v = WINDOWS.with(|w| w.try_borrow().ok().and_then(|m| m.get(&(hwnd.0 as isize)).filter(|x| x.can_resize).map(|x| x.view.clone())));
                if let Some(v) = v {
                    let mut cr = RECT::default();
                    unsafe {
                        let _ = GetClientRect(hwnd, &mut cr);
                    }
                    let mut r = ViewRect { left: 0, top: 0, right: cr.right, bottom: cr.bottom };
                    plugin_call(|| unsafe {
                        if v.checkSizeConstraint(&mut r) == kResultOk {
                            v.onSize(&mut r);
                        }
                    });
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 新しく開く窓の左上（4段目のあとの直し）。`main` は本体の窓の外枠（最小化している・読めないときは None）、`work` は本体の窓のある
/// 画面の作業領域（タスクバーを除く）、`w`・`h` は開く窓の外枠の大きさ。本体の窓の真ん中に置き、作業領域からはみ出さない
/// （作業領域より大きい窓は、左上を作業領域の左上にそろえる）。本体の窓が無ければ作業領域の真ん中
pub(crate) fn place(main: Option<RECT>, work: RECT, w: i32, h: i32) -> (i32, i32) {
    let (w, h) = (w.max(0) as i64, h.max(0) as i64);
    let around = main.unwrap_or(work);
    let cx = (around.left as i64 + around.right as i64) / 2;
    let cy = (around.top as i64 + around.bottom as i64) / 2;
    let fit = |c: i64, size: i64, lo: i32, hi: i32| {
        let (lo, hi) = (lo as i64, hi as i64);
        let x = c - size / 2;
        // 右（下）にはみ出すなら戻し、それでも左（上）にはみ出すなら左（上）にそろえる
        x.min(hi - size).max(lo)
    };
    (fit(cx, w, work.left, work.right) as i32, fit(cy, h, work.top, work.bottom) as i32)
}

/// 本体の窓（`near` はハンドルの値。0 は無し）から、本体の窓の外枠（最小化していれば None）と、その窓のある画面の作業領域を読む。
/// 窓が無い（閉じた・違う値）なら None。座標はこの処理から見たもの（子と本体の拡大率の扱いが違っても、同じ物差しで読める）
fn near_area(near: u64) -> Option<(Option<RECT>, RECT)> {
    if near == 0 {
        return None;
    }
    let main = HWND(near as usize as *mut c_void);
    unsafe {
        if !IsWindow(Some(main)).as_bool() {
            return None;
        }
        // 最小化している窓は、最小化する前の場所の画面を返す（MonitorFromWindow の文書）
        let mon = MonitorFromWindow(main, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        let rect = if IsIconic(main).as_bool() || GetWindowRect(main, &mut r).is_err() { None } else { Some(r) };
        Some((rect, mi.rcWork))
    }
}

/// 窓を前に出す。断られたら（本体がくれた許しは、ユーザーが本体へ入力すると消える。AllowSetForegroundWindow の文書）、
/// 活性にはせず、重なりの順だけ最前面でない窓のいちばん上へ上げる（一度「最前面」にしてから外す。外すと最前面でない窓の
/// いちばん上に来る。SetWindowPos の HWND_NOTOPMOST の文書）。4段目のあとの直し
fn bring_front(hwnd: HWND) {
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
    }
}

fn register() -> Option<HINSTANCE> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(PCWSTR::null()).ok()?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: CLASS_NAME,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return None;
        }
        Some(inst)
    }
}

/// 窓を作ってプラグインの画面を付ける。プラグインが画面を持たない・`HWND` に付けられないなら None。
/// `near` は本体の窓のハンドルの値（0 は無し）。置き場所だけに使い、親にも持ち主にもしない（2.6 の要件）
pub(crate) fn open(controller: &ComPtr<IEditController>, title: &str, key: u64, near: u64) -> Option<Editor> {
    let raw = plugin_call(|| unsafe { controller.createView(c"editor".as_ptr()) });
    let view = unsafe { ComPtr::from_raw(raw) }?;
    if plugin_call(|| unsafe { view.isPlatformTypeSupported(kPlatformTypeHWND) }) != kResultOk {
        return None;
    }
    let inst = register()?;
    let can_resize = plugin_call(|| unsafe { view.canResize() }) == kResultTrue;
    let mut size = ViewRect { left: 0, top: 0, right: 400, bottom: 300 };
    plugin_call(|| unsafe { view.getSize(&mut size) });
    let (w, h) = clamp_size(&size);
    let mut wr = RECT { left: 0, top: 0, right: w, bottom: h };
    unsafe {
        let _ = AdjustWindowRectEx(&mut wr, style(can_resize), false, WINDOW_EX_STYLE::default());
    }
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    // 本体の窓のある画面に作る（拡大率を受けた画面なら、付けるときにその画面の倍率が渡る）。大きさが決まったら置き直す
    let area = near_area(near);
    let (x, y) = match area {
        Some((main, work)) => place(main, work, wr.right - wr.left, wr.bottom - wr.top),
        None => (CW_USEDEFAULT, CW_USEDEFAULT),
    };
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS_NAME,
            PCWSTR(title.as_ptr()),
            style(can_resize),
            x,
            y,
            wr.right - wr.left,
            wr.bottom - wr.top,
            None,
            None,
            Some(inst),
            None,
        )
    }
    .ok()?;
    WINDOWS.with(|w| w.borrow_mut().insert(hwnd.0 as isize, Win { key, view: view.clone(), can_resize }));
    let frame = ComWrapper::new(Frame { hwnd: AtomicIsize::new(hwnd.0 as isize) });
    let fp = frame.as_com_ref::<IPlugFrame>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut());
    let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    let attached = plugin_call(|| unsafe {
        view.setFrame(fp);
        if let Some(cs) = view.cast::<IPlugViewContentScaleSupport>() {
            if scale > 0.0 {
                cs.setContentScaleFactor(scale);
            }
        }
        view.attached(hwnd.0, kPlatformTypeHWND)
    });
    if attached != kResultOk {
        plugin_call(|| unsafe {
            view.setFrame(std::ptr::null_mut());
        });
        WINDOWS.with(|w| w.borrow_mut().remove(&(hwnd.0 as isize)));
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return None;
    }
    // 付けたあとで大きさが変わることがある（拡大率を受けた画面など）
    let mut now = size;
    let same = |a: &ViewRect, b: &ViewRect| (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom);
    if plugin_call(|| unsafe { view.getSize(&mut now) }) == kResultOk && !same(&now, &size) {
        set_client_size(hwnd, &now);
    }
    // 付けたあとの大きさで置き直す（本体の窓が動いていれば、今の場所で）
    if let Some((main, work)) = near_area(near).or(area) {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_ok() {
            let (x, y) = place(main, work, r.right - r.left, r.bottom - r.top);
            unsafe {
                let _ = SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    }
    bring_front(hwnd);
    Some(Editor { hwnd, view, frame })
}

/// 出ている窓を前に出す（本体が先に `AllowSetForegroundWindow` を呼ぶ。2.6）
pub(crate) fn front(ed: &Editor) {
    unsafe {
        let _ = ShowWindow(ed.hwnd, SW_RESTORE);
    }
    bring_front(ed.hwnd);
}

/// 画面を外して窓を壊す（プラグインは動き続ける）
pub(crate) fn close(ed: Editor) {
    plugin_call(|| unsafe {
        ed.view.removed();
        ed.view.setFrame(std::ptr::null_mut());
    });
    ed.frame.hwnd.store(0, Ordering::Release);
    WINDOWS.with(|w| w.borrow_mut().remove(&(ed.hwnd.0 as isize)));
    unsafe {
        let _ = DestroyWindow(ed.hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    /// 4段目のあとの直し：新しく開く窓は、本体の窓のある画面の、本体の窓の真ん中に置く。作業領域からはみ出さない
    #[test]
    fn a_new_editor_is_placed_over_the_main_window_inside_its_screen() {
        // 主でない画面（右の画面。作業領域 1920..3840 × 0..1040）に本体がある
        let work = rect(1920, 0, 3840, 1040);
        assert_eq!(place(Some(rect(2200, 100, 3400, 860)), work, 400, 300), (2600, 330), "the middle of the main window");
        // 本体が画面の端にかかっていても、開く窓は作業領域の中
        assert_eq!(place(Some(rect(3500, 900, 4000, 1200)), work, 400, 300), (3440, 740));
        assert_eq!(place(Some(rect(1800, -50, 2000, 100)), work, 400, 300), (1920, 0));
        // 作業領域より大きい窓は左上をそろえる（題の帯を画面の外に出さない）
        assert_eq!(place(Some(rect(2200, 100, 3400, 860)), work, 2500, 1200), (1920, 0));
        // 本体が最小化している（外枠を読めない）ときは、その画面の作業領域の真ん中
        assert_eq!(place(None, work, 400, 300), (2680, 370));
        // 左や上にある画面（負の座標）でも同じ
        let left = rect(-1280, -200, 0, 824);
        assert_eq!(place(Some(rect(-1200, -100, -200, 700)), left, 400, 300), (-900, 150));
        // 無い窓・0 は読まない（Windows の既定の位置に戻る）
        assert_eq!(near_area(0), None);
        assert_eq!(near_area(0x7fff_fff0), None);
    }
}
