//! 子の入口（プラグインの仕様 3.2・3.13）。本体と同じ exe を `--pl-plugin-host` で起動したもの。
//!
//! - **最初の引数がちょうど `--pl-plugin-host` のときだけ**子として動く（`main.rs` の頭で分かれる）。Tauri・二重起動の防止・
//!   画面・DB・ログのファイルには触らない（どれも `lib.rs` の `run()` の中にあり、ここは通らない）
//! - 受け取ったハンドルを確かめる（共有メモリの頭の印と版・合図・パイプ）。合わなければ何もせず終了コード 2
//! - UI スレッド（main のスレッド）：`OleInitialize`・メッセージだけを受ける隠し窓（`HWND_MESSAGE`）。制御の文は、読み役の
//!   スレッドが待ち行列に入れて隠し窓へ `PostMessageW` で知らせる（`PostThreadMessageW` はモーダルの回しの中で失われる）。
//!   前の知らせを UI スレッドがまだ処理していなければ送らない（積み上がらない）
//! - 処理スレッド：行きの合図で起き、時間の待ちを使わない。メモリを確保しない・ロックしない・UI スレッドを待たない。
//!   MMCSS の「Pro Audio」（入れなければ `THREAD_PRIORITY_TIME_CRITICAL`）。子の処理の省電力を切る（B15）
//! - 制御の行きのパイプが閉じたら（本体が消えた）自分で終わる
//! - ログは帰りのパイプで本体へ送る（ファイルに書かない）
//! - 3段目：並び（VST3。`vst3_host`）を読む・足す・外す・並べ替える・一時的に切る・画面を開く・状態を出し入れする。
//!   処理スレッドは、行きの合図のほかに「起こす合図」でも起きる（鎖の入れ替えと、動かし直しの印を進めるため。ブロックが
//!   来ていない一時停止の間も進む）。UI スレッドは 50ms おきのタイマーでも、動かし直しの印・並びの知らせ（L・プラグインの
//!   側で変わったバイパス。B9）・状態の保存・
//!   プラグインから来た値を見直す（処理スレッドからの知らせが届かなかったときの守り。11章）
//! - 終わるときは、処理スレッドを止めてから（join）、プラグインを止める（処理の途中のプラグインを止めないため）

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufReader, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WAIT_FAILED, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
use windows::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, GetCurrentProcess, GetCurrentThread,
    ProcessPowerThrottling, SetEvent, SetProcessInformation, SetThreadPriority, WaitForMultipleObjects,
    WaitForSingleObject, INFINITE, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer,
    HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_TIMER, WNDCLASSW,
};

use vst3::ComWrapper;

use super::chain::{chain_pair, Chain, ChainFeed, ChainHolder, Effect};
use super::editor::WM_EDITOR_CLOSE;
use super::limits::{
    CHAIN_MAX, CHAIN_SWAP_WAIT, CHILD_TICK_MS, LATENCY_NOTICE_DELAY, LINE_MAX, MAX_BLOCK_FRAMES, MAX_RATE, READ_BUF_KEEP,
    STATE_IDLE_SAVE,
};
use super::shm::{self, ChildRings, FwdBlock};
use super::supervisor::{EXIT_BAD_HANDLES, HOST_ARG};
use super::vst3_host::{self, HostApp, Meta, Modules, Plugin, Vst3Effect, WM_RESTART};
use super::win::{Borrowed, Owned};
use super::wire::{self, FailReason, FromChild, Line, LogLevel, PluginReport, PluginSpec, PluginStatus, Request, SavedState, ToChild};

/// 隠し窓への知らせ（制御の待ち行列を見て）
const WM_CTL: u32 = WM_APP + 1;
/// 隠し窓の見直しのタイマー
const TICK_TIMER: usize = 1;
const CLASS_NAME: PCWSTR = w!("PLPlayerPluginHostMsg");

/// `main.rs` から呼ぶ。最初の引数がちょうど `--pl-plugin-host` なら子として動いて終了コードを返す。それ以外は None
pub fn entry<I: IntoIterator<Item = OsString>>(args: I) -> Option<i32> {
    let mut it = args.into_iter().skip(1);
    match it.next() {
        Some(a) if a == HOST_ARG => Some(run(it)),
        _ => None,
    }
}

fn run(args: impl Iterator<Item = OsString>) -> i32 {
    let Some(a) = parse_args(args) else { return EXIT_BAD_HANDLES };
    let Some(c) = check(&a) else { return EXIT_BAD_HANDLES };
    // 何かを動かす前に：落ちたときに Windows のエラーの窓を出さない（B11。確かめる前に呼ばないのは、
    // 確かめに外れて終わるだけの起動で、処理の設定を変えないため）
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    serve(c)
}

/// 引数（ハンドルの値は10進）
#[derive(Debug, Clone, PartialEq, Eq)]
struct Args {
    slot: usize,
    shm: usize,
    fwd: usize,
    back: usize,
    ctl_in: usize,
    ctl_out: usize,
}

/// `--slot N --shm H --fwd H --back H --ctl-in H --ctl-out H`。どれも1回ずつ・知らない名前があれば None
fn parse_args(mut it: impl Iterator<Item = OsString>) -> Option<Args> {
    let mut vals: [Option<usize>; 6] = [None; 6];
    const KEYS: [&str; 6] = ["--slot", "--shm", "--fwd", "--back", "--ctl-in", "--ctl-out"];
    while let Some(k) = it.next() {
        let i = KEYS.iter().position(|&x| k == x)?;
        let v: usize = it.next()?.into_string().ok()?.parse().ok()?;
        if vals[i].replace(v).is_some() {
            return None;
        }
    }
    let [slot, shm, fwd, back, ctl_in, ctl_out] = vals;
    let a = Args { slot: slot?, shm: shm?, fwd: fwd?, back: back?, ctl_in: ctl_in?, ctl_out: ctl_out? };
    // 枠の番号は出力の 0〜2 と、探す役の 3（`limits::SCAN_SLOT`。4段目）
    (a.slot <= super::limits::SCAN_SLOT && [a.shm, a.fwd, a.back, a.ctl_in, a.ctl_out].iter().all(|&h| h != 0)).then_some(a)
}

fn handle(v: usize) -> HANDLE {
    HANDLE(v as *mut core::ffi::c_void)
}

/// 確かめたハンドル
struct Checked {
    slot: usize,
    rings: ChildRings,
    fwd: Borrowed,
    back: Borrowed,
    ctl_in: Borrowed,
    ctl_out: Borrowed,
}

/// 受け取ったハンドルを確かめる。外れても閉じない（よそのハンドルを閉じうるため。処理が終われば閉じる）
fn check(a: &Args) -> Option<Checked> {
    let rings = ChildRings::open(handle(a.shm))?;
    for e in [a.fwd, a.back] {
        // 待てるハンドルか（行きの合図をここで1つ食べても、処理スレッドは待つ前に輪を見るので取りこぼさない）
        if unsafe { WaitForSingleObject(handle(e), 0) } == WAIT_FAILED {
            return None;
        }
    }
    for p in [a.ctl_in, a.ctl_out] {
        if unsafe { GetFileType(handle(p)) } != FILE_TYPE_PIPE {
            return None;
        }
    }
    Some(Checked {
        slot: a.slot,
        rings,
        fwd: Borrowed(handle(a.fwd)),
        back: Borrowed(handle(a.back)),
        ctl_in: Borrowed(handle(a.ctl_in)),
        ctl_out: Borrowed(handle(a.ctl_out)),
    })
}

/// 処理スレッドの数（UI スレッドが状態の返事に使う）
#[derive(Default)]
struct ProcStats {
    processed: AtomicU64,
    returned: AtomicU64,
    dropped: AtomicU64,
    /// テストだけ：処理スレッドを固める
    hang: AtomicBool,
    /// テストだけ：処理スレッドが次に起きたとき帰りを壊して書く（0 は何もしない・1 はフレーム数・2 は位置）
    #[cfg(any(test, feature = "test-support"))]
    corrupt: std::sync::atomic::AtomicU8,
}

/// 子の書き口（帰りのパイプ）。UI スレッドと読み役が使う（処理スレッドは使わない）
struct Out {
    file: Mutex<std::fs::File>,
    next_id: AtomicU64,
}

impl Out {
    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn send(&self, m: &FromChild) {
        if let Ok(mut f) = self.file.lock() {
            let _ = f.write_all(&wire::encode(m));
        }
    }

    /// ログの1行（本体が自分のログに書く。プラグインの名前と場所は入れない。3.2）
    fn log(&self, level: LogLevel, msg: &str) {
        self.send(&FromChild::Log { id: self.next_id(), level, msg: msg.to_string() });
    }
}

fn serve(c: Checked) -> i32 {
    power_throttling_off();
    // プラグインの画面が OLE を前提にしていることがあるため（B5）
    unsafe {
        let _ = OleInitialize(None);
    }
    let Some(quit) = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok().and_then(Owned::new) else { return 1 };
    // 処理スレッドを起こす合図（鎖の入れ替え・動かし直しの印。自動で戻る）
    let Some(rt_wake) = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok().and_then(Owned::new) else { return 1 };
    let stats = Arc::new(ProcStats::default());
    let (feed, holder) = chain_pair();
    let rate = c.rings.rate();
    let out = Arc::new(Out { file: Mutex::new(unsafe { std::fs::File::from_raw_handle(c.ctl_out.0 .0 as _) }), next_id: AtomicU64::new(0) });
    let Some(hwnd) = create_window() else { return 1 };
    vst3_host::set_signals(hwnd, rt_wake.raw());
    let queue = Arc::new(CtlQueue::new(hwnd));
    let quit_b = Borrowed(quit.raw());
    let wake_b = Borrowed(rt_wake.raw());
    let (fwd, back, st) = (c.fwd, c.back, stats.clone());
    let rings = c.rings;
    let Ok(proc) = std::thread::Builder::new()
        .name("pl-plugin-process".into())
        .spawn(move || processing(rings, holder, fwd, back, quit_b, wake_b, &st))
    else {
        return 1;
    };
    let mut ui = UiState::new(out.clone(), feed, stats, rate, c.slot);
    install(queue.clone(), Box::new(move |ev| ui.handle(ev)));
    unsafe { SetTimer(Some(hwnd), TICK_TIMER, CHILD_TICK_MS, None) };
    let inp = unsafe { std::fs::File::from_raw_handle(c.ctl_in.0 .0 as _) };
    let q2 = queue.clone();
    if std::thread::Builder::new().name("pl-plugin-ctl-read".into()).spawn(move || read_control(q2, inp)).is_err() {
        return 1;
    }
    out.send(&FromChild::Ready { id: out.next_id(), version: shm::VERSION });
    out.log(LogLevel::Info, &format!("ready (output {}, rate {rate})", c.slot));
    pump();
    // 「保存して終わる」のためにダイアログの回しを終わらせて抜けたときは、残っている文（後回しにした頼みと「保存して
    // 終わる」）をここで扱う（窓の処理の外なので、後回しにはならない）
    if MODAL_QUIT.with(|m| m.get()) {
        drain();
    }
    unsafe {
        let _ = SetEvent(quit.raw());
    }
    let _ = proc.join();
    // 処理スレッドが止まってから、プラグインを止める（3.2 の順。UiState を落とすと止まる）
    HANDLER.with(|h| h.borrow_mut().take());
    0
}

/// 子の処理の省電力（実行の速さを落とすもの）を切る（B15。Microsoft の文書の「HighQoS」の書き方）
fn power_throttling_off() {
    let st = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &st as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

/// 処理スレッドを MMCSS の「Pro Audio」に入れる。入れなければ TIME_CRITICAL。落とすと戻す
struct MmClass(Option<HANDLE>);

impl MmClass {
    fn enter() -> Self {
        let mut idx = 0u32;
        match unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut idx) } {
            Ok(h) => Self(Some(h)),
            Err(_) => {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                }
                Self(None)
            }
        }
    }
}

impl Drop for MmClass {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
        }
    }
}

/// 処理スレッド：行きの合図で起き、溜まっているブロックを並んだ順に処理して帰りに書く。
/// 「切る」なら処理の前に切る。「捨てる」なら処理するが返さない。帰りがいっぱいなら返さない（本体は無音で埋める）。
/// 強いリセットの門の問い合わせ（3.7）は、音を処理せずに切り、動かし直しが済んだら答える（待たない。答えを持っておき、
/// 起こされるたびに見る。UI スレッドは済ませたら `wake_rt` で起こす）。並びに強いリセットがあるかを、変わるたびに共有メモリへ書く
fn processing(mut rings: ChildRings, mut holder: ChainHolder, fwd: Borrowed, back: Borrowed, quit: Borrowed, wake: Borrowed, stats: &ProcStats) {
    let _mm = MmClass::enter();
    // メモリはここで確保して、輪の中では確保しない
    let mut l = vec![0.0f32; MAX_BLOCK_FRAMES];
    let mut r = vec![0.0f32; MAX_BLOCK_FRAMES];
    let handles = [quit.0, fwd.0, wake.0];
    // 答えを持っている問い合わせ（新しい門の問い合わせが来たら、それに置き換える。前の門の答えは本体が世代で捨てる）
    let mut asked: Option<FwdBlock> = None;
    let mut strong = false;
    loop {
        if stats.hang.load(Ordering::Acquire) {
            unsafe { WaitForSingleObject(quit.0, INFINITE) };
            return;
        }
        // 鎖の入れ替えと、動かし直しの印（ブロックが来ていなくても進める）
        holder.poll();
        let mut wrote = false;
        if let Some(a) = asked.filter(|_| !holder.restarting()) {
            if rings.answer(&a) {
                asked = None;
                wrote = true;
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        match stats.corrupt.swap(0, Ordering::AcqRel) {
            1 => {
                rings.push_back_raw(u64::MAX, 0, u32::MAX);
                wrote = true;
            }
            2 => {
                rings.jump_back_position();
                wrote = true;
            }
            _ => {}
        }
        while let Some(b) = rings.peek(&mut l, &mut r) {
            if b.probe {
                asked = Some(b);
                if !holder.ask(b.cut) && rings.answer(&b) {
                    asked = None;
                    wrote = true;
                }
                rings.consume();
                continue;
            }
            let f = b.frames;
            let silent = holder.run(b.cut, b.generation, &mut l[..f], &mut r[..f]);
            stats.processed.fetch_add(1, Ordering::Relaxed);
            if !b.discard {
                if rings.push_back(&b, silent, &l[..f], &r[..f]) {
                    wrote = true;
                    stats.returned.fetch_add(1, Ordering::Relaxed);
                } else {
                    stats.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            rings.consume();
            if stats.hang.load(Ordering::Acquire) {
                break;
            }
        }
        if wrote {
            unsafe {
                let _ = SetEvent(back.0);
            }
        }
        if holder.strong_reset() != strong {
            strong = !strong;
            rings.set_strong(strong);
        }
        let w = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if w == WAIT_OBJECT_0 || w == WAIT_FAILED {
            return;
        }
    }
}

/// 読み役から UI スレッドへ渡すもの
enum Incoming {
    Msg(ToChild),
    /// 形の違う行（長さ）
    Malformed(usize),
    TooLong,
    /// 制御の行きのパイプが閉じた（本体が消えた）
    Closed,
}

/// 制御の待ち行列と、隠し窓への知らせ（前の知らせが未処理なら送らない）
struct CtlQueue {
    items: Mutex<VecDeque<Incoming>>,
    posted: AtomicBool,
    hwnd: AtomicIsize,
}

impl CtlQueue {
    fn new(hwnd: HWND) -> Self {
        Self { items: Mutex::new(VecDeque::new()), posted: AtomicBool::new(false), hwnd: AtomicIsize::new(hwnd.0 as isize) }
    }

    fn push(&self, item: Incoming) {
        if let Ok(mut q) = self.items.lock() {
            q.push_back(item);
        }
        self.notify();
    }

    /// 隠し窓へ知らせる。失敗したら少し待って送り直す（読み役のスレッドなので待ってよい。11章「短いタイマーで見直す」）。
    /// それでも届かなければ印を下ろし、次の行で送り直す
    fn notify(&self) {
        if self.posted.swap(true, Ordering::AcqRel) {
            return;
        }
        let hwnd = HWND(self.hwnd.load(Ordering::Acquire) as *mut core::ffi::c_void);
        for _ in 0..50 {
            if unsafe { PostMessageW(Some(hwnd), WM_CTL, WPARAM(0), LPARAM(0)) }.is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.posted.store(false, Ordering::Release);
    }

    fn pop(&self) -> Option<Incoming> {
        self.items.lock().ok()?.pop_front()
    }

    /// 「保存して終わる」が待っている
    fn has_quit(&self) -> bool {
        self.items.lock().map(|q| q.iter().any(|i| matches!(i, Incoming::Msg(ToChild { req: Request::SaveAndQuit, .. })))).unwrap_or(false)
    }

    fn push_front(&self, item: Incoming) {
        if let Ok(mut q) = self.items.lock() {
            q.push_front(item);
        }
    }
}

/// UI スレッドが扱うもの
enum UiEvent {
    /// 制御の文（読み役から）
    Incoming(Incoming),
    /// 見直し（タイマー・処理スレッドからの知らせ）：動かし直しの印・L の知らせ・状態の保存・プラグインから来た値
    Service,
    /// プラグインの窓の × が押された（プラグインの通し番号）
    EditorClose(u64),
}

type Handler = Box<dyn FnMut(UiEvent)>;

thread_local! {
    static QUEUE: RefCell<Option<Arc<CtlQueue>>> = const { RefCell::new(None) };
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    /// 子が自分からプラグインを呼んでいる深さ（3.13 の入れ子）
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// 入れ子の間に届いて、後回しにした知らせがある
    static DEFERRED: Cell<bool> = const { Cell::new(false) };
    /// 後回しにした、制御の文でないもの（見直し・窓の ×）
    static PENDING: RefCell<VecDeque<UiEvent>> = const { RefCell::new(VecDeque::new()) };
    /// 隠し窓が受けた知らせの数（テストが「積み上がらない」を見る）
    static NOTICES: Cell<u64> = const { Cell::new(0) };
    /// 隠し窓でない窓（プラグインの画面・プラグインのタイマー）へ回している深さ。この間はプラグインのコードが
    /// 呼び出しの途中にいることがある（ダイアログの回しから隠し窓が呼ばれる）ので、プラグインを壊す頼みは後回しにする
    static IN_WINDOW: Cell<u32> = const { Cell::new(0) };
    /// 待っている「保存して終わる」のために、ダイアログの回しを終わらせた（回しを抜けたあとで残りを扱う）
    static MODAL_QUIT: Cell<bool> = const { Cell::new(false) };
}

/// 後回しにした知らせを、外側が戻ったあとで扱い直す
fn resume() {
    if DEFERRED.with(|d| d.replace(false)) {
        if let Some(q) = QUEUE.with(|q| q.borrow().clone()) {
            q.posted.store(false, Ordering::Release);
            q.notify();
        }
    }
    if PENDING.with(|p| !p.borrow().is_empty()) {
        dispatch(None);
    }
}

/// プラグインを壊す（外す・並びを読み直す・窓を壊す）頼み。プラグインの窓の処理の途中（ダイアログの回しの中）では扱わない
fn destroys_plugins(item: &Incoming) -> bool {
    matches!(item, Incoming::Msg(ToChild { req: Request::LoadChain { .. } | Request::Remove { .. } | Request::CloseEditor { .. }, .. }))
}

fn in_window() -> bool {
    IN_WINDOW.with(|n| n.get()) > 0
}

/// この（UI）スレッドの待ち行列と、文の扱い方を決める
fn install(queue: Arc<CtlQueue>, handler: Handler) {
    QUEUE.with(|q| *q.borrow_mut() = Some(queue));
    HANDLER.with(|h| *h.borrow_mut() = Some(handler));
}

/// 子が自分からプラグインを呼ぶとき（`initialize`・`setState` など）はこの中で呼ぶ。この間に届いた制御の文は
/// その場では処理せず、呼び出しから戻ってから処理する（プラグインの呼び出しの中へ別の呼び出しを入れないため。3.13）。
/// プラグインが自分の窓から開いたダイアログの回しは、ここを通らないので、その間は届いた文を処理する
pub fn plugin_call<T>(f: impl FnOnce() -> T) -> T {
    DEPTH.with(|d| d.set(d.get() + 1));
    let r = f();
    DEPTH.with(|d| d.set(d.get() - 1));
    if DEPTH.with(|d| d.get()) == 0 && !in_window() {
        resume();
    }
    r
}

/// 扱い方へ1つ渡す。扱い方が使用中（扱いの中から回しが入った）なら返す
fn deliver(ev: UiEvent) -> Result<(), UiEvent> {
    HANDLER.with(|h| match h.try_borrow_mut() {
        Ok(mut g) => {
            if let Some(f) = g.as_mut() {
                f(ev);
            }
            Ok(())
        }
        Err(_) => Err(ev),
    })
}

/// 制御の文でないものを扱う（入れ子の間・扱いの最中なら後回しにする。外側が戻ってから扱う）
fn dispatch(ev: Option<UiEvent>) {
    if let Some(ev) = ev {
        PENDING.with(|p| {
            let mut p = p.borrow_mut();
            // 見直しは1つあれば足りる
            if !(matches!(ev, UiEvent::Service) && p.iter().any(|e| matches!(e, UiEvent::Service))) {
                p.push_back(ev);
            }
        });
    }
    if DEPTH.with(|d| d.get()) > 0 {
        DEFERRED.with(|d| d.set(true));
        return;
    }
    // 窓の × は、プラグインの窓の処理の途中なら後回し（ほかは扱う）
    let mut later = VecDeque::new();
    while let Some(ev) = PENDING.with(|p| p.borrow_mut().pop_front()) {
        if matches!(ev, UiEvent::EditorClose(_)) && in_window() {
            later.push_back(ev);
            continue;
        }
        if let Err(ev) = deliver(ev) {
            PENDING.with(|p| p.borrow_mut().push_front(ev));
            break;
        }
    }
    if !later.is_empty() {
        PENDING.with(|p| p.borrow_mut().extend(later));
    }
}

/// 隠し窓の知らせ：待ち行列を全部見る
fn drain() {
    NOTICES.with(|n| n.set(n.get() + 1));
    let Some(q) = QUEUE.with(|q| q.borrow().clone()) else { return };
    if DEPTH.with(|d| d.get()) > 0 {
        DEFERRED.with(|d| d.set(true));
        return;
    }
    // 先に印を下ろす（このあとに届いた行は、また知らせが来る）
    q.posted.store(false, Ordering::Release);
    while let Some(item) = q.pop() {
        if in_window() && destroys_plugins(&item) {
            // ダイアログの回しの中：外側（プラグインの窓の処理）が戻ってから扱う。順番を保つため、後ろの文も待つ
            q.push_front(item);
            DEFERRED.with(|d| d.set(true));
            // 後ろに「保存して終わる」が待っていれば、回しを終わらせる（`PostQuitMessage` はダイアログの回しも抜ける）。
            // 待ったままだと、本体が 3 秒で子を止め、状態が出ないため
            if q.has_quit() && !MODAL_QUIT.with(|m| m.replace(true)) {
                unsafe { PostQuitMessage(0) };
            }
            return;
        }
        if let Err(ev) = deliver(UiEvent::Incoming(item)) {
            // 文の処理の中から回しが入った（入れ子）：外側が続きを処理する
            if let UiEvent::Incoming(item) = ev {
                q.push_front(item);
            }
            return;
        }
    }
    dispatch(None);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CTL => drain(),
        WM_RESTART => dispatch(Some(UiEvent::Service)),
        WM_TIMER if wp.0 == TICK_TIMER => dispatch(Some(UiEvent::Service)),
        WM_EDITOR_CLOSE => dispatch(Some(UiEvent::EditorClose(lp.0 as u64))),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// メッセージだけを受ける隠し窓（親が `HWND_MESSAGE`）
fn create_window() -> Option<HWND> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(PCWSTR::null()).ok()?.into();
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: CLASS_NAME, ..Default::default() };
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return None;
        }
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS_NAME,
            PCWSTR::null(),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(inst),
            None,
        )
        .ok()
    }
}

/// メッセージを回す（`PostQuitMessage` まで）
fn pump() {
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.hwnd == vst3_host::ui_hwnd() {
                DispatchMessageW(&msg);
                continue;
            }
            IN_WINDOW.with(|n| n.set(n.get() + 1));
            DispatchMessageW(&msg);
            IN_WINDOW.with(|n| n.set(n.get() - 1));
            if !in_window() && DEPTH.with(|d| d.get()) == 0 {
                resume();
            }
        }
    }
}

/// 読み役：制御の行きのパイプを1行ずつ読み、UI スレッドへ渡す。閉じたら「閉じた」を渡して終わる
fn read_control(q: Arc<CtlQueue>, inp: std::fs::File) {
    let mut r = BufReader::with_capacity(64 * 1024, inp);
    let mut buf = Vec::new();
    loop {
        match wire::read_line(&mut r, &mut buf, LINE_MAX) {
            Ok(Line::Line) => {
                q.push(match wire::parse_to_child(&buf) {
                    Ok(m) => Incoming::Msg(m),
                    Err(_) => Incoming::Malformed(buf.len()),
                });
                // 長い行を読んだあとは、入れ物を戻す
                if buf.capacity() > READ_BUF_KEEP {
                    buf.clear();
                    buf.shrink_to(READ_BUF_KEEP);
                }
            }
            Ok(Line::TooLong) => {
                q.push(Incoming::TooLong);
                return;
            }
            Ok(Line::Eof) | Err(_) => {
                q.push(Incoming::Closed);
                return;
            }
        }
    }
}

/// 並びの1つ
enum Entry {
    /// 読めた（一時的に切っているか・L の上限で外したかは `Shared` が持つ。切っているかは、プラグインの側で変わった分も
    /// そこへ入るので、ここには写さない。B9）。`uid` は本体が付けた札（`PluginSpec::uid`）
    Loaded { p: Box<Plugin>, uid: u64 },
    /// 読めなかった（見つからない・読み込めない）。並びに残し、状態も持ったまま素通り（5.4）
    Missing { spec: PluginSpec, status: PluginStatus, meta: Meta },
}

impl Entry {
    fn report(&self) -> PluginReport {
        match self {
            Entry::Loaded { p, uid } => PluginReport { uid: *uid, ..p.report() },
            Entry::Missing { spec, status, meta } => PluginReport {
                cid: if wire::cid_ok(&spec.cid) { spec.cid.to_ascii_uppercase() } else { "0".repeat(32) },
                status: *status,
                name: meta.name.clone(),
                vendor: meta.vendor.clone(),
                version: meta.version.clone(),
                latency: 0,
                has_bypass: false,
                bypass: spec.bypass,
                strong_reset: spec.strong_reset,
                uid: spec.uid,
            },
        }
    }

    fn plugin(&mut self) -> Option<&mut Plugin> {
        match self {
            Entry::Loaded { p, .. } => Some(p),
            Entry::Missing { .. } => None,
        }
    }
}

/// UI スレッドの持ち物
struct UiState {
    out: Arc<Out>,
    /// 処理スレッドへの鎖の渡し口（終わるときは、プラグインより先に落とす）
    feed: Option<ChainFeed>,
    stats: Arc<ProcStats>,
    slot: usize,
    rate: u32,
    entries: Vec<Entry>,
    modules: Modules,
    host: ComWrapper<HostApp>,
    next_key: u64,
    /// レートの設定の返事を待っている頼み（全部のプラグインが設定し直したら返す。3.11）
    pending_rate: Vec<u64>,
    /// L が変わった知らせを、まとめてから送る時刻（B19）
    notice_at: Option<Instant>,
    /// 2段目の試験用の効果の並び（L・数）。VST3 の並びとは別
    test_chain: Option<(u32, u32)>,
    fallbacks_logged: u64,
}

impl UiState {
    fn new(out: Arc<Out>, feed: ChainFeed, stats: Arc<ProcStats>, rate: u32, slot: usize) -> Self {
        Self {
            out,
            feed: Some(feed),
            stats,
            slot,
            rate,
            entries: Vec::new(),
            modules: Modules::default(),
            host: ComWrapper::new(HostApp),
            next_key: 0,
            pending_rate: Vec::new(),
            notice_at: None,
            test_chain: None,
            fallbacks_logged: 0,
        }
    }

    fn handle(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::Incoming(Incoming::Msg(ToChild { id, req })) => self.request(id, req),
            UiEvent::Incoming(Incoming::Malformed(n)) => self.out.log(LogLevel::Warn, &format!("dropped a control line ({n} bytes)")),
            UiEvent::Incoming(Incoming::TooLong) => {
                self.out.log(LogLevel::Warn, "a control line from the host was longer than the limit");
                unsafe { PostQuitMessage(0) };
            }
            // 本体が消えた：自分で終わる（二重の守り。3.2）
            UiEvent::Incoming(Incoming::Closed) => unsafe { PostQuitMessage(0) },
            UiEvent::Service => self.service(),
            UiEvent::EditorClose(key) => self.editor_closed(key),
        }
    }

    /// 鎖を渡し、処理スレッドが受け取るまで待つ（古い鎖が処理に使われなくなったことを確かめる）。上限を過ぎたら false
    fn give(&mut self, chain: Chain) -> bool {
        let Some(feed) = self.feed.as_mut() else { return false };
        if feed.give(chain).is_err() {
            return false;
        }
        let end = Instant::now() + CHAIN_SWAP_WAIT;
        loop {
            vst3_host::wake_rt();
            if feed.taken() {
                feed.collect();
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// 読めたプラグインを、並んだ順に処理スレッドの鎖にする
    fn rebuild(&mut self) -> bool {
        let effects: Vec<Box<dyn Effect>> = self
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::Loaded { p, .. } => Some(Box::new(Vst3Effect(p.sh.clone())) as Box<dyn Effect>),
                Entry::Missing { .. } => None,
            })
            .collect();
        self.test_chain = None;
        self.give(Chain::new(effects))
    }

    /// 外したプラグインを止める。処理スレッドが手放していなければ（固まっている）止めずに手放す（本体の見張りが子を止める）
    fn retire(&mut self, gone: Vec<Entry>, swapped: bool) {
        if swapped {
            drop(gone);
        } else if gone.iter().any(|e| matches!(e, Entry::Loaded { .. })) {
            self.out.log(LogLevel::Warn, &format!("output {}: the processing thread did not let go of removed plugins", self.slot));
            std::mem::forget(gone);
        }
    }

    /// 並びの L の上限（3.6）：前から順に足していき、超えた所から後ろを外す。返り値は動いているものの L の合計
    fn apply_limits(&mut self) -> u32 {
        let cap = self.rate / 2;
        let (mut total, mut over) = (0u32, false);
        for e in self.entries.iter_mut() {
            if let Some(p) = e.plugin() {
                if p.sh.failed.load(Ordering::Acquire) {
                    // 断ったもの（素通り）は L に数えない
                    p.sh.enabled.store(false, Ordering::Release);
                    continue;
                }
                let l = p.sh.latency.load(Ordering::Acquire);
                let ok = !over && total.saturating_add(l) <= cap;
                over |= !ok;
                if ok {
                    total += l;
                }
                p.sh.enabled.store(ok, Ordering::Release);
            }
        }
        // 使っているかが変わると「強いリセットがある」（3.7）も変わりうる：処理スレッドを起こして、鳴っていない間も共有メモリへ書き直させる
        vst3_host::wake_rt();
        total
    }

    fn latency(&self) -> u32 {
        if let Some((l, _)) = self.test_chain {
            return l;
        }
        // 上限で外す前に呼ばれても、あふれて小さく戻らない
        self.entries
            .iter()
            .filter_map(|e| match e {
                Entry::Loaded { p, .. } if p.sh.enabled.load(Ordering::Acquire) => Some(p.sh.latency.load(Ordering::Acquire)),
                _ => None,
            })
            .fold(0u32, |a, l| a.saturating_add(l))
    }

    fn reports(&self) -> Vec<PluginReport> {
        self.entries.iter().map(Entry::report).collect()
    }

    fn chain_reply(&mut self, id: u64) -> FromChild {
        let latency = self.apply_limits();
        FromChild::Chain { id, latency, plugins: self.reports() }
    }

    /// 1つを読む（読めなければ「見つかりません」などで並びに残す）
    fn load_one(&mut self, spec: PluginSpec) -> Entry {
        // 読み込みの間（1つ 30 秒まで）は、ほかのプラグインの動かし直し（L の変更など）を止めずに待たせる。先に止めて
        // あったものは、読み始める前に済ませる（無音のまま読み込みを待たせない）
        let _loading = vst3_host::Loading::begin();
        self.finish_restarts();
        self.next_key += 1;
        let key = self.next_key;
        let pos = self.entries.len();
        match Plugin::load(&spec, self.rate, key, &self.host, &mut self.modules) {
            Ok(p) => {
                self.out.log(LogLevel::Info, &format!("output {} #{pos}: loaded {} (latency {})", self.slot, p.cid, p.sh.latency.load(Ordering::Acquire)));
                Entry::Loaded { p: Box::new(p), uid: spec.uid }
            }
            Err((status, meta)) => {
                let cid = if wire::cid_ok(&spec.cid) { spec.cid.as_str() } else { "?" };
                self.out.log(LogLevel::Warn, &format!("output {} #{pos}: could not load {cid} ({status:?})", self.slot));
                Entry::Missing { spec, status, meta }
            }
        }
    }

    fn state_of(&self, index: usize) -> Option<SavedState> {
        let e = self.entries.get(index)?;
        let (cid, state, uid) = match e {
            Entry::Loaded { p, uid, .. } => (p.cid.clone(), p.state()?, *uid),
            Entry::Missing { spec, .. } => (spec.cid.to_ascii_uppercase(), spec.state.clone()?, spec.uid),
        };
        Some(SavedState { index: index as u32, cid, state, uid })
    }

    /// 状態の知らせ（1行に1つ）
    fn send_state(&self, index: usize) {
        match self.state_of(index) {
            Some(st) => self.out.send(&FromChild::StateChanged { id: self.out.next_id(), states: vec![st] }),
            None => {
                if matches!(self.entries.get(index), Some(Entry::Loaded { .. })) {
                    self.out.log(LogLevel::Warn, &format!("output {} #{index}: the state could not be taken (too large?)", self.slot));
                }
            }
        }
    }

    fn request(&mut self, id: u64, req: Request) {
        if let Some(f) = self.feed.as_mut() {
            f.collect();
        }
        let bad = |id| FromChild::Failed { id, reason: FailReason::Invalid };
        let reply = match req {
            Request::SetRate { rate } => {
                if rate == 0 || rate > MAX_RATE {
                    bad(id)
                } else {
                    // 各プラグインを setupProcessing し直す（処理スレッドを待たせない動かし直し。3.11）。済んだら返す
                    self.rate = rate;
                    let mut any = false;
                    for e in self.entries.iter_mut() {
                        if let Some(p) = e.plugin() {
                            p.request_rate(rate);
                            any = true;
                        }
                    }
                    if any {
                        self.pending_rate.push(id);
                        return;
                    }
                    let latency = self.apply_limits();
                    FromChild::Latency { id, latency: if self.test_chain.is_some() { self.latency() } else { latency } }
                }
            }
            Request::Latency => FromChild::Latency { id, latency: self.latency() },
            Request::Status => FromChild::Status {
                id,
                rate: self.rate,
                chain: self.test_chain.map(|(_, n)| n).unwrap_or(self.entries.len() as u32),
                processed: self.stats.processed.load(Ordering::Relaxed),
                returned: self.stats.returned.load(Ordering::Relaxed),
                dropped: self.stats.dropped.load(Ordering::Relaxed),
            },
            Request::SaveAndQuit => {
                // 各プラグインの状態を1つずつ返す。窓を閉じてプラグインを止めるのは、回しを抜けて処理スレッドを止めたあと
                // （serve）。ここで窓を閉じないのは、プラグインのダイアログの回しの中（そのプラグインのコードの途中）で
                // 届くことがあるため。`PostQuitMessage` はダイアログの回しも終わらせる
                for i in 0..self.entries.len() {
                    self.send_state(i);
                }
                self.out.send(&FromChild::Saved { id, states: Vec::new() });
                unsafe { PostQuitMessage(0) };
                return;
            }
            Request::LoadChain { plugins } => {
                if plugins.len() > CHAIN_MAX {
                    FromChild::Failed { id, reason: FailReason::Full }
                } else {
                    let old = std::mem::take(&mut self.entries);
                    let swapped = self.rebuild();
                    self.retire(old, swapped);
                    for spec in plugins {
                        let e = self.load_one(spec);
                        self.entries.push(e);
                    }
                    self.apply_limits();
                    self.rebuild();
                    self.chain_reply(id)
                }
            }
            Request::Add { plugin } => {
                if self.entries.len() >= CHAIN_MAX {
                    FromChild::Failed { id, reason: FailReason::Full }
                } else {
                    let e = self.load_one(plugin);
                    match e {
                        Entry::Missing { .. } => FromChild::Rejected { id, plugin: e.report() },
                        Entry::Loaded { .. } => {
                            self.entries.push(e);
                            self.apply_limits();
                            let fits = matches!(self.entries.last_mut().and_then(|e| e.plugin()), Some(p) if p.sh.enabled.load(Ordering::Acquire));
                            if fits {
                                self.rebuild();
                                self.chain_reply(id)
                            } else {
                                // 足さない（合計が 0.5 秒を超える。まだ鎖に入れていないので、そのまま止める）
                                let e = self.entries.pop().expect("just pushed");
                                self.apply_limits();
                                let rep = e.report();
                                drop(e);
                                FromChild::Rejected { id, plugin: rep }
                            }
                        }
                    }
                }
            }
            Request::Remove { index } => {
                let i = index as usize;
                if i >= self.entries.len() {
                    bad(id)
                } else {
                    let gone = self.entries.remove(i);
                    self.apply_limits();
                    let swapped = self.rebuild();
                    self.retire(vec![gone], swapped);
                    self.chain_reply(id)
                }
            }
            Request::Move { from, to } => {
                let (f, t) = (from as usize, to as usize);
                if f >= self.entries.len() || t >= self.entries.len() {
                    bad(id)
                } else {
                    let e = self.entries.remove(f);
                    self.entries.insert(t, e);
                    self.apply_limits();
                    self.rebuild();
                    self.chain_reply(id)
                }
            }
            Request::SetBypass { index, on } => match self.entries.get_mut(index as usize) {
                Some(Entry::Loaded { p, .. }) => {
                    p.set_bypass(on);
                    FromChild::Done { id }
                }
                Some(Entry::Missing { spec, .. }) => {
                    spec.bypass = on;
                    FromChild::Done { id }
                }
                None => bad(id),
            },
            Request::SetStrongReset { index, on } => match self.entries.get_mut(index as usize) {
                Some(Entry::Loaded { p, .. }) => {
                    p.sh.strong_reset.store(on, Ordering::Release);
                    // 処理スレッドが、並びに強いリセットがあるかを共有メモリへ書き直す（3.7。鳴っていない間も）
                    vst3_host::wake_rt();
                    FromChild::Done { id }
                }
                Some(Entry::Missing { spec, .. }) => {
                    spec.strong_reset = on;
                    FromChild::Done { id }
                }
                None => bad(id),
            },
            Request::OpenEditor { index, title, near } => match self.entries.get_mut(index as usize) {
                Some(Entry::Loaded { p, .. }) => {
                    if p.open_editor(&wire::clean_name(&title), near) {
                        FromChild::Done { id }
                    } else {
                        FromChild::Failed { id, reason: FailReason::NoEditor }
                    }
                }
                Some(Entry::Missing { .. }) => FromChild::Failed { id, reason: FailReason::NotLoaded },
                None => bad(id),
            },
            Request::CloseEditor { index } => match self.entries.get_mut(index as usize) {
                Some(Entry::Loaded { p, .. }) => {
                    if p.close_editor() {
                        self.send_state(index as usize);
                    }
                    FromChild::Done { id }
                }
                Some(Entry::Missing { .. }) => FromChild::Done { id },
                None => bad(id),
            },
            Request::Scan { path } => match vst3_host::scan_module(std::path::Path::new(&path)) {
                Ok(classes) => FromChild::Classes { id, status: None, classes },
                Err(st) => FromChild::Classes { id, status: Some(st), classes: Vec::new() },
            },
            Request::GetState { index } => match self.state_of(index as usize) {
                Some(st) => FromChild::States { id, states: vec![st] },
                None if (index as usize) < self.entries.len() => FromChild::States { id, states: Vec::new() },
                None => bad(id),
            },
            #[cfg(any(test, feature = "test-support"))]
            Request::TestSetParam { index, param, value } => match self.entries.get_mut(index as usize) {
                Some(Entry::Loaded { p, .. }) if value.is_finite() => {
                    p.set_param(param, value.clamp(0.0, 1.0));
                    FromChild::Done { id }
                }
                Some(_) => FromChild::Failed { id, reason: FailReason::NotLoaded },
                None => bad(id),
            },
            #[cfg(any(test, feature = "test-support"))]
            Request::TestEffect { latency, echo_frames, echo_gain } => {
                if latency > MAX_RATE / 2 || echo_frames > MAX_RATE || !echo_gain.is_finite() {
                    bad(id)
                } else {
                    let chain = Chain::new(vec![Box::new(super::chain::TestEcho::new(latency, echo_frames, echo_gain))]);
                    if self.give(chain) {
                        self.test_chain = Some((latency, 1));
                        FromChild::Latency { id, latency }
                    } else {
                        FromChild::Failed { id, reason: FailReason::Busy }
                    }
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            Request::TestHang => {
                self.stats.hang.store(true, Ordering::Release);
                FromChild::Done { id }
            }
            #[cfg(any(test, feature = "test-support"))]
            Request::TestCorrupt { what } => {
                let v = match what {
                    wire::Corrupt::BackFrames => 1,
                    wire::Corrupt::BackPosition => 2,
                };
                self.stats.corrupt.store(v, Ordering::Release);
                FromChild::Done { id }
            }
            #[cfg(any(test, feature = "test-support"))]
            Request::TestCrash => {
                unsafe {
                    let _ = windows::Win32::System::Threading::TerminateProcess(GetCurrentProcess(), 70);
                }
                return;
            }
        };
        self.out.send(&reply);
    }

    /// 止めてある動かし直しを済ませる（L が変わっていたら知らせの時刻を立てる）
    fn finish_restarts(&mut self) {
        let mut changed = false;
        for e in self.entries.iter_mut() {
            if let Some(p) = e.plugin() {
                changed |= p.finish_restart().unwrap_or(false);
            }
        }
        if changed {
            self.notice_at.get_or_insert_with(Instant::now);
        }
    }

    /// 見直し：動かし直しの残り・レートの設定の返事・L の知らせ・状態の保存・プラグインから来た値・ログ
    fn service(&mut self) {
        vst3_host::restart_seen();
        let mut chain_changed = false;
        let mut restarting = false;
        for e in self.entries.iter_mut() {
            if let Some(p) = e.plugin() {
                if let Some(changed) = p.finish_restart() {
                    chain_changed |= changed;
                }
                restarting |= p.sh.restart_pending();
            }
        }
        // プラグインの側でバイパスが変わった（画面・プラグインが自分で値を変えた）：並びの知らせで本体へ送る（3.8。B9）。
        // 報告の `bypass` は送るときの今の値なので、100ms の間に何度変わっても最後の値が届く
        for e in self.entries.iter_mut() {
            if let Some(p) = e.plugin() {
                chain_changed |= p.take_bypass_change();
            }
        }
        if chain_changed {
            self.notice_at.get_or_insert_with(Instant::now);
        }
        // レートの設定：全部のプラグインが新しいレートで動き直したら返す
        if !self.pending_rate.is_empty() {
            let rate = self.rate;
            let done = self.entries.iter_mut().filter_map(|e| e.plugin()).all(|p| p.rate == rate && !p.sh.restart_pending());
            if done {
                let latency = self.apply_limits();
                for id in std::mem::take(&mut self.pending_rate) {
                    self.out.send(&FromChild::Latency { id, latency });
                }
            }
        }
        // 並びの知らせ（L が変わった・バイパスが変わった。100ms まとめる。動かし直しの途中なら、済むまで待つ）
        if let Some(t) = self.notice_at {
            if t.elapsed() >= LATENCY_NOTICE_DELAY && !restarting {
                self.notice_at = None;
                let latency = self.apply_limits();
                self.out.log(LogLevel::Info, &format!("output {}: plugin chain changed (latency {latency})", self.slot));
                self.out.send(&FromChild::ChainChanged { id: self.out.next_id(), latency, plugins: self.reports() });
            }
        }
        // 状態：つまみの動きが 2 秒無くなったら送る（5.3）
        let now = crate::audio::sync::qpc_now_ns();
        let idle = STATE_IDLE_SAVE.as_nanos() as u64;
        let dirty: Vec<usize> = (0..self.entries.len())
            .filter(|&i| matches!(&self.entries[i], Entry::Loaded { p, .. } if p.sh.take_dirty_if_idle(now, idle)))
            .collect();
        for i in dirty {
            self.send_state(i);
        }
        for e in self.entries.iter_mut() {
            if let Some(p) = e.plugin() {
                p.forward_outputs();
            }
        }
        let f = vst3_host::STRONG_FALLBACKS.load(Ordering::Relaxed);
        if f > self.fallbacks_logged {
            self.out.log(
                LogLevel::Info,
                &format!("output {}: a strong reset fell back to a soft cut while loading ({} time(s))", self.slot, f - self.fallbacks_logged),
            );
            self.fallbacks_logged = f;
        }
    }

    /// プラグインの窓の × ：画面を外して窓を壊し、状態を送る（5.3）
    fn editor_closed(&mut self, key: u64) {
        let Some(i) = self.entries.iter().position(|e| matches!(e, Entry::Loaded { p, .. } if p.key == key)) else { return };
        if let Some(p) = self.entries[i].plugin() {
            if p.close_editor() {
                self.out.send(&FromChild::EditorClosed { id: self.out.next_id(), index: i as u32 });
                self.send_state(i);
            }
        }
    }
}

impl Drop for UiState {
    /// 終わり：鎖（処理スレッドが持っていた分も含む）を先に落としてから、プラグインを止める（DLL を外す前に、
    /// プラグインへの参照を全部手放すため）
    fn drop(&mut self) {
        self.feed = None;
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の「main の分かれ目」と「子の UI スレッドへの渡し方」（子を立てない所）。
    //! 本物の子を立てる確かめは結合テスト（`tests\plugin_host.rs`）
    use super::*;
    use crate::plugins::shm::HostShared;
    use std::rc::Rc;
    use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, PM_REMOVE};

    fn args(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    /// 最初の引数がちょうど `--pl-plugin-host` のときだけ子になる。ハンドルが合わなければ 2 で終わる
    #[test]
    fn only_the_exact_first_argument_makes_a_child() {
        for v in [
            &["pl.exe"][..],
            &["pl.exe", "--safe-mode"],
            &["pl.exe", "x", "--pl-plugin-host"],
            &["pl.exe", "--pl-plugin-host=1"],
            &["pl.exe", "--PL-PLUGIN-HOST"],
            &["pl.exe", " --pl-plugin-host"],
        ] {
            assert_eq!(entry(args(v)), None, "{v:?}");
        }
        // 確かめに外れる（何も起こさずに 2）
        for v in [
            &["pl.exe", "--pl-plugin-host"][..],
            &["pl.exe", "--pl-plugin-host", "--slot", "0"],
            &["pl.exe", "--pl-plugin-host", "--slot", "0", "--shm", "1", "--fwd", "1", "--back", "1", "--ctl-in", "1", "--ctl-out", "1", "--x", "1"],
            &["pl.exe", "--pl-plugin-host", "--slot", "9", "--shm", "4", "--fwd", "4", "--back", "4", "--ctl-in", "4", "--ctl-out", "4"],
            &["pl.exe", "--pl-plugin-host", "--slot", "0", "--shm", "268435452", "--fwd", "268435448", "--back", "268435444", "--ctl-in", "268435440", "--ctl-out", "268435436"],
        ] {
            assert_eq!(entry(args(v)), Some(2), "{v:?}");
        }
    }

    #[test]
    fn arguments_are_strict() {
        let ok = args(&["--slot", "1", "--shm", "10", "--fwd", "20", "--back", "30", "--ctl-in", "40", "--ctl-out", "50"]);
        assert_eq!(parse_args(ok.into_iter()), Some(Args { slot: 1, shm: 10, fwd: 20, back: 30, ctl_in: 40, ctl_out: 50 }));
        let dup = args(&["--slot", "1", "--slot", "1", "--shm", "10", "--fwd", "20", "--back", "30", "--ctl-in", "40", "--ctl-out", "50"]);
        assert_eq!(parse_args(dup.into_iter()), None);
        let neg = args(&["--slot", "-1", "--shm", "10", "--fwd", "20", "--back", "30", "--ctl-in", "40", "--ctl-out", "50"]);
        assert_eq!(parse_args(neg.into_iter()), None);
        let zero = args(&["--slot", "0", "--shm", "0", "--fwd", "20", "--back", "30", "--ctl-in", "40", "--ctl-out", "50"]);
        assert_eq!(parse_args(zero.into_iter()), None);
    }

    /// 本物の共有メモリでも、印が合わない・合図やパイプでないハンドルなら外れる
    #[test]
    fn real_handles_of_the_wrong_kind_are_refused() {
        let shared = HostShared::create(48_000).unwrap();
        let [map, fwd, back] = shared.child_handles();
        // 共有メモリは本物・パイプの代わりに合図を渡す
        let a = Args { slot: 0, shm: map.value(), fwd: fwd.value(), back: back.value(), ctl_in: fwd.value(), ctl_out: back.value() };
        assert!(check(&a).is_none());
        // 共有メモリの代わりに合図
        let a = Args { shm: fwd.value(), ..a };
        assert!(check(&a).is_none());
    }

    /// 隠し窓を作り、待ち行列と扱い方を入れる（テストのスレッドで）
    fn test_ui() -> (HWND, Arc<CtlQueue>, Rc<RefCell<Vec<u64>>>) {
        let hwnd = create_window().expect("message window");
        let q = Arc::new(CtlQueue::new(hwnd));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s2 = seen.clone();
        install(
            q.clone(),
            Box::new(move |ev| {
                if let UiEvent::Incoming(Incoming::Msg(m)) = ev {
                    s2.borrow_mut().push(m.id);
                }
            }),
        );
        NOTICES.with(|n| n.set(0));
        (hwnd, q, seen)
    }

    /// 回しを1回ぶん（来ているメッセージを全部配る）
    fn pump_once() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }

    fn pump_until(cond: impl Fn() -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !cond() {
            assert!(std::time::Instant::now() < end, "timed out");
            pump_once();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn msg(id: u64) -> Incoming {
        Incoming::Msg(ToChild { id, req: Request::Status })
    }

    /// 制御の文が隠し窓へのメッセージで届く（別のスレッドから）。知らせは積み上がらない
    #[test]
    fn control_arrives_through_the_window_without_piling_up_notices() {
        let (_hwnd, q, seen) = test_ui();
        let q2 = q.clone();
        std::thread::spawn(move || {
            for id in 1..=100 {
                q2.push(msg(id));
            }
        })
        .join()
        .unwrap();
        pump_until(|| seen.borrow().len() == 100);
        assert_eq!(*seen.borrow(), (1..=100).collect::<Vec<_>>());
        assert_eq!(NOTICES.with(|n| n.get()), 1, "notices piled up");
    }

    /// 子が自分からプラグインを呼んでいる最中に届いた文は、戻ってから処理する。
    /// そうでない回し（プラグインが自分の窓から開いたダイアログの回し）の中では、届いた文を処理する
    #[test]
    fn nested_calls_defer_and_foreign_modal_loops_deliver() {
        let (_hwnd, q, seen) = test_ui();
        plugin_call(|| {
            q.push(msg(1));
            // モーダルの回しの代わり（プラグインの呼び出しの中で回る）
            for _ in 0..20 {
                pump_once();
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(seen.borrow().is_empty(), "handled inside a plugin call");
        });
        pump_until(|| seen.borrow().len() == 1);
        // 子の呼び出しの外の回し（ダイアログの回しと同じく、窓宛てのメッセージを配る）では届く
        q.push(msg(2));
        let mut nested = MSG::default();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while seen.borrow().len() < 2 && std::time::Instant::now() < end {
            unsafe {
                if PeekMessageW(&mut nested, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&nested);
                }
            }
        }
        assert_eq!(*seen.borrow(), vec![1, 2]);
    }

    /// プラグインの窓の処理の中（ダイアログの回し）では、プラグインを壊す頼みとその後ろの文を後回しにし、
    /// 窓の処理から戻ったら順に処理する。壊さない頼みはその場で処理する
    #[test]
    fn destroying_requests_wait_for_the_plugin_window_to_return() {
        let (_hwnd, q, seen) = test_ui();
        IN_WINDOW.with(|n| n.set(1));
        q.push(msg(1));
        q.push(Incoming::Msg(ToChild { id: 2, req: Request::Remove { index: 0 } }));
        q.push(msg(3));
        for _ in 0..20 {
            pump_once();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(*seen.borrow(), vec![1], "a plugin may be removed while its window code is on the stack");
        IN_WINDOW.with(|n| n.set(0));
        resume();
        pump_until(|| seen.borrow().len() == 3);
        assert_eq!(*seen.borrow(), vec![1, 2, 3]);
        // 窓の × も同じ
        IN_WINDOW.with(|n| n.set(1));
        dispatch(Some(UiEvent::EditorClose(7)));
        assert!(PENDING.with(|p| matches!(p.borrow().front(), Some(UiEvent::EditorClose(7)))));
        IN_WINDOW.with(|n| n.set(0));
        resume();
        assert!(PENDING.with(|p| p.borrow().is_empty()));
    }
}
