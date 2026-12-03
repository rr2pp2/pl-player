//! 仮想ケーブルの両端を開いたままにする（v3.16.0）。
//!
//! 2026-12-02 の作者の実機の確かめ（`latency::probe` と `latency::run::tests::diagnose` の `PL_LATENCY_HOLD`）：
//! - 仮想ケーブルの入口（再生デバイス「CABLE Input …」）に鳴らした音が出口（録音デバイス「CABLE Output …」）に届くまでの遅れは、
//!   入口と出口（どちらも WASAPI 共有モードのエンドポイント）が「いつ動き出したか」の組み合わせで決まる。動き出しの順で 10〜34ms のあいだで変わる
//! - 両方が動き続けている間は、測る流れを何度開き直しても値は 0.5ms 以内でそろう（30 分・265 回で 9.54〜10.52ms。跳びなし）。
//!   両方を開いたままにしたあとで OBS が出口を開いても値は変わらない（OBS は動いている流れに乗るだけ）
//! - 入口が閉じて開き直されると（PL Player の起動し直し・出力のオフ→オン）値が変わる
//!
//! そこで、オンの出力先のうち対になる録音デバイスがあるもの（`latency::pick_capture` が `CaptureSource::Input` を返すもの）は、
//! 入口を無音の出力の流れで、出口を捨てるだけの録音の流れで、オンの間ずっと開いておく。曲を一度も開いていなくても開く
//! （音声スレッドの枠は曲を開くまでデバイスを掴まないが、これはそれとは別に開く）。あとで開く枠・遅れを測る流れ・OBS は、この動き出しに乗る。
//!
//! - オンの仮想ケーブルが無くなったら（オフ・差し替え・外した・抜けた）手放す（Windows の「マイクを使っています」を、要らないときに出さない）
//! - 開けなかったときはログに残すだけ。再生も測定も止めない。開けなかった端は、デバイスの知らせ（抜き差し・既定の変化。約 250ms まとめる）か、
//!   出力先の設定が変わったときに開き直す（音声スレッドの「一覧に無ければ知らせを待つ」に合わせる。時刻での試し直しはしない：
//!   マイクへのアクセスを切っているときに、同じ失敗をログに積み続けないため）
//! - 流れがエラーで止まった端（抜けた・形式が変わった）は手放して、すぐ1回だけ開き直す（音声スレッドの StreamError と同じ）
//! - 端を新しく開くたびに、その組の番号（`HoldState::epoch`）を新しくする。司令塔はこれで「入っている遅らせ量が外れているかもしれない」を決める
//!   （`playback::output_control`）
//!
//! v3.16.1：様子の知らせ（`HoldReport`）には通し番号を付ける。遅れを測る前と「この値を入れる」の前に、司令塔は
//! 役が受けた知らせを全部さばき終えるまで待つ（`CableHold::settle`・`wait_settled`。上限つき）。起動直後は役がまだ両端を
//! 開き終えていないことがあり、そのまま測ると開いたままの流れに乗らない値になるため（検査2の「次でよい」の2）。
//! 待っている間にまとめ中のデバイスの知らせがあれば、まとめを待たずにすぐさばく
//!
//! デバイスを開く・閉じる・一覧を引くのは全部、専用のスレッド（`pl-cable-hold`）。cpal の流れはこのスレッドで作って
//! このスレッドで落とす（ほかのスレッドへ渡さないので、流れの Send に頼らない）。音声スレッドとも画面のスレッドとも鍵を共有しない。
//! ログには機器の名前を入れない（枠の番号と端の種類だけ）。外へは通信しない。

use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};

use super::devices::DeviceInfo;
use super::engine::OutputSpecs;
use super::latency::{pick_capture, CaptureSource};
use super::output::SLOTS;
use super::sync::tuning;

/// 枠1つぶんの、開いたままにしている様子（司令塔へ知らせる）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HoldState {
    /// 入口と出口の両方を開いたままにしている
    pub held: bool,
    /// 今の流れを開いたときの番号（どちらかの端を新しく開くたびに変わる。アプリの中で同じ番号は二度と使わない。0 はまだ開いていない）
    pub epoch: u64,
}

/// 枠ごとの様子。None はその枠が仮想ケーブルでない（オフ・空の枠・対になる録音デバイスが無い・見つからない）
pub type HoldStates = [Option<HoldState>; SLOTS];

/// v3.16.1：役から司令塔への知らせ。`seq` は知らせるたびに増える番号（1 から）。司令塔は、もう受けた番号より古い知らせを捨てる
/// （`settle` の返事と、通知を受けるスレッドへの知らせの、二つの道で届くため）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HoldReport {
    pub seq: u64,
    pub states: HoldStates,
}

/// 開いたままにする組（入口の出力デバイスの ID と、出口の録音デバイスの ID）
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pair {
    output: String,
    input: String,
}

/// 開いたままにする役への知らせ
#[derive(Debug)]
enum Msg {
    Outputs(OutputSpecs),
    DevicesChanged,
    /// 流れが止まった（抜けた・形式が変わった）。`serial` は開いたときの番号
    StreamError { serial: u64 },
    /// v3.16.1：ここまでの知らせを全部さばいたら、今の様子を返す（まとめ中のデバイスの知らせは、すぐさばく）
    Settle(Sender<HoldReport>),
    Shutdown,
}

/// デバイスを引く・開く所（テストでは差し替えて、デバイスを開かない）
pub(crate) trait Backend {
    type Stream;
    /// 出力の枠のデバイス（None は今の既定のデバイス）→ 実際の ID と名前。見つからなければ None
    fn find_output(&mut self, id: Option<&str>) -> Option<(String, String)>;
    /// 録音デバイスの一覧
    fn inputs(&mut self) -> Vec<DeviceInfo>;
    /// 入口を、無音を書く出力の流れで開く。止まったら `serial` で知らせる
    fn open_output(&mut self, id: &str, serial: u64) -> Result<Self::Stream, String>;
    /// 出口を、録った音を捨てる録音の流れで開く。止まったら `serial` で知らせる
    fn open_input(&mut self, id: &str, serial: u64) -> Result<Self::Stream, String>;
}

struct End<S> {
    serial: u64,
    _stream: S,
}

struct Hold<S> {
    pair: Pair,
    out: Option<End<S>>,
    inp: Option<End<S>>,
    epoch: u64,
}

/// オンの枠のデバイスの設定（オフ・空は None。オンなら Some(設定のデバイス。None は既定)）
type OnKey = [Option<Option<String>>; SLOTS];

fn on_key(specs: &OutputSpecs) -> OnKey {
    std::array::from_fn(|i| specs[i].as_ref().filter(|s| s.on).map(|s| s.device_id.clone()))
}

/// 開いたままにする役の中身（デバイスを開く所は `Backend`）
pub(crate) struct Keeper<B: Backend> {
    backend: B,
    specs: OutputSpecs,
    /// 最後に組を決めたときのオンの枠（同じなら、遅らせ量などが変わっただけなので一覧を引き直さない）
    looked_up: Option<OnKey>,
    /// 枠ごとの組
    slot_pairs: [Option<Pair>; SLOTS],
    holds: Vec<Hold<B::Stream>>,
    /// 流れの番号（エラーの知らせがどの流れのものかを見分ける）
    serial: u64,
    /// 組の番号（端を新しく開くたびに増やす）
    epoch: u64,
}

impl<B: Backend> Keeper<B> {
    pub(crate) fn new(backend: B) -> Self {
        Self {
            backend,
            specs: [None, None, None],
            looked_up: None,
            slot_pairs: [None, None, None],
            holds: vec![],
            serial: 0,
            epoch: 0,
        }
    }

    /// 出力先の設定が変わった。オンの枠のデバイスが同じなら（遅らせ量・音量・アイコンだけ）何もしない
    pub(crate) fn set_outputs(&mut self, specs: OutputSpecs) {
        self.specs = specs;
        if self.looked_up.as_ref() == Some(&on_key(&self.specs)) {
            return;
        }
        self.refresh();
    }

    /// デバイスの一覧が変わった（抜き差し・既定の変化）：組を決め直し、開けていない端を開き直す
    pub(crate) fn devices_changed(&mut self) {
        self.refresh();
    }

    /// 流れが止まった：その端を手放し、すぐ1回だけ開き直す。開けなければ、次の知らせまで待つ
    pub(crate) fn stream_error(&mut self, serial: u64) {
        let Some(at) = self.holds.iter().position(|h| {
            h.out.as_ref().is_some_and(|e| e.serial == serial) || h.inp.as_ref().is_some_and(|e| e.serial == serial)
        }) else {
            return; // 手放したあとの遅れた知らせ
        };
        let is_out = self.holds[at].out.as_ref().is_some_and(|e| e.serial == serial);
        if is_out {
            self.holds[at].out = None;
        } else {
            self.holds[at].inp = None;
        }
        tracing::info!("cable hold {}: the {} end stopped; reopening", self.slots_of(at), if is_out { "output" } else { "input" });
        self.open_missing(at);
    }

    /// 枠ごとの様子
    pub(crate) fn states(&self) -> HoldStates {
        std::array::from_fn(|i| {
            let pair = self.slot_pairs[i].as_ref()?;
            let h = self.holds.iter().find(|h| &h.pair == pair)?;
            Some(HoldState { held: h.out.is_some() && h.inp.is_some(), epoch: h.epoch })
        })
    }

    /// ログ用：その組を使っている枠の番号（機器の名前は出さない）
    fn slots_of(&self, at: usize) -> String {
        let pair = &self.holds[at].pair;
        let v: Vec<String> = (0..SLOTS).filter(|i| self.slot_pairs[*i].as_ref() == Some(pair)).map(|i| format!("slot{i}")).collect();
        if v.is_empty() {
            "-".into()
        } else {
            v.join(",")
        }
    }

    /// 組を決め直す：オンの枠のデバイスの名前から対になる録音デバイスを探す。要らなくなった組は手放し、開けていない端を開く
    fn refresh(&mut self) {
        let key = on_key(&self.specs);
        let mut pairs: [Option<Pair>; SLOTS] = [None, None, None];
        if key.iter().any(|k| k.is_some()) {
            let inputs = self.backend.inputs();
            for (i, k) in key.iter().enumerate() {
                let Some(id) = k else { continue };
                let Some((out_id, name)) = self.backend.find_output(id.as_deref()) else { continue };
                if let CaptureSource::Input { id: in_id } = pick_capture(&name, &inputs) {
                    pairs[i] = Some(Pair { output: out_id, input: in_id });
                }
            }
        }
        self.looked_up = Some(key);
        self.slot_pairs = pairs;
        // 要らなくなった組を手放す（落とすとデバイスを手放す）
        let before = self.holds.len();
        let slot_pairs = &self.slot_pairs;
        self.holds.retain(|h| slot_pairs.iter().any(|p| p.as_ref() == Some(&h.pair)));
        if self.holds.len() != before {
            tracing::info!("cable hold: released {} pair(s)", before - self.holds.len());
        }
        // 新しい組（同じデバイスの枠が2つあっても1組だけ）
        for p in self.slot_pairs.iter().flatten() {
            if !self.holds.iter().any(|h| &h.pair == p) {
                self.holds.push(Hold { pair: p.clone(), out: None, inp: None, epoch: 0 });
            }
        }
        for at in 0..self.holds.len() {
            self.open_missing(at);
        }
    }

    /// 開けていない端を開く。どちらかを新しく開いたら、組の番号を新しくする（動き出しが変わったかもしれないため）
    fn open_missing(&mut self, at: usize) {
        let mut opened = false;
        if self.holds[at].out.is_none() {
            self.serial += 1;
            let serial = self.serial;
            match self.backend.open_output(&self.holds[at].pair.output, serial) {
                Ok(s) => {
                    self.holds[at].out = Some(End { serial, _stream: s });
                    opened = true;
                }
                Err(e) => tracing::info!("cable hold {}: could not open the output end: {e}", self.slots_of(at)),
            }
        }
        if self.holds[at].inp.is_none() {
            self.serial += 1;
            let serial = self.serial;
            match self.backend.open_input(&self.holds[at].pair.input, serial) {
                Ok(s) => {
                    self.holds[at].inp = Some(End { serial, _stream: s });
                    opened = true;
                }
                Err(e) => tracing::info!("cable hold {}: could not open the input end: {e}", self.slots_of(at)),
            }
        }
        if opened {
            self.epoch += 1;
            self.holds[at].epoch = self.epoch;
            let h = &self.holds[at];
            tracing::info!(
                "cable hold {}: opened (output {}, input {}, epoch {})",
                self.slots_of(at),
                if h.out.is_some() { "held" } else { "not held" },
                if h.inp.is_some() { "held" } else { "not held" },
                h.epoch
            );
        }
    }
}

/// 開いたままにする役のスレッドの中身。知らせを受けて `Keeper` を動かし、枠ごとの様子が変わったら `report` で知らせる。
/// デバイスの知らせは `DEVICE_NOTICE_DEBOUNCE_MS` まとめてから（抜き差しでは知らせが続けて来るため）。
/// v3.16.1：`Settle` を受けたら、まとめ中のデバイスの知らせをすぐさばき、今の様子を `report` と同じ番号で返す。
/// 部品（cpal・ドライバ）が panic しても、このスレッドは止めない（ログに残して次の知らせを待つ）。
/// 終わる（`Shutdown`・通り道が閉じた）と、開いている流れを全部このスレッドで落とす
fn run<B: Backend>(mut k: Keeper<B>, rx: Receiver<Msg>, mut report: impl FnMut(HoldReport)) {
    /// さばく中身
    enum Step {
        Outputs(OutputSpecs),
        StreamError(u64),
        Devices,
    }
    let mut dirty_at: Option<Instant> = None;
    let mut last: Option<HoldStates> = None;
    let mut seq: u64 = 0;
    loop {
        let msg = match dirty_at {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            },
        };
        let (step, reply) = match msg {
            Some(Msg::Shutdown) => break,
            Some(Msg::DevicesChanged) => {
                dirty_at = Some(Instant::now() + Duration::from_millis(tuning::DEVICE_NOTICE_DEBOUNCE_MS));
                continue;
            }
            Some(Msg::Outputs(o)) => (Some(Step::Outputs(o)), None),
            Some(Msg::StreamError { serial }) => (Some(Step::StreamError(serial)), None),
            // まとめ中のデバイスの知らせがあれば、待たずにここでさばく（さばけば、もう時刻では見に行かない）
            Some(Msg::Settle(tx)) => (dirty_at.take().map(|_| Step::Devices), Some(tx)),
            None => {
                dirty_at = None;
                (Some(Step::Devices), None)
            }
        };
        if let Some(step) = step {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match step {
                Step::Outputs(o) => k.set_outputs(o),
                Step::StreamError(serial) => k.stream_error(serial),
                Step::Devices => k.devices_changed(),
            }));
            if r.is_err() {
                tracing::error!("cable hold: a component panicked");
            }
        }
        let s = k.states();
        if last != Some(s) {
            last = Some(s);
            seq += 1;
            report(HoldReport { seq, states: s });
        }
        if let Some(tx) = reply {
            // 待つ側がもう待っていなくても（上限を過ぎた）構わない
            let _ = tx.send(HoldReport { seq, states: s });
        }
    }
}

/// v3.16.1：`CableHold::settle` の返事を、上限つきで待つ。`stop` が true を返したら（やめた・流し始めた）待つのをやめる。
/// 返事が来れば Some。上限を過ぎた・やめた・役のスレッドがもう無いときは None（そのときは今わかっている様子のまま進める）
pub fn wait_settled(rx: &Receiver<HoldReport>, limit: Duration, stop: &dyn Fn() -> bool) -> Option<HoldReport> {
    let deadline = Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stop() {
            return None;
        }
        match rx.recv_timeout(left.min(Duration::from_millis(SETTLE_POLL_MS))) {
            Ok(r) => return Some(r),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// v3.16.1：`wait_settled` が「やめた」を見に行く間隔
const SETTLE_POLL_MS: u64 = 50;

/// 開いたままにする役（司令塔が持つ）。落とすとスレッドを終わらせ、デバイスを手放す
pub struct CableHold {
    tx: Sender<Msg>,
}

impl CableHold {
    /// 役のスレッドを始める。`report` は枠ごとの様子が変わるたびに、役のスレッドから呼ぶ（待たないこと）
    pub fn start(outputs: OutputSpecs, report: impl Fn(HoldReport) + Send + 'static) -> Self {
        let (tx, rx) = unbounded();
        let _ = tx.send(Msg::Outputs(outputs));
        let errors = tx.clone();
        let spawned = std::thread::Builder::new().name("pl-cable-hold".into()).spawn(move || {
            run(Keeper::new(real::RealBackend { errors }), rx, report);
        });
        if let Err(e) = spawned {
            tracing::warn!("cable hold: could not start the thread: {e}");
        }
        Self { tx }
    }

    /// 出力先の枠の設定（音声スレッドへ送るものと同じ）
    pub fn set_outputs(&self, outputs: OutputSpecs) {
        let _ = self.tx.send(Msg::Outputs(outputs));
    }

    /// デバイスの一覧が変わった（Windows の通知から）
    pub fn devices_changed(&self) {
        let _ = self.tx.send(Msg::DevicesChanged);
    }

    /// v3.16.1：ここまでに送った知らせを役が全部さばいたら、今の様子が届く受け口（待つのは `wait_settled`）。
    /// 役のスレッドがもう無ければ、すぐ「閉じた」になる
    pub fn settle(&self) -> Receiver<HoldReport> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = self.tx.send(Msg::Settle(tx));
        rx
    }
}

impl Drop for CableHold {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

/// 実際のデバイス（cpal / WASAPI。共有モード・デバイスの既定の形式のまま。本体の出力と同じ開き方）
mod real {
    use cpal::traits::{DeviceTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample, I24};
    use crossbeam_channel::Sender;

    use super::{Backend, Msg};
    use crate::audio::devices::{self, DeviceInfo};

    pub(super) struct RealBackend {
        pub(super) errors: Sender<Msg>,
    }

    /// 流れが止まったとみなすエラー（音声スレッドの StreamError と同じ種類）。Xrun などは開いたまま
    fn stopped(kind: cpal::ErrorKind) -> bool {
        matches!(kind, cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::DeviceChanged)
    }

    fn on_error(errors: &Sender<Msg>, serial: u64) -> impl FnMut(cpal::Error) + Send + 'static {
        let tx = errors.clone();
        move |e: cpal::Error| {
            if stopped(e.kind()) {
                // コールバックの中では待たない（上限の無い通り道なので送るだけ）
                let _ = tx.send(Msg::StreamError { serial });
            }
        }
    }

    fn silent_out<T>(dev: &cpal::Device, config: &cpal::StreamConfig, errors: &Sender<Msg>, serial: u64) -> Result<cpal::Stream, String>
    where
        T: SizedSample + FromSample<f32> + Send + 'static,
    {
        let silence = T::from_sample(0.0f32);
        dev.build_output_stream::<T, _, _>(*config, move |data: &mut [T], _: &cpal::OutputCallbackInfo| data.fill(silence), on_error(errors, serial), None)
            .map_err(|e| format!("build_output_stream: {e}"))
    }

    fn discard_in<T>(dev: &cpal::Device, config: &cpal::StreamConfig, errors: &Sender<Msg>, serial: u64) -> Result<cpal::Stream, String>
    where
        T: SizedSample + Send + 'static,
    {
        dev.build_input_stream::<T, _, _>(*config, |_: &[T], _: &cpal::InputCallbackInfo| {}, on_error(errors, serial), None)
            .map_err(|e| format!("build_input_stream: {e}"))
    }

    fn config_of(sup: &cpal::SupportedStreamConfig) -> Result<cpal::StreamConfig, String> {
        if sup.channels() == 0 || sup.sample_rate() == 0 {
            return Err(format!("{} ch / {} Hz", sup.channels(), sup.sample_rate()));
        }
        Ok(cpal::StreamConfig { channels: sup.channels(), sample_rate: sup.sample_rate(), buffer_size: cpal::BufferSize::Default })
    }

    impl Backend for RealBackend {
        type Stream = cpal::Stream;

        fn find_output(&mut self, id: Option<&str>) -> Option<(String, String)> {
            let d = devices::find_output(id)?;
            Some((devices::device_id(&d)?, devices::device_name(&d)))
        }

        fn inputs(&mut self) -> Vec<DeviceInfo> {
            devices::list_input_devices()
        }

        fn open_output(&mut self, id: &str, serial: u64) -> Result<cpal::Stream, String> {
            let dev = devices::find_output(Some(id)).ok_or("not found")?;
            let sup = dev.default_output_config().map_err(|e| format!("default_output_config: {e}"))?;
            let config = config_of(&sup)?;
            let e = &self.errors;
            let stream = match sup.sample_format() {
                SampleFormat::F32 => silent_out::<f32>(&dev, &config, e, serial),
                SampleFormat::F64 => silent_out::<f64>(&dev, &config, e, serial),
                SampleFormat::I16 => silent_out::<i16>(&dev, &config, e, serial),
                SampleFormat::I24 => silent_out::<I24>(&dev, &config, e, serial),
                SampleFormat::I32 => silent_out::<i32>(&dev, &config, e, serial),
                SampleFormat::I64 => silent_out::<i64>(&dev, &config, e, serial),
                SampleFormat::U8 => silent_out::<u8>(&dev, &config, e, serial),
                other => Err(format!("unsupported sample format: {other:?}")),
            }?;
            stream.play().map_err(|e| format!("play: {e}"))?;
            Ok(stream)
        }

        fn open_input(&mut self, id: &str, serial: u64) -> Result<cpal::Stream, String> {
            let dev = devices::find_input(id).ok_or("not found")?;
            let sup = dev.default_input_config().map_err(|e| format!("default_input_config: {e}"))?;
            let config = config_of(&sup)?;
            let e = &self.errors;
            let stream = match sup.sample_format() {
                SampleFormat::F32 => discard_in::<f32>(&dev, &config, e, serial),
                SampleFormat::F64 => discard_in::<f64>(&dev, &config, e, serial),
                SampleFormat::I16 => discard_in::<i16>(&dev, &config, e, serial),
                SampleFormat::I24 => discard_in::<I24>(&dev, &config, e, serial),
                SampleFormat::I32 => discard_in::<i32>(&dev, &config, e, serial),
                SampleFormat::I64 => discard_in::<i64>(&dev, &config, e, serial),
                SampleFormat::U8 => discard_in::<u8>(&dev, &config, e, serial),
                other => Err(format!("unsupported sample format: {other:?}")),
            }?;
            stream.play().map_err(|e| format!("play: {e}"))?;
            Ok(stream)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::engine::OutputSpec;
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    /// テスト用のデバイスの様子（デバイスは開かない。名前は架空）
    #[derive(Default)]
    struct World {
        /// 出力デバイス（ID・名前）。先頭が既定
        outputs: Vec<(String, String)>,
        inputs: Vec<(String, String)>,
        /// 開けない ID
        refuse: BTreeSet<String>,
        /// 今開いている流れ（ID・番号）
        open: Vec<(String, u64)>,
        /// 一覧を引いた回数
        lookups: usize,
        /// 開こうとした回数
        attempts: usize,
    }

    /// 落とすと「開いている」から外れる流れ
    struct FakeStream {
        world: Rc<RefCell<World>>,
        serial: u64,
    }

    impl Drop for FakeStream {
        fn drop(&mut self) {
            self.world.borrow_mut().open.retain(|(_, s)| *s != self.serial);
        }
    }

    struct Fake(Rc<RefCell<World>>);

    impl Fake {
        fn open(&mut self, id: &str, serial: u64, list: fn(&World) -> &Vec<(String, String)>) -> Result<FakeStream, String> {
            let mut w = self.0.borrow_mut();
            w.attempts += 1;
            if w.refuse.contains(id) || !list(&w).iter().any(|(i, _)| i == id) {
                return Err("refused".into());
            }
            w.open.push((id.to_string(), serial));
            Ok(FakeStream { world: self.0.clone(), serial })
        }
    }

    impl Backend for Fake {
        type Stream = FakeStream;
        fn find_output(&mut self, id: Option<&str>) -> Option<(String, String)> {
            let w = self.0.borrow();
            match id {
                None => w.outputs.first().cloned(),
                Some(id) => w.outputs.iter().find(|(i, _)| i == id).cloned(),
            }
        }
        fn inputs(&mut self) -> Vec<DeviceInfo> {
            let mut w = self.0.borrow_mut();
            w.lookups += 1;
            w.inputs.iter().map(|(id, name)| DeviceInfo { id: id.clone(), name: name.clone(), is_default: false, kind: "speaker" }).collect()
        }
        fn open_output(&mut self, id: &str, serial: u64) -> Result<FakeStream, String> {
            self.open(id, serial, |w| &w.outputs)
        }
        fn open_input(&mut self, id: &str, serial: u64) -> Result<FakeStream, String> {
            self.open(id, serial, |w| &w.inputs)
        }
    }

    fn world() -> Rc<RefCell<World>> {
        let w = World {
            outputs: vec![
                ("out-hp".into(), "ヘッドホン (架空の機器)".into()),
                ("out-cable".into(), "CABLE Input (仮想ケーブル)".into()),
                ("out-cable-b".into(), "CABLE-B Input (仮想ケーブル B)".into()),
            ],
            inputs: vec![
                ("in-mic".into(), "マイク (架空の機器)".into()),
                ("in-cable".into(), "CABLE Output (仮想ケーブル)".into()),
                ("in-cable-b".into(), "CABLE-B Output (仮想ケーブル B)".into()),
            ],
            ..Default::default()
        };
        Rc::new(RefCell::new(w))
    }

    fn spec(id: Option<&str>, on: bool, delay_ms: u32) -> Option<OutputSpec> {
        Some(OutputSpec { device_id: id.map(|s| s.to_string()), on, delay_ms })
    }

    fn open_ids(w: &Rc<RefCell<World>>) -> Vec<String> {
        let mut v: Vec<String> = w.borrow().open.iter().map(|(i, _)| i.clone()).collect();
        v.sort();
        v
    }

    fn serial_of(w: &Rc<RefCell<World>>, id: &str) -> u64 {
        w.borrow().open.iter().find(|(i, _)| i == id).map(|(_, s)| *s).expect("open")
    }

    /// オンの仮想ケーブルだけ、入口と出口を開く（曲を開いていなくても）。仮想ケーブルでない出力は開かない。
    /// オフにしたら両方を手放す。オンにし直したら開き直し、番号が変わる
    #[test]
    fn holds_only_on_cables_and_releases_when_off() {
        let w = world();
        let mut k = Keeper::new(Fake(w.clone()));
        k.set_outputs([spec(Some("out-hp"), true, 0), spec(Some("out-cable"), true, 0), None]);
        assert_eq!(open_ids(&w), vec!["in-cable", "out-cable"]);
        let s = k.states();
        assert_eq!(s[0], None, "ヘッドホンは仮想ケーブルでない");
        let first = s[1].expect("cable");
        assert!(first.held && first.epoch > 0);
        assert_eq!(s[2], None);
        // オフ：手放す（マイクの表示を要らないときに出さない）
        k.set_outputs([spec(Some("out-hp"), true, 0), spec(Some("out-cable"), false, 0), None]);
        assert!(open_ids(&w).is_empty());
        assert_eq!(k.states(), [None, None, None]);
        // オンにし直す：開き直して、番号が新しくなる
        k.set_outputs([spec(Some("out-hp"), true, 0), spec(Some("out-cable"), true, 0), None]);
        assert_eq!(open_ids(&w), vec!["in-cable", "out-cable"]);
        let again = k.states()[1].unwrap();
        assert!(again.held);
        assert_ne!(again.epoch, first.epoch);
    }

    /// 遅らせ量などが変わっただけ（オンの枠のデバイスが同じ）なら、一覧も引かず、開き直さない（番号も変えない）。
    /// 「この値を入れる」で遅らせ量を入れても、開いたままの流れは同じ
    #[test]
    fn delay_changes_keep_the_same_streams() {
        let w = world();
        let mut k = Keeper::new(Fake(w.clone()));
        k.set_outputs([spec(Some("out-hp"), true, 0), spec(Some("out-cable"), true, 0), None]);
        let (lookups, attempts, epoch, serial) = (w.borrow().lookups, w.borrow().attempts, k.states()[1].unwrap().epoch, serial_of(&w, "out-cable"));
        k.set_outputs([spec(Some("out-hp"), true, 33), spec(Some("out-cable"), true, 0), None]);
        assert_eq!(w.borrow().lookups, lookups);
        assert_eq!(w.borrow().attempts, attempts);
        assert_eq!(k.states()[1].unwrap().epoch, epoch);
        assert_eq!(serial_of(&w, "out-cable"), serial);
    }

    /// 枠を外した・ほかのデバイスに差し替えたら手放す。既定のデバイスの枠は、今の既定のデバイスで決める。
    /// 同じデバイスの枠が2つあっても1組だけ開く（番号も同じ）
    #[test]
    fn removed_or_replaced_slots_release_and_defaults_resolve() {
        let w = world();
        let mut k = Keeper::new(Fake(w.clone()));
        k.set_outputs([spec(Some("out-cable"), true, 0), None, None]);
        assert_eq!(open_ids(&w), vec!["in-cable", "out-cable"]);
        // 差し替え：前の組を手放し、新しい組を開く
        k.set_outputs([spec(Some("out-cable-b"), true, 0), None, None]);
        assert_eq!(open_ids(&w), vec!["in-cable-b", "out-cable-b"]);
        // 外した
        k.set_outputs([None, None, None]);
        assert!(open_ids(&w).is_empty());
        // 既定のデバイスの枠：今の既定（先頭）が仮想ケーブルなら開く
        w.borrow_mut().outputs.rotate_left(1);
        k.set_outputs([spec(None, true, 0), spec(Some("out-cable"), true, 0), None]);
        assert_eq!(open_ids(&w), vec!["in-cable", "out-cable"], "同じデバイスは1組だけ");
        let s = k.states();
        assert_eq!(s[0], s[1]);
        assert!(s[0].unwrap().held);
        // 既定が替わった（知らせ）：既定の枠は仮想ケーブルでなくなる。もう1つの枠は開いたまま
        w.borrow_mut().outputs.rotate_right(1);
        k.devices_changed();
        assert_eq!(k.states()[0], None);
        assert!(k.states()[1].unwrap().held);
        assert_eq!(open_ids(&w), vec!["in-cable", "out-cable"]);
    }

    /// 開けなかった端（マイクへのアクセスを切っている など）はログに残すだけ。両方そろうまで「開いたまま」にしない。
    /// 開けなかった端は、デバイスの知らせで開き直し、そのとき番号を新しくする。開けた端は開き直さない
    #[test]
    fn failed_ends_wait_for_the_next_notice() {
        let w = world();
        w.borrow_mut().refuse.insert("in-cable".into());
        let mut k = Keeper::new(Fake(w.clone()));
        k.set_outputs([spec(Some("out-cable"), true, 0), None, None]);
        assert_eq!(open_ids(&w), vec!["out-cable"]);
        let half = k.states()[0].unwrap();
        assert!(!half.held);
        let out_serial = serial_of(&w, "out-cable");
        // 遅らせ量だけの変化では試さない（時刻での試し直しもしない）
        let attempts = w.borrow().attempts;
        k.set_outputs([spec(Some("out-cable"), true, 5), None, None]);
        assert_eq!(w.borrow().attempts, attempts);
        // 知らせ：まだ開けない → 番号は変えない
        k.devices_changed();
        assert_eq!(k.states()[0].unwrap(), half);
        // 開けるようになった → 出口だけ開き、番号を新しくする。入口は開いたまま（同じ流れ）
        w.borrow_mut().refuse.clear();
        k.devices_changed();
        let both = k.states()[0].unwrap();
        assert!(both.held);
        assert_ne!(both.epoch, half.epoch);
        assert_eq!(serial_of(&w, "out-cable"), out_serial);
    }

    /// 流れが止まった（抜けた・形式が変わった）端は手放して、すぐ1回だけ開き直す（番号が変わる）。
    /// 開き直せなければ「開いたまま」でなくなり、デバイスが一覧から消えた知らせで組ごと手放す。手放したあとの遅れた知らせは捨てる
    #[test]
    fn stopped_streams_reopen_once_and_vanished_devices_release() {
        let w = world();
        let mut k = Keeper::new(Fake(w.clone()));
        k.set_outputs([spec(Some("out-cable"), true, 0), None, None]);
        let e1 = k.states()[0].unwrap().epoch;
        // 形式が変わった：開き直せる
        let s_in = serial_of(&w, "in-cable");
        k.stream_error(s_in);
        let e2 = k.states()[0].unwrap();
        assert!(e2.held);
        assert_ne!(e2.epoch, e1);
        assert_ne!(serial_of(&w, "in-cable"), s_in);
        // 古い番号の知らせは何もしない
        let attempts = w.borrow().attempts;
        k.stream_error(s_in);
        assert_eq!(w.borrow().attempts, attempts);
        assert_eq!(k.states()[0].unwrap(), e2);
        // 抜けた：一覧から消え、開き直せない
        w.borrow_mut().outputs.retain(|(i, _)| i != "out-cable");
        w.borrow_mut().inputs.retain(|(i, _)| i != "in-cable");
        let s_out = serial_of(&w, "out-cable");
        k.stream_error(s_out);
        assert!(!k.states()[0].unwrap().held);
        // 一覧が変わった知らせ：組ごと手放す
        k.devices_changed();
        assert_eq!(k.states(), [None, None, None]);
        assert!(open_ids(&w).is_empty());
        // 戻ってきた（知らせ）：また開く。番号は前と違う
        let fresh = world();
        w.borrow_mut().outputs = fresh.borrow().outputs.clone();
        w.borrow_mut().inputs = fresh.borrow().inputs.clone();
        k.devices_changed();
        let e3 = k.states()[0].unwrap();
        assert!(e3.held);
        assert!(e3.epoch != e1 && e3.epoch != e2.epoch);
    }

    /// 対になる録音デバイスが無い（出口の名前が違う・録音デバイスを無効にした）なら、仮想ケーブルとして扱わず、何も開かない
    #[test]
    fn no_paired_input_means_no_hold() {
        let w = world();
        w.borrow_mut().inputs.retain(|(i, _)| i != "in-cable");
        let mut k = Keeper::new(Fake(w.clone()));
        k.set_outputs([spec(Some("out-cable"), true, 0), spec(Some("out-hp"), true, 0), None]);
        assert!(open_ids(&w).is_empty());
        assert_eq!(k.states(), [None, None, None]);
        // オンの枠が無ければ一覧も引かない
        let lookups = w.borrow().lookups;
        k.set_outputs([spec(Some("out-cable"), false, 0), None, None]);
        assert_eq!(w.borrow().lookups, lookups);
    }

    /// 役のスレッドの中身：設定の知らせで開き、様子が変わったときだけ知らせる。デバイスの知らせはまとめてから。
    /// 終わる（Shutdown）と、開いている流れを全部手放す。部品が panic しても止まらない
    #[test]
    fn runner_reports_changes_and_releases_on_shutdown() {
        let w = world();
        let (tx, rx) = unbounded();
        let reports: Rc<RefCell<Vec<HoldReport>>> = Rc::default();
        let r2 = reports.clone();
        tx.send(Msg::Outputs([spec(Some("out-cable"), true, 0), None, None])).unwrap();
        // 遅らせ量だけ：様子は変わらないので知らせない
        tx.send(Msg::Outputs([spec(Some("out-cable"), true, 9), None, None])).unwrap();
        tx.send(Msg::DevicesChanged).unwrap();
        tx.send(Msg::DevicesChanged).unwrap();
        tx.send(Msg::Shutdown).unwrap();
        // まとめる間に Shutdown が来たので、知らせの処理はしない
        let w2 = w.clone();
        run(Keeper::new(Fake(w.clone())), rx, move |s| {
            assert_eq!(open_ids(&w2), vec!["in-cable", "out-cable"], "知らせる時点では開いている");
            r2.borrow_mut().push(s);
        });
        let got = reports.borrow();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].states[0].unwrap().held);
        assert_eq!(got[0].seq, 1, "番号は 1 から");
        assert!(open_ids(&w).is_empty(), "終わったら手放す");

        // デバイスの知らせは、まとめる間（約 250ms）が過ぎてから1回だけ処理する
        let w = world();
        w.borrow_mut().refuse.insert("in-cable".into());
        let (tx, rx) = unbounded();
        tx.send(Msg::Outputs([spec(Some("out-cable"), true, 0), None, None])).unwrap();
        let reports: Rc<RefCell<Vec<HoldReport>>> = Rc::default();
        let r2 = reports.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            tx.send(Msg::DevicesChanged).unwrap();
            tx.send(Msg::DevicesChanged).unwrap();
            std::thread::sleep(Duration::from_millis(tuning::DEVICE_NOTICE_DEBOUNCE_MS * 3));
            tx.send(Msg::Shutdown).unwrap();
        });
        let started = Instant::now();
        let at: Rc<RefCell<Option<Duration>>> = Rc::default();
        let at2 = at.clone();
        let mut first = true;
        let w3 = w.clone();
        run(Keeper::new(Fake(w.clone())), rx, move |s| {
            if first {
                first = false;
                // 最初の知らせ（入口だけ）のあとで、出口を開けるようにしておく
                w3.borrow_mut().refuse.clear();
            } else {
                *at2.borrow_mut() = Some(started.elapsed());
            }
            r2.borrow_mut().push(s);
        });
        handle.join().unwrap();
        let got = reports.borrow();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(!got[0].states[0].unwrap().held && got[1].states[0].unwrap().held);
        assert_eq!((got[0].seq, got[1].seq), (1, 2), "知らせるたびに番号が増える");
        let waited = at.borrow().expect("second report");
        assert!(waited >= Duration::from_millis(tuning::DEVICE_NOTICE_DEBOUNCE_MS), "{waited:?}");
    }

    /// v3.16.1（B2）：Settle は、それより前に送った知らせを全部さばいてから、今の様子を返す。起動直後（最初の設定の知らせを
    /// まださばいていない）に測り始めても、待てば両端を開いた様子が返る。返す番号は、最後に知らせた番号と同じ
    #[test]
    fn settle_answers_after_everything_sent_before() {
        let w = world();
        let (tx, rx) = unbounded();
        let (stx, srx) = unbounded();
        // 起動：最初の設定の知らせ → すぐに測る（Settle）
        tx.send(Msg::Outputs([spec(Some("out-hp"), true, 0), spec(Some("out-cable"), true, 0), None])).unwrap();
        tx.send(Msg::Settle(stx.clone())).unwrap();
        // 何も変わらないあいだの Settle も返事をする（番号は同じ）
        tx.send(Msg::Settle(stx)).unwrap();
        tx.send(Msg::Shutdown).unwrap();
        let reports: Rc<RefCell<Vec<HoldReport>>> = Rc::default();
        let r2 = reports.clone();
        run(Keeper::new(Fake(w.clone())), rx, move |r| r2.borrow_mut().push(r));
        let first = srx.try_recv().expect("settled");
        assert!(first.states[1].unwrap().held, "両端を開き終えてから返す");
        assert_eq!(first.states[0], None);
        assert_eq!(first, *reports.borrow().last().unwrap(), "最後に知らせたものと同じ番号・様子");
        assert_eq!(srx.try_recv().expect("second"), first);
    }

    /// v3.16.1：まとめ中のデバイスの知らせは、Settle を受けたらまとめを待たずにさばく（開き直した様子を返す）。
    /// さばいたあとは、まとめの時刻が来ても同じ知らせを二度さばかない
    #[test]
    fn settle_handles_a_pending_device_notice_at_once() {
        let w = world();
        w.borrow_mut().refuse.insert("in-cable".into());
        let (tx, rx) = unbounded();
        let (stx, srx) = unbounded();
        tx.send(Msg::Outputs([spec(Some("out-cable"), true, 0), None, None])).unwrap();
        let reports: Rc<RefCell<Vec<HoldReport>>> = Rc::default();
        let r2 = reports.clone();
        let w3 = w.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            tx.send(Msg::DevicesChanged).unwrap();
            tx.send(Msg::Settle(stx)).unwrap();
            std::thread::sleep(Duration::from_millis(tuning::DEVICE_NOTICE_DEBOUNCE_MS * 2));
            tx.send(Msg::Shutdown).unwrap();
        });
        let mut first = true;
        let started = Instant::now();
        let at: Rc<RefCell<Option<Duration>>> = Rc::default();
        let at2 = at.clone();
        run(Keeper::new(Fake(w.clone())), rx, move |r| {
            if first {
                first = false;
                w3.borrow_mut().refuse.clear();
            } else {
                *at2.borrow_mut() = Some(started.elapsed());
            }
            r2.borrow_mut().push(r);
        });
        handle.join().unwrap();
        let got = srx.try_recv().expect("settled");
        assert!(got.states[0].unwrap().held, "開き直した様子を返す");
        // 知らせは約 30ms に送った。まとめ（約 250ms）を待たずにさばいた
        let waited = at.borrow().expect("second report");
        assert!(waited < Duration::from_millis(tuning::DEVICE_NOTICE_DEBOUNCE_MS), "{waited:?}");
        let reps = reports.borrow();
        assert_eq!(reps.len(), 2, "{reps:?}");
        assert_eq!(got, reps[1]);
        // 二度さばいていない：開こうとしたのは、最初の2回（入口・断られた出口）と、知らせでの出口の1回だけ
        assert_eq!(w.borrow().attempts, 3);
    }

    /// v3.16.1：返事を待つのは上限まで。やめたら（stop）すぐ戻る。役のスレッドがもう無ければすぐ戻る
    #[test]
    fn wait_settled_is_bounded_and_stoppable() {
        // 返事が来る
        let (tx, rx) = unbounded();
        let r = HoldReport { seq: 3, states: [None, Some(HoldState { held: true, epoch: 2 }), None] };
        tx.send(r).unwrap();
        assert_eq!(wait_settled(&rx, Duration::from_millis(500), &|| false), Some(r));
        // 来ない：上限で戻る
        let started = Instant::now();
        assert_eq!(wait_settled(&rx, Duration::from_millis(120), &|| false), None);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(120) && took < Duration::from_millis(1000), "{took:?}");
        // やめた：上限を待たない
        let started = Instant::now();
        assert_eq!(wait_settled(&rx, Duration::from_secs(10), &|| true), None);
        assert!(started.elapsed() < Duration::from_millis(500));
        // 役のスレッドが無い（送り手が落ちた）
        drop(tx);
        let started = Instant::now();
        assert_eq!(wait_settled(&rx, Duration::from_secs(10), &|| false), None);
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    /// v3.16.1：司令塔の `settle` は、役のスレッドが終わっていれば、待たずに「閉じた」になる
    #[test]
    fn settle_on_a_stopped_keeper_returns_at_once() {
        let (tx, rx) = unbounded::<Msg>();
        drop(rx);
        let hold = CableHold { tx };
        let started = Instant::now();
        assert_eq!(wait_settled(&hold.settle(), Duration::from_secs(10), &|| false), None);
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    /// 手で動かす補助：試し用のデータのフォルダ（まだ無いフォルダ）を作り、名前の一部で選んだ再生デバイスを出力先にオンで入れる。
    /// デバイスは開かない（音は出ない）。そのあと同じ `PL_PLAYER_DATA_DIR` で exe を起動すると、仮想ケーブルがオンの設定で開く：
    ///
    /// ```text
    /// cd src-tauri
    /// PL_PLAYER_DATA_DIR=<まだ無いフォルダ> PL_SEED_OUTPUTS='CABLE Input' cargo test --lib audio::cable_hold::tests::seed_outputs -- --ignored --exact --nocapture
    /// ```
    ///
    /// `PL_SEED_OUTPUTS` は名前の一部を `|` で3つまで（どれも1つのデバイスに決まること）。機器の名前は出さない
    #[test]
    #[ignore]
    fn seed_outputs() {
        use crate::playback::outputs::{self, DeviceRef, OutputsDoc};
        let dir = std::path::PathBuf::from(std::env::var_os("PL_PLAYER_DATA_DIR").expect("PL_PLAYER_DATA_DIR を指定する"));
        assert!(!dir.exists(), "まだ無いフォルダを指定する（使っているデータを書き換えないため）");
        let want = std::env::var("PL_SEED_OUTPUTS").expect("PL_SEED_OUTPUTS を指定する");
        let list = crate::audio::devices::list_output_devices();
        let mut doc = OutputsDoc::default();
        for part in want.split('|').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
            let hits: Vec<_> = list.iter().filter(|d| d.name.to_lowercase().contains(&part)).collect();
            assert_eq!(hits.len(), 1, "名前の一部が {} 個のデバイスに当たった（1つに決まるようにする）", hits.len());
            let i = doc.add(DeviceRef { id: Some(hits[0].id.clone()), name: hits[0].name.clone() }).expect("足せない");
            doc.slots[i].as_mut().expect("足した枠").on = true;
        }
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("library.db"), dir.join("artwork").join("embedded")).unwrap();
        outputs::save(&db, &doc).unwrap();
        println!("出力先を {} 個、オンで入れた", doc.slots.iter().flatten().count());
    }

    /// 部品が panic しても、役のスレッドは止まらず次の知らせを受ける
    #[test]
    fn runner_survives_a_panicking_backend() {
        struct Panics(Rc<RefCell<usize>>);
        impl Backend for Panics {
            type Stream = ();
            fn find_output(&mut self, _: Option<&str>) -> Option<(String, String)> {
                *self.0.borrow_mut() += 1;
                panic!("test panic in the backend");
            }
            fn inputs(&mut self) -> Vec<DeviceInfo> {
                vec![]
            }
            fn open_output(&mut self, _: &str, _: u64) -> Result<(), String> {
                Ok(())
            }
            fn open_input(&mut self, _: &str, _: u64) -> Result<(), String> {
                Ok(())
            }
        }
        let calls: Rc<RefCell<usize>> = Rc::default();
        let (tx, rx) = unbounded();
        tx.send(Msg::Outputs([spec(Some("a"), true, 0), None, None])).unwrap();
        tx.send(Msg::Outputs([spec(Some("b"), true, 0), None, None])).unwrap();
        tx.send(Msg::Shutdown).unwrap();
        run(Keeper::new(Panics(calls.clone())), rx, |_| {});
        assert_eq!(*calls.borrow(), 2);
    }
}
