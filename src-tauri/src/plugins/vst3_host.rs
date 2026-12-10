//! 子：VST3 の読み込み・呼び順・ホストの口（プラグインの仕様 3.7・3.8・3.10・3.11・3.13・5.3）。
//!
//! - DLL は `LoadLibraryExW`（DLL のあるフォルダと既定の場所を探す。作業フォルダと PATH は探さない。B20）で読む。
//!   `InitDll` があれば呼び、`GetPluginFactory` で工場を受け取る。同じ DLL は1回だけ読む（`Modules`）
//! - 1つのプラグインの読み方は 3.13 の順：コンポーネントを作る → `initialize` → コントローラ（同じオブジェクトか、
//!   `getControllerClassId` で作る）→ 互いの `IConnectionPoint` をつなぐ → 状態を戻す → バス（左右2ch）→
//!   `setupProcessing` → `setActive(true)` → `getLatencySamples` → `setProcessing(true)`
//! - ホストの口：`IHostApplication`（`IMessage`・`IAttributeList` を作れる）・`IComponentHandler`・`IBStream`（メモリの上）・
//!   `IParameterChanges`／`IParamValueQueue`（作るときに確保した数だけ。処理スレッドで確保しない）。`IPlugFrame` は `editor`
//! - **処理スレッドを待たせない動かし直し**（強いリセット 3.7・L が変わった 3.10・レートの設定 3.11）：プラグインごとの
//!   原子変数の印で、処理スレッドが `setProcessing(false)` → UI スレッドが `setActive(false)`・（`setupProcessing`）・
//!   `setActive(true)` → 処理スレッドが `setProcessing(true)`。印の付いている間、そのプラグインの出口は無音
//! - 一時的に切る（3.8）：バイパスの値（`kIsBypass`）があればそれで切る。無ければ処理を呼ばず、そのプラグインの L だけ遅らせる。
//!   値のあるプラグインは、プラグインの側（画面の `performEdit`・`restartComponent(kParamValuesChanged)`）で変わった値を
//!   正にする（B9。作者の決定 2026-12-05）。印（`Shared::bypass`）を合わせ、本体へは UI スレッドが並びの知らせで送る
//! - 処理スレッドの中では、メモリを確保しない・ロックで待たない・UI スレッドを待たない
//!
//! 処理スレッドの持ち物（`Rt`）は、プラグインごとの `Shared` の中に置く（鎖を作り直しても続きから使う）。触るのは処理
//! スレッドだけ。例外は、読み込みの途中（まだ鎖に入れていない）と、動かし直しで処理スレッドが手を止めている間（印が
//! 「止めた」）の UI スレッド。順番は印の原子変数（Acquire／Release）で決める。

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use rtrb::{Consumer, Producer, RingBuffer};
use vst3::Steinberg::Vst::{
    BusDirections_, IAttributeList, IAttributeListTrait, IAudioProcessor, IAudioProcessorTrait, IComponent,
    IComponentHandler, IComponentHandlerTrait, IComponentTrait, IConnectionPoint, IConnectionPointTrait,
    IEditController, IEditControllerTrait, IHostApplication, IHostApplicationTrait, IMessage, IMessageTrait,
    IParamValueQueue, IParamValueQueueTrait, IParameterChanges, IParameterChangesTrait, MediaTypes_, ParamID,
    ParameterInfo, ParameterInfo_, ProcessContext, ProcessContext_, ProcessData, ProcessModes_, ProcessSetup,
    RestartFlags_, SpeakerArr, SpeakerArrangement, String128, SymbolicSampleSizes_, TChar, AudioBusBuffers,
    AudioBusBuffers__type0,
};
use vst3::Steinberg::{
    tresult, FIDString, FUnknown, IBStream, IBStreamTrait, IBStream_, IPluginBaseTrait, IPluginFactory, IPluginFactory2,
    IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, PFactoryInfo, TUID,
};
use vst3::Steinberg::{kInvalidArgument, kNoInterface, kNotImplemented, kResultFalse, kResultOk};
use vst3::{Class, ComPtr, ComWrapper, Interface};
use windows::core::{s, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};
use windows::Win32::System::Threading::SetEvent;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use super::host_main::plugin_call;
use super::limits::{EDIT_FLUSH_WAIT, EDIT_QUEUE, MAX_BLOCK_FRAMES, PARAM_POINTS, PARAM_SLOTS, STATE_MAX_BYTES};
use std::time::Duration;
use super::wire::{b64_decode, b64_encode, ClassReport, PluginReport, PluginSpec, PluginStatus, StateBlob, SCAN_CLASSES_MAX};
use crate::audio::sync::tuning::PLUGIN_BLOCK_MS;

/// 処理スレッドから隠し窓への知らせ（動かし直しの印を見て）
pub(crate) const WM_RESTART: u32 = WM_APP + 2;

/// 子の中で1つだけのもの（子は出力1つぶんの処理）
static UI_HWND: AtomicIsize = AtomicIsize::new(0);
static RT_WAKE: AtomicIsize = AtomicIsize::new(0);
/// 隠し窓へ「動かし直しの印を見て」を送ったが、まだ UI スレッドが見ていない（積み上げない）
static RESTART_POSTED: AtomicBool = AtomicBool::new(false);
/// UI スレッドがプラグインを読み込んでいる（入れ子の数）。この間に来た強いリセットは、ふつうの切る作法に落とし（3.9）、
/// L の変更などの動かし直しは、読み込みが終わるまで止めずに待たせる（読み込みは1つ 30 秒まで。その間無音にすると、
/// 本体が「動かし直しで無音」の 10 秒で子を止めてしまうため）
pub(crate) static UI_LOADING: AtomicU32 = AtomicU32::new(0);

fn ui_loading() -> bool {
    UI_LOADING.load(Ordering::Acquire) > 0
}

/// 遅らせの入れ物の長さ（L が上限＝レートの 0.5 秒を超えるプラグインは使わないので作らない。3.6・3.14）
fn delay_len(latency: u32, rate: u32) -> u32 {
    if latency <= rate / 2 {
        latency
    } else {
        0
    }
}
/// 強いリセットをふつうの切る作法に落とした数（UI スレッドがログに出す）
pub(crate) static STRONG_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// 隠し窓（処理スレッドからの知らせの宛先）と、処理スレッドを起こす合図を決める（子の始めに1回）
pub(crate) fn set_signals(ui: HWND, rt_wake: HANDLE) {
    UI_HWND.store(ui.0 as isize, Ordering::Release);
    RT_WAKE.store(rt_wake.0 as isize, Ordering::Release);
}

pub(crate) fn ui_hwnd() -> HWND {
    HWND(UI_HWND.load(Ordering::Acquire) as *mut c_void)
}

/// 処理スレッドを起こす（ブロックが無くても、動かし直しの印と鎖の入れ替えを見る）
pub(crate) fn wake_rt() {
    let h = RT_WAKE.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(h as *mut c_void));
        }
    }
}

/// 処理スレッドから：隠し窓へ知らせる（メモリを確保しない。送れなくても、UI スレッドの見直しのタイマーが拾う）
fn post_ui() {
    if RESTART_POSTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let h = UI_HWND.load(Ordering::Acquire);
    let ok = h != 0 && unsafe { PostMessageW(Some(HWND(h as *mut c_void)), WM_RESTART, WPARAM(0), LPARAM(0)) }.is_ok();
    if !ok {
        RESTART_POSTED.store(false, Ordering::Release);
    }
}

/// UI スレッドが動かし直しの印を見る前に呼ぶ（このあとに立った印は、また知らせが来る）
pub(crate) fn restart_seen() {
    RESTART_POSTED.store(false, Ordering::Release);
}

// ---------------- 動かし直しの印 ----------------

const R_IDLE: u8 = 0;
/// 頼まれた（処理スレッドが次に見たら setProcessing(false)）
const R_REQ: u8 = 1;
/// 処理スレッドが手を止めた（UI スレッドが setActive を切り替える）
const R_STOPPED: u8 = 2;
/// UI スレッドが済ませた（処理スレッドが setProcessing(true) で戻す）
const R_DONE: u8 = 3;

/// 動かし直しの種類（重ねてよい）
pub(crate) const K_STRONG: u8 = 1;
pub(crate) const K_LATENCY: u8 = 2;
pub(crate) const K_RATE: u8 = 4;

/// バイパスの値（0〜1）が「切っている」か（3.8。B9）。バイパスの値は段が1つ（`stepCount` 1）なので、VST3 の文書の
/// 「正規化した値 → 段」の式 `min(stepCount, normalized * (stepCount + 1))` で 1 になるもの＝ 0.5 以上
pub(crate) fn bypass_on(v: f64) -> bool {
    v >= 0.5
}

/// 1ブロックの最大フレーム数（出力のレートで 10ms。`setupProcessing` の `maxSamplesPerBlock`。3.3）
pub(crate) fn block_frames(rate: u32) -> usize {
    ((rate as usize) * PLUGIN_BLOCK_MS as usize / 1000).clamp(1, MAX_BLOCK_FRAMES)
}

// ---------------- 値の受け渡し（IParameterChanges／IParamValueQueue） ----------------

struct QueueData {
    id: ParamID,
    n: usize,
    pts: [(i32, f64); PARAM_POINTS],
}

/// 1つの値の点の列。作るとき（UI スレッド）にだけ確保する。触るのは処理スレッド（`process` の中のプラグインを含む）だけ
pub(crate) struct ParamQueue {
    d: UnsafeCell<QueueData>,
}

unsafe impl Send for ParamQueue {}
unsafe impl Sync for ParamQueue {}

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        unsafe { (*self.d.get()).id }
    }

    unsafe fn getPointCount(&self) -> i32 {
        unsafe { (*self.d.get()).n as i32 }
    }

    unsafe fn getPoint(&self, index: i32, sample_offset: *mut i32, value: *mut f64) -> tresult {
        let d = unsafe { &*self.d.get() };
        if index < 0 || index as usize >= d.n {
            return kInvalidArgument;
        }
        let (o, v) = d.pts[index as usize];
        unsafe {
            if !sample_offset.is_null() {
                *sample_offset = o;
            }
            if !value.is_null() {
                *value = v;
            }
        }
        kResultOk
    }

    unsafe fn addPoint(&self, sample_offset: i32, value: f64, index: *mut i32) -> tresult {
        let d = unsafe { &mut *self.d.get() };
        if d.n >= PARAM_POINTS {
            return kResultFalse;
        }
        d.pts[d.n] = (sample_offset, value);
        d.n += 1;
        if !index.is_null() {
            unsafe { *index = d.n as i32 - 1 };
        }
        kResultOk
    }
}

/// 1ブロックぶんの値の変更（入るのは `PARAM_SLOTS` 個まで。あふれた分は次のブロックへ回す）
pub(crate) struct ParamChanges {
    qs: Vec<ComWrapper<ParamQueue>>,
    n: UnsafeCell<usize>,
}

unsafe impl Send for ParamChanges {}
unsafe impl Sync for ParamChanges {}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl ParamChanges {
    fn new() -> Self {
        let qs = (0..PARAM_SLOTS)
            .map(|_| ComWrapper::new(ParamQueue { d: UnsafeCell::new(QueueData { id: 0, n: 0, pts: [(0, 0.0); PARAM_POINTS] }) }))
            .collect();
        Self { qs, n: UnsafeCell::new(0) }
    }

    fn count(&self) -> usize {
        unsafe { *self.n.get() }
    }

    fn clear(&self) {
        unsafe { *self.n.get() = 0 };
    }

    fn queue_ptr(&self, i: usize) -> *mut IParamValueQueue {
        self.qs[i].as_com_ref::<IParamValueQueue>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut())
    }

    /// 値 `id` の列（無ければ空いた所に作る）。いっぱいなら None
    fn slot(&self, id: ParamID) -> Option<usize> {
        let n = self.count();
        for i in 0..n {
            if unsafe { (*self.qs[i].d.get()).id } == id {
                return Some(i);
            }
        }
        if n >= self.qs.len() {
            return None;
        }
        unsafe {
            let d = &mut *self.qs[n].d.get();
            d.id = id;
            d.n = 0;
            *self.n.get() = n + 1;
        }
        Some(n)
    }

    /// 頭（offset 0）に値を1つ置く（同じ値が来ていれば最後の値にする）。入らなければ false
    fn put(&self, id: ParamID, v: f64) -> bool {
        let Some(i) = self.slot(id) else { return false };
        let d = unsafe { &mut *self.qs[i].d.get() };
        d.pts[0] = (0, v);
        d.n = 1;
        true
    }

    /// 列 `i` の最後の値
    fn last(&self, i: usize) -> Option<(ParamID, f64)> {
        let d = unsafe { &*self.qs[i].d.get() };
        (d.n > 0).then(|| (d.id, d.pts[d.n - 1].1))
    }
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> i32 {
        self.count() as i32
    }

    unsafe fn getParameterData(&self, index: i32) -> *mut IParamValueQueue {
        if index < 0 || index as usize >= self.count() {
            return std::ptr::null_mut();
        }
        self.queue_ptr(index as usize)
    }

    unsafe fn addParameterData(&self, id: *const ParamID, index: *mut i32) -> *mut IParamValueQueue {
        if id.is_null() {
            return std::ptr::null_mut();
        }
        match self.slot(unsafe { *id }) {
            Some(i) => {
                if !index.is_null() {
                    unsafe { *index = i as i32 };
                }
                self.queue_ptr(i)
            }
            None => std::ptr::null_mut(),
        }
    }
}

// ---------------- 処理スレッドの持ち物 ----------------

/// 1つのプラグインを処理するための入れ物。作るとき（UI スレッド）に全部確保する
struct Rt {
    edits: Consumer<(ParamID, f64)>,
    /// 前のブロックで入らなかった値
    carry: Option<(ParamID, f64)>,
    outs: Producer<(ParamID, f64)>,
    pin: ComWrapper<ParamChanges>,
    pout: ComWrapper<ParamChanges>,
    /// 左右の入口・出口と、補助のバス（サイドチェインなど。使わない）の入口（無音）・出口（捨てる）
    bufs: Vec<Vec<f32>>,
    in_ptrs: Vec<*mut f32>,
    out_ptrs: Vec<*mut f32>,
    in_buses: Vec<AudioBusBuffers>,
    out_buses: Vec<AudioBusBuffers>,
    has_aux_in: bool,
    ctx: ProcessContext,
    rate: u32,
    max_block: usize,
    /// バイパスの値を持たないプラグインを切っている間の遅らせ（左右を交互に。L フレーム）
    delay: Vec<f32>,
    dpos: usize,
    bypassed: bool,
}

const B_IN_L: usize = 0;
const B_IN_R: usize = 1;
const B_OUT_L: usize = 2;
const B_OUT_R: usize = 3;
const B_AUX_IN: usize = 4;
const B_AUX_OUT: usize = 5;

impl Rt {
    /// 左右の本線だけの形で作る（バスの形が分かったら `reshape`）
    fn new(edits: Consumer<(ParamID, f64)>, outs: Producer<(ParamID, f64)>, rate: u32) -> Box<Self> {
        let mut rt = Box::new(Self {
            edits,
            carry: None,
            outs,
            pin: ComWrapper::new(ParamChanges::new()),
            pout: ComWrapper::new(ParamChanges::new()),
            bufs: (0..6).map(|_| vec![0.0f32; MAX_BLOCK_FRAMES]).collect(),
            in_ptrs: Vec::new(),
            out_ptrs: Vec::new(),
            in_buses: Vec::new(),
            out_buses: Vec::new(),
            has_aux_in: false,
            ctx: unsafe { std::mem::zeroed() },
            rate,
            max_block: block_frames(rate),
            delay: Vec::new(),
            dpos: 0,
            bypassed: false,
        });
        rt.reshape(&[2], &[2]);
        rt
    }

    /// バスの形を決める。`ins`・`outs` はバスごとのチャンネル数（0 番が左右の本線）。補助のバスは、入口は無音の入れ物を、
    /// 出口は捨てる入れ物を指す（UI スレッド：読み込みの途中だけ）
    fn reshape(&mut self, ins: &[u32], outs: &[u32]) {
        let ptr = |rt: &mut Rt, i: usize| rt.bufs[i].as_mut_ptr();
        // チャンネルの指し先の列を先に全部作り（このあと伸ばさない）、バスはその中を指す
        let mut ip = vec![ptr(self, B_IN_L), ptr(self, B_IN_R)];
        let mut op = vec![ptr(self, B_OUT_L), ptr(self, B_OUT_R)];
        for &c in &ins[1..] {
            for _ in 0..c {
                ip.push(ptr(self, B_AUX_IN));
            }
        }
        for &c in &outs[1..] {
            for _ in 0..c {
                op.push(ptr(self, B_AUX_OUT));
            }
        }
        self.in_ptrs = ip;
        self.out_ptrs = op;
        let bus = |ptrs: &mut Vec<*mut f32>, chans: &[u32], i: usize| {
            let start: usize = if i == 0 { 0 } else { 2 + chans[1..i].iter().sum::<u32>() as usize };
            let c = if i == 0 { 2 } else { chans[i] };
            AudioBusBuffers {
                numChannels: c as i32,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 { channelBuffers32: unsafe { ptrs.as_mut_ptr().add(start) } },
            }
        };
        self.in_buses = (0..ins.len()).map(|i| bus(&mut self.in_ptrs, ins, i)).collect();
        self.out_buses = (0..outs.len()).map(|i| bus(&mut self.out_ptrs, outs, i)).collect();
        self.has_aux_in = ins.len() > 1;
    }

    fn set_rate(&mut self, rate: u32) {
        self.rate = rate;
        self.max_block = block_frames(rate);
    }

    /// 切っている間の遅らせを L フレームに作り直す（UI スレッド：読み込みと、処理スレッドが手を止めている間だけ）
    fn resize_delay(&mut self, latency: u32) {
        self.delay = vec![0.0; latency as usize * 2];
        self.dpos = 0;
    }

    fn clear_delay(&mut self) {
        self.delay.fill(0.0);
        self.dpos = 0;
    }

    /// バイパスの値を持たないプラグインを切っている間：処理を呼ばず、L だけ遅らせて渡す
    fn delay_block(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = self.delay.len() / 2;
        if n == 0 {
            return;
        }
        for i in 0..l.len().min(r.len()) {
            std::mem::swap(&mut l[i], &mut self.delay[2 * self.dpos]);
            std::mem::swap(&mut r[i], &mut self.delay[2 * self.dpos + 1]);
            self.dpos = (self.dpos + 1) % n;
        }
    }

    /// 渡していないつまみの変更がある
    fn has_edits(&self) -> bool {
        self.carry.is_some() || !self.edits.is_empty()
    }

    /// つまみの変更（UI スレッドから）を、次の呼び出しの頭に置く（入らない分は次へ）
    fn take_edits(&mut self) {
        self.pin.clear();
        if let Some((id, v)) = self.carry.take() {
            if !self.pin.put(id, v) {
                self.carry = Some((id, v));
            }
        }
        while self.carry.is_none() {
            let Ok((id, v)) = self.edits.pop() else { break };
            if !self.pin.put(id, v) {
                self.carry = Some((id, v));
            }
        }
    }

    /// 音の無い間に、つまみの変更だけを渡す（`numSamples` 0・バス無しの `process`。VST3 の「値を流す」呼び方）。
    /// 状態を取る前に、回したつまみがプロセッサの側にも届いているようにする
    fn flush(&mut self, proc: &ComPtr<IAudioProcessor>) {
        self.take_edits();
        self.pout.clear();
        let pin = self.pin.as_com_ref::<IParameterChanges>().map(|c| c.as_ptr()).unwrap_or(std::ptr::null_mut());
        let pout = self.pout.as_com_ref::<IParameterChanges>().map(|c| c.as_ptr()).unwrap_or(std::ptr::null_mut());
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: 0,
            numInputs: 0,
            numOutputs: 0,
            inputs: std::ptr::null_mut(),
            outputs: std::ptr::null_mut(),
            inputParameterChanges: pin,
            outputParameterChanges: pout,
            inputEvents: std::ptr::null_mut(),
            outputEvents: std::ptr::null_mut(),
            processContext: std::ptr::null_mut(),
        };
        unsafe { proc.process(&mut data) };
        self.forward_outs();
    }

    fn forward_outs(&mut self) {
        // プラグインから来た値（メーターなど）は、UI スレッドがコントローラへ渡す
        for i in 0..self.pout.count() {
            if let Some(e) = self.pout.last(i) {
                let _ = self.outs.push(e);
            }
        }
    }

    /// 1回ぶん（`max_block` 以下）を `process` に通す
    fn run(&mut self, proc: &ComPtr<IAudioProcessor>, l: &mut [f32], r: &mut [f32], time: i64) {
        let n = l.len().min(r.len()).min(self.max_block);
        self.bufs[B_IN_L][..n].copy_from_slice(&l[..n]);
        self.bufs[B_IN_R][..n].copy_from_slice(&r[..n]);
        if self.has_aux_in {
            self.bufs[B_AUX_IN][..n].fill(0.0);
        }
        self.take_edits();
        self.pout.clear();
        self.ctx.state = (ProcessContext_::StatesAndFlags_::kPlaying | ProcessContext_::StatesAndFlags_::kContTimeValid) as u32;
        self.ctx.sampleRate = self.rate as f64;
        self.ctx.projectTimeSamples = time;
        self.ctx.continousTimeSamples = time;
        for b in self.in_buses.iter_mut().chain(self.out_buses.iter_mut()) {
            b.silenceFlags = 0;
        }
        let pin = self.pin.as_com_ref::<IParameterChanges>().map(|c| c.as_ptr()).unwrap_or(std::ptr::null_mut());
        let pout = self.pout.as_com_ref::<IParameterChanges>().map(|c| c.as_ptr()).unwrap_or(std::ptr::null_mut());
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: n as i32,
            numInputs: self.in_buses.len() as i32,
            numOutputs: self.out_buses.len() as i32,
            inputs: self.in_buses.as_mut_ptr(),
            outputs: self.out_buses.as_mut_ptr(),
            inputParameterChanges: pin,
            outputParameterChanges: pout,
            inputEvents: std::ptr::null_mut(),
            outputEvents: std::ptr::null_mut(),
            processContext: &mut self.ctx,
        };
        unsafe { proc.process(&mut data) };
        l[..n].copy_from_slice(&self.bufs[B_OUT_L][..n]);
        r[..n].copy_from_slice(&self.bufs[B_OUT_R][..n]);
        self.forward_outs();
    }
}

// ---------------- プラグインごとの、UI スレッドと処理スレッドの共有 ----------------

/// 1つのプラグインの、スレッドをまたぐ持ち物
pub(crate) struct Shared {
    proc: ComPtr<IAudioProcessor>,
    /// バイパスの値の番号（-1 は無い）
    bypass_param: AtomicI64,
    /// このプラグインの L（出力のレートのフレーム）
    pub(crate) latency: AtomicU32,
    /// 並びの L の上限（0.5 秒）に入っている（3.6）。外れていれば素通りで、L に数えない
    pub(crate) enabled: AtomicBool,
    /// 一時的に切っている（3.8）。値の無いプラグインは処理スレッドがこれで切る。値のあるプラグインは、プラグインの値の写し
    /// （本体の頼み・読み込み・プラグインの側の変更で合わせる。報告の `bypass` はこれ）
    pub(crate) bypass: AtomicBool,
    /// プラグインの側でバイパスの値が変わった（UI スレッドが本体へ並びの知らせを送る。B9）
    bypass_seen: AtomicBool,
    /// プラグインが `restartComponent(kParamValuesChanged | kReloadComponent)` を呼んだ（UI スレッドがコントローラの
    /// バイパスの値を読み直す。B9）
    reread: AtomicBool,
    pub(crate) strong_reset: AtomicBool,
    restart: AtomicU8,
    kind: AtomicU8,
    /// setProcessing(true) が効いている
    processing: AtomicBool,
    /// レートの設定の動かし直しで使うレート
    target_rate: AtomicU32,
    /// 動かし直しでプラグインが断った（`setupProcessing`・`setActive`）。それからは処理を呼ばず素通り（「断った」）
    pub(crate) failed: AtomicBool,
    /// 状態が変わった（つまみ・プラグインの知らせ）と、最後に変わった時刻（QPC ns）
    dirty: AtomicBool,
    last_edit_ns: AtomicU64,
    edits_tx: Mutex<Producer<(ParamID, f64)>>,
    outs_rx: Mutex<Consumer<(ParamID, f64)>>,
    rt: UnsafeCell<Box<Rt>>,
}

// 処理スレッドの持ち物（rt）は上の決まり（頭の説明）で1人ずつ触る。ほかは原子変数とロック
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn new(proc: ComPtr<IAudioProcessor>, rate: u32) -> Arc<Self> {
        let (etx, erx) = RingBuffer::new(EDIT_QUEUE);
        let (otx, orx) = RingBuffer::new(EDIT_QUEUE);
        let rt = Rt::new(erx, otx, rate);
        Arc::new(Self {
            proc,
            bypass_param: AtomicI64::new(-1),
            latency: AtomicU32::new(0),
            enabled: AtomicBool::new(true),
            bypass: AtomicBool::new(false),
            bypass_seen: AtomicBool::new(false),
            reread: AtomicBool::new(false),
            strong_reset: AtomicBool::new(false),
            restart: AtomicU8::new(R_IDLE),
            kind: AtomicU8::new(0),
            processing: AtomicBool::new(false),
            target_rate: AtomicU32::new(rate),
            failed: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            last_edit_ns: AtomicU64::new(0),
            edits_tx: Mutex::new(etx),
            outs_rx: Mutex::new(orx),
            rt: UnsafeCell::new(rt),
        })
    }

    /// UI スレッドから処理スレッドの持ち物を触る。**読み込みの途中（鎖に入れる前）か、印が「止めた」の間だけ**
    #[allow(clippy::mut_from_ref)]
    unsafe fn rt_ui(&self) -> &mut Rt {
        unsafe { &mut *self.rt.get() }
    }

    pub(crate) fn bypass_param(&self) -> Option<ParamID> {
        let v = self.bypass_param.load(Ordering::Acquire);
        (v >= 0).then_some(v as ParamID)
    }

    /// プラグインの側でバイパスの値が `v`（0〜1）になった（B9）。値の無いプラグインでは何もしない（印は処理スレッドが
    /// 切るのに使うので、プラグインから来た値で動かさない）。印が変わったら、本体へ知らせる印を付ける
    pub(crate) fn plugin_bypass(&self, v: f64) {
        if self.bypass_param().is_none() || !v.is_finite() {
            return;
        }
        let on = bypass_on(v);
        if self.bypass.swap(on, Ordering::AcqRel) != on {
            self.bypass_seen.store(true, Ordering::Release);
        }
    }

    /// プラグインの側で変わったバイパスを、本体へまだ知らせていなければ、印を下ろして true
    pub(crate) fn take_bypass_seen(&self) -> bool {
        self.bypass_seen.swap(false, Ordering::AcqRel)
    }

    /// つまみの変更を処理スレッドへ渡す（次のブロックの `inputParameterChanges`）。いっぱいなら捨てる
    pub(crate) fn push_edit(&self, id: ParamID, v: f64) {
        if let Ok(mut tx) = self.edits_tx.lock() {
            let _ = tx.push((id, v));
        }
        // 音が流れていなくても、処理スレッドが起きて値を流す（`Rt::flush`）
        wake_rt();
    }

    /// 渡したつまみの変更を、処理スレッドが全部受け取るまで待つ（最大 `within`。状態を取る前）
    fn wait_edits_taken(&self, within: Duration) {
        let end = std::time::Instant::now() + within;
        loop {
            let empty = self.edits_tx.lock().map(|tx| tx.slots() == tx.buffer().capacity()).unwrap_or(true);
            if empty || self.restart_pending() || std::time::Instant::now() >= end {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// 状態が変わった（2 秒動きが無くなったら UI スレッドが本体へ送る。5.3）
    pub(crate) fn touch(&self) {
        self.last_edit_ns.store(crate::audio::sync::qpc_now_ns(), Ordering::Release);
        self.dirty.store(true, Ordering::Release);
    }

    /// 変わってから `idle_ns` 以上たっていれば、印を下ろして true
    pub(crate) fn take_dirty_if_idle(&self, now_ns: u64, idle_ns: u64) -> bool {
        if !self.dirty.load(Ordering::Acquire) {
            return false;
        }
        if now_ns.saturating_sub(self.last_edit_ns.load(Ordering::Acquire)) < idle_ns {
            return false;
        }
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// 動かし直しを頼む（どのスレッドからでも。処理スレッドからも呼ぶので、確保もロックもしない）
    pub(crate) fn request(&self, kind: u8) {
        self.kind.fetch_or(kind, Ordering::AcqRel);
        let _ = self.restart.compare_exchange(R_IDLE, R_REQ, Ordering::AcqRel, Ordering::Acquire);
        wake_rt();
    }

    pub(crate) fn restart_pending(&self) -> bool {
        self.restart.load(Ordering::Acquire) != R_IDLE
    }

    /// 処理スレッドが手を止めている（出口は無音）。頼まれただけ（読み込みの間で待たせている）なら、まだ処理する
    pub(crate) fn silenced(&self) -> bool {
        matches!(self.restart.load(Ordering::Acquire), R_STOPPED | R_DONE)
    }

    /// 読み込みの終わり：読み込みの途中に来た動かし直しの頼みは捨てる（L はこのあとで読み直す）
    fn reset_restart(&self) {
        self.kind.store(0, Ordering::Release);
        self.restart.store(R_IDLE, Ordering::Release);
    }

    /// 処理スレッド：印を進める
    fn step(&self) {
        loop {
            match self.restart.load(Ordering::Acquire) {
                R_REQ => {
                    if ui_loading() && self.kind.load(Ordering::Acquire) & K_STRONG == 0 {
                        // 読み込みが終わるまで待たせる（終わったら起こされる。`Loading` の drop）
                        return;
                    }
                    if self.processing.swap(false, Ordering::AcqRel) {
                        unsafe { self.proc.setProcessing(0) };
                    }
                    self.restart.store(R_STOPPED, Ordering::Release);
                    post_ui();
                    return;
                }
                R_DONE => {
                    if self.kind.load(Ordering::Acquire) != 0 {
                        // 済ませている間に、また頼まれた
                        self.restart.store(R_REQ, Ordering::Release);
                        continue;
                    }
                    if !self.failed.load(Ordering::Acquire) {
                        unsafe { self.proc.setProcessing(1) };
                        self.processing.store(true, Ordering::Release);
                        unsafe { (*self.rt.get()).clear_delay() };
                    }
                    self.restart.store(R_IDLE, Ordering::Release);
                    // setProcessing(true) の間に頼まれた分（`request` の IDLE→REQ は DONE の間は効かない）を拾い直す
                    if self.kind.load(Ordering::Acquire) != 0
                        && self.restart.compare_exchange(R_IDLE, R_REQ, Ordering::AcqRel, Ordering::Acquire).is_ok()
                    {
                        continue;
                    }
                    return;
                }
                _ => return,
            }
        }
    }

    /// 処理スレッド：ふつうの切る作法（3.7。setProcessing(false) → setProcessing(true)）
    fn soft_cut(&self) {
        if self.processing.load(Ordering::Acquire) {
            unsafe {
                self.proc.setProcessing(0);
                self.proc.setProcessing(1);
            }
        }
        unsafe { (*self.rt.get()).clear_delay() };
    }
}

/// 処理スレッドの鎖に入れる1つ（`chain::Effect`）。中身は `Shared` にあるので、鎖を作り直しても続きから処理する
pub(crate) struct Vst3Effect(pub(crate) Arc<Shared>);

impl super::chain::Effect for Vst3Effect {
    fn latency(&self) -> u32 {
        if self.0.enabled.load(Ordering::Acquire) {
            self.0.latency.load(Ordering::Acquire)
        } else {
            0
        }
    }

    fn cut(&mut self) {
        let sh = &*self.0;
        if sh.silenced() || sh.failed.load(Ordering::Acquire) || !sh.enabled.load(Ordering::Acquire) {
            // 動かし直している（戻すときに中の状態は戻る）・使っていない（L の上限で外した・断った）
            return;
        }
        if sh.strong_reset.load(Ordering::Acquire) {
            if !ui_loading() {
                sh.request(K_STRONG);
                sh.step();
                return;
            }
            // UI スレッドが読み込みの途中：ふつうの切る作法に落とす（3.9。ログは UI スレッドが出す）
            STRONG_FALLBACKS.fetch_add(1, Ordering::Relaxed);
        }
        sh.soft_cut();
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32], time: i64) {
        let sh = &*self.0;
        sh.step();
        if sh.silenced() {
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        if !sh.enabled.load(Ordering::Acquire) || sh.failed.load(Ordering::Acquire) {
            return;
        }
        let rt = unsafe { &mut *sh.rt.get() };
        if sh.bypass_param().is_none() {
            if sh.bypass.load(Ordering::Acquire) {
                rt.bypassed = true;
                rt.delay_block(left, right);
                return;
            }
            if rt.bypassed {
                // 戻すときは、そのプラグインの響きを切る（3.8）
                rt.bypassed = false;
                sh.soft_cut();
            }
        }
        let n = left.len().min(right.len());
        let mut off = 0;
        while off < n {
            let m = (n - off).min(rt.max_block);
            rt.run(&sh.proc, &mut left[off..off + m], &mut right[off..off + m], time + off as i64);
            off += m;
        }
    }

    fn restarting(&self) -> bool {
        self.0.silenced()
    }

    fn strong_reset(&self) -> bool {
        let sh = &*self.0;
        sh.strong_reset.load(Ordering::Acquire) && sh.enabled.load(Ordering::Acquire) && !sh.failed.load(Ordering::Acquire)
    }

    fn poll(&mut self) {
        let sh = &*self.0;
        sh.step();
        if sh.silenced() || !sh.processing.load(Ordering::Acquire) {
            return;
        }
        let rt = unsafe { &mut *sh.rt.get() };
        if rt.has_edits() {
            rt.flush(&sh.proc);
        }
    }
}

// ---------------- ホストの口 ----------------

/// `IHostApplication`（名前「PL Player」。`IMessage`・`IAttributeList` を作れる）
pub(crate) struct HostApp;

impl Class for HostApp {
    type Interfaces = (IHostApplication,);
}

fn tuid_bytes(p: *const TUID) -> Option<[u8; 16]> {
    (!p.is_null()).then(|| unsafe { *(p as *const [u8; 16]) })
}

impl IHostApplicationTrait for HostApp {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        copy_wstr("PL Player", unsafe { &mut *name });
        kResultOk
    }

    unsafe fn createInstance(&self, cid: *mut TUID, iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        if obj.is_null() {
            return kInvalidArgument;
        }
        let (Some(c), Some(i)) = (tuid_bytes(cid), tuid_bytes(iid)) else { return kInvalidArgument };
        let ok_iid = |want: [u8; 16]| i == want || i == FUnknown::IID;
        let made = if c == IMessage::IID && ok_iid(IMessage::IID) {
            ComWrapper::new(HostMessage::new()).to_com_ptr::<IMessage>().map(|p| p.into_raw() as *mut c_void)
        } else if c == IAttributeList::IID && ok_iid(IAttributeList::IID) {
            ComWrapper::new(AttrList::default()).to_com_ptr::<IAttributeList>().map(|p| p.into_raw() as *mut c_void)
        } else {
            None
        };
        unsafe { *obj = made.unwrap_or(std::ptr::null_mut()) };
        if made.is_some() {
            kResultOk
        } else {
            kNoInterface
        }
    }
}

fn copy_wstr(src: &str, dst: &mut [TChar]) {
    let mut n = 0;
    for (d, c) in dst.iter_mut().zip(src.encode_utf16()) {
        *d = c as TChar;
        n += 1;
    }
    let end = n.min(dst.len().saturating_sub(1));
    if let Some(d) = dst.get_mut(end) {
        *d = 0;
    }
}

/// `IMessage`（プラグインの中のコンポーネントとコントローラが、つないだ `IConnectionPoint` で送り合う）
struct HostMessage {
    id: Mutex<CString>,
    attrs: ComWrapper<AttrList>,
}

impl HostMessage {
    fn new() -> Self {
        Self { id: Mutex::new(CString::default()), attrs: ComWrapper::new(AttrList::default()) }
    }
}

impl Class for HostMessage {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for HostMessage {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.lock().map(|g| g.as_ptr()).unwrap_or(std::ptr::null())
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        let v = if id.is_null() { CString::default() } else { unsafe { CStr::from_ptr(id) }.to_owned() };
        if let Ok(mut g) = self.id.lock() {
            *g = v;
        }
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attrs.as_com_ref::<IAttributeList>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
}

enum Attr {
    Int(i64),
    Float(f64),
    Str(Vec<TChar>),
    Bin(Vec<u8>),
}

/// `IAttributeList`
#[derive(Default)]
struct AttrList {
    map: Mutex<HashMap<Vec<u8>, Attr>>,
}

impl Class for AttrList {
    type Interfaces = (IAttributeList,);
}

/// 1つの値の大きさの上限（プラグインの中の受け渡しなので、状態と同じ上限にする）
const ATTR_MAX_BYTES: usize = STATE_MAX_BYTES;

fn attr_key(id: *const c_char) -> Option<Vec<u8>> {
    (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_bytes().to_vec())
}

impl AttrList {
    fn set(&self, id: *const c_char, v: Attr) -> tresult {
        let Some(k) = attr_key(id) else { return kInvalidArgument };
        if let Ok(mut m) = self.map.lock() {
            m.insert(k, v);
        }
        kResultOk
    }

    fn with<T>(&self, id: *const c_char, f: impl FnOnce(&Attr) -> Option<T>) -> Option<T> {
        let k = attr_key(id)?;
        let m = self.map.lock().ok()?;
        f(m.get(&k)?)
    }
}

impl IAttributeListTrait for AttrList {
    unsafe fn setInt(&self, id: *const c_char, value: i64) -> tresult {
        self.set(id, Attr::Int(value))
    }

    unsafe fn getInt(&self, id: *const c_char, value: *mut i64) -> tresult {
        match self.with(id, |a| if let Attr::Int(v) = a { Some(*v) } else { None }) {
            Some(v) if !value.is_null() => {
                unsafe { *value = v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: *const c_char, value: f64) -> tresult {
        self.set(id, Attr::Float(value))
    }

    unsafe fn getFloat(&self, id: *const c_char, value: *mut f64) -> tresult {
        match self.with(id, |a| if let Attr::Float(v) = a { Some(*v) } else { None }) {
            Some(v) if !value.is_null() => {
                unsafe { *value = v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: *const c_char, string: *const TChar) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut v = Vec::new();
        let mut i = 0;
        loop {
            let c = unsafe { *string.add(i) };
            if c == 0 || v.len() * 2 >= ATTR_MAX_BYTES {
                break;
            }
            v.push(c);
            i += 1;
        }
        self.set(id, Attr::Str(v))
    }

    unsafe fn getString(&self, id: *const c_char, string: *mut TChar, size_in_bytes: u32) -> tresult {
        let cap = size_in_bytes as usize / 2;
        if string.is_null() || cap == 0 {
            return kInvalidArgument;
        }
        let got = self.with(id, |a| {
            if let Attr::Str(v) = a {
                let n = v.len().min(cap - 1);
                unsafe {
                    std::ptr::copy_nonoverlapping(v.as_ptr(), string, n);
                    *string.add(n) = 0;
                }
                Some(())
            } else {
                None
            }
        });
        if got.is_some() {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn setBinary(&self, id: *const c_char, data: *const c_void, size_in_bytes: u32) -> tresult {
        let n = size_in_bytes as usize;
        if n > ATTR_MAX_BYTES || (data.is_null() && n > 0) {
            return kInvalidArgument;
        }
        let v = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(data as *const u8, n) }.to_vec() };
        self.set(id, Attr::Bin(v))
    }

    unsafe fn getBinary(&self, id: *const c_char, data: *mut *const c_void, size_in_bytes: *mut u32) -> tresult {
        if data.is_null() || size_in_bytes.is_null() {
            return kInvalidArgument;
        }
        // 入れ物の中を指して返す（この一覧を持っている間・同じ名前を書き換えるまで有効。SDK の作りと同じ）
        match self.with(id, |a| if let Attr::Bin(v) = a { Some((v.as_ptr(), v.len())) } else { None }) {
            Some((p, n)) => {
                unsafe {
                    *data = p as *const c_void;
                    *size_in_bytes = n as u32;
                }
                kResultOk
            }
            None => kResultFalse,
        }
    }
}

/// メモリの上の `IBStream`（状態の出し入れ。16MiB まで書ける）
pub(crate) struct MemStream {
    inner: Mutex<(Vec<u8>, usize)>,
}

impl Class for MemStream {
    type Interfaces = (IBStream,);
}

impl MemStream {
    pub(crate) fn new(data: Vec<u8>) -> ComWrapper<Self> {
        ComWrapper::new(Self { inner: Mutex::new((data, 0)) })
    }

    pub(crate) fn take(&self) -> Vec<u8> {
        self.inner.lock().map(|mut g| std::mem::take(&mut g.0)).unwrap_or_default()
    }
}

fn stream_ptr(s: &ComWrapper<MemStream>) -> *mut IBStream {
    s.as_com_ref::<IBStream>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut())
}

impl IBStreamTrait for MemStream {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: i32, num_bytes_read: *mut i32) -> tresult {
        let Ok(mut g) = self.inner.lock() else { return kResultFalse };
        let (data, pos) = &mut *g;
        let want = num_bytes.max(0) as usize;
        let k = want.min(data.len().saturating_sub(*pos));
        if k > 0 {
            if buffer.is_null() {
                return kInvalidArgument;
            }
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr().add(*pos), buffer as *mut u8, k) };
        }
        *pos += k;
        if !num_bytes_read.is_null() {
            unsafe { *num_bytes_read = k as i32 };
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, num_bytes: i32, num_bytes_written: *mut i32) -> tresult {
        if num_bytes < 0 || (buffer.is_null() && num_bytes > 0) {
            return kInvalidArgument;
        }
        let Ok(mut g) = self.inner.lock() else { return kResultFalse };
        let (data, pos) = &mut *g;
        let n = num_bytes as usize;
        let end = *pos + n;
        if end > STATE_MAX_BYTES {
            return kResultFalse;
        }
        if data.len() < end {
            data.resize(end, 0);
        }
        if n > 0 {
            unsafe { std::ptr::copy_nonoverlapping(buffer as *const u8, data.as_mut_ptr().add(*pos), n) };
        }
        *pos = end;
        if !num_bytes_written.is_null() {
            unsafe { *num_bytes_written = n as i32 };
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> tresult {
        let Ok(mut g) = self.inner.lock() else { return kResultFalse };
        let (data, cur) = &mut *g;
        let base = match mode {
            m if m == IBStream_::IStreamSeekMode_::kIBSeekSet as i32 => 0i64,
            m if m == IBStream_::IStreamSeekMode_::kIBSeekCur as i32 => *cur as i64,
            m if m == IBStream_::IStreamSeekMode_::kIBSeekEnd as i32 => data.len() as i64,
            _ => return kInvalidArgument,
        };
        let new = base.saturating_add(pos);
        if new < 0 || new as usize > STATE_MAX_BYTES {
            return kInvalidArgument;
        }
        *cur = new as usize;
        if !result.is_null() {
            unsafe { *result = new };
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut i64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        let Ok(g) = self.inner.lock() else { return kResultFalse };
        unsafe { *pos = g.1 as i64 };
        kResultOk
    }
}

/// `IComponentHandler`（プラグインの画面 → つまみの変更・L が変わった）。プラグインがどのスレッドから呼んでもよい作り
/// 持つのは弱い参照：プラグインが `terminate` のあとも `IComponentHandler` を握り続けても、`Shared`（その中の
/// プロセッサの参照）を生かし続けない（DLL を外したあとに、プラグインへの `Release` が残らないため）
pub(crate) struct Handler {
    sh: std::sync::Weak<Shared>,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value: f64) -> tresult {
        if !value.is_finite() {
            return kInvalidArgument;
        }
        let Some(sh) = self.sh.upgrade() else { return kResultFalse };
        let v = value.clamp(0.0, 1.0);
        sh.push_edit(id, v);
        sh.touch();
        // プラグインの画面でバイパスの値を変えた：プラグインの側を正にする（3.8。B9）
        if sh.bypass_param() == Some(id) {
            sh.plugin_bypass(v);
        }
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        if let Some(sh) = self.sh.upgrade() {
            sh.touch();
        }
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: i32) -> tresult {
        let Some(sh) = self.sh.upgrade() else { return kResultFalse };
        if flags & RestartFlags_::kLatencyChanged as i32 != 0 {
            sh.request(K_LATENCY);
        }
        if flags & (RestartFlags_::kParamValuesChanged | RestartFlags_::kReloadComponent) as i32 != 0 {
            sh.touch();
            // 値が変わった（プラグインが自分のプリセットを読んだ など）：UI スレッドがバイパスの値を読み直す（B9）。ここで
            // コントローラを呼ばないのは、プラグインの呼び出しの途中だから（3.13 の入れ子）
            sh.reread.store(true, Ordering::Release);
        }
        kResultOk
    }
}

// ---------------- DLL ----------------

type GetFactoryFn = unsafe extern "system" fn() -> *mut IPluginFactory;
type InitExitFn = unsafe extern "system" fn() -> bool;

/// 読んだ DLL 1つ。落とすと工場を手放し、`ExitDll` を呼んで外す
pub(crate) struct Module {
    lib: HMODULE,
    factory: Option<ComPtr<IPluginFactory>>,
    exit: Option<InitExitFn>,
}

impl Drop for Module {
    fn drop(&mut self) {
        plugin_call(|| {
            self.factory.take();
            if let Some(f) = self.exit {
                unsafe { f() };
            }
        });
        unsafe {
            let _ = FreeLibrary(self.lib);
        }
    }
}

/// `.vst3` の場所から DLL を決める（バンドルなら `Contents\x86_64-win\<名前>.vst3`。絶対パスだけ）
pub(crate) fn resolve_dll(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    if path.is_dir() {
        let dll = path.join("Contents").join("x86_64-win").join(path.file_name()?);
        return dll.is_file().then_some(dll);
    }
    path.is_file().then(|| path.to_path_buf())
}

/// 読み込みの失敗を状態にする（Windows のエラーの番号）
fn load_error(e: &windows::core::Error) -> PluginStatus {
    let code = e.code().0 as u32;
    let win32 = if code & 0xFFFF_0000 == 0x8007_0000 { code & 0xFFFF } else { code };
    match win32 {
        // ERROR_BAD_EXE_FORMAT：32bit の DLL など
        193 => PluginStatus::NotX64,
        // ファイル・フォルダが無い
        2 | 3 => PluginStatus::NotFound,
        _ => PluginStatus::File,
    }
}

/// DLL の頭（PE）の機械の種類。PE でなければ None（B23。探す役も使う）
pub(crate) fn pe_machine(path: &Path) -> Option<u16> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let mut mz = [0u8; 64];
    f.read_exact(&mut mz).ok()?;
    if &mz[..2] != b"MZ" {
        return None;
    }
    let off = u32::from_le_bytes([mz[60], mz[61], mz[62], mz[63]]) as u64;
    f.seek(SeekFrom::Start(off)).ok()?;
    let mut pe = [0u8; 6];
    f.read_exact(&mut pe).ok()?;
    (&pe[..4] == b"PE\0\0").then(|| u16::from_le_bytes([pe[4], pe[5]]))
}

/// x64 の機械の種類（`IMAGE_FILE_MACHINE_AMD64`）
const MACHINE_X64: u16 = 0x8664;

/// DLL を読む（3.13 の1。`LoadLibraryExW` に DLL のあるフォルダと既定の場所だけを探させる）
fn load_module(dll: &Path) -> Result<Module, PluginStatus> {
    match pe_machine(dll) {
        None => return Err(PluginStatus::File),
        Some(m) if m != MACHINE_X64 => return Err(PluginStatus::NotX64),
        Some(_) => {}
    }
    let wide: Vec<u16> = dll.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let lib = plugin_call(|| unsafe {
        LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)
    })
    .map_err(|e| load_error(&e))?;
    let free = || unsafe {
        let _ = FreeLibrary(lib);
    };
    let get = unsafe { GetProcAddress(lib, s!("GetPluginFactory")) };
    let init = unsafe { GetProcAddress(lib, s!("InitDll")) };
    let exit = unsafe { GetProcAddress(lib, s!("ExitDll")) };
    let Some(get) = get else {
        free();
        return Err(PluginStatus::Init);
    };
    let get: GetFactoryFn = unsafe { std::mem::transmute(get) };
    let init: Option<InitExitFn> = init.map(|f| unsafe { std::mem::transmute(f) });
    let exit: Option<InitExitFn> = exit.map(|f| unsafe { std::mem::transmute(f) });
    if let Some(i) = init {
        if !plugin_call(|| unsafe { i() }) {
            free();
            return Err(PluginStatus::Init);
        }
    }
    match plugin_call(|| unsafe { ComPtr::from_raw(get()) }) {
        Some(f) => Ok(Module { lib, factory: Some(f), exit }),
        None => {
            if let Some(e) = exit {
                plugin_call(|| unsafe { e() });
            }
            free();
            Err(PluginStatus::Init)
        }
    }
}

/// 読んだ DLL の覚え（同じ DLL を2回読まない。使うプラグインが全部外れたら外す）
#[derive(Default)]
pub(crate) struct Modules {
    map: HashMap<PathBuf, Weak<Module>>,
}

impl Modules {
    fn get(&mut self, dll: &Path) -> Result<Rc<Module>, PluginStatus> {
        self.map.retain(|_, w| w.strong_count() > 0);
        if let Some(m) = self.map.get(dll).and_then(|w| w.upgrade()) {
            return Ok(m);
        }
        let m = Rc::new(load_module(dll)?);
        self.map.insert(dll.to_path_buf(), Rc::downgrade(&m));
        Ok(m)
    }
}

/// CID の16進 32 字を `TUID` にする
pub(crate) fn parse_cid(s: &str) -> Option<TUID> {
    if !super::wire::cid_ok(s) {
        return None;
    }
    let mut t: TUID = [0; 16];
    for (i, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()? as c_char;
    }
    Some(t)
}

pub(crate) fn cid_hex(t: &TUID) -> String {
    t.iter().map(|&b| format!("{:02X}", b as u8)).collect()
}

fn cstr_field(v: &[c_char]) -> String {
    let bytes: Vec<u8> = v.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 名前・作り手・版
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Meta {
    pub name: String,
    pub vendor: String,
    pub version: String,
}

/// 工場の中から CID のクラスを探す。種類が「Audio Module Class」でなければ None（5.4 の「見つかりません」）
fn class_meta(f: &ComPtr<IPluginFactory>, cid: &TUID) -> Option<Meta> {
    let n = plugin_call(|| unsafe { f.countClasses() });
    let f2 = f.cast::<IPluginFactory2>();
    for i in 0..n.clamp(0, 4096) {
        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        if plugin_call(|| unsafe { f.getClassInfo(i, &mut info) }) != kResultOk || info.cid != *cid {
            continue;
        }
        if cstr_field(&info.category) != "Audio Module Class" {
            return None;
        }
        let mut m = Meta { name: cstr_field(&info.name), ..Default::default() };
        let mut i2: PClassInfo2 = unsafe { std::mem::zeroed() };
        if let Some(f2) = &f2 {
            if plugin_call(|| unsafe { f2.getClassInfo2(i, &mut i2) }) == kResultOk {
                m.vendor = cstr_field(&i2.vendor);
                m.version = cstr_field(&i2.version);
            }
        }
        if m.vendor.is_empty() {
            let mut fi: PFactoryInfo = unsafe { std::mem::zeroed() };
            if plugin_call(|| unsafe { f.getFactoryInfo(&mut fi) }) == kResultOk {
                m.vendor = cstr_field(&fi.vendor);
            }
        }
        return Some(m);
    }
    None
}

/// 探す役（4章。4段目）：`.vst3` を1つ読み、種類が「Audio Module Class」のクラスを返す。読み終えたらすぐ外す。
/// 読み方は並びを読むときと同じ（PE を見て x64 でなければ読まない・`LoadLibraryExW`・`InitDll`／`ExitDll`）。
/// サブカテゴリ（`IPluginFactory2` の `subCategories`。`|` で区切った列）で Fx かを決めるのは本体（`plugins::scan`）
pub(crate) fn scan_module(path: &Path) -> Result<Vec<ClassReport>, PluginStatus> {
    let dll = resolve_dll(path).ok_or(PluginStatus::NotFound)?;
    let m = load_module(&dll)?;
    let Some(f) = m.factory.as_ref() else { return Err(PluginStatus::Init) };
    // 工場から取った口（`IPluginFactory2`）は、読む関数の中で手放す。DLL を外した（`drop(m)`：ExitDll と FreeLibrary）
    // あとに手放すと、外した DLL の中の release を呼んで子が落ちる（0xC0000005。4段目のあとの直し）
    let out = scan_classes(f);
    drop(m);
    Ok(out)
}

/// 工場のクラスを読む（`scan_module` の中身。ここで取った口は、返る前に全部手放す）
fn scan_classes(f: &ComPtr<IPluginFactory>) -> Vec<ClassReport> {
    let n = plugin_call(|| unsafe { f.countClasses() });
    let f2 = f.cast::<IPluginFactory2>();
    let mut factory_vendor: Option<String> = None;
    let mut out = Vec::new();
    for i in 0..n.clamp(0, 4096) {
        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        if plugin_call(|| unsafe { f.getClassInfo(i, &mut info) }) != kResultOk || cstr_field(&info.category) != "Audio Module Class" {
            continue;
        }
        let mut c = ClassReport { cid: cid_hex(&info.cid), name: cstr_field(&info.name), vendor: String::new(), version: String::new(), sub_categories: Vec::new() };
        if let Some(f2) = &f2 {
            let mut i2: PClassInfo2 = unsafe { std::mem::zeroed() };
            if plugin_call(|| unsafe { f2.getClassInfo2(i, &mut i2) }) == kResultOk {
                c.vendor = cstr_field(&i2.vendor);
                c.version = cstr_field(&i2.version);
                c.sub_categories = cstr_field(&i2.subCategories).split('|').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).take(16).collect();
            }
        }
        if c.vendor.is_empty() {
            let v = factory_vendor.get_or_insert_with(|| {
                let mut fi: PFactoryInfo = unsafe { std::mem::zeroed() };
                if plugin_call(|| unsafe { f.getFactoryInfo(&mut fi) }) == kResultOk {
                    cstr_field(&fi.vendor)
                } else {
                    String::new()
                }
            });
            c.vendor = v.clone();
        }
        out.push(c);
        if out.len() >= SCAN_CLASSES_MAX {
            break;
        }
    }
    out
}

fn create<I: Interface>(f: &ComPtr<IPluginFactory>, cid: &TUID) -> Option<ComPtr<I>> {
    let mut obj: *mut c_void = std::ptr::null_mut();
    let r = plugin_call(|| unsafe { f.createInstance(cid.as_ptr(), I::IID.as_ptr() as FIDString, &mut obj) });
    if r != kResultOk {
        return None;
    }
    unsafe { ComPtr::from_raw(obj as *mut I) }
}

/// 読み込みの間だけ立てる印（3.9：この間の強いリセットは、ふつうの切る作法に落とす）
pub(crate) struct Loading;

impl Loading {
    pub(crate) fn begin() -> Self {
        UI_LOADING.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        if UI_LOADING.fetch_sub(1, Ordering::AcqRel) == 1 {
            // 待たせていた動かし直しを、処理スレッドに進めさせる
            wake_rt();
        }
    }
}

fn speaker_count(a: SpeakerArrangement) -> u32 {
    a.count_ones()
}

fn setup(rate: u32) -> ProcessSetup {
    ProcessSetup {
        processMode: ProcessModes_::kRealtime as i32,
        symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
        maxSamplesPerBlock: block_frames(rate) as i32,
        sampleRate: rate as f64,
    }
}

/// 1つのバスあたり・全体のチャンネル数の上限（補助のバスの入れ物。これを超える形は使えないものとして断る）
const MAX_AUX_CHANNELS: u32 = 64;

/// 読めた1つのプラグイン（UI スレッドの持ち物）。落とすと 3.2 の順で止める（`setProcessing(false)`・`setActive(false)`・
/// `terminate`）。**落とす前に、処理スレッドが鎖からこのプラグインを外したことを確かめる**
pub(crate) struct Plugin {
    /// 子の中の通し番号（窓との対応に使う。並びの位置は動くので）
    pub key: u64,
    pub cid: String,
    pub meta: Meta,
    pub sh: Arc<Shared>,
    pub editor: Option<super::editor::Editor>,
    handler: ComWrapper<Handler>,
    conn: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    controller: Option<ComPtr<IEditController>>,
    separate: bool,
    component: ComPtr<IComponent>,
    /// 出力のレート（最後に頼まれたもの。プラグインが断っても新しい値にする。レートの設定の返事はこれで待つ）
    pub rate: u32,
    /// 最後に setupProcessing が通ったレート。`rate` と違えば、プラグインはまだ新しいレートを受けていない（断った）
    setup_rate: u32,
    /// DLL は最後に外す
    _module: Rc<Module>,
}

/// 読み込みの途中でやめたときの片付け
fn abandon(component: &ComPtr<IComponent>, controller: Option<&ComPtr<IEditController>>, separate: bool, conn: Option<&(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>, active: bool) {
    plugin_call(|| unsafe {
        if active {
            component.setActive(0);
        }
        if let Some((a, b)) = conn {
            a.disconnect(b.as_ptr());
            b.disconnect(a.as_ptr());
        }
        if let Some(c) = controller {
            c.setComponentHandler(std::ptr::null_mut());
            if separate {
                c.terminate();
            }
        }
        component.terminate();
    });
}

impl Plugin {
    /// 3.13 の順で読む。`rate` は出力のレート。失敗したら状態と、分かった名前を返す
    pub(crate) fn load(spec: &PluginSpec, rate: u32, key: u64, host: &ComWrapper<HostApp>, modules: &mut Modules) -> Result<Self, (PluginStatus, Meta)> {
        let _loading = Loading::begin();
        let fail = |s: PluginStatus| (s, Meta::default());
        let tuid = parse_cid(&spec.cid).ok_or(fail(PluginStatus::NotFound))?;
        let dll = resolve_dll(Path::new(&spec.path)).ok_or(fail(PluginStatus::NotFound))?;
        let module = modules.get(&dll).map_err(fail)?;
        // プラグインの口（工場・コンポーネントなど）は `module` より後に作る。途中で返っても、作った逆の順に手放すので
        // DLL より先に手放される（`scan_module` と同じ。順を入れ替えない）
        let Some(factory) = module.factory.clone() else { return Err(fail(PluginStatus::Init)) };
        let meta = class_meta(&factory, &tuid).ok_or(fail(PluginStatus::NotFound))?;
        let err = |s: PluginStatus| (s, meta.clone());
        let host_ctx = host.as_com_ref::<FUnknown>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut());

        // 1. コンポーネント
        let component: ComPtr<IComponent> = create(&factory, &tuid).ok_or(err(PluginStatus::Init))?;
        if plugin_call(|| unsafe { component.initialize(host_ctx) }) != kResultOk {
            return Err(err(PluginStatus::Init));
        }
        let Some(proc) = component.cast::<IAudioProcessor>() else {
            abandon(&component, None, false, None, false);
            return Err(err(PluginStatus::Init));
        };
        // 2. コントローラ（同じオブジェクトか、別に作る）
        let (controller, separate) = match component.cast::<IEditController>() {
            Some(c) => (Some(c), false),
            None => {
                let mut ccid: TUID = [0; 16];
                let made = if plugin_call(|| unsafe { component.getControllerClassId(&mut ccid) }) == kResultOk {
                    create::<IEditController>(&factory, &ccid)
                } else {
                    None
                };
                match made {
                    Some(c) if plugin_call(|| unsafe { c.initialize(host_ctx) }) == kResultOk => (Some(c), true),
                    _ => (None, false),
                }
            }
        };
        // 3. 互いの IConnectionPoint をつなぐ
        let conn = if separate {
            match (component.cast::<IConnectionPoint>(), controller.as_ref().and_then(|c| c.cast::<IConnectionPoint>())) {
                (Some(a), Some(b)) => {
                    plugin_call(|| unsafe {
                        a.connect(b.as_ptr());
                        b.connect(a.as_ptr());
                    });
                    Some((a, b))
                }
                _ => None,
            }
        } else {
            None
        };
        let sh = Shared::new(proc.clone(), rate);
        let handler = ComWrapper::new(Handler { sh: Arc::downgrade(&sh) });
        if let Some(c) = &controller {
            let hp = handler.as_com_ref::<IComponentHandler>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut());
            plugin_call(|| unsafe { c.setComponentHandler(hp) });
        }
        let give_up = |s: PluginStatus, active: bool| {
            abandon(&component, controller.as_ref(), separate, conn.as_ref(), active);
            (s, meta.clone())
        };
        // 4. 状態を戻す
        if let Some(st) = &spec.state {
            if let Some(bytes) = b64_decode(&st.component) {
                let s1 = MemStream::new(bytes.clone());
                plugin_call(|| unsafe { component.setState(stream_ptr(&s1)) });
                if let Some(c) = &controller {
                    let s2 = MemStream::new(bytes);
                    plugin_call(|| unsafe { c.setComponentState(stream_ptr(&s2)) });
                }
            }
            if let (Some(c), Some(cb)) = (&controller, st.controller.as_deref().and_then(b64_decode)) {
                let s3 = MemStream::new(cb);
                plugin_call(|| unsafe { c.setState(stream_ptr(&s3)) });
            }
        }
        // 5. バス：入出力とも本線を左右2ch。補助のバスは切る
        let audio = MediaTypes_::kAudio as i32;
        let (din, dout) = (BusDirections_::kInput as i32, BusDirections_::kOutput as i32);
        let (n_in, n_out) = plugin_call(|| unsafe { (component.getBusCount(audio, din), component.getBusCount(audio, dout)) });
        if !(1..=16).contains(&n_in) || !(1..=16).contains(&n_out) {
            return Err(give_up(PluginStatus::NotStereo, false));
        }
        let arr = |dir: i32, n: i32| -> Vec<SpeakerArrangement> {
            (0..n)
                .map(|i| {
                    let mut a: SpeakerArrangement = 0;
                    plugin_call(|| unsafe { proc.getBusArrangement(dir, i, &mut a) });
                    a
                })
                .collect()
        };
        let mut ins = arr(din, n_in);
        let mut outs = arr(dout, n_out);
        ins[0] = SpeakerArr::kStereo;
        outs[0] = SpeakerArr::kStereo;
        plugin_call(|| unsafe { proc.setBusArrangements(ins.as_mut_ptr(), n_in, outs.as_mut_ptr(), n_out) });
        let (ins, outs) = (arr(din, n_in), arr(dout, n_out));
        if ins[0] != SpeakerArr::kStereo || outs[0] != SpeakerArr::kStereo {
            return Err(give_up(PluginStatus::NotStereo, false));
        }
        let in_ch: Vec<u32> = ins.iter().map(|&a| speaker_count(a)).collect();
        let out_ch: Vec<u32> = outs.iter().map(|&a| speaker_count(a)).collect();
        if in_ch[1..].iter().sum::<u32>() > MAX_AUX_CHANNELS || out_ch[1..].iter().sum::<u32>() > MAX_AUX_CHANNELS {
            return Err(give_up(PluginStatus::NotStereo, false));
        }
        plugin_call(|| unsafe {
            for i in 0..n_in {
                component.activateBus(audio, din, i, (i == 0) as u8);
            }
            for i in 0..n_out {
                component.activateBus(audio, dout, i, (i == 0) as u8);
            }
        });
        // 6. 処理の設定 → 動かす → L → 処理を始める
        if plugin_call(|| unsafe { proc.canProcessSampleSize(SymbolicSampleSizes_::kSample32 as i32) }) != kResultOk {
            return Err(give_up(PluginStatus::Init, false));
        }
        let mut ps = setup(rate);
        if plugin_call(|| unsafe { proc.setupProcessing(&mut ps) }) != kResultOk {
            return Err(give_up(PluginStatus::Init, false));
        }
        let r = plugin_call(|| unsafe { component.setActive(1) });
        if r != kResultOk && r != kNotImplemented {
            return Err(give_up(PluginStatus::Init, false));
        }
        let latency = plugin_call(|| unsafe { proc.getLatencySamples() });
        // 処理スレッドの持ち物を、分かったバスの形にする（まだ鎖に入れていない）
        {
            let rt = unsafe { sh.rt_ui() };
            rt.reshape(&in_ch, &out_ch);
            rt.resize_delay(delay_len(latency, rate));
        }
        sh.latency.store(latency, Ordering::Release);
        plugin_call(|| unsafe { proc.setProcessing(1) });
        sh.processing.store(true, Ordering::Release);
        sh.reset_restart();
        // バイパスの値を探す（3.8）
        if let Some(c) = &controller {
            let n = plugin_call(|| unsafe { c.getParameterCount() });
            for i in 0..n.clamp(0, 100_000) {
                let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
                if plugin_call(|| unsafe { c.getParameterInfo(i, &mut info) }) == kResultOk
                    && info.flags & ParameterInfo_::ParameterFlags_::kIsBypass as i32 != 0
                {
                    sh.bypass_param.store(info.id as i64, Ordering::Release);
                    break;
                }
            }
        }
        sh.strong_reset.store(spec.strong_reset, Ordering::Release);
        let mut p = Self {
            key,
            cid: cid_hex(&tuid),
            meta,
            sh,
            editor: None,
            handler,
            conn,
            controller,
            separate,
            component,
            rate,
            setup_rate: rate,
            _module: module,
        };
        // 保存してある「切っているか」を、切っていないときも入れる（B9）。戻した状態のバイパスの値と食い違ったら、印の側に
        // そろえる。印はプラグインの側で変わってから 100ms で保存されるが、状態は 2 秒動きが無くなるまで（本体の頼みで
        // 切り替えたときは窓を閉じる・止めるまで）保存されないので、印のほうが新しい（3.8）
        p.set_bypass(spec.bypass);
        Ok(p)
    }

    /// 一時的に切る（3.8）。バイパスの値があれば、処理へは次のブロックの値で、画面の側へは setParamNormalized で知らせる。
    /// 本体の頼み（と読み込み）なので、プラグインの側で変わった知らせは送らない（本体の印は本体が持っている。B9）
    pub(crate) fn set_bypass(&mut self, on: bool) {
        self.sh.bypass.store(on, Ordering::Release);
        self.sh.bypass_seen.store(false, Ordering::Release);
        if let Some(id) = self.sh.bypass_param() {
            let v = if on { 1.0 } else { 0.0 };
            if let Some(c) = &self.controller {
                plugin_call(|| unsafe { c.setParamNormalized(id, v) });
            }
            self.sh.push_edit(id, v);
        }
    }

    /// 値を変える（画面でつまみを回したのと同じ道。試験用の頼みで使う）
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_param(&self, id: ParamID, v: f64) {
        if let Some(c) = &self.controller {
            plugin_call(|| unsafe { c.setParamNormalized(id, v) });
        }
        self.sh.push_edit(id, v);
    }

    /// UI スレッド：プラグインの側でバイパスが変わったか（B9）。`restartComponent(kParamValuesChanged)` を受けていれば、
    /// 先にコントローラの値を読み直す（VST3 の文書：値が変わった知らせを受けたら、ホストはコントローラに今の値を聞く）。
    /// 変わっていれば true（本体へ並びの知らせを送る）
    pub(crate) fn take_bypass_change(&mut self) -> bool {
        if self.sh.reread.swap(false, Ordering::AcqRel) {
            if let (Some(id), Some(c)) = (self.sh.bypass_param(), &self.controller) {
                let v = plugin_call(|| unsafe { c.getParamNormalized(id) });
                self.sh.plugin_bypass(v);
            }
        }
        self.sh.take_bypass_seen()
    }

    /// UI スレッド：処理スレッドが手を止めていれば、動かし直しの残り（setActive の切り替え・レートの設定）を済ませる。
    /// 済ませたら Some（L が変わったか）
    pub(crate) fn finish_restart(&mut self) -> Option<bool> {
        let sh = &*self.sh;
        if sh.restart.load(Ordering::Acquire) != R_STOPPED {
            return None;
        }
        let k = sh.kind.swap(0, Ordering::AcqRel);
        if k & K_RATE != 0 {
            self.rate = sh.target_rate.load(Ordering::Acquire);
        }
        let rate = self.rate;
        // 前にこのレートを断っていれば、レートの頼みでなくても（強いリセット・L の変更）設定し直す。設定せずに
        // setActive だけ通すと、古いレートの設定のまま新しいレートのブロックを処理して「動いている」になるため
        let need_setup = k & K_RATE != 0 || self.setup_rate != rate;
        // 断られたら（新しいレートを受けない・動かせない）、そのプラグインは「断った」にして素通り。次の動かし直しで
        // 受けたら戻す
        let mut setup_ok = false;
        let ok = plugin_call(|| unsafe {
            self.component.setActive(0);
            if need_setup {
                let mut ps = setup(rate);
                if sh.proc.setupProcessing(&mut ps) != kResultOk {
                    return false;
                }
                setup_ok = true;
            }
            let r = self.component.setActive(1);
            r == kResultOk || r == kNotImplemented
        });
        if setup_ok {
            self.setup_rate = rate;
        }
        let was_failed = sh.failed.swap(!ok, Ordering::AcqRel);
        let latency = if ok { plugin_call(|| unsafe { sh.proc.getLatencySamples() }) } else { 0 };
        let old = sh.latency.swap(latency, Ordering::AcqRel);
        // 処理スレッドは手を止めている（印が「止めた」）ので、持ち物を直してよい
        let rt = unsafe { sh.rt_ui() };
        rt.set_rate(self.rate);
        let want = delay_len(latency, self.rate);
        if old != latency || rt.delay.len() != want as usize * 2 {
            rt.resize_delay(want);
        }
        sh.restart.store(R_DONE, Ordering::Release);
        wake_rt();
        Some(old != latency || was_failed != !ok)
    }

    /// レートの設定の動かし直しを頼む（3.11）
    pub(crate) fn request_rate(&self, rate: u32) {
        self.sh.target_rate.store(rate, Ordering::Release);
        self.sh.request(K_RATE);
    }

    /// プラグインから来た値（メーターなど）を、コントローラへ渡す
    pub(crate) fn forward_outputs(&self) {
        let Some(c) = &self.controller else { return };
        let mut got: Vec<(ParamID, f64)> = Vec::new();
        if let Ok(mut rx) = self.sh.outs_rx.lock() {
            while let Ok(e) = rx.pop() {
                got.push(e);
            }
        }
        if !got.is_empty() {
            plugin_call(|| unsafe {
                for (id, v) in got {
                    c.setParamNormalized(id, v);
                }
            });
        }
    }

    /// 状態を取る（5.3。コンポーネントとコントローラ。合わせて 16MiB を超えたら None）
    pub(crate) fn state(&self) -> Option<StateBlob> {
        self.sh.wait_edits_taken(EDIT_FLUSH_WAIT);
        let s1 = MemStream::new(Vec::new());
        // コンポーネントの状態を取れなかったら、保存しない（空の状態で前の保存を上書きしない）
        if plugin_call(|| unsafe { self.component.getState(stream_ptr(&s1)) }) != kResultOk {
            return None;
        }
        let comp = s1.take();
        let ctrl = self.controller.as_ref().and_then(|c| {
            let s2 = MemStream::new(Vec::new());
            (plugin_call(|| unsafe { c.getState(stream_ptr(&s2)) }) == kResultOk).then(|| s2.take())
        });
        if comp.len() + ctrl.as_ref().map_or(0, |v| v.len()) > STATE_MAX_BYTES {
            return None;
        }
        Some(StateBlob { component: b64_encode(&comp), controller: ctrl.map(|v| b64_encode(&v)) })
    }

    /// 報告。`bypass` は今の印（プラグインの側で変わった分も入る。B9）。`uid` は並びの1つの札で、呼ぶ側が付ける
    pub(crate) fn report(&self) -> PluginReport {
        let sh = &*self.sh;
        PluginReport {
            cid: self.cid.clone(),
            status: if sh.failed.load(Ordering::Acquire) {
                PluginStatus::Init
            } else if sh.enabled.load(Ordering::Acquire) {
                PluginStatus::Active
            } else {
                PluginStatus::TooLate
            },
            name: self.meta.name.clone(),
            vendor: self.meta.vendor.clone(),
            version: self.meta.version.clone(),
            latency: sh.latency.load(Ordering::Acquire),
            has_bypass: sh.bypass_param().is_some(),
            bypass: sh.bypass.load(Ordering::Acquire),
            uid: 0,
            strong_reset: sh.strong_reset.load(Ordering::Acquire),
        }
    }

    /// 画面の窓を開く（出ていれば前に出す）。`near` は本体の窓のハンドルの値（0 は無し。新しく開くときの置き場所だけに使う）
    pub(crate) fn open_editor(&mut self, title: &str, near: u64) -> bool {
        if let Some(ed) = &self.editor {
            super::editor::front(ed);
            return true;
        }
        let Some(c) = self.controller.clone() else { return false };
        match super::editor::open(&c, title, self.key, near) {
            Some(ed) => {
                self.editor = Some(ed);
                true
            }
            None => false,
        }
    }

    pub(crate) fn close_editor(&mut self) -> bool {
        match self.editor.take() {
            Some(ed) => {
                super::editor::close(ed);
                true
            }
            None => false,
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.close_editor();
        let sh = &*self.sh;
        plugin_call(|| unsafe {
            if sh.processing.swap(false, Ordering::AcqRel) {
                sh.proc.setProcessing(0);
            }
            self.component.setActive(0);
        });
        abandon(&self.component, self.controller.as_ref(), self.separate, self.conn.as_ref(), false);
        let _ = &self.handler;
    }
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の「子の処理スレッド（`plugins::vst3_host` の、プラグインを使わない部分）」。
    //! 本物の DLL の代わりに、このテストの中で作った `IAudioProcessor`（偽物）を使う
    use super::*;
    use crate::plugins::chain::Effect;
    use std::sync::atomic::AtomicI32;
    use vst3::ComRef;

    /// 偽物のプロセッサ：入った音を `gain` 倍にする。setProcessing を数え、最後の値の変更を覚える
    #[derive(Default)]
    struct FakeProc {
        on: AtomicI32,
        off: AtomicI32,
        processed: AtomicI32,
        last_param: Mutex<Option<(u32, f64)>>,
        /// setProcessing(true) の最中に、動かし直しを1回頼む（別のスレッドから頼まれたのと同じ）
        poke: Mutex<Option<std::sync::Weak<Shared>>>,
    }

    /// 読み込み中の印（子の中で1つ）を触るテストを、1つずつ走らせる
    static LOADING_LOCK: Mutex<()> = Mutex::new(());

    impl Class for FakeProc {
        type Interfaces = (IAudioProcessor,);
    }

    impl IAudioProcessorTrait for FakeProc {
        unsafe fn setBusArrangements(&self, _i: *mut SpeakerArrangement, _ni: i32, _o: *mut SpeakerArrangement, _no: i32) -> tresult {
            kResultOk
        }
        unsafe fn getBusArrangement(&self, _d: i32, _i: i32, a: *mut SpeakerArrangement) -> tresult {
            unsafe { *a = SpeakerArr::kStereo };
            kResultOk
        }
        unsafe fn canProcessSampleSize(&self, _s: i32) -> tresult {
            kResultOk
        }
        unsafe fn getLatencySamples(&self) -> u32 {
            0
        }
        unsafe fn setupProcessing(&self, _s: *mut ProcessSetup) -> tresult {
            kResultOk
        }
        unsafe fn setProcessing(&self, state: u8) -> tresult {
            if state != 0 {
                self.on.fetch_add(1, Ordering::SeqCst);
                if let Some(sh) = self.poke.lock().unwrap().take().and_then(|w| w.upgrade()) {
                    sh.request(K_LATENCY);
                }
            } else {
                self.off.fetch_add(1, Ordering::SeqCst);
            }
            kResultOk
        }
        unsafe fn process(&self, data: *mut ProcessData) -> tresult {
            let d = unsafe { &*data };
            self.processed.fetch_add(1, Ordering::SeqCst);
            if let Some(pc) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
                for i in 0..unsafe { pc.getParameterCount() } {
                    if let Some(q) = unsafe { ComRef::from_raw(pc.getParameterData(i)) } {
                        let (mut o, mut v) = (0, 0.0);
                        unsafe { q.getPoint(q.getPointCount() - 1, &mut o, &mut v) };
                        *self.last_param.lock().unwrap() = Some((unsafe { q.getParameterId() }, v));
                    }
                }
            }
            let n = d.numSamples as usize;
            unsafe {
                let i = &*d.inputs;
                let o = &*d.outputs;
                for c in 0..2 {
                    let src = std::slice::from_raw_parts(*i.__field0.channelBuffers32.add(c), n);
                    let dst = std::slice::from_raw_parts_mut(*o.__field0.channelBuffers32.add(c), n);
                    for k in 0..n {
                        dst[k] = src[k] * 2.0;
                    }
                }
            }
            kResultOk
        }
        unsafe fn getTailSamples(&self) -> u32 {
            0
        }
    }

    fn fake(latency: u32) -> (ComWrapper<FakeProc>, Arc<Shared>) {
        let w = ComWrapper::new(FakeProc::default());
        let sh = Shared::new(w.to_com_ptr::<IAudioProcessor>().unwrap(), 48_000);
        sh.latency.store(latency, Ordering::Release);
        unsafe { sh.rt_ui().resize_delay(latency) };
        sh.processing.store(true, Ordering::Release);
        (w, sh)
    }

    /// UI スレッドの代わり：止めた印を見たら済ませる（setActive を呼ぶ相手がいないので、印だけ進める）
    fn ui_finish(sh: &Shared, latency: u32) -> bool {
        if sh.restart.load(Ordering::Acquire) != R_STOPPED {
            return false;
        }
        sh.kind.swap(0, Ordering::AcqRel);
        sh.latency.store(latency, Ordering::Release);
        unsafe { sh.rt_ui().resize_delay(latency) };
        sh.restart.store(R_DONE, Ordering::Release);
        true
    }

    fn block(v: f32) -> (Vec<f32>, Vec<f32>) {
        (vec![v; 480], vec![-v; 480])
    }

    /// 「動かし直し中」の印：印を見たら setProcessing(false) を呼び、処理を呼ばず出口を無音にして返し続ける（止めたことを
    /// 印で返す）。UI スレッドが済ませるまで（塞がっていても）無音のまま。済んだら setProcessing(true) で戻る
    #[test]
    fn restart_silences_without_waiting_for_the_ui_thread() {
        let _g = LOADING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (w, sh) = fake(0);
        let mut e = Vst3Effect(sh.clone());
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert_eq!((l[0], r[0]), (2.0, -2.0));
        sh.request(K_STRONG);
        for _ in 0..5 {
            let (mut l, mut r) = block(1.0);
            e.process(&mut l, &mut r, 0);
            assert!(l.iter().chain(&r).all(|&x| x == 0.0));
            assert!(e.restarting());
        }
        assert_eq!(sh.restart.load(Ordering::Acquire), R_STOPPED, "stopped and handed to the UI thread");
        assert_eq!((w.off.load(Ordering::SeqCst), w.processed.load(Ordering::SeqCst)), (1, 1));
        assert!(ui_finish(&sh, 0));
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert!(!e.restarting());
        assert_eq!(l[0], 2.0);
        assert_eq!(w.on.load(Ordering::SeqCst), 1);
        // ブロックが無くても、起こされたら進む
        sh.request(K_LATENCY);
        e.poll();
        assert_eq!(sh.restart.load(Ordering::Acquire), R_STOPPED);
        assert!(ui_finish(&sh, 0));
        e.poll();
        assert!(!sh.restart_pending());
        // 済ませている間に、また頼まれた：もう1回止める
        sh.request(K_LATENCY);
        e.poll();
        sh.kind.swap(0, Ordering::AcqRel);
        sh.restart.store(R_DONE, Ordering::Release);
        sh.request(K_RATE);
        e.poll();
        assert_eq!(sh.restart.load(Ordering::Acquire), R_STOPPED);
    }

    /// 切る：強いリセットでなければ setProcessing(false) → setProcessing(true)。強いリセットなら動かし直しを頼む。
    /// UI スレッドが読み込みの途中なら、強いリセットをふつうの切る作法に落とす
    #[test]
    fn cut_is_soft_or_strong_and_falls_back_while_loading() {
        let _g = LOADING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (w, sh) = fake(0);
        let mut e = Vst3Effect(sh.clone());
        e.cut();
        assert_eq!((w.off.load(Ordering::SeqCst), w.on.load(Ordering::SeqCst)), (1, 1));
        assert!(!sh.restart_pending());
        sh.strong_reset.store(true, Ordering::Release);
        let before = STRONG_FALLBACKS.load(Ordering::Relaxed);
        {
            let _l = Loading::begin();
            e.cut();
        }
        assert!(!sh.restart_pending(), "while loading, a strong reset falls back to a soft cut");
        assert_eq!(w.off.load(Ordering::SeqCst), 2);
        assert!(STRONG_FALLBACKS.load(Ordering::Relaxed) > before);
        e.cut();
        assert_eq!(sh.restart.load(Ordering::Acquire), R_STOPPED);
        assert!(e.restarting());
    }

    /// 本体へ知らせる「強いリセットがある」（3.7）は、使っているものだけ（L の上限で外した・断ったものは数えない）
    #[test]
    fn strong_reset_is_reported_only_for_plugins_in_use() {
        let (_w, sh) = fake(0);
        let e = Vst3Effect(sh.clone());
        assert!(!e.strong_reset());
        sh.strong_reset.store(true, Ordering::Release);
        assert!(e.strong_reset());
        sh.enabled.store(false, Ordering::Release);
        assert!(!e.strong_reset(), "taken out by the latency cap");
        sh.enabled.store(true, Ordering::Release);
        sh.failed.store(true, Ordering::Release);
        assert!(!e.strong_reset(), "refused by the plugin");
    }

    /// バイパスの値を持たないプラグインを切ると、処理を呼ばず L だけ遅らせる（L は変わらない）。値を持てば値で知らせる
    #[test]
    fn bypass_without_a_parameter_delays_by_the_latency() {
        let (w, sh) = fake(3);
        let mut e = Vst3Effect(sh.clone());
        sh.bypass.store(true, Ordering::Release);
        let mut l: Vec<f32> = (1..=6).map(|i| i as f32).collect();
        let mut r = l.clone();
        e.process(&mut l, &mut r, 0);
        assert_eq!(l, vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        assert_eq!((e.latency(), w.processed.load(Ordering::SeqCst)), (3, 0));
        // 戻すと響きを切って、処理に戻る
        sh.bypass.store(false, Ordering::Release);
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert_eq!((l[0], w.off.load(Ordering::SeqCst)), (2.0, 1));
        // 値を持つプラグイン：値の変更が次のブロックに届く
        sh.bypass_param.store(7, Ordering::Release);
        sh.push_edit(7, 1.0);
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert_eq!(*w.last_param.lock().unwrap(), Some((7, 1.0)));
        // L の上限で外したものは素通りで、L に数えない
        sh.enabled.store(false, Ordering::Release);
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert_eq!((l[0], e.latency()), (1.0, 0));
    }

    /// 値の変更は 1 ブロックに `PARAM_SLOTS` 個まで。あふれた分は次のブロックへ回る（捨てない）
    #[test]
    fn parameter_changes_overflow_to_the_next_block() {
        let pc = ParamChanges::new();
        for id in 0..PARAM_SLOTS as u32 {
            assert!(pc.put(id, 0.5));
        }
        assert!(pc.put(3, 0.25), "the same id replaces");
        assert!(!pc.put(999, 1.0), "full");
        assert_eq!(pc.count(), PARAM_SLOTS);
        assert_eq!(pc.last(3), Some((3, 0.25)));
        let (_w, sh) = fake(0);
        let mut e = Vst3Effect(sh.clone());
        for id in 0..(PARAM_SLOTS as u32 + 5) {
            sh.push_edit(id, 1.0);
        }
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        let rt = unsafe { sh.rt_ui() };
        assert!(rt.carry.is_some());
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert!(rt.carry.is_none() && rt.edits.is_empty());
    }

    /// メモリの上の IBStream：書く・戻る・読む・16MiB を超えて書けない
    #[test]
    fn memory_stream_reads_back_and_is_capped() {
        let s = MemStream::new(Vec::new());
        let p = s.to_com_ptr::<IBStream>().unwrap();
        let mut data = *b"hello";
        let mut n = 0;
        unsafe {
            assert_eq!(p.write(data.as_mut_ptr() as *mut c_void, 5, &mut n), kResultOk);
            let mut pos = 0;
            assert_eq!(p.seek(0, IBStream_::IStreamSeekMode_::kIBSeekSet as i32, &mut pos), kResultOk);
            let mut out = [0u8; 8];
            assert_eq!(p.read(out.as_mut_ptr() as *mut c_void, 8, &mut n), kResultOk);
            assert_eq!((n, &out[..5]), (5, &b"hello"[..]));
            assert_eq!(p.seek(STATE_MAX_BYTES as i64, IBStream_::IStreamSeekMode_::kIBSeekSet as i32, &mut pos), kResultOk);
            assert_eq!(p.write(data.as_mut_ptr() as *mut c_void, 1, &mut n), kResultFalse);
        }
        assert_eq!(s.take(), b"hello");
    }

    /// CID の16進と TUID の行き来・DLL の場所（バンドルと1ファイル）
    #[test]
    fn cids_and_bundle_paths() {
        let t = parse_cid("00112233445566778899AABBCCDDEEFF").unwrap();
        assert_eq!(cid_hex(&t), "00112233445566778899AABBCCDDEEFF");
        assert!(parse_cid("0011").is_none());
        let dir = std::env::temp_dir().join(format!("pl-vst3-path-{}", std::process::id()));
        let bundle = dir.join("Fx.vst3");
        let inner = bundle.join("Contents").join("x86_64-win");
        std::fs::create_dir_all(&inner).unwrap();
        assert_eq!(resolve_dll(&bundle), None, "a bundle without the DLL");
        std::fs::write(inner.join("Fx.vst3"), b"x").unwrap();
        assert_eq!(resolve_dll(&bundle), Some(inner.join("Fx.vst3")));
        let single = dir.join("Old.vst3");
        std::fs::write(&single, b"x").unwrap();
        assert_eq!(resolve_dll(&single), Some(single.clone()));
        assert_eq!(resolve_dll(Path::new("Old.vst3")), None, "relative paths are refused");
        // DLL の形でないものは開けない。x86 の PE は「64bit でない」
        assert_eq!(load_module(&single).err(), Some(PluginStatus::File));
        let mut x86 = vec![0u8; 128];
        x86[..2].copy_from_slice(b"MZ");
        x86[60] = 64;
        x86[64..68].copy_from_slice(b"PE\0\0");
        x86[68..70].copy_from_slice(&0x014Cu16.to_le_bytes());
        std::fs::write(&single, &x86).unwrap();
        assert_eq!(pe_machine(&single), Some(0x014C));
        assert_eq!(load_module(&single).err(), Some(PluginStatus::NotX64));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// IAttributeList と IMessage（プラグインの中の受け渡しに使う）
    #[test]
    fn host_messages_carry_attributes() {
        let host = ComWrapper::new(HostApp);
        let app = host.to_com_ptr::<IHostApplication>().unwrap();
        let mut iid: TUID = unsafe { std::mem::transmute(IMessage::IID) };
        let mut cid = iid;
        let mut obj: *mut c_void = std::ptr::null_mut();
        assert_eq!(unsafe { app.createInstance(&mut cid, &mut iid, &mut obj) }, kResultOk);
        let msg = unsafe { ComPtr::from_raw(obj as *mut IMessage) }.unwrap();
        unsafe {
            msg.setMessageID(c"latency".as_ptr());
            assert_eq!(CStr::from_ptr(msg.getMessageID()).to_bytes(), b"latency");
            let a = ComRef::from_raw(msg.getAttributes()).unwrap();
            assert_eq!(a.setFloat(c"ms".as_ptr(), 12.5), kResultOk);
            let mut v = 0.0;
            assert_eq!(a.getFloat(c"ms".as_ptr(), &mut v), kResultOk);
            assert_eq!(v, 12.5);
            let mut i = 0;
            assert_eq!(a.getInt(c"ms".as_ptr(), &mut i), kResultFalse, "wrong type");
            let w: Vec<u16> = "あa\0".encode_utf16().collect();
            assert_eq!(a.setString(c"s".as_ptr(), w.as_ptr()), kResultOk);
            let mut out = [0u16; 2];
            assert_eq!(a.getString(c"s".as_ptr(), out.as_mut_ptr(), 4), kResultOk);
            assert_eq!(out, [w[0], 0], "cut to the buffer and terminated");
            let bin = [1u8, 2, 3];
            assert_eq!(a.setBinary(c"b".as_ptr(), bin.as_ptr() as *const c_void, 3), kResultOk);
            let (mut p, mut n): (*const c_void, u32) = (std::ptr::null(), 0);
            assert_eq!(a.getBinary(c"b".as_ptr(), &mut p, &mut n), kResultOk);
            assert_eq!(std::slice::from_raw_parts(p as *const u8, n as usize), &bin);
        }
        let mut bad: TUID = [1; 16];
        let mut iid2 = bad;
        assert_eq!(unsafe { app.createInstance(&mut bad, &mut iid2, &mut obj) }, kNoInterface);
        assert!(obj.is_null());
    }

    /// setProcessing(true) の最中に来た動かし直しの頼みを取りこぼさない（検査で見つけた競り合い）
    #[test]
    fn a_request_during_set_processing_is_not_lost() {
        let _g = LOADING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (w, sh) = fake(0);
        let mut e = Vst3Effect(sh.clone());
        sh.request(K_LATENCY);
        e.poll();
        assert!(ui_finish(&sh, 0));
        *w.poke.lock().unwrap() = Some(Arc::downgrade(&sh));
        e.poll();
        assert_eq!(sh.restart.load(Ordering::Acquire), R_STOPPED, "the request made during setProcessing(true) was dropped");
        assert_ne!(sh.kind.load(Ordering::Acquire) & K_LATENCY, 0);
    }

    /// 読み込みの間は、L の変更の動かし直しを止めずに待たせる（処理は続く）。読み込みが終わったら止める。
    /// 強いリセットとして頼まれていたものは待たせない
    #[test]
    fn restarts_wait_while_the_ui_thread_is_loading() {
        let _g = LOADING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_w, sh) = fake(0);
        let mut e = Vst3Effect(sh.clone());
        {
            let _l = Loading::begin();
            let _l2 = Loading::begin();
            sh.request(K_LATENCY);
            for _ in 0..3 {
                let (mut l, mut r) = block(1.0);
                e.process(&mut l, &mut r, 0);
                assert_eq!(l[0], 2.0, "must keep processing while the UI thread is loading");
                assert!(!e.restarting());
            }
            drop(_l2);
            e.poll();
            assert_eq!(sh.restart.load(Ordering::Acquire), R_REQ, "still loading (nested)");
        }
        e.poll();
        assert_eq!(sh.restart.load(Ordering::Acquire), R_STOPPED);
        assert!(ui_finish(&sh, 0));
        e.poll();
        let _l = Loading::begin();
        sh.request(K_STRONG);
        e.poll();
        assert_eq!(sh.restart.load(Ordering::Acquire), R_STOPPED, "a strong reset asked before loading is not held");
    }

    /// L の上限（0.5 秒）を超える申告では、遅らせの入れ物を作らず、外したプラグインは切っても何もしない
    #[test]
    fn huge_latency_allocates_nothing_and_cut_skips_disabled_plugins() {
        let _g = LOADING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(delay_len(24_000, 48_000), 24_000);
        assert_eq!(delay_len(24_001, 48_000), 0);
        assert_eq!(delay_len(u32::MAX, 48_000), 0);
        let (w, sh) = fake(0);
        sh.enabled.store(false, Ordering::Release);
        let mut e = Vst3Effect(sh.clone());
        e.cut();
        assert_eq!((w.off.load(Ordering::SeqCst), w.on.load(Ordering::SeqCst)), (0, 0), "a disabled plugin must not be cut");
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert_eq!(l[0], 1.0, "a disabled plugin passes through");
        // 断ったものも同じ
        sh.enabled.store(true, Ordering::Release);
        sh.failed.store(true, Ordering::Release);
        e.cut();
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert_eq!((l[0], w.processed.load(Ordering::SeqCst)), (1.0, 0));
    }

    /// プラグインの側でバイパスが変わった（B9）：`performEdit` でバイパスの値が来たら印を合わせ、UI スレッドが本体へ
    /// 知らせる印を付ける（0.5 以上が「切っている」）。ほかの値・同じ値では付けない。値は今までどおり処理へも届く。
    /// 値の無いプラグインでは印を動かさない（処理スレッドが切るのに使う印なので）。`restartComponent(kParamValuesChanged)`
    /// はコントローラを読み直す印を付ける（L の知らせだけでは付けない）
    #[test]
    fn a_bypass_edit_from_the_plugin_moves_the_mark_and_asks_for_a_notice() {
        let (w, sh) = fake(0);
        let mut e = Vst3Effect(sh.clone());
        let h = ComWrapper::new(Handler { sh: Arc::downgrade(&sh) });
        let hp = h.to_com_ptr::<IComponentHandler>().unwrap();
        let on = || sh.bypass.load(Ordering::Acquire);
        // 値の無いプラグイン
        assert_eq!(unsafe { hp.performEdit(8, 1.0) }, kResultOk);
        assert!(!on() && !sh.take_bypass_seen(), "a plugin without a bypass parameter cannot move the mark");
        sh.bypass_param.store(8, Ordering::Release);
        unsafe { hp.performEdit(3, 1.0) };
        assert!(!on() && !sh.take_bypass_seen(), "another parameter");
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        // 切る
        unsafe { hp.performEdit(8, 1.0) };
        assert!(on());
        assert!(sh.take_bypass_seen());
        assert!(!sh.take_bypass_seen(), "taken once");
        unsafe { hp.performEdit(8, 0.75) };
        assert!(on() && !sh.take_bypass_seen(), "the same value is not told again");
        // 境目：0.5 未満は戻す・0.5 は切る
        unsafe { hp.performEdit(8, 0.49) };
        assert!(!on() && sh.take_bypass_seen());
        unsafe { hp.performEdit(8, 0.5) };
        assert!(on() && sh.take_bypass_seen());
        // 素早く何度も：印は最後の値。知らせる印は1つ
        for v in [0.0, 1.0, 0.0, 1.0, 0.0] {
            unsafe { hp.performEdit(8, v) };
        }
        assert!(!on() && sh.take_bypass_seen() && !sh.take_bypass_seen());
        let (mut l, mut r) = block(1.0);
        e.process(&mut l, &mut r, 0);
        assert_eq!(*w.last_param.lock().unwrap(), Some((8, 0.0)), "the processor gets the last value");
        // 数でない値は受けない
        assert_eq!(unsafe { hp.performEdit(8, f64::NAN) }, kInvalidArgument);
        assert!(!on());
        // 値が変わった知らせ：読み直しの印
        assert_eq!(unsafe { hp.restartComponent(RestartFlags_::kParamValuesChanged as i32) }, kResultOk);
        assert!(sh.reread.swap(false, Ordering::AcqRel));
        assert_eq!(unsafe { hp.restartComponent(RestartFlags_::kReloadComponent as i32) }, kResultOk);
        assert!(sh.reread.swap(false, Ordering::AcqRel));
        // 読み直した値（`Plugin::take_bypass_change` が `getParamNormalized` で読んで渡す）も同じ道
        sh.plugin_bypass(1.0);
        assert!(on() && sh.take_bypass_seen());
        assert!(bypass_on(0.5) && !bypass_on(0.4999) && bypass_on(1.0) && !bypass_on(0.0));
    }

    /// プラグインが握り続けた `IComponentHandler` は `Shared` を生かさない（落としたあとに呼ばれても何もしない）
    #[test]
    fn the_component_handler_does_not_keep_the_plugin_alive() {
        let (_w, sh) = fake(0);
        let h = ComWrapper::new(Handler { sh: Arc::downgrade(&sh) });
        let hp = h.to_com_ptr::<IComponentHandler>().unwrap();
        assert_eq!(unsafe { hp.performEdit(1, 0.5) }, kResultOk);
        let weak = Arc::downgrade(&sh);
        drop(sh);
        assert!(weak.upgrade().is_none(), "the handler kept the shared state alive");
        assert_eq!(unsafe { hp.performEdit(1, 0.5) }, kResultFalse);
        assert_eq!(unsafe { hp.restartComponent(RestartFlags_::kLatencyChanged as i32) }, kResultFalse);
    }
}
