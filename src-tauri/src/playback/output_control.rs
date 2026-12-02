//! 出力先の操作（v3.8.0。仕様「同時再生と配信モード」2章・4.4・6章・7章・13.5）。
//!
//! 画面・ホットキー・トレイの出力先の操作は全部ここを通る。設定（`OutputsDoc`）を変えたら、
//! 音声スレッドへ枠の設定と音量を送り、DB の `outputs` に書き、画面へ全部を送る（`pl://outputs`）。
//! 出力ごとの音量つまみだけは、動かしている間は保存しない（離したとき `output_commit_volume`）。
//!
//! v3.16.0：枠の設定は、仮想ケーブルの両端を開いたままにする役（`audio::cable_hold`）にも同じものを送る。
//! 役が開いたままの流れを新しく開くたびに、その仮想ケーブルの遅れは変わったかもしれないので、画面で測り直しを促す
//! （`cable_flags`）。今の流れの中で測って「この値を入れる」をしたら（`confirm_cable_measured`）、促すのをやめる。

use serde::Serialize;

use super::controller::{Controller, Inner, Notice};
use super::outputs::{self, DeviceRef, Mode, OpError, OutputsDoc, PerMode};
use crate::audio::cable_hold::{HoldState, HoldStates};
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
        let saved = {
            let mut i = self.lock();
            let mut d = i.outputs.clone();
            f(&mut d).map_err(AppError::from)?;
            i.outputs = d;
            if let Some(n) = reset.filter(|n| *n < SLOTS) {
                i.out_rt[n] = OutRuntime::default();
            }
            self.engine.send(Command::SetOutputs(i.outputs.specs()));
            // v3.16.0：仮想ケーブルを開いたままにする役にも同じ枠を送る（オンの枠のデバイスが変わったときだけ開け閉めする）
            self.cables.set_outputs(i.outputs.specs());
            self.apply_gains(&i);
            i.outputs.clone()
        };
        if let Err(e) = outputs::save(&self.db, &saved) {
            tracing::warn!("save outputs: {e}");
        }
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

    /// v3.16.0：仮想ケーブルを開いたままにする役からの、枠ごとの様子
    pub(super) fn on_cable_holds(&self, s: HoldStates) {
        {
            let mut i = self.lock();
            if i.cables == s {
                return;
            }
            i.cables = s;
            let cables = i.cables;
            forget_released(&cables, &mut i.cable_measured);
        }
        self.publish_outputs();
    }

    /// v3.16.0：遅れを測って「この値を入れる」をした。`(枠, 測った間ずっと同じだった開いたままの流れの番号)`。
    /// 今もその流れのままの枠は、測り直しを促すのをやめる
    pub fn confirm_cable_measured(&self, items: &[(usize, u64)]) {
        let changed = {
            let mut i = self.lock();
            let cables = i.cables;
            confirm_measured(&cables, &mut i.cable_measured, items)
        };
        if changed {
            self.publish_outputs();
        }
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
        self.update_outputs_reset(|d| d.replace_device(slot, device, db::now_ms()), reset)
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

#[cfg(test)]
mod tests {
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
