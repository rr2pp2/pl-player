//! 出力先の操作（v3.8.0。仕様「同時再生と配信モード」2章・4.4・6章・7章・13.5）。
//!
//! 画面・ホットキー・トレイの出力先の操作は全部ここを通る。設定（`OutputsDoc`）を変えたら、
//! 音声スレッドへ枠の設定と音量を送り、DB の `outputs` に書き、画面へ全部を送る（`pl://outputs`）。
//! 出力ごとの音量つまみだけは、動かしている間は保存しない（離したとき `output_commit_volume`）。
//!
//! v3.16.0：枠の設定は、仮想ケーブルの両端を開いたままにする役（`audio::cable_hold`）にも同じものを送る。
//! 役が開いたままの流れを新しく開くたびに、その仮想ケーブルの遅れは変わったかもしれないので、画面で測り直しを促す
//! （`cable_flags`）。今の流れの中で測って「この値を入れる」をしたら（`confirm_cable_measured`）、促すのをやめる。
//!
//! v3.16.1：役の知らせは番号つき（`HoldReport`）で、古い知らせは捨てる（`accept_report`）。遅れを測る前と「この値を入れる」の前に、
//! 役が知らせを全部さばき終えるのを上限つきで待つ（`settle_cable_holds`）。「この値を入れる」のあと、入れた枠のうち
//! まだ促しの残る仮想ケーブルの枠を返す（`still_stale`。画面がそのことを添える）。

use serde::Serialize;

use std::time::Duration;

use super::controller::{Controller, Inner, Notice};
use super::outputs::{self, DeviceRef, Mode, OpError, OutputsDoc, PerMode};
use crate::audio::cable_hold::{wait_settled, HoldReport, HoldState, HoldStates};
use crate::audio::{Command, OutputBank, OutputStatus, UnavailableReason, SLOTS};
use crate::db;
use crate::error::{AppError, AppResult};

/// 枠ごとの、音声スレッドが知らせた今の状態
#[derive(Debug, Clone, Default)]
pub struct OutRuntime {
    pub status: Option<OutputStatus>,
    pub reason: Option<UnavailableReason>,
    /// 実際のデバイスの名前（既定のデバイスなら、今の既定のデバイスの名前）
    pub name: Option<String>,
    pub resolved_id: Option<String>,
    pub kind: Option<&'static str>,
}

/// 画面へ送る出力先の全部（`pl://outputs` と `outputs_get`）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputsView {
    /// 表示のモード（normal / detail）
    pub mode: Mode,
    /// 今のモードの全体の音量
    pub master: f32,
    pub masters: PerMode,
    pub muted: bool,
    /// 枠3つ（空の枠は null）
    pub slots: Vec<Option<SlotView>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotView {
    pub slot: usize,
    /// null なら既定のデバイス（Windows に従う）
    pub device_id: Option<String>,
    /// 保存してある名前（切断中の行に出す。3.7.0 から引き継いだ行は空＝「前に使っていたデバイス」）
    pub saved_name: String,
    /// 実際のデバイスの名前（開けた・一覧で見つかったとき。既定のデバイスなら今の既定の名前）
    pub device_name: Option<String>,
    pub on: bool,
    pub delay_ms: u32,
    /// 選び直したアイコン（null なら自動）
    pub icon: Option<String>,
    /// 自動のアイコン（Windows が教える機器の種類から。分からなければ speaker）
    pub auto_icon: &'static str,
    /// 今のモードの出力ごとの音量
    pub volume: f32,
    pub volumes: PerMode,
    /// 全体の音量に従う（詳細でだけ効く。通常ではいつも従う）
    pub follow_master: bool,
    /// off / ok / disconnected / unavailable / duplicate（6.4）
    pub status: OutputStatus,
    /// 開けませんの理由：format / busy / other
    pub reason: Option<UnavailableReason>,
    /// v3.16.0：仮想ケーブルで、PL Player が入口と出口の両方を開いたままにしている
    pub cable_held: bool,
    /// v3.16.0：開いたままの流れを開いてから、遅れを測って「この値を入れる」をしていない（入っている遅らせ量が外れているかもしれない）
    pub cable_stale: bool,
}

/// 遅れを測るときに見る、枠1つの今の様子（v3.8.0）
#[derive(Debug, Clone)]
pub struct MeasureSlot {
    pub slot: usize,
    /// 設定のデバイス（null は既定のデバイス）。入れるときに、測ったときと同じかを確かめる
    pub device_id: Option<String>,
    /// 開くデバイス（既定のデバイスの枠なら、今の既定のデバイス。分からなければ設定のまま）
    pub resolved_id: Option<String>,
    /// 実際のデバイスの名前（無ければ保存してある名前。録る所を名前から選ぶのに使う）
    pub name: String,
    pub status: OutputStatus,
    pub delay_ms: u32,
    /// v3.16.0：仮想ケーブルを開いたままにしているなら、その流れの番号（測る前後で比べ、「この値を入れる」で確かめた印にする）
    pub hold_epoch: Option<u64>,
}

/// v3.16.0：枠の仮想ケーブルの印（開いたままにしているか, 測り直しを促すか）。オフの枠・仮想ケーブルでない枠・
/// 両端を開けていない枠は、どちらも false（開けなかったときはログに残すだけで、促さない）
pub fn cable_flags(on: bool, hold: Option<HoldState>, measured: &[u64]) -> (bool, bool) {
    let held = on && hold.is_some_and(|h| h.held);
    let stale = held && hold.is_some_and(|h| !measured.contains(&h.epoch));
    (held, stale)
}

/// v3.16.0：「この値を入れる」で入れた枠のうち、測ったときと今とで開いたままの流れが同じ枠の流れに、確かめた印を付ける。
/// 印は流れの番号で持つ（枠を入れ替えても、同じ流れなら印は残る。検査1回目の3）。今の流れに無い番号（手放した流れ）は捨てる。
/// 印が変わったなら true
pub fn confirm_measured(cables: &HoldStates, measured: &mut Vec<u64>, items: &[(usize, u64)]) -> bool {
    let before = measured.clone();
    for (slot, epoch) in items {
        let Some(h) = cables.get(*slot).copied().flatten() else { continue };
        if h.held && h.epoch == *epoch && !measured.contains(epoch) {
            measured.push(*epoch);
        }
    }
    forget_released(cables, measured);
    *measured != before
}

/// v3.16.0：今の流れに無い番号（手放した流れ。番号は二度と使わない）を印から捨てる
pub fn forget_released(cables: &HoldStates, measured: &mut Vec<u64>) {
    measured.retain(|e| cables.iter().flatten().any(|h| h.epoch == *e));
}

/// v3.16.1：役の知らせを受ける。もう受けた番号より古い（同じ）知らせは捨てる（`settle` の返事を先に受けたあとで、
/// 通知を受けるスレッドに溜まっていた古い知らせが届くことがあるため）。新しい知らせなら番号を進め、様子が変わったら
/// 手放した流れの印を捨てて true（画面へ送り直す）
pub fn accept_report(seq: &mut u64, cables: &mut HoldStates, measured: &mut Vec<u64>, r: HoldReport) -> bool {
    if r.seq <= *seq {
        return false;
    }
    *seq = r.seq;
    if *cables == r.states {
        return false;
    }
    *cables = r.states;
    forget_released(cables, measured);
    true
}

/// v3.16.1（B1）：`slots` のうち、今も測り直しを促す（開いたままの仮想ケーブルで、今の流れで測って入れていない）枠。
/// `on` は枠ごとのオン（空の枠は false）。範囲の外の枠は無視する
pub fn still_stale(on: &[bool; SLOTS], cables: &HoldStates, measured: &[u64], slots: &[usize]) -> Vec<usize> {
    slots.iter().copied().filter(|n| *n < SLOTS && cable_flags(on[*n], cables[*n], measured).1).collect()
}

fn view_of(i: &Inner) -> OutputsView {
    let slots = (0..SLOTS)
        .map(|n| {
            let s = i.outputs.slot(n)?;
            let rt = &i.out_rt[n];
            let status = if !s.on {
                OutputStatus::Off
            } else {
                rt.status.filter(|st| *st != OutputStatus::Off).unwrap_or(OutputStatus::Ok)
            };
            let (cable_held, cable_stale) = cable_flags(s.on, i.cables[n], &i.cable_measured);
            Some(SlotView {
                slot: n,
                device_id: s.device.id.clone(),
                saved_name: s.device.name.clone(),
                device_name: rt.name.clone(),
                on: s.on,
                delay_ms: s.delay_ms,
                icon: s.icon.clone(),
                auto_icon: rt.kind.unwrap_or("speaker"),
                volume: s.volume.get(i.mode),
                volumes: s.volume,
                follow_master: s.follow_master,
                status,
                reason: if status == OutputStatus::Unavailable { rt.reason } else { None },
                cable_held,
                cable_stale,
            })
        })
        .collect();
    OutputsView { mode: i.mode, master: i.outputs.master.get(i.mode), masters: i.outputs.master, muted: i.muted, slots }
}

impl Controller {
    /// 枠ごとの実際に掛ける倍率を音声スレッドへ（ロックを持ったまま呼ぶ）
    pub(super) fn apply_gains(&self, i: &Inner) {
        for (n, g) in i.outputs.gains(i.mode, i.muted).iter().enumerate() {
            self.engine.set_output_gain(n, *g);
        }
    }

    pub fn outputs_view(&self) -> OutputsView {
        view_of(&self.lock())
    }

    pub(super) fn publish_outputs(&self) {
        let v = self.outputs_view();
        self.each(|l| l.on_outputs(&v));
    }

    pub fn save_outputs(&self) {
        let d = self.lock().outputs.clone();
        if let Err(e) = outputs::save(&self.db, &d) {
            tracing::warn!("save outputs: {e}");
        }
    }

    /// メーター（13.5 の13）
    pub fn meter_bank(&self) -> std::sync::Arc<OutputBank> {
        self.engine.bank()
    }

    pub fn mode(&self) -> Mode {
        self.lock().mode
    }

    /// 出力先の設定を変える：音声スレッドへ送り、保存し、画面へ送る
    pub(super) fn update_outputs(&self, f: impl FnOnce(&mut OutputsDoc) -> Result<(), OpError>) -> AppResult<()> {
        self.update_outputs_reset(f, None)
    }

    /// `reset` の枠の、音声スレッドが知らせた状態も消す（外した・差し替えた）。消すのは音声スレッドへ送る前・同じロックの中
    /// （送ったあとに消すと、先に届いた新しい状態まで消しうる）
    fn update_outputs_reset(
        &self,
        f: impl FnOnce(&mut OutputsDoc) -> Result<(), OpError>,
        reset: Option<usize>,
    ) -> AppResult<()> {
        self.update_outputs_reset_copy(|d| f(d).map(|_| None), reset)
    }

    /// `update_outputs_reset` に、プラグインの並びの写し（差し替え。プラグインの仕様 5.2）を足したもの。`f` が返す
    /// (前のデバイスの鍵, 新しいデバイスの鍵) の並びを写してから、子を立て直す。`f` が断ったら何も写さない（4段目の直し：
    /// 写すのを先にすると、差し替えが断られても写した並びと状態の行が新しい鍵に残った）
    fn update_outputs_reset_copy(
        &self,
        f: impl FnOnce(&mut OutputsDoc) -> Result<Option<(String, String)>, OpError>,
        reset: Option<usize>,
    ) -> AppResult<()> {
        let (saved, copy) = {
            let mut i = self.lock();
            let mut d = i.outputs.clone();
            let copy = f(&mut d).map_err(AppError::from)?;
            i.outputs = d;
            if let Some(n) = reset.filter(|n| *n < SLOTS) {
                i.out_rt[n] = OutRuntime::default();
            }
            self.engine.send(Command::SetOutputs(i.outputs.specs()));
            // v3.16.0：仮想ケーブルを開いたままにする役にも同じ枠を送る（オンの枠のデバイスが変わったときだけ開け閉めする）
            self.cables.set_outputs(i.outputs.specs());
            self.apply_gains(&i);
            (i.outputs.clone(), copy)
        };
        if let Err(e) = outputs::save(&self.db, &saved) {
            tracing::warn!("save outputs: {e}");
        }
        // 4段目：並びはデバイスごと。外した・足した・差し替えた枠の子を止める・立てる（プラグインの仕様 5.2）。
        // 差し替えの写しは同じ鍵の中でする（写す前に別の呼び出しが新しい鍵の枠を空の並びで決めてしまわないように）
        let keys = super::controller::plugin_keys(&saved);
        self.plugins.with(|p| {
            if let Some((old, new)) = &copy {
                p.device_replaced(old, new);
            }
            p.set_outputs(keys, std::time::Instant::now())
        });
        self.publish();
        self.publish_outputs();
        Ok(())
    }

    /// 音声スレッドからの、枠の状態の知らせ
    pub(super) fn on_output_status(
        &self,
        slot: usize,
        status: OutputStatus,
        reason: Option<UnavailableReason>,
        name: Option<String>,
        resolved_id: Option<String>,
        kind: Option<&'static str>,
    ) {
        if slot >= SLOTS {
            return;
        }
        let rename = {
            let mut i = self.lock();
            i.out_rt[slot] = OutRuntime { status: Some(status), reason, name: name.clone(), resolved_id: resolved_id.clone(), kind };
            // 名前を覚え直す（切断中の行に出すため。ID で開けたデバイスだけ。既定のデバイスの枠は名前を持たない）
            match (i.outputs.slots.get_mut(slot).and_then(|s| s.as_mut()), name) {
                (Some(s), Some(n)) if s.device.id.is_some() && s.device.id == resolved_id && s.device.name != n => {
                    s.device.name = n;
                    true
                }
                _ => false,
            }
        };
        if rename {
            self.save_outputs();
        }
        if slot == 0 {
            self.publish();
        }
        self.publish_outputs();
    }

    /// 出力先を足す（6.3）。足した直後はオフ。前に覚えていれば、その設定を戻す
    pub fn output_add(&self, device: DeviceRef) -> AppResult<usize> {
        let mut at = 0;
        self.update_outputs(|d| {
            at = d.add(device)?;
            Ok(())
        })?;
        Ok(at)
    }

    /// 外す（確認なしですぐ。設定は覚える）
    pub fn output_remove(&self, slot: usize) -> AppResult<()> {
        self.update_outputs_reset(|d| d.remove(slot, db::now_ms()), Some(slot))
    }

    /// オン/オフ（2.4：出力ごとのミュートと同じもの。オフはデバイスを手放す）
    pub fn output_set_on(&self, slot: usize, on: bool) -> AppResult<()> {
        self.update_outputs(|d| {
            d.slot_mut(slot)?.on = on;
            Ok(())
        })
    }

    /// ショートカット「出力 n のオン/オフ」（7章）：空の枠・切断中の枠は何もしない。
    /// 開けません・重複の枠は切り替える（オンにしても鳴らない。13.5 の7）
    pub fn toggle_output(&self, slot: usize) {
        let cur = {
            let i = self.lock();
            let disconnected = i.out_rt.get(slot).and_then(|r| r.status) == Some(OutputStatus::Disconnected);
            match i.outputs.slot(slot) {
                Some(s) if !(s.on && disconnected) => Some(s.on),
                _ => None,
            }
        };
        if let Some(on) = cur {
            let _ = self.output_set_on(slot, !on);
        }
    }

    /// 出力ごとの音量（今のモードの組）。動かしている間は保存しない。ミュートは外さない（13.5 の9）
    pub fn output_set_volume(&self, slot: usize, v: f32) -> AppResult<()> {
        if !v.is_finite() {
            return Err(OpError::BadValue.into());
        }
        {
            let mut i = self.lock();
            let mode = i.mode;
            i.outputs.slot_mut(slot).map_err(AppError::from)?.volume.set(mode, v.clamp(0.0, 1.0));
            self.apply_gains(&i);
        }
        self.publish_outputs();
        Ok(())
    }

    /// つまみを離した：保存する
    pub fn output_commit_volume(&self) {
        self.save_outputs();
    }

    /// 全体の音量のつまみを離した（3.7.0 の playback_commit_volume）：状態と出力先の設定（全体の音量2組）を保存
    pub fn commit_volume(&self) {
        self.save_state();
        self.save_outputs();
    }

    /// 遅らせ量（0〜1000ms）。音声スレッドが約150ms 後にその出力だけ入り直す
    pub fn output_set_delay(&self, slot: usize, ms: u32) -> AppResult<()> {
        self.update_outputs(|d| d.set_delay(slot, ms))
    }

    /// 遅れを測った結果をまとめて入れる（v3.8.0）。`(枠, 測ったときのデバイスの設定, 遅らせ量)`。
    /// 測ってから入れるまでに、その枠のデバイスが差し替えられた・外された枠には入れない（別の機器の値になるため）。
    /// 入れた枠を返す。1つも入らなければ何も送らない
    pub fn output_set_delays(&self, items: &[(usize, Option<String>, u32)]) -> AppResult<Vec<usize>> {
        // 1つも入らないなら、音声スレッドへ送り直さない（試しに当てて確かめる）
        let would = self.lock().outputs.clone().apply_measured_delays(items).map_err(AppError::from)?;
        if would.is_empty() {
            return Ok(vec![]);
        }
        let mut applied = vec![];
        self.update_outputs(|d| {
            applied = d.apply_measured_delays(items)?;
            Ok(())
        })?;
        Ok(applied)
    }

    /// 遅れを測るときに見る、枠ごとの今の様子（v3.8.0）。状態の決め方は画面へ送るもの（`view_of`）と同じ
    pub fn measure_slots(&self) -> Vec<MeasureSlot> {
        let i = self.lock();
        let v = view_of(&i);
        v.slots
            .into_iter()
            .flatten()
            .map(|s| {
                let rt = &i.out_rt[s.slot];
                MeasureSlot {
                    slot: s.slot,
                    resolved_id: rt.resolved_id.clone().or_else(|| s.device_id.clone()),
                    device_id: s.device_id,
                    name: s.device_name.filter(|n| !n.is_empty()).unwrap_or(s.saved_name),
                    status: s.status,
                    delay_ms: s.delay_ms,
                    hold_epoch: i.cables[s.slot].filter(|h| s.cable_held && h.held).map(|h| h.epoch),
                }
            })
            .collect()
    }

    /// v3.16.0：仮想ケーブルを開いたままにする役からの、枠ごとの様子（v3.16.1：番号つき。古い知らせは捨てる）
    pub(super) fn on_cable_holds(&self, r: HoldReport) {
        let changed = {
            let mut i = self.lock();
            let i = &mut *i;
            accept_report(&mut i.cables_seq, &mut i.cables, &mut i.cable_measured, r)
        };
        if changed {
            self.publish_outputs();
        }
    }

    /// v3.16.1（B2）：仮想ケーブルを開いたままにする役が、ここまでの知らせ（起動時の設定・出力先の変更・デバイスの知らせ）を
    /// 全部さばき終えるのを待ち、その様子を取り込む。待つのは `limit` まで。`stop` が true を返したらやめる。
    /// さばき終えた様子を取り込めたら true。上限を過ぎた・やめた・役が無いときは false（今わかっている様子のまま進める）。
    /// 待つ間は司令塔の鍵を持たない
    pub fn settle_cable_holds(&self, limit: Duration, stop: &dyn Fn() -> bool) -> bool {
        let rx = self.cables.settle();
        match wait_settled(&rx, limit, stop) {
            Some(r) => {
                self.on_cable_holds(r);
                true
            }
            None => false,
        }
    }

    /// v3.16.0：遅れを測って「この値を入れる」をした。`items` は `(枠, 測った間ずっと同じだった開いたままの流れの番号)`。
    /// 今もその流れのままの枠は、測り直しを促すのをやめる。
    /// v3.16.1（B1）：`applied`（値を入れた枠）のうち、それでも促しが残る枠を返す（測ったあとに開き直された・
    /// 測ったときはまだ開いていなかった仮想ケーブル。画面がそのことを添える）
    pub fn confirm_cable_measured(&self, items: &[(usize, u64)], applied: &[usize]) -> Vec<usize> {
        let (changed, stale) = {
            let mut i = self.lock();
            let cables = i.cables;
            let changed = confirm_measured(&cables, &mut i.cable_measured, items);
            let on: [bool; SLOTS] = std::array::from_fn(|n| i.outputs.slot(n).is_some_and(|s| s.on));
            (changed, still_stale(&on, &cables, &i.cable_measured, applied))
        };
        if changed {
            self.publish_outputs();
        }
        stale
    }

    /// 曲を流しているか（遅れを測るのは、流していないときだけ。2.3 ）
    pub fn is_playing(&self) -> bool {
        self.lock().status == super::controller::Status::Playing
    }

    /// 全体の音量に従う（詳細でだけ効く）
    pub fn output_set_follow(&self, slot: usize, follow: bool) -> AppResult<()> {
        self.update_outputs(|d| {
            d.slot_mut(slot)?.follow_master = follow;
            Ok(())
        })
    }

    /// アイコンの選び直し（null で自動に戻す）
    pub fn output_set_icon(&self, slot: usize, icon: Option<String>) -> AppResult<()> {
        self.update_outputs(|d| d.set_icon(slot, icon))
    }

    /// デバイスの差し替え（6.2）。前のデバイスの設定は覚える
    pub fn output_set_device(&self, slot: usize, device: DeviceRef) -> AppResult<()> {
        // 同じデバイスを選び直しただけなら、音声スレッドは何も知らせ直さないので、枠の状態も消さない。
        // 実際に差し替えたときは、音声スレッドが必ず知らせ直す（同じ名前の別デバイスでも）
        let changes = self.lock().outputs.changes_device(slot, &device);
        let reset = changes.then_some(slot);
        // 4段目：差し替え先に並びが無ければ、今の行の並びを写す（状態も写す。プラグインの仕様 5.2）。差し替えが通ったときだけ
        self.update_outputs_reset_copy(|d| replace_noting_copy(d, slot, device, db::now_ms()), reset)
    }

    /// 表示のモード（通常／詳細）を変える。音量の組をそのモードのものへ入れ替える（2.4）。
    /// ミュートは外さない。モードは DB の `mode` に保存する（再起動しても同じモードで開く。5章）
    pub fn set_mode(&self, m: Mode) {
        {
            let mut i = self.lock();
            if i.mode == m {
                return;
            }
            i.mode = m;
            i.volume = i.outputs.master.get(m);
            self.apply_gains(&i);
        }
        if let Err(e) = outputs::save_mode(&self.db, m) {
            tracing::warn!("save mode: {e}");
        }
        self.save_state();
        self.publish();
        self.publish_outputs();
    }

    /// ショートカット・グローバルホットキー「詳細表示の切替」（13.5 の11）
    pub fn toggle_detail(&self) {
        let m = self.mode();
        self.set_mode(m.toggled());
    }

    /// 設定の zip から読んだ出力先の設定（13.5 の9）：一時停止して、全部オフで入れる。表示のモードは変えない
    pub fn import_outputs(&self, doc: OutputsDoc) {
        self.pause();
        let r = self.update_outputs(|d| {
            *d = doc;
            d.all_off();
            Ok(())
        });
        if r.is_ok() {
            {
                let mut i = self.lock();
                i.volume = i.outputs.master.get(i.mode);
                i.out_rt = Default::default();
                self.apply_gains(&i);
            }
            self.save_state();
            self.publish();
            self.publish_outputs();
            self.notice(Notice::info("outputs_imported", None, None));
        }
    }
}

/// 枠 `slot` のデバイスを差し替え、通ったら (前の鍵, 新しい鍵) を返す（プラグインの並びを写すため。同じデバイスなら None）
fn replace_noting_copy(d: &mut OutputsDoc, slot: usize, device: DeviceRef, now_ms: i64) -> Result<Option<(String, String)>, OpError> {
    let old = d.slot(slot).map(|s| s.device.key());
    let new = device.key();
    d.replace_device(slot, device, now_ms)?;
    Ok(old.filter(|o| *o != new).map(|o| (o, new)))
}

#[cfg(test)]
mod tests {
    use super::replace_noting_copy;
    use crate::playback::outputs::{DeviceRef, OpError, OutputsDoc};

    fn dev(id: &str) -> DeviceRef {
        DeviceRef { id: Some(id.into()), name: id.into() }
    }

    /// 4段目の直し（検査1回目の5）：差し替えが断られたら、プラグインの並びを写す組を返さない（写すのは通ったときだけ）。
    /// 同じデバイスを選び直しただけでも返さない
    #[test]
    fn the_chain_is_copied_only_when_the_replacement_goes_through() {
        let mut d = OutputsDoc::default();
        d.add(dev("a")).unwrap();
        d.add(dev("b")).unwrap();
        let before = d.clone();
        // 出力2で使っているデバイスへは差し替えられない
        assert_eq!(replace_noting_copy(&mut d, 0, dev("b"), 1), Err(OpError::Duplicate));
        assert_eq!(d, before);
        assert_eq!(replace_noting_copy(&mut d, 0, dev("a"), 1), Ok(None));
        assert_eq!(replace_noting_copy(&mut d, 0, dev("c"), 1), Ok(Some((dev("a").key(), dev("c").key()))));
        assert_eq!(replace_noting_copy(&mut d, 5, dev("d"), 1), Err(OpError::NoSlot));
    }

    use super::*;

    fn held(epoch: u64) -> Option<HoldState> {
        Some(HoldState { held: true, epoch })
    }

    /// v3.16.0：開いたままにしている仮想ケーブルで、今の流れで測って入れていなければ促す。オフ・仮想ケーブルでない・
    /// 片方の端しか開けていない枠は、開いたままとも促すとも出さない
    #[test]
    fn cable_flags_follow_the_hold_and_the_measured_epoch() {
        assert_eq!(cable_flags(true, held(3), &[]), (true, true), "開いてから測っていない");
        assert_eq!(cable_flags(true, held(3), &[3]), (true, false), "今の流れで測って入れた");
        assert_eq!(cable_flags(true, held(4), &[3]), (true, true), "そのあと開き直した");
        assert_eq!(cable_flags(false, held(3), &[]), (false, false), "オフ");
        assert_eq!(cable_flags(true, None, &[]), (false, false), "仮想ケーブルでない");
        assert_eq!(cable_flags(true, Some(HoldState { held: false, epoch: 3 }), &[]), (false, false), "片方しか開けていない");
    }

    /// v3.16.0：「この値を入れる」で確かめた印を付けるのは、測った間の流れと今の流れが同じ枠だけ。
    /// 測ってから開き直した枠・仮想ケーブルでない枠・片方しか開けていない枠には付けない。範囲の外の枠は無視する
    #[test]
    fn confirm_only_the_epoch_that_is_still_held() {
        let cables: HoldStates = [held(5), held(7), Some(HoldState { held: false, epoch: 9 })];
        let mut m: Vec<u64> = vec![];
        assert!(confirm_measured(&cables, &mut m, &[(0, 5), (1, 6), (2, 9), (7, 5)]));
        assert_eq!(m, vec![5]);
        // 同じものをもう一度：変わらない
        assert!(!confirm_measured(&cables, &mut m, &[(0, 5)]));
        // 枠1の今の流れで測った
        assert!(confirm_measured(&cables, &mut m, &[(1, 7)]));
        assert_eq!(m, vec![5, 7]);
        assert_eq!(cable_flags(true, cables[1], &m), (true, false));
        // 仮想ケーブルでない枠
        let none: HoldStates = [None, None, None];
        let mut n: Vec<u64> = vec![];
        assert!(!confirm_measured(&none, &mut n, &[(2, 0)]));
    }

    /// v3.16.1：役の知らせは番号で古いものを捨てる。settle の返事（新しい番号）を先に取り込んだあとで、溜まっていた古い知らせが
    /// 届いても、様子を前に戻さない。同じ番号も捨てる。新しい知らせで手放した流れの印は捨てる
    #[test]
    fn older_reports_do_not_roll_back() {
        let (mut seq, mut cables, mut m): (u64, HoldStates, Vec<u64>) = (0, [None, None, None], vec![]);
        let r1 = HoldReport { seq: 1, states: [None, Some(HoldState { held: false, epoch: 1 }), None] };
        let r2 = HoldReport { seq: 2, states: [None, held(2), None] };
        // 起動直後に測る：settle の返事（r2）が、通知を受けるスレッドの r1 より先に届いた
        assert!(accept_report(&mut seq, &mut cables, &mut m, r2));
        assert!(!accept_report(&mut seq, &mut cables, &mut m, r1), "古い知らせは捨てる");
        assert_eq!((seq, cables), (2, r2.states));
        // 同じもの（通知を受けるスレッドからの r2）
        assert!(!accept_report(&mut seq, &mut cables, &mut m, r2));
        // 印を付けたあと、新しい知らせで開き直した：前の印は捨てる
        assert!(confirm_measured(&cables, &mut m, &[(1, 2)]));
        let r3 = HoldReport { seq: 3, states: [None, held(5), None] };
        assert!(accept_report(&mut seq, &mut cables, &mut m, r3));
        assert!(m.is_empty());
        // 番号は進んだが様子は同じ：送り直さない
        assert!(!accept_report(&mut seq, &mut cables, &mut m, HoldReport { seq: 4, states: r3.states }));
        assert_eq!(seq, 4);
    }

    /// v3.16.1（B1）：入れた枠のうち、今も促しが残る枠。測り終えてから開き直した（印の番号と今の番号が違う）・
    /// 測ったときはまだ開いていなかった（印が付かなかった）仮想ケーブルの枠は残る。印の付いた枠・仮想ケーブルでない枠・
    /// オフの枠・片方しか開けていない枠・入れていない枠・範囲の外の枠は返さない
    #[test]
    fn still_stale_lists_applied_cables_that_keep_the_notice() {
        let on = [true, true, true];
        // 枠0：ヘッドホン。枠1：測ったあと開き直した（測ったのは 4、今は 6）。枠2：印が付いた
        let cables: HoldStates = [None, held(6), held(7)];
        let mut m: Vec<u64> = vec![];
        confirm_measured(&cables, &mut m, &[(1, 4), (2, 7)]);
        assert_eq!(m, vec![7]);
        assert_eq!(still_stale(&on, &cables, &m, &[0, 1, 2]), vec![1]);
        // 入れていない枠は返さない
        assert_eq!(still_stale(&on, &cables, &m, &[0, 2]), Vec::<usize>::new());
        // 起動直後：測ったときは開いていなかった（印の候補が無い）。入れたときには開いていた
        let mut m2: Vec<u64> = vec![];
        confirm_measured(&cables, &mut m2, &[]);
        assert_eq!(still_stale(&on, &cables, &m2, &[0, 1, 2]), vec![1, 2]);
        // オフ・片方しか開けていない・範囲の外
        let half: HoldStates = [None, Some(HoldState { held: false, epoch: 6 }), held(7)];
        assert_eq!(still_stale(&[true, true, false], &half, &[], &[1, 2, 9]), Vec::<usize>::new());
    }

    /// v3.16.0（検査1回目の3）：印は流れの番号で持つので、枠の並びが入れ替わっても（同じ流れなら）促しは出ない。
    /// 手放した流れの番号は捨てる（番号は二度と使わないので誤って消すことはないが、溜めない）
    #[test]
    fn the_mark_follows_the_stream_not_the_slot() {
        let mut m: Vec<u64> = vec![];
        let before: HoldStates = [held(5), None, None];
        assert!(confirm_measured(&before, &mut m, &[(0, 5)]));
        // 枠0の仮想ケーブルと枠1のヘッドホンを入れ替えた（同じ流れが枠1に移る）
        let swapped: HoldStates = [None, held(5), None];
        forget_released(&swapped, &mut m);
        assert_eq!(cable_flags(true, swapped[1], &m), (true, false), "入れ替えても促さない");
        // オフにして手放した：印を捨てる。オンにし直すと新しい番号で促す
        forget_released(&[None, None, None], &mut m);
        assert!(m.is_empty());
        assert_eq!(cable_flags(true, held(6), &m), (true, true));
    }
}
