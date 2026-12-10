//! 4段目：プラグインの司令塔（プラグインの仕様 2章・3.9〜3.12・4章・5章）。
//!
//! 出力の枠ごとに子（`plugins::supervisor`）を立てる・止める。子の用意ができたら（`ChildEvent::Ready`）並びを読ませ、
//! 返事の L で受け渡し（`Child::link`）を作って音声スレッドへ付ける（`Command::SetPlugin`）。L が変わったら作り直して
//! 付け替える。用意ができるまでは、その出力の門を開けない（`Command::SetPluginWait`。3.12・A2）。
//!
//! 作り：
//! - 中身（`Core`）は、子と音声スレッドへの働きかけを `Exec` に任せる。テストは偽の `Exec` で、知らせの順番・古い知らせ・
//!   読み直しと付け替えの重なり・デバイスの抜き差しを確かめる
//! - 子ごとに番号（`serial`）を付ける。今の番号と違う子からの知らせ・返事は捨てる（止めた子・読み直す前の子）
//! - 返事は `Child::send` で頼み、知らせと同じ通り道で子が書いた順に受ける（返事の L と `ChainChanged` の L を取り違えない）
//! - 鍵は `Core` の1つ。司令塔（`Controller`）の鍵を持ったまま、ここを呼ばない（順番は Controller → ここ。逆は無い）。
//!   画面への知らせは、鍵を外してから送る
//! - 並び・プリセット・一覧は DB（`plugins::store`）。書くのはここだけ
//! - 並びの1つには札（`ChainItem::uid`）を付けて子へ渡し、子は報告と状態に同じ札を付けて返す。状態・報告・プリセットの集めは
//!   位置ではなく札で引く（並べ替え・外すと、古い並びの知らせが行き違っても取り違えない。4段目の直し）
//! - 子を立てる（CreateProcess）・既定のレートを聞く（デバイスの一覧）は、鍵の外の役のスレッドでする（`RealExec`。4段目の直し）
//! - 一時的に切る（3.8）：バイパスの値のあるプラグインは、プラグインの側を正にする（B9。作者の決定 2026-12-05）。子の報告の
//!   `bypass`（並びの知らせ・並びの返事）を札で引いて並びの印に写し、保存して画面へ送る。本体が「一時的に切る」を頼んで
//!   返事を待っている間の報告は、頼みより前の値なので写さない。写しても子へは何も送らない（往復しない）

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use serde::Serialize;

use super::controller::Notice;
use crate::audio::plugin_link::PluginLink;
use crate::audio::{Command, SLOTS};
use crate::db::{self, Db};
use crate::error::{AppError, AppResult, ErrorKind};
use crate::plugins::limits::{CHAIN_MAX, DEFAULT_FOLDER, FOLDERS_MAX, PRESETS_MAX, READY_TIMEOUT};
use crate::plugins::scan::Progress;
use crate::plugins::store::{self, CatalogDoc, CatalogEntry, ChainItem, PluginsDoc, Preset, PresetsDoc};
use crate::plugins::supervisor::{ChildEvent, LinkError, ReqError, StopReason};
use crate::plugins::wire::{FailReason, FromChild, PluginReport, PluginStatus, Request, SavedState, StateBlob};

/// 子との働きかけ（本物は `RealExec`。テストは偽物）
pub trait Exec: Send {
    /// 子を立てる。知らせは `PlugMsg::Child { slot, serial, .. }` で届ける。`rate` が None なら、デバイスを開かずに既定の形式の
    /// レートを聞いて（聞けなければ 48000。B6）立てる。そのレートを今返せれば Some、あとで `PlugMsg::Rate` で届けるなら None
    /// （`Ready` より先に届く）。立てられなかったことは、返すか `ChildEvent::Stopped` で届ける
    fn spawn(&mut self, slot: usize, key: &str, rate: Option<u32>, serial: u64) -> Result<Option<u32>, String>;
    /// 頼む（返事は `ChildEvent::Replied { id }`）。子がいなければ None
    fn send(&mut self, slot: usize, req: Request) -> Option<u64>;
    fn link(&mut self, slot: usize, latency: u32, serial: u64) -> Result<PluginLink, LinkError>;
    /// 保存して止める。結果は `PlugMsg::Saved` で必ず1回届く（子がいなくても）
    fn stop(&mut self, slot: usize, serial: u64, key: String, then: After);
    /// すぐ止める（保存しない）
    fn kill(&mut self, slot: usize);
    fn audio(&mut self, cmd: Command);
    /// 子が自分の窓を前に出せるようにする（`AllowSetForegroundWindow`。2.6）
    fn foreground(&mut self, slot: usize);
    /// 探す（4章）。進み具合と結果は `PlugMsg::ScanProgress`・`PlugMsg::ScanDone`
    fn scan(&mut self, roots: Vec<PathBuf>, cancel: Arc<AtomicBool>);
}

/// 止めたあとにすること
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Nothing,
    /// 保存したら、この番号で子を立て直す（探し直したあと・新しい場所から読む）
    Restart(u64),
}

/// 司令塔のスレッドへの知らせ
#[derive(Debug)]
pub enum PlugMsg {
    Child { slot: usize, serial: u64, ev: ChildEvent },
    Saved { slot: usize, serial: u64, key: String, states: Vec<SavedState>, then: After },
    /// 子を立てたレート（既定の形式を聞いたとき。`Exec::spawn`）
    Rate { slot: usize, serial: u64, rate: u32 },
    ScanProgress(Progress),
    ScanDone(Option<CatalogDoc>),
}

/// 画面へ出すもの
#[derive(Debug, Clone)]
pub enum HubOut {
    View(PluginsView),
    Notice(Notice),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// 子がいない（並びが空）
    None,
    /// 子を立てた（`Ready` 待ち）・止めて立て直すのを待っている
    Starting,
    /// 並びを読ませた（返事待ち）
    Loading,
    /// レートを設定し直している（3.11）
    Rating,
    Running,
    /// 落ちた・固まった・用意が終わらなかった。読み直すまでこのまま（自動では読み直さない。3.9）
    Stopped,
}

/// 頼んだもの（返事の番号ごと）
#[derive(Debug, Clone)]
enum Pend {
    Load,
    Rate(u32),
    Add(ChainItem),
    Edit,
    Minor,
    /// 一時的に切る（並びの1つの札。返事が来るまで、その札の報告の `bypass` を写さない。B9）
    Bypass(u64),
    Editor,
    GetState { job: Option<u64> },
}

struct SlotRt {
    key: Option<String>,
    serial: u64,
    phase: Phase,
    since: Instant,
    /// 子に設定したレート
    rate: u32,
    /// 音声スレッドが開いた出力のレート（`Event::OutputOpened`）
    out_rate: Option<u32>,
    latency: u32,
    reports: Vec<PluginReport>,
    /// 音声スレッドへ付けた受け渡しの (L, レート)
    linked: Option<(u32, u32)>,
    not_responding: bool,
    pending: HashMap<u64, Pend>,
    adding: Option<ChainItem>,
    queued_add: bool,
    add_error: Option<AddError>,
}

impl SlotRt {
    fn new(now: Instant) -> Self {
        Self {
            key: None,
            serial: 0,
            phase: Phase::None,
            since: now,
            rate: 0,
            out_rate: None,
            latency: 0,
            reports: vec![],
            linked: None,
            not_responding: false,
            pending: HashMap::new(),
            adding: None,
            queued_add: false,
            add_error: None,
        }
    }

    /// 子がいて、頼みを送ってよい（`Ready` のあと）
    fn live(&self) -> bool {
        matches!(self.phase, Phase::Loading | Phase::Rating | Phase::Running)
    }

    #[cfg(test)]
    fn preparing(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Loading | Phase::Rating)
    }
}

/// プリセットの保存の途中（各プラグインの今の状態を集めている。2.5）
struct PresetJob {
    id: u64,
    slot: usize,
    key: String,
    name: String,
    waiting: HashSet<u64>,
    /// 並びの1つの札（`ChainItem::uid`）ごとに、返ってきた CID と状態（集めている間に並べ替えられても取り違えない）
    got: HashMap<u64, (String, StateBlob)>,
}

// ---------------- 画面へ送る形 ----------------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginsView {
    /// 枠3つ（出力の無い枠は null）
    pub slots: Vec<Option<SlotPlugins>>,
    pub notice_seen: bool,
    pub default_folder: &'static str,
    pub folders: Vec<String>,
    pub folders_max: usize,
    pub chain_max: usize,
    pub presets: Vec<PresetSummary>,
    pub presets_max: usize,
    pub catalog_count: usize,
    /// 最後に探した時刻（ミリ秒。0 はまだ）
    pub scanned_at: i64,
    pub failed_count: usize,
    /// 最後に探したとき、たどるフォルダの数の上限に当たって途中までしか探せなかった探す場所（4段目の直し2回目）
    pub scan_limited: Vec<String>,
    /// 探している間の進み具合
    pub scanning: Option<Progress>,
    /// 保存してあった並びかプリセットを読めなかった：消さずに残し、この起動の間は書き戻さない（4段目の直し）
    pub save_blocked: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SlotPlugins {
    pub slot: usize,
    /// none（子がいない）/ preparing / running / stopped
    pub state: &'static str,
    pub not_responding: bool,
    /// 並びの遅れの合計（動いているときだけ）
    pub latency_ms: Option<f64>,
    pub items: Vec<ItemView>,
    pub adding: bool,
    pub add_error: Option<AddError>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    pub cid: String,
    pub path: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub bypass: bool,
    pub strong_reset: bool,
    /// active / too_late / not_found / not_x64 / not_stereo / file / init / loading / stopped
    pub status: &'static str,
    pub latency_ms: Option<f64>,
    pub has_bypass: bool,
    /// 見つからないとき、同じ CID が見つかった別の場所（5.4「新しい場所から読む」。A38）
    pub elsewhere: Option<String>,
}

/// 足せなかった理由（2.3）
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AddError {
    /// too_late / not_found / not_x64 / not_stereo / file / init / timeout / stopped / full / other
    pub code: &'static str,
    pub name: String,
    /// too_late のとき、そのプラグインの遅れ
    pub latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PresetSummary {
    pub name: String,
    pub count: usize,
    pub saved_at: i64,
}

pub fn status_code(s: PluginStatus) -> &'static str {
    match s {
        PluginStatus::Active => "active",
        PluginStatus::TooLate => "too_late",
        PluginStatus::NotFound => "not_found",
        PluginStatus::NotX64 => "not_x64",
        PluginStatus::NotStereo => "not_stereo",
        PluginStatus::File => "file",
        PluginStatus::Init => "init",
    }
}

fn ms(frames: u32, rate: u32) -> Option<f64> {
    (rate > 0).then(|| (frames as f64) * 1000.0 / rate as f64)
}

fn invalid(what: &str) -> AppError {
    AppError::new(ErrorKind::PluginInvalid, what.to_string())
}

// ---------------- 中身 ----------------

pub struct Core {
    db: Arc<Db>,
    exec: Box<dyn Exec>,
    doc: PluginsDoc,
    presets: PresetsDoc,
    catalog: CatalogDoc,
    slots: [SlotRt; SLOTS],
    next_serial: u64,
    jobs: Vec<PresetJob>,
    next_job: u64,
    scanning: Option<Progress>,
    scan_cancel: Option<Arc<AtomicBool>>,
    /// 保存して止めている子の数（`Saved` を待っている）
    stopping: usize,
    /// 保存して止めている子（出力・番号・並びのキー）。読み直す・呼び出すで、その出力の分は `discard` へ移す
    saving: Vec<(usize, u64, String)>,
    /// 届いても書かない `Saved`（読み直す・呼び出すは「保存しない」。その前に手放した子の状態も書かない。4段目の直し2回目）
    discard: Vec<(usize, u64, String)>,
    shutting_down: bool,
    out: Vec<HubOut>,
    dirty: bool,
    /// 並びの1つに付ける札の次の番号（0 は札なし）
    next_uid: u64,
    /// 保存してあった並び・プリセットを読めた（読めなければ、この起動の間は書かない。`store::load_all`）
    doc_ok: bool,
    presets_ok: bool,
}

impl Core {
    pub fn new(db: Arc<Db>, exec: Box<dyn Exec>) -> Self {
        let store::LoadedAll { doc, presets, catalog, doc_ok, presets_ok } = store::load_all(&db);
        let now = Instant::now();
        Self {
            db,
            exec,
            doc,
            presets,
            catalog,
            slots: std::array::from_fn(|_| SlotRt::new(now)),
            next_serial: 0,
            jobs: vec![],
            next_job: 0,
            scanning: None,
            scan_cancel: None,
            stopping: 0,
            saving: vec![],
            discard: vec![],
            shutting_down: false,
            out: vec![],
            dirty: true,
            next_uid: 0,
            doc_ok,
            presets_ok,
        }
    }

    fn save_doc(&self) {
        if !self.doc_ok {
            // 読めなかった保存を、空から作った並びで上書きしない（4段目の直し）
            tracing::warn!("plugins: not saving the chains (the saved chains could not be read at startup)");
            return;
        }
        if let Err(e) = store::save_doc(&self.db, &self.doc) {
            tracing::warn!("plugins: saving the chains failed: {e}");
        }
    }

    fn save_presets(&self) {
        if !self.presets_ok {
            tracing::warn!("plugins: not saving the presets (the saved presets could not be read at startup)");
            return;
        }
        if let Err(e) = store::save_presets(&self.db, &self.presets) {
            tracing::warn!("plugins: saving the presets failed: {e}");
        }
    }

    fn new_uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }

    /// 並びの札の無い1つに札を付ける（子へ送る前）
    fn ensure_uids(&mut self, key: &str) {
        let mut next = self.next_uid;
        if let Some(v) = self.doc.chains.get_mut(key) {
            for it in v.iter_mut().filter(|it| it.uid == 0) {
                next += 1;
                it.uid = next;
            }
        }
        self.next_uid = next;
    }

    /// 子の報告のうち、並びの1つ（札）に当たるもの
    fn report_of<'a>(rt: &'a SlotRt, uid: u64) -> Option<&'a PluginReport> {
        (uid != 0).then(|| rt.reports.iter().find(|r| r.uid == uid)).flatten()
    }

    fn notice(&mut self, n: Notice) {
        self.out.push(HubOut::Notice(n));
    }

    fn slot_key(&self, slot: usize) -> AppResult<String> {
        self.slots.get(slot).and_then(|s| s.key.clone()).ok_or_else(|| invalid("no output in this slot"))
    }

    // ---- 子を立てる・止める ----

    /// 子を立てる（並びがあるとき）。用意ができるまで、その出力の門を開けない（3.12）
    fn start(&mut self, slot: usize, now: Instant) {
        let Some(key) = self.slots[slot].key.clone() else { return };
        self.next_serial += 1;
        let serial = self.next_serial;
        self.spawn_as(slot, &key, serial, now);
    }

    fn spawn_as(&mut self, slot: usize, key: &str, serial: u64, now: Instant) {
        let known = self.slots[slot].out_rate;
        let rt = &mut self.slots[slot];
        rt.serial = serial;
        rt.phase = Phase::Starting;
        rt.since = now;
        // 出力のレートが分からなければ 0（子を立てる役が既定の形式を聞いて `PlugMsg::Rate` で知らせる。`Ready` より先）
        rt.rate = known.unwrap_or(0);
        rt.latency = 0;
        rt.linked = None;
        rt.not_responding = false;
        rt.pending.clear();
        rt.reports.clear();
        self.exec.audio(Command::SetPlugin { slot, link: None });
        self.exec.audio(Command::SetPluginWait { slot, serial: Some(serial) });
        match self.exec.spawn(slot, key, known, serial) {
            Ok(Some(r)) => self.slots[slot].rate = r,
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("output {slot}: the plugin host could not start: {e}");
                self.dead(slot, StopReason::Crashed, now);
            }
        }
        self.dirty = true;
    }

    /// 子を手放す（保存して止める）。並びが空になった・出力を外した・差し替えた（3.2）
    fn release(&mut self, slot: usize, then: After) {
        let rt = &mut self.slots[slot];
        let had = rt.serial != 0 && rt.phase != Phase::Stopped && rt.phase != Phase::None;
        let serial = rt.serial;
        let key = rt.key.clone().unwrap_or_default();
        rt.serial = 0;
        rt.phase = Phase::None;
        rt.linked = None;
        rt.not_responding = false;
        rt.pending.clear();
        rt.reports.clear();
        rt.adding = None;
        rt.queued_add = false;
        self.exec.audio(Command::SetPlugin { slot, link: None });
        if then == After::Nothing {
            self.exec.audio(Command::SetPluginWait { slot, serial: None });
        }
        if had || then != After::Nothing {
            self.stopping += 1;
            self.saving.push((slot, serial, key.clone()));
            self.exec.stop(slot, serial, key, then);
        }
        self.drop_jobs(slot);
        self.dirty = true;
    }

    /// 落ちた・固まった・用意が終わらなかった（3.9）：止めて素通り。知らせは1回。自動では読み直さない
    fn dead(&mut self, slot: usize, reason: StopReason, _now: Instant) {
        self.exec.kill(slot);
        self.exec.audio(Command::SetPlugin { slot, link: None });
        self.exec.audio(Command::SetPluginWait { slot, serial: None });
        let rt = &mut self.slots[slot];
        rt.serial = 0;
        rt.phase = Phase::Stopped;
        rt.linked = None;
        rt.not_responding = false;
        rt.pending.clear();
        if rt.adding.take().is_some() {
            rt.add_error = Some(AddError { code: "stopped", name: String::new(), latency_ms: None });
        }
        rt.queued_add = false;
        self.drop_jobs(slot);
        tracing::warn!("output {slot}: the plugin host stopped ({reason:?}); playing without plugins");
        self.notice(Notice::info("plugin_host_stopped", Some((slot + 1).to_string()), None));
        self.dirty = true;
    }

    /// 付け替え：動いていて、L かレートが変わったら新しい受け渡しを付ける（3.10・3.11）
    fn relink(&mut self, slot: usize) {
        let rt = &self.slots[slot];
        if rt.phase != Phase::Running {
            return;
        }
        let want = (rt.latency, rt.rate);
        if rt.linked == Some(want) {
            return;
        }
        let serial = rt.serial;
        match self.exec.link(slot, want.0, serial) {
            Ok(link) => {
                self.exec.audio(Command::SetPlugin { slot, link: Some(link) });
                self.slots[slot].linked = Some(want);
            }
            Err(e) => tracing::warn!("output {slot}: could not link the plugin host ({e:?})"),
        }
    }

    fn send(&mut self, slot: usize, req: Request, p: Pend) -> Option<u64> {
        let id = self.exec.send(slot, req)?;
        self.slots[slot].pending.insert(id, p);
        Some(id)
    }

    /// 並びを読ませる（起動・読み直し。状態は DB から）
    fn send_load(&mut self, slot: usize) {
        let Some(key) = self.slots[slot].key.clone() else { return };
        self.ensure_uids(&key);
        let plugins = store::specs(&self.db, self.doc.chain(&key));
        self.send(slot, Request::LoadChain { plugins }, Pend::Load);
    }

    fn send_add(&mut self, slot: usize) {
        let Some(item) = self.slots[slot].adding.clone() else { return };
        let plugin = store::spec_of(&self.db, &ChainItem { state_id: None, ..item.clone() });
        if self.send(slot, Request::Add { plugin }, Pend::Add(item)).is_none() {
            let rt = &mut self.slots[slot];
            rt.adding = None;
            rt.add_error = Some(AddError { code: "stopped", name: String::new(), latency_ms: None });
        }
    }

    /// 読み終えた：レートが出力と違えば設定し直し、合っていれば付ける（3.11・3.12）
    fn after_load(&mut self, slot: usize) {
        let rt = &self.slots[slot];
        match rt.out_rate {
            Some(r) if r != rt.rate => self.set_rate(slot, r),
            _ => {
                self.slots[slot].phase = Phase::Running;
                self.relink(slot);
            }
        }
    }

    fn set_rate(&mut self, slot: usize, rate: u32) {
        // 子の共有メモリのレートは頼んだ時点で変わる（`Child::send`）。付けている受け渡しのレートは古いままなので、
        // 音声スレッドは出力のレートと違う受け渡しを使わず、用意を待つ（3.12）
        self.slots[slot].rate = rate;
        if self.send(slot, Request::SetRate { rate }, Pend::Rate(rate)).is_some() {
            self.slots[slot].phase = Phase::Rating;
        }
    }

    fn apply_chain(&mut self, slot: usize, latency: u32, plugins: Vec<PluginReport>) {
        let rt = &mut self.slots[slot];
        rt.latency = latency;
        rt.reports = plugins;
        self.dirty = true;
        self.sync_bypass(slot);
    }

    /// 子の報告の「切っているか」を並びの印に写して保存する（3.8。B9：プラグインの側を正にする）。
    /// - 写すのはバイパスの値を持つプラグインだけ（持たないものは、プラグインの側から切る手段が無い）
    /// - 並びの1つは札（`uid`）で引き、CID も合うものだけ（B50 と同じ。並べ替え・外すの最中に届いた報告を別の行に書かない）
    /// - 本体が「一時的に切る」を頼んで返事を待っている札は写さない。子は頼みを書いた順に処理し、返事の前に書いた報告は
    ///   頼みより前の値なので、写すと本体の操作を戻してしまう。返事のあとに書かれた報告は、頼みを済ませた後の今の値
    /// - 子へは何も送らない（写した値はもう子の値。送り返すと往復になる）
    fn sync_bypass(&mut self, slot: usize) {
        let Some(key) = self.slots[slot].key.clone() else { return };
        let rt = &self.slots[slot];
        let waiting: HashSet<u64> = rt.pending.values().filter_map(|p| if let Pend::Bypass(u) = p { Some(*u) } else { None }).collect();
        let mut changed = false;
        if let Some(chain) = self.doc.chains.get_mut(&key) {
            for r in rt.reports.iter().filter(|r| r.has_bypass && r.uid != 0 && !waiting.contains(&r.uid)) {
                if let Some(it) = chain.iter_mut().find(|it| it.uid == r.uid && it.cid.eq_ignore_ascii_case(&r.cid)) {
                    if it.bypass != r.bypass {
                        it.bypass = r.bypass;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.save_doc();
            self.dirty = true;
        }
    }

    /// 状態を書く（5.3）。並びの1つは札（`uid`）で引き、CID も合うものだけ書く。位置では引かない：並べ替え・外すを送った直後に、
    /// 子がそれを処理する前に書いた古い並びの知らせが届くことがある（同じプラグインが2つ並ぶと CID では見分けられない）
    fn save_states(&mut self, key: &str, states: &[SavedState]) {
        let mut changed = false;
        for s in states {
            if s.uid == 0 {
                continue;
            }
            let Some(it) = self.doc.chains.get_mut(key).and_then(|v| v.iter_mut().find(|it| it.uid == s.uid)) else { continue };
            if !it.cid.eq_ignore_ascii_case(&s.cid) {
                continue;
            }
            match store::state_put(&self.db, it.state_id, &s.state) {
                Ok(id) => {
                    if it.state_id != Some(id) {
                        it.state_id = Some(id);
                        changed = true;
                    }
                }
                Err(e) => tracing::warn!("plugins: saving a plugin state failed: {e}"),
            }
        }
        if changed {
            self.save_doc();
        }
    }

    // ---- 知らせ ----

    pub fn on_msg(&mut self, msg: PlugMsg, now: Instant) {
        match msg {
            PlugMsg::Child { slot, serial, ev } => {
                // 今の番号と違う子（止めた子・読み直す前の子）の知らせは捨てる。止めた子が止まる前に送った状態は、
                // 止めた結果（`Saved`）に入る
                if slot < SLOTS && serial != 0 && self.slots[slot].serial == serial {
                    self.on_child(slot, ev, now);
                }
            }
            PlugMsg::Saved { slot, serial: old, key, states, then } => {
                self.stopping = self.stopping.saturating_sub(1);
                let id = (slot, old, key);
                if let Some(i) = self.saving.iter().position(|x| *x == id) {
                    self.saving.remove(i);
                }
                if let Some(i) = self.discard.iter().position(|x| *x == id) {
                    // 保存している間に読み直した・呼び出した：古い子の状態で上書きしない
                    self.discard.remove(i);
                } else {
                    self.save_states(&id.2, &states);
                }
                let (slot, _, key) = id;
                if let After::Restart(serial) = then {
                    let rt = &self.slots[slot];
                    if rt.serial == serial && rt.phase == Phase::Starting && rt.key.as_deref() == Some(key.as_str()) && !self.shutting_down {
                        self.spawn_as(slot, &key, serial, now);
                    }
                }
            }
            PlugMsg::Rate { slot, serial, rate } => {
                // 今の子（番号が同じ）のレートの知らせなら受ける。立てる役は `Ready` より先に1回だけ送る（4段目の直し2回目）
                if slot < SLOTS && serial != 0 && self.slots[slot].serial == serial {
                    self.slots[slot].rate = rate;
                    self.dirty = true;
                }
            }
            PlugMsg::ScanProgress(p) => {
                if self.scanning.is_some() {
                    self.scanning = Some(p);
                    self.dirty = true;
                }
            }
            PlugMsg::ScanDone(doc) => self.scan_done(doc, now),
        }
    }

    fn on_child(&mut self, slot: usize, ev: ChildEvent, now: Instant) {
        match ev {
            ChildEvent::Ready => {
                if self.slots[slot].phase == Phase::Starting {
                    self.slots[slot].phase = Phase::Loading;
                    self.send_load(slot);
                    if std::mem::take(&mut self.slots[slot].queued_add) {
                        self.send_add(slot);
                    }
                    self.dirty = true;
                }
            }
            ChildEvent::NotResponding(b) => {
                self.slots[slot].not_responding = b;
                self.dirty = true;
            }
            ChildEvent::Stopped { reason, exit_code, ran_for } => {
                tracing::warn!("output {slot}: plugin host ended after {} s (exit code {exit_code:?})", ran_for.as_secs());
                self.dead(slot, reason, now);
            }
            ChildEvent::ChainChanged { latency, plugins } => {
                self.apply_chain(slot, latency, plugins);
                self.relink(slot);
            }
            ChildEvent::States(states) => {
                if let Some(key) = self.slots[slot].key.clone() {
                    self.save_states(&key, &states);
                }
            }
            ChildEvent::EditorClosed(_) => {}
            ChildEvent::Replied { id, reply } => {
                let Some(p) = self.slots[slot].pending.remove(&id) else { return };
                self.on_reply(slot, id, p, reply, now);
            }
        }
    }

    fn on_reply(&mut self, slot: usize, id: u64, p: Pend, reply: Result<FromChild, ReqError>, now: Instant) {
        // 子が止まった：`Stopped` の知らせが別に来る
        if matches!(reply, Err(ReqError::Stopped)) {
            if let Pend::GetState { job: Some(j) } = p {
                self.job_answer(j, id, None);
            }
            return;
        }
        match p {
            Pend::Load => match reply {
                Ok(FromChild::Chain { latency, plugins, .. }) => {
                    self.apply_chain(slot, latency, plugins);
                    if self.slots[slot].phase == Phase::Loading {
                        self.after_load(slot);
                    } else {
                        self.relink(slot);
                    }
                }
                Err(e) => {
                    tracing::warn!("output {slot}: loading the chain failed ({e:?})");
                    if self.slots[slot].phase == Phase::Loading {
                        // 用意が終わらない（3.9）：止めて素通り
                        self.dead(slot, StopReason::Killed, now);
                    }
                }
                Ok(_) => {}
            },
            Pend::Rate(rate) => {
                let last = !self.slots[slot].pending.values().any(|p| matches!(p, Pend::Rate(_)));
                match reply {
                    Ok(FromChild::Latency { latency, .. }) => {
                        self.slots[slot].latency = latency;
                        self.dirty = true;
                        if last && self.slots[slot].phase == Phase::Rating && self.slots[slot].rate == rate {
                            self.slots[slot].phase = Phase::Running;
                        }
                        self.relink(slot);
                    }
                    Err(e) => {
                        tracing::warn!("output {slot}: setting the rate failed ({e:?})");
                        if self.slots[slot].phase == Phase::Rating {
                            self.dead(slot, StopReason::Killed, now);
                        }
                    }
                    Ok(_) => {}
                }
            }
            Pend::Add(item) => {
                self.slots[slot].adding = None;
                self.dirty = true;
                match reply {
                    Ok(FromChild::Chain { latency, plugins, .. }) => {
                        if let Some(key) = self.slots[slot].key.clone() {
                            let chain = self.doc.chain_mut(&key);
                            if chain.len() < CHAIN_MAX {
                                chain.push(item);
                            }
                            self.save_doc();
                        }
                        self.apply_chain(slot, latency, plugins);
                        self.relink(slot);
                    }
                    Ok(FromChild::Rejected { plugin, .. }) => {
                        let rate = self.slots[slot].rate;
                        self.slots[slot].add_error = Some(AddError {
                            code: status_code(plugin.status),
                            name: item.name.clone(),
                            latency_ms: (plugin.status == PluginStatus::TooLate).then(|| ms(plugin.latency, rate)).flatten(),
                        });
                    }
                    Err(e) => {
                        let code = match e {
                            ReqError::Timeout => "timeout",
                            ReqError::Failed(FailReason::Full) => "full",
                            ReqError::LatencyTooLarge(_) => "too_late",
                            _ => "other",
                        };
                        self.slots[slot].add_error = Some(AddError { code, name: item.name.clone(), latency_ms: None });
                        // 返事が遅れただけで子は足したかもしれない：並びをそろえ直す。今の状態を保存してから立て直す
                        // （読ませ直すだけだと、保存の前に動かしたつまみが戻る。4段目の直し）。並びが空なら子を閉じる（B7）
                        self.resync(slot, now);
                    }
                    Ok(_) => {}
                }
            }
            Pend::Edit => match reply {
                Ok(FromChild::Chain { latency, plugins, .. }) => {
                    self.apply_chain(slot, latency, plugins);
                    self.relink(slot);
                }
                Err(e) => {
                    // 外す・並べ替えができなかった：今の状態を保存してから、保存した並びで立て直す（4段目の直し）
                    tracing::warn!("output {slot}: a chain change failed ({e:?}); restarting with the saved chain");
                    self.resync(slot, now);
                }
                Ok(_) => {}
            },
            Pend::Minor | Pend::Bypass(_) => {
                if let Err(e) = reply {
                    tracing::warn!("output {slot}: a plugin setting failed ({e:?})");
                }
            }
            Pend::Editor => {
                if let Err(e) = reply {
                    tracing::warn!("output {slot}: opening a plugin window failed ({e:?})");
                    self.notice(Notice::info("plugin_editor_failed", None, None));
                }
            }
            Pend::GetState { job } => {
                let got = match reply {
                    Ok(FromChild::States { states, .. }) => {
                        if let Some(key) = self.slots[slot].key.clone() {
                            self.save_states(&key, &states);
                        }
                        states.into_iter().next()
                    }
                    _ => None,
                };
                if let Some(j) = job {
                    self.job_answer(j, id, got);
                }
            }
        }
    }

    /// 時間で見るもの：用意（`Ready`）が上限を過ぎた（3.9 の「用意が終わらないとき」）
    pub fn tick(&mut self, now: Instant) {
        for slot in 0..SLOTS {
            let rt = &self.slots[slot];
            if rt.phase == Phase::Starting && now.saturating_duration_since(rt.since) > READY_TIMEOUT {
                self.dead(slot, StopReason::Killed, now);
            }
        }
    }

    // ---- 出力の変化 ----

    /// 出力の枠のデバイスの鍵（空の枠は None）。起動のときと、出力先を変えるたびに呼ぶ（5.2）
    pub fn set_outputs(&mut self, keys: [Option<String>; SLOTS], now: Instant) {
        for (slot, key) in keys.iter().enumerate() {
            if self.slots[slot].key == *key {
                continue;
            }
            self.release(slot, After::Nothing);
            let rt = &mut self.slots[slot];
            rt.key = key.clone();
            // 出力のレート（`out_rate`）は消さない：音声スレッドが新しいデバイスを開いた知らせが、この呼び出しより先に届くことが
            // ある（起動の裏の立ち上げ・出力先の保存のあと）。古いデバイスのレートが残っても、開いたときの知らせで設定し直す（3.11）
            rt.add_error = None;
            rt.phase = Phase::None;
            if key.as_ref().is_some_and(|k| !self.doc.chain(k).is_empty()) {
                self.start(slot, now);
            }
            self.dirty = true;
        }
        let active: Vec<String> = keys.iter().flatten().cloned().collect();
        let before = self.doc.clone();
        let gone = self.doc.reconcile(&active);
        if !gone.is_empty() {
            let _ = store::state_delete(&self.db, &gone);
        }
        if self.doc != before {
            self.save_doc();
        }
    }

    /// デバイスを差し替える前（5.2）：差し替え先に並びが無く、今の行にあれば写す（状態も写す。行は別々）
    pub fn device_replaced(&mut self, old_key: &str, new_key: &str) {
        if old_key == new_key || !self.doc.chain(new_key).is_empty() || self.doc.chain(old_key).is_empty() {
            return;
        }
        match store::copy_items(&self.db, self.doc.chain(old_key)) {
            Ok(items) => {
                *self.doc.chain_mut(new_key) = items;
                self.save_doc();
            }
            Err(e) => tracing::warn!("plugins: copying the chain to the new device failed: {e}"),
        }
    }

    /// 音声スレッドが出力を開いた（3.11）
    pub fn output_opened(&mut self, slot: usize, rate: u32) {
        let Some(rt) = self.slots.get_mut(slot) else { return };
        rt.out_rate = Some(rate);
        if matches!(rt.phase, Phase::Running | Phase::Rating) && rt.rate != rate {
            self.set_rate(slot, rate);
        }
        self.dirty = true;
    }

    // ---- 画面からの操作 ----

    /// 足す（2.3）。待たない：結果は見た目（`adding`・`addError`）で返す
    pub fn add(&mut self, slot: usize, cid: &str, path: &str, now: Instant) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        let e: CatalogEntry = self.catalog.find(cid, path).cloned().ok_or_else(|| invalid("not in the catalog"))?;
        let rt = &self.slots[slot];
        if rt.phase == Phase::Stopped {
            return Err(AppError::new(ErrorKind::PluginHostStopped, "the plugin host has stopped"));
        }
        if rt.adding.is_some() {
            return Err(AppError::new(ErrorKind::PluginBusy, "adding another plugin"));
        }
        if self.doc.chain(&key).len() >= CHAIN_MAX {
            return Err(AppError::new(ErrorKind::PluginLimit, "chain is full"));
        }
        let item = ChainItem {
            cid: e.cid,
            path: e.path,
            name: e.name,
            vendor: e.vendor,
            version: e.version,
            bypass: false,
            strong_reset: false,
            state_id: None,
            uid: 0,
        };
        let item = ChainItem { uid: self.new_uid(), ..item };
        let rt = &mut self.slots[slot];
        rt.add_error = None;
        rt.adding = Some(item);
        match rt.phase {
            Phase::None => {
                rt.queued_add = true;
                self.start(slot, now);
            }
            Phase::Starting => rt.queued_add = true,
            _ => self.send_add(slot),
        }
        self.dirty = true;
        Ok(())
    }

    fn item_index(&self, key: &str, index: usize) -> AppResult<()> {
        if index < self.doc.chain(key).len() {
            Ok(())
        } else {
            Err(invalid("no plugin at this position"))
        }
    }

    /// 外す（確認なし。状態も消える。子が止まっていてもできる。2.2）
    pub fn remove(&mut self, slot: usize, index: usize) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        self.item_index(&key, index)?;
        let it = self.doc.chain_mut(&key).remove(index);
        if let Some(id) = it.state_id {
            let _ = store::state_delete(&self.db, &[id]);
        }
        let empty = self.doc.chain(&key).is_empty();
        if empty {
            self.doc.chains.remove(&key);
        }
        self.save_doc();
        let rt = &mut self.slots[slot];
        if it.uid != 0 {
            rt.reports.retain(|r| r.uid != it.uid);
        }
        if empty {
            // 並びが空になったら子を閉じる（B7）
            if rt.phase == Phase::Stopped {
                rt.phase = Phase::None;
            } else if rt.adding.is_none() {
                self.release(slot, After::Nothing);
            }
        } else if rt.live() {
            self.send(slot, Request::Remove { index: index as u32 }, Pend::Edit);
        }
        self.dirty = true;
        Ok(())
    }

    /// 並べ替え（`from` を `to` の位置へ）
    pub fn move_item(&mut self, slot: usize, from: usize, to: usize) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        self.item_index(&key, from)?;
        self.item_index(&key, to)?;
        if from == to {
            return Ok(());
        }
        let chain = self.doc.chain_mut(&key);
        let it = chain.remove(from);
        chain.insert(to, it);
        self.save_doc();
        // 子の報告は札で引くので、並べ替えなくてよい（古い並びの `ChainChanged` が後から届いても、行の札は合う）
        if self.slots[slot].live() {
            self.send(slot, Request::Move { from: from as u32, to: to as u32 }, Pend::Edit);
        }
        self.dirty = true;
        Ok(())
    }

    pub fn set_bypass(&mut self, slot: usize, index: usize, on: bool) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        self.item_index(&key, index)?;
        self.doc.chain_mut(&key)[index].bypass = on;
        self.save_doc();
        let uid = self.doc.chain(&key)[index].uid;
        if let Some(r) = self.slots[slot].reports.iter_mut().find(|r| uid != 0 && r.uid == uid) {
            r.bypass = on;
        }
        if self.slots[slot].live() {
            self.send(slot, Request::SetBypass { index: index as u32, on }, Pend::Bypass(uid));
        }
        self.dirty = true;
        Ok(())
    }

    pub fn set_strong_reset(&mut self, slot: usize, index: usize, on: bool) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        self.item_index(&key, index)?;
        self.doc.chain_mut(&key)[index].strong_reset = on;
        self.save_doc();
        let uid = self.doc.chain(&key)[index].uid;
        if let Some(r) = self.slots[slot].reports.iter_mut().find(|r| uid != 0 && r.uid == uid) {
            r.strong_reset = on;
        }
        if self.slots[slot].live() {
            self.send(slot, Request::SetStrongReset { index: index as u32, on }, Pend::Minor);
        }
        self.dirty = true;
        Ok(())
    }

    /// プラグインの画面を開く（出ていれば前に出す。2.6）。題は「<プラグイン名> - <出力名>」。
    /// `near` は本体の窓のハンドルの値（0 は無し）。子は新しく開く窓を、本体の窓のある画面の、本体の窓の真ん中に置く（4段目のあとの直し）
    pub fn open_editor(&mut self, slot: usize, index: usize, output_name: &str, near: u64) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        self.item_index(&key, index)?;
        let rt = &self.slots[slot];
        let active = Self::report_of(rt, self.doc.chain(&key)[index].uid).is_some_and(|r| r.status == PluginStatus::Active);
        if rt.phase != Phase::Running || !active {
            return Err(invalid("the plugin is not running"));
        }
        let name = &self.doc.chain(&key)[index].name;
        let title = format!("{name} - {output_name}");
        // 後ろにいる処理は自分の窓を前に出せないので、頼む前に許す（2.6）
        self.exec.foreground(slot);
        self.send(slot, Request::OpenEditor { index: index as u32, title, near }, Pend::Editor);
        Ok(())
    }

    /// 「保存しない」で立て直す前に、その出力・並びで保存して止めている途中の子の `Saved` を書かないことにする
    fn forget_saves(&mut self, slot: usize, key: &str) {
        let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.saving).into_iter().partition(|(s, _, k)| *s == slot && k == key);
        self.saving = keep;
        self.discard.extend(gone);
    }

    /// 読み直す（3.9）：子を止めて（保存しない）、保存してある並びと状態で立て直す
    pub fn reload(&mut self, slot: usize, now: Instant) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        self.exec.kill(slot);
        self.forget_saves(slot, &key);
        let rt = &mut self.slots[slot];
        rt.serial = 0;
        rt.adding = None;
        rt.queued_add = false;
        rt.phase = Phase::None;
        self.drop_jobs(slot);
        if self.doc.chain(&key).is_empty() {
            self.exec.audio(Command::SetPlugin { slot, link: None });
            self.exec.audio(Command::SetPluginWait { slot, serial: None });
        } else {
            self.start(slot, now);
        }
        self.dirty = true;
        Ok(())
    }

    /// 保存してから立て直す（探し直したあと・新しい場所から読む）。立て直すまで門は閉じたまま（3.12）
    fn restart_saving(&mut self, slot: usize, now: Instant) {
        let Some(key) = self.slots[slot].key.clone() else { return };
        if self.doc.chain(&key).is_empty() {
            return;
        }
        self.next_serial += 1;
        let serial = self.next_serial;
        self.release(slot, After::Restart(serial));
        let rt = &mut self.slots[slot];
        rt.serial = serial;
        rt.phase = Phase::Starting;
        rt.since = now;
        self.exec.audio(Command::SetPluginWait { slot, serial: Some(serial) });
    }

    /// 子と並びがずれたかもしれない（足す・並べ替えの返事が来なかった・断られた）：今の状態を保存してから、保存した並びで
    /// 立て直す。並びが空なら子を閉じる（B7）
    fn resync(&mut self, slot: usize, now: Instant) {
        if !self.slots[slot].live() {
            return;
        }
        let empty = self.slots[slot].key.as_deref().is_none_or(|k| self.doc.chain(k).is_empty());
        if empty {
            self.release(slot, After::Nothing);
        } else {
            self.restart_saving(slot, now);
        }
    }

    /// 見つからないプラグインを、一覧にある別の場所から読む（押したときだけ。5.4・A38）
    pub fn relocate(&mut self, slot: usize, index: usize, now: Instant) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        self.item_index(&key, index)?;
        let it = self.doc.chain(&key)[index].clone();
        let e = self.catalog.elsewhere(&it.cid, &it.path).cloned().ok_or_else(|| invalid("not found elsewhere"))?;
        {
            let item = &mut self.doc.chain_mut(&key)[index];
            item.path = e.path;
            if !e.name.is_empty() {
                item.name = e.name;
            }
            item.vendor = e.vendor;
            item.version = e.version;
        }
        self.save_doc();
        match self.slots[slot].phase {
            Phase::None | Phase::Stopped => self.start(slot, now),
            _ => self.restart_saving(slot, now),
        }
        self.dirty = true;
        Ok(())
    }

    pub fn set_notice_seen(&mut self) {
        if !self.doc.notice_seen {
            self.doc.notice_seen = true;
            self.save_doc();
            self.dirty = true;
        }
    }

    pub fn folder_add(&mut self, path: &str) -> AppResult<()> {
        if !store::path_ok(path) {
            return Err(invalid("folder path"));
        }
        if path.eq_ignore_ascii_case(DEFAULT_FOLDER) || self.doc.folders.iter().any(|f| f.eq_ignore_ascii_case(path)) {
            return Ok(());
        }
        if self.doc.folders.len() >= FOLDERS_MAX {
            return Err(AppError::new(ErrorKind::PluginFolderLimit, "folder limit"));
        }
        self.doc.folders.push(path.to_string());
        self.save_doc();
        self.dirty = true;
        Ok(())
    }

    pub fn folder_remove(&mut self, path: &str) {
        let before = self.doc.folders.len();
        self.doc.folders.retain(|f| !f.eq_ignore_ascii_case(path));
        if self.doc.folders.len() != before {
            self.save_doc();
            self.dirty = true;
        }
    }

    pub fn catalog(&self) -> CatalogDoc {
        self.catalog.clone()
    }

    // ---- 探す ----

    pub fn scan_start(&mut self) -> AppResult<()> {
        if self.scanning.is_some() {
            return Err(AppError::new(ErrorKind::PluginScanBusy, "already scanning"));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Some(cancel.clone());
        self.scanning = Some(Progress::default());
        let roots = crate::plugins::scan::roots(&self.doc.folders);
        self.exec.scan(roots, cancel);
        self.dirty = true;
        Ok(())
    }

    pub fn scan_cancel(&mut self) {
        if let Some(c) = &self.scan_cancel {
            c.store(true, Ordering::Release);
        }
    }

    fn scan_done(&mut self, doc: Option<CatalogDoc>, now: Instant) {
        self.scanning = None;
        self.scan_cancel = None;
        self.dirty = true;
        let Some(doc) = doc else { return };
        let doc = doc.sanitize();
        let (found, failed) = (doc.entries.len(), doc.failed.len());
        self.catalog = doc;
        if let Err(e) = store::save_catalog(&self.db, &self.catalog) {
            tracing::warn!("plugins: saving the catalog failed: {e}");
        }
        self.notice(Notice::info("plugin_scan_done", Some(found.to_string()), Some(failed.to_string())));
        // 見つからなかったものがある並びは、読み直す（入れ直して探し直すと戻る。5.4）
        for slot in 0..SLOTS {
            let rt = &self.slots[slot];
            if rt.live() && rt.reports.iter().any(|r| r.status == PluginStatus::NotFound) {
                self.restart_saving(slot, now);
            }
        }
    }

    // ---- プリセット（2.5） ----

    /// 保存する（同じ名前があれば `overwrite` のときだけ上書き）。今の状態を子から集めてから書く
    pub fn preset_save(&mut self, slot: usize, name: &str, overwrite: bool) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        let name = store::preset_name(name).ok_or_else(|| invalid("preset name"))?;
        if self.doc.chain(&key).is_empty() {
            return Err(invalid("the chain is empty"));
        }
        let exists = self.presets.find(&name).is_some();
        if exists && !overwrite {
            return Err(AppError::new(ErrorKind::PluginPresetExists, "preset exists"));
        }
        if !exists && self.presets.presets.len() >= PRESETS_MAX {
            return Err(AppError::new(ErrorKind::PluginPresetLimit, "preset limit"));
        }
        self.next_job += 1;
        let id = self.next_job;
        let mut job = PresetJob { id, slot, key: key.clone(), name, waiting: HashSet::new(), got: HashMap::new() };
        if self.slots[slot].phase == Phase::Running {
            // 返る状態には札が付く（子へは送ってある。読み込みの前に付けたもの）
            for index in 0..self.doc.chain(&key).len() {
                if let Some(rid) = self.send(slot, Request::GetState { index: index as u32 }, Pend::GetState { job: Some(id) }) {
                    job.waiting.insert(rid);
                }
            }
        }
        if job.waiting.is_empty() {
            self.finish_job(job);
        } else {
            self.jobs.push(job);
        }
        Ok(())
    }

    fn job_answer(&mut self, job: u64, rid: u64, got: Option<SavedState>) {
        let Some(pos) = self.jobs.iter().position(|j| j.id == job) else { return };
        let j = &mut self.jobs[pos];
        j.waiting.remove(&rid);
        if let Some(s) = got.filter(|s| s.uid != 0) {
            j.got.insert(s.uid, (s.cid, s.state));
        }
        if j.waiting.is_empty() {
            let j = self.jobs.remove(pos);
            self.finish_job(j);
        }
    }

    /// 子が止まった・出力が変わった：集めている途中のものは、DB にある状態で書く
    fn drop_jobs(&mut self, slot: usize) {
        let (done, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.jobs).into_iter().partition(|j| j.slot == slot);
        self.jobs = keep;
        for j in done {
            self.finish_job(j);
        }
    }

    fn finish_job(&mut self, j: PresetJob) {
        let mut items = vec![];
        for it in self.doc.chain(&j.key).to_vec() {
            let got = j.got.get(&it.uid).filter(|(cid, _)| it.uid != 0 && cid.eq_ignore_ascii_case(&it.cid)).map(|(_, b)| b.clone());
            let blob = got.or_else(|| it.state_id.and_then(|id| store::state_get(&self.db, id)));
            let state_id = blob.and_then(|b| store::state_put(&self.db, None, &b).ok());
            items.push(ChainItem { state_id, uid: 0, ..it });
        }
        let preset = Preset { name: j.name.clone(), saved_at: db::now_ms(), items };
        // 上書き：探し直す（集めている間に消された・足されたかもしれない）
        match self.presets.find(&j.name) {
            Some(i) => {
                let old: Vec<i64> = self.presets.presets[i].items.iter().filter_map(|x| x.state_id).collect();
                let _ = store::state_delete(&self.db, &old);
                self.presets.presets[i] = preset;
            }
            None if self.presets.presets.len() < PRESETS_MAX => self.presets.presets.push(preset),
            None => {
                let ids: Vec<i64> = preset.items.iter().filter_map(|x| x.state_id).collect();
                let _ = store::state_delete(&self.db, &ids);
                return;
            }
        }
        self.save_presets();
        self.dirty = true;
    }

    /// 呼び出す：その出力の並びを丸ごと置き換える（状態は写す。2.5）
    pub fn preset_load(&mut self, slot: usize, name: &str, now: Instant) -> AppResult<()> {
        let key = self.slot_key(slot)?;
        let p = self.presets.find(name).map(|i| self.presets.presets[i].clone()).ok_or_else(|| invalid("no such preset"))?;
        let items = store::copy_items(&self.db, &p.items)?;
        let old: Vec<i64> = self.doc.chain(&key).iter().filter_map(|x| x.state_id).collect();
        // 今の子は保存せずに止める（並びは置き換わる）
        self.exec.kill(slot);
        self.forget_saves(slot, &key);
        let rt = &mut self.slots[slot];
        rt.serial = 0;
        rt.phase = Phase::None;
        rt.adding = None;
        rt.queued_add = false;
        rt.add_error = None;
        self.drop_jobs(slot);
        let _ = store::state_delete(&self.db, &old);
        if items.is_empty() {
            self.doc.chains.remove(&key);
        } else {
            *self.doc.chain_mut(&key) = items;
        }
        self.save_doc();
        if self.doc.chain(&key).is_empty() {
            self.exec.audio(Command::SetPlugin { slot, link: None });
            self.exec.audio(Command::SetPluginWait { slot, serial: None });
        } else {
            self.start(slot, now);
        }
        self.dirty = true;
        Ok(())
    }

    pub fn preset_delete(&mut self, name: &str) -> AppResult<()> {
        let i = self.presets.find(name).ok_or_else(|| invalid("no such preset"))?;
        let p = self.presets.presets.remove(i);
        let ids: Vec<i64> = p.items.iter().filter_map(|x| x.state_id).collect();
        let _ = store::state_delete(&self.db, &ids);
        self.save_presets();
        self.dirty = true;
        Ok(())
    }

    // ---- 終わる ----

    /// アプリを終える：子を全部、保存して止める（5.3）。待つのは呼ぶ側
    pub fn shutdown(&mut self) {
        self.shutting_down = true;
        self.scan_cancel();
        for slot in 0..SLOTS {
            if self.slots[slot].serial != 0 {
                self.release(slot, After::Nothing);
            }
        }
    }

    pub fn stopping(&self) -> usize {
        self.stopping
    }

    // ---- 見た目 ----

    pub fn view(&self) -> PluginsView {
        let slots = self
            .slots
            .iter()
            .enumerate()
            .map(|(slot, rt)| {
                let key = rt.key.as_ref()?;
                let chain = self.doc.chain(key);
                // 子の報告は札で引く（並べ替え・外すの直後に古い並びの報告が届いても、別の行の札を出さない）
                let items = chain
                    .iter()
                    .map(|c| {
                        let r = Self::report_of(rt, c.uid).filter(|r| r.cid.eq_ignore_ascii_case(&c.cid));
                        let status = match (rt.phase, r) {
                            (Phase::Stopped, _) => "stopped",
                            (Phase::None, _) => "stopped",
                            (_, Some(r)) => status_code(r.status),
                            (_, None) => "loading",
                        };
                        ItemView {
                            cid: c.cid.clone(),
                            path: c.path.clone(),
                            name: c.name.clone(),
                            vendor: c.vendor.clone(),
                            version: c.version.clone(),
                            bypass: c.bypass,
                            strong_reset: c.strong_reset,
                            status,
                            latency_ms: r.filter(|r| r.status == PluginStatus::Active && r.latency > 0).and_then(|r| ms(r.latency, rt.rate)),
                            has_bypass: r.is_some_and(|r| r.has_bypass),
                            elsewhere: (status == "not_found").then(|| self.catalog.elsewhere(&c.cid, &c.path).map(|e| e.path.clone())).flatten(),
                        }
                    })
                    .collect();
                let state = match rt.phase {
                    Phase::None => "none",
                    Phase::Starting | Phase::Loading | Phase::Rating => "preparing",
                    Phase::Running => "running",
                    Phase::Stopped => "stopped",
                };
                Some(SlotPlugins {
                    slot,
                    state,
                    not_responding: rt.not_responding,
                    latency_ms: (rt.phase == Phase::Running).then(|| ms(rt.latency, rt.rate)).flatten(),
                    items,
                    adding: rt.adding.is_some(),
                    add_error: rt.add_error.clone(),
                })
            })
            .collect();
        PluginsView {
            slots,
            notice_seen: self.doc.notice_seen,
            default_folder: DEFAULT_FOLDER,
            folders: self.doc.folders.clone(),
            folders_max: FOLDERS_MAX,
            chain_max: CHAIN_MAX,
            presets: self
                .presets
                .presets
                .iter()
                .map(|p| PresetSummary { name: p.name.clone(), count: p.items.len(), saved_at: p.saved_at })
                .collect(),
            presets_max: PRESETS_MAX,
            catalog_count: self.catalog.entries.len(),
            scanned_at: self.catalog.scanned_at,
            failed_count: self.catalog.failed.len(),
            scan_limited: self.catalog.limited.clone(),
            scanning: self.scanning,
            save_blocked: !(self.doc_ok && self.presets_ok),
        }
    }

    /// 溜まった画面へのものを取り出す（見た目は変わったときだけ1つ）
    fn drain(&mut self) -> Vec<HubOut> {
        let mut out = std::mem::take(&mut self.out);
        if std::mem::take(&mut self.dirty) {
            out.push(HubOut::View(self.view()));
        }
        out
    }

    #[cfg(test)]
    fn preparing(&self, slot: usize) -> bool {
        self.slots[slot].preparing()
    }
}

// ---------------- 本物 ----------------

type Kid = (crate::plugins::supervisor::Child, Arc<AtomicBool>);

/// 立てた子の置き場（役のスレッドと司令塔の両方が触る。司令塔の鍵とは別の、短く持つ鍵）
struct Kids {
    /// 枠ごとに、今立てたい子の番号（0 は要らない）。役のスレッドは、立て終えたときにこれと違えば子を落とす
    want: [u64; SLOTS],
    kids: Vec<Option<Kid>>,
}

/// 本物の子の働きかけ。子を立てる（CreateProcess）・既定のレートを聞く（デバイスの一覧）は重いので、司令塔の鍵の外の
/// 役のスレッドでする（鍵の中ですると、その間、画面の窓口も音声スレッドの知らせの受け取りも待たされる。4段目の直し）
struct RealExec {
    sup: Arc<Mutex<Option<crate::plugins::supervisor::Supervisor>>>,
    kids: Arc<Mutex<Kids>>,
    tx: Sender<PlugMsg>,
    cmd: Sender<Command>,
}

impl RealExec {
    fn new(tx: Sender<PlugMsg>, cmd: Sender<Command>) -> Self {
        Self {
            sup: Arc::new(Mutex::new(None)),
            kids: Arc::new(Mutex::new(Kids { want: [0; SLOTS], kids: (0..SLOTS).map(|_| None).collect() })),
            tx,
            cmd,
        }
    }

    fn kids(&self) -> std::sync::MutexGuard<'_, Kids> {
        self.kids.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 枠の子を手放す（立てている途中なら、立て終えたときに落とさせる）
    fn take(&mut self, slot: usize) -> Option<Kid> {
        let mut k = self.kids();
        k.want[slot] = 0;
        k.kids[slot].take()
    }
}

/// デバイスを開かずに既定の形式のレートを聞く（聞けなければ 48000。B6）
fn default_rate_of(key: &str) -> u32 {
    let id = (key != super::outputs::DEFAULT_KEY).then_some(key);
    crate::audio::devices::find_output(id)
        .and_then(|d| {
            use cpal::traits::DeviceTrait;
            d.default_output_config().ok()
        })
        .map(|c| c.sample_rate())
        .filter(|r| (8_000..=crate::plugins::limits::MAX_RATE).contains(r))
        .unwrap_or(48_000)
}

/// 役のスレッド：レートを決め、子を立て、まだ要るなら置き場に入れて知らせの送り役を立てる
fn spawn_worker(sup: Arc<Mutex<Option<crate::plugins::supervisor::Supervisor>>>, kids: Arc<Mutex<Kids>>, tx: Sender<PlugMsg>, slot: usize, key: String, rate: Option<u32>, serial: u64) {
    let rate = match rate {
        Some(r) => r,
        None => {
            let r = default_rate_of(&key);
            // `Ready` より先に届く（送り役はこのあとに立てる）
            let _ = tx.send(PlugMsg::Rate { slot, serial, rate: r });
            r
        }
    };
    let failed = |e: String| {
        tracing::warn!("output {slot}: the plugin host could not start: {e}");
        let ev = ChildEvent::Stopped { reason: StopReason::Crashed, exit_code: None, ran_for: Duration::ZERO };
        let _ = tx.send(PlugMsg::Child { slot, serial, ev });
    };
    let child = {
        let mut g = sup.lock().unwrap_or_else(|p| p.into_inner());
        if g.is_none() {
            match crate::plugins::supervisor::Supervisor::new() {
                Ok(s) => *g = Some(s),
                Err(e) => return failed(e.to_string()),
            }
        }
        match g.as_ref().map(|s| s.spawn(slot, rate)) {
            Some(Ok(c)) => c,
            Some(Err(e)) => return failed(e.to_string()),
            None => return failed("no supervisor".into()),
        }
    };
    let mut k = kids.lock().unwrap_or_else(|p| p.into_inner());
    if k.want[slot] != serial {
        // 立てている間に、止める・立て直すが来た：この子は要らない
        drop(k);
        drop(child);
        return;
    }
    let events = child.events();
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let ftx = tx.clone();
    // 子ごとの送り役：子の知らせに番号を付けて司令塔のスレッドへ（止まった知らせのあと・手放したら終わる）
    let r = std::thread::Builder::new().name(format!("pl-plugin-events-{slot}")).spawn(move || loop {
        match events.recv_timeout(Duration::from_millis(500)) {
            Ok(ev) => {
                let last = matches!(ev, ChildEvent::Stopped { .. });
                if ftx.send(PlugMsg::Child { slot, serial, ev }).is_err() || last {
                    break;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if d2.load(Ordering::Acquire) {
                    break;
                }
            }
            Err(_) => break,
        }
    });
    match r {
        Ok(_) => k.kids[slot] = Some((child, done)),
        Err(e) => {
            k.want[slot] = 0;
            drop(k);
            drop(child);
            failed(e.to_string());
        }
    }
}

impl Exec for RealExec {
    fn spawn(&mut self, slot: usize, key: &str, rate: Option<u32>, serial: u64) -> Result<Option<u32>, String> {
        self.kill(slot);
        self.kids().want[slot] = serial;
        let (sup, kids, tx, key) = (self.sup.clone(), self.kids.clone(), self.tx.clone(), key.to_string());
        let r = std::thread::Builder::new()
            .name(format!("pl-plugin-spawn-{slot}"))
            .spawn(move || spawn_worker(sup, kids, tx, slot, key, rate, serial));
        if let Err(e) = r {
            self.kids().want[slot] = 0;
            return Err(e.to_string());
        }
        Ok(rate)
    }

    fn send(&mut self, slot: usize, req: Request) -> Option<u64> {
        self.kids().kids.get(slot)?.as_ref().map(|(c, _)| c.send(req))
    }

    fn link(&mut self, slot: usize, latency: u32, serial: u64) -> Result<PluginLink, LinkError> {
        match self.kids().kids.get(slot).and_then(|c| c.as_ref()) {
            Some((c, _)) => c.link(latency, serial),
            None => Err(LinkError::Stopped),
        }
    }

    fn stop(&mut self, slot: usize, serial: u64, key: String, then: After) {
        let tx = self.tx.clone();
        let Some((child, done)) = self.take(slot) else {
            let _ = tx.send(PlugMsg::Saved { slot, serial, key, states: vec![], then });
            return;
        };
        done.store(true, Ordering::Release);
        let rx = child.stop();
        let _ = std::thread::Builder::new().name(format!("pl-plugin-save-{slot}")).spawn(move || {
            let limit = crate::plugins::limits::STOP_GRACE + crate::plugins::limits::READ_DRAIN_WAIT + Duration::from_secs(1);
            let states = rx.recv_timeout(limit).map(|o| o.states).unwrap_or_default();
            let _ = tx.send(PlugMsg::Saved { slot, serial, key, states, then });
        });
    }

    fn kill(&mut self, slot: usize) {
        if let Some((child, done)) = self.take(slot) {
            done.store(true, Ordering::Release);
            drop(child);
        }
    }

    fn audio(&mut self, cmd: Command) {
        let _ = self.cmd.send(cmd);
    }

    fn foreground(&mut self, slot: usize) {
        let pid = self.kids().kids.get(slot).and_then(|c| c.as_ref()).map(|(c, _)| c.pid());
        if let Some(pid) = pid {
            // SAFETY: プロセス ID を渡すだけ。失敗しても窓が前に出ないだけ
            if let Err(e) = unsafe { windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) } {
                tracing::info!("output {slot}: AllowSetForegroundWindow failed: {e}");
            }
        }
    }

    fn scan(&mut self, roots: Vec<PathBuf>, cancel: Arc<AtomicBool>) {
        let tx = self.tx.clone();
        let r = std::thread::Builder::new().name("pl-plugin-scan".into()).spawn(move || {
            let doc = match crate::plugins::supervisor::Supervisor::new() {
                Ok(sup) => {
                    let mut loader = crate::plugins::scan::ChildLoader::new(sup, cancel.clone());
                    let ptx = tx.clone();
                    crate::plugins::scan::run(
                        &roots,
                        &mut loader,
                        &mut |p| {
                            let _ = ptx.send(PlugMsg::ScanProgress(p));
                        },
                        &|| cancel.load(Ordering::Acquire),
                        db::now_ms(),
                    )
                }
                Err(e) => {
                    tracing::warn!("plugin scan could not start: {e}");
                    None
                }
            };
            let _ = tx.send(PlugMsg::ScanDone(doc));
        });
        if r.is_err() {
            let _ = self.tx.send(PlugMsg::ScanDone(None));
        }
    }
}

/// 司令塔の窓口（Controller が持つ）
pub struct PluginHub {
    core: Mutex<Core>,
    emit: OnceLock<Box<dyn Fn(HubOut) + Send + Sync>>,
}

impl PluginHub {
    /// 本物の子で始める。司令塔のスレッドを1つ立てる
    pub fn start(db: Arc<Db>, cmd: Sender<Command>) -> Arc<Self> {
        let (tx, rx) = crossbeam_channel::unbounded::<PlugMsg>();
        let exec = RealExec::new(tx, cmd);
        let hub = Arc::new(Self { core: Mutex::new(Core::new(db, Box::new(exec))), emit: OnceLock::new() });
        let weak = Arc::downgrade(&hub);
        std::thread::Builder::new()
            .name("pl-plugins".into())
            .spawn(move || run_hub(weak, rx))
            .expect("spawn plugin hub thread");
        hub
    }

    /// 画面へ出す先（1回だけ）
    pub fn set_emit(&self, f: Box<dyn Fn(HubOut) + Send + Sync>) {
        let _ = self.emit.set(f);
    }

    /// 鍵の中で `f` をし、鍵を外してから画面へ出す
    pub fn with<R>(&self, f: impl FnOnce(&mut Core) -> R) -> R {
        let (r, out) = {
            let mut c = self.core.lock().unwrap_or_else(|p| p.into_inner());
            let r = f(&mut c);
            (r, c.drain())
        };
        if let Some(e) = self.emit.get() {
            for o in out {
                e(o);
            }
        }
        r
    }

    pub fn view(&self) -> PluginsView {
        self.core.lock().unwrap_or_else(|p| p.into_inner()).view()
    }

    /// アプリを終える：子を保存して止め、保存が終わるまで最大で `limit` 待つ
    pub fn shutdown(&self, limit: Duration) {
        self.with(|c| c.shutdown());
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if self.core.lock().map(|c| c.stopping() == 0).unwrap_or(true) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        tracing::warn!("plugins: some plugin hosts did not finish saving before exit");
    }
}

fn run_hub(hub: std::sync::Weak<PluginHub>, rx: Receiver<PlugMsg>) {
    let mut last_tick = Instant::now();
    loop {
        let msg = rx.recv_timeout(Duration::from_millis(200));
        let Some(h) = hub.upgrade() else { break };
        let now = Instant::now();
        match msg {
            Ok(m) => h.with(|c| c.on_msg(m, now)),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
        if now.saturating_duration_since(last_tick) >= Duration::from_millis(200) {
            last_tick = now;
            h.with(|c| c.tick(now));
        }
    }
}

#[cfg(test)]
mod tests;
