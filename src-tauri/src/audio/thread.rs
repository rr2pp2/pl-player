//! 音声スレッド本体。デコード → 曲の側の輪 → 出力ごとの流し込み。命令と通知を受けて状態を変える。
//!
//! v3.8.0（同時再生。仕様 13.1・13.5）：
//! - 仮想の再生時計（`Clock`）が位置と曲の終わりを決める。出力が無くても（全部オフでも）進む。
//!   速さは基準の出力1つに寄せる（基準は伸び縮みさせない＝出力が1つだけなら 3.7.0 と同じ音）
//! - 出力は枠3つ。どれも同じ「開始時刻の門」で入る（再生開始・再開・シーク・曲の切り替え・途中でオン・戻ってきた）
//! - 抜けた出力はその枠だけ切断中にして手放し、つなぎ直す（知らせの直後、0.5・1・2 秒、そのあと一覧にある間は 5 秒おき）
//! - オンの出力が全部鳴らせなくなったら一時停止（戻っても自動では再生しない）
//! - デバイスを開くのは別のスレッド（`pl-audio-open`）。開くのに時間がかかる機器（Bluetooth など）でも、
//!   ほかの出力への書き込みを止めない。開けたストリームは知らせの通り道で受け取る
//!
//! プラグイン（VST3）の1段目（プラグインの仕様 3.6・3.7）：
//! - `halt` と `Lane::flush` に「切るか」を渡す。切る：`Load`・シーク・遅らせ量の変更・`rewarm`・Lane の作り直し。
//!   切らない：一時停止→再開・`Stop`・曲の終わり・同期の入り直し（`Control::Reenter`）。印は OR で足す
//! - `Command::SetPlugin` で枠に受け渡しを付ける・外す（入り直す）。Lane が無い間は枠が預かり、開けた Lane に付ける
//! - `check_end`：時計の終わりの判定は今のまま（L を足さない）。待たない。そのとき Running でプラグインを通している出力が
//!   押し出し済みでなければ、ログに1行だけ出す（待っても、鳴る時刻を過ぎて返った音はコールバックが読み捨てるので取り戻せない）
//!
//! 2段目（プラグインの仕様 3.3・3.9）：
//! - 起こし役（`waker.rs`）：プラグインを通している出力があるあいだだけ動かす。「起きて」（`Internal::Wake`）で
//!   待ちの時間を待たずに起き、受け取ったら印を下ろす（積まれるのは1通まで）。待ちの時間そのものは今のまま
//! - 子が止まった（受け渡しの `alive` が false）出力は、受け渡しを外して素通りで入り直す（途切れ約 0.1 秒）。
//!   枠が預かっている受け渡しも捨てる
//!
//! 9章の1 の数え（プラグインの仕様。開発台帳の B25。`watch.rs`）：`tick` ごとに起きた間隔を数え、`tuning::PLUGIN_WATCH_MS`（1分）ごとに
//! コールバックの音の穴（枠ごとの原子変数）・帰りのブロックの異常（Lane）・起こし役の数えを読んで 0 に戻す。その間にプラグインを
//! 通して鳴らしていた出力があれば、ログに1行（`plugin watch ...`）出す。鳴っていた出力を入り直させるたびに、理由を数える
//! （`Slot::note_reentry`。検査1回目の指摘1）

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{select, unbounded, Receiver, Sender};

use super::decoder::Decoder;
use super::devices;
use super::engine::{Command, Event, Internal, OutputSpec, OutputSpecs, OutputStatus, UnavailableReason};
use super::lane::{Control, Lane, Phase};
use super::output::{OpenFail, OutputBank, OutputStream, SLOTS};
use super::plugin_link::{PluginLink, WakeSource};
use super::resample::{Converter, STRETCH_CHUNK};
use super::waker::Waker;
use super::watch::{self, Hist, OutputWatch, Reentries, ReturnTally, Why};
use super::song_ring::{SongRing, RING_CHANNELS};
use super::sync::{
    delay_frames, ms_to_ns, pick_reference, plan_gate, qpc_now_ns, retry_delay_ms, track_ended, tuning, Clock,
};
use crate::error::{AppError, ErrorKind};

const POSITION_INTERVAL: Duration = Duration::from_millis(250);
/// 音声スレッドの部品が panic したときの知らせの間隔（v3.1.1）
const PANIC_NOTICE_INTERVAL: Duration = Duration::from_secs(5);
/// 再生を始めるとき、温まっている途中の出力をこれだけ待つ（それより遅いものは途中から入る）
const START_WAIT: Duration = Duration::from_millis(600);

pub(super) fn spawn(
    cmd_rx: Receiver<Command>,
    int_rx: Receiver<Internal>,
    int_tx: Sender<Internal>,
    ev_tx: Sender<Event>,
    bank: Arc<OutputBank>,
    outputs: OutputSpecs,
) {
    let (open_tx, open_rx) = unbounded();
    let opener = Arc::new(OpenerShared::default());
    spawn_opener(open_rx, opener.clone(), bank.clone(), int_tx.clone());
    std::thread::Builder::new()
        .name("pl-audio".into())
        .spawn(move || {
            let mut t = AudioThread::new(ev_tx, bank, open_tx, opener);
            t.waker = Some(Waker::new(int_tx, tuning::PLUGIN_WAKE_MS));
            t.set_outputs(outputs);
            t.run(cmd_rx, int_rx);
        })
        .expect("spawn audio thread");
}

/// デバイスを開いてほしい（音声スレッド → 開く役）
#[derive(Debug)]
pub(super) struct OpenRequest {
    slot: usize,
    serial: u64,
    device_id: Option<String>,
}

/// 音声スレッドと開く役が共有する、枠ごとの番号
#[derive(Default)]
pub(super) struct OpenerShared {
    /// 今その枠が欲しい頼みの番号（0 は何も欲しくない）。音声スレッドが頼む前に書き、オフ・差し替えで 0 にする
    wanted: [AtomicU64; SLOTS],
    /// 開く役が実際に開き始めた頼みの番号（待ちの上限は、頼んだ時刻ではなくここから数える）
    started: [AtomicU64; SLOTS],
}

/// デバイスを開く役。頼まれた順に1つずつ開き、結果を音声スレッドへ返す。
/// 開けなかったときは、そのデバイスが一覧にあるかも引き直す（13.5 の12：一覧にある＝開けません／無い＝切断中）。
/// 音声スレッドが終わる（頼みの通り道が閉じる）と終わる
fn spawn_opener(rx: Receiver<OpenRequest>, shared: Arc<OpenerShared>, bank: Arc<OutputBank>, int_tx: Sender<Internal>) {
    let _ = std::thread::Builder::new().name("pl-audio-open".into()).spawn(move || {
        let tx = int_tx.clone();
        run_opener(
            &rx,
            &shared,
            |r| {
                let result = guard_open(|| {
                    OutputStream::open(r.device_id.as_deref(), r.slot, r.serial, bank.clone(), int_tx.clone()).map(Box::new)
                });
                let present =
                    result.is_ok() || guard_open(|| Ok(devices::find_output(r.device_id.as_deref()).is_some())).unwrap_or(true);
                (result, present)
            },
            |m| tx.send(m).is_ok(),
        );
    });
}

/// 開く役の中身。**その枠がもう欲しがっていない頼み（古い番号）は開かずに捨てる**（開くと、捨てる結果のために
/// デバイスを一瞬掴み、無音を鳴らす。遅い機器では、溜まった古い頼みを開いている間に今の頼みが待たされ続ける）。
/// 開き始めたら、その番号を `started` に書く
fn run_opener(
    rx: &Receiver<OpenRequest>,
    shared: &OpenerShared,
    mut open: impl FnMut(&OpenRequest) -> (Result<Box<OutputStream>, OpenFail>, bool),
    mut send: impl FnMut(Internal) -> bool,
) {
    while let Ok(r) = rx.recv() {
        let Some(want) = shared.wanted.get(r.slot) else { continue };
        if want.load(Ordering::Acquire) != r.serial {
            continue;
        }
        shared.started[r.slot].store(r.serial, Ordering::Release);
        let (result, present) = open(&r);
        if !send(Internal::Opened { slot: r.slot, serial: r.serial, result, present }) {
            break;
        }
    }
}

/// 開く役の中で部品（cpal・ドライバ）が panic しても、開く役のスレッドを止めない。「開けません（その他）」として返す
/// 
fn guard_open<T>(f: impl FnOnce() -> Result<T, OpenFail>) -> Result<T, OpenFail> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(OpenFail::Other("panicked while opening the device".into())))
}

/// 一覧の引き方（テストでは実際の一覧を引かずに差し替える）
#[derive(Clone, Copy)]
struct DeviceLookup {
    /// ID（None は既定のデバイス）で探して、名前・実際の ID・自動のアイコン
    find: fn(Option<&str>) -> Option<(String, Option<String>, &'static str)>,
    default_id: fn() -> Option<String>,
}

fn real_find(id: Option<&str>) -> Option<(String, Option<String>, &'static str)> {
    devices::find_output(id).map(|d| (devices::device_name(&d), devices::device_id(&d), devices::device_kind(&d)))
}

const REAL_LOOKUP: DeviceLookup = DeviceLookup { find: real_find, default_id: devices::default_output_id };

struct Track {
    path: PathBuf,
    token: u64,
    decoder: Decoder,
    /// デコードしたものを曲の側の輪（2ch・開いたときのレート）へそろえる
    converter: Option<Converter>,
    decoded: Vec<f32>,
    /// 変換済みで、まだ輪に入っていないサンプル
    staged: Vec<f32>,
    eof: bool,
    ring: SongRing,
}

/// つなぎ直しの予定
#[derive(Debug, Clone, Copy)]
struct Retry {
    attempt: u32,
    at: Instant,
}

#[derive(Default)]
struct Slot {
    spec: Option<OutputSpec>,
    lane: Option<Lane>,
    status: Option<(OutputStatus, Option<UnavailableReason>)>,
    name: Option<String>,
    resolved_id: Option<String>,
    kind: Option<&'static str>,
    /// 最後に知らせた状態
    reported: Option<(OutputStatus, Option<UnavailableReason>, Option<String>)>,
    retry: Option<Retry>,
    /// 一覧に無いので、デバイスの知らせを待っている
    waiting_notice: bool,
    /// オンのまま鳴らせなくなった（戻ったら「戻りました」と知らせる）
    lost: bool,
    /// 遅らせ量を変えた：この時刻に入り直す
    delay_apply_at: Option<Instant>,
    /// 開く役に頼んで、結果を待っている（その頼みの番号）
    opening: Option<u64>,
    /// 開く役が実際に開き始めたのを見た時刻（待ちの上限はここから数える）
    opening_since: Option<Instant>,
    /// 開き始めてから上限を過ぎた：「開けません」と出し、鳴らせる見込みとしては数えない。
    /// 頼みは取り消さず、結果が届けば（その枠がまだ同じデバイスを欲しがっていれば）採る＝遅い機器でもいずれつながる
    open_overdue: bool,
    /// Lane が無い間に預かっている、プラグインとの受け渡し（開けた Lane に付ける。プラグインの仕様 8章）
    plugin: Option<PluginLink>,
    /// 4段目（3.12）：プラグインの用意を待っている子の番号（`Command::SetPluginWait`）
    plugin_wait: Option<u64>,
    /// 9章の1 の数え（B25）：この1分に閉じた Lane の帰りのブロックの異常・この1分にプラグインを通して鳴らしていた・出力のレート
    watch_returns: ReturnTally,
    watch_plugin: bool,
    watch_rate: u32,
    /// 9章の1 の数え：この1分に、鳴っていた（門を開いていた）この枠を入り直させた回数（理由別）
    watch_reentries: Reentries,
}

impl Slot {
    fn on(&self) -> bool {
        self.spec.as_ref().is_some_and(|s| s.on)
    }
    fn delay_ms(&self) -> u32 {
        self.spec.as_ref().map(|s| s.delay_ms).unwrap_or(0)
    }
    /// 9章の1 の数え（検査1回目の指摘1）：鳴っている（門を開いた）Lane を入り直させる・閉じる直前に呼び、理由を数える。
    /// 入り直しの間は門が無いので、無音でもコールバックの穴には出ない。門の無い Lane（入り直し中・一時停止中）は数えない
    fn note_reentry(&mut self, why: Why) {
        if self.lane.as_ref().is_some_and(|l| l.phase == Phase::Running) {
            self.watch_reentries.note(why);
        }
    }
}

struct AudioThread {
    ev: Sender<Event>,
    bank: Arc<OutputBank>,
    open_tx: Sender<OpenRequest>,
    opener: Arc<OpenerShared>,
    lookup: DeviceLookup,
    slots: [Slot; SLOTS],
    track: Option<Track>,
    clock: Clock,
    playing: bool,
    /// 再生を始める（出力が温まるのを待っている）
    start_pending: Option<Instant>,
    /// 一度でも曲を開いた（3.7.0 と同じく、それまではデバイスを開かない）
    ever_loaded: bool,
    reference: Option<usize>,
    ref_offset: f64,
    ref_needs_offset: bool,
    ref_bad_since: Option<u64>,
    last_follow_ns: u64,
    sync_ok: bool,
    serial: u64,
    last_tick_ns: u64,
    devices_dirty_at: Option<Instant>,
    last_pos_emit: Instant,
    /// 部品が panic したことを最後に知らせた token と時刻（v3.1.1。同じ token で続けて起きるときは知らせを間引く）
    last_panic_notice: Option<(Option<u64>, Instant)>,
    /// 起こし役（プラグインの仕様 3.3。テストでは None）
    waker: Option<Waker>,
    /// 9章の1 の数え（B25）：今の1分を数え始めた時刻（QPC ns。0 はまだ）・前の `tick` の時刻・`tick` の間隔
    watch_since_ns: u64,
    watch_last_tick_ns: u64,
    woke: Hist,
}

impl AudioThread {
    fn new(ev: Sender<Event>, bank: Arc<OutputBank>, open_tx: Sender<OpenRequest>, opener: Arc<OpenerShared>) -> Self {
        Self {
            ev,
            bank,
            open_tx,
            opener,
            lookup: REAL_LOOKUP,
            slots: Default::default(),
            track: None,
            clock: Clock::new(48_000, 0.0),
            playing: false,
            start_pending: None,
            ever_loaded: false,
            reference: None,
            ref_offset: 0.0,
            ref_needs_offset: true,
            ref_bad_since: None,
            last_follow_ns: 0,
            sync_ok: true,
            serial: 0,
            last_tick_ns: 0,
            devices_dirty_at: None,
            last_pos_emit: Instant::now(),
            last_panic_notice: None,
            waker: None,
            watch_since_ns: 0,
            watch_last_tick_ns: 0,
            woke: Hist::new(),
        }
    }

    fn run(&mut self, cmd_rx: Receiver<Command>, int_rx: Receiver<Internal>) {
        loop {
            let timeout = if self.needs_decode() { Duration::from_millis(1) } else { Duration::from_millis(5) };
            select! {
                recv(cmd_rx) -> c => match c {
                    Ok(Command::Shutdown) | Err(_) => break,
                    Ok(c) => self.handle_guarded(c),
                },
                recv(int_rx) -> i => if let Ok(i) = i {
                    let token = self.current_token();
                    self.guarded(token, |t| t.handle_internal(i));
                },
                default(timeout) => {}
            }
            let token = self.current_token();
            self.guarded(token, |t| t.tick());
        }
        for s in self.slots.iter_mut() {
            s.lane = None;
        }
    }

    fn current_token(&self) -> Option<u64> {
        self.track.as_ref().map(|t| t.token)
    }

    /// 命令を1つ処理する。曲を開く命令なら、その曲の通し番号で知らせる
    fn handle_guarded(&mut self, c: Command) {
        let token = match &c {
            Command::Load { token, .. } => Some(*token),
            _ => self.current_token(),
        };
        self.guarded(token, |t| t.handle(c));
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の2）：細工したファイルなどで部品が panic しても、音声スレッドを止めない。
    /// その曲を手放して一時停止し、「再生できない」として知らせる（司令塔は次の曲へ進むか、一時停止にする）
    fn guarded(&mut self, token: Option<u64>, f: impl FnOnce(&mut Self)) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).is_ok() {
            return;
        }
        self.track = None;
        // 曲を手放す。響きは次の Load で切る
        self.halt(false, Why::Error);
        // 曲と関係ない箇所で毎回 panic しても、知らせ（とログ）は PANIC_NOTICE_INTERVAL に1回まで。
        // v3.1.1：間引くのは「前と同じ token（token なし同士を含む）」のときだけ。
        // 別の曲（token が違う）の panic は、間隔の中でも必ず知らせる（司令塔がその曲の結果を待ち続けないように）
        if self
            .last_panic_notice
            .is_some_and(|(last, at)| last == token && at.elapsed() < PANIC_NOTICE_INTERVAL)
        {
            return;
        }
        self.last_panic_notice = Some((token, Instant::now()));
        tracing::error!("audio thread: a component panicked; the track was dropped");
        let _ = self.ev.send(Event::Error {
            token,
            error: AppError::new(ErrorKind::PlaybackFailed, "internal error in the audio thread"),
        });
        let _ = self.ev.send(Event::Playing(false));
    }

    fn emit(&self, e: Event) {
        let _ = self.ev.send(e);
    }

    fn emit_error(&self, token: Option<u64>, error: AppError) {
        tracing::warn!("audio error: {error}");
        self.emit(Event::Error { token, error });
    }

    fn rate(&self) -> u32 {
        self.track.as_ref().map(|t| t.ring.rate()).unwrap_or(48_000)
    }

    fn position_ms(&self, now_ns: u64) -> u64 {
        let pos = self.clock.pos_at(now_ns as f64).max(0.0);
        (pos * 1000.0 / self.rate().max(1) as f64) as u64
    }

    fn emit_position(&mut self, force: bool) {
        if !force && (!self.playing || self.last_pos_emit.elapsed() < POSITION_INTERVAL) {
            return;
        }
        if let Some(t) = &self.track {
            let pos = self.position_ms(qpc_now_ns());
            let dur = t.decoder.duration_ms;
            self.emit(Event::Position {
                token: t.token,
                position_ms: if dur > 0 { pos.min(dur) } else { pos },
                duration_ms: dur,
            });
        }
        self.last_pos_emit = Instant::now();
    }

    /// 鳴らすのをやめる（一時停止・曲を手放す・エラー）。時計は止め、出力の輪は空にする。
    /// `cut`：次に門を開けたとき、プラグインの響きを切るか（プラグインの仕様 3.7。切るのは曲を開くときだけ）
    /// `why`：入り直しの理由（9章の1 の数え）
    fn halt(&mut self, cut: bool, why: Why) {
        self.playing = false;
        self.start_pending = None;
        self.bank.paused.store(true, Ordering::Relaxed);
        self.clock.stop(qpc_now_ns());
        for s in self.slots.iter_mut() {
            s.note_reentry(why);
            if let Some(l) = s.lane.as_mut() {
                l.flush(cut);
            }
        }
    }

    fn set_playing(&mut self, p: bool) {
        if p {
            self.start_playing();
        } else {
            // 一時停止：切らない（再開の頭で、止める前に処理していた音が少し重なる。3.7）
            self.halt(false, Why::Pause);
            self.emit(Event::Playing(false));
        }
    }

    /// 再生を始める。オンの出力があるのに1つも鳴らせないなら、始めずに知らせる（2.5）
    fn start_playing(&mut self) {
        if self.track.is_none() {
            return;
        }
        self.ensure_lanes();
        if self.none_can_sound() {
            self.halt(false, Why::Device);
            self.emit(Event::Playing(false));
            self.emit(Event::OutputsAllLost);
            return;
        }
        self.playing = true;
        self.start_pending = Some(Instant::now());
        self.emit(Event::Playing(true));
    }

    /// オンの出力先があり、そのどれも鳴らせない（全部オフなら false：無音のまま進む）
    fn none_can_sound(&self) -> bool {
        let mut any_on = false;
        for s in &self.slots {
            if s.on() {
                any_on = true;
                // 開いている途中のものは、鳴らせる見込みとして数える（結果が来たら数え直す）。上限を過ぎたものは数えない
                if s.lane.is_some() || (s.opening.is_some() && !s.open_overdue) {
                    return false;
                }
            }
        }
        any_on
    }

    fn check_all_lost(&mut self) {
        if (self.playing || self.start_pending.is_some()) && self.none_can_sound() {
            self.halt(false, Why::Device);
            self.emit(Event::Playing(false));
            self.emit(Event::OutputsAllLost);
            self.emit_position(true);
        }
    }

    fn handle(&mut self, c: Command) {
        match c {
            Command::Load { path, start_ms, play, token } => self.load(path, start_ms, play, token),
            Command::Play => {
                if self.track.is_some() && !self.playing {
                    self.set_playing(true);
                }
            }
            Command::Pause => {
                self.set_playing(false);
                self.emit_position(true);
            }
            Command::Stop => {
                // 止める：切らない（次の Load で切る）
                self.halt(false, Why::Track);
                self.emit(Event::Playing(false));
                self.track = None;
            }
            Command::Seek(ms) => self.seek(ms),
            Command::SetOutputs(o) => {
                self.set_outputs(o);
                self.check_all_lost();
            }
            Command::SetPlugin { slot, link } => self.set_plugin(slot, link),
            Command::SetPluginWait { slot, serial } => self.set_plugin_wait(slot, serial),
            Command::Shutdown => {}
            #[cfg(test)]
            Command::TestPanic => panic!("test panic in the audio thread"),
        }
    }

    fn handle_internal(&mut self, i: Internal) {
        match i {
            Internal::StreamError { slot, serial, kind, msg } => {
                let Some(s) = self.slots.get_mut(slot) else { return };
                if s.lane.as_ref().map(|l| l.stream.serial) != Some(serial) {
                    return; // 閉じたストリームの遅れた知らせ
                }
                match kind {
                    cpal::ErrorKind::DeviceNotAvailable
                    | cpal::ErrorKind::StreamInvalidated
                    | cpal::ErrorKind::DeviceChanged => {
                        tracing::info!("output {slot}: stream stopped ({kind:?}): {msg}");
                        // その枠だけ手放し、すぐ開き直してみる（既定のデバイスが替わった・形式が変わった・抜けた）
                        self.slots[slot].note_reentry(Why::Device);
                        self.close_lane(slot);
                        self.slots[slot].retry = None;
                        self.slots[slot].waiting_notice = false;
                        if self.ever_loaded {
                            self.open_slot(slot);
                        }
                        self.report(slot);
                        self.check_all_lost();
                        self.emit(Event::DevicesChanged);
                    }
                    cpal::ErrorKind::Xrun => {}
                    _ => tracing::warn!("stream error: {kind:?} {msg}"),
                }
            }
            Internal::DevicesChanged => {
                self.devices_dirty_at = Some(Instant::now() + Duration::from_millis(tuning::DEVICE_NOTICE_DEBOUNCE_MS));
                self.emit(Event::DevicesChanged);
            }
            Internal::Opened { slot, serial, result, present } => self.finish_open(slot, serial, result, present),
            // 起こし役から：印を下ろす（このあとの tick で全部の出力の帰りと送りを見る）
            Internal::Wake => {
                if let Some(w) = self.waker.as_ref() {
                    w.ack();
                }
            }
        }
    }

    // ---------------- 出力の枠 ----------------

    fn set_outputs(&mut self, new: OutputSpecs) {
        for (i, spec) in new.into_iter().enumerate() {
            let old = self.slots[i].spec.clone();
            if old == spec {
                continue;
            }
            let device_changed = old.as_ref().map(|s| &s.device_id) != spec.as_ref().map(|s| &s.device_id);
            let on_changed = old.as_ref().is_some_and(|s| s.on) != spec.as_ref().is_some_and(|s| s.on);
            let delay_changed = old.as_ref().map(|s| s.delay_ms) != spec.as_ref().map(|s| s.delay_ms);
            let now_on = spec.as_ref().is_some_and(|s| s.on);
            self.slots[i].spec = spec;
            if !now_on || device_changed || on_changed {
                // オフにした・デバイスを差し替えた：手放す（オンなら開き直す）
                self.close_lane(i);
                let s = &mut self.slots[i];
                if device_changed {
                    // 前のデバイスの名前を、差し替え先の名前として出さない
                    s.name = None;
                    s.resolved_id = None;
                    s.kind = None;
                    // 司令塔はこの枠の状態を消している。同じ名前の別デバイス（同じ機種の2台目など）でも知らせ直す
                    s.reported = None;
                }
                s.retry = None;
                s.waiting_notice = false;
                s.lost = false;
                s.delay_apply_at = None;
                if !now_on {
                    s.status = Some((OutputStatus::Off, None));
                } else {
                    s.status = None;
                }
            } else if delay_changed && self.slots[i].lane.is_some() {
                // 遅らせ量だけ：つまみを止めて約150ms 後に、その出力だけ入り直す
                self.slots[i].delay_apply_at = Some(Instant::now() + Duration::from_millis(tuning::DELAY_APPLY_AFTER_MS));
            }
        }
        self.check_duplicates();
        if self.ever_loaded {
            self.ensure_lanes();
        } else {
            self.refresh_idle_status();
        }
        for i in 0..SLOTS {
            self.report(i);
        }
    }

    /// 枠にプラグインとの受け渡しを付ける・外す。Lane があれば付け替えて入り直す（次の門で切る）。無ければ預かる
    fn set_plugin(&mut self, i: usize, link: Option<PluginLink>) {
        let Some(s) = self.slots.get_mut(i) else { return };
        s.note_reentry(Why::Plugin);
        match s.lane.as_mut() {
            Some(l) => l.set_link(link),
            None => s.plugin = link,
        }
    }

    /// 4段目（3.12）：プラグインの用意を待つ・待たない。待ち始めたとき、その枠がもう鳴っていれば（素通りで鳴っている・
    /// 前のレートの受け渡しのまま）止めて、用意ができるまで門を開けない（効いていない音を出さない。A2）
    fn set_plugin_wait(&mut self, i: usize, serial: Option<u64>) {
        let Some(s) = self.slots.get_mut(i) else { return };
        if s.plugin_wait == serial {
            return;
        }
        s.plugin_wait = serial;
        if self.preparing(i) {
            self.slots[i].note_reentry(Why::Plugin);
            if let Some(l) = self.slots[i].lane.as_mut() {
                if l.phase != Phase::Idle {
                    l.flush(true);
                }
            }
        }
    }

    /// 4段目（3.12）：その枠はプラグインの用意を待っている（待つ番号があり、生きた受け渡しがレートの合う形で付いていない）
    fn preparing(&self, i: usize) -> bool {
        let s = &self.slots[i];
        s.plugin_wait.is_some() && !s.lane.as_ref().is_some_and(|l| l.plugin_on() && !l.link_dead())
    }

    /// 子が止まった受け渡しを外す。Lane に付いていれば素通りで入り直す（途切れ約 0.1 秒。再生は続ける。3.9）。
    /// 4段目：その子の用意を待っていたなら、待つのもやめる（素通りで鳴らす。3.12）
    fn drop_dead_links(&mut self) {
        for i in 0..SLOTS {
            let s = &mut self.slots[i];
            let mut dead_serial = None;
            if s.lane.as_ref().is_some_and(|l| l.link_dead()) {
                s.note_reentry(Why::HostStopped);
            }
            if let Some(l) = s.lane.as_mut() {
                if l.link_dead() {
                    tracing::warn!("output {i}: the plugin host stopped; playing without plugins");
                    dead_serial = l.link().map(|k| k.serial);
                    l.set_link(None);
                }
            }
            if s.plugin.as_ref().is_some_and(|p| !p.port.alive()) {
                dead_serial = s.plugin.as_ref().map(|k| k.serial);
                s.plugin = None;
            }
            if dead_serial.is_some() && dead_serial == s.plugin_wait {
                s.plugin_wait = None;
            }
        }
    }

    /// 起こし役が待つ帰りの合図を、プラグインを通している出力のものにそろえる（無ければ起こし役は止まる）
    fn refresh_waker(&mut self) {
        let Some(w) = self.waker.as_mut() else { return };
        let mut hs = [WakeSource::default(); SLOTS];
        let mut n = 0;
        for s in &self.slots {
            if let Some(h) = s.lane.as_ref().filter(|l| l.plugin_on()).and_then(|l| l.link()).and_then(|k| k.port.wake_handle()) {
                hs[n] = h;
                n += 1;
            }
        }
        w.set_sources(&hs[..n]);
    }

    fn close_lane(&mut self, i: usize) {
        if let Some(mut l) = self.slots[i].lane.take() {
            l.stream.pause_stream();
            // 9章の1 の数えは、その1分のログまで枠が持つ
            let r = l.take_returns();
            self.slots[i].watch_returns.add(r);
            // 受け渡しは枠が預かり、次に開けた Lane に付ける
            self.slots[i].plugin = l.take_link();
        }
        // 開いている途中なら、その結果は受け取らない（届いたら捨てる＝デバイスを手放す）。
        // まだ開き始めていない頼みは、開く役が開かずに捨てる
        self.slots[i].opening = None;
        self.slots[i].opening_since = None;
        self.slots[i].open_overdue = false;
        self.opener.wanted[i].store(0, Ordering::Release);
        if self.reference == Some(i) {
            self.reference = None;
            self.ref_bad_since = None;
        }
    }

    /// 既定のデバイスを選んでいる枠が、ほかの枠のデバイスと同じになったら「重複」にして鳴らさない（2.1）
    fn check_duplicates(&mut self) {
        let has_default = self.slots.iter().any(|s| s.spec.as_ref().is_some_and(|x| x.device_id.is_none()));
        if !has_default {
            return;
        }
        let def = (self.lookup.default_id)();
        let explicit: Vec<String> =
            self.slots.iter().filter_map(|s| s.spec.as_ref().and_then(|x| x.device_id.clone())).collect();
        for i in 0..SLOTS {
            let is_default = self.slots[i].spec.as_ref().is_some_and(|x| x.device_id.is_none());
            if !is_default {
                continue;
            }
            let dup = def.as_ref().is_some_and(|d| explicit.contains(d));
            let was_dup = matches!(self.slots[i].status, Some((OutputStatus::Duplicate, _)));
            if dup {
                self.close_lane(i);
                let s = &mut self.slots[i];
                s.retry = None;
                if s.on() {
                    s.status = Some((OutputStatus::Duplicate, None));
                }
            } else if was_dup {
                self.slots[i].status = None;
            }
        }
    }

    fn is_duplicate(&self, i: usize) -> bool {
        matches!(self.slots[i].status, Some((OutputStatus::Duplicate, _)))
    }

    /// オンの枠を開く（開いていない・つなぎ直しの予定が無い・知らせ待ちでない・重複でないもの）
    fn ensure_lanes(&mut self) {
        for i in 0..SLOTS {
            let s = &self.slots[i];
            if s.on()
                && s.lane.is_none()
                && s.opening.is_none()
                && s.retry.is_none()
                && !s.waiting_notice
                && !self.is_duplicate(i)
            {
                self.open_slot(i);
                self.report(i);
            }
        }
    }

    /// 曲を開く前（デバイスをまだ掴まない間）：一覧にあるかだけで状態を出す
    fn refresh_idle_status(&mut self) {
        let def = (self.lookup.default_id)();
        for i in 0..SLOTS {
            if self.slots[i].lane.is_some() || self.is_duplicate(i) {
                continue;
            }
            let Some(spec) = self.slots[i].spec.clone() else {
                self.slots[i].status = None;
                continue;
            };
            if !spec.on {
                self.slots[i].status = Some((OutputStatus::Off, None));
                continue;
            }
            let find = self.lookup.find;
            let dev = match &spec.device_id {
                None => def.as_ref().and_then(|_| find(None)),
                Some(id) => find(Some(id)),
            };
            let s = &mut self.slots[i];
            match dev {
                Some((name, id, kind)) => {
                    s.status = Some((OutputStatus::Ok, None));
                    s.name = Some(name);
                    s.resolved_id = id;
                    s.kind = Some(kind);
                }
                None => s.status = Some((OutputStatus::Disconnected, None)),
            }
        }
    }

    /// 開く役に頼む（結果は `finish_open`）。重複なら頼まない
    fn open_slot(&mut self, i: usize) -> bool {
        let Some(spec) = self.slots[i].spec.clone().filter(|s| s.on) else { return false };
        self.check_duplicates();
        if self.is_duplicate(i) {
            return false;
        }
        self.serial += 1;
        let serial = self.serial;
        self.slots[i].opening = Some(serial);
        self.slots[i].opening_since = None;
        self.slots[i].open_overdue = false;
        // 頼む前に「今欲しいのはこの番号」と書く（前の頼みが開く役に溜まっていても、それは開かれない）
        self.opener.wanted[i].store(serial, Ordering::Release);
        if self.open_tx.send(OpenRequest { slot: i, serial, device_id: spec.device_id }).is_ok() {
            return true;
        }
        // 開く役がいない：印を残さず、開けなかったものとして試し直しに回す
        tracing::warn!("output {i}: the opener thread is gone");
        self.finish_open(i, serial, Err(OpenFail::Other("the opener thread is gone".into())), true);
        false
    }

    /// 開くのに時間がかかっている枠。
    /// 上限は、開く役が**実際に開き始めてから**数える（ほかの枠の遅い機器の後ろで待っている間は数えない）。
    /// 過ぎたら「開けません（その他）」と出し、鳴らせる見込みとしては数えない（ほかに鳴らせる出力が無ければ一時停止）。
    /// ただし頼みは取り消さず、新しい頼みも積まない。結果が届けば採るので、10 秒を超えて開く機器もいずれつながる
    fn check_open_timeouts(&mut self) {
        let limit = Duration::from_millis(tuning::OPEN_TIMEOUT_MS);
        for i in 0..SLOTS {
            let s = &mut self.slots[i];
            let Some(serial) = s.opening else { continue };
            let Some(since) = s.opening_since else {
                if self.opener.started[i].load(Ordering::Acquire) == serial {
                    s.opening_since = Some(Instant::now());
                }
                continue;
            };
            if !s.open_overdue && since.elapsed() >= limit {
                tracing::warn!("output {i}: opening is taking long; still waiting for it");
                s.open_overdue = true;
                s.lost = true;
                s.status = Some((OutputStatus::Unavailable, Some(UnavailableReason::Other)));
                self.report(i);
                self.check_all_lost();
            }
        }
    }

    /// 開く役からの結果。頼んだあとで枠が変わっていたら（オフにした・差し替えた・別の頼みを出した）捨てる
    fn finish_open(&mut self, i: usize, serial: u64, result: Result<Box<OutputStream>, OpenFail>, present: bool) {
        let Some(s) = self.slots.get_mut(i) else { return };
        if s.opening != Some(serial) || !s.on() {
            return; // 古い頼みの結果。ストリームはここで drop されてデバイスを手放す
        }
        s.opening = None;
        s.opening_since = None;
        s.open_overdue = false;
        match result {
            Ok(stream) => {
                s.name = Some(stream.name.clone());
                s.resolved_id = stream.resolved_id.clone();
                s.kind = Some(stream.kind);
                s.status = Some((OutputStatus::Ok, None));
                s.retry = None;
                s.waiting_notice = false;
                s.delay_apply_at = None;
                let returned = std::mem::take(&mut s.lost);
                let name = stream.name.clone();
                // 作り直した Lane は最初の門で響きを切る（3.7）。預かっていた受け渡しを付ける
                let link = s.plugin.take();
                let rate = stream.rate;
                s.lane = Some(Lane::new(*stream, link));
                // 4段目（3.11）：開いたレートを司令塔へ（子のレートと違えば、司令塔が設定し直して付け直す）
                self.emit(Event::OutputOpened { slot: i, rate });
                if returned {
                    self.emit(Event::OutputReturned { slot: i, name });
                }
                self.update_sync();
            }
            Err(f) => {
                if !matches!(f, OpenFail::NotFound) {
                    tracing::info!("output {i}: open failed: {}", f.detail());
                }
                s.lost = true;
                // ：切断中か開けませんかは、cpal のエラーの種類ではなく、一覧にあるかで決める
                s.status = Some(if !present {
                    (OutputStatus::Disconnected, None)
                } else {
                    match f {
                        OpenFail::Format(_) => (OutputStatus::Unavailable, Some(UnavailableReason::Format)),
                        OpenFail::Busy(_) => (OutputStatus::Unavailable, Some(UnavailableReason::Busy)),
                        OpenFail::NotFound | OpenFail::Other(_) => (OutputStatus::Unavailable, Some(UnavailableReason::Other)),
                    }
                });
                let attempt = s.retry.map(|r| r.attempt + 1).unwrap_or(0);
                match retry_delay_ms(attempt, present) {
                    Some(ms) => {
                        s.retry = Some(Retry { attempt, at: Instant::now() + Duration::from_millis(ms) });
                        s.waiting_notice = false;
                    }
                    None => {
                        s.retry = None;
                        s.waiting_notice = true;
                    }
                }
            }
        }
        self.report(i);
        self.check_all_lost();
    }

    /// 開いている出力の時計が全部 QPC とそろっているか（13.1 の2）。そろわない出力を閉じたら、ずれの直しを戻す
    /// 
    fn update_sync(&mut self) {
        let ok = self.slots.iter().filter_map(|s| s.lane.as_ref()).all(|l| l.stream.clock_matches());
        if ok == self.sync_ok {
            return;
        }
        self.sync_ok = ok;
        if !ok {
            tracing::warn!("an output's clock differs from QPC; sync disabled");
            self.reference = None;
            self.emit(Event::SyncUnavailable);
        } else {
            tracing::info!("all output clocks match QPC again; sync enabled");
        }
    }

    /// 状態が変わっていれば知らせる
    fn report(&mut self, i: usize) {
        let s = &self.slots[i];
        let (status, reason) = match (&s.spec, s.status) {
            (None, _) => (OutputStatus::Off, None),
            (Some(sp), _) if !sp.on => (OutputStatus::Off, None),
            (_, Some(st)) => st,
            (_, None) => (OutputStatus::Ok, None),
        };
        let key = (status, reason, s.name.clone());
        if s.reported.as_ref() == Some(&key) {
            return;
        }
        let ev = Event::Output {
            slot: i,
            status,
            reason,
            name: s.name.clone(),
            resolved_id: s.resolved_id.clone(),
            kind: s.kind,
        };
        self.slots[i].reported = Some(key);
        self.emit(ev);
    }

    // ---------------- 曲 ----------------

    fn load(&mut self, path: PathBuf, start_ms: u64, play: bool, token: u64) {
        // 曲が変わる（同じ曲を開き直すのも）：切る（3.7）
        self.halt(true, Why::Track);
        self.emit(Event::Playing(false));
        self.track = None;
        let opened = Decoder::open(&path);
        self.last_tick_ns = qpc_now_ns();
        let mut decoder = match opened {
            Ok(d) => d,
            Err(e) => {
                self.emit_error(Some(token), e);
                return;
            }
        };
        let mut base = 0;
        if start_ms > 0 {
            if let Ok(p) = decoder.seek(start_ms) {
                base = p;
            }
        }
        let rate = decoder.sample_rate.max(1);
        let start_frame = (base as u128 * rate as u128 / 1000) as i64;
        let duration_ms = decoder.duration_ms;
        self.track = Some(Track {
            path,
            token,
            decoder,
            converter: None,
            decoded: Vec::new(),
            staged: Vec::new(),
            eof: false,
            ring: SongRing::new(rate, start_frame),
        });
        let speed = if self.clock.speed() > 0.0 { self.clock.speed() } else { Clock::nominal_speed(rate) };
        self.clock = Clock::new(rate, start_frame as f64);
        // 前の曲と同じレートなら、基準の速さを引き継ぐ（違えば名目から。基準に合わせ直す）
        if (speed / Clock::nominal_speed(rate) - 1.0).abs() < 0.01 {
            self.clock.set_speed(0, speed);
        }
        self.ref_needs_offset = true;
        self.ever_loaded = true;
        self.emit(Event::Loaded { token, duration_ms });
        self.ensure_lanes();
        if play {
            self.start_playing();
        }
        self.emit_position(true);
    }

    fn seek(&mut self, ms: u64) {
        let Some(t) = self.track.as_mut() else { return };
        let ms = if t.decoder.duration_ms > 0 { ms.min(t.decoder.duration_ms.saturating_sub(1)) } else { ms };
        match t.decoder.seek(ms) {
            Ok(p) => {
                let rate = t.ring.rate();
                let frame = (p as u128 * rate as u128 / 1000) as i64;
                t.ring.reset(frame);
                t.staged.clear();
                t.eof = false;
                if let Some(c) = t.converter.as_mut() {
                    c.reset();
                }
                self.clock.set_stopped(frame as f64);
                // シーク：切る（一時停止中なら、再開で切る。3.7）
                for s in self.slots.iter_mut() {
                    s.note_reentry(Why::Seek);
                    if let Some(l) = s.lane.as_mut() {
                        l.flush(true);
                    }
                }
                if self.playing {
                    self.start_pending = Some(Instant::now());
                }
            }
            Err(e) => {
                let token = t.token;
                self.emit_error(Some(token), e);
            }
        }
        self.emit_position(true);
    }

    fn needs_decode(&self) -> bool {
        match &self.track {
            Some(t) => !t.eof && t.ring.free_frames() > t.ring.capacity_frames() / 4,
            None => false,
        }
    }

    /// 遅らせ量の最大（オンの枠。曲のフレーム）
    fn max_delay_frames(&self, open_only: bool) -> f64 {
        let rate = self.rate();
        self.slots
            .iter()
            .filter(|s| s.on() && (!open_only || s.lane.is_some()))
            .map(|s| delay_frames(s.delay_ms(), rate))
            .fold(0.0, f64::max)
    }

    fn decode(&mut self, now_ns: u64) {
        // もう誰も読まない所を捨てる：鳴らしている出力が読む所と、「時計 − 遅らせ量の最大」のうち前のほう
        let keep_back = self.max_delay_frames(false) + 2.0 * STRETCH_CHUNK as f64;
        let clock_pos = self.clock.pos_at(now_ns as f64);
        let lanes_min = self.slots.iter().filter_map(|s| s.lane.as_ref().and_then(|l| l.feed_pos())).min();
        let Some(t) = self.track.as_mut() else { return };
        let mut keep_from = (clock_pos - keep_back).floor() as i64;
        if let Some(m) = lanes_min {
            keep_from = keep_from.min(m);
        }
        t.ring.drop_before(keep_from);
        if let Err((token, path, e)) = fill_ring(t) {
            tracing::warn!("decode error in {}: {e}", path.display());
            self.track = None;
            self.halt(false, Why::Error);
            let _ = self.ev.send(Event::Error { token: Some(token), error: e });
            let _ = self.ev.send(Event::Playing(false));
        }
    }

    fn tick(&mut self) {
        let now = qpc_now_ns();
        // 9章の1 の数え：音声スレッドが実際に起きた間隔
        if self.watch_last_tick_ns != 0 {
            self.woke.add(now.saturating_sub(self.watch_last_tick_ns));
        }
        self.watch_last_tick_ns = now;
        // スリープ明けなど音声スレッドが長く空いた：時計を止めて付け直す（13.1 の1）
        if self.last_tick_ns != 0 && now.saturating_sub(self.last_tick_ns) > ms_to_ns(tuning::STALL_RESET_MS) {
            let pos = self.clock.pos_at(self.last_tick_ns as f64);
            let rate = self.rate();
            self.clock = Clock::new(rate, pos);
            self.reference = None;
            for s in self.slots.iter_mut() {
                s.note_reentry(Why::Stall);
                if let Some(l) = s.lane.as_mut() {
                    l.rewarm();
                }
            }
            if self.playing {
                self.start_pending = Some(Instant::now());
            }
        }
        self.last_tick_ns = now;

        self.update_sync();
        for (i, s) in self.slots.iter_mut().enumerate() {
            if let Some(l) = s.lane.as_mut() {
                l.poll();
                // デバイスがどれだけ先を読むか（強いリセットの門で鳴り始めを遅らせる量のため。プラグインの仕様 3.7）
                l.note_reach(now);
                // 知らせの「鳴る時刻」が跳んだ（つっかえなど。開発台帳の B15）：当てはめの点を、音の跳びとみなした分だけずらした。
                // 受け渡しの深さも同じだけ動いた分は「知らせだけが動いた」とみなし、ずらしていない（2026-12-10）。
                // 文の頭（`output {i}: timing report jumped`）は 10.3 の8 の確かめが探すので変えない
                if let Some(j) = l.timing.take_jump() {
                    let pipe = j.pipe_ms.map_or("-".to_string(), |d| format!("{d:+.1}"));
                    let spread = j.spread_ms.map_or("-".to_string(), |d| format!("{d:.2}"));
                    tracing::info!(
                        "output {i}: timing report jumped by {:+.1} ms; shifted the fit by {:+.1} ms (buffer depth moved {pipe} ms, depth spread {spread} ms, report only {:+.1} ms)",
                        j.told_ms,
                        j.sound_ms(),
                        j.report_ms
                    );
                }
                // 知らせは跳ばないのに、受け渡しの深さだけが動いた：ログに出すだけ（当てはめは変えない。開発台帳の B15）
                if let Some(ms) = l.timing.take_depth_move() {
                    tracing::info!("output {i}: buffer depth moved by {:+.1} ms while the timing report did not; not followed", -ms);
                }
            }
        }
        self.drop_dead_links();
        self.refresh_waker();
        self.resolve_start(now);
        self.update_reference(now);
        self.decode(now);
        self.drive_lanes(now);
        self.check_end(now);
        self.check_open_timeouts();
        self.run_retries();
        self.run_device_notice();
        self.emit_position(false);
        if let Some(line) = self.watch_step(now) {
            tracing::info!("{line}");
        }
    }

    /// 9章の1 の数え（プラグインの仕様。開発台帳の B25）。毎回の `tick` で、プラグインを通して鳴らしている出力に印を付ける。
    /// `tuning::PLUGIN_WATCH_MS` ごとに、全部の数え（コールバックの音の穴・帰りのブロックの異常・起こし役・音声スレッドの間隔）を
    /// 読んで 0 に戻し、その間にプラグインを通して鳴らしていた出力があればログの1行を返す（無ければ数えは捨てる）。
    /// デバイスの名前は入れない
    fn watch_step(&mut self, now: u64) -> Option<String> {
        for s in self.slots.iter_mut() {
            if let Some(l) = s.lane.as_ref() {
                s.watch_rate = l.stream.rate;
                if l.phase == Phase::Running && l.plugin_on() {
                    s.watch_plugin = true;
                }
            }
        }
        if self.watch_since_ns == 0 {
            self.watch_since_ns = now;
            return None;
        }
        let window = now.saturating_sub(self.watch_since_ns);
        if window < ms_to_ns(tuning::PLUGIN_WATCH_MS) {
            return None;
        }
        self.watch_since_ns = now;
        let callbacks = self.bank.take_counts();
        let waker = self.waker.as_ref().map(|w| w.take_stats());
        let woke = self.woke.take();
        let mut outputs = Vec::new();
        for (i, s) in self.slots.iter_mut().enumerate() {
            if let Some(l) = s.lane.as_mut() {
                let r = l.take_returns();
                s.watch_returns.add(r);
            }
            let o = OutputWatch {
                slot: i,
                plugin: std::mem::take(&mut s.watch_plugin),
                rate: s.watch_rate,
                callback: callbacks[i],
                returns: std::mem::take(&mut s.watch_returns),
                reentries: std::mem::take(&mut s.watch_reentries),
            };
            if !o.is_empty() {
                outputs.push(o);
            }
        }
        if !outputs.iter().any(|o| o.plugin) {
            return None;
        }
        Some(watch::line(window, tuning::PLUGIN_AHEAD_MS, &outputs, waker, woke))
    }

    /// 再生を始める：温まっている出力を少し待ってから、時計を「今＋80ms」で動かす。同じ時刻で全部の門が開く。
    /// 強いリセットの門を開ける出力が、デバイスが大きく先を読む出力なら、子の答えを待てるように全部の出力の鳴り始めを
    /// そろって遅らせる（`Lane::restart_gate_extra_ms`。プラグインの仕様 3.7。作者の決定 2026-12-10）
    fn resolve_start(&mut self, now: u64) {
        let Some(since) = self.start_pending else { return };
        if self.track.is_none() {
            self.start_pending = None;
            return;
        }
        let waiting = self.slots.iter().any(|s| s.on() && s.opening.is_some())
            || self
                .slots
                .iter()
                .filter_map(|s| s.lane.as_ref())
                .any(|l| matches!(l.phase, Phase::Warming | Phase::Flushing))
            // 4段目（3.12）：プラグインの用意を待っている出力も、600ms までは待つ（過ぎたらほかの出力から始め、途中参加）
            || (0..SLOTS).any(|i| self.slots[i].on() && self.slots[i].lane.is_some() && self.preparing(i));
        if waiting && since.elapsed() < START_WAIT {
            return;
        }
        let pos = self.clock.pos_at(now as f64);
        let extra = self
            .slots
            .iter()
            .filter(|s| s.on())
            .filter_map(|s| s.lane.as_ref())
            .map(|l| l.restart_gate_extra_ms())
            .max()
            .unwrap_or(0);
        self.clock.start_at(now + ms_to_ns(tuning::GATE_LEAD_MS + extra), pos);
        self.bank.paused.store(false, Ordering::Relaxed);
        self.start_pending = None;
        self.ref_needs_offset = true;
    }

    /// 基準の出力を決め、時計の速さをそれに寄せる（13.1 の1）
    fn update_reference(&mut self, now: u64) {
        if !self.sync_ok {
            self.reference = None;
            return;
        }
        // 基準を失った（閉じた）ら選び直す。鳴っていないだけ（入り直し・一時停止）の間は、時計は直前の速さのまま
        if let Some(r) = self.reference {
            if self.slots[r].lane.is_none() {
                self.reference = None;
                self.ref_bad_since = None;
            }
        }
        let cands: Vec<(usize, f64)> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let l = s.lane.as_ref()?;
                (l.phase == Phase::Running && l.timing.observed_ms() >= tuning::REFERENCE_PICK_AFTER_MS)
                    .then(|| (i, l.timing.jitter_ms().unwrap_or(f64::INFINITY)))
            })
            .collect();
        match self.reference {
            None => {
                if let Some(r) = pick_reference(&cands) {
                    self.set_reference(r);
                }
            }
            Some(r) => {
                let j = self.slots[r].lane.as_ref().and_then(|l| l.timing.jitter_ms()).unwrap_or(0.0);
                if j > tuning::REFERENCE_JITTER_MAX_MS {
                    let since = *self.ref_bad_since.get_or_insert(now);
                    if now.saturating_sub(since) > ms_to_ns(tuning::REFERENCE_JITTER_HOLD_MS) {
                        let better: Vec<(usize, f64)> = cands.iter().copied().filter(|c| c.0 != r && c.1 < j).collect();
                        if let Some(n) = pick_reference(&better) {
                            tracing::info!("reference output {r} -> {n} (jitter {j:.2} ms)");
                            self.set_reference(n);
                        }
                    }
                } else {
                    self.ref_bad_since = None;
                }
            }
        }
        // 基準の位置と速さに時計を寄せる（約100ms ごと）
        let Some(r) = self.reference else { return };
        if now.saturating_sub(self.last_follow_ns) < ms_to_ns(tuning::CONTROL_INTERVAL_MS) {
            return;
        }
        let Some(lane) = self.slots[r].lane.as_ref() else { return };
        // 時計も基準も、開始時刻を過ぎてから（門の前の位置で差を覚えると、時計がずれる）
        if !lane.started(now) || !self.clock.started(now) {
            return;
        }
        let delay = delay_frames(self.slots[r].delay_ms(), self.rate());
        let Some(p) = lane.song_pos_at(now as f64) else { return };
        let pos = p + delay;
        if self.ref_needs_offset {
            // 基準が決まった・入り直した：今の時計の位置との差を覚えて、時計の位置は跳ばさない
            self.ref_offset = self.clock.pos_at(now as f64) - pos;
            self.ref_needs_offset = false;
        }
        let speed = lane.song_speed();
        self.clock.follow(now, pos + self.ref_offset, speed);
        self.last_follow_ns = now;
    }

    fn set_reference(&mut self, r: usize) {
        self.reference = Some(r);
        self.ref_needs_offset = true;
        self.ref_bad_since = None;
        if let Some(l) = self.slots[r].lane.as_mut() {
            l.become_reference();
        }
    }

    /// 出力ごと：門を開く・書く・倍率を決め直す・入り直す
    fn drive_lanes(&mut self, now: u64) {
        let rate = self.rate();
        let can_play = self.playing && self.start_pending.is_none() && self.clock.running() && self.track.is_some();
        for i in 0..SLOTS {
            // 遅らせ量を変えた枠は入り直す。切る（3.7）
            if self.slots[i].delay_apply_at.is_some_and(|at| Instant::now() >= at) {
                self.slots[i].delay_apply_at = None;
                self.slots[i].note_reentry(Why::Delay);
                if let Some(l) = self.slots[i].lane.as_mut() {
                    l.flush(true);
                }
            }
            let delay = delay_frames(self.slots[i].delay_ms(), rate);
            let is_ref = self.reference == Some(i);
            let follow = self.sync_ok && self.reference.is_some() && !is_ref;
            // 4段目（3.12）：プラグインの用意を待っている出力は、門を開けない（用意ができたら途中参加）
            let prep = self.preparing(i);
            let Some(lane) = self.slots[i].lane.as_mut() else { continue };
            if can_play && lane.phase == Phase::Idle && !prep {
                if let Some(g) = plan_gate(&lane.timing, &self.clock, now, delay) {
                    if lane.arm(g, rate, delay, now) && is_ref {
                        // 基準が入り直した：門を過ぎてから、時計との差を覚え直す
                        lane.become_reference();
                        self.ref_needs_offset = true;
                    }
                }
            }
            if let Some(t) = self.track.as_ref() {
                lane.fill(&t.ring);
            }
            if lane.take_restart_late() {
                // 強いリセットの門（プラグインの仕様 3.7）：子が動かし直しを終える前にコールバックが門に近づいた。今までどおり送り始め、
                // 頭は動かし直しが済むまで無音（UI スレッドが塞がっているなど。続けば 3.9 の 1 秒・10 秒）
                tracing::info!("output {i}: the plugin restart (strong reset) was not done before the gate; sending without waiting");
            }
            let mut reenter = None;
            if follow {
                if let Control::Reenter(e) = lane.control(now, &self.clock) {
                    reenter = Some(e);
                }
            }
            if let Some(e) = reenter {
                // 文の頭（`output {i}: off by {e} ms; re-entering`）は変えない。括弧の中は入り直しの診断（開発台帳の B15）
                tracing::info!("output {i}: off by {e:.1} ms; re-entering ({})", self.sync_detail(now));
                // 同期の入り直し：切らない（9章の4で回数を測ってから決める。3.7）
                self.slots[i].note_reentry(Why::Sync);
                if let Some(lane) = self.slots[i].lane.as_mut() {
                    lane.flush(false);
                }
            }
        }
    }

    /// 入り直しのログに添える数（開発台帳の B15 の診断）：基準の枠・時計が基準の見積もりからどれだけ離れているか（ms。＋は時計が先）・
    /// 鳴らしている出力ごとの、知らせの跳び（`StreamTiming::drift_ms`。＋は知らせが遅い側へ跳んだ）と揺れ。
    /// つっかえのあと、どちらの出力の知らせが跳んだか（基準か、入り直す側か）を、録った音と比べて見分けるため
    fn sync_detail(&self, now: u64) -> String {
        let rate = self.rate().max(1) as f64;
        let mut parts = vec![format!("reference {}", self.reference.map_or("-".to_string(), |r| r.to_string()))];
        if let Some(r) = self.reference {
            if let Some(lane) = self.slots[r].lane.as_ref() {
                if let Some(p) = lane.song_pos_at(now as f64) {
                    let pos = p + delay_frames(self.slots[r].delay_ms(), self.rate()) + self.ref_offset;
                    parts.push(format!("clock - reference {:+.1} ms", (self.clock.pos_at(now as f64) - pos) * 1000.0 / rate));
                }
            }
        }
        for (j, s) in self.slots.iter().enumerate() {
            let Some(l) = s.lane.as_ref().filter(|l| l.phase == Phase::Running) else { continue };
            let drift = l.timing.drift_ms().map_or("-".to_string(), |d| format!("{d:+.1}"));
            let jitter = l.timing.jitter_ms().map_or("-".to_string(), |d| format!("{d:.2}"));
            let last = l.timing.last_jump_ms.map_or("-".to_string(), |d| format!("{d:+.1}"));
            parts.push(format!(
                "output {j}: drift from the 30 s fit {drift} ms, jumps {} (last {last} ms), report only {:+.1} ms, depth moves {}, jitter {jitter} ms",
                l.timing.jumps,
                l.timing.report_bias_ms(),
                l.timing.depth_moves
            ));
        }
        parts.join("; ")
    }

    /// 曲の終わり：時計が「曲の長さ＋遅らせ量の最大」に届いたら終える（L は足さない。足すと曲間が出力ごとにそろわない）。
    /// 押し出し済みを待たない（プラグインの仕様 3.6）。鳴る時刻を過ぎて返った音はコールバックが読み捨てるので、待っても
    /// 取り戻せる音が無く、次の曲が遅れるだけのため。押し出し済みでない出力があれば、ログに1行だけ出す
    fn check_end(&mut self, now: u64) {
        if !self.playing || self.start_pending.is_some() {
            return;
        }
        let max_delay = self.max_delay_frames(true);
        let ended = match &self.track {
            Some(t) => {
                let end = t.ring.end_frame().unwrap_or(i64::MAX);
                t.staged.is_empty() && track_ended(t.ring.eof(), end, self.clock.pos_at(now as f64), max_delay)
            }
            None => false,
        };
        if ended {
            let missing = self.push_out_missing_slots();
            if !missing.is_empty() {
                tracing::warn!("outputs {missing:?}: the plugin tail had not come back when the track ended");
            }
            let token = self.current_token().unwrap_or(0);
            self.emit_position(true);
            self.track = None;
            // 曲の終わり：切らない（次の Load で切る。3.7）
            self.halt(false, Why::Track);
            self.emit(Event::Ended { token });
        }
    }

    /// Running でプラグインを通していて、押し出し済みでない出力の枠（曲の終わりのログに使う）
    fn push_out_missing_slots(&self) -> Vec<usize> {
        (0..SLOTS).filter(|&i| self.slots[i].lane.as_ref().is_some_and(|l| l.push_out_missing())).collect()
    }

    /// つなぎ直しの予定が来た枠を試す。失敗の数え方（何回目か）は予定に持ち、結果を受けた `finish_open` が次の予定を決める。
    /// 一覧に無い（知らせ待ち）の枠は予定を持たないので、ここでは試さない
    fn run_retries(&mut self) {
        let now = Instant::now();
        for i in 0..SLOTS {
            let s = &self.slots[i];
            let due = s.retry.is_some_and(|r| now >= r.at);
            if !due || !s.on() || s.lane.is_some() || s.opening.is_some() {
                continue;
            }
            if self.ever_loaded {
                self.open_slot(i);
            } else {
                self.slots[i].retry = None;
                self.refresh_idle_status();
                self.report(i);
            }
        }
    }

    /// デバイスの変化の知らせ（約250ms まとめたもの）：重複を見直し、切断中・開けませんのオンの枠を、すぐ試す
    fn run_device_notice(&mut self) {
        let Some(at) = self.devices_dirty_at else { return };
        if Instant::now() < at {
            return;
        }
        self.devices_dirty_at = None;
        self.check_duplicates();
        for s in self.slots.iter_mut() {
            if s.lane.is_none() {
                s.retry = None;
                s.waiting_notice = false;
            }
        }
        if self.ever_loaded {
            self.ensure_lanes();
        } else {
            self.refresh_idle_status();
        }
        for i in 0..SLOTS {
            self.report(i);
        }
        self.check_all_lost();
    }
}

/// 曲の側の輪に詰める。デコードに失敗したら (token, パス, エラー) を返す
fn fill_ring(t: &mut Track) -> Result<(), (u64, PathBuf, AppError)> {
    let rate = t.ring.rate();
    // 1回の呼び出しで詰めすぎない（命令への反応を遅らせないため）
    for _ in 0..16 {
        if !t.staged.is_empty() {
            let n = t.ring.push(&t.staged);
            t.staged.drain(..n * RING_CHANNELS);
            if !t.staged.is_empty() {
                return Ok(()); // 輪がいっぱい
            }
        }
        if t.eof {
            if !t.ring.eof() {
                t.ring.set_eof();
            }
            return Ok(());
        }
        if t.ring.free_frames() < 4096 {
            return Ok(());
        }
        let need_new = t
            .converter
            .as_ref()
            .map(|c| !c.matches(t.decoder.sample_rate, t.decoder.channels, rate, RING_CHANNELS))
            .unwrap_or(true);
        if need_new {
            t.converter = Some(Converter::new(t.decoder.sample_rate, t.decoder.channels, rate, RING_CHANNELS));
        }
        t.decoded.clear();
        match t.decoder.decode_next(&mut t.decoded) {
            Ok(more) => {
                if let Some(conv) = t.converter.as_mut() {
                    conv.process(&t.decoded, &mut t.staged, !more);
                }
                if !more {
                    t.eof = true;
                }
            }
            Err(e) => {
                t.eof = true;
                t.staged.clear();
                return Err((t.token, t.path.clone(), e));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::engine::{AudioEngine, Command, Event};
    use crate::error::ErrorKind;
    use std::time::Duration;

    fn next_error(ev: &crossbeam_channel::Receiver<Event>) -> (Option<u64>, ErrorKind) {
        loop {
            match ev.recv_timeout(Duration::from_secs(5)).expect("no event from the audio thread") {
                Event::Error { token, error } => return (token, error.kind),
                _ => continue,
            }
        }
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の2）：0 Hz の WAV を開いても、音声スレッドの中で panic が起きても、
    /// スレッドは止まらず、次の命令を受ける。どの場合も出力デバイスは開かない（開く前に失敗する）。
    /// v3.8.0：出力の枠を渡しても、曲を開けるまではデバイスを開かない（3.7.0 と同じ）
    #[test]
    fn audio_thread_survives_zero_rate_and_panics() {
        let dir = crate::test_tmp().join(format!("plp-audio-thread-{}", std::process::id()));
        let wav = super::super::decoder::test_zero_rate_wav(&dir);
        let engine = AudioEngine::start_single(0.0, None);
        let ev = engine.events();
        engine.send(Command::Load { path: wav.clone(), start_ms: 0, play: true, token: 1 });
        assert_eq!(next_error(&ev), (Some(1), ErrorKind::UnsupportedFormat));
        engine.send(Command::TestPanic);
        assert_eq!(next_error(&ev).1, ErrorKind::PlaybackFailed);
        // まだ生きている：次の命令に答える
        engine.send(Command::Load { path: wav, start_ms: 0, play: true, token: 3 });
        assert_eq!(next_error(&ev), (Some(3), ErrorKind::UnsupportedFormat));
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// v3.1.1：同じ panic が毎ループ起きても、知らせは間引く（5 秒に1回まで）。曲は毎回手放す
    #[test]
    fn repeated_panics_are_reported_sparingly() {
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let (open_tx, _open_rx) = crossbeam_channel::unbounded();
        let mut t = super::AudioThread::new(ev_tx, std::sync::Arc::new(super::OutputBank::new()), open_tx, Default::default());
        for _ in 0..100 {
            t.guarded(Some(1), |_| panic!("test panic every loop"));
        }
        let errors = ev_rx.try_iter().filter(|e| matches!(e, Event::Error { .. })).count();
        assert_eq!(errors, 1);
        // 間隔を過ぎたら、同じ token でもまた知らせる
        t.last_panic_notice = Some((Some(1), std::time::Instant::now() - super::PANIC_NOTICE_INTERVAL));
        t.guarded(Some(1), |_| panic!("test panic after the interval"));
        assert_eq!(ev_rx.try_iter().filter(|e| matches!(e, Event::Error { .. })).count(), 1);
        // v3.1.1：5 秒の中でも、token が違う panic（曲 A → 曲 B）は必ず知らせる。
        // Error（その token）と Playing(false) の両方が届く
        for tok in [Some(10), Some(11), None, Some(12)] {
            t.guarded(tok, |_| panic!("test panic on another track"));
            let got: Vec<Event> = ev_rx.try_iter().collect();
            assert!(got.iter().any(|e| matches!(e, Event::Error { token, .. } if *token == tok)), "{tok:?}: {got:?}");
            assert!(got.iter().any(|e| matches!(e, Event::Playing(false))), "{tok:?}: {got:?}");
        }
        // 同じ token がすぐ続けば、また間引く
        t.guarded(Some(12), |_| panic!("same token again"));
        assert_eq!(ev_rx.try_iter().count(), 0);
        // ふつうに終わる処理は何も送らない
        t.guarded(Some(3), |_| {});
        assert_eq!(ev_rx.try_iter().count(), 0);
    }

    /// v3.8.0：全部オフ（出力が無い）でも、時計は進み、位置の知らせが進み、曲の終わりで Ended が来る（仕様 2.1）。
    /// 出力の枠が全部空なので、デバイスは開かない。曲はテスト用の音源（約3秒）の 2.5 秒目から
    #[test]
    fn all_off_advances_and_ends_without_devices() {
        let wav = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("sine.wav");
        let engine = AudioEngine::start([None, None, None], [0.0; 3]);
        let ev = engine.events();
        engine.send(Command::Load { path: wav, start_ms: 2500, play: true, token: 9 });
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let (mut ended, mut playing, mut last_pos, mut positions) = (false, false, 0u64, 0usize);
        while std::time::Instant::now() < deadline {
            match ev.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Playing(true)) => playing = true,
                Ok(Event::Position { token: 9, position_ms, .. }) => {
                    assert!(position_ms + 5 >= last_pos, "position went back: {last_pos} -> {position_ms}");
                    last_pos = position_ms;
                    positions += 1;
                }
                Ok(Event::Ended { token: 9 }) => {
                    ended = true;
                    break;
                }
                Ok(Event::Error { error, .. }) => panic!("{error}"),
                Ok(Event::OutputsAllLost) => panic!("all-off must not pause"),
                Ok(Event::Output { status, .. }) => assert_eq!(status, super::OutputStatus::Off),
                _ => {}
            }
        }
        assert!(playing && ended, "playing {playing} ended {ended}");
        assert!(positions >= 2 && last_pos >= 2500, "positions {positions} last {last_pos}");
    }

    // ---- つなぎ直しの組み立て。デバイスは開かない：開く役への頼みをテストが受け取り、
    // 開けなかった結果だけを渡す。デバイスの ID は実在しない形（`test:`）で、既定のデバイスの枠も作らない（一覧を引かない）

    use super::{AudioThread, OpenRequest, OutputSpec, OutputStatus, UnavailableReason};
    use crate::audio::output::OpenFail;
    use std::time::Instant;

    fn quiet_thread() -> (AudioThread, crossbeam_channel::Receiver<Event>, crossbeam_channel::Receiver<OpenRequest>) {
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let (open_tx, open_rx) = crossbeam_channel::unbounded();
        let mut t = AudioThread::new(ev_tx, std::sync::Arc::new(super::OutputBank::new()), open_tx, Default::default());
        t.ever_loaded = true;
        (t, ev_rx, open_rx)
    }

    fn one(id: &str) -> [Option<OutputSpec>; 3] {
        [Some(OutputSpec { device_id: Some(id.into()), on: true, delay_ms: 0 }), None, None]
    }

    /// 次の予定までの ms（今から）
    fn wait_ms(t: &AudioThread) -> u128 {
        t.slots[0].retry.expect("retry").at.saturating_duration_since(Instant::now()).as_millis()
    }

    fn make_due(t: &mut AudioThread) {
        if let Some(r) = t.slots[0].retry.as_mut() {
            r.at = Instant::now() - Duration::from_millis(1);
        }
    }

    /// 一覧にあるのに開けない：開けません。0.5・1・2 秒あけて試し、そのあと 5 秒おき。
    /// 予定の前には試さない・開いている途中は二重に頼まない・古い頼みの結果は捨てる
    #[test]
    fn retry_counts_failures_and_spaces_attempts() {
        let (mut t, _ev, open_rx) = quiet_thread();
        t.set_outputs(one("test:out-a"));
        let r = open_rx.try_recv().expect("open request");
        assert_eq!((r.slot, r.device_id.as_deref()), (0, Some("test:out-a")));
        assert!(open_rx.try_recv().is_err());
        // 開いている途中は鳴らせる見込みとして数える
        assert!(!t.none_can_sound());
        t.run_retries();
        t.ensure_lanes();
        assert!(open_rx.try_recv().is_err(), "asked twice while opening");
        let mut serial = r.serial;
        // 古い番号の結果は捨てる
        t.finish_open(0, serial + 100, Err(OpenFail::Busy("busy".into())), true);
        assert_eq!(t.slots[0].opening, Some(serial));
        let expect = [500u128, 1000, 2000, 5000, 5000];
        for (n, ms) in expect.iter().enumerate() {
            t.finish_open(0, serial, Err(OpenFail::Busy("busy".into())), true);
            assert_eq!(t.slots[0].status, Some((OutputStatus::Unavailable, Some(UnavailableReason::Busy))));
            assert_eq!(t.slots[0].retry.map(|r| r.attempt), Some(n as u32));
            let w = wait_ms(&t);
            assert!(w <= *ms && w + 200 >= *ms, "attempt {n}: wait {w} ms, expected {ms}");
            assert!(!t.slots[0].waiting_notice);
            // 予定の前には試さない
            t.run_retries();
            assert!(open_rx.try_recv().is_err());
            make_due(&mut t);
            t.run_retries();
            serial = open_rx.try_recv().expect("retry request").serial;
            t.run_retries();
            assert!(open_rx.try_recv().is_err(), "asked twice while opening");
        }
    }

    /// cpal が「デバイスが無い」と返しても、一覧にあれば開けません（5 秒おきに試し続ける）。
    /// 一覧に無ければ切断中で、試さずに知らせを待つ。知らせが来たら、数え直してすぐ試す
    #[test]
    fn missing_devices_wait_for_the_notice_and_restart_the_count() {
        let (mut t, _ev, open_rx) = quiet_thread();
        t.set_outputs(one("test:out-b"));
        let s1 = open_rx.try_recv().unwrap().serial;
        t.finish_open(0, s1, Err(OpenFail::NotFound), true);
        assert_eq!(t.slots[0].status, Some((OutputStatus::Unavailable, Some(UnavailableReason::Other))));
        assert!(t.slots[0].retry.is_some() && !t.slots[0].waiting_notice);
        make_due(&mut t);
        t.run_retries();
        let s2 = open_rx.try_recv().unwrap().serial;
        // 一覧に無い：切断中・予定なし・知らせ待ち。予定も、ほかの入口（ensure_lanes）も試さない
        t.finish_open(0, s2, Err(OpenFail::NotFound), false);
        assert_eq!(t.slots[0].status, Some((OutputStatus::Disconnected, None)));
        assert!(t.slots[0].retry.is_none() && t.slots[0].waiting_notice);
        t.run_retries();
        t.ensure_lanes();
        assert!(open_rx.try_recv().is_err());
        // デバイスの知らせ（まとめる間が過ぎた）：すぐ試し、失敗の数は 0 から
        t.devices_dirty_at = Some(Instant::now() - Duration::from_millis(1));
        t.run_device_notice();
        let s3 = open_rx.try_recv().expect("request after the notice").serial;
        t.finish_open(0, s3, Err(OpenFail::Other("x".into())), true);
        assert_eq!(t.slots[0].retry.map(|r| r.attempt), Some(0));
        let w = wait_ms(&t);
        assert!(w <= 500 && w + 200 >= 500, "{w}");
    }

    /// 再生中にオンの出力が全部鳴らせなくなったら一時停止して知らせる。開いている途中は待つ
    #[test]
    fn all_lost_after_the_last_open_fails() {
        let (mut t, ev, open_rx) = quiet_thread();
        t.set_outputs(one("test:out-c"));
        let s1 = open_rx.try_recv().unwrap().serial;
        t.playing = true;
        t.check_all_lost();
        assert!(t.playing, "paused while still opening");
        t.finish_open(0, s1, Err(OpenFail::NotFound), false);
        assert!(!t.playing);
        let got: Vec<Event> = ev.try_iter().collect();
        assert!(got.iter().any(|e| matches!(e, Event::OutputsAllLost)), "{got:?}");
        assert!(got.iter().any(|e| matches!(e, Event::Playing(false))));
    }

    /// デバイスを差し替えたら、前のデバイスの名前を出さない。オフにしたら、届いた結果は捨てる
    #[test]
    fn replacing_the_device_forgets_the_old_name_and_off_drops_results() {
        let (mut t, ev, open_rx) = quiet_thread();
        t.set_outputs(one("test:out-d"));
        let s1 = open_rx.try_recv().unwrap().serial;
        t.slots[0].name = Some("前のテスト用デバイス".into());
        t.slots[0].kind = Some("headphones");
        let _: Vec<Event> = ev.try_iter().collect();
        t.set_outputs(one("test:out-e"));
        assert_eq!(t.slots[0].name, None);
        assert_eq!(t.slots[0].kind, None);
        let s2 = open_rx.try_recv().unwrap().serial;
        assert_ne!(s1, s2);
        // 前の頼みの結果は捨てる
        t.finish_open(0, s1, Err(OpenFail::Busy("x".into())), true);
        assert_eq!(t.slots[0].opening, Some(s2));
        // オフにしたら、今の頼みの結果も捨てる
        t.set_outputs([Some(OutputSpec { device_id: Some("test:out-e".into()), on: false, delay_ms: 0 }), None, None]);
        assert_eq!(t.slots[0].opening, None);
        t.finish_open(0, s2, Err(OpenFail::Busy("x".into())), true);
        assert_eq!(t.slots[0].status, Some((OutputStatus::Off, None)));
        assert!(t.slots[0].retry.is_none());
    }

    // ----  A・B・C ----

    /// A：開く役の中で panic しても、開く役は止まらず「開けません（その他）」として返る
    #[test]
    fn opener_panic_becomes_an_open_failure() {
        let r: Result<u8, OpenFail> = super::guard_open(|| panic!("test panic inside the opener"));
        assert!(matches!(r, Err(OpenFail::Other(_))), "{r:?}");
        assert!(matches!(super::guard_open(|| Ok(7u8)), Ok(7)));
    }

    /// A：開く役がいない（頼めない）なら、開いている途中の印を残さず、開けなかったものとして試し直しに回す。
    /// 再生中で、ほかに鳴らせる出力が無ければ一時停止して知らせる
    #[test]
    fn no_opener_leaves_no_opening_mark() {
        let (mut t, ev, open_rx) = quiet_thread();
        drop(open_rx);
        t.playing = true;
        t.set_outputs(one("test:out-f"));
        assert_eq!(t.slots[0].opening, None);
        assert_eq!(t.slots[0].status, Some((OutputStatus::Unavailable, Some(UnavailableReason::Other))));
        assert_eq!(t.slots[0].retry.map(|r| r.attempt), Some(0));
        assert!(!t.playing);
        assert!(ev.try_iter().any(|e| matches!(e, Event::OutputsAllLost)));
    }

    /// 開く役の中身：その枠が今欲しい番号の頼みだけを開く。古い頼みは開かずに捨てる
    /// （デバイスを一瞬掴まない）。開き始めたら started に番号を書く。開く処理はテストの関数（デバイスは開かない）
    #[test]
    fn opener_skips_stale_requests_without_opening() {
        let shared = super::OpenerShared::default();
        let (tx, rx) = crossbeam_channel::unbounded();
        for serial in [1u64, 2, 3] {
            tx.send(OpenRequest { slot: 0, serial, device_id: Some("test:slow".into()) }).unwrap();
        }
        tx.send(OpenRequest { slot: 1, serial: 4, device_id: Some("test:other".into()) }).unwrap();
        tx.send(OpenRequest { slot: 1, serial: 5, device_id: Some("test:other".into()) }).unwrap();
        drop(tx);
        shared.wanted[0].store(3, std::sync::atomic::Ordering::Release);
        shared.wanted[1].store(0, std::sync::atomic::Ordering::Release); // 枠1は取り消し済み
        let mut opened = vec![];
        let mut sent = vec![];
        super::run_opener(
            &rx,
            &shared,
            |r| {
                opened.push((r.slot, r.serial));
                (Err(OpenFail::Busy("test".into())), true)
            },
            |m| {
                if let super::Internal::Opened { slot, serial, .. } = m {
                    sent.push((slot, serial));
                }
                true
            },
        );
        assert_eq!(opened, vec![(0, 3)]);
        assert_eq!(sent, vec![(0, 3)]);
        assert_eq!(shared.started[0].load(std::sync::atomic::Ordering::Acquire), 3);
        assert_eq!(shared.started[1].load(std::sync::atomic::Ordering::Acquire), 0);
    }

    /// 10 秒を超えて開く機器でも、いずれつながる：
    /// - 待ちの上限は、開く役が実際に開き始めてから数える（ほかの枠の後ろで待っている間は数えない）
    /// - 上限を過ぎたら「開けません」と出し、鳴らせる見込みとしては数えない（再生中でほかに無ければ一時停止）
    /// - その間、新しい頼みは積まない（古い頼みが溜まらない）。頼みも取り消さない
    /// - 遅れて届いた結果は、その枠がまだ同じデバイスを欲しがっていれば採る（ここでは失敗の結果を渡し、採られて
    ///   試し直しの予定が立つことで確かめる。成功の結果は実際のデバイスが要るので作れないが、採るかどうかの判定は同じ）
    #[test]
    fn slow_device_is_waited_for_and_its_late_result_is_taken() {
        let (mut t, ev, open_rx) = quiet_thread();
        t.set_outputs(one("test:slow"));
        let s1 = open_rx.try_recv().unwrap().serial;
        assert_eq!(t.opener.wanted[0].load(std::sync::atomic::Ordering::Acquire), s1);
        let long_ago = Instant::now() - Duration::from_millis(crate::audio::sync::tuning::OPEN_TIMEOUT_MS + 1);
        // まだ開き始めていない（ほかの枠の後ろで待っている）：時間がたっても数えない
        t.check_open_timeouts();
        assert_eq!(t.slots[0].opening_since, None);
        // 開き始めた
        t.opener.started[0].store(s1, std::sync::atomic::Ordering::Release);
        t.check_open_timeouts();
        assert!(t.slots[0].opening_since.is_some());
        t.check_open_timeouts();
        assert!(!t.slots[0].open_overdue, "overdue too early");
        // 上限を過ぎた：開けませんと出す。再生中でほかに無いので一時停止
        t.playing = true;
        t.slots[0].opening_since = Some(long_ago);
        t.check_open_timeouts();
        assert!(t.slots[0].open_overdue);
        assert_eq!(t.slots[0].opening, Some(s1), "the request must not be dropped");
        assert_eq!(t.slots[0].status, Some((OutputStatus::Unavailable, Some(UnavailableReason::Other))));
        assert!(!t.playing);
        assert!(ev.try_iter().any(|e| matches!(e, Event::OutputsAllLost)));
        // 待っている間は、試し直し・知らせ・確かめのどの入口からも、新しい頼みを積まない
        t.run_retries();
        t.ensure_lanes();
        t.devices_dirty_at = Some(Instant::now() - Duration::from_millis(1));
        t.run_device_notice();
        t.check_open_timeouts();
        assert!(open_rx.try_recv().is_err(), "a new request was queued behind the slow one");
        assert_eq!(t.opener.wanted[0].load(std::sync::atomic::Ordering::Acquire), s1);
        // 遅れて届いた結果は採る（捨てない）
        t.finish_open(0, s1, Err(OpenFail::Busy("finally answered".into())), true);
        assert_eq!(t.slots[0].opening, None);
        assert!(!t.slots[0].open_overdue);
        assert_eq!(t.slots[0].status, Some((OutputStatus::Unavailable, Some(UnavailableReason::Busy))));
        assert_eq!(t.slots[0].retry.map(|r| r.attempt), Some(0));
    }

    /// 待っている間にオフにした・差し替えた枠の頼みは、開く役が開かない（欲しい番号を 0 にする）。届いた結果も捨てる
    #[test]
    fn turning_off_cancels_the_queued_request() {
        let (mut t, _ev, open_rx) = quiet_thread();
        t.set_outputs(one("test:slow"));
        let s1 = open_rx.try_recv().unwrap().serial;
        t.set_outputs([Some(OutputSpec { device_id: Some("test:slow".into()), on: false, delay_ms: 0 }), None, None]);
        assert_eq!(t.opener.wanted[0].load(std::sync::atomic::Ordering::Acquire), 0);
        assert_ne!(s1, 0);
        t.finish_open(0, s1, Err(OpenFail::Busy("late".into())), true);
        assert_eq!(t.slots[0].status, Some((OutputStatus::Off, None)));
        assert!(t.slots[0].retry.is_none());
    }

    fn same_name_find(id: Option<&str>) -> Option<(String, Option<String>, &'static str)> {
        id.filter(|x| x.starts_with("test:")).map(|x| ("同じ機種のテスト機".to_string(), Some(x.to_string()), "headphones"))
    }

    fn no_default() -> Option<String> {
        None
    }

    /// B：同じ名前の別デバイスへ差し替えても、名前と状態を知らせ直す（司令塔は差し替えでその枠の状態を消すため）。
    /// 曲を開く前（一覧を引くだけ）の場合。一覧は差し替えたもので、実際の一覧は引かない
    #[test]
    fn replacing_with_a_same_named_device_reports_again() {
        let (mut t, ev, _open_rx) = quiet_thread();
        t.ever_loaded = false;
        t.lookup = super::DeviceLookup { find: same_name_find, default_id: no_default };
        t.set_outputs(one("test:twin-1"));
        let first: Vec<Event> = ev.try_iter().collect();
        assert!(
            first.iter().any(|e| matches!(e, Event::Output { slot: 0, name: Some(n), .. } if n == "同じ機種のテスト機")),
            "{first:?}"
        );
        t.set_outputs(one("test:twin-2"));
        let again: Vec<Event> = ev.try_iter().collect();
        assert!(
            again.iter().any(|e| matches!(
                e,
                Event::Output { slot: 0, status: OutputStatus::Ok, name: Some(n), resolved_id: Some(id), kind: Some("headphones"), .. }
                    if n == "同じ機種のテスト機" && id == "test:twin-2"
            )),
            "{again:?}"
        );
        // 同じデバイスのまま（設定が変わらない）なら、何も知らせない（司令塔も状態を消さない）
        t.set_outputs(one("test:twin-2"));
        assert_eq!(ev.try_iter().count(), 0);
    }

    // ---- プラグインの仕様 10.1 の `audio::thread`（1段目：「切るか」・受け渡しの付け替え・曲の終わりの押し出し待ち）。
    // デバイスは開かない（`OutputStream::test_pair`）。子の代わりは `plugin_link::fake`

    use super::super::lane::Phase;
    use super::super::output::{OutputStream, TestSink};
    use super::super::plugin_link::{fake, PluginLink};
    use super::super::sync::{ms_to_ns, tuning};
    use super::Command as Cmd;
    use std::sync::{Arc, Mutex};

    const T0: u64 = 1_000_000_000;
    const NOW: u64 = 2_000_000_000;
    const OUT_RATE: u32 = 48_000;

    fn sine() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("sine.wav")
    }

    fn test_stream() -> (OutputStream, TestSink) {
        let (stream, mut sink) = OutputStream::test_pair(OUT_RATE, 2);
        sink.feed_timing(T0, 100);
        (stream, sink)
    }

    /// 枠0に、温まった Lane（偽物の受け渡しつき）を置いて、曲を開く
    fn plugin_thread(
        latency: usize,
    ) -> (AudioThread, TestSink, Arc<Mutex<fake::FakeState>>, crossbeam_channel::Receiver<Event>, crossbeam_channel::Receiver<OpenRequest>)
    {
        let (mut t, ev, open_rx) = quiet_thread();
        t.slots[0].spec = Some(OutputSpec { device_id: Some("test:lane".into()), on: true, delay_ms: 0 });
        let (stream, sink) = test_stream();
        let (link, st) = fake::link(OUT_RATE, latency, 4_800, 0.0);
        let mut lane = super::Lane::new(stream, Some(link));
        lane.poll();
        t.slots[0].lane = Some(lane);
        t.load(sine(), 0, false, 1);
        (t, sink, st, ev, open_rx)
    }

    fn lane(t: &AudioThread) -> &super::Lane {
        t.slots[0].lane.as_ref().expect("lane")
    }

    /// 輪を空にし終えたことにして、`now` から鳴らし始め、門を開けて送る。位置は曲の輪に残っている頭
    /// （`halt` は本物の QPC で時計を止めるので、テストの時刻とは合わない。ここで付け直す）
    fn go(t: &mut AudioThread, sink: &mut TestSink, now: u64) {
        sink.ack_flush();
        t.slots[0].lane.as_mut().unwrap().poll();
        assert_eq!(lane(t).phase, Phase::Idle);
        t.playing = true;
        t.start_pending = None;
        let pos = t.track.as_ref().unwrap().ring.start_frame() as f64;
        t.clock.start_at(now, pos);
        t.decode(now);
        t.drive_lanes(now);
        assert_eq!(lane(t).phase, Phase::Running);
    }

    /// いちばん新しい世代で、最初に送ったブロックに「切る」が付いていたか
    fn first_block_cut(st: &Arc<Mutex<fake::FakeState>>) -> bool {
        let s = st.lock().unwrap();
        let gen = s.sent.iter().map(|h| h.generation).max().expect("nothing sent");
        s.sent.iter().find(|h| h.generation == gen).unwrap().cut
    }

    /// 「切るか」（3.7 の表）：Load・シーク・遅らせ量の変更で付く。一時停止→再開・Stop・同期の入り直しでは付かない。
    /// 一時停止中にシークしたら、再開の最初のブロックで切る（OR）
    #[test]
    fn cut_follows_the_table() {
        let (mut t, mut sink, st, _ev, _open) = plugin_thread(480);
        assert!(lane(&t).cut_pending(), "Load / a new lane must cut");
        go(&mut t, &mut sink, NOW);
        assert!(first_block_cut(&st));
        assert!(!lane(&t).cut_pending());
        // 一時停止 → 再開：切らない
        t.handle(Cmd::Pause);
        assert!(!lane(&t).cut_pending());
        t.handle(Cmd::Play);
        assert!(!lane(&t).cut_pending());
        go(&mut t, &mut sink, NOW);
        assert!(!first_block_cut(&st));
        // シーク：切る
        t.handle(Cmd::Seek(500));
        assert!(lane(&t).cut_pending());
        go(&mut t, &mut sink, NOW);
        assert!(first_block_cut(&st));
        // 一時停止中のシーク → 再開で切る
        t.handle(Cmd::Pause);
        t.handle(Cmd::Seek(1000));
        t.handle(Cmd::Play);
        assert!(lane(&t).cut_pending());
        go(&mut t, &mut sink, NOW);
        assert!(first_block_cut(&st));
        // 遅らせ量の変更：つまみを止めて約150ms 後に入り直すときに切る
        t.set_outputs([Some(OutputSpec { device_id: Some("test:lane".into()), on: true, delay_ms: 100 }), None, None]);
        assert!(!lane(&t).cut_pending());
        t.slots[0].delay_apply_at = Some(Instant::now() - Duration::from_millis(1));
        t.drive_lanes(NOW);
        assert_eq!(lane(&t).phase, Phase::Flushing);
        assert!(lane(&t).cut_pending());
        go(&mut t, &mut sink, NOW);
        assert!(first_block_cut(&st));
        // 同期の入り直し（ずれ 20ms 超え）：切らない
        t.reference = Some(1);
        let pos = t.clock.pos_at(NOW as f64);
        t.clock.start_at(NOW, pos + 4_410.0);
        t.drive_lanes(NOW + ms_to_ns(tuning::CONTROL_INTERVAL_MS));
        assert_eq!(lane(&t).phase, Phase::Flushing, "did not re-enter");
        assert!(!lane(&t).cut_pending());
        t.reference = None;
        go(&mut t, &mut sink, NOW);
        assert!(!first_block_cut(&st));
        // Stop：切らない（次の Load で切る）
        t.handle(Cmd::Stop);
        assert!(!lane(&t).cut_pending());
        t.handle(Cmd::Load { path: sine(), start_ms: 0, play: false, token: 2 });
        assert!(lane(&t).cut_pending());
    }

    /// 受け渡しの付け替え：Lane があれば入り直して次の門で切る。Lane が無い間は枠が預かり、開けた Lane に付ける。
    /// 閉じた Lane の受け渡しは枠へ戻る
    #[test]
    fn set_plugin_reenters_and_is_kept_across_reopen() {
        let (mut t, mut sink, _st, _ev, open_rx) = plugin_thread(0);
        go(&mut t, &mut sink, NOW);
        assert!(!lane(&t).cut_pending());
        t.handle(Cmd::SetPlugin { slot: 0, link: None });
        assert_eq!(lane(&t).phase, Phase::Flushing);
        assert!(!lane(&t).plugin_on());
        let (link, _st2) = fake::link(OUT_RATE, 480, 4_800, 0.0);
        t.handle(Cmd::SetPlugin { slot: 0, link: Some(link) });
        assert!(lane(&t).plugin_on() && lane(&t).cut_pending());
        // 閉じる → 枠が預かる
        t.close_lane(0);
        assert!(t.slots[0].plugin.as_ref().is_some_and(|l: &PluginLink| l.latency == 480));
        // Lane が無い間の付け替えも預かる
        let (link, _st3) = fake::link(OUT_RATE, 960, 4_800, 0.0);
        t.handle(Cmd::SetPlugin { slot: 0, link: Some(link) });
        assert_eq!(t.slots[0].plugin.as_ref().map(|l| l.latency), Some(960));
        // 開けた Lane に付ける。作り直した Lane は切る
        let _ = open_rx.try_iter().count();
        t.slots[0].opening = Some(77);
        let (stream, _sink2) = test_stream();
        t.finish_open(0, 77, Ok(Box::new(stream)), true);
        assert!(t.slots[0].plugin.is_none());
        assert!(lane(&t).plugin_on() && lane(&t).cut_pending());
        // 範囲外の枠は何もしない
        t.handle(Cmd::SetPlugin { slot: 9, link: None });
    }

    /// 強いリセットの門（プラグインの仕様 3.7。作者の決定 2026-12-10「門を少し遠くする」）：デバイスが大きく先を読む出力に強いリセットの
    /// 門を開けるときだけ、時計の開始（全部の出力の鳴り始め）を遅らせ、門もそこで開く。強いリセットの無い並び・先読みの小さい出力は
    /// 「今＋80ms」のまま。遅らせる量は先読み 52ms で 17ms・62ms で 27ms
    #[test]
    fn a_strong_reset_gate_on_a_far_reading_device_starts_later() {
        for (strong, lead_ms, extra) in [(false, 62u64, 0u64), (true, 10, 0), (true, 52, 17), (true, 62, 27)] {
            let what = format!("strong {strong} lead {lead_ms} ms");
            let (mut t, mut sink, st, _ev, _open) = plugin_thread(0);
            st.lock().unwrap().strong = strong;
            sink.ack_flush();
            t.slots[0].lane.as_mut().unwrap().poll();
            assert!(lane(&t).phase == Phase::Idle && lane(&t).cut_pending(), "{what}");
            // デバイスが今鳴っているフレームより `lead_ms` 先を 480 フレーム読んだ直後
            let f = lane(&t).timing.frame_at(NOW as f64).unwrap().round() as u64;
            sink.start_device(f + OUT_RATE as u64 * lead_ms / 1000);
            sink.render(480, &mut vec![]);
            t.slots[0].lane.as_mut().unwrap().note_reach(NOW);
            t.playing = true;
            t.start_pending = Some(std::time::Instant::now() - super::START_WAIT - std::time::Duration::from_millis(10));
            t.resolve_start(NOW);
            let start = NOW + ms_to_ns(tuning::GATE_LEAD_MS + extra);
            assert_eq!(t.clock.start_ns(), Some(start), "{what}");
            t.decode(NOW);
            t.drive_lanes(NOW);
            // 門は時計の開始で開く（その時刻以降の最初のフレーム）
            assert!(!lane(&t).started(start - 1) && lane(&t).started(start + ms_to_ns(1)), "{what}");
        }
    }

    /// 4段目（3.12・A2）：プラグインの用意を待っている出力は門を開けない（レートの合わない受け渡しでも待つ）。
    /// 再生を始めるときは最大 600ms 待ち、過ぎたらほかの出力から始める。合う受け渡しが付いたら開け、子が止まったら
    /// 待つのをやめて素通りで鳴らす
    #[test]
    fn plugin_wait_keeps_the_gate_closed_until_the_plugins_are_ready() {
        let (mut t, mut sink, _st, _ev, _open) = plugin_thread(480);
        t.handle(Cmd::SetPlugin { slot: 0, link: None });
        t.handle(Cmd::SetPluginWait { slot: 0, serial: Some(7) });
        assert!(t.preparing(0));
        sink.ack_flush();
        t.slots[0].lane.as_mut().unwrap().poll();
        assert_eq!(lane(&t).phase, Phase::Idle);
        t.playing = true;
        let pos = t.track.as_ref().unwrap().ring.start_frame() as f64;
        t.clock.start_at(NOW, pos);
        t.decode(NOW);
        t.drive_lanes(NOW);
        assert_eq!(lane(&t).phase, Phase::Idle, "the gate must stay closed while preparing");
        // 再生を始めるとき：600ms までは待ち、過ぎたら始める（この出力はあとから途中参加）
        t.start_pending = Some(Instant::now());
        t.resolve_start(NOW);
        assert!(t.start_pending.is_some(), "waits for the plugins up to START_WAIT");
        t.start_pending = Some(Instant::now() - super::START_WAIT - Duration::from_millis(10));
        t.resolve_start(NOW);
        assert!(t.start_pending.is_none(), "starts the other outputs after START_WAIT");
        // レートの合わない受け渡し（レートの設定し直しの途中）では、まだ待つ
        let (mut other, _s1) = fake::link(44_100, 480, 4_800, 0.0);
        other.serial = 7;
        t.handle(Cmd::SetPlugin { slot: 0, link: Some(other) });
        assert!(t.preparing(0));
        // 合う受け渡しが付いた：待ち終わり、門を開ける
        let (mut link, st2) = fake::link(OUT_RATE, 480, 4_800, 0.0);
        link.serial = 7;
        t.handle(Cmd::SetPlugin { slot: 0, link: Some(link) });
        assert!(!t.preparing(0));
        sink.ack_flush();
        t.slots[0].lane.as_mut().unwrap().poll();
        t.drive_lanes(NOW);
        assert_eq!(lane(&t).phase, Phase::Running);
        // 子が止まった：受け渡しを外し、待つのもやめる（素通りで鳴らす）
        st2.lock().unwrap().dead = true;
        t.drop_dead_links();
        assert_eq!(t.slots[0].plugin_wait, None);
        assert!(!t.preparing(0));
        // 待つのをやめる知らせ（None）でも開く。範囲外の枠は何もしない
        t.handle(Cmd::SetPluginWait { slot: 0, serial: Some(8) });
        assert!(t.preparing(0));
        t.handle(Cmd::SetPluginWait { slot: 0, serial: None });
        assert!(!t.preparing(0));
        t.handle(Cmd::SetPluginWait { slot: 9, serial: Some(1) });
    }

    /// 9章の1（開発台帳の B25）：1分ごとの1行。コールバック（中身は本物の `Renderer`。テストの代わりのコールバックも同じく枠の
    /// 原子変数に足す）が門のあとで輪を空で見つけると、途中の穴として数え、頭の「途切れ」に入る。入り直して（シーク）新しい門で
    /// 最初の音が出る前の穴は、鳴り始めの欠けとして別にし、頭の数に入れない。読むと 0 に戻る。
    /// その1分にプラグインを通して鳴らしていた出力が無ければ、行を出さない
    #[test]
    fn the_minute_line_counts_holes_on_the_plugin_output() {
        let (mut t, mut sink, st, _ev, _open) = plugin_thread(0);
        sink.count_into(t.bank.clone(), 0);
        let minute = ms_to_ns(tuning::PLUGIN_WATCH_MS);
        // 数え始め（1分たっていない間は出さない）
        assert_eq!(t.watch_step(NOW), None);
        assert_eq!(t.watch_step(NOW + minute - 1), None);
        // コールバックが Load の入り直しを済ませる（門は無いので穴にしない）
        assert_eq!(sink.render(1, &mut vec![]), 0);
        go(&mut t, &mut sink, NOW);
        sink.start_device(sink.base().expect("gate"));
        // 音声スレッドが止まったまま、コールバックだけが進む：送った分（先に書く量の上限ほど）を鳴らしたあと、輪が尽きる
        let (mut gaps, mut gap_frames, mut played) = (0u64, 0u64, 0usize);
        for _ in 0..10 {
            let mut out = vec![];
            let h = sink.render(480, &mut out);
            played += out.len() / 2;
            if h > 0 {
                gaps += 1;
                gap_frames += h as u64;
            }
        }
        assert!(played > 0 && gaps > 0, "played {played}, gaps {gaps}");
        let line = t.watch_step(NOW + minute).expect("a line while the plugin output plays");
        let head = format!("plugin watch (60.0 s, ahead limit {} ms): dropouts on plugin outputs {gaps}; ", tuning::PLUGIN_AHEAD_MS);
        assert!(line.starts_with(&head), "{line}");
        let out0 = format!(
            "output 0 (plugin): played {:.1} s, gaps {gaps} ({gap_frames} frames), start gaps 0 (0 frames), \
             returns missing 0 / malformed 0 (0 frames silenced) / restarting 0 / unexpected 0, \
             re-entries sync 0 / stall 0 / host stopped 0 / device 0 / error 0, \
             by operation: track 0 / seek 0 / pause 0 / delay 0 / plugin 0; ",
            played as f64 / OUT_RATE as f64
        );
        assert!(line.contains(&out0), "{line}");
        assert!(line.ends_with("waker: off, timer every none, 0 return signals; audio thread woke every none"), "{line}");
        // シークで入り直し、子が返さない：新しい門で最初の音が出る前の穴は、鳴り始めの欠け（頭の数に入れない）
        st.lock().unwrap().hold = true;
        t.handle(Cmd::Seek(500));
        assert_eq!(sink.render(1, &mut vec![]), 0, "no gate while re-entering");
        go(&mut t, &mut sink, NOW);
        sink.start_device(sink.base().expect("gate"));
        let start: usize = (0..3).map(|_| sink.render(480, &mut vec![])).sum();
        assert_eq!(start, 1_440);
        let line = t.watch_step(NOW + 2 * minute).expect("a line while the plugin output plays");
        assert!(line.contains("dropouts on plugin outputs 0; "), "{line}");
        assert!(line.contains("output 0 (plugin): played 0.0 s, gaps 0 (0 frames), start gaps 3 (1440 frames), "), "{line}");
        // シークは操作の入り直しとして数え、頭の途切れには入れない
        assert!(line.contains("re-entries sync 0 / stall 0 / host stopped 0 / device 0 / error 0, by operation: track 0 / seek 1 / "), "{line}");
        // プラグインを外した（入り直し中で鳴っていない）1分は、行を出さない。数えは捨てる
        t.handle(Cmd::SetPlugin { slot: 0, link: None });
        assert_eq!(sink.render(480, &mut vec![]), 0);
        assert_eq!(t.watch_step(NOW + 3 * minute), None);
        assert_eq!(t.bank.take_counts()[0], crate::audio::output::CallbackTally::default());
    }

    /// 9章の1（検査1回目の指摘1）：鳴っていた出力の入り直しを、本物の道（命令・`tick`・`drive_lanes`・`drop_dead_links`・
    /// デバイスの知らせ・部品の panic）で理由別に数える。入り直しの間の無音は門が無いのでコールバックの穴に出ないため。
    /// 同期・音声スレッドの止まり・子が止まった・デバイス・曲を手放した、だけを頭の途切れに入れる。門の無い間の入り直し
    /// （一時停止中のシーク）は数えない
    #[test]
    fn reentries_are_counted_by_reason_and_unplanned_ones_are_dropouts() {
        let (mut t, mut sink, _st, _ev, _open) = plugin_thread(0);
        let minute = ms_to_ns(tuning::PLUGIN_WATCH_MS);
        go(&mut t, &mut sink, NOW);
        // 数え始め（本物の時刻。下の `tick` も本物の時刻で同じ1分の中を数える）。プラグインを通して鳴らしている印も付く
        assert_eq!(t.watch_step(super::qpc_now_ns()), None);
        // 同期の入り直し（ずれ 20ms 超え）
        t.reference = Some(1);
        let pos = t.clock.pos_at(NOW as f64);
        t.clock.start_at(NOW, pos + 4_410.0);
        t.drive_lanes(NOW + ms_to_ns(tuning::CONTROL_INTERVAL_MS));
        assert_eq!(lane(&t).phase, Phase::Flushing, "did not re-enter");
        t.reference = None;
        go(&mut t, &mut sink, NOW);
        // シーク。一時停止中のシークは、門が無いので数えない
        t.handle(Cmd::Seek(500));
        go(&mut t, &mut sink, NOW);
        t.handle(Cmd::Pause);
        t.handle(Cmd::Seek(700));
        go(&mut t, &mut sink, NOW);
        // 遅らせ量
        t.set_outputs([Some(OutputSpec { device_id: Some("test:lane".into()), on: true, delay_ms: 100 }), None, None]);
        t.slots[0].delay_apply_at = Some(Instant::now() - Duration::from_millis(1));
        t.drive_lanes(NOW);
        go(&mut t, &mut sink, NOW);
        // 受け渡しの付け替え（司令塔から）
        let (link, st2) = fake::link(OUT_RATE, 0, 4_800, 0.0);
        t.handle(Cmd::SetPlugin { slot: 0, link: Some(link) });
        go(&mut t, &mut sink, NOW);
        // 子が止まった：素通りで入り直す
        st2.lock().unwrap().dead = true;
        t.drop_dead_links();
        assert!(!lane(&t).plugin_on());
        go(&mut t, &mut sink, NOW);
        // 曲を開く
        t.handle(Cmd::Load { path: sine(), start_ms: 0, play: false, token: 2 });
        go(&mut t, &mut sink, NOW);
        // 音声スレッドが 1 秒より長く止まった（本物の `tick`）
        t.last_tick_ns = super::qpc_now_ns() - 2_000_000_000;
        t.tick();
        assert_ne!(lane(&t).phase, Phase::Running, "did not rewarm");
        // デバイスのストリームが止まった（作り直した出力で）
        let (stream, mut sink2) = test_stream();
        let mut l = super::Lane::new(stream, None);
        l.poll();
        t.slots[0].lane = Some(l);
        go(&mut t, &mut sink2, NOW);
        t.handle_internal(super::Internal::StreamError {
            slot: 0,
            serial: 0,
            kind: cpal::ErrorKind::DeviceNotAvailable,
            msg: "test".into(),
        });
        assert!(t.slots[0].lane.is_none());
        // 部品の panic で曲を手放した（また作り直した出力で）
        let (stream, mut sink3) = test_stream();
        let mut l = super::Lane::new(stream, None);
        l.poll();
        t.slots[0].lane = Some(l);
        t.slots[0].opening = None;
        go(&mut t, &mut sink3, NOW);
        t.handle_guarded(Command::TestPanic);
        assert!(t.track.is_none());
        let line = t.watch_step(super::qpc_now_ns() + minute).expect("a line while the plugin output plays");
        assert!(line.contains("dropouts on plugin outputs 5; "), "{line}");
        assert!(
            line.contains(
                "output 0 (plugin): played 0.0 s, gaps 0 (0 frames), start gaps 0 (0 frames), \
                 returns missing 0 / malformed 0 (0 frames silenced) / restarting 0 / unexpected 0, \
                 re-entries sync 1 / stall 1 / host stopped 1 / device 1 / error 1, \
                 by operation: track 1 / seek 1 / pause 1 / delay 1 / plugin 1; "
            ),
            "{line}"
        );
        // 読むと 0 に戻る
        assert_eq!(t.slots[0].watch_reentries, super::Reentries::default());
    }

    /// 曲を読み切ったことにし、時計を曲の終わりの `before` フレーム前に置く（戻り値は曲の終わりのフレーム）
    fn at_end(t: &mut AudioThread, now: u64, before: f64) -> i64 {
        let tr = t.track.as_mut().unwrap();
        tr.staged.clear();
        tr.eof = true;
        tr.ring.set_eof();
        let end = tr.ring.end_frame().unwrap();
        t.clock.start_at(now, end as f64 - before);
        end
    }

    fn ended(ev: &crossbeam_channel::Receiver<Event>) -> bool {
        ev.try_iter().any(|e| matches!(e, Event::Ended { .. }))
    }

    /// 曲の終わり：押し出し済みでなくても待たずに終える（ログに出す枠は分かる）。
    /// 時計の終わりの判定に L を足していない（時計が終わりの 1 フレーム前なら終わらず、届いたその時に終わる）
    #[test]
    fn check_end_does_not_wait_for_the_push_out() {
        // 立っていない（子が遅い）：待たずに終える
        let (mut t, mut sink, st, ev, _open) = plugin_thread(480);
        go(&mut t, &mut sink, NOW);
        st.lock().unwrap().hold = true;
        at_end(&mut t, NOW, 0.0);
        assert!(lane(&t).push_out_missing());
        assert_eq!(t.push_out_missing_slots(), vec![0]);
        let _ = ev.try_iter().count();
        t.check_end(NOW);
        assert!(ended(&ev) && t.track.is_none(), "must not wait");

        // 立っている。L（0.1 秒）を足していない
        let (mut t, mut sink, _st, ev, _open) = plugin_thread(4_800);
        go(&mut t, &mut sink, NOW);
        at_end(&mut t, NOW, 1.0);
        for _ in 0..400 {
            let tr = t.track.as_ref().unwrap();
            t.slots[0].lane.as_mut().unwrap().fill(&tr.ring);
            sink.drain();
            if !lane(&t).push_out_missing() {
                break;
            }
        }
        assert!(!lane(&t).push_out_missing(), "never pushed out");
        assert!(t.push_out_missing_slots().is_empty());
        let _ = ev.try_iter().count();
        t.check_end(NOW);
        assert!(!ended(&ev));
        let end = t.track.as_ref().unwrap().ring.end_frame().unwrap();
        t.clock.start_at(NOW, end as f64);
        t.check_end(NOW);
        assert!(ended(&ev), "must end exactly at the clock's end (no L added)");
    }

    /// ログに出す（押し出し済みを見る）のは Running でプラグインを通している出力だけ：受け渡しの無い出力・
    /// レートの合わない受け渡し・入り直している途中（Running でない）・Lane の無い枠は数えない
    #[test]
    fn push_out_is_checked_only_on_running_plugin_outputs() {
        let mismatched = fake::link(44_100, 480, 4_800, 0.0);
        mismatched.1.lock().unwrap().hold = true;
        for (name, link) in [("no link", None), ("rate mismatch", Some(mismatched.0))] {
            let (mut t, mut sink, _st, ev, _open) = plugin_thread(480);
            t.handle(Cmd::SetPlugin { slot: 0, link });
            go(&mut t, &mut sink, NOW);
            at_end(&mut t, NOW, 0.0);
            assert!(!lane(&t).push_out_missing(), "{name}");
            assert!(t.push_out_missing_slots().is_empty(), "{name}");
            let _ = ev.try_iter().count();
            t.check_end(NOW);
            assert!(ended(&ev), "{name}");
        }
        // 入り直している途中（Running でない）
        let (mut t, mut sink, st, ev, _open) = plugin_thread(480);
        go(&mut t, &mut sink, NOW);
        st.lock().unwrap().hold = true;
        t.slots[0].lane.as_mut().unwrap().flush(false);
        at_end(&mut t, NOW, 0.0);
        assert!(!lane(&t).push_out_missing());
        assert!(t.push_out_missing_slots().is_empty());
        let _ = ev.try_iter().count();
        t.check_end(NOW);
        assert!(ended(&ev), "flushing");
        // 切断中・オフ（Lane が無い）の枠に受け渡しを預けていても待たない
        let (mut t, mut sink, _st, ev, _open) = plugin_thread(480);
        t.handle(Cmd::SetPlugin { slot: 0, link: None });
        let (link, st2) = fake::link(OUT_RATE, 480, 4_800, 0.0);
        st2.lock().unwrap().hold = true;
        t.handle(Cmd::SetPlugin { slot: 1, link: Some(link) });
        assert!(t.slots[1].plugin.is_some() && t.slots[1].lane.is_none());
        go(&mut t, &mut sink, NOW);
        at_end(&mut t, NOW, 0.0);
        assert!(t.push_out_missing_slots().is_empty());
        let _ = ev.try_iter().count();
        t.check_end(NOW);
        assert!(ended(&ev));
    }

    /// 2段目（3.9）：子が止まった（`alive` が false）受け渡しは外して素通りで入り直し、再生を続ける。
    /// 枠が預かっている受け渡しも、子が止まっていれば捨てる。起こし役が無い（テスト）ときも何も起きない
    #[test]
    fn a_dead_link_is_dropped_and_playback_continues_without_plugins() {
        let (mut t, mut sink, st, _ev, _open) = plugin_thread(480);
        go(&mut t, &mut sink, NOW);
        assert!(lane(&t).plugin_on());
        st.lock().unwrap().dead = true;
        t.drop_dead_links();
        t.refresh_waker();
        assert!(lane(&t).link().is_none(), "the dead link must be dropped");
        assert_eq!(lane(&t).phase, Phase::Flushing, "must re-enter");
        // 素通りで入り直す（門を開け直す）
        go(&mut t, &mut sink, NOW);
        assert!(!lane(&t).plugin_on());
        let tr = t.track.as_ref().unwrap();
        t.slots[0].lane.as_mut().unwrap().fill(&tr.ring);
        assert!(sink.frames() > 0, "nothing was written without plugins");
        // Lane の無い枠に預けた受け渡しも、子が止まっていれば捨てる
        let (link, st2) = fake::link(OUT_RATE, 480, 4_800, 0.0);
        t.handle(Cmd::SetPlugin { slot: 1, link: Some(link) });
        t.drop_dead_links();
        assert!(t.slots[1].plugin.is_some());
        st2.lock().unwrap().dead = true;
        t.drop_dead_links();
        assert!(t.slots[1].plugin.is_none());
    }

    // ---- 開発台帳の B15（2つの出力で鳴らしている途中のつっかえ）。デバイスは開かない（`OutputStream::test_pair`）。
    // 作り物のデバイスで「本当に鳴る時刻」と「cpal の知らせ（playback）」を別々に作り、2つの出力のずれを本当に鳴る時刻で見る。
    // 音声スレッドの中身（基準の決め方・時計の寄せ方・ずれの直し・入り直し）は本物。曲は 0.5 秒おきのクリック（1 フレームだけ 0.9）

    use super::super::song_ring::SongRing;
    use super::super::sync::Clock;

    /// コールバックの間隔（10ms）と、鳴る時刻のどれだけ前にコールバックが来るか
    const B15_PERIOD: usize = 480;
    const B15_LEAD_NS: f64 = 20e6;
    /// 音声スレッドを回す間隔
    const B15_TICK_NS: u64 = 2_000_000;

    /// 作り物のデバイス1本。フレーム d が本当に鳴る時刻 ＝ `real0` ＋ d ／ レート、cpal が知らせる鳴る時刻 ＝ `told0` ＋ d ／ レート。
    /// コールバックは、そのコールバックの最初のフレームが本当に鳴る `B15_LEAD_NS` 前に来る（つっかえで本当に遅れれば、コールバックも遅れる）
    struct FakeDevice {
        sink: TestSink,
        /// 次にコールバックが書くフレーム
        next: u64,
        real0: f64,
        told0: f64,
        /// 本当に鳴ったクリックの時刻（ns）
        clicks: Vec<f64>,
        /// 知らせだけが一時的に外れる高原：外れ（ns）と、残りのコールバックの回数
        plateau: (f64, u32),
    }

    impl FakeDevice {
        fn new(sink: TestSink, t0: f64) -> Self {
            Self { sink, next: 0, real0: t0, told0: t0, clicks: vec![], plateau: (0.0, 0) }
        }
        fn real_ns(&self, d: u64) -> f64 {
            self.real0 + d as f64 * 1e9 / OUT_RATE as f64
        }
        fn told_ns(&self, d: u64) -> f64 {
            self.told0 + d as f64 * 1e9 / OUT_RATE as f64
        }
        /// つっかえ：これから書くフレームが本当に `real_ms` 遅れて鳴り、知らせは `told_ms` 遅れる
        fn stall(&mut self, real_ms: f64, told_ms: f64) {
            self.real0 += real_ms * 1e6;
            self.told0 += told_ms * 1e6;
        }
        /// 高原：これから `n` 回のコールバックだけ、知らせが `told_ms` 外れ、そのあと元に戻る（本当の音は動かない）
        fn plateau(&mut self, told_ms: f64, n: u32) {
            self.plateau = (told_ms * 1e6, n);
        }
        /// `now` までに来るコールバックを回し、鳴ったクリックの本当の時刻を覚える
        fn run_until(&mut self, now: u64) {
            while self.real_ns(self.next) - B15_LEAD_NS <= now as f64 {
                let cb = (self.real_ns(self.next) - B15_LEAD_NS).max(0.0) as u64;
                let bump = if self.plateau.1 > 0 {
                    self.plateau.1 -= 1;
                    self.plateau.0
                } else {
                    0.0
                };
                self.sink.push_timing(cb, (self.told_ns(self.next) + bump).max(0.0) as u64);
                for (i, v) in self.sink.render_left(B15_PERIOD).into_iter().enumerate() {
                    if v > 0.5 {
                        let at = self.real_ns(self.next + i as u64);
                        if self.clicks.last().map_or(true, |&c| at - c > 10e6) {
                            self.clicks.push(at);
                        }
                    }
                }
                self.next += B15_PERIOD as u64;
            }
        }
    }

    /// 曲の側の輪にクリックの曲を詰める（デコードの代わり。もう誰も読まない所は捨てる）
    fn b15_feed(t: &mut AudioThread, now: u64) {
        let clock_pos = t.clock.pos_at(now as f64);
        let lanes_min = t.slots.iter().filter_map(|s| s.lane.as_ref().and_then(|l| l.feed_pos())).min();
        let tr = t.track.as_mut().unwrap();
        let mut keep = (clock_pos - OUT_RATE as f64).floor() as i64;
        if let Some(m) = lanes_min {
            keep = keep.min(m);
        }
        tr.ring.drop_before(keep);
        let from = tr.ring.written_end();
        let n = tr.ring.free_frames() as i64;
        let v: Vec<f32> = (from..from + n)
            .flat_map(|f| {
                let x = if f.rem_euclid(24_000) == 12_000 { 0.9 } else { 0.0 };
                [x, x]
            })
            .collect();
        tr.ring.push(&v);
    }

    /// 1回ぶんの結果
    struct B15Run {
        /// 本当に鳴る時刻の差（出力1 − 出力0。ms。＋は出力1が遅い）：つっかえの前の 6 秒の中央値と、終わりの 5 秒の中央値
        before_ms: f64,
        after_ms: f64,
        /// 音声スレッドの見積もりの上の差（同じ向き）：終わりのとき
        believed_ms: f64,
        /// 同じ差の、つっかえから終わりまでの絶対値の最大（ms。入り直しの間は数えない）
        believed_worst_ms: f64,
        /// 出力1が同期で入り直した時刻（つっかえからの秒）
        reentry_at: Vec<f64>,
        /// つっかえからの秒と、本当に鳴る時刻の差（ms。クリックごと）
        pairs: Vec<(f64, f64)>,
        /// 出力ごとの、知らせの跳びとして扱った回数と最後の跳び（ms）
        jumps: [(u64, Option<f64>); 2],
        /// 出力ごとの、「知らせだけが動いた」とみなして知らせから引いている量（ms）と、受け渡しの深さだけが動いた回数
        report_ms: [f64; 2],
        depth_moves: [u64; 2],
    }

    impl B15Run {
        /// つっかえから `from_s` 秒より後の、本当に鳴る時刻の差の絶対値の最大（ms）
        fn worst_after(&self, from_s: f64) -> f64 {
            self.pairs.iter().filter(|p| p.0 >= from_s).map(|p| p.1.abs()).fold(0.0, f64::max)
        }
        fn text(&self) -> String {
            let trace: Vec<String> = self.pairs.iter().step_by(4).map(|(t, d)| format!("{t:.1}s {d:+.1}")).collect();
            format!(
                "before {:+.2} ms, after {:+.2} ms, believed {:+.2} ms (worst {:.2}), re-entries at {:?} s, jumps {:?}, report only {:?} ms, depth moves {:?}; {}",
                self.before_ms,
                self.after_ms,
                self.believed_ms,
                self.believed_worst_ms,
                self.reentry_at,
                self.jumps,
                self.report_ms,
                self.depth_moves,
                trace.join(" / ")
            )
        }
    }

    /// 2つの出力（枠0・1）で、温めて 2.5 秒・鳴らして 10 秒のあと、`stalls[i]`（本当の遅れ ms, 知らせの遅れ ms）のつっかえを入れ、
    /// `after_s` 秒鳴らす。枠1のデバイスは、枠0より 3.3ms 遅れた時刻の格子で動く
    fn b15_run(stalls: [(f64, f64); 2], after_s: f64) -> B15Run {
        b15_run_with(
            |devs: &mut [FakeDevice]| {
                for (d, &(real, told)) in devs.iter_mut().zip(stalls.iter()) {
                    d.stall(real, told);
                }
            },
            after_s,
        )
    }

    /// `b15_run` の、つっかえの代わりに `at_stall` を呼ぶ形（10 秒鳴らしたところで、2つのデバイスに何かを起こす）
    fn b15_run_with(at_stall: impl Fn(&mut [FakeDevice]), after_s: f64) -> B15Run {
        let (mut t, _ev, _open) = quiet_thread();
        let mut devs = vec![];
        for i in 0..2 {
            t.slots[i].spec = Some(OutputSpec { device_id: Some(format!("test:b15-{i}")), on: true, delay_ms: 0 });
            let (stream, sink) = OutputStream::test_pair(OUT_RATE, 2);
            t.slots[i].lane = Some(super::Lane::new(stream, None));
            devs.push(FakeDevice::new(sink, T0 as f64 + i as f64 * 3.3e6));
        }
        t.load(sine(), 0, false, 1);
        {
            let tr = t.track.as_mut().unwrap();
            tr.ring = SongRing::new(OUT_RATE, 0);
            tr.staged.clear();
            tr.eof = false;
        }
        t.clock = Clock::new(OUT_RATE, 0.0);
        let mut now = T0;
        let tick = |t: &mut AudioThread, devs: &mut Vec<FakeDevice>, now: u64| {
            for d in devs.iter_mut() {
                d.run_until(now);
            }
            for s in t.slots.iter_mut() {
                if let Some(l) = s.lane.as_mut() {
                    l.poll();
                }
            }
            t.update_reference(now);
            b15_feed(t, now);
            t.drive_lanes(now);
        };
        let warm_end = T0 + 2_500_000_000;
        while now < warm_end {
            now += B15_TICK_NS;
            tick(&mut t, &mut devs, now);
        }
        assert!(t.slots.iter().take(2).all(|s| s.lane.as_ref().is_some_and(|l| l.phase == Phase::Idle)), "the lanes did not warm up");
        t.playing = true;
        t.start_pending = None;
        t.clock.start_at(now + ms_to_ns(tuning::GATE_LEAD_MS), 0.0);
        t.ref_needs_offset = true;
        let stall_at = now + 10_000_000_000;
        let end = stall_at + (after_s * 1e9) as u64;
        let mut stalled = false;
        let mut reentry_at = vec![];
        let mut was_running = false;
        let mut believed_worst_ms = 0.0f64;
        while now < end {
            now += B15_TICK_NS;
            if !stalled && now >= stall_at {
                stalled = true;
                at_stall(&mut devs);
            }
            tick(&mut t, &mut devs, now);
            let running = t.slots[1].lane.as_ref().is_some_and(|l| l.phase == Phase::Running);
            if stalled && was_running && t.slots[1].lane.as_ref().is_some_and(|l| l.phase == Phase::Flushing) {
                reentry_at.push((now - stall_at) as f64 / 1e9);
            }
            was_running = running;
            if stalled {
                let p = |i: usize| t.slots[i].lane.as_ref().filter(|l| l.phase == Phase::Running).and_then(|l| l.song_pos_at(now as f64));
                if let (Some(a), Some(b)) = (p(0), p(1)) {
                    believed_worst_ms = believed_worst_ms.max(((a - b) * 1000.0 / OUT_RATE as f64).abs());
                }
            }
        }
        // 本当に鳴る時刻の差：出力0のクリックごとに、100ms の中にある出力1のクリック
        let pairs: Vec<(f64, f64)> = devs[0]
            .clicks
            .iter()
            .filter_map(|&a| devs[1].clicks.iter().find(|&&b| (b - a).abs() < 100e6).map(|&b| (a, (b - a) / 1e6)))
            .collect();
        let med = |lo: f64, hi: f64| {
            let mut v: Vec<f64> = pairs.iter().filter(|p| p.0 >= lo && p.0 < hi).map(|p| p.1).collect();
            assert!(v.len() >= 5, "too few clicks between {lo} and {hi}: {}", v.len());
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let before_ms = med(stall_at as f64 - 6e9, stall_at as f64);
        let after_ms = med(end as f64 - 5e9, end as f64);
        let pos = |i: usize| t.slots[i].lane.as_ref().and_then(|l| l.song_pos_at(now as f64)).expect("running");
        let believed_ms = (pos(0) - pos(1)) * 1000.0 / OUT_RATE as f64;
        let jump = |i: usize| t.slots[i].lane.as_ref().map_or((0, None), |l| (l.timing.jumps, l.timing.last_jump_ms));
        let jumps = [jump(0), jump(1)];
        let timing = |i: usize| t.slots[i].lane.as_ref().map(|l| &l.timing);
        let report_ms = [0, 1].map(|i| timing(i).map_or(0.0, |x| x.report_bias_ms()));
        let depth_moves = [0, 1].map(|i| timing(i).map_or(0, |x| x.depth_moves));
        let pairs = pairs.iter().filter(|p| p.0 >= stall_at as f64).map(|p| ((p.0 - stall_at as f64) / 1e9, p.1)).collect();
        B15Run { before_ms, after_ms, believed_ms, believed_worst_ms, reentry_at, pairs, jumps, report_ms, depth_moves }
    }

    /// 開発台帳の B15：知らせ（cpal の playback）が本当の音と同じだけ跳ぶつっかえ（基準の出力が 8ms・追う側が 17.6ms・追う側が 25ms）。
    /// 前は、3 秒と 30 秒の直線の当てはめが跳びを「速さ」として取り込み、位置が跳びの 1.3 倍ほどまで行き過ぎて入り直し
    /// （追う側 17.6ms で1回・25ms で 1.1 秒おきに2回。B15 の記録の 0.9 秒おきの2回と同じ形）、速さの項が 30 秒ほど偏って、
    /// 本当の音のずれが 25ms のつっかえのあと 20 秒かけて 18.5ms まで広がった。いまは跳びとして扱い（`StreamTiming::hold_as_jump`）、
    /// 20ms を超える跳びは1回の入り直しでそろい、20ms までの跳びは入り直さずにずれの直しで戻る。
    /// 戻り方のうち、PI 制御の行き過ぎ（17.6ms から戻るとき反対へ約 4ms）は係数の暫定の値によるもので、ここでは 5ms までを許す
    /// （前は同じつっかえで 5.6〜6.3ms・18.5ms までさまよった）
    #[test]
    fn a_timing_jump_that_matches_the_sound_is_followed_without_wandering() {
        // 追う側が 25ms：1回だけ入り直して、すぐそろう
        let r = b15_run([(0.0, 0.0), (25.0, 25.0)], 40.0);
        assert_eq!(r.reentry_at.len(), 1, "{}", r.text());
        assert!(r.reentry_at[0] < 0.5, "{}", r.text());
        assert!(r.worst_after(2.0) <= 1.0, "{}", r.text());
        assert!(r.after_ms.abs() <= 1.0 && r.believed_ms.abs() <= 1.0, "{}", r.text());
        // 追う側（枠1）が 17.6ms：20ms より小さいので入り直さず、ずれの直しで戻る
        let r = b15_run([(0.0, 0.0), (17.6, 17.6)], 40.0);
        assert!(r.reentry_at.is_empty(), "{}", r.text());
        assert!(r.worst_after(20.0) <= 5.0, "{}", r.text());
        assert_eq!(r.jumps[1].0, 1, "{}", r.text());
        // 両方（基準 8ms・追う側 17.6ms。録った音の流れの途切れと同じ大きさ）
        let r = b15_run([(8.0, 8.0), (17.6, 17.6)], 40.0);
        assert!(r.reentry_at.is_empty(), "{}", r.text());
        assert!(r.worst_after(20.0) <= 5.0, "{}", r.text());
        assert_eq!((r.jumps[0].0, r.jumps[1].0), (1, 1), "{}", r.text());
        // 基準（枠0）が本当に 8ms 遅れ、知らせも 8ms 遅れる
        let r = b15_run([(8.0, 8.0), (0.0, 0.0)], 40.0);
        assert!(r.before_ms.abs() < 0.5, "{}", r.text());
        assert!(r.reentry_at.is_empty(), "{}", r.text());
        assert!(r.worst_after(20.0) <= 5.0, "{}", r.text());
        assert_eq!(r.jumps[0].0, 1, "{}", r.text());
        assert!((r.jumps[0].1.unwrap() - 8.0).abs() < 0.5, "{}", r.text());
    }

    /// 検査 B-1：知らせ（cpal の playback）だけが同じだけ外れて、100ms より短くすぐ戻る高原（負荷など。本当の音は動かない）。
    /// 跳びとして追わず（`tuning::TIMING_JUMP_HOLD_MS`）、今までどおり当てはめがならすので、入り直さず、見積もりの上の差も
    /// 高原の 15% まで（+25ms が 8 回で約 2.9ms）、本当の音は 1ms の中。3 回でずらしていたときは、見積もりの上の差が高原と同じ
    /// 大きさになり、+25ms が 8〜10 回の高原で 2 回入り直した（追う側でも基準の側でも）
    #[test]
    fn a_short_plateau_of_timing_reports_is_not_followed() {
        for (slot, ms, n) in [(1usize, 25.0f64, 8u32), (0, 25.0, 8), (1, 5.0, 3), (0, -5.0, 10)] {
            let r = b15_run_with(|d: &mut [FakeDevice]| d[slot].plateau(ms, n), 10.0);
            let what = format!("slot {slot} {ms:+} ms x{n}: {}", r.text());
            assert!(r.reentry_at.is_empty(), "{what}");
            assert!(r.worst_after(0.0) <= 1.0, "{what}");
            assert!(r.believed_worst_ms <= 0.15 * ms.abs(), "{what}");
            assert_eq!((r.jumps[0].0, r.jumps[1].0), (0, 0), "{what}");
        }
    }

    /// 開発台帳の B15（2026-12-07 に再現だけ置き、2026-12-10 に直した）：知らせ（cpal の playback）が、本当の音と食い違って跳ぶつっかえ。
    /// 基準（枠0）は本当に 8ms 遅れて知らせも 8ms、追う側（枠1）は本当は遅れないのに知らせだけが 21ms 遅れる
    /// （録った音で、付けない側が +8.1ms・付けた側は動かず、音声スレッドが付けた側を 20ms ほど動かした B15 の記録と同じ向き）。
    /// 前は、音声スレッドが知らせの上で2つをそろえ、自分では合っていると見たまま、本当の音が約 22ms ずれて残った。
    /// いまは、追う側の跳びを受け渡しの深さと照らし合わせ（`tuning::TIMING_PIPE_WINDOW_MS`）、深さも 21ms 動いた（デバイスが輪を読む流れは動いていない）ので
    /// 「知らせだけが動いた」とみなして当てはめをずらさない。基準の 8ms は音の跳びなので、追う側は入り直さずにずれの直しで追う。
    /// 作り物のデバイス（`FakeDevice`）は、書く長さが毎回 480 フレームで、コールバックの時刻（cpal では位置を読んだときの QPC）が本当の音に付いてくる。
    /// だから知らせだけが動けば、深さも同じだけ動く。実機の知らせのずれがこの形かは確かめていない（プラグインの仕様 12章の「開発台帳の B15 の直しの続き」）
    #[test]
    fn b15_a_timing_report_that_disagrees_with_the_sound_leaves_the_outputs_apart() {
        let r = b15_run([(8.0, 8.0), (0.0, 21.0)], 40.0);
        eprintln!("{}", r.text());
        assert!(r.believed_ms.abs() <= 1.5, "the audio thread should believe they are in step: {}", r.text());
        assert!(r.after_ms.abs() <= 10.0, "the outputs are {:+.1} ms apart in the real sound: {}", r.after_ms, r.text());
        assert!(r.reentry_at.is_empty(), "{}", r.text());
        assert!(r.worst_after(20.0) <= 5.0, "{}", r.text());
        assert!((r.report_ms[1] - 21.0).abs() < 0.5 && r.report_ms[0].abs() < 0.5, "{}", r.text());
    }

    /// 開発台帳の B15（2026-12-10）：知らせと本当の音が食い違うつっかえの、ほかの形。どれも、つっかえのあと本当の音のずれが 10ms を超えて残らず、
    /// 音声スレッドの見積もりの上でも合っている。
    /// - 追う側だけ、知らせだけが 21ms（本当の音は動かない）：当てはめをずらさないので、入り直さず、ずれも 1ms の中
    /// - 基準の側だけ、知らせだけが 21ms：同じ（基準をずらさないので、追う側も動かない）
    /// - 基準が本当に 8ms 遅れたのに、知らせは 5ms 早まった（-5ms。B15 の再現の説明にある「13ms 早まった」の形）：
    ///   深さが -13ms 動いたので、音の跳びは +8ms とみなし、追う側はずれの直しで追う
    /// - 追う側が本当に 17.6ms 遅れたのに、知らせは 8ms しか遅れない：音の跳びは +17.6ms とみなす（入り直さずに戻る。
    ///   PI 制御の行き過ぎは `a_timing_jump_that_matches_the_sound_is_followed_without_wandering` と同じく 5ms まで許す）
    #[test]
    fn timing_reports_that_disagree_with_the_sound_are_checked_against_the_callbacks() {
        for (stalls, sound) in [
            ([(0.0, 0.0), (0.0, 21.0)], [0.0, 0.0]),
            ([(0.0, 21.0), (0.0, 0.0)], [0.0, 0.0]),
            ([(8.0, -5.0), (0.0, 0.0)], [8.0, 0.0]),
            ([(0.0, 0.0), (17.6, 8.0)], [0.0, 17.6]),
        ] {
            let r = b15_run(stalls, 40.0);
            let what = format!("{stalls:?}: {}", r.text());
            eprintln!("{what}");
            assert!(r.reentry_at.is_empty(), "{what}");
            // 音の跳びが無ければ、はじめから終わりまで本当の音も見積もりも 1ms 台の中。あれば、20 秒より後は 5ms の中
            // （PI 制御の行き過ぎが 40 秒ではまだ戻りきらない。上の説明）
            let still = sound[0] == 0.0 && sound[1] == 0.0;
            let tol = if still { 1.0 } else { 5.0 };
            assert!(r.worst_after(if still { 0.0 } else { 20.0 }) <= tol, "{what}");
            assert!(r.after_ms.abs() <= tol, "{what}");
            assert!(r.believed_ms.abs() <= tol + 0.5, "{what}");
            for i in 0..2 {
                let report = stalls[i].1 - sound[i];
                assert!((r.report_ms[i] - report).abs() < 0.5, "output {i}: {what}");
            }
        }
    }

    /// 開発台帳の B15 の残る弱さ（2026-12-07）の直り：知らせだけが `TIMING_JUMP_HOLD_MS`（100ms）より長く外れて戻る高原は、
    /// 前は2回の跳び（外れたときと戻ったとき）として当てはめをずらし、20ms を超える高原なら余計に2回入り直した。
    /// いまは、どちらの跳びでも受け渡しの深さが同じだけ動く（デバイスが輪を読む流れは動いていない）ので「知らせだけが動いた」とみなし、当てはめをずらさない。
    /// 入り直さず、見積もりの上の差も本当の音も 1ms の中。戻ったあと、知らせから引く量は 0 に戻る
    #[test]
    fn a_long_plateau_of_timing_reports_is_not_followed() {
        for (slot, ms, n) in [(1usize, 25.0f64, 15u32), (0, 25.0, 15), (1, -25.0, 40), (0, 40.0, 200)] {
            let r = b15_run_with(|d: &mut [FakeDevice]| d[slot].plateau(ms, n), 10.0);
            let what = format!("slot {slot} {ms:+} ms x{n}: {}", r.text());
            eprintln!("{what}");
            assert!(r.reentry_at.is_empty(), "{what}");
            assert!(r.worst_after(0.0) <= 1.0, "{what}");
            assert!(r.believed_worst_ms <= 1.5, "{what}");
            assert_eq!(r.jumps[slot].0, 2, "{what}");
            assert!(r.report_ms[slot].abs() < 0.5, "{what}");
        }
    }

    /// 開発台帳の B15 の残り（**いまは落ちる**。手で走らせる）：本当の音とデバイスが輪を読む流れは 17.6ms 遅れたのに、知らせは動かない形。
    /// 知らせが跳ばないので照らし合わせの出番が無く、「深さだけが動いた」とログに出すだけで（`depth_moves`）、
    /// 本当の音は 17.6ms ずれたまま残る。追わないのは、深さを常に見て当てはめを動かすと、深さの揺れが大きいデバイスで
    /// ふだんの再生まで乱すおそれがあり、その揺れを実機で測っていないため（プラグインの仕様 12章の「開発台帳の B15 の直しの続き」）
    #[test]
    #[ignore]
    fn b15_callbacks_that_move_without_the_timing_report_leave_the_outputs_apart() {
        let r = b15_run([(0.0, 0.0), (17.6, 0.0)], 40.0);
        eprintln!("{}", r.text());
        assert_eq!(r.depth_moves[1], 1, "{}", r.text());
        assert!(r.after_ms.abs() <= 10.0, "the outputs are {:+.1} ms apart in the real sound: {}", r.after_ms, r.text());
    }
}

/// 2段目の結合テストの組み立て（`audio::plugin_testkit`。機能 `test-support` とテストのときだけ入る）。
/// デバイスは開かない（`OutputStream::test_pair`）。時刻はテストが進める（10ms ずつ）。子は本物（`plugins::supervisor`）
#[cfg(any(test, feature = "test-support"))]
pub mod rig {
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    use crossbeam_channel::Receiver;

    use super::{AudioThread, OpenRequest};
    use crate::audio::engine::{Event, OutputSpec};
    use crate::audio::lane::{Lane, Phase};
    use crate::audio::output::{OutputBank, OutputStream, TestSink};
    use crate::audio::plugin_link::PluginLink;

    const RATE: u32 = 48_000;
    /// 出力のフレーム 0 が鳴る時刻と、始める時刻
    const T0: u64 = 1_000_000_000;
    const START: u64 = 2_000_000_000;

    /// 音声スレッド（の中身）を、枠0の出力1つで回す。
    /// **音の穴（門より後なのに出力の輪が足りず、コールバックが無音で出したフレーム）は、ふだんは許さない。**
    /// `step` の中で穴が出たら、その場で落ちる（開発台帳の B14）。子をわざと落とす・固める・入り直すなど、穴が出るのが
    /// 正しい動きの区間だけ、テストが `allow_holes` と `forbid_holes` で挟む
    pub struct ThreadRig {
        t: AudioThread,
        sink: TestSink,
        _ev: Receiver<Event>,
        _open: Receiver<OpenRequest>,
        now: u64,
        /// 穴を許している区間の理由（None なら許さない）
        holes_ok: Option<String>,
        /// 許した区間に出た穴（フレーム。作ってからの合計）
        allowed: u64,
    }

    impl ThreadRig {
        /// 枠0に温まった出力（48kHz・2ch）を置いて受け渡しを付け、テストの音源（正弦波）を開いて鳴らし始める
        pub fn new(link: Option<PluginLink>) -> Self {
            let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
            let (open_tx, open_rx) = crossbeam_channel::unbounded();
            let mut t = AudioThread::new(ev_tx, Arc::new(OutputBank::new()), open_tx, Default::default());
            t.ever_loaded = true;
            t.slots[0].spec = Some(OutputSpec { device_id: Some("test:rig".into()), on: true, delay_ms: 0 });
            let (stream, mut sink) = OutputStream::test_pair(RATE, 2);
            sink.feed_timing(T0, 1000);
            let mut lane = Lane::new(stream, link);
            lane.poll();
            t.slots[0].lane = Some(lane);
            let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("sine.wav");
            t.load(wav, 0, false, 1);
            // `halt` は本物の時計で止めるので、テストの時刻で付け直して鳴らし始める
            sink.ack_flush();
            if let Some(l) = t.slots[0].lane.as_mut() {
                l.poll();
            }
            t.playing = true;
            t.start_pending = None;
            let pos = t.track.as_ref().map(|tr| tr.ring.start_frame() as f64).unwrap_or(0.0);
            t.clock.start_at(START, pos);
            t.bank.paused.store(false, Ordering::Relaxed);
            // コールバックは、今（START）鳴っているフレームの 10ms 先から書く
            sink.start_device((START - T0) * RATE as u64 / 1_000_000_000 + (RATE / 100) as u64);
            Self { t, sink, _ev: ev_rx, _open: open_rx, now: START, holes_ok: None, allowed: 0 }
        }

        /// 10ms 進める：コールバック（中身は本物の `Renderer`）が 10ms ぶん（480 フレーム）を読み、入り直しの途中なら輪を
        /// 空にして世代を返す。そのあと音声スレッドの1回ぶん（子が止まった受け渡しを外す・デコード・門を開く・送る・受け取る）を
        /// 回す。コールバックが出力の輪から読んで鳴らした音（左右を交互に）を返す。
        /// コールバックは 10ms ごとに 10ms ぶんしか読まない（全部を取り出すと、先に書く量がいつも空いて見え、曲を一気に
        /// 送りきってしまう。先に書く量はコールバックが読んだ所から数えるため。開発台帳の B13）。
        /// 穴が出たら、`allow_holes` の区間の中でなければ落ちる（開発台帳の B14）
        #[track_caller]
        pub fn step(&mut self) -> Vec<f32> {
            self.now += 10_000_000;
            let mut out = Vec::new();
            let holes = self.sink.render((RATE / 100) as usize, &mut out);
            if holes > 0 {
                match &self.holes_ok {
                    Some(_) => self.allowed += holes as u64,
                    None => panic!(
                        "the output ring ran dry: {holes} of {} frames were silent at {} ms after the start \
                         (plugin attached {}, running {}; holes are not allowed here)",
                        RATE / 100,
                        (self.now - START) / 1_000_000,
                        self.plugin_attached(),
                        self.running(),
                    ),
                }
            }
            if let Some(l) = self.t.slots[0].lane.as_mut() {
                l.poll();
            }
            self.t.drop_dead_links();
            self.t.decode(self.now);
            self.t.drive_lanes(self.now);
            out
        }

        /// ここから `forbid_holes` までは、穴が出ても落ちない（子をわざと落とす・固める・入り直すなど。`why` は区間の名前）。
        /// 出た穴は `allowed_holes` に数える
        pub fn allow_holes(&mut self, why: &str) {
            self.holes_ok = Some(why.to_string());
        }

        /// 穴を許す区間を終える（ここから先に穴が出たら `step` が落ちる）。許した区間の名前を返す
        pub fn forbid_holes(&mut self) -> Option<String> {
            self.holes_ok.take()
        }

        /// 許した区間に出た穴（フレーム。作ってからの合計）
        pub fn allowed_holes(&self) -> u64 {
            self.allowed
        }

        fn lane(&self) -> Option<&Lane> {
            self.t.slots[0].lane.as_ref()
        }

        /// 受け渡しが付いていて、プラグインを通している
        pub fn plugin_attached(&self) -> bool {
            self.lane().is_some_and(|l| l.plugin_on())
        }

        /// 門を開いて鳴らしている
        pub fn running(&self) -> bool {
            self.lane().is_some_and(|l| l.phase == Phase::Running)
        }
    }

    pub use crate::audio::lane::LaneProbe;

    /// コールバック1回ぶんの記録（`RealtimeRig`。録っている間だけ溜める）
    #[derive(Debug, Clone)]
    pub struct Callback {
        /// 予定の時刻（QPC ns。デバイスがこのコールバックを呼ぶはずだった時刻。時刻の知らせはこの時刻で出す）
        pub at_ns: u64,
        /// 実際に読み始めた時刻（QPC ns）。予定より遅れた分は、デバイスの代わりのスレッドが起きるのが遅れた分
        /// （9章の2 の検査1回目の指摘3：外れ値が測る側の遅れかを切り分けるため）
        pub called_ns: u64,
        /// このコールバックの最初のフレーム
        pub first: u64,
        /// 読む前に見た門のフレーム（無ければ None）
        pub base: Option<u64>,
        /// 左の音（輪から書かなかったフレームは 0）
        pub left: Vec<f32>,
    }

    /// `RealtimeRig::pump` が `tick` のたびに渡す様子
    #[derive(Debug, Clone)]
    pub struct Tick {
        /// `tick` を終えた時刻（QPC ns）
        pub at_ns: u64,
        /// 枠0の Lane の様子
        pub lane: LaneProbe,
        /// この `tick` で届いた知らせ
        pub events: Vec<Event>,
    }

    /// 音声スレッドを**実時間で**回す組み立て（プラグインの仕様 9章の2・3 の計測。`tests\plugin_measure.rs`）。
    /// デバイスは開かない・音は鳴らさない。
    ///
    /// - 音声スレッドの中身は本物（`tick`。起こし役 `Waker` も本物で、帰りの合図と 2ms のタイマーで起こす）。待ち方も本物の
    ///   `run` と同じ（「起きて」が来るか、待ちの時間 1ms／5ms で起きて `tick`）。時刻は本物の QPC
    /// - デバイスの代わりに、別のスレッドが 10ms ごと（実時間）に本物のコールバックの中身（`Renderer`）で 480 フレームを読む。
    ///   時刻の知らせは「書いたフレームは呼ばれた予定の時刻の `lead_ms` 後に鳴る」で、知らせの遅れは 0（コールバックは、
    ///   音声スレッドが見る「今鳴っているフレーム」（`timing.frame_at(今)`）より `lead_ms` 先を読む。開発台帳の B13 の形）。音の穴は本物のコールバックと同じく、枠0の数え（`OutputBank` の `CallbackCounts`）に足す
    /// - 命令は `command` で、本物の `run` が受けたのと同じ道（`handle`）に渡す
    pub struct RealtimeRig {
        t: AudioThread,
        int_rx: Receiver<super::Internal>,
        ev: Receiver<Event>,
        _open: Receiver<OpenRequest>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        recording: Arc<std::sync::atomic::AtomicBool>,
        recs: Arc<std::sync::Mutex<Vec<Callback>>>,
        cb: Option<std::thread::JoinHandle<()>>,
    }

    impl RealtimeRig {
        /// 枠0に出力（48kHz・2ch）を置いて受け渡しを付ける。デバイスの代わりのスレッドはすぐ回り始め、Lane は約 200ms で温まる。
        /// 曲は開かない（`command` で `Load`）
        pub fn new(link: Option<PluginLink>, lead_ms: f64) -> Self {
            use std::sync::atomic::AtomicBool;
            let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
            let (open_tx, open_rx) = crossbeam_channel::unbounded();
            let (int_tx, int_rx) = crossbeam_channel::unbounded();
            let bank = Arc::new(OutputBank::new());
            let mut t = AudioThread::new(ev_tx, bank.clone(), open_tx, Default::default());
            t.waker = Some(super::Waker::new(int_tx, super::tuning::PLUGIN_WAKE_MS));
            t.slots[0].spec = Some(OutputSpec { device_id: Some("test:realtime".into()), on: true, delay_ms: 0 });
            let (stream, mut sink) = OutputStream::test_pair(RATE, 2);
            sink.count_into(bank, 0);
            t.slots[0].lane = Some(Lane::new(stream, link));
            let stop = Arc::new(AtomicBool::new(false));
            let recording = Arc::new(AtomicBool::new(false));
            let recs = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (s2, r2, c2) = (stop.clone(), recording.clone(), recs.clone());
            let lead_ns = (lead_ms * 1e6) as u64;
            let cb = std::thread::Builder::new()
                .name("pl-test-device".into())
                .spawn(move || {
                    let per = (RATE / 100) as u64;
                    let start = super::qpc_now_ns() + 5_000_000;
                    let mut k = 0u64;
                    while !s2.load(Ordering::Acquire) {
                        let due = start + k * 10_000_000;
                        let now = super::qpc_now_ns();
                        if now < due {
                            std::thread::sleep(std::time::Duration::from_nanos((due - now).min(2_000_000)));
                            continue;
                        }
                        let called_ns = now;
                        // 知らせは「このコールバックの最初のフレームは due＋lead に鳴る」・知らせの遅れ（playback − callback）は 0。
                        // 遅れの知らせ（cpal の playback − callback）は鳴る時刻から引かれる（`tuning::SUBTRACT_STREAM_LATENCY`）ので、
                        // そこに lead を入れると打ち消され、コールバックが先を読むことにならない（検査1回目の直しで見つけた）。
                        // 開発台帳の B13 の「デバイスが今鳴っているフレーム（`frame_at(今)`）より先を読む」形にするため、両方を due＋lead にする
                        sink.push_timing(due + lead_ns, due + lead_ns);
                        let base = sink.base();
                        let left = sink.render_left(per as usize);
                        if r2.load(Ordering::Acquire) {
                            if let Ok(mut v) = c2.lock() {
                                v.push(Callback { at_ns: due, called_ns, first: k * per, base, left });
                            }
                        }
                        k += 1;
                    }
                })
                .expect("spawn the test device thread");
            Self { t, int_rx, ev: ev_rx, _open: open_rx, stop, recording, recs, cb: Some(cb) }
        }

        /// 命令を1つ、本物の `run` と同じ道で渡す（`Load`・`Seek`・`Play`・`Pause`・`SetPlugin` など）
        pub fn command(&mut self, c: crate::audio::engine::Command) {
            self.t.handle_guarded(c);
        }

        /// `until` まで、本物の `run` と同じ形で回す。`tick` のたびに `seen` に様子を渡し、false が返ったらそこでやめる
        pub fn pump(&mut self, until: std::time::Instant, mut seen: impl FnMut(&Tick) -> bool) {
            use std::time::{Duration, Instant};
            while Instant::now() < until {
                let timeout = if self.t.needs_decode() { Duration::from_millis(1) } else { Duration::from_millis(5) };
                if let Ok(i) = self.int_rx.recv_timeout(timeout) {
                    let token = self.t.current_token();
                    self.t.guarded(token, |t| t.handle_internal(i));
                }
                let token = self.t.current_token();
                self.t.guarded(token, |t| t.tick());
                let tick = Tick {
                    at_ns: super::qpc_now_ns(),
                    lane: self.t.slots[0].lane.as_ref().map(|l| l.probe()).unwrap_or_default(),
                    events: self.ev.try_iter().collect(),
                };
                if !seen(&tick) {
                    return;
                }
            }
        }

        /// コールバックの記録を溜め始める／やめる
        pub fn record(&self, on: bool) {
            self.recording.store(on, Ordering::Release);
        }

        /// 溜めたコールバックの記録を取り出す
        pub fn take_callbacks(&self) -> Vec<Callback> {
            self.recs.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
        }

        /// 枠0の音の穴の数え（本物のコールバックと同じ数え。9章の1）を読んで 0 に戻す
        pub fn take_counts(&self) -> crate::audio::output::CallbackTally {
            self.t.bank.take_counts()[0]
        }

        /// 枠0の Lane の様子
        pub fn lane(&self) -> LaneProbe {
            self.t.slots[0].lane.as_ref().map(|l| l.probe()).unwrap_or_default()
        }
    }

    impl Drop for RealtimeRig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.cb.take() {
                let _ = h.join();
            }
            for s in self.t.slots.iter_mut() {
                s.lane = None;
            }
        }
    }
}
