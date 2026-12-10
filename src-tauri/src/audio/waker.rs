//! 起こし役（プラグインの仕様 3.3。B14）。プラグインのある出力があるあいだだけ動く。
//!
//! 音声スレッドの待ちの時間（`thread.rs` の `run` の `default(timeout)`）は、Windows のタイマーの細かさで伸びることがある。
//! プラグインのある出力は先に書く量が小さいので、起きるのを時間の待ちに頼らない：
//! - 子ごとの帰りの合図（最大3つ）と、高分解能の待てるタイマー（`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`。周期 2ms）を
//!   `WaitForMultipleObjects` で一緒に待つ
//! - 鳴ったら音声スレッドの通り道（`Internal`）へ「起きて」を送る。**前の「起きて」を音声スレッドがまだ受け取っていなければ
//!   送らない**（原子変数の印1つ。起こし役が立てて送り、音声スレッドが受け取って下ろす）。積まれるのは1通まで
//!
//! 起こし役と音声スレッドの優先度・省電力の指定（MMCSS など）は入れていない（A40 が作者の答え待ち）
//!
//! 9章の1 の数え（開発台帳の B25）：タイマーの種類（高分解能・ふつう・作れなかった）と、タイマーが鳴った間隔、帰りの合図で
//! 起きた回数を `WakeStats` に足す。音声スレッドが1分ごとに `take_stats` で読み、ログに出す

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::Sender;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{DuplicateHandle, CloseHandle, DUPLICATE_SAME_ACCESS, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CancelWaitableTimer, CreateEventW, CreateWaitableTimerExW, GetCurrentProcess, SetEvent, SetWaitableTimer,
    WaitForMultipleObjects, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
};

use super::engine::Internal;
use super::plugin_link::WakeSource;
use super::sync::qpc_now_ns;
use super::watch::{Hist, WakerWatch, TIMER_HIGH_RES, TIMER_NONE, TIMER_NORMAL};

/// 起こし役の数え（9章の1）。起こし役のスレッドが足し、音声スレッドが読んで 0 に戻す。スレッドを立て直しても引き継ぐ
#[derive(Default)]
struct WakeStats {
    /// この間に動いた起こし役のタイマーの種類（`TIMER_*` の OR）
    kinds: AtomicU8,
    /// タイマーが鳴った間隔
    timer: Hist,
    /// 帰りの合図で起きた回数
    signals: AtomicU64,
}

/// ハンドル1つ（落とすと閉じる。起こし役のスレッドへ渡すため）
struct H(HANDLE);
unsafe impl Send for H {}
impl Drop for H {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Worker {
    stop: H,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn halt(mut self) {
        unsafe {
            let _ = SetEvent(self.stop.0);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub struct Waker {
    tx: Sender<Internal>,
    /// 送った「起きて」を音声スレッドがまだ受け取っていない
    pending: Arc<AtomicBool>,
    /// タイマーの周期（ms。0 ならタイマーを使わない：テスト）
    period_ms: u32,
    /// 今待っている帰りの合図（見比べるだけ）。ハンドルの値は閉じると使い回されうるので、子ごとの通し番号と組で見比べる
    /// （子 A から子 B へ付け替えて B の値が A と同じでも、立て直して B の合図を待つ）
    current: Vec<WakeSource>,
    worker: Option<Worker>,
    stats: Arc<WakeStats>,
    /// 起こし役のスレッドを立てた回数（テスト）
    #[cfg(test)]
    starts: u32,
}

impl Waker {
    pub fn new(tx: Sender<Internal>, period_ms: u32) -> Self {
        Self {
            tx,
            pending: Arc::new(AtomicBool::new(false)),
            period_ms,
            current: Vec::new(),
            worker: None,
            stats: Arc::default(),
            #[cfg(test)]
            starts: 0,
        }
    }

    /// 待つ帰りの合図を決める（変わったときだけ、スレッドを立て直す）。空なら止める
    pub fn set_sources(&mut self, handles: &[WakeSource]) {
        if self.current == handles {
            return;
        }
        if let Some(w) = self.worker.take() {
            w.halt();
        }
        self.current = handles.to_vec();
        if handles.is_empty() {
            return;
        }
        // 合図は複製して持つ（子の受け渡しが先に消えても、待っているハンドルは閉じない）
        let me = unsafe { GetCurrentProcess() };
        let mut srcs = Vec::new();
        for s in handles {
            let mut d = HANDLE::default();
            let h = HANDLE(s.handle as *mut core::ffi::c_void);
            if unsafe { DuplicateHandle(me, h, me, &mut d, 0, false, DUPLICATE_SAME_ACCESS) }.is_ok() {
                srcs.push(H(d));
            }
        }
        let Ok(stop) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else { return };
        let stop = H(stop);
        let stop_raw = H(dup(stop.0));
        let (tx, pending, period, stats) = (self.tx.clone(), self.pending.clone(), self.period_ms, self.stats.clone());
        let thread = std::thread::Builder::new()
            .name("pl-audio-waker".into())
            .spawn(move || run(stop_raw, srcs, period, &pending, &tx, &stats))
            .ok();
        self.worker = Some(Worker { stop, thread });
        #[cfg(test)]
        {
            self.starts += 1;
        }
    }

    /// 音声スレッドが「起きて」を受け取った（印を下ろす。次の合図でまた送る）
    pub fn ack(&self) {
        self.pending.store(false, Ordering::Release);
    }

    /// 9章の1 の数え（タイマーの種類・鳴った間隔・帰りの合図で起きた回数）を読んで 0 に戻す
    pub fn take_stats(&self) -> WakerWatch {
        let s = &self.stats;
        WakerWatch {
            kinds: s.kinds.swap(0, Ordering::Relaxed),
            timer: s.timer.take(),
            signals: s.signals.swap(0, Ordering::Relaxed),
        }
    }

    /// 動いているか（テスト）
    #[cfg(test)]
    fn running(&self) -> bool {
        self.worker.is_some()
    }
}

impl Drop for Waker {
    fn drop(&mut self) {
        if let Some(w) = self.worker.take() {
            w.halt();
        }
    }
}

fn dup(h: HANDLE) -> HANDLE {
    let me = unsafe { GetCurrentProcess() };
    let mut d = HANDLE::default();
    let _ = unsafe { DuplicateHandle(me, h, me, &mut d, 0, false, DUPLICATE_SAME_ACCESS) };
    d
}

/// 高分解能の待てるタイマー（Windows 10 1803 から。作れなければふつうのタイマー）。種類（`TIMER_HIGH_RES`・`TIMER_NORMAL`）と組で返す
fn timer(period_ms: u32) -> Option<(H, u8)> {
    if period_ms == 0 {
        return None;
    }
    let (t, kind) =
        match unsafe { CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0) } {
            Ok(t) => (t, TIMER_HIGH_RES),
            Err(_) => (unsafe { CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0) }.ok()?, TIMER_NORMAL),
        };
    let t = H(t);
    // 最初は周期の後（負は今からの相対。100ns 単位）。そのあとは周期（ms）ごと
    let due = -(period_ms as i64) * 10_000;
    unsafe { SetWaitableTimer(t.0, &due, period_ms as i32, None, None, false) }.ok()?;
    Some((t, kind))
}

fn run(stop: H, srcs: Vec<H>, period_ms: u32, pending: &AtomicBool, tx: &Sender<Internal>, stats: &WakeStats) {
    let tm = timer(period_ms);
    let kind = tm.as_ref().map_or(TIMER_NONE, |t| t.1);
    let mut hs = vec![stop.0];
    if let Some((t, _)) = &tm {
        hs.push(t.0);
    }
    hs.extend(srcs.iter().map(|s| s.0));
    // タイマーが前に鳴った時刻（QPC ns。このスレッドを立ててから）
    let mut last_fire = None;
    loop {
        let w = unsafe { WaitForMultipleObjects(&hs, false, INFINITE) };
        if w == WAIT_OBJECT_0 || w == WAIT_FAILED {
            break;
        }
        // 9章の1 の数え：種類は鳴るたびに OR で足す（音声スレッドが 0 に戻しても、動いている間は次の1分にも載る）
        stats.kinds.fetch_or(kind, Ordering::Relaxed);
        if tm.is_some() && w.0 == WAIT_OBJECT_0.0 + 1 {
            let now = qpc_now_ns();
            if let Some(last) = last_fire {
                stats.timer.add(now.saturating_sub(last));
            }
            last_fire = Some(now);
        } else {
            stats.signals.fetch_add(1, Ordering::Relaxed);
        }
        if !pending.swap(true, Ordering::AcqRel) && tx.send(Internal::Wake).is_err() {
            break;
        }
    }
    if let Some((t, _)) = &tm {
        unsafe {
            let _ = CancelWaitableTimer(t.0);
        }
    }
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の `audio::thread` のうち「起こし役の『起きて』で、待ちの時間を待たずに起きる・
    //! 音声スレッドが遅れても『起きて』が1通しか積まれない」の、起こし役の側
    use super::*;
    use std::time::{Duration, Instant};

    fn event() -> H {
        H(unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.unwrap())
    }

    fn src(id: u64, ev: &H) -> WakeSource {
        WakeSource { id, handle: ev.0 .0 as isize }
    }

    fn wakes(rx: &crossbeam_channel::Receiver<Internal>) -> usize {
        rx.try_iter().filter(|m| matches!(m, Internal::Wake)).count()
    }

    /// 帰りの合図が鳴ると、すぐ「起きて」が届く。受け取るまで（ack まで）は何度鳴っても1通
    #[test]
    fn a_return_signal_wakes_once_until_acked() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = Waker::new(tx, 0);
        let ev = event();
        w.set_sources(&[src(1, &ev)]);
        assert!(w.running());
        let t0 = Instant::now();
        unsafe { SetEvent(ev.0).unwrap() };
        let m = rx.recv_timeout(Duration::from_secs(2)).expect("wake");
        assert!(matches!(m, Internal::Wake));
        assert!(t0.elapsed() < Duration::from_millis(500), "{:?}", t0.elapsed());
        for _ in 0..50 {
            unsafe { SetEvent(ev.0).unwrap() };
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(wakes(&rx), 0, "piled up while not acked");
        w.ack();
        unsafe { SetEvent(ev.0).unwrap() };
        assert!(matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(Internal::Wake)));
        // 合図が無くなれば止まる
        w.set_sources(&[]);
        assert!(!w.running());
    }

    /// タイマー（2ms）だけでも起こし続ける（受け取るたびに次が来る）
    #[test]
    fn the_timer_keeps_waking() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = Waker::new(tx, 2);
        let ev = event();
        w.set_sources(&[src(1, &ev)]);
        let mut n = 0;
        let end = Instant::now() + Duration::from_secs(2);
        while n < 10 && Instant::now() < end {
            if let Ok(Internal::Wake) = rx.recv_timeout(Duration::from_millis(200)) {
                n += 1;
                w.ack();
            }
        }
        assert_eq!(n, 10);
        drop(w);
    }

    /// 9章の1（開発台帳の B25）：タイマーの種類と鳴った間隔、帰りの合図で起きた回数を数える。読むと 0 に戻り、
    /// 動いている間は次の読みにも種類が載る。タイマーを使わない（周期 0）ときは「タイマー無し」で、合図だけを数える。
    /// 間隔は PC の混み具合で揺れるので、ここでは 2ms の周期で鳴っていることだけを緩く見る（測るのは 9章の1 の実物）
    #[test]
    fn stats_report_the_timer_and_the_signals() {
        use crate::audio::watch::{TIMER_HIGH_RES, TIMER_NONE, TIMER_NORMAL};
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = Waker::new(tx, 2);
        let ev = event();
        w.set_sources(&[src(1, &ev)]);
        // 0.5 秒回す（高分解能なら約 250 回、ふつうのタイマー（約 15.6ms）でも 30 回ほど鳴る）
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            if let Ok(Internal::Wake) = rx.recv_timeout(Duration::from_millis(50)) {
                w.ack();
            }
        }
        unsafe { SetEvent(ev.0).unwrap() };
        std::thread::sleep(Duration::from_millis(20));
        let s = w.take_stats();
        assert!(s.kinds == TIMER_HIGH_RES || s.kinds == TIMER_NORMAL, "kinds {}", s.kinds);
        assert!(s.timer.count >= 10, "{:?}", s.timer);
        let median = s.timer.median_us.expect("median over 40 ms");
        assert!((1_000..20_000).contains(&median), "{:?}", s.timer);
        assert!(s.timer.max_us >= median, "{:?}", s.timer);
        assert!(s.signals >= 1, "the return signal was not counted");
        // 読むと 0 に戻る。動いている間は、次の読みにも種類が載る
        std::thread::sleep(Duration::from_millis(30));
        let again = w.take_stats();
        assert!(again.kinds == s.kinds && again.timer.count > 0, "{again:?}");
        drop(w);
        // タイマー無し（周期 0）：合図だけ
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = Waker::new(tx, 0);
        let ev = event();
        w.set_sources(&[src(1, &ev)]);
        unsafe { SetEvent(ev.0).unwrap() };
        assert!(matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(Internal::Wake)));
        let s = w.take_stats();
        assert_eq!((s.kinds, s.timer.count, s.signals), (TIMER_NONE, 0, 1));
    }

    /// 子を付け替えたとき、新しい合図のハンドルの値が前と同じ（閉じた値が使い回された）でも、通し番号が違えば立て直し、
    /// 新しい合図で起きる（B5）。同じ組なら立て直さない
    #[test]
    fn a_reused_handle_value_from_another_child_is_waited_on_again() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = Waker::new(tx, 0);
        let a = event();
        w.set_sources(&[src(1, &a)]);
        w.set_sources(&[src(1, &a)]);
        assert_eq!(w.starts, 1);
        // 子 A の合図を閉じ、子 B の合図を作る（値が同じになることがある。ならなくても、番号が違えば立て直す）
        drop(a);
        let b = event();
        w.set_sources(&[WakeSource { id: 2, handle: b.0 .0 as isize }]);
        assert_eq!(w.starts, 2);
        unsafe { SetEvent(b.0).unwrap() };
        assert!(matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(Internal::Wake)), "must wake on the new child's signal");
    }
}
