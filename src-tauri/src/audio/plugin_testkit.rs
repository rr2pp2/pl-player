//! 2段目の結合テストの組み立て（`tests\plugin_host.rs`）。機能 `test-support` とテストのときだけ入る（配る版には入らない）。
//! デバイスは開かない（`OutputStream::test_pair`。コールバックの代わりにテストが出力の輪を読む）。子は本物
//! （`plugins::supervisor` で立てた `--pl-plugin-host`）。
//!
//! - `LaneRig`：出力1本（Lane）を、決まった中身の曲（曲のフレーム n の値が左 n・右 −n）で回す。
//!   `song_start` の音が門のフレームで鳴るか（L の消し方が端から端まで合うか）を見る
//! - `ThreadRig`：音声スレッドの中身（`thread.rs`）を出力1つで回す。子が止まったら素通りに戻り、鳴り続けるかを見る。
//!   音の穴（出力の輪が足りずに無音で出したフレーム）が出たら `step` が落ちる。穴が出てよい区間は、テストが
//!   `allow_holes`／`forbid_holes` で挟む（開発台帳の B14）
//! - `RealtimeRig`：音声スレッドの中身を実時間で回す（起こし役も本物。デバイスの代わりのスレッドが 10ms ごとに読む）。
//!   プラグインの仕様 9章の2・3 の計測（`tests\plugin_measure.rs`）

use std::time::{Duration, Instant};

use super::lane::{Lane, Phase};
use super::output::{OutputStream, TestSink};
use super::plugin_link::PluginLink;
use super::song_ring::SongRing;
use super::sync::Gate;

pub use super::thread::rig::ThreadRig;
/// 実時間で回す組み立て（プラグインの仕様 9章の2・3 の計測。`tests\plugin_measure.rs`）
pub use super::thread::rig::{Callback, LaneProbe, RealtimeRig, Tick};

/// 出力のレート（曲も同じレート。変換器はそのまま通す）
pub const RATE: u32 = 48_000;
/// 出力のフレーム 0 が鳴る時刻
const T0: u64 = 1_000_000_000;
/// 今（出力のフレーム 48,000）
const NOW: u64 = 2_000_000_000;
/// 門のフレーム（今から 80ms 先）
pub const GATE: u64 = 48_000 + 3_840;
/// 曲の長さ（フレーム）
pub const SONG_FRAMES: i64 = 100_000;

fn ns_of(frame: u64) -> u64 {
    T0 + frame * 1_000_000_000 / RATE as u64
}

pub struct LaneRig {
    lane: Lane,
    sink: TestSink,
    ring: SongRing,
}

impl LaneRig {
    /// 門を `GATE` で開き、曲の `song_start` から鳴らす
    pub fn new(link: Option<PluginLink>, song_start: f64) -> Self {
        Self::build(link, song_start, false)
    }

    /// 曲を読み切った印つき（曲の終わりの押し出しを見る。曲の最後のフレームは `SONG_FRAMES` − 1）
    pub fn ending(link: Option<PluginLink>, song_start: f64) -> Self {
        Self::build(link, song_start, true)
    }

    fn build(link: Option<PluginLink>, song_start: f64, eof: bool) -> Self {
        let (stream, mut sink) = OutputStream::test_pair(RATE, 2);
        sink.feed_timing(T0, 1000);
        let mut lane = Lane::new(stream, link);
        lane.poll();
        assert_eq!(lane.phase, Phase::Idle);
        let mut ring = SongRing::new(RATE, 0);
        let v: Vec<f32> = (0..SONG_FRAMES).flat_map(|n| [n as f32, -(n as f32)]).collect();
        assert_eq!(ring.push(&v), SONG_FRAMES as usize);
        if eof {
            ring.set_eof();
        }
        let gate = Gate { k_start: GATE, t_start_ns: ns_of(GATE) as f64, song_start };
        assert!(lane.arm(gate, RATE, 0.0, NOW));
        Self { lane, sink, ring }
    }

    /// プラグインを通しているか
    pub fn plugin_on(&self) -> bool {
        self.lane.plugin_on()
    }

    /// 曲の終わりの押し出しがまだ（鳴らしていて、プラグインを通していて、終わり＋L まで返っていない）
    pub fn push_out_missing(&self) -> bool {
        self.lane.push_out_missing()
    }

    /// 出力の輪の最初のフレームが鳴るフレーム（門のフレームになるはず）
    pub fn first_frame(&self) -> Option<u64> {
        self.sink.base()
    }

    /// 出力の輪から `frames` フレーム以上を受け取るまで回す（受け取った分だけ先へ送る。先に書く量はコールバックが読んだ所から数える）。
    /// 子の返事を待つので、実時間で最大 `timeout` かかる。受け取った音（左右を交互に）を返す
    pub fn collect(&mut self, frames: usize, timeout: Duration) -> Vec<f32> {
        let mut out = Vec::new();
        let end = Instant::now() + timeout;
        while out.len() < frames * 2 && Instant::now() < end {
            self.lane.fill(&self.ring);
            let got = self.sink.drain();
            if got.is_empty() {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            out.extend(got);
        }
        out
    }
}
