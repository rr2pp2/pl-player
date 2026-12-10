//! 出力（cpal / WASAPI）。v3.8.0 で、出力を最大3つ同時に開けるように作り直した（仕様 13.1・13.5）。
//!
//! 音声スレッドとは、出力ごとの受け渡しの輪（rtrb のリングバッファ・0.5 秒）と原子変数だけでつながる。
//! **コールバックの中ではロック・メモリの確保・ログ出力をしない**（3.7.0 と同じ決まり）。
//!
//! - 開始時刻の門（13.1 の6）：音声スレッドが「輪の最初のサンプルを鳴らすフレーム番号」（`base`）を決めてから書く。
//!   コールバックは自分が書くフレームの番号を数え、`base` より前は無音、遅れたら遅れた分を読み捨てる。
//!   輪が空になった（デコードが間に合わない）ときも、後で読み捨てて合わせ直すので、ずれない
//! - 世代番号（13.1 の6）：シーク・曲の切り替え・一時停止では、音声スレッドが世代を上げ、コールバックが輪を空にして
//!   世代を返す。3.7.0 の `flush` は Mutex を握り、コールバックは `try_lock` に失敗すると数えずに無音を出していた（通し番号が狂う）
//! - メーター（13.5 の13）：音量を掛けたあと・±1 に切り詰める前の左右の最大を、原子変数に fetch_max で溜める
//! - 時刻の記録：コールバックごとに（そのコールバックの最初のフレームの番号, callback, playback）を音声スレッドへ渡す
//! - 音の穴の数え（プラグインの仕様 9章の1。開発台帳の B25）：門のあと・一時停止でないのに輪が足りず無音で出したフレームを、
//!   枠ごとの原子変数（`CallbackCounts`）に fetch_add で足す。この門で最初の音を出す前の穴（鳴り始めの欠け）は別に数える

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, I24};
use crossbeam_channel::Sender;
use rtrb::{Consumer, Producer, RingBuffer};

use super::devices;
use super::engine::Internal;
use super::sync::{qpc_now_ns, tuning};

/// 出力先の数（仕様 2.1）
pub const SLOTS: usize = 3;

/// 枠ごとの、出力が変わっても引き継ぐ値（音量とメーター）。画面のメーターはここから読む
pub struct SlotShared {
    gain_bits: AtomicU32,
    peak: [AtomicU32; 2],
    /// 音の穴の数え（9章の1）。コールバックが足し、音声スレッドが1分ごとに読んで 0 に戻す
    pub counts: CallbackCounts,
}

impl SlotShared {
    fn new(gain: f32) -> Self {
        Self {
            gain_bits: AtomicU32::new(gain.to_bits()),
            peak: [AtomicU32::new(0), AtomicU32::new(0)],
            counts: CallbackCounts::default(),
        }
    }
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }
}

/// 全部の出力が共有する値（一時停止と、枠ごとの音量・メーター）
pub struct OutputBank {
    pub paused: AtomicBool,
    pub slots: [SlotShared; SLOTS],
}

impl OutputBank {
    pub fn new() -> Self {
        Self { paused: AtomicBool::new(true), slots: [SlotShared::new(0.0), SlotShared::new(0.0), SlotShared::new(0.0)] }
    }

    /// 実際に掛ける倍率（司令塔が「全体 × 出力ごと」の2乗やミュートを済ませた値）
    pub fn set_gain(&self, slot: usize, gain: f32) {
        if let Some(s) = self.slots.get(slot) {
            let g = if gain.is_finite() { gain.clamp(0.0, 4.0) } else { 0.0 };
            s.gain_bits.store(g.to_bits(), Ordering::Relaxed);
        }
    }

    /// メーターの値（左右の最大。1.0 がフルスケール）を読んで 0 に戻す（13.5 の13）
    pub fn take_peaks(&self) -> [[f32; 2]; SLOTS] {
        let mut out = [[0.0f32; 2]; SLOTS];
        for (o, s) in out.iter_mut().zip(self.slots.iter()) {
            for (v, cell) in o.iter_mut().zip(s.peak.iter()) {
                *v = f32::from_bits(cell.swap(0, Ordering::Relaxed));
            }
        }
        out
    }

    /// 音の穴の数え（9章の1）を枠ごとに読んで 0 に戻す
    pub fn take_counts(&self) -> [CallbackTally; SLOTS] {
        std::array::from_fn(|i| self.slots[i].counts.take())
    }
}

/// コールバック1回ぶんの結果（9章の1 の数えに使う）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Rendered {
    /// 輪から読んで書いたフレーム
    pub played: usize,
    /// 音の穴：門より後なのに、輪が足りずに書かなかった（無音で出した）フレーム。門より前・一時停止中・門の無い間は数えない
    pub hole: usize,
    /// その穴は、この門で最初の音を出す前のもの（鳴り始めの欠け。門を開いた直後・入り直し・途中参加で、
    /// 頭の L と先に書く量を通しきれなかった分）。穴が無ければ false
    pub before_first: bool,
}

/// 音の穴の数え（プラグインの仕様 9章の1。開発台帳の B25）。**コールバックは `note` で原子変数に足すだけ**
/// （確保・ロック・ログ・システムコールをしない）
#[derive(Debug, Default)]
pub struct CallbackCounts {
    /// 途中の穴：この門で音を出し始めたあとの穴（穴の出たコールバックの数とフレーム数）
    gaps: AtomicU64,
    gap_frames: AtomicU64,
    /// 鳴り始めの欠け：この門で最初の音を出す前の穴
    start_gaps: AtomicU64,
    start_gap_frames: AtomicU64,
    /// 輪から読んで鳴らしたフレーム（その間、実際に鳴っていたかを見るため）
    played: AtomicU64,
}

/// `CallbackCounts` を読んだもの
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallbackTally {
    pub gaps: u64,
    pub gap_frames: u64,
    pub start_gaps: u64,
    pub start_gap_frames: u64,
    pub played: u64,
}

impl CallbackCounts {
    /// コールバック1回ぶんを足す（コールバックの中から呼ぶ。原子変数だけ）
    pub(crate) fn note(&self, r: Rendered) {
        if r.played > 0 {
            self.played.fetch_add(r.played as u64, Ordering::Relaxed);
        }
        if r.hole > 0 {
            let (n, f) = if r.before_first { (&self.start_gaps, &self.start_gap_frames) } else { (&self.gaps, &self.gap_frames) };
            n.fetch_add(1, Ordering::Relaxed);
            f.fetch_add(r.hole as u64, Ordering::Relaxed);
        }
    }

    /// 読んで 0 に戻す（音声スレッド）
    pub fn take(&self) -> CallbackTally {
        CallbackTally {
            gaps: self.gaps.swap(0, Ordering::Relaxed),
            gap_frames: self.gap_frames.swap(0, Ordering::Relaxed),
            start_gaps: self.start_gaps.swap(0, Ordering::Relaxed),
            start_gap_frames: self.start_gap_frames.swap(0, Ordering::Relaxed),
            played: self.played.swap(0, Ordering::Relaxed),
        }
    }
}

impl Default for OutputBank {
    fn default() -> Self {
        Self::new()
    }
}

/// メーターに溜める値。数でない値（NaN・無限）は 0（13.5 の13）
pub fn meter_value(v: f32) -> f32 {
    let a = v.abs();
    if a.is_finite() {
        a
    } else {
        0.0
    }
}

/// 原子変数に「大きいほう」を残す。0 以上の有限の f32 はビットの並びの大小と値の大小が同じなので、u32 の fetch_max でよい
pub fn store_peak(cell: &AtomicU32, v: f32) {
    let v = meter_value(v);
    if v > 0.0 {
        cell.fetch_max(v.to_bits(), Ordering::Relaxed);
    }
}

/// コールバック1回ぶんの時刻の記録
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub frames_before: u64,
    pub callback_ns: u64,
    pub playback_ns: u64,
}

/// コールバックと音声スレッドが共有する、ストリーム1本ぶんの値
struct StreamShared {
    /// 音声スレッドが上げる世代（輪を空にしてほしい）
    gen: AtomicU64,
    /// コールバックが空にし終えた世代
    acked: AtomicU64,
    /// この世代の輪の最初のサンプルを鳴らすフレーム番号。`NO_BASE` なら何も鳴らさない
    base: AtomicU64,
    /// コールバックが次に読み始めるフレーム（出力のフレーム番号）と、最後のコールバックの長さ（フレーム。0 はまだ来ていない）。
    /// コールバックは書くだけ。音声スレッドが、強いリセットの門でいつまで待てるかを見る（プラグインの仕様 3.7）
    read_next: AtomicU64,
    read_len: AtomicU64,
}

impl StreamShared {
    fn new() -> Self {
        Self {
            gen: AtomicU64::new(0),
            acked: AtomicU64::new(0),
            base: AtomicU64::new(NO_BASE),
            read_next: AtomicU64::new(0),
            read_len: AtomicU64::new(0),
        }
    }
}

const NO_BASE: u64 = u64::MAX;

/// 開けなかった理由（6.4 の「切断中」と「開けません」の見分け。13.5 の7）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenFail {
    /// 一覧に無い（切断中）
    NotFound,
    /// このデバイスの形式は使えません
    Format(String),
    /// ほかのアプリが独り占めしています
    Busy(String),
    /// このデバイスを開けませんでした
    Other(String),
}

impl OpenFail {
    fn from_cpal(kind: cpal::ErrorKind, msg: String) -> Self {
        match kind {
            cpal::ErrorKind::DeviceNotAvailable => OpenFail::NotFound,
            cpal::ErrorKind::UnsupportedConfig => OpenFail::Format(msg),
            cpal::ErrorKind::DeviceBusy => OpenFail::Busy(msg),
            _ => OpenFail::Other(msg),
        }
    }
    pub fn detail(&self) -> &str {
        match self {
            OpenFail::NotFound => "not found",
            OpenFail::Format(s) | OpenFail::Busy(s) | OpenFail::Other(s) => s,
        }
    }
}

/// 開いている出力1本（音声スレッドが持つ。開くのは別のスレッドで、開けたものを音声スレッドへ渡す）
pub struct OutputStream {
    /// 開いたストリーム。テストで作る出力（`test_pair`）だけ None（デバイスを開かない）
    stream: Option<cpal::Stream>,
    producer: Producer<f32>,
    timing: Consumer<Timing>,
    shared: Arc<StreamShared>,
    pub rate: u32,
    pub channels: usize,
    capacity: usize,
    /// エラーの知らせがどのストリームのものかを見分ける番号
    pub serial: u64,
    /// 開いたデバイスの ID（既定のデバイスで開いたときは、そのときの既定の ID）
    pub resolved_id: Option<String>,
    pub name: String,
    /// 自動のアイコン（headphones / speaker / stream）
    pub kind: &'static str,
    /// 自前の QPC と `stream.now()` の差（ns。13.1 の2）
    pub now_diff_ns: i64,
    gen: u64,
}

impl std::fmt::Debug for OutputStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputStream")
            .field("serial", &self.serial)
            .field("rate", &self.rate)
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

impl OutputStream {
    /// デバイスを、その既定の形式（ミックスの形式）のまま開く（13.5 の7）。`device_id` が None なら既定のデバイス
    pub fn open(
        device_id: Option<&str>,
        slot: usize,
        serial: u64,
        bank: Arc<OutputBank>,
        internal: Sender<Internal>,
    ) -> Result<Self, OpenFail> {
        let device = devices::find_output(device_id).ok_or(OpenFail::NotFound)?;
        let name = devices::device_name(&device);
        let kind = devices::device_kind(&device);
        let resolved_id = devices::device_id(&device);
        let supported = device
            .default_output_config()
            .map_err(|e| OpenFail::from_cpal(e.kind(), format!("default_output_config: {e}")))?;
        let rate = supported.sample_rate();
        let channels = supported.channels() as usize;
        if channels == 0 || rate == 0 {
            return Err(OpenFail::Format(format!("{channels} ch / {rate} Hz")));
        }
        let config = cpal::StreamConfig {
            channels: supported.channels(),
            sample_rate: rate,
            buffer_size: cpal::BufferSize::Default,
        };
        // 0.5 秒ぶんの輪（13.1 の5：出力の輪は太らせない）
        let capacity = (rate as usize / 2).max(4096) * channels;
        let (producer, consumer) = RingBuffer::<f32>::new(capacity);
        let (timing_tx, timing_rx) = RingBuffer::<Timing>::new(1024);
        let shared = Arc::new(StreamShared::new());
        let p = CallbackParts {
            channels,
            fade_frames: (rate as u64 * tuning::FADE_IN_MS as u64 / 1000).max(1),
            slot,
            serial,
            shared: shared.clone(),
            bank,
            consumer,
            timing: timing_tx,
        };
        let format = supported.sample_format();
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, p, internal),
            SampleFormat::F64 => build::<f64>(&device, &config, p, internal),
            SampleFormat::I16 => build::<i16>(&device, &config, p, internal),
            SampleFormat::I24 => build::<I24>(&device, &config, p, internal),
            SampleFormat::I32 => build::<i32>(&device, &config, p, internal),
            SampleFormat::I64 => build::<i64>(&device, &config, p, internal),
            SampleFormat::U8 => build::<u8>(&device, &config, p, internal),
            // U16 などは WASAPI の既定の形式からは出てこない（cpal device.rs 217-252行）
            other => Err(OpenFail::Format(format!("unsupported device sample format: {other:?}"))),
        }?;
        stream.play().map_err(|e| OpenFail::from_cpal(e.kind(), format!("stream play: {e}")))?;
        let q1 = qpc_now_ns();
        let now = stream.now().as_nanos().min(u64::MAX as u128) as u64;
        let q2 = qpc_now_ns();
        let now_diff_ns = (q1 / 2 + q2 / 2) as i64 - now as i64;
        Ok(Self {
            stream: Some(stream),
            producer,
            timing: timing_rx,
            shared,
            rate,
            channels,
            capacity,
            serial,
            resolved_id,
            name,
            kind,
            now_diff_ns,
            gen: 0,
        })
    }

    /// 自前の QPC と cpal の時刻がそろっているか（13.1 の2）
    pub fn clock_matches(&self) -> bool {
        (self.now_diff_ns.unsigned_abs() as f64) < tuning::QPC_STREAM_TOLERANCE_MS * 1e6
    }

    /// 輪の空き（フレーム）
    pub fn free_frames(&self) -> usize {
        self.producer.slots() / self.channels.max(1)
    }

    pub fn capacity_frames(&self) -> usize {
        self.capacity / self.channels.max(1)
    }

    /// 入るだけ入れて、入れたサンプル数を返す
    pub fn push(&mut self, samples: &[f32]) -> usize {
        let (pushed, _rest) = self.producer.push_partial_slice(samples);
        pushed.len()
    }

    /// 輪を空にしてもらう（世代を上げる）。鳴らす予定も消す
    pub fn request_flush(&mut self) {
        self.shared.base.store(NO_BASE, Ordering::Release);
        self.gen += 1;
        self.shared.gen.store(self.gen, Ordering::Release);
    }

    /// コールバックが空にし終えたか
    pub fn flush_done(&self) -> bool {
        self.shared.acked.load(Ordering::Acquire) == self.gen
    }

    /// この世代の輪の最初のサンプルを、フレーム `k` から鳴らす。書く前に呼ぶ
    pub fn set_base(&self, k: u64) {
        self.shared.base.store(k, Ordering::Release);
    }

    /// コールバックが門のフレーム `k` に近づいた：次のコールバックが読み始めるフレーム＋その長さ＋`margin` が `k` に届いた
    /// （そろそろ `k` を読む）。コールバックがまだ一度も来ていなければ false（プラグインの仕様 3.7 の強いリセットの門）
    pub fn callback_near(&self, k: u64, margin: u64) -> bool {
        let next = self.shared.read_next.load(Ordering::Acquire);
        let len = self.shared.read_len.load(Ordering::Relaxed);
        len > 0 && next.saturating_add(len).saturating_add(margin) >= k
    }

    /// 次のコールバックが読み始めるフレーム＋その長さ（コールバックがまだ一度も来ていなければ None）。強いリセットの門で、
    /// デバイスがどれだけ先を読むかを見るため（プラグインの仕様 3.7。`Lane::note_reach`）
    pub fn callback_reach(&self) -> Option<u64> {
        let next = self.shared.read_next.load(Ordering::Acquire);
        let len = self.shared.read_len.load(Ordering::Relaxed);
        (len > 0).then(|| next.saturating_add(len))
    }

    /// コールバックの時刻の記録を取り出す
    pub fn drain_timing(&mut self, mut f: impl FnMut(Timing)) {
        while let Ok(t) = self.timing.pop() {
            f(t);
        }
    }

    /// 止める（デバイスを手放すのは drop のとき）
    pub fn pause_stream(&self) {
        if let Some(s) = &self.stream {
            let _ = s.pause();
        }
    }

    /// テストだけ：デバイスを開かない出力と、コールバックの代わりにその輪を読む口（プラグインの仕様 10.1 の `audio::lane`）。
    /// 2段目の結合テスト（`audio::plugin_testkit`）も使うので、機能 `test-support` のときも入る（配る版には入らない）
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn test_pair(rate: u32, channels: usize) -> (Self, TestSink) {
        let capacity = (rate as usize / 2).max(4096) * channels;
        let (producer, consumer) = RingBuffer::<f32>::new(capacity);
        let (timing_tx, timing_rx) = RingBuffer::<Timing>::new(4096);
        let shared = Arc::new(StreamShared::new());
        let s = Self {
            stream: None,
            producer,
            timing: timing_rx,
            shared: shared.clone(),
            rate,
            channels,
            capacity,
            serial: 0,
            resolved_id: None,
            name: String::new(),
            kind: "speaker",
            now_diff_ns: 0,
            gen: 0,
        };
        let device = Renderer::new(channels, 1);
        (s, TestSink { consumer, timing: timing_tx, shared, channels, rate, device, counts: None })
    }
}

/// テストだけ：`OutputStream::test_pair` の、コールバックの側の代わり
#[cfg(any(test, feature = "test-support"))]
pub(crate) struct TestSink {
    consumer: Consumer<f32>,
    timing: Producer<Timing>,
    shared: Arc<StreamShared>,
    // 読むのは `frames` だけ（ユニットテストだけが使う。結合テストの組み立てでは使わない）
    #[cfg_attr(not(test), allow(dead_code))]
    channels: usize,
    rate: u32,
    /// 本物のコールバックの中身（`render` で使う。開発台帳の B13）
    device: Renderer,
    /// 本物のコールバックと同じく、音の穴を数える枠（`count_into`。9章の1。開発台帳の B25）
    counts: Option<(Arc<OutputBank>, usize)>,
}

#[cfg(any(test, feature = "test-support"))]
impl TestSink {
    /// 10ms ごとのコールバックの記録を `count` 回ぶん足す（`start_ns` にフレーム 0 が鳴る。出力の遅れは 0）
    pub(crate) fn feed_timing(&mut self, start_ns: u64, count: u64) {
        let per = (self.rate / 100) as u64;
        for i in 0..count {
            let t = start_ns + i * 10_000_000;
            let _ = self.timing.push(Timing { frames_before: i * per, callback_ns: t, playback_ns: t });
        }
    }
    /// 時刻の記録を1つ足す（`frames_before` は、次に `render` が書くフレーム。`render` の前に呼ぶ。
    /// cpal の知らせと実際に鳴る時刻を別々に作るテストのため。開発台帳の B15）
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn push_timing(&mut self, callback_ns: u64, playback_ns: u64) {
        let _ = self.timing.push(Timing { frames_before: self.device.frames_total, callback_ns, playback_ns });
    }
    /// `render` と同じく本物のコールバックの中身で `n` フレームぶん書き、書かなかったフレームも無音にして、左の音だけを返す
    /// （並びの位置がフレームの番号と合う。開発台帳の B15）
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn render_left(&mut self, n: usize) -> Vec<f32> {
        let ch = self.channels.max(1);
        let mut left = vec![0.0f32; n];
        let r = self.device.render(n, &self.shared, false, 1.0, &mut self.consumer, &mut |i, v| {
            if i % ch == 0 {
                left[i / ch] = v;
            }
        });
        self.note(r);
        left
    }
    /// ここから、本物のコールバックと同じく、音の穴を枠 `slot` の数え（`OutputBank` の `CallbackCounts`）に足す
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn count_into(&mut self, bank: Arc<OutputBank>, slot: usize) {
        self.counts = Some((bank, slot));
    }
    fn note(&self, r: Rendered) {
        if let Some((bank, slot)) = &self.counts {
            bank.slots[*slot].counts.note(r);
        }
    }
    /// コールバックが輪を空にして世代を返したことにする
    pub(crate) fn ack_flush(&mut self) {
        let all = self.consumer.slots();
        if let Ok(c) = self.consumer.read_chunk(all) {
            c.commit_all();
        }
        self.shared.acked.store(self.shared.gen.load(Ordering::Acquire), Ordering::Release);
    }
    /// 輪の最初のサンプルを鳴らすフレーム（決まっていなければ None）
    pub(crate) fn base(&self) -> Option<u64> {
        let b = self.shared.base.load(Ordering::Acquire);
        (b != NO_BASE).then_some(b)
    }
    /// 輪の中身を全部取り出す（左右を交互に。出力のチャンネル数が 2 のとき）
    pub(crate) fn drain(&mut self) -> Vec<f32> {
        let all = self.consumer.slots();
        let mut out = Vec::with_capacity(all);
        if let Ok(c) = self.consumer.read_chunk(all) {
            let (a, b) = c.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            c.commit_all();
        }
        out
    }
    /// 輪に入っているフレーム数
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn frames(&self) -> usize {
        self.consumer.slots() / self.channels.max(1)
    }
    /// 輪から `frames` フレームまでを取り出す（コールバックがそれだけ読んだことにする。輪に無ければ有るだけ）
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn read(&mut self, frames: usize) -> Vec<f32> {
        let n = (frames * self.channels.max(1)).min(self.consumer.slots());
        let mut out = Vec::with_capacity(n);
        if let Ok(c) = self.consumer.read_chunk(n) {
            let (a, b) = c.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            c.commit_all();
        }
        out
    }
    /// 本物のコールバックの中身（`Renderer`）を、次に書くフレームを `frame` にして使い始める（開発台帳の B13）
    pub(crate) fn start_device(&mut self, frame: u64) {
        self.device.frames_total = frame;
    }
    /// 本物のコールバックの中身（`Renderer`）で `n` フレームぶん書く（門・遅れた分の読み捨て・世代を空にして返すのは
    /// コールバックと同じ。音量 1・フェードなし）。輪から読んで書いたフレームの音（左右を交互に）を `out` に足し、
    /// 門より後なのに輪が足りずに無音で出したフレーム数（音の穴）を返す（開発台帳の B13）。
    /// 穴は書いたフレームを外から見て数え、本物のコールバックが数える穴（`Rendered::hole`。9章の1・B25）と同じかを毎回確かめる
    pub(crate) fn render(&mut self, n: usize, out: &mut Vec<f32>) -> usize {
        let ch = self.channels.max(1);
        let first = self.device.frames_total;
        let mut buf = vec![0.0f32; n * ch];
        let mut wrote = vec![false; n];
        let r = self.device.render(n, &self.shared, false, 1.0, &mut self.consumer, &mut |i, v| {
            buf[i] = v;
            wrote[i / ch] = true;
        });
        self.note(r);
        for (i, w) in wrote.iter().enumerate() {
            if *w {
                out.extend_from_slice(&buf[i * ch..(i + 1) * ch]);
            }
        }
        let base = self.shared.base.load(Ordering::Acquire);
        let holes = if base == NO_BASE { 0 } else { (0..n).filter(|&i| first + i as u64 >= base && !wrote[i]).count() };
        assert_eq!(holes, r.hole, "the callback counted a different hole than the frames it wrote ({r:?})");
        assert_eq!(wrote.iter().filter(|w| **w).count(), r.played, "played frames ({r:?})");
        holes
    }
}

/// コールバックに渡す部品
struct CallbackParts {
    channels: usize,
    fade_frames: u64,
    slot: usize,
    serial: u64,
    shared: Arc<StreamShared>,
    bank: Arc<OutputBank>,
    consumer: Consumer<f32>,
    timing: Producer<Timing>,
}

/// 1回ぶんのコールバックの中身（型に依らない部分）。`out` に鳴らす値（音量を掛けたあと・切り詰める前）を書く。
/// テストできるように、cpal の型から切り離している
struct Renderer {
    channels: usize,
    fade_frames: u64,
    frames_total: u64,
    acked: u64,
    popped: u64,
    /// 音を上げ始めるフレーム（門の base。遅れて入って読み捨てたときは、読み捨てたあとの最初のフレーム）
    fade_origin: u64,
    /// 最後に見た base（変わったら新しい門）
    last_base: u64,
    /// この門（世代と base）で、輪から音を出した。出す前の穴は「鳴り始めの欠け」として別に数える（9章の1。開発台帳の B25）
    heard: bool,
}

impl Renderer {
    fn new(channels: usize, fade_frames: u64) -> Self {
        Self { channels, fade_frames, frames_total: 0, acked: 0, popped: 0, fade_origin: 0, last_base: NO_BASE, heard: false }
    }

    /// 書かなかったフレーム `hole` を、穴として返す（音を出していなければ鳴り始めの欠け）
    fn missed(&self, hole: usize) -> Rendered {
        Rendered { played: 0, hole, before_first: hole > 0 && !self.heard }
    }

    /// `n` フレームぶんを `put(フレームの中の位置, サンプルの値)` で書く。書かない所は呼び出し側が無音で埋めておく。
    /// 書いたフレームと、門より後なのに輪が足りずに書かなかったフレーム（音の穴）を返す（9章の1。開発台帳の B25）。
    /// 一時停止中・門の無い間（`NO_BASE`：入り直し・曲の切り替え・シーク・曲の終わりのあと・開いた直後）・門より前は穴にしない
    fn render(
        &mut self,
        n: usize,
        shared: &StreamShared,
        paused: bool,
        gain: f32,
        consumer: &mut Consumer<f32>,
        put: &mut dyn FnMut(usize, f32),
    ) -> Rendered {
        let ch = self.channels.max(1);
        let p = self.frames_total;
        self.frames_total += n as u64;
        // 次に読み始めるフレームと、この回の長さを知らせる（原子変数に書くだけ。プラグインの仕様 3.7 の強いリセットの門）
        shared.read_len.store(n as u64, Ordering::Relaxed);
        shared.read_next.store(self.frames_total, Ordering::Release);
        let gen = shared.gen.load(Ordering::Acquire);
        if gen != self.acked {
            let all = consumer.slots();
            if let Ok(chunk) = consumer.read_chunk(all) {
                chunk.commit_all();
            }
            self.popped = 0;
            self.acked = gen;
            self.last_base = NO_BASE;
            self.heard = false;
            shared.acked.store(gen, Ordering::Release);
        }
        if paused {
            return Rendered::default();
        }
        // 輪の中身を先に見てから base を読む（書く側は base を決めてから書く）
        let mut avail = (consumer.slots() / ch) as u64;
        let base = shared.base.load(Ordering::Acquire);
        if base == NO_BASE {
            return Rendered::default();
        }
        if base != self.last_base {
            self.last_base = base;
            self.fade_origin = base;
            self.heard = false;
        }
        // このコールバックの中で、門のフレームの位置（これより前は穴に数えない）
        let gate = base.saturating_sub(p).min(n as u64) as usize;
        let mut read_abs = base + self.popped;
        // 遅れた分は読み捨てる（開くのが遅れた・輪が空になった）
        if read_abs < p {
            let d = (p - read_abs).min(avail);
            if d > 0 {
                if let Ok(chunk) = consumer.read_chunk(d as usize * ch) {
                    chunk.commit_all();
                }
                self.popped += d;
                read_abs += d;
                avail -= d;
                // 途中から入った・音が切れて合わせ直した：波形の途中から始まるので、そこからも音を上げる
                self.fade_origin = read_abs;
            }
            if read_abs < p {
                // 遅れた分を読み捨てても、まだ輪が足りない：このコールバックは全部が穴（門より後）
                return self.missed(n);
            }
        }
        // 門より前は無音
        let first = (read_abs - p).min(n as u64) as usize;
        let m = ((n - first) as u64).min(avail) as usize;
        if m == 0 {
            return self.missed(n - gate);
        }
        if let Ok(chunk) = consumer.read_chunk(m * ch) {
            let (a, b) = chunk.as_slices();
            for (i, v) in a.iter().chain(b.iter()).enumerate() {
                let frame = first + i / ch;
                let since = (read_abs + (i / ch) as u64).saturating_sub(self.fade_origin);
                let w = if since < self.fade_frames { (since + 1) as f32 / self.fade_frames as f32 } else { 1.0 };
                let x = *v * gain * w;
                // 数でない値（NaN・無限）はデバイスへ渡さない（f32::clamp は NaN をそのまま返す）
                put(frame * ch + i % ch, if x.is_finite() { x } else { 0.0 });
            }
            chunk.commit_all();
            self.popped += m as u64;
            self.heard = true;
            // 書いたのは門より後の [first, first + m)。first は門の位置より前にならないので、残りは書いた分のあとの穴
            return Rendered { played: m, hole: (n - gate).saturating_sub(m), before_first: false };
        }
        self.missed(n - gate)
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    parts: CallbackParts,
    internal: Sender<Internal>,
) -> Result<cpal::Stream, OpenFail>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let CallbackParts { channels, fade_frames, slot, serial, shared, bank, mut consumer, mut timing } = parts;
    let ch = channels.max(1);
    let silence = T::from_sample(0.0f32);
    let mut r = Renderer::new(ch, fade_frames);
    let data_cb = move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
        let n = data.len() / ch;
        let ts = info.timestamp();
        let _ = timing.push(Timing {
            frames_before: r.frames_total,
            callback_ns: ts.callback.as_nanos().min(u64::MAX as u128) as u64,
            playback_ns: ts.playback.as_nanos().min(u64::MAX as u128) as u64,
        });
        data.fill(silence);
        let sh = &bank.slots[slot];
        let gain = sh.gain();
        let paused = bank.paused.load(Ordering::Relaxed);
        let (mut pl, mut pr) = (0.0f32, 0.0f32);
        let done = r.render(n, &shared, paused, gain, &mut consumer, &mut |idx, v| {
            let c = idx % ch;
            let m = meter_value(v);
            if c == 0 {
                pl = pl.max(m);
                if ch == 1 {
                    pr = pr.max(m);
                }
            } else if c == 1 {
                pr = pr.max(m);
            }
            if let Some(d) = data.get_mut(idx) {
                *d = T::from_sample(v.clamp(-1.0, 1.0));
            }
        });
        store_peak(&sh.peak[0], pl);
        store_peak(&sh.peak[1], pr);
        // 9章の1 の数え：原子変数に足すだけ
        sh.counts.note(done);
    };
    let err_cb = move |err: cpal::Error| {
        // コールバックの中では待たない。種類だけを音声スレッドへ流す
        let _ = internal.try_send(Internal::StreamError { slot, serial, kind: err.kind(), msg: err.to_string() });
    };
    device
        .build_output_stream::<T, _, _>(*config, data_cb, err_cb, None)
        .map_err(|e| OpenFail::from_cpal(e.kind(), format!("build_output_stream: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(ch: usize, cap: usize) -> (Renderer, Arc<StreamShared>, Producer<f32>, Consumer<f32>) {
        let (p, c) = RingBuffer::<f32>::new(cap * ch);
        let shared = Arc::new(StreamShared::new());
        (Renderer::new(ch, 1), shared, p, c)
    }

    /// 本物のコールバックの中身で `n` フレームぶん書き、結果（鳴らしたフレームと穴）だけを返す
    fn tally(r: &mut Renderer, s: &StreamShared, c: &mut Consumer<f32>, n: usize, paused: bool) -> Rendered {
        r.render(n, s, paused, 1.0, c, &mut |_, _| {})
    }

    fn played(m: usize) -> Rendered {
        Rendered { played: m, hole: 0, before_first: false }
    }

    /// 9章の1（開発台帳の B25）：門より後なのに輪が足りないフレームだけが穴。門が無い間・門より前は穴にしない。
    /// 音を出し始めたあとの穴は「途中」、遅れた分を読み捨てて合わせ直しても足りない道も穴
    #[test]
    fn holes_are_counted_only_after_the_gate() {
        let (mut r, s, mut p, mut c) = parts(1, 64);
        // 門が無い（開いた直後・入り直し・曲の終わりのあと）：輪に何があっても、空でも穴にしない
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered::default());
        let _ = p.push_partial_slice(&[1.0]);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered::default());
        // 門：フレーム 10 から。輪の中身（門の前に書いた 1 つ）はフレーム 10 で鳴る
        s.base.store(10, Ordering::Release);
        let _ = p.push_partial_slice(&[2.0, 3.0, 4.0, 5.0, 6.0]);
        // フレーム 8..12：門より前の 2 つは穴ではない。門から 2 つ鳴らす
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), played(2));
        // フレーム 12..16：残り 4 つ
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), played(4));
        // フレーム 16..20：輪が空 → 途中の穴
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 0, hole: 4, before_first: false });
        // 遅れて 2 つ来た（フレーム 16,17 の分）：読み捨ててもまだ足りない → 全部が穴
        let _ = p.push_partial_slice(&[7.0, 8.0]);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 0, hole: 4, before_first: false });
        // フレーム 24..28 の分まで来た：遅れた分を読み捨てて、今のフレームから鳴らす。途中で輪が尽きたら、残りが穴
        let _ = p.push_partial_slice(&[9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0]);
        assert_eq!(tally(&mut r, &s, &mut c, 6, false), Rendered { played: 2, hole: 4, before_first: false });
        // 一時停止中は、輪が空でも穴にしない
        assert_eq!(tally(&mut r, &s, &mut c, 4, true), Rendered::default());
    }

    /// 9章の1（B25）：門を開いて最初の音を出す前の穴は「鳴り始めの欠け」として別にする。入り直す（世代を上げる）・
    /// 門を開け直すと、また鳴り始めから数える。同じコールバックで音を出したあとの穴は途中の穴
    #[test]
    fn a_gap_before_the_first_sound_is_a_start_gap() {
        let (mut r, s, mut p, mut c) = parts(1, 64);
        // 門の位置がコールバックの途中（フレーム 2）で、輪が空：門の後の 2 つだけが、鳴り始めの欠け
        s.base.store(2, Ordering::Release);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 0, hole: 2, before_first: true });
        // 少し来たが、遅れた分を読み捨てると足りない：まだ鳴り始めの欠け
        let _ = p.push_partial_slice(&[1.0, 2.0]);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 0, hole: 4, before_first: true });
        // 来た（フレーム 4..10 の分）：遅れた分を読み捨ててから鳴らし、その後ろの穴は途中の穴
        let _ = p.push_partial_slice(&[3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 2, hole: 2, before_first: false });
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 0, hole: 4, before_first: false });
        // 入り直し（世代を上げ、門を消す）：輪を空にして世代を返す間は穴にしない
        s.base.store(NO_BASE, Ordering::Release);
        s.gen.store(1, Ordering::Release);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered::default());
        // 新しい門（フレーム 20。今のコールバックの頭）で、まだ輪が空：また鳴り始めの欠け
        s.base.store(20, Ordering::Release);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 0, hole: 4, before_first: true });
        // 門の位置がこのコールバックの途中（フレーム 30。コールバックは 28..32）で、音を出してから輪が尽きた：途中の穴
        s.base.store(NO_BASE, Ordering::Release);
        s.gen.store(2, Ordering::Release);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered::default());
        s.base.store(30, Ordering::Release);
        let _ = p.push_partial_slice(&[1.0]);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered { played: 1, hole: 1, before_first: false });
        // 門がこのコールバックより後（フレーム 40。コールバックは 32..36）：輪が空でも穴にしない
        s.base.store(NO_BASE, Ordering::Release);
        s.gen.store(3, Ordering::Release);
        s.base.store(40, Ordering::Release);
        assert_eq!(tally(&mut r, &s, &mut c, 4, false), Rendered::default());
    }

    /// 9章の1（B25）：コールバックは原子変数に足すだけ。途中の穴と鳴り始めの欠けを分けて、回数（コールバックの数）と
    /// フレーム数を持つ。音声スレッドが読むと 0 に戻る。枠ごとに別
    #[test]
    fn callback_counts_add_up_and_reset() {
        let bank = OutputBank::new();
        let k = &bank.slots[2].counts;
        k.note(played(480));
        k.note(Rendered { played: 100, hole: 380, before_first: false });
        k.note(Rendered { played: 0, hole: 480, before_first: false });
        k.note(Rendered { played: 0, hole: 480, before_first: true });
        k.note(Rendered::default());
        let got = bank.take_counts();
        assert_eq!(got[2], CallbackTally { gaps: 2, gap_frames: 860, start_gaps: 1, start_gap_frames: 480, played: 580 });
        assert_eq!(got[0], CallbackTally::default());
        assert_eq!(bank.take_counts()[2], CallbackTally::default());
    }

    fn run(r: &mut Renderer, s: &StreamShared, c: &mut Consumer<f32>, n: usize, ch: usize, paused: bool, gain: f32) -> Vec<f32> {
        let mut out = vec![0.0f32; n * ch];
        r.render(n, s, paused, gain, c, &mut |i, v| out[i] = v);
        out
    }

    /// 門：base（輪の最初のサンプルを鳴らすフレーム）より前は無音、そこから輪の中身。音量を掛ける
    #[test]
    fn gate_waits_for_base_then_plays() {
        let (mut r, s, mut p, mut c) = parts(1, 64);
        // base が無ければ何も鳴らさない（輪に何かあっても）
        assert_eq!(run(&mut r, &s, &mut c, 4, 1, false, 1.0), vec![0.0; 4]);
        s.base.store(6, Ordering::Release);
        let _ = p.push_partial_slice(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        // フレーム 4..8：6 から鳴る
        assert_eq!(run(&mut r, &s, &mut c, 4, 1, false, 0.5), vec![0.0, 0.0, 0.5, 1.0]);
        assert_eq!(run(&mut r, &s, &mut c, 4, 1, false, 1.0), vec![3.0, 4.0, 5.0, 6.0]);
        // 輪が空：無音（数は進む）
        assert_eq!(run(&mut r, &s, &mut c, 2, 1, false, 1.0), vec![0.0, 0.0]);
        // 遅れて来たデータ（フレーム 12,13 の分）は読み捨て、今のフレーム 14 から合わせる
        let _ = p.push_partial_slice(&[7.0, 8.0, 9.0, 10.0, 11.0, 12.0]);
        assert_eq!(run(&mut r, &s, &mut c, 2, 1, false, 1.0), vec![9.0, 10.0]);
    }

    /// 遅れて開いた（base が過去）なら、遅れた分を読み捨てて今のフレームに合わせる
    #[test]
    fn late_join_drops_the_late_part() {
        let (mut r, s, mut p, mut c) = parts(2, 64);
        r.frames_total = 10;
        s.base.store(7, Ordering::Release);
        let _ = p.push_partial_slice(&[7.0, -7.0, 8.0, -8.0, 9.0, -9.0, 10.0, -10.0, 11.0, -11.0]);
        assert_eq!(run(&mut r, &s, &mut c, 2, 2, false, 1.0), vec![10.0, -10.0, 11.0, -11.0]);
    }

    /// 世代を上げたら、コールバックは輪を空にして世代を返す。一時停止中は無音で、数だけ進む
    #[test]
    fn flush_by_generation_and_pause() {
        let (mut r, s, mut p, mut c) = parts(1, 64);
        s.base.store(0, Ordering::Release);
        let _ = p.push_partial_slice(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(run(&mut r, &s, &mut c, 1, 1, false, 1.0), vec![1.0]);
        s.base.store(NO_BASE, Ordering::Release);
        s.gen.store(1, Ordering::Release);
        assert_eq!(run(&mut r, &s, &mut c, 2, 1, true, 1.0), vec![0.0, 0.0]);
        assert_eq!(s.acked.load(Ordering::Acquire), 1);
        assert_eq!(c.slots(), 0);
        assert_eq!(r.frames_total, 3);
        // 新しい世代の門：フレーム 5 から
        s.base.store(5, Ordering::Release);
        let _ = p.push_partial_slice(&[9.0, 9.5]);
        assert_eq!(run(&mut r, &s, &mut c, 3, 1, false, 1.0), vec![0.0, 0.0, 9.0]);
    }

    /// 門を開いたあと約 10ms で音を上げる
    #[test]
    fn fade_in_after_the_gate() {
        let (mut r, s, mut p, mut c) = parts(1, 64);
        r.fade_frames = 4;
        s.base.store(0, Ordering::Release);
        let _ = p.push_partial_slice(&[1.0; 6]);
        assert_eq!(run(&mut r, &s, &mut c, 6, 1, false, 1.0), vec![0.25, 0.5, 0.75, 1.0, 1.0, 1.0]);
    }

    /// 遅れて入った出力も、読み捨てたあとの最初のフレームから音を上げる
    #[test]
    fn late_join_fades_in_from_the_first_played_frame() {
        let (mut r, s, mut p, mut c) = parts(1, 64);
        r.fade_frames = 4;
        r.frames_total = 10;
        s.base.store(7, Ordering::Release);
        let _ = p.push_partial_slice(&[7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0]);
        assert_eq!(run(&mut r, &s, &mut c, 4, 1, false, 1.0), vec![2.5, 5.5, 9.0, 13.0]);
        // 輪が空になって合わせ直したときも、そこから上げる
        assert_eq!(run(&mut r, &s, &mut c, 2, 1, false, 1.0), vec![0.0, 0.0]);
        let _ = p.push_partial_slice(&[14.0, 15.0, 16.0, 17.0, 18.0, 19.0, 20.0, 21.0]);
        assert_eq!(run(&mut r, &s, &mut c, 4, 1, false, 1.0), vec![4.0, 8.5, 13.5, 19.0]);
    }

    /// 数でない値は無音にして出す（メーターも 0）
    #[test]
    fn nan_and_inf_are_sent_as_silence() {
        let (mut r, s, mut p, mut c) = parts(1, 64);
        s.base.store(0, Ordering::Release);
        let _ = p.push_partial_slice(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5]);
        assert_eq!(run(&mut r, &s, &mut c, 4, 1, false, 1.0), vec![0.0, 0.0, 0.0, 0.5]);
    }

    /// メーター：数でない値は 0。原子変数には大きいほうが残り、読むと 0 に戻る
    #[test]
    fn meter_keeps_the_max_and_ignores_nan() {
        assert_eq!(meter_value(f32::NAN), 0.0);
        assert_eq!(meter_value(f32::INFINITY), 0.0);
        assert_eq!(meter_value(-0.5), 0.5);
        let bank = OutputBank::new();
        store_peak(&bank.slots[1].peak[0], 0.25);
        store_peak(&bank.slots[1].peak[0], 0.125);
        store_peak(&bank.slots[1].peak[0], f32::NAN);
        store_peak(&bank.slots[1].peak[1], -1.5);
        let got = bank.take_peaks();
        assert_eq!(got[1], [0.25, 1.5]);
        assert_eq!(got[0], [0.0, 0.0]);
        assert_eq!(bank.take_peaks()[1], [0.0, 0.0]);
        // 0 以上の f32 は、ビットの並びの大小と値の大小が同じ
        let vals = [0.0f32, 1e-30, 1e-3, 0.5, 0.99, 1.0, 2.0, 1e30];
        for w in vals.windows(2) {
            assert!(w[0].to_bits() < w[1].to_bits());
        }
        bank.set_gain(2, f32::NAN);
        assert_eq!(bank.slots[2].gain(), 0.0);
    }
}
