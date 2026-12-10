//! PL Player の試験用プラグイン（VST3。docs\プラグイン_仕様.md 10.2）。アプリにも配る物にも入らない。
//!
//! クラスは3つ（CID は 16 字の ASCII をそのまま並べたもの。16進にすると読める）：
//!
//! | クラス | 名前 | 形 |
//! |---|---|---|
//! | `PLTestFxA_Proc01` | PL Test Fx A | プロセッサとコントローラが別（`PLTestFxA_Ctrl01`）。IConnectionPoint でつなぐ。バイパスの値あり |
//! | `PLTestFxB_Single` | PL Test Fx B | 1つのオブジェクト。バイパスの値なし |
//! | `PLTestMono_Only1` | PL Test Mono | 入出力が1ch だけ（左右2ch にできない） |
//! | `PLTestHugeL_0001` | PL Test Huge | L を 2^31 フレームと申告する（実際は遅らせない）・画面の大きさを 100000×100000 と言う |
//! | `PLTestPicky_0001` | PL Test Picky | コンポーネントの状態を出さない（getState が失敗）・48kHz 以外のレートを断る |
//! | `PLTestBigState01` | PL Test Big | コンポーネントの状態が 12MiB |
//! | `PLTestSlowLoad01` | PL Test Slow | `initialize` に 11 秒かかる |
//!
//! B・モノ・Huge・Picky・Big・Slow は1つのオブジェクトで、バイパスの値なし。B の画面は大きさを変えられ、0×0 を
//! `onSize` で渡されると落ちる（0 で割るプラグインの代わり）
//!
//! 値（つまみ。0〜1）：
//!
//! | ID | 値 | 中身 |
//! |---|---|---|
//! | 0 | gain | 音量（値×2 倍。既定 0.5 = 1 倍） |
//! | 1 | latency | L（値×600ms。報告する L と実際の遅れが同じ。変えると restartComponent(kLatencyChanged)） |
//! | 2 | echo gain | 響きの戻り（値。0.95 まで） |
//! | 3 | echo time | 響きの間隔（値×1000ms） |
//! | 4 | crash | 0.5 を超えたら、処理（process）の中で落ちる |
//! | 5 | hang | 0.5 を超えたら、処理の中で戻らない |
//! | 6 | block ui | UI スレッドを値×100 秒止める（1 で戻らない）。止めるのは値を受けた直後のタイマー |
//! | 7 | spam | 0.5 を超えている間、標準出力と標準エラーに書き続ける |
//! | 8 | bypass | A だけ。kIsBypass |
//!
//! 切る（setProcessing(false→true)）・止めて動かす（setActive）と、遅れの線と響きを空にする。
//! 状態：コンポーネントは gain・latency・echo・bypass（落ちる・止まる類は戻さない）、コントローラは画面を開いた回数。
//! 画面（2026-12-05 にボタンを足した）：「Dialog」（モーダルのダイアログ）と「Crash」（UI スレッドで落ちる）のほか、値を変えるボタンの行
//! （表は `BUTTONS`。行の右に、コントローラの今の値を文字で出す）：
//!
//! | 行 | ボタン → 入る値 |
//! |---|---|
//! | Gain | x0・x0.5・x1・x2（音量の倍率） |
//! | Latency | 0 ms・10 ms・100 ms・500 ms |
//! | Echo | Echo off（戻り 0）・Echo on（戻り 0.6・間隔 300ms） |
//! | Process | Crash in process（crash 1）・Hang in process（hang 1） |
//! | Block UI | Block 3 s・Block 30 s・Block forever（block ui 0.03・0.3・1） |
//! | Spam | Spam on・Spam off |
//! | Bypass | Bypass on・Bypass off・Preset bypass（A だけ。ほかのクラスは行に「no bypass parameter」） |
//!
//! ボタンは VST3 の作法でホストへ送る（`beginEdit` → コントローラの値 → `performEdit` → `endEdit`）。処理側の値は、
//! ホストが次の `process` の `inputParameterChanges` で運んだものだけが効く（画面から処理側を直には書かない）。
//! L だけは今までどおり、コントローラが処理側へ知らせてから `restartComponent(kLatencyChanged)` を呼ぶ。
//! 「Preset bypass」だけは、プラグインが自分のプリセットを読んだときの形：コントローラのバイパスの値を切り替え、
//! `performEdit` は呼ばずに `restartComponent(kParamValuesChanged)` を呼ぶ（ホストがコントローラの値を読み直すかを見る。
//! B9。処理側には届かないので、音は切り替わらない）
//! 相方の DLL（`pl_test_companion.dll`。B22）を読み込み時に要る

#![allow(non_snake_case, non_upper_case_globals, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void, CStr};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface};

// ---------------- 相方の DLL ----------------

#[link(name = "pl_test_companion", kind = "raw-dylib")]
extern "C" {
    fn pl_test_companion_value() -> u32;
}

// ---------------- Windows（windows クレートを足さない） ----------------

type Hwnd = isize;

#[repr(C)]
struct WndClassW {
    style: u32,
    wndproc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
    cls_extra: i32,
    wnd_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(wc: *const WndClassW) -> u16;
    fn UnregisterClassW(class: *const u16, inst: isize) -> i32;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: isize,
        inst: isize,
        param: *mut c_void,
    ) -> Hwnd;
    fn DefWindowProcW(h: Hwnd, m: u32, w: usize, l: isize) -> isize;
    fn DestroyWindow(h: Hwnd) -> i32;
    fn MessageBoxW(h: Hwnd, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn GetAncestor(h: Hwnd, flags: u32) -> Hwnd;
    fn SetTimer(h: Hwnd, id: usize, ms: u32, f: Option<unsafe extern "system" fn(Hwnd, u32, usize, u32)>) -> usize;
    fn KillTimer(h: Hwnd, id: usize) -> i32;
    fn SetWindowLongPtrW(h: Hwnd, index: i32, v: isize) -> isize;
    fn GetWindowLongPtrW(h: Hwnd, index: i32) -> isize;
    fn SetWindowTextW(h: Hwnd, text: *const u16) -> i32;
    fn SendMessageW(h: Hwnd, m: u32, w: usize, l: isize) -> isize;
}

#[link(name = "gdi32")]
extern "system" {
    fn GetStockObject(i: i32) -> isize;
}

#[link(name = "kernel32")]
extern "system" {
    fn RaiseException(code: u32, flags: u32, n: u32, args: *const usize);
    fn GetModuleHandleW(name: *const u16) -> isize;
}

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const BS_PUSHBUTTON: u32 = 0;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
const WM_NCDESTROY: u32 = 0x0082;
const WM_SETFONT: u32 = 0x0030;
const GWLP_USERDATA: i32 = -21;
const DEFAULT_GUI_FONT: i32 = 17;
const SS_LEFT: u32 = 0;
const GA_ROOT: u32 = 2;
const MB_OK: u32 = 0;
const COLOR_BTNFACE: isize = 15;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 落ちる（アクセス違反。続けられない例外）
fn crash() -> ! {
    unsafe { RaiseException(0xC000_0005, 1, 0, std::ptr::null()) };
    std::process::abort()
}

// ---------------- CID と値 ----------------

const fn cid(s: &[u8; 16]) -> TUID {
    let mut t = [0 as c_char; 16];
    let mut i = 0;
    while i < 16 {
        t[i] = s[i] as c_char;
        i += 1;
    }
    t
}

const CID_A: TUID = cid(b"PLTestFxA_Proc01");
const CID_A_CTRL: TUID = cid(b"PLTestFxA_Ctrl01");
const CID_B: TUID = cid(b"PLTestFxB_Single");
const CID_MONO: TUID = cid(b"PLTestMono_Only1");
const CID_HUGE: TUID = cid(b"PLTestHugeL_0001");
const CID_PICKY: TUID = cid(b"PLTestPicky_0001");
const CID_BIG: TUID = cid(b"PLTestBigState01");
const CID_SLOW: TUID = cid(b"PLTestSlowLoad01");

/// 変わった振る舞い（クラスごと）
#[derive(Clone, Copy, Default)]
struct Odd {
    mono: bool,
    huge: bool,
    picky: bool,
    big: bool,
    slow: bool,
    resizable: bool,
}

const HUGE_LATENCY: u32 = 0x8000_0000;
const BIG_STATE: usize = 12 << 20;
const SLOW_MS: u64 = 11_000;

const P_GAIN: u32 = 0;
const P_LATENCY: u32 = 1;
const P_ECHO_GAIN: u32 = 2;
const P_ECHO_MS: u32 = 3;
const P_CRASH: u32 = 4;
const P_HANG: u32 = 5;
const P_BLOCK_UI: u32 = 6;
const P_SPAM: u32 = 7;
const P_BYPASS: u32 = 8;
const N_PARAMS: usize = 9;
const NAMES: [&str; N_PARAMS] = ["Gain", "Latency", "Echo gain", "Echo time", "Crash", "Hang", "Block UI", "Spam", "Bypass"];
const LATENCY_MAX_MS: f64 = 600.0;
/// 状態に入れる値（落ちる・止まる類は入れない）
const SAVED: [u32; 5] = [P_GAIN, P_LATENCY, P_ECHO_GAIN, P_ECHO_MS, P_BYPASS];

struct Params([AtomicU64; N_PARAMS]);

impl Params {
    fn new() -> Self {
        let p = Self(std::array::from_fn(|_| AtomicU64::new(0f64.to_bits())));
        p.set(P_GAIN, 0.5);
        p
    }
    fn get(&self, id: u32) -> f64 {
        self.0.get(id as usize).map_or(0.0, |a| f64::from_bits(a.load(Ordering::Acquire)))
    }
    fn set(&self, id: u32, v: f64) -> bool {
        match self.0.get(id as usize) {
            Some(a) if v.is_finite() => {
                a.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Release);
                true
            }
            _ => false,
        }
    }
    fn encode(&self) -> Vec<u8> {
        let mut out = b"PLTF".to_vec();
        for id in SAVED {
            out.extend_from_slice(&self.get(id).to_le_bytes());
        }
        out
    }
    fn decode(&self, b: &[u8]) -> bool {
        if b.len() != 4 + 8 * SAVED.len() || &b[..4] != b"PLTF" {
            return false;
        }
        for (i, id) in SAVED.iter().enumerate() {
            let v = f64::from_le_bytes(b[4 + 8 * i..12 + 8 * i].try_into().unwrap());
            self.set(*id, v);
        }
        true
    }
}

const STATE_LEN: usize = 4 + 8 * SAVED.len();

unsafe fn read_exact(stream: *mut IBStream, n: usize) -> Option<Vec<u8>> {
    let s = unsafe { ComRef::from_raw(stream) }?;
    let mut buf = vec![0u8; n];
    let mut got = 0usize;
    while got < n {
        let mut r: i32 = 0;
        let res = unsafe { s.read(buf[got..].as_mut_ptr() as *mut c_void, (n - got) as i32, &mut r) };
        if res != kResultOk || r <= 0 {
            return None;
        }
        got += r as usize;
    }
    Some(buf)
}

unsafe fn write_all(stream: *mut IBStream, b: &[u8]) -> tresult {
    let Some(s) = (unsafe { ComRef::from_raw(stream) }) else { return kInvalidArgument };
    let mut done = 0usize;
    while done < b.len() {
        let mut w: i32 = 0;
        let res = unsafe { s.write(b[done..].as_ptr() as *mut c_void, (b.len() - done) as i32, &mut w) };
        if res != kResultOk || w <= 0 {
            return kResultFalse;
        }
        done += w as usize;
    }
    kResultOk
}

fn copy_cstr(src: &str, dst: &mut [c_char]) {
    let n = src.len().min(dst.len() - 1);
    for (d, s) in dst.iter_mut().zip(src.as_bytes()[..n].iter()) {
        *d = *s as c_char;
    }
    dst[n] = 0;
}

fn copy_wstr(src: &str, dst: &mut [TChar]) {
    let mut n = 0;
    for (d, c) in dst.iter_mut().zip(src.encode_utf16()) {
        *d = c as TChar;
        n += 1;
    }
    let n = n.min(dst.len() - 1);
    dst[n] = 0;
}

// ---------------- 処理（プロセッサ） ----------------

struct Dsp {
    delay: Vec<[f32; 2]>,
    dpos: usize,
    echo: Vec<[f32; 2]>,
    epos: usize,
}

impl Dsp {
    fn clear(&mut self) {
        self.delay.iter_mut().for_each(|s| *s = [0.0; 2]);
        self.echo.iter_mut().for_each(|s| *s = [0.0; 2]);
        self.dpos = 0;
        self.epos = 0;
    }
}

struct Engine {
    mono: bool,
    odd: Odd,
    has_bypass: bool,
    p: Params,
    /// 次に動かすとき（setActive(true)）の L（ms）
    target_ms: AtomicU64,
    latency: AtomicU32,
    rate: AtomicU64,
    dsp: Mutex<Dsp>,
}

impl Engine {
    fn new(odd: Odd, has_bypass: bool) -> Self {
        Self {
            mono: odd.mono,
            odd,
            has_bypass,
            p: Params::new(),
            target_ms: AtomicU64::new(0f64.to_bits()),
            latency: AtomicU32::new(0),
            rate: AtomicU64::new(48_000f64.to_bits()),
            dsp: Mutex::new(Dsp { delay: Vec::new(), dpos: 0, echo: Vec::new(), epos: 0 }),
        }
    }

    fn rate(&self) -> f64 {
        f64::from_bits(self.rate.load(Ordering::Acquire))
    }

    fn set_target(&self, v: f64) {
        self.target_ms.store((v.clamp(0.0, 1.0) * LATENCY_MAX_MS).to_bits(), Ordering::Release);
    }

    /// 動かす：L を決め、線を作り直す（UI スレッド。処理は止まっている）
    fn activate(&self) {
        let rate = self.rate();
        let ms = f64::from_bits(self.target_ms.load(Ordering::Acquire));
        let l = (ms * rate / 1000.0).round() as u32;
        self.latency.store(l, Ordering::Release);
        if let Ok(mut d) = self.dsp.lock() {
            d.delay = vec![[0.0; 2]; l as usize];
            d.echo = vec![[0.0; 2]; rate as usize + 1];
            d.dpos = 0;
            d.epos = 0;
        }
    }

    fn clear(&self) {
        if let Ok(mut d) = self.dsp.lock() {
            d.clear();
        }
    }

    fn arrangement(&self) -> SpeakerArrangement {
        if self.mono {
            SpeakerArr::kMono
        } else {
            SpeakerArr::kStereo
        }
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let Some(d) = (unsafe { data.as_mut() }) else { return kInvalidArgument };
        if let Some(pc) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for i in 0..unsafe { pc.getParameterCount() } {
                if let Some(q) = unsafe { ComRef::from_raw(pc.getParameterData(i)) } {
                    let n = unsafe { q.getPointCount() };
                    let (mut off, mut v) = (0i32, 0f64);
                    if n > 0 && unsafe { q.getPoint(n - 1, &mut off, &mut v) } == kResultOk {
                        self.p.set(unsafe { q.getParameterId() }, v);
                    }
                }
            }
        }
        if self.p.get(P_CRASH) > 0.5 {
            crash();
        }
        if self.p.get(P_HANG) > 0.5 {
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        let n = d.numSamples.max(0) as usize;
        if n == 0 || d.numInputs < 1 || d.numOutputs < 1 || d.inputs.is_null() || d.outputs.is_null() {
            return kResultOk;
        }
        let (ib, ob) = unsafe { (&*d.inputs, &mut *d.outputs) };
        if ib.numChannels != 2 || ob.numChannels != 2 {
            return kResultOk;
        }
        let (ic, oc) = unsafe { (std::slice::from_raw_parts(ib.__field0.channelBuffers32, 2), std::slice::from_raw_parts(ob.__field0.channelBuffers32, 2)) };
        let bypass = self.has_bypass && self.p.get(P_BYPASS) > 0.5;
        let gain = (self.p.get(P_GAIN) * 2.0) as f32;
        let eg = self.p.get(P_ECHO_GAIN).min(0.95) as f32;
        let rate = self.rate();
        let Ok(mut dsp) = self.dsp.lock() else { return kResultOk };
        let dsp = &mut *dsp;
        let elen = ((self.p.get(P_ECHO_MS) * rate).round() as usize).clamp(0, dsp.echo.len().saturating_sub(1));
        for i in 0..n {
            let x = unsafe { [*ic[0].add(i), *ic[1].add(i)] };
            let delayed = if dsp.delay.is_empty() {
                x
            } else {
                let o = dsp.delay[dsp.dpos];
                dsp.delay[dsp.dpos] = x;
                dsp.dpos = (dsp.dpos + 1) % dsp.delay.len();
                o
            };
            let y = if bypass {
                delayed
            } else {
                let mut y = [delayed[0] * gain, delayed[1] * gain];
                if elen > 0 && eg > 0.0 {
                    let len = dsp.echo.len();
                    let back = dsp.echo[(dsp.epos + len - elen) % len];
                    y = [y[0] + eg * back[0], y[1] + eg * back[1]];
                    let p = dsp.epos;
                    dsp.echo[p] = y;
                    dsp.epos = (p + 1) % len;
                }
                y
            };
            unsafe {
                *oc[0].add(i) = y[0];
                *oc[1].add(i) = y[1];
            }
        }
        ob.silenceFlags = 0;
        kResultOk
    }
}

macro_rules! component_impls {
    ($t:ty, $ctrl:expr) => {
        impl IComponentTrait for $t {
            unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
                match ($ctrl, class_id.is_null()) {
                    (Some(c), false) => {
                        unsafe { *class_id = c };
                        kResultOk
                    }
                    _ => kNotImplemented,
                }
            }
            unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
                kResultOk
            }
            unsafe fn getBusCount(&self, media: MediaType, _dir: BusDirection) -> i32 {
                (media == MediaTypes_::kAudio as MediaType) as i32
            }
            unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
                if media != MediaTypes_::kAudio as MediaType || index != 0 || bus.is_null() {
                    return kInvalidArgument;
                }
                let b = unsafe { &mut *bus };
                b.mediaType = media;
                b.direction = dir;
                b.channelCount = if self.engine().mono { 1 } else { 2 };
                copy_wstr(if dir == BusDirections_::kInput as BusDirection { "In" } else { "Out" }, &mut b.name);
                b.busType = BusTypes_::kMain as BusType;
                b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
                kResultOk
            }
            unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
                kNotImplemented
            }
            unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
                kResultOk
            }
            unsafe fn setActive(&self, state: TBool) -> tresult {
                if state != 0 {
                    self.engine().activate();
                }
                kResultOk
            }
            unsafe fn setState(&self, state: *mut IBStream) -> tresult {
                let e = self.engine();
                match unsafe { read_exact(state, STATE_LEN) } {
                    Some(b) if e.p.decode(&b) => {
                        e.set_target(e.p.get(P_LATENCY));
                        kResultOk
                    }
                    _ => kResultFalse,
                }
            }
            unsafe fn getState(&self, state: *mut IBStream) -> tresult {
                let e = self.engine();
                if e.odd.picky {
                    return kResultFalse;
                }
                let mut b = e.p.encode();
                if e.odd.big {
                    b.extend((0..BIG_STATE).map(|i| (i % 251) as u8));
                }
                unsafe { write_all(state, &b) }
            }
        }

        impl IAudioProcessorTrait for $t {
            unsafe fn setBusArrangements(&self, ins: *mut SpeakerArrangement, n_in: i32, outs: *mut SpeakerArrangement, n_out: i32) -> tresult {
                if n_in < 1 || n_out < 1 || ins.is_null() || outs.is_null() {
                    return kResultFalse;
                }
                let want = self.engine().arrangement();
                if unsafe { *ins == want && *outs == want } {
                    kResultTrue
                } else {
                    kResultFalse
                }
            }
            unsafe fn getBusArrangement(&self, _dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
                if index != 0 || arr.is_null() {
                    return kInvalidArgument;
                }
                unsafe { *arr = self.engine().arrangement() };
                kResultOk
            }
            unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
                if size == SymbolicSampleSizes_::kSample32 as i32 {
                    kResultOk
                } else {
                    kNotImplemented
                }
            }
            unsafe fn getLatencySamples(&self) -> u32 {
                if self.engine().odd.huge {
                    return HUGE_LATENCY;
                }
                self.engine().latency.load(Ordering::Acquire)
            }
            unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
                match unsafe { setup.as_ref() } {
                    Some(s) if self.engine().odd.picky && s.sampleRate != 48_000.0 => kResultFalse,
                    Some(s) if s.sampleRate > 0.0 && s.sampleRate <= 1_000_000.0 => {
                        self.engine().rate.store(s.sampleRate.to_bits(), Ordering::Release);
                        kResultOk
                    }
                    _ => kInvalidArgument,
                }
            }
            unsafe fn setProcessing(&self, state: TBool) -> tresult {
                if state != 0 {
                    self.engine().clear();
                }
                kResultOk
            }
            unsafe fn process(&self, data: *mut ProcessData) -> tresult {
                unsafe { self.engine().process(data) }
            }
            unsafe fn getTailSamples(&self) -> u32 {
                0
            }
        }
    };
}

// ---------------- コントローラ ----------------

static BLOCK_MS: AtomicU64 = AtomicU64::new(0);
static SPAM: AtomicBool = AtomicBool::new(false);
static SPAM_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

unsafe extern "system" fn block_ui(_h: Hwnd, _m: u32, id: usize, _t: u32) {
    unsafe { KillTimer(0, id) };
    let ms = BLOCK_MS.load(Ordering::Acquire);
    if ms == u64::MAX {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    std::thread::sleep(Duration::from_millis(ms));
}

fn spam(on: bool) {
    let Ok(mut t) = SPAM_THREAD.lock() else { return };
    if on {
        if !SPAM.swap(true, Ordering::AcqRel) {
            *t = std::thread::Builder::new()
                .name("pl-test-spam".into())
                .spawn(|| {
                    let mut n = 0u64;
                    while SPAM.load(Ordering::Acquire) {
                        for _ in 0..100 {
                            let _ = writeln!(std::io::stdout(), "PL Test Fx spam {n} ................................................................");
                            let _ = writeln!(std::io::stderr(), "PL Test Fx spam {n} (stderr)");
                            n += 1;
                        }
                        std::thread::sleep(Duration::from_micros(200));
                    }
                })
                .ok();
        }
    } else {
        SPAM.store(false, Ordering::Release);
        if let Some(h) = t.take() {
            let _ = h.join();
        }
    }
}

struct Control {
    has_bypass: bool,
    p: Params,
    /// 1つのオブジェクトのクラスなら、L はここへ直接（別のクラスはプロセッサへ知らせを送る）
    engine: Option<Arc<Engine>>,
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
    host: Mutex<Option<ComPtr<IHostApplication>>>,
    peer: Mutex<Option<ComPtr<IConnectionPoint>>>,
    opened: AtomicU32,
}

impl Control {
    fn new(has_bypass: bool, engine: Option<Arc<Engine>>) -> Self {
        Self {
            has_bypass,
            p: Params::new(),
            engine,
            handler: Mutex::new(None),
            host: Mutex::new(None),
            peer: Mutex::new(None),
            opened: AtomicU32::new(0),
        }
    }

    fn count(&self) -> i32 {
        if self.has_bypass {
            N_PARAMS as i32
        } else {
            N_PARAMS as i32 - 1
        }
    }

    fn init(&self, context: *mut FUnknown) {
        let host = unsafe { ComRef::from_raw(context) }.and_then(|c| c.cast::<IHostApplication>());
        if let Ok(mut h) = self.host.lock() {
            *h = host;
        }
    }

    fn term(&self) {
        spam(false);
        if let Ok(mut h) = self.handler.lock() {
            *h = None;
        }
        if let Ok(mut h) = self.host.lock() {
            *h = None;
        }
        if let Ok(mut h) = self.peer.lock() {
            *h = None;
        }
    }

    /// L が変わった：プロセッサへ知らせ（別のクラス）、ホストへ動かし直しを頼む
    fn latency_changed(&self, v: f64) {
        match &self.engine {
            Some(e) => e.set_target(v),
            None => self.send_latency(v),
        }
        let h = self.handler.lock().ok().and_then(|h| h.clone());
        if let Some(h) = h {
            unsafe { h.restartComponent(RestartFlags_::kLatencyChanged as i32) };
        }
    }

    fn send_latency(&self, v: f64) {
        let host = self.host.lock().ok().and_then(|h| h.clone());
        let peer = self.peer.lock().ok().and_then(|p| p.clone());
        let (Some(host), Some(peer)) = (host, peer) else { return };
        let mut cid: TUID = unsafe { std::mem::transmute::<[u8; 16], TUID>(IMessage::IID) };
        let mut iid = cid;
        let mut obj: *mut c_void = std::ptr::null_mut();
        if unsafe { host.createInstance(&mut cid, &mut iid, &mut obj) } != kResultOk {
            return;
        }
        let Some(msg) = (unsafe { ComPtr::from_raw(obj as *mut IMessage) }) else { return };
        unsafe {
            msg.setMessageID(c"latency".as_ptr());
            if let Some(a) = ComRef::from_raw(msg.getAttributes()) {
                a.setFloat(c"value".as_ptr(), v);
            }
            peer.notify(msg.as_ptr());
        }
    }

    fn set(&self, id: u32, v: f64) -> tresult {
        if id as i32 >= self.count() || !self.p.set(id, v) {
            return kInvalidArgument;
        }
        let v = self.p.get(id);
        match id {
            P_LATENCY => self.latency_changed(v),
            P_BLOCK_UI if v > 0.0 => {
                BLOCK_MS.store(if v >= 1.0 { u64::MAX } else { (v * 100_000.0) as u64 }, Ordering::Release);
                unsafe { SetTimer(0, 0, 1, Some(block_ui)) };
            }
            P_SPAM => spam(v > 0.5),
            _ => {}
        }
        kResultOk
    }

    /// プラグインが自分のプリセットを読んだときの形（B9）：コントローラの値だけを変え、`performEdit` は呼ばずに
    /// `restartComponent(kParamValuesChanged)` でホストに値を読み直させる（VST3 の文書の「Parameters and Automation」）
    fn preset(&self, id: u32, v: f64) {
        if self.set(id, v) != kResultOk {
            return;
        }
        let h = self.handler.lock().ok().and_then(|h| h.clone());
        if let Some(h) = h {
            unsafe { h.restartComponent(RestartFlags_::kParamValuesChanged as i32) };
        }
    }

    /// 画面のボタンで値を変える。VST3 の作法（VSTGUI と同じ順）：`beginEdit` → 自分の値（`setParamNormalized` と同じ
    /// `set`）→ `performEdit` → `endEdit`。処理側へはホストが運ぶ（次の `process` の `inputParameterChanges`）。
    /// **ここから処理側の値を直には書かない**（ホストを通る道筋を確かめるための画面なので）。L だけは、動かし直す前に
    /// 処理側が新しい L を知っている要があるので、今までどおり `set` の中で知らせる（A は `IMessage`、1つのオブジェクトは直に）
    fn edit(&self, id: u32, v: f64) {
        let h = self.handler.lock().ok().and_then(|h| h.clone());
        if let Some(h) = &h {
            unsafe { h.beginEdit(id) };
        }
        if self.set(id, v) == kResultOk {
            if let Some(h) = &h {
                unsafe { h.performEdit(id, self.p.get(id)) };
            }
        }
        if let Some(h) = &h {
            unsafe { h.endEdit(id) };
        }
    }
}

macro_rules! controller_impls {
    ($t:ty) => {
        impl IEditControllerTrait for $t {
            unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
                match unsafe { read_exact(state, STATE_LEN) } {
                    Some(b) if self.control().p.decode(&b) => kResultOk,
                    _ => kResultFalse,
                }
            }
            unsafe fn setState(&self, state: *mut IBStream) -> tresult {
                match unsafe { read_exact(state, 8) } {
                    Some(b) if &b[..4] == b"PLTC" => {
                        self.control().opened.store(u32::from_le_bytes(b[4..8].try_into().unwrap()), Ordering::Release);
                        kResultOk
                    }
                    _ => kResultFalse,
                }
            }
            unsafe fn getState(&self, state: *mut IBStream) -> tresult {
                let mut b = b"PLTC".to_vec();
                b.extend_from_slice(&self.control().opened.load(Ordering::Acquire).to_le_bytes());
                unsafe { write_all(state, &b) }
            }
            unsafe fn getParameterCount(&self) -> i32 {
                self.control().count()
            }
            unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
                if index < 0 || index >= self.control().count() || info.is_null() {
                    return kInvalidArgument;
                }
                let i = unsafe { &mut *info };
                i.id = index as u32;
                copy_wstr(NAMES[index as usize], &mut i.title);
                copy_wstr(NAMES[index as usize], &mut i.shortTitle);
                copy_wstr("", &mut i.units);
                i.stepCount = if matches!(index as u32, P_CRASH | P_HANG | P_SPAM | P_BYPASS) { 1 } else { 0 };
                i.defaultNormalizedValue = if index as u32 == P_GAIN { 0.5 } else { 0.0 };
                i.unitId = 0;
                i.flags = ParameterInfo_::ParameterFlags_::kCanAutomate as i32
                    | if index as u32 == P_BYPASS { ParameterInfo_::ParameterFlags_::kIsBypass as i32 } else { 0 };
                kResultOk
            }
            unsafe fn getParamStringByValue(&self, _id: u32, v: f64, s: *mut String128) -> tresult {
                if s.is_null() {
                    return kInvalidArgument;
                }
                copy_wstr(&format!("{v:.3}"), unsafe { &mut *s });
                kResultOk
            }
            unsafe fn getParamValueByString(&self, _id: u32, s: *mut TChar, v: *mut f64) -> tresult {
                if s.is_null() || v.is_null() {
                    return kInvalidArgument;
                }
                let mut n = 0;
                while unsafe { *s.add(n) } != 0 && n < 128 {
                    n += 1;
                }
                let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s as *const u16, n) });
                match text.trim().parse::<f64>() {
                    Ok(x) => {
                        unsafe { *v = x };
                        kResultOk
                    }
                    Err(_) => kResultFalse,
                }
            }
            unsafe fn normalizedParamToPlain(&self, _id: u32, v: f64) -> f64 {
                v
            }
            unsafe fn plainParamToNormalized(&self, _id: u32, v: f64) -> f64 {
                v
            }
            unsafe fn getParamNormalized(&self, id: u32) -> f64 {
                self.control().p.get(id)
            }
            unsafe fn setParamNormalized(&self, id: u32, v: f64) -> tresult {
                self.control().set(id, v)
            }
            unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
                let h = unsafe { ComRef::from_raw(handler) }.map(|r| r.to_com_ptr());
                if let Ok(mut g) = self.control().handler.lock() {
                    *g = h;
                }
                kResultOk
            }
            unsafe fn createView(&self, name: FIDString) -> *mut IPlugView {
                if name.is_null() || unsafe { CStr::from_ptr(name) } != c"editor" {
                    return std::ptr::null_mut();
                }
                let control = self.control().clone();
                control.opened.fetch_add(1, Ordering::AcqRel);
                let odd = control.engine.as_ref().map(|e| e.odd).unwrap_or_default();
                ComWrapper::new(View { resizable: odd.resizable, huge: odd.huge, control: Some(control), ..View::default() })
                    .to_com_ptr::<IPlugView>()
                    .map(|p| p.into_raw())
                    .unwrap_or(std::ptr::null_mut())
            }
        }
    };
}

// ---------------- クラス A：プロセッサとコントローラが別 ----------------

struct ProcA {
    engine: Arc<Engine>,
    peer: Mutex<Option<ComPtr<IConnectionPoint>>>,
}

impl ProcA {
    fn engine(&self) -> &Engine {
        &self.engine
    }
}

impl Class for ProcA {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint, IProcessContextRequirements);
}

impl IPluginBaseTrait for ProcA {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        if let Ok(mut p) = self.peer.lock() {
            *p = None;
        }
        kResultOk
    }
}

component_impls!(ProcA, Some(CID_A_CTRL));

impl IProcessContextRequirementsTrait for ProcA {
    unsafe fn getProcessContextRequirements(&self) -> u32 {
        0
    }
}

impl IConnectionPointTrait for ProcA {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        let o = unsafe { ComRef::from_raw(other) }.map(|r| r.to_com_ptr());
        if let Ok(mut p) = self.peer.lock() {
            *p = o;
        }
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        if let Ok(mut p) = self.peer.lock() {
            *p = None;
        }
        kResultOk
    }
    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        let Some(m) = (unsafe { ComRef::from_raw(message) }) else { return kInvalidArgument };
        let id = unsafe { m.getMessageID() };
        if id.is_null() || unsafe { CStr::from_ptr(id) } != c"latency" {
            return kResultFalse;
        }
        let mut v = 0f64;
        match unsafe { ComRef::from_raw(m.getAttributes()) } {
            Some(a) if unsafe { a.getFloat(c"value".as_ptr(), &mut v) } == kResultOk => {
                self.engine.set_target(v);
                kResultOk
            }
            _ => kResultFalse,
        }
    }
}

struct CtrlA {
    /// 画面（`View`）も同じものを持つ
    control: Arc<Control>,
}

impl CtrlA {
    fn control(&self) -> &Arc<Control> {
        &self.control
    }
}

impl Class for CtrlA {
    type Interfaces = (IEditController, IConnectionPoint);
}

impl IPluginBaseTrait for CtrlA {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        self.control.init(context);
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        self.control.term();
        kResultOk
    }
}

controller_impls!(CtrlA);

impl IConnectionPointTrait for CtrlA {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        let o = unsafe { ComRef::from_raw(other) }.map(|r| r.to_com_ptr());
        if let Ok(mut p) = self.control.peer.lock() {
            *p = o;
        }
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        if let Ok(mut p) = self.control.peer.lock() {
            *p = None;
        }
        kResultOk
    }
    unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
        kResultFalse
    }
}

// ---------------- クラス B・モノ：1つのオブジェクト ----------------

struct Single {
    engine: Arc<Engine>,
    /// 画面（`View`）も同じものを持つ
    control: Arc<Control>,
}

impl Single {
    fn new(odd: Odd) -> Self {
        let engine = Arc::new(Engine::new(odd, false));
        Self { control: Arc::new(Control::new(false, Some(engine.clone()))), engine }
    }
    fn engine(&self) -> &Engine {
        &self.engine
    }
    fn control(&self) -> &Arc<Control> {
        &self.control
    }
}

impl Class for Single {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

impl IPluginBaseTrait for Single {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        if self.engine.odd.slow {
            std::thread::sleep(Duration::from_millis(SLOW_MS));
        }
        self.control.init(context);
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        self.control.term();
        kResultOk
    }
}

component_impls!(Single, None::<TUID>);
controller_impls!(Single);

// ---------------- 画面 ----------------

/// 画面の行（左に名前、右に今の値の文字。値はコントローラの持つ値で、ホストから来た変更も映る）
#[derive(Clone, Copy, PartialEq)]
enum Row {
    Editor,
    Gain,
    Latency,
    Echo,
    Process,
    BlockUi,
    Spam,
    Bypass,
}

const ROWS: [(Row, &str); 8] = [
    (Row::Editor, "Editor"),
    (Row::Gain, "Gain"),
    (Row::Latency, "Latency"),
    (Row::Echo, "Echo"),
    (Row::Process, "Process"),
    (Row::BlockUi, "Block UI"),
    (Row::Spam, "Spam"),
    (Row::Bypass, "Bypass"),
];

/// 画面のボタン1つ：行・文字・番号（`WM_COMMAND` の下位 16 ビット）・押すと変える値（値の番号, 0〜1）
struct Button {
    row: Row,
    label: &'static str,
    id: usize,
    set: &'static [(u32, f64)],
}

const ID_DIALOG: usize = 1;
const ID_CRASH: usize = 2;
/// 「Preset bypass」：バイパスの値を今と逆にして、`restartComponent(kParamValuesChanged)`（`Control::preset`）
const ID_PRESET_BYPASS: usize = 72;
/// 「Echo on」の響き（はっきり聞こえる値：戻り 0.6・間隔 300ms）
const ECHO_ON_GAIN: f64 = 0.6;
const ECHO_ON_MS: f64 = 300.0;

/// ボタンの表（文字は窓の中で重ならない。結合テストは文字で探して押す）
const BUTTONS: [Button; 22] = [
    Button { row: Row::Editor, label: "Dialog", id: ID_DIALOG, set: &[] },
    Button { row: Row::Editor, label: "Crash", id: ID_CRASH, set: &[] },
    Button { row: Row::Gain, label: "x0", id: 10, set: &[(P_GAIN, 0.0)] },
    Button { row: Row::Gain, label: "x0.5", id: 11, set: &[(P_GAIN, 0.25)] },
    Button { row: Row::Gain, label: "x1", id: 12, set: &[(P_GAIN, 0.5)] },
    Button { row: Row::Gain, label: "x2", id: 13, set: &[(P_GAIN, 1.0)] },
    Button { row: Row::Latency, label: "0 ms", id: 20, set: &[(P_LATENCY, 0.0)] },
    Button { row: Row::Latency, label: "10 ms", id: 21, set: &[(P_LATENCY, 10.0 / LATENCY_MAX_MS)] },
    Button { row: Row::Latency, label: "100 ms", id: 22, set: &[(P_LATENCY, 100.0 / LATENCY_MAX_MS)] },
    Button { row: Row::Latency, label: "500 ms", id: 23, set: &[(P_LATENCY, 500.0 / LATENCY_MAX_MS)] },
    Button { row: Row::Echo, label: "Echo off", id: 30, set: &[(P_ECHO_GAIN, 0.0)] },
    // 間隔を先に（戻りを先に入れると、前の間隔で一瞬響く）
    Button { row: Row::Echo, label: "Echo on", id: 31, set: &[(P_ECHO_MS, ECHO_ON_MS / 1000.0), (P_ECHO_GAIN, ECHO_ON_GAIN)] },
    Button { row: Row::Process, label: "Crash in process", id: 40, set: &[(P_CRASH, 1.0)] },
    Button { row: Row::Process, label: "Hang in process", id: 41, set: &[(P_HANG, 1.0)] },
    Button { row: Row::BlockUi, label: "Block 3 s", id: 50, set: &[(P_BLOCK_UI, 0.03)] },
    Button { row: Row::BlockUi, label: "Block 30 s", id: 51, set: &[(P_BLOCK_UI, 0.3)] },
    Button { row: Row::BlockUi, label: "Block forever", id: 52, set: &[(P_BLOCK_UI, 1.0)] },
    Button { row: Row::Spam, label: "Spam on", id: 60, set: &[(P_SPAM, 1.0)] },
    Button { row: Row::Spam, label: "Spam off", id: 61, set: &[(P_SPAM, 0.0)] },
    Button { row: Row::Bypass, label: "Bypass on", id: 70, set: &[(P_BYPASS, 1.0)] },
    Button { row: Row::Bypass, label: "Bypass off", id: 71, set: &[(P_BYPASS, 0.0)] },
    Button { row: Row::Bypass, label: "Preset bypass", id: ID_PRESET_BYPASS, set: &[] },
];

const ROW_H: i32 = 32;
const LABEL_W: i32 = 80;
const BTN_W: i32 = 110;
const BTN_H: i32 = 26;
const BTN_GAP: i32 = 6;
const VALUE_X: i32 = 10 + LABEL_W + 4 * (BTN_W + BTN_GAP);
const VALUE_W: i32 = 170;
const VIEW_W: i32 = VALUE_X + VALUE_W + 10;
const VIEW_H: i32 = 10 + ROWS.len() as i32 * ROW_H + 30;
/// 値の文字を見直す間隔（ホストの `setParamNormalized` で変わった値も映す）
const TIMER_REFRESH: usize = 1;
const REFRESH_MS: u32 = 100;
const NOTE: &str = "Each button sends its value through the host (beginEdit / performEdit / endEdit).";

fn view_class() -> Vec<u16> {
    wide("PLTestFxView")
}

/// 窓の処理が見るもの。`GWLP_USERDATA` に置き、窓が壊れるとき（`WM_NCDESTROY`）に手放す
struct ViewCtx {
    control: Arc<Control>,
    /// 行ごとの値の文字の窓と、いま出している文字
    shows: Vec<(Hwnd, Row, std::cell::RefCell<String>)>,
}

unsafe fn view_ctx<'a>(h: Hwnd) -> Option<&'a ViewCtx> {
    unsafe { (GetWindowLongPtrW(h, GWLP_USERDATA) as *const ViewCtx).as_ref() }
}

fn row_text(c: &Control, row: Row) -> String {
    let p = &c.p;
    let on = |id| if p.get(id) > 0.5 { "on" } else { "off" };
    match row {
        Row::Editor => "Crash = on the UI thread".into(),
        Row::Gain => format!("x{:.2}", p.get(P_GAIN) * 2.0),
        Row::Latency => format!("{:.0} ms", p.get(P_LATENCY) * LATENCY_MAX_MS),
        Row::Echo if p.get(P_ECHO_GAIN) <= 0.0 => "off".into(),
        Row::Echo => format!("{:.2}, every {:.0} ms", p.get(P_ECHO_GAIN).min(0.95), p.get(P_ECHO_MS) * 1000.0),
        Row::Process => format!("crash {}, hang {}", on(P_CRASH), on(P_HANG)),
        Row::BlockUi => match p.get(P_BLOCK_UI) {
            v if v <= 0.0 => "-".into(),
            v if v >= 1.0 => "last: forever".into(),
            v => format!("last: {:.0} s", v * 100.0),
        },
        Row::Spam => on(P_SPAM).into(),
        Row::Bypass if !c.has_bypass => "(no bypass parameter)".into(),
        Row::Bypass => on(P_BYPASS).into(),
    }
}

/// 値の文字を今の値にする（変わった行だけ書き直す）
fn refresh(ctx: &ViewCtx) {
    for (h, row, shown) in &ctx.shows {
        let now = row_text(&ctx.control, *row);
        let mut s = shown.borrow_mut();
        if *s != now {
            let w = wide(&now);
            unsafe { SetWindowTextW(*h, w.as_ptr()) };
            *s = now;
        }
    }
}

unsafe extern "system" fn view_proc(h: Hwnd, m: u32, w: usize, l: isize) -> isize {
    match m {
        WM_COMMAND => match w & 0xFFFF {
            ID_DIALOG => {
                let (text, cap) = (wide("PL Test Fx dialog"), wide("PL Test Fx"));
                unsafe { MessageBoxW(GetAncestor(h, GA_ROOT), text.as_ptr(), cap.as_ptr(), MB_OK) };
                return 0;
            }
            ID_CRASH => crash(),
            ID_PRESET_BYPASS => {
                if let Some(ctx) = unsafe { view_ctx(h) } {
                    let c = &ctx.control;
                    if c.has_bypass {
                        c.preset(P_BYPASS, if c.p.get(P_BYPASS) > 0.5 { 0.0 } else { 1.0 });
                    }
                    refresh(ctx);
                }
                return 0;
            }
            id => {
                if let (Some(b), Some(ctx)) = (BUTTONS.iter().find(|b| b.id == id && !b.set.is_empty()), unsafe { view_ctx(h) }) {
                    for &(p, v) in b.set {
                        ctx.control.edit(p, v);
                    }
                    refresh(ctx);
                    return 0;
                }
            }
        },
        WM_TIMER if w == TIMER_REFRESH => {
            if let Some(ctx) = unsafe { view_ctx(h) } {
                refresh(ctx);
            }
            return 0;
        }
        WM_NCDESTROY => {
            let p = unsafe { SetWindowLongPtrW(h, GWLP_USERDATA, 0) };
            if p != 0 {
                drop(unsafe { Box::from_raw(p as *mut ViewCtx) });
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

#[derive(Default)]
struct View {
    hwnd: AtomicIsize,
    frame: Mutex<Option<ComPtr<IPlugFrame>>>,
    resizable: bool,
    huge: bool,
    /// コントローラの値と `IComponentHandler`（ボタンはここを通してホストへ送る）
    control: Option<Arc<Control>>,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, t: FIDString) -> tresult {
        if !t.is_null() && unsafe { CStr::from_ptr(t) } == c"HWND" {
            kResultTrue
        } else {
            kResultFalse
        }
    }
    unsafe fn attached(&self, parent: *mut c_void, t: FIDString) -> tresult {
        if parent.is_null() || unsafe { self.isPlatformTypeSupported(t) } != kResultTrue {
            return kResultFalse;
        }
        let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class = view_class();
        let wc = WndClassW {
            style: 0,
            wndproc: Some(view_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: inst,
            icon: 0,
            cursor: 0,
            background: COLOR_BTNFACE + 1,
            menu_name: std::ptr::null(),
            class_name: class.as_ptr(),
        };
        unsafe { RegisterClassW(&wc) };
        let empty = wide("");
        let h = unsafe {
            CreateWindowExW(0, class.as_ptr(), empty.as_ptr(), WS_CHILD | WS_VISIBLE, 0, 0, VIEW_W, VIEW_H, parent as Hwnd, 0, inst, std::ptr::null_mut())
        };
        if h == 0 {
            return kResultFalse;
        }
        let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
        let child = |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, hh: i32, id: usize| -> Hwnd {
            let (c, t) = (wide(class), wide(text));
            let k = unsafe { CreateWindowExW(0, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, x, y, w, hh, h, id as isize, inst, std::ptr::null_mut()) };
            if k != 0 && font != 0 {
                unsafe { SendMessageW(k, WM_SETFONT, font as usize, 0) };
            }
            k
        };
        let has_bypass = self.control.as_ref().is_some_and(|c| c.has_bypass);
        let mut shows = Vec::new();
        for (r, (row, name)) in ROWS.iter().enumerate() {
            let y = 10 + r as i32 * ROW_H;
            // コントローラが無ければ（作られない形だが）、前からある2つのボタンだけ
            if *row != Row::Editor && self.control.is_none() {
                continue;
            }
            child("STATIC", name, SS_LEFT, 10, y + 5, LABEL_W - 6, 18, 0);
            let mut col = 0;
            for b in BUTTONS.iter().filter(|b| b.row == *row) {
                if b.row == Row::Bypass && !has_bypass {
                    continue;
                }
                child("BUTTON", b.label, BS_PUSHBUTTON, 10 + LABEL_W + col * (BTN_W + BTN_GAP), y, BTN_W, BTN_H, b.id);
                col += 1;
            }
            let v = child("STATIC", "", SS_LEFT, VALUE_X, y + 5, VALUE_W, 18, 0);
            if v != 0 {
                shows.push((v, *row, std::cell::RefCell::new(String::new())));
            }
        }
        if let Some(control) = self.control.clone() {
            child("STATIC", NOTE, SS_LEFT, 10, 10 + ROWS.len() as i32 * ROW_H + 6, VIEW_W - 20, 18, 0);
            let ctx = Box::new(ViewCtx { control, shows });
            refresh(&ctx);
            unsafe { SetWindowLongPtrW(h, GWLP_USERDATA, Box::into_raw(ctx) as isize) };
            unsafe { SetTimer(h, TIMER_REFRESH, REFRESH_MS, None) };
        }
        self.hwnd.store(h, Ordering::Release);
        kResultOk
    }
    unsafe fn removed(&self) -> tresult {
        let h = self.hwnd.swap(0, Ordering::AcqRel);
        if h != 0 {
            unsafe { DestroyWindow(h) };
        }
        // DLL を外したあとに古い窓の処理が残らないよう、窓が無くなったら登録も外す（ほかの窓があれば失敗する）
        let class = view_class();
        unsafe { UnregisterClassW(class.as_ptr(), GetModuleHandleW(std::ptr::null())) };
        kResultOk
    }
    unsafe fn onWheel(&self, _d: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _k: char16, _c: int16, _m: int16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _k: char16, _c: int16, _m: int16) -> tresult {
        kResultFalse
    }
    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        let Some(r) = (unsafe { size.as_mut() }) else { return kInvalidArgument };
        *r = if self.huge {
            ViewRect { left: 0, top: 0, right: 100_000, bottom: 100_000 }
        } else {
            ViewRect { left: 0, top: 0, right: VIEW_W, bottom: VIEW_H }
        };
        kResultOk
    }
    unsafe fn onSize(&self, r: *mut ViewRect) -> tresult {
        if let Some(r) = unsafe { r.as_ref() } {
            if self.resizable && (r.right - r.left <= 0 || r.bottom - r.top <= 0) {
                // 0 で割るプラグインの代わり
                crash();
            }
        }
        kResultOk
    }
    unsafe fn onFocus(&self, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        let f = unsafe { ComRef::from_raw(frame) }.map(|r| r.to_com_ptr());
        if let Ok(mut g) = self.frame.lock() {
            *g = f;
        }
        kResultOk
    }
    unsafe fn canResize(&self) -> tresult {
        if self.resizable {
            kResultTrue
        } else {
            kResultFalse
        }
    }
    unsafe fn checkSizeConstraint(&self, _r: *mut ViewRect) -> tresult {
        kResultOk
    }
}

// ---------------- 工場 ----------------

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

const CLASSES: [(TUID, &str, &str); 8] = [
    (CID_A, "Audio Module Class", "PL Test Fx A"),
    (CID_A_CTRL, "Component Controller Class", "PL Test Fx A"),
    (CID_B, "Audio Module Class", "PL Test Fx B"),
    (CID_MONO, "Audio Module Class", "PL Test Mono"),
    (CID_HUGE, "Audio Module Class", "PL Test Huge"),
    (CID_PICKY, "Audio Module Class", "PL Test Picky"),
    (CID_BIG, "Audio Module Class", "PL Test Big"),
    (CID_SLOW, "Audio Module Class", "PL Test Slow"),
];

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let Some(i) = (unsafe { info.as_mut() }) else { return kInvalidArgument };
        copy_cstr("PL Player test", &mut i.vendor);
        copy_cstr("", &mut i.url);
        copy_cstr("", &mut i.email);
        i.flags = PFactoryInfo_::FactoryFlags_::kUnicode as int32;
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let (Some(i), Some(c)) = (unsafe { info.as_mut() }, CLASSES.get(index as usize)) else { return kInvalidArgument };
        i.cid = c.0;
        i.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstr(c.1, &mut i.category);
        copy_cstr(c.2, &mut i.name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        if cid.is_null() || iid.is_null() || obj.is_null() {
            return kInvalidArgument;
        }
        let c = unsafe { *(cid as *const TUID) };
        let made = if c == CID_A {
            ComWrapper::new(ProcA { engine: Arc::new(Engine::new(Odd::default(), true)), peer: Mutex::new(None) }).to_com_ptr::<FUnknown>()
        } else if c == CID_A_CTRL {
            ComWrapper::new(CtrlA { control: Arc::new(Control::new(true, None)) }).to_com_ptr::<FUnknown>()
        } else if c == CID_B {
            ComWrapper::new(Single::new(Odd { resizable: true, ..Odd::default() })).to_com_ptr::<FUnknown>()
        } else if c == CID_MONO {
            ComWrapper::new(Single::new(Odd { mono: true, ..Odd::default() })).to_com_ptr::<FUnknown>()
        } else if c == CID_HUGE {
            ComWrapper::new(Single::new(Odd { huge: true, ..Odd::default() })).to_com_ptr::<FUnknown>()
        } else if c == CID_PICKY {
            ComWrapper::new(Single::new(Odd { picky: true, ..Odd::default() })).to_com_ptr::<FUnknown>()
        } else if c == CID_BIG {
            ComWrapper::new(Single::new(Odd { big: true, ..Odd::default() })).to_com_ptr::<FUnknown>()
        } else if c == CID_SLOW {
            ComWrapper::new(Single::new(Odd { slow: true, ..Odd::default() })).to_com_ptr::<FUnknown>()
        } else {
            None
        };
        let Some(made) = made else {
            unsafe { *obj = std::ptr::null_mut() };
            return kInvalidArgument;
        };
        let p = made.as_ptr();
        unsafe { ((*(*p).vtbl).queryInterface)(p, iid as *mut TUID, obj) }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let (Some(i), Some(c)) = (unsafe { info.as_mut() }, CLASSES.get(index as usize)) else { return kInvalidArgument };
        i.cid = c.0;
        i.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstr(c.1, &mut i.category);
        copy_cstr(c.2, &mut i.name);
        i.classFlags = 0;
        copy_cstr("Fx", &mut i.subCategories);
        copy_cstr("PL Player test", &mut i.vendor);
        copy_cstr("0.1.0", &mut i.version);
        copy_cstr("VST 3.7", &mut i.sdkVersion);
        kResultOk
    }
}

#[no_mangle]
extern "system" fn InitDll() -> bool {
    true
}

#[no_mangle]
extern "system" fn ExitDll() -> bool {
    spam(false);
    true
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    // 相方の DLL が読めていること（読み込み時に要るので、ここまで来ていれば読めている）
    if unsafe { pl_test_companion_value() } != 0x504C {
        return std::ptr::null_mut();
    }
    ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>().map(|p| p.into_raw()).unwrap_or(std::ptr::null_mut())
}
