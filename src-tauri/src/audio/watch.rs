//! プラグインの仕様 9章の1 の「数えるもの」（開発台帳の B25）。先に書く量の上限（`tuning::PLUGIN_AHEAD_MS`）を決める
//! 30 分の計測で、ログから「穴 0」を言えるようにする。
//!
//! - 音の穴：コールバック（`output.rs` の `Renderer`）が数え、枠ごとの原子変数（`output::CallbackCounts`）に足す
//! - 帰りのブロックの異常：`lane.rs` の `pull_back` が数える（`ReturnTally`。音声スレッドの中だけなので原子変数にしない）
//! - 起こし役のタイマーが鳴った間隔：`waker.rs` の起こし役のスレッドが `Hist` に足す
//! - 音声スレッドが実際に起きた間隔：`thread.rs` の `tick` が `Hist` に足す
//! - 鳴っていた出力の入り直し（門を消して輪を空にさせた）の回数を理由別に：`thread.rs` が `Reentries` に足す（検査1回目の指摘1）。
//!   入り直しの間の無音は、門が無いのでコールバックの穴には出ない。使う人の操作と曲の流れによらないものは途切れに数える
//!
//! 音声スレッドが `tuning::PLUGIN_WATCH_MS`（1 分）ごとに全部を読んで 0 に戻し、その間にプラグインを通して鳴らしていた
//! 出力があったときだけ、ログ（`logs\pl-player.log`）に1行出す（`line`）。デバイスの名前は出さない

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::output::CallbackTally;

/// 間隔の度数の刻み（µs）と数（0〜40ms。これより長いものは「上」に数える。最大は刻まずに持つ）
const STEP_US: u64 = 100;
const BUCKETS: usize = 400;

/// 間隔の度数分布。足す側と読む側が別のスレッドでもよいように、原子変数だけで持つ（確保もロックもしない）
pub struct Hist {
    buckets: [AtomicU32; BUCKETS],
    over: AtomicU32,
    max_ns: AtomicU64,
}

/// 度数分布を読んだもの
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistSnap {
    pub count: u64,
    /// 中央値（µs。刻みの下の端＝0.1ms 刻みで切り捨て）。中央値が上限（40ms）より上なら None
    pub median_us: Option<u64>,
    pub max_us: u64,
}

impl Hist {
    pub fn new() -> Self {
        Self { buckets: std::array::from_fn(|_| AtomicU32::new(0)), over: AtomicU32::new(0), max_ns: AtomicU64::new(0) }
    }

    /// 間隔を1つ足す
    pub fn add(&self, ns: u64) {
        match self.buckets.get((ns / 1000 / STEP_US) as usize) {
            Some(b) => b.fetch_add(1, Ordering::Relaxed),
            None => self.over.fetch_add(1, Ordering::Relaxed),
        };
        self.max_ns.fetch_max(ns, Ordering::Relaxed);
    }

    /// 読んで 0 に戻す
    pub fn take(&self) -> HistSnap {
        let mut counts = [0u32; BUCKETS];
        for (c, b) in counts.iter_mut().zip(self.buckets.iter()) {
            *c = b.swap(0, Ordering::Relaxed);
        }
        let over = self.over.swap(0, Ordering::Relaxed) as u64;
        let max_ns = self.max_ns.swap(0, Ordering::Relaxed);
        let count = counts.iter().map(|&c| c as u64).sum::<u64>() + over;
        if count == 0 {
            return HistSnap::default();
        }
        // 小さいほうから数えて (count + 1) / 2 番目
        let want = count.div_ceil(2);
        let mut seen = 0u64;
        let mut median_us = None;
        for (i, &c) in counts.iter().enumerate() {
            seen += c as u64;
            if seen >= want {
                median_us = Some(i as u64 * STEP_US);
                break;
            }
        }
        HistSnap { count, median_us, max_us: max_ns / 1000 }
    }
}

impl Default for Hist {
    fn default() -> Self {
        Self::new()
    }
}

/// 帰りのブロックの異常（`Lane::pull_back`）。違う世代の帰りを捨てたもの（入り直すたびに必ず出る）は数えない
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReturnTally {
    /// 返ってこなかった（後ろのブロックが先に来た）ので、無音で埋めたブロック
    pub missing: u64,
    /// 通し番号は合うが、フレーム数か中身の長さが合わないので無音にしたブロック
    pub malformed: u64,
    /// 上の2つで無音にしたフレーム（頭の L で捨てる分は除く）
    pub silenced_frames: u64,
    /// 「動かし直しで無音」の印の付いたブロック（子がプラグインを動かし直していて、無音で返した）
    pub restarting: u64,
    /// 返るはずの無いブロック（送っていない・もう過ぎた通し番号）。捨てた
    pub unexpected: u64,
}

impl ReturnTally {
    pub fn add(&mut self, o: ReturnTally) {
        self.missing += o.missing;
        self.malformed += o.malformed;
        self.silenced_frames += o.silenced_frames;
        self.restarting += o.restarting;
        self.unexpected += o.unexpected;
    }
}

/// 入り直しの理由（`Reentries::note`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// 同期のずれが 20ms を超えた（`Control::Reenter`）
    Sync,
    /// 音声スレッドが 1 秒より長く止まった（`tick` の `rewarm`）
    Stall,
    /// 子が止まったので、受け渡しを外して素通りで入り直した（`drop_dead_links`）
    HostStopped,
    /// デバイスのストリームが止まった（抜けた・形式が変わった・Windows の既定が替わった）ので閉じた
    Device,
    /// 曲を手放した（壊れたファイルのデコードの失敗・部品の panic）
    Error,
    /// 曲の終わり・曲を開く・止める
    Track,
    Seek,
    Pause,
    /// 遅らせ量を変えた
    Delay,
    /// 受け渡しの付け外し・付け替え（L・レートが変わった・読み直す）・用意の待ち（司令塔から）
    Plugin,
}

/// 鳴っていた（門を開いていた）出力の入り直しの回数を、理由別に。門が無い間・閉じた出力の入り直しは数えない
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reentries {
    pub sync: u64,
    pub stall: u64,
    pub host_stopped: u64,
    pub device: u64,
    pub error: u64,
    pub track: u64,
    pub seek: u64,
    pub pause: u64,
    pub delay: u64,
    pub plugin: u64,
}

impl Reentries {
    pub fn note(&mut self, why: Why) {
        let c = match why {
            Why::Sync => &mut self.sync,
            Why::Stall => &mut self.stall,
            Why::HostStopped => &mut self.host_stopped,
            Why::Device => &mut self.device,
            Why::Error => &mut self.error,
            Why::Track => &mut self.track,
            Why::Seek => &mut self.seek,
            Why::Pause => &mut self.pause,
            Why::Delay => &mut self.delay,
            Why::Plugin => &mut self.plugin,
        };
        *c += 1;
    }

    /// 使う人の操作と曲の流れによらない入り直し（途切れに数える）：同期・音声スレッドの止まり・子が止まった・デバイス・曲を手放した
    pub fn unplanned(&self) -> u64 {
        self.sync + self.stall + self.host_stopped + self.device + self.error
    }
}

/// 起こし役の数え（`Waker::take_stats`）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WakerWatch {
    /// この間に動いていた起こし役のタイマーの種類（`TIMER_*` の OR。0 なら起こし役は動いていない）
    pub kinds: u8,
    /// タイマーが鳴った間隔
    pub timer: HistSnap,
    /// 帰りの合図で起きた回数
    pub signals: u64,
}

/// 高分解能の待てるタイマー（`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`）
pub const TIMER_HIGH_RES: u8 = 1;
/// ふつうの待てるタイマー（高分解能のものを作れなかった）
pub const TIMER_NORMAL: u8 = 2;
/// タイマーを作れず、帰りの合図だけで起きている
pub const TIMER_NONE: u8 = 4;

/// 出力1つぶん（1 分の間）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutputWatch {
    /// 枠の番号（ほかのログと同じく 0 から）
    pub slot: usize,
    /// この間に、プラグインを通して鳴らしていた（門を開いていた）
    pub plugin: bool,
    /// 出力のレート（鳴らした秒数を出すため。0 なら分からない）
    pub rate: u32,
    pub callback: CallbackTally,
    pub returns: ReturnTally,
    pub reentries: Reentries,
}

impl OutputWatch {
    /// 何も数えていない（行に出さない）
    pub fn is_empty(&self) -> bool {
        !self.plugin
            && self.callback == CallbackTally::default()
            && self.returns == ReturnTally::default()
            && self.reentries == Reentries::default()
    }

    /// 聞こえる途切れの数：途中の穴（コールバックの数）＋無音で埋めた帰り（ブロックの数）＋操作によらない入り直し（回数）
    fn dropouts(&self) -> u64 {
        self.callback.gaps + self.returns.missing + self.returns.malformed + self.reentries.unplanned()
    }
}

fn ms(us: u64) -> String {
    format!("{:.1}", us as f64 / 1000.0)
}

fn hist_text(h: &HistSnap) -> String {
    match h.median_us {
        _ if h.count == 0 => "none".to_string(),
        Some(m) => format!("{} ms median, {} ms max ({})", ms(m), ms(h.max_us), h.count),
        None => format!("over {} ms median, {} ms max ({})", ms(STEP_US * BUCKETS as u64), ms(h.max_us), h.count),
    }
}

/// ログの1行。先頭の `dropouts on plugin outputs N` が、プラグインを通した出力の聞こえる途切れの合計
/// （途中の穴＋無音で埋めた帰り＋操作によらない入り直し。鳴り始めの欠け・「動かし直しで無音」・操作と曲の流れの入り直しは入れない）
pub fn line(window_ns: u64, ahead_ms: u64, outputs: &[OutputWatch], waker: Option<WakerWatch>, woke: HistSnap) -> String {
    let dropouts: u64 = outputs.iter().filter(|o| o.plugin).map(|o| o.dropouts()).sum();
    let mut parts = vec![format!(
        "plugin watch ({:.1} s, ahead limit {ahead_ms} ms): dropouts on plugin outputs {dropouts}",
        window_ns as f64 / 1e9
    )];
    for o in outputs {
        let c = &o.callback;
        let played = if o.rate > 0 { format!("{:.1} s", c.played as f64 / o.rate as f64) } else { format!("{} frames", c.played) };
        let mut s = format!(
            "output {}{}: played {played}, gaps {} ({} frames), start gaps {} ({} frames)",
            o.slot,
            if o.plugin { " (plugin)" } else { "" },
            c.gaps,
            c.gap_frames,
            c.start_gaps,
            c.start_gap_frames
        );
        let r = &o.returns;
        if o.plugin || *r != ReturnTally::default() {
            s.push_str(&format!(
                ", returns missing {} / malformed {} ({} frames silenced) / restarting {} / unexpected {}",
                r.missing, r.malformed, r.silenced_frames, r.restarting, r.unexpected
            ));
        }
        let e = &o.reentries;
        s.push_str(&format!(
            ", re-entries sync {} / stall {} / host stopped {} / device {} / error {}, \
             by operation: track {} / seek {} / pause {} / delay {} / plugin {}",
            e.sync, e.stall, e.host_stopped, e.device, e.error, e.track, e.seek, e.pause, e.delay, e.plugin
        ));
        parts.push(s);
    }
    let w = waker.unwrap_or_default();
    let kind = if w.kinds == 0 {
        "off"
    } else if w.kinds & TIMER_HIGH_RES != 0 && w.kinds & !TIMER_HIGH_RES == 0 {
        "high-res timer"
    } else if w.kinds & TIMER_HIGH_RES == 0 && w.kinds & TIMER_NORMAL != 0 && w.kinds & TIMER_NONE == 0 {
        "normal timer"
    } else if w.kinds == TIMER_NONE {
        "no timer (return signals only)"
    } else {
        "mixed timers"
    };
    parts.push(format!("waker: {kind}, timer every {}, {} return signals", hist_text(&w.timer), w.signals));
    parts.push(format!("audio thread woke every {}", hist_text(&woke)));
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の `audio::watch`（9章の1 の数え。開発台帳の B25）
    use super::*;

    /// 中央値は 0.1ms 刻みの下の端、最大は刻まない。読むと 0 に戻る。40ms より上は「上」に数え、中央値がそこなら None
    #[test]
    fn hist_gives_median_and_max_and_resets() {
        let h = Hist::new();
        assert_eq!(h.take(), HistSnap::default());
        for ns in [1_950_000, 2_010_000, 2_040_000, 2_090_000, 15_600_000] {
            h.add(ns);
        }
        let s = h.take();
        assert_eq!(s.count, 5);
        assert_eq!(s.median_us, Some(2_000));
        assert_eq!(s.max_us, 15_600);
        assert_eq!(h.take(), HistSnap::default());
        // 偶数個なら小さいほうの真ん中
        h.add(1_000_000);
        h.add(3_000_000);
        assert_eq!(h.take().median_us, Some(1_000));
        // 上限より上
        h.add(50_000_000);
        h.add(60_000_000);
        h.add(2_000_000);
        let s = h.take();
        assert_eq!((s.count, s.median_us, s.max_us), (3, None, 60_000));
        assert!(hist_text(&s).starts_with("over 40.0 ms median, 60.0 ms max (3)"));
    }

    /// 入り直しの理由：同期・音声スレッドの止まり・子が止まった・デバイス・曲を手放した、だけが途切れに数える
    #[test]
    fn only_unplanned_reentries_are_dropouts() {
        let mut r = Reentries::default();
        for w in [Why::Track, Why::Seek, Why::Pause, Why::Delay, Why::Plugin] {
            r.note(w);
        }
        assert_eq!(r.unplanned(), 0);
        for w in [Why::Sync, Why::Stall, Why::HostStopped, Why::Device, Why::Error] {
            r.note(w);
        }
        assert_eq!(r.unplanned(), 5);
        assert_eq!(r, Reentries { sync: 1, stall: 1, host_stopped: 1, device: 1, error: 1, track: 1, seek: 1, pause: 1, delay: 1, plugin: 1 });
    }

    /// 1行：プラグインを通した出力の途切れ（途中の穴＋無音で埋めた帰り＋操作によらない入り直し）を頭に出す。鳴り始めの欠け・
    /// 「動かし直しで無音」・操作と曲の流れの入り直しは頭の数に入れない。プラグインの無い出力の穴と入り直しも頭の数に入れない
    /// （並べて見るだけ）。デバイスの名前は入らない
    #[test]
    fn line_reads_dropouts_first() {
        let plugin = OutputWatch {
            slot: 1,
            plugin: true,
            rate: 48_000,
            callback: CallbackTally { gaps: 2, gap_frames: 300, start_gaps: 1, start_gap_frames: 480, played: 2_880_000 },
            returns: ReturnTally { missing: 1, malformed: 0, silenced_frames: 480, restarting: 3, unexpected: 0 },
            reentries: Reentries { sync: 1, stall: 1, track: 2, plugin: 4, ..Default::default() },
        };
        let plain = OutputWatch {
            slot: 0,
            plugin: false,
            rate: 44_100,
            callback: CallbackTally { gaps: 5, gap_frames: 10, start_gaps: 0, start_gap_frames: 0, played: 441_000 },
            returns: ReturnTally::default(),
            reentries: Reentries { device: 1, seek: 1, ..Default::default() },
        };
        let waker = WakerWatch {
            kinds: TIMER_HIGH_RES,
            timer: HistSnap { count: 29_990, median_us: Some(2_000), max_us: 3_400 },
            signals: 6_000,
        };
        let woke = HistSnap { count: 31_000, median_us: Some(1_900), max_us: 4_300 };
        let l = line(60_000_000_000, 50, &[plugin, plain], Some(waker), woke);
        assert_eq!(
            l,
            "plugin watch (60.0 s, ahead limit 50 ms): dropouts on plugin outputs 5; \
             output 1 (plugin): played 60.0 s, gaps 2 (300 frames), start gaps 1 (480 frames), \
             returns missing 1 / malformed 0 (480 frames silenced) / restarting 3 / unexpected 0, \
             re-entries sync 1 / stall 1 / host stopped 0 / device 0 / error 0, \
             by operation: track 2 / seek 0 / pause 0 / delay 0 / plugin 4; \
             output 0: played 10.0 s, gaps 5 (10 frames), start gaps 0 (0 frames), \
             re-entries sync 0 / stall 0 / host stopped 0 / device 1 / error 0, \
             by operation: track 0 / seek 1 / pause 0 / delay 0 / plugin 0; \
             waker: high-res timer, timer every 2.0 ms median, 3.4 ms max (29990), 6000 return signals; \
             audio thread woke every 1.9 ms median, 4.3 ms max (31000)"
        );
        // 起こし役がいない・タイマーを作れなかった・種類が混ざった
        assert!(line(1, 50, &[], None, HistSnap::default()).contains("waker: off, timer every none, 0 return signals"));
        let none = WakerWatch { kinds: TIMER_NONE, signals: 4, ..Default::default() };
        assert!(line(1, 50, &[], Some(none), HistSnap::default()).contains("waker: no timer (return signals only)"));
        let normal = WakerWatch { kinds: TIMER_NORMAL, ..Default::default() };
        assert!(line(1, 50, &[], Some(normal), HistSnap::default()).contains("waker: normal timer"));
        let mixed = WakerWatch { kinds: TIMER_HIGH_RES | TIMER_NONE, ..Default::default() };
        assert!(line(1, 50, &[], Some(mixed), HistSnap::default()).contains("waker: mixed timers"));
    }
}
