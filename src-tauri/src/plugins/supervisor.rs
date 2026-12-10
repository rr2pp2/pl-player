//! 本体の側：子を立てる・ジョブ・書き役／読み役・見張り（プラグインの仕様 3.2・3.3・3.9）。
//!
//! - 子は本体と同じ exe を `--pl-plugin-host` で立てる。`CreateProcessW` を直接呼び、継ぐハンドルを
//!   `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` で6つに絞る（共有メモリ・行きの合図・帰りの合図・制御の行きのパイプの読む側・
//!   帰りのパイプの書く側・`NUL`）。子の標準入出力は `NUL`。制御は専用のパイプだけ（3.2）
//! - 止めた状態（`CREATE_SUSPENDED`）で作り、ジョブ（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）に入れてから動かす。
//!   本体が消えるとジョブが閉じ、子も消える。ジョブは `Supervisor` と立てた子（`Child` とその見張り）が一緒に持つので、
//!   `Supervisor` を先に落としても、生きている子は止まらない（両方が落ちたら閉じる）
//! - 継がせる印は子を立てる間だけ立て、`CreateProcessW` の直後に6つとも下ろす
//! - 子ごとに書き役・読み役・見張りのスレッドを持つ。**司令塔と音声スレッドは、パイプの読み書きで待たない**
//!   （頼みは待ち行列に入れるだけ。返事は受け取り口に届く）
//! - 落ちた：帰りのパイプの終わりを見たら、プロセスのハンドルで終わったことを確かめる。
//!   固まった：子がまだ処理していないいちばん古いブロックが 2 秒たっても進まない（送ったブロックが無い間は数えない）。
//!   どちらも子の受け渡しに「止まった」を立てる（音声スレッドが外して素通りで入り直す）
//! - 返事が上限を過ぎても子は止めない（その頼みだけ失敗にし、「応答していません」を立てる。遅れていた返事が届いたら下ろす）
//! - 子のログは帰りのパイプで受けて、本体のログ（`tracing`）へ書く。1 秒あたりの行数に上限がある（超えた分はまとめて1行）
//! - 受け渡し（`Child::link`）は、子の用意ができてから（`Ready` のあと）だけ作れる（作る前に送ると、子の起動が遅いときに
//!   固まったと誤る）
//! - 見張りが前に見てから 1 秒より空いたら（PC のスリープ明けなど）、固まった・無音の数えを始め直す
//!
//! 4段目：司令塔（`playback::plugin_control`）は `Child::send` で頼み、返事を知らせの通り道（`ChildEvent::Replied`）で
//! 子が書いた順に受ける。3.12 の用意の待ちと、その間の時間切れを「止まりました」にするのは司令塔

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::io::{self, BufReader, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, ResumeThread,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
    EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

use super::limits::{
    latency_ok, HANG_AFTER, LINE_MAX, LOAD_REPLY_TIMEOUT, READ_DRAIN_WAIT, LOG_LINES_PER_SEC, RATE_REPLY_TIMEOUT, READ_BUF_KEEP, REPLY_TIMEOUT,
    RESTART_SILENT_STOP, RESTART_SILENT_WARN, STOP_GRACE, WATCH_INTERVAL_MS, WATCH_RESET,
};
use super::shm::HostShared;
use super::win::Owned;
use super::wire::{self, FailReason, FromChild, Line, PluginReport, Request, SavedState, ToChild};
use crate::audio::plugin_link::PluginLink;
use crate::audio::sync::qpc_now_ns;

/// 子の始めの引数（main の分かれ目。3.2）
pub const HOST_ARG: &str = "--pl-plugin-host";
/// 子が、受け取ったハンドルが合わなくて何もせず終わるときの終了コード（B10）
pub const EXIT_BAD_HANDLES: i32 = 2;

/// 子が止まった理由
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// ふつうに止めた（保存して終わる）
    Exited,
    /// 落ちた（帰りのパイプが閉じ、プロセスが終わっていた）
    Crashed,
    /// 固まった（送ったいちばん古いブロックが 2 秒返らない）
    Hung,
    /// 動かし直しで無音が続いた（A37 の答え待ちの暫定で 10 秒）
    Stalled,
    /// 約束を破った（共有メモリの位置が合わない・制御の行が長すぎる・パイプだけ閉じた）
    Broken,
    /// 本体が止めた（`Child` を落とした・止めるのに 3 秒を過ぎた）
    Killed,
}

impl StopReason {
    fn code(self) -> u8 {
        self as u8 + 1
    }
    fn from_code(c: u8) -> Option<Self> {
        [Self::Exited, Self::Crashed, Self::Hung, Self::Stalled, Self::Broken, Self::Killed].get((c as usize).checked_sub(1)?).copied()
    }
}

/// 子の様子の知らせ（4段目で司令塔が受ける）
#[derive(Debug, Clone, PartialEq)]
pub enum ChildEvent {
    /// 用意ができた
    Ready,
    /// 「応答していません」が立った・下りた（3.9）
    NotResponding(bool),
    /// 止まった（1回だけ）
    Stopped { reason: StopReason, exit_code: Option<u32>, ran_for: Duration },
    /// 並びが子の側で変わった（プラグインの L が変わった 3.10・プラグインの側でバイパスが変わった 3.8）。`latency` は上限を
    /// 確かめてある
    ChainChanged { latency: u32, plugins: Vec<PluginReport> },
    /// プラグインの状態が変わった（つまみの動きが止んだ・窓を閉じた。5.3）。1つずつ届く
    States(Vec<SavedState>),
    /// プラグインの窓が閉じた（並びの位置）
    EditorClosed(u32),
    /// 4段目：`Child::send` で頼んだものの返事（上限を過ぎた・止まったときも1回）。知らせと同じ通り道で、
    /// 子が書いた順に届く（返事の L と知らせ `ChainChanged` の L の前後を、受け手が取り違えないため）
    Replied { id: u64, reply: Reply },
}

/// 頼みの失敗
#[derive(Debug, Clone, PartialEq)]
pub enum ReqError {
    /// 返事が上限を過ぎた（子は止めない）
    Timeout,
    /// 子が止まった
    Stopped,
    /// 子ができなかった
    Failed(FailReason),
    /// L が上限（出力のレートの 0.5 秒）を超えた（3.6・3.14）
    LatencyTooLarge(u32),
}

/// 頼みの返事
pub type Reply = Result<FromChild, ReqError>;

/// 受け渡しを作れない
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// 子の用意がまだ（`ChildEvent::Ready` のあとに作る）
    NotReady,
    /// 子が止まった
    Stopped,
}

/// ふつうに止めた結果
#[derive(Debug, Clone, PartialEq)]
pub struct StopOutcome {
    pub reason: StopReason,
    pub exit_code: Option<u32>,
    /// 子が返した各プラグインの状態（並びの位置ごとに最後に届いたもの。位置の順）
    pub states: Vec<SavedState>,
}

/// 子を立てる役。ジョブを1つ持つ。ジョブは立てた子（`Child` と見張り）も持つので、ここを先に落としても生きている子は
/// 止まらない。最後の持ち主が落ちるとジョブが閉じ、残っている子は消える
pub struct Supervisor {
    job: Arc<Owned>,
    exe: PathBuf,
}

impl Supervisor {
    /// 自分の exe を子として立てる
    pub fn new() -> io::Result<Self> {
        Self::with_exe(std::env::current_exe()?)
    }

    /// 子として立てる exe を決める（結合テストは、組んだ本体の exe を渡す）
    pub fn with_exe(exe: PathBuf) -> io::Result<Self> {
        let job = new_job()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(io_err)?;
        Ok(Self { job: Arc::new(job), exe })
    }

    /// 出力の枠 `slot` の子を立てる（出力のレート `rate`）。待たない（用意ができたら `ChildEvent::Ready`）
    pub fn spawn(&self, slot: usize, rate: u32) -> io::Result<Child> {
        let shared = HostShared::create(rate).map_err(io_err)?;
        let (ctl_in_r, ctl_in_w) = pipe()?;
        let (ctl_out_r, ctl_out_w) = pipe()?;
        let nul = open_nul()?;
        let [map, fwd, back] = shared.child_handles();
        let cmdline = format!(
            "\"{}\" {HOST_ARG} --slot {slot} --shm {} --fwd {} --back {} --ctl-in {} --ctl-out {}",
            self.exe.display(),
            map.value(),
            fwd.value(),
            back.value(),
            ctl_in_r.value(),
            ctl_out_w.value()
        );
        let inherit = [map, fwd, back, &ctl_in_r, &ctl_out_w, &nul];
        // 継がせる印は、子を立てる間だけ立てる（本体のほかの所が別の処理を立てたときに紛れ込まないため）。
        // `CreateProcessW` の直後に6つとも下ろす（下ろす前に落とす端も、落とすまでの間に紛れ込みうるので）
        let mut marked = Ok(());
        for h in inherit {
            if marked.is_ok() {
                marked = h.set_inherit(true);
            }
        }
        let created = marked.map_err(io_err).and_then(|_| create_suspended(&self.exe, &cmdline, &inherit, &nul));
        for h in inherit {
            let _ = h.set_inherit(false);
        }
        let pi = created?;
        let process = Owned::new(pi.hProcess).ok_or_else(io::Error::last_os_error)?;
        let thread = Owned::new(pi.hThread);
        if let Err(e) = unsafe { AssignProcessToJobObject(self.job.raw(), process.raw()) } {
            unsafe {
                let _ = TerminateProcess(process.raw(), 1);
            }
            return Err(io_err(e));
        }
        if let Some(t) = thread.as_ref() {
            unsafe { ResumeThread(t.raw()) };
        }
        drop(thread);
        // 子へ渡した端は本体の側では閉じる（閉じないと、子が落ちても帰りのパイプの終わりが来ない）
        drop((ctl_in_r, ctl_out_w, nul));

        let (ev_tx, ev_rx) = unbounded();
        let inner = Arc::new(Inner {
            slot,
            pid: pi.dwProcessId,
            process,
            _job: self.job.clone(),
            started: Instant::now(),
            shared,
            pending: Mutex::new(Pending::default()),
            log_gate: Mutex::new(LogGate::new(Instant::now())),
            next_id: AtomicU64::new(0),
            finished: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            kill_reason: AtomicU8::new(0),
            ready: AtomicBool::new(false),
            not_responding: AtomicBool::new(false),
            silent_warn: AtomicBool::new(false),
            ev_tx,
            saved: Mutex::new(None),
            read_done: AtomicBool::new(false),
        });
        let (ctl_tx, ctl_rx) = unbounded::<Vec<u8>>();
        let out = ctl_in_w.into_file();
        std::thread::Builder::new().name(format!("pl-plugin-write-{slot}")).spawn(move || writer(ctl_rx, out))?;
        let inp = ctl_out_r.into_file();
        let i2 = inner.clone();
        std::thread::Builder::new().name(format!("pl-plugin-read-{slot}")).spawn(move || reader(i2, inp))?;
        let i3 = inner.clone();
        std::thread::Builder::new().name(format!("pl-plugin-watch-{slot}")).spawn(move || watch(i3))?;
        tracing::info!("plugin host for output {slot} started (pid {})", pi.dwProcessId);
        Ok(Child { inner, ctl: Some(ctl_tx), events: ev_rx })
    }
}

/// 名前の無いジョブを作る（制限はまだ付けない）
fn new_job() -> io::Result<Owned> {
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(io_err)?;
    Owned::new(job).ok_or_else(io::Error::last_os_error)
}

fn io_err(e: windows::core::Error) -> io::Error {
    io::Error::other(e.message())
}

fn pipe() -> io::Result<(Owned, Owned)> {
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe { CreatePipe(&mut r, &mut w, None, 0) }.map_err(io_err)?;
    match (Owned::new(r), Owned::new(w)) {
        (Some(r), Some(w)) => Ok((r, w)),
        _ => Err(io::Error::other("CreatePipe returned an invalid handle")),
    }
}

fn open_nul() -> io::Result<Owned> {
    let h = unsafe {
        CreateFileW(
            w!("NUL"),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(io_err)?;
    Owned::new(h).ok_or_else(io::Error::last_os_error)
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// 子を止めた状態で作る。継ぐハンドルは `inherit` だけ。標準入出力は `nul`
fn create_suspended(exe: &Path, cmdline: &str, inherit: &[&Owned; 6], nul: &Owned) -> io::Result<PROCESS_INFORMATION> {
    let handles: [HANDLE; 6] = std::array::from_fn(|i| inherit[i].raw());
    let mut size = 0usize;
    // 1回目は大きさを聞くだけ（失敗が返るのが決まり）
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
    let mut buf = vec![0u8; size.max(64)];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr() as *mut core::ffi::c_void);
    unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &mut size) }.map_err(io_err)?;
    let result = (|| -> io::Result<PROCESS_INFORMATION> {
        unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(handles.as_ptr() as *const core::ffi::c_void),
                std::mem::size_of_val(&handles),
                None,
                None,
            )
        }
        .map_err(io_err)?;
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = nul.raw();
        si.StartupInfo.hStdOutput = nul.raw();
        si.StartupInfo.hStdError = nul.raw();
        si.lpAttributeList = list;
        let app = wide(exe.as_os_str());
        let mut cmd = wide(OsStr::new(cmdline));
        let mut pi = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                PCWSTR(app.as_ptr()),
                Some(PWSTR(cmd.as_mut_ptr())),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW,
                None,
                PCWSTR::null(),
                &si.StartupInfo,
                &mut pi,
            )
        }
        .map_err(io_err)?;
        Ok(pi)
    })();
    unsafe { DeleteProcThreadAttributeList(list) };
    result
}

/// 返事を待っている頼み
struct Waiter {
    deadline: Instant,
    tx: Sender<Reply>,
}

#[derive(Default)]
struct Pending {
    waiting: HashMap<u64, Waiter>,
    /// `Child::send` で頼んだ番号（返事を知らせの通り道 `ChildEvent::Replied` にも送る）
    ordered: std::collections::HashSet<u64>,
    /// 上限を過ぎて失敗にした頼みの番号（返事が遅れて届いたら「応答していません」を下ろす。古いものから 64 まで）
    overdue: VecDeque<u64>,
}

const OVERDUE_KEEP: usize = 64;

/// 子のログの行の頻度の上限（1 秒ごとの窓で数える）
struct LogGate {
    start: Instant,
    shown: u32,
    dropped: u64,
}

impl LogGate {
    fn new(now: Instant) -> Self {
        Self { start: now, shown: 0, dropped: 0 }
    }

    /// 窓が替わっていれば数を0に戻し、前の窓で捨てた数を返す
    fn roll(&mut self, now: Instant) -> u64 {
        if now.saturating_duration_since(self.start) < Duration::from_secs(1) {
            return 0;
        }
        self.start = now;
        self.shown = 0;
        std::mem::take(&mut self.dropped)
    }

    /// 1行を出してよいか（出せなければ数える）と、前の窓で捨てた数
    fn admit(&mut self, now: Instant) -> (bool, u64) {
        let flushed = self.roll(now);
        if self.shown < LOG_LINES_PER_SEC {
            self.shown += 1;
            (true, flushed)
        } else {
            self.dropped += 1;
            (false, flushed)
        }
    }
}

/// 見張りの時計（QPC ns）。前に見てから `WATCH_RESET` より空いたら（PC のスリープ明けなど）、そこから数え直す。
/// 空いた間は本体も子も動いていないので、「送ってから 2 秒」を数えると、子の処理スレッドが動き直す前に誤って止めうる
struct WatchClock {
    last: u64,
    /// 数え直した時刻（これより前に送ったものも、ここから数える）
    base: u64,
}

impl WatchClock {
    fn new(now: u64) -> Self {
        Self { last: now, base: 0 }
    }

    /// 見るたびに呼ぶ。空いていたら数え直して true
    fn tick(&mut self, now: u64) -> bool {
        let jumped = now.saturating_sub(self.last) > WATCH_RESET.as_nanos() as u64;
        if jumped {
            self.base = now;
        }
        self.last = now;
        jumped
    }

    /// `since` からの長さ（数え直したあとは、数え直した時刻から）
    fn age(&self, now: u64, since: u64) -> u64 {
        now.saturating_sub(since.max(self.base))
    }
}

struct Inner {
    slot: usize,
    pid: u32,
    process: Owned,
    /// ジョブ（`Supervisor` と一緒に持つ。子が生きている間は閉じない）
    _job: Arc<Owned>,
    started: Instant,
    shared: Arc<HostShared>,
    pending: Mutex<Pending>,
    log_gate: Mutex<LogGate>,
    next_id: AtomicU64,
    finished: AtomicBool,
    stopping: AtomicBool,
    /// 本体が止めるときの理由（止める前に書く。読み役が先にパイプの終わりを見ても、この理由で終える）
    kill_reason: AtomicU8,
    ready: AtomicBool,
    not_responding: AtomicBool,
    silent_warn: AtomicBool,
    ev_tx: Sender<ChildEvent>,
    saved: Mutex<Option<Vec<SavedState>>>,
    /// 読み役が終わった（パイプの終わりまで読んだ）。止めるとき、最後の状態の行を読み終えてから取るため
    read_done: AtomicBool,
}

impl Inner {
    fn process_exited(&self, wait_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.process.raw(), wait_ms) == WAIT_OBJECT_0 }
    }

    fn exit_code(&self) -> Option<u32> {
        let mut c = 0u32;
        unsafe { GetExitCodeProcess(self.process.raw(), &mut c) }.ok().map(|_| c)
    }

    /// 子を止める（`TerminateProcess`）。理由は先に書く
    fn terminate(&self, reason: StopReason) {
        let _ = self.kill_reason.compare_exchange(0, reason.code(), Ordering::AcqRel, Ordering::Acquire);
        unsafe {
            let _ = TerminateProcess(self.process.raw(), 1);
        }
        self.process_exited(1000);
        self.finish(reason);
    }

    /// 止まった：1回だけ。受け渡しに「止まった」を立て、待っている頼みを全部失敗にし、ログと知らせを1つ
    fn finish(&self, reason: StopReason) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shared.mark_dead();
        let reason = StopReason::from_code(self.kill_reason.load(Ordering::Acquire)).unwrap_or(reason);
        let exit_code = self.exit_code();
        let ran_for = self.started.elapsed();
        let slot = self.slot;
        if reason == StopReason::Exited {
            tracing::info!("plugin host for output {slot} exited; ran {:.1} s; exit code {exit_code:?}", ran_for.as_secs_f64());
        } else {
            tracing::warn!(
                "plugin host for output {slot} stopped ({reason:?}); ran {:.1} s; exit code {exit_code:?}",
                ran_for.as_secs_f64()
            );
        }
        let mut waiting: Vec<(u64, Waiter)> = self.pending.lock().map(|mut p| p.waiting.drain().collect()).unwrap_or_default();
        // 頼んだ順に失敗を返す（知らせの通り道で受ける側が、順番を頼りにするため）
        waiting.sort_by_key(|(id, _)| *id);
        for (id, w) in waiting {
            self.answer(id, w, Err(ReqError::Stopped));
        }
        let dropped = self.log_gate.lock().map(|mut g| std::mem::take(&mut g.dropped)).unwrap_or(0);
        self.report_dropped_logs(dropped);
        let _ = self.ev_tx.send(ChildEvent::Stopped { reason, exit_code, ran_for });
    }

    /// 頼みを待ちに入れる。止まる（`finish`）と競ったとき：`finish` が待ちを片付けたあとに入れたかもしれないので、
    /// 入れたあとに見直し、止まっていれば取り出して `Stopped` を返す（返事が永遠に来ない頼みを残さない）
    fn add_waiter(&self, id: u64, w: Waiter) {
        if let Ok(mut p) = self.pending.lock() {
            p.waiting.insert(id, w);
        }
        // finish は「止まった」を立ててから待ちを片付ける。片付けより後に入れたなら、ここで立っているのが見える
        if self.finished.load(Ordering::Acquire) {
            let w = self.pending.lock().ok().and_then(|mut p| p.waiting.remove(&id));
            if let Some(w) = w {
                self.answer(id, w, Err(ReqError::Stopped));
            }
        }
    }

    /// ログの1行を出してよいか（1 秒あたりの上限）。窓が替わったら、前の窓で捨てた数を1行で知らせる
    fn log_allowed(&self) -> bool {
        let (ok, flushed) = self.log_gate.lock().map(|mut g| g.admit(Instant::now())).unwrap_or((false, 0));
        self.report_dropped_logs(flushed);
        ok
    }

    /// 見張りから：窓が替わっていれば、捨てた数を知らせる（子が黙っても知らせが残らないように）
    fn flush_log_gate(&self, now: Instant) {
        let flushed = self.log_gate.lock().map(|mut g| g.roll(now)).unwrap_or(0);
        self.report_dropped_logs(flushed);
    }

    fn report_dropped_logs(&self, n: u64) {
        if n > 0 {
            tracing::warn!("plugin host for output {}: dropped {n} log line(s) over the rate limit", self.slot);
        }
    }

    fn set_not_responding(&self, on: bool) {
        if self.not_responding.swap(on, Ordering::AcqRel) != on {
            if on {
                tracing::warn!("plugin host for output {}: not responding", self.slot);
            }
            let _ = self.ev_tx.send(ChildEvent::NotResponding(on));
        }
    }

    fn refresh_not_responding(&self) {
        let overdue = self.pending.lock().map(|p| !p.overdue.is_empty()).unwrap_or(false);
        self.set_not_responding(overdue || self.silent_warn.load(Ordering::Acquire));
    }

    /// 読み役：1行を受けた
    fn on_line(&self, line: &[u8]) {
        let slot = self.slot;
        let m = match wire::parse_from_child(line) {
            Ok(m) => m,
            Err(e) => {
                if self.log_allowed() {
                    tracing::warn!("plugin host for output {slot}: dropped a control line ({e:?}, {} bytes)", line.len());
                }
                return;
            }
        };
        match m {
            FromChild::Ready { version, .. } => {
                if version != super::shm::VERSION {
                    tracing::warn!("plugin host for output {slot}: unexpected shared memory version {version}");
                }
                if !self.ready.swap(true, Ordering::AcqRel) {
                    let _ = self.ev_tx.send(ChildEvent::Ready);
                }
            }
            FromChild::Log { .. } if !self.log_allowed() => {}
            FromChild::Log { level, msg, .. } => match level {
                wire::LogLevel::Info => tracing::info!("plugin host for output {slot}: {msg}"),
                wire::LogLevel::Warn => tracing::warn!("plugin host for output {slot}: {msg}"),
                wire::LogLevel::Error => tracing::error!("plugin host for output {slot}: {msg}"),
            },
            FromChild::ChainChanged { latency, plugins, .. } => {
                if latency_ok(latency, self.shared.rate()) {
                    let _ = self.ev_tx.send(ChildEvent::ChainChanged { latency, plugins });
                } else if self.log_allowed() {
                    // 上限を超えた L は受けない（3.14）。子は上限で外しているはずなので、ここに来るのは子の誤り
                    tracing::warn!("plugin host for output {slot}: dropped a chain notice with latency {latency}");
                }
            }
            FromChild::StateChanged { states, .. } => {
                if self.stopping.load(Ordering::Acquire) {
                    if let Ok(mut s) = self.saved.lock() {
                        s.get_or_insert_with(Vec::new).extend(states.iter().cloned());
                    }
                }
                let _ = self.ev_tx.send(ChildEvent::States(states));
            }
            FromChild::EditorClosed { index, .. } => {
                let _ = self.ev_tx.send(ChildEvent::EditorClosed(index));
            }
            reply => self.on_reply(reply),
        }
    }

    fn on_reply(&self, reply: FromChild) {
        let id = reply.id();
        if let FromChild::Saved { states, .. } = &reply {
            // 3段目の子は状態を「状態が変わった」の知らせで1つずつ送り、ここは空で返す（1行の上限。wire）
            if let Ok(mut s) = self.saved.lock() {
                s.get_or_insert_with(Vec::new).extend(states.iter().cloned());
            }
        }
        let (waiter, was_overdue) = {
            let Ok(mut p) = self.pending.lock() else { return };
            let w = p.waiting.remove(&id);
            let pos = p.overdue.iter().position(|&o| o == id);
            if let Some(i) = pos {
                p.overdue.remove(i);
            }
            (w, pos.is_some())
        };
        match waiter {
            Some(w) => {
                let r = self.check_reply(reply);
                self.answer(id, w, r);
            }
            None if was_overdue => {
                tracing::info!("plugin host for output {}: a late reply arrived", self.slot);
                self.refresh_not_responding();
            }
            None => tracing::warn!("plugin host for output {}: dropped a reply with an unknown number", self.slot),
        }
    }

    /// 返事を渡す。`Child::send` で頼んだものは、知らせの通り道にも送る（1回だけ）
    fn answer(&self, id: u64, w: Waiter, r: Reply) {
        let ordered = self.pending.lock().map(|mut p| p.ordered.remove(&id)).unwrap_or(false);
        if ordered {
            let _ = self.ev_tx.send(ChildEvent::Replied { id, reply: r.clone() });
        }
        let _ = w.tx.send(r);
    }

    /// 返事の中身を確かめる（L の上限。3.14）
    fn check_reply(&self, reply: FromChild) -> Reply {
        match reply {
            FromChild::Latency { latency, .. } | FromChild::Chain { latency, .. } if !latency_ok(latency, self.shared.rate()) => {
                Err(ReqError::LatencyTooLarge(latency))
            }
            FromChild::Failed { reason, .. } => Err(ReqError::Failed(reason)),
            r => Ok(r),
        }
    }

    /// 見張り：上限を過ぎた頼みを失敗にする（子は止めない）
    fn expire(&self, now: Instant) {
        let expired: Vec<(u64, Waiter)> = {
            let Ok(mut p) = self.pending.lock() else { return };
            let ids: Vec<u64> = p.waiting.iter().filter(|(_, w)| w.deadline <= now).map(|(&id, _)| id).collect();
            let mut out = Vec::new();
            for id in ids {
                if let Some(w) = p.waiting.remove(&id) {
                    out.push((id, w));
                    p.overdue.push_back(id);
                    if p.overdue.len() > OVERDUE_KEEP {
                        p.overdue.pop_front();
                    }
                }
            }
            out
        };
        if !expired.is_empty() {
            tracing::warn!("plugin host for output {}: {} request(s) timed out", self.slot, expired.len());
            for (id, w) in expired {
                self.answer(id, w, Err(ReqError::Timeout));
            }
        }
        self.refresh_not_responding();
    }
}

/// 並びの1つごとに最後に届いた状態だけを、位置の順に残す（終わる前の見直しの保存と、終わるときの保存が両方届く）。
/// 1つの見分けは本体の札（`uid`。4段目の直し）。止める間に並べ替えが済むと、同じ1つの位置が変わるため。札が無ければ位置
fn last_states(all: Vec<SavedState>) -> Vec<SavedState> {
    let mut by: std::collections::HashMap<(bool, u64), SavedState> = std::collections::HashMap::new();
    for st in all {
        let k = if st.uid != 0 { (true, st.uid) } else { (false, st.index as u64) };
        by.insert(k, st);
    }
    let mut v: Vec<SavedState> = by.into_values().collect();
    v.sort_by_key(|s| s.index);
    v
}

/// 立てた子1つ。落とすと（ふつうに止めていなければ）`TerminateProcess` で止める
pub struct Child {
    inner: Arc<Inner>,
    /// 書き役への待ち行列（落とすと書き役が終わり、制御の行きのパイプが閉じる＝子は自分で終わる）
    ctl: Option<Sender<Vec<u8>>>,
    events: Receiver<ChildEvent>,
}

impl Child {
    pub fn slot(&self) -> usize {
        self.inner.slot
    }

    pub fn pid(&self) -> u32 {
        self.inner.pid
    }

    /// 様子の知らせ（用意・応答していない・止まった）
    pub fn events(&self) -> Receiver<ChildEvent> {
        self.events.clone()
    }

    pub fn is_ready(&self) -> bool {
        self.inner.ready.load(Ordering::Acquire)
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.finished.load(Ordering::Acquire)
    }

    pub fn not_responding(&self) -> bool {
        self.inner.not_responding.load(Ordering::Acquire)
    }

    /// 共有メモリ（見張りの値・テスト）
    pub fn shared(&self) -> &Arc<HostShared> {
        &self.inner.shared
    }

    /// 頼む。待たない（返事は受け取り口に1つ届く。上限を過ぎたら `Timeout`、子が止まったら `Stopped`）
    pub fn request(&self, req: Request) -> Receiver<Reply> {
        self.request_inner(req, false).1
    }

    /// 4段目（司令塔）：頼む。待たない。返事は知らせの通り道（`events`）に `ChildEvent::Replied { id, .. }` で届く。
    /// 子が書いた順に、ほかの知らせ（`ChainChanged` など）と並んで届く。止まった子には、すぐ `Stopped` が届く
    pub fn send(&self, req: Request) -> u64 {
        self.request_inner(req, true).0
    }

    fn request_inner(&self, req: Request, ordered: bool) -> (u64, Receiver<Reply>) {
        let (tx, rx) = bounded(1);
        if self.is_stopped() {
            let id = self.inner.next_id.fetch_add(1, Ordering::AcqRel) + 1;
            if ordered {
                let _ = self.inner.ev_tx.send(ChildEvent::Replied { id, reply: Err(ReqError::Stopped) });
            }
            let _ = tx.send(Err(ReqError::Stopped));
            return (id, rx);
        }
        let timeout = match req {
            Request::SetRate { rate } => {
                self.inner.shared.set_rate(rate);
                RATE_REPLY_TIMEOUT
            }
            // 読むのは1つあたり（A37 の答え待ちの暫定）。窓を開くのも重いプラグインがある
            Request::LoadChain { ref plugins } => LOAD_REPLY_TIMEOUT * (plugins.len().max(1) as u32),
            // 探す役が1つのファイルを読むのも同じ（B2 の 30 秒）
            Request::Add { .. } | Request::OpenEditor { .. } | Request::Scan { .. } => LOAD_REPLY_TIMEOUT,
            _ => REPLY_TIMEOUT,
        };
        let id = self.inner.next_id.fetch_add(1, Ordering::AcqRel) + 1;
        if ordered {
            if let Ok(mut p) = self.inner.pending.lock() {
                p.ordered.insert(id);
            }
        }
        self.inner.add_waiter(id, Waiter { deadline: Instant::now() + timeout, tx });
        if let Some(c) = &self.ctl {
            let _ = c.send(wire::encode(&ToChild { id, req }));
        }
        (id, rx)
    }

    /// 音声スレッドへ渡す受け渡し（`Command::SetPlugin`）。世代は共有メモリの側から引き継ぐ（読み直しなどで作り直しても、
    /// 前の帰りを今の世代と取り違えない）。
    /// **子の用意ができる前（`ChildEvent::Ready` の前）は作らない**：送ったブロックを子がまだ読めないので、起動が 2 秒を
    /// 超えると固まったと誤って止める。止まった子にも作らない
    pub fn link(&self, latency: u32, serial: u64) -> Result<PluginLink, LinkError> {
        if self.is_stopped() {
            return Err(LinkError::Stopped);
        }
        if !self.is_ready() {
            return Err(LinkError::NotReady);
        }
        let s = &self.inner.shared;
        Ok(PluginLink { port: Box::new(s.port()), latency, rate: s.rate(), serial, generation: s.last_generation() })
    }

    /// ふつうに止める：「保存して終わる」を送り、3 秒で終わらなければ `TerminateProcess`。待たない（結果は受け取り口に届く）
    pub fn stop(mut self) -> Receiver<StopOutcome> {
        let (tx, rx) = bounded(1);
        self.inner.stopping.store(true, Ordering::Release);
        let reply = self.request(Request::SaveAndQuit);
        // 書き役は待ち行列に残った行を書いてから終わり、制御の行きのパイプを閉じる
        self.ctl = None;
        let inner = self.inner.clone();
        let _ = std::thread::Builder::new().name(format!("pl-plugin-stop-{}", inner.slot)).spawn(move || {
            if !inner.process_exited(STOP_GRACE.as_millis() as u32) {
                tracing::warn!("plugin host for output {} did not stop in time", inner.slot);
                inner.terminate(StopReason::Killed);
            }
            inner.finish(StopReason::Exited);
            // 子が最後に書いた行（状態は1行で最大 21MiB ほど）を、読み役が読み終えるまで待つ（上限つき）
            let end = Instant::now() + READ_DRAIN_WAIT;
            while !inner.read_done.load(Ordering::Acquire) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = reply.try_recv();
            let states = last_states(inner.saved.lock().ok().and_then(|mut s| s.take()).unwrap_or_default());
            let reason = StopReason::from_code(inner.kill_reason.load(Ordering::Acquire)).unwrap_or(StopReason::Exited);
            let _ = tx.send(StopOutcome { reason, exit_code: inner.exit_code(), states });
        });
        rx
    }

    /// 用意ができるまで待つ（テストと、司令塔の外のスレッドから使う。音声スレッド・司令塔からは呼ばない）
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        while !self.is_ready() {
            if self.is_stopped() || Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// テストだけ：制御の行きのパイプを閉じる（本体が消えたのと同じ。子は自分で終わる）
    #[cfg(any(test, feature = "test-support"))]
    pub fn close_control(&mut self) {
        self.ctl = None;
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if !self.inner.stopping.load(Ordering::Acquire) && !self.inner.finished.load(Ordering::Acquire) {
            let _ = self.inner.kill_reason.compare_exchange(0, StopReason::Killed.code(), Ordering::AcqRel, Ordering::Acquire);
            unsafe {
                let _ = TerminateProcess(self.inner.process.raw(), 1);
            }
            // 終わりの片付け（finish）は見張りがする
        }
    }
}

/// 書き役：待ち行列の行を順に書く。書けなくなったら（子が止まった）終わる
fn writer(rx: Receiver<Vec<u8>>, mut out: std::fs::File) {
    while let Ok(line) = rx.recv() {
        if out.write_all(&line).is_err() {
            break;
        }
    }
}

/// 読み役：1行ずつ読む。パイプの終わりを見たら、プロセスのハンドルで終わったかを確かめる
fn reader(inner: Arc<Inner>, inp: std::fs::File) {
    struct Done(Arc<Inner>);
    impl Drop for Done {
        fn drop(&mut self) {
            self.0.read_done.store(true, Ordering::Release);
        }
    }
    let _done = Done(inner.clone());
    let mut r = BufReader::with_capacity(64 * 1024, inp);
    let mut buf = Vec::new();
    loop {
        match wire::read_line(&mut r, &mut buf, LINE_MAX) {
            Ok(Line::Line) => {
                inner.on_line(&buf);
                // 長い行（状態を運ぶ行など）を読んだあとは、入れ物を戻す
                if buf.capacity() > READ_BUF_KEEP {
                    buf.clear();
                    buf.shrink_to(READ_BUF_KEEP);
                }
            }
            Ok(Line::TooLong) => {
                tracing::warn!("plugin host for output {}: a control line was longer than the limit", inner.slot);
                inner.terminate(StopReason::Broken);
                return;
            }
            Ok(Line::Eof) | Err(_) => {
                // 落ちた：プロセスが終わっていることを確かめる。終わっていなければ（パイプだけ閉じた）止める
                if inner.process_exited(1000) {
                    let normal = inner.stopping.load(Ordering::Acquire);
                    inner.finish(if normal { StopReason::Exited } else { StopReason::Crashed });
                } else {
                    inner.terminate(StopReason::Broken);
                }
                return;
            }
        }
    }
}

/// 見張り：プロセスの終わり・共有メモリが壊れた・固まった（2 秒）・動かし直しで無音が続く・返事の上限・ログの上限
fn watch(inner: Arc<Inner>) {
    let mut clock = WatchClock::new(qpc_now_ns());
    loop {
        let exited = inner.process_exited(WATCH_INTERVAL_MS);
        if inner.finished.load(Ordering::Acquire) {
            return;
        }
        if exited {
            let normal = inner.stopping.load(Ordering::Acquire);
            inner.finish(if normal { StopReason::Exited } else { StopReason::Crashed });
            return;
        }
        let now = qpc_now_ns();
        if clock.tick(now) {
            tracing::info!("plugin host for output {}: the watch was paused (sleep?); counting again", inner.slot);
        }
        let oldest = inner.shared.oldest_unprocessed_ns();
        // 子の書いた位置が合わない（行きは見張りが、帰りは音声スレッドの受け取りが見つける）
        if oldest.is_err() || inner.shared.is_broken() {
            tracing::warn!("plugin host for output {}: the shared memory positions do not match", inner.slot);
            inner.terminate(StopReason::Broken);
            return;
        }
        if let Ok(Some(t)) = oldest {
            if clock.age(now, t) > HANG_AFTER.as_nanos() as u64 {
                inner.terminate(StopReason::Hung);
                return;
            }
        }
        let silent = inner.shared.silent_run_ns(now).min(clock.age(now, 0));
        if silent >= RESTART_SILENT_STOP.as_nanos() as u64 {
            inner.terminate(StopReason::Stalled);
            return;
        }
        inner.silent_warn.store(silent >= RESTART_SILENT_WARN.as_nanos() as u64, Ordering::Release);
        let t = Instant::now();
        inner.expire(t);
        inner.flush_log_gate(t);
    }
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の `plugins::supervisor` のうち、子を立てずに確かめられる所（読み役の1行の扱い・返事の上限）。
    //! 本物の子を立てる確かめは結合テスト（`tests\plugin_host.rs`）
    use super::*;
    use crate::plugins::wire::encode;

    /// 子を立てない `Inner`。プロセスのハンドルは自分の処理の複製だが、待つ・終了コードを読む権利だけにする
    /// （`TerminateProcess` を呼んでも断られ、テストの処理は止まらない）
    fn fake_inner() -> (Arc<Inner>, Receiver<ChildEvent>) {
        use windows::Win32::Foundation::{DuplicateHandle, DUPLICATE_HANDLE_OPTIONS};
        use windows::Win32::System::Threading::{GetCurrentProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
        let mut h = HANDLE::default();
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentProcess(),
                GetCurrentProcess(),
                &mut h,
                (PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION).0,
                false,
                DUPLICATE_HANDLE_OPTIONS(0),
            )
            .unwrap()
        };
        let (ev_tx, ev_rx) = unbounded();
        let inner = Arc::new(Inner {
            slot: 0,
            pid: 0,
            process: Owned::new(h).unwrap(),
            _job: Arc::new(new_job().unwrap()),
            started: Instant::now(),
            shared: HostShared::create(48_000).unwrap(),
            pending: Mutex::new(Pending::default()),
            log_gate: Mutex::new(LogGate::new(Instant::now())),
            next_id: AtomicU64::new(0),
            finished: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            kill_reason: AtomicU8::new(0),
            ready: AtomicBool::new(false),
            not_responding: AtomicBool::new(false),
            silent_warn: AtomicBool::new(false),
            ev_tx,
            saved: Mutex::new(None),
            read_done: AtomicBool::new(false),
        });
        (inner, ev_rx)
    }

    /// 子を立てない `Child`（落としても、プロセスのハンドルに止める権利が無いので何も止まらない）
    fn fake_child() -> Child {
        let (inner, events) = fake_inner();
        Child { inner, ctl: None, events }
    }

    fn wait(inner: &Inner, id: u64, timeout: Duration) -> Receiver<Reply> {
        let (tx, rx) = bounded(1);
        inner.pending.lock().unwrap().waiting.insert(id, Waiter { deadline: Instant::now() + timeout, tx });
        rx
    }

    fn line(m: &FromChild) -> Vec<u8> {
        let mut v = encode(m);
        v.pop();
        v
    }

    /// 形の違う行は捨てて子を止めない。番号の合わない返事も捨てる。合う返事は届く
    #[test]
    fn malformed_and_unknown_lines_are_dropped() {
        let (inner, _ev) = fake_inner();
        let rx = wait(&inner, 5, Duration::from_secs(10));
        inner.on_line(b"{oops");
        inner.on_line(b"{\"id\":5,\"t\":\"format_disk\"}");
        inner.on_line(&line(&FromChild::Latency { id: 99, latency: 1 }));
        assert!(rx.try_recv().is_err());
        assert!(!inner.finished.load(Ordering::Acquire));
        inner.on_line(&line(&FromChild::Latency { id: 5, latency: 480 }));
        assert_eq!(rx.try_recv().unwrap(), Ok(FromChild::Latency { id: 5, latency: 480 }));
    }

    /// L が 0.5 秒を超える返事は「遅れが大きい」（ちょうど 0.5 秒は通る）。できなかった返事は失敗
    #[test]
    fn replies_are_checked() {
        let (inner, _ev) = fake_inner();
        let a = wait(&inner, 1, Duration::from_secs(10));
        let b = wait(&inner, 2, Duration::from_secs(10));
        let c = wait(&inner, 3, Duration::from_secs(10));
        inner.on_line(&line(&FromChild::Latency { id: 1, latency: 24_000 }));
        inner.on_line(&line(&FromChild::Latency { id: 2, latency: 24_001 }));
        inner.on_line(&line(&FromChild::Failed { id: 3, reason: FailReason::Busy }));
        assert!(a.try_recv().unwrap().is_ok());
        assert_eq!(b.try_recv().unwrap(), Err(ReqError::LatencyTooLarge(24_001)));
        assert_eq!(c.try_recv().unwrap(), Err(ReqError::Failed(FailReason::Busy)));
    }

    /// 返事が上限を過ぎても子を止めず「応答していません」。遅れていた返事が届いたら下ろす
    #[test]
    fn timeouts_mark_not_responding_without_stopping() {
        let (inner, ev) = fake_inner();
        let rx = wait(&inner, 7, Duration::from_millis(0));
        inner.expire(Instant::now() + Duration::from_millis(1));
        assert_eq!(rx.try_recv().unwrap(), Err(ReqError::Timeout));
        assert!(inner.not_responding.load(Ordering::Acquire));
        assert!(!inner.finished.load(Ordering::Acquire), "must not stop the child");
        assert_eq!(ev.try_recv().unwrap(), ChildEvent::NotResponding(true));
        inner.on_line(&line(&FromChild::Done { id: 7 }));
        assert!(!inner.not_responding.load(Ordering::Acquire));
        assert_eq!(ev.try_recv().unwrap(), ChildEvent::NotResponding(false));
    }

    /// 止まったら、待っている頼みは全部 `Stopped`。知らせは1回。止める理由は先に書いたものが残る
    #[test]
    fn finish_fails_waiters_once_and_keeps_the_kill_reason() {
        let (inner, ev) = fake_inner();
        let rx = wait(&inner, 1, Duration::from_secs(10));
        inner.kill_reason.store(StopReason::Hung.code(), Ordering::Release);
        inner.finish(StopReason::Crashed);
        inner.finish(StopReason::Crashed);
        assert_eq!(rx.try_recv().unwrap(), Err(ReqError::Stopped));
        assert!(inner.shared.is_dead());
        let stops: Vec<_> = ev.try_iter().filter(|e| matches!(e, ChildEvent::Stopped { .. })).collect();
        assert_eq!(stops.len(), 1);
        assert!(matches!(stops[0], ChildEvent::Stopped { reason: StopReason::Hung, .. }));
        for r in [StopReason::Exited, StopReason::Crashed, StopReason::Hung, StopReason::Stalled, StopReason::Broken, StopReason::Killed] {
            assert_eq!(StopReason::from_code(r.code()), Some(r));
        }
        assert_eq!(StopReason::from_code(0), None);
    }

    /// 受け渡しは子の用意ができるまで作らない。止まった子にも作らない（B2）
    #[test]
    fn link_needs_a_ready_child() {
        let c = fake_child();
        assert_eq!(c.link(0, 1).err(), Some(LinkError::NotReady));
        c.inner.on_line(&line(&FromChild::Ready { id: 1, version: crate::plugins::shm::VERSION }));
        assert_eq!(c.events.try_recv().unwrap(), ChildEvent::Ready);
        let link = c.link(480, 1).expect("ready");
        assert_eq!((link.latency, link.serial), (480, 1));
        c.inner.finish(StopReason::Crashed);
        assert_eq!(c.link(0, 2).err(), Some(LinkError::Stopped));
    }

    /// 頼みと止まるのが競っても、返事の来ない頼みが残らない（B4）。
    /// 競り合いの「request が止まっていないのを見た → finish が待ちを片付けた → request が待ちに入れた」の順を、
    /// 見る所を飛ばして待ちに入れる（`add_waiter`）ことで作る
    #[test]
    fn a_request_racing_a_stop_still_gets_an_answer() {
        let c = fake_child();
        c.inner.finish(StopReason::Crashed);
        let (tx, rx) = bounded(1);
        c.inner.add_waiter(9, Waiter { deadline: Instant::now() + Duration::from_secs(10), tx });
        assert_eq!(rx.try_recv().unwrap(), Err(ReqError::Stopped));
        assert!(c.inner.pending.lock().unwrap().waiting.is_empty());
        // ふつうの順（止まったあとに頼む）も Stopped
        assert_eq!(c.request(Request::Status).try_recv().unwrap(), Err(ReqError::Stopped));
        // 止まっていなければ待ちに残る
        let c = fake_child();
        let rx = c.request(Request::Status);
        assert!(rx.try_recv().is_err());
        assert_eq!(c.inner.pending.lock().unwrap().waiting.len(), 1);
        c.inner.finish(StopReason::Crashed);
        assert_eq!(rx.try_recv().unwrap(), Err(ReqError::Stopped));
    }

    /// 見張りの時計：間隔どおりに見ている間は送った時刻から数え、1 秒より空いたら（スリープ明け）そこから数え直す（B2）
    #[test]
    fn the_watch_counts_again_after_a_long_pause() {
        const MS: u64 = 1_000_000;
        let hang = HANG_AFTER.as_nanos() as u64;
        let mut c = WatchClock::new(1_000 * MS);
        let sent = 1_000 * MS;
        // 50ms ごとに見て、2 秒を過ぎたら固まった
        let mut now = sent;
        while now < sent + 2_100 * MS {
            now += 50 * MS;
            assert!(!c.tick(now));
        }
        assert!(c.age(now, sent) > hang);
        // 送った直後に PC が 1 時間眠った：明けた時刻から数え直す
        let mut c = WatchClock::new(sent);
        let woke = sent + 3_600_000 * MS;
        assert!(c.tick(woke));
        assert_eq!(c.age(woke, sent), 0);
        assert!(!c.tick(woke + 50 * MS));
        assert!(c.age(woke + 1_900 * MS, sent) < hang);
        // 明けてからも進まなければ、2 秒で固まった
        assert!(c.age(woke + 2_100 * MS, sent) > hang);
        // 明けたあとに送ったものは、送った時刻から
        assert_eq!(c.age(woke + 500 * MS, woke + 400 * MS), 100 * MS);
        // 空きが 1 秒ちょうどまでは数え直さない
        let mut c = WatchClock::new(0);
        assert!(!c.tick(1_000 * MS));
        assert!(c.tick(2_000 * MS + 1));
    }

    /// 子のログは 1 秒あたり上限まで。超えた分は数えて、次の窓の始めに捨てた数を返す
    #[test]
    fn child_logs_are_rate_limited() {
        let t0 = Instant::now();
        let mut g = LogGate::new(t0);
        let shown = (0..LOG_LINES_PER_SEC + 30).filter(|_| g.admit(t0).0).count();
        assert_eq!(shown, LOG_LINES_PER_SEC as usize);
        assert_eq!(g.roll(t0 + Duration::from_millis(999)), 0);
        assert_eq!(g.admit(t0 + Duration::from_secs(1)), (true, 30));
        assert_eq!(g.roll(t0 + Duration::from_secs(5)), 0);
        // Inner を通しても止まらない（行を捨てるだけ）
        let (inner, _ev) = fake_inner();
        for i in 0..200 {
            inner.on_line(&line(&FromChild::Log { id: i, level: wire::LogLevel::Info, msg: "x".into() }));
        }
        assert!(inner.log_gate.lock().unwrap().dropped >= 150);
        assert!(!inner.finished.load(Ordering::Acquire));
    }
}
