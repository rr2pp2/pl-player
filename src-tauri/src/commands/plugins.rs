//! プラグイン（VST®3。4段目。docs\プラグイン_仕様.md 2章・4章・5章）の窓口。
//! 全部 playback のプラグインの司令塔（playback\plugin_control.rs）へ渡すだけ。並び・プリセット・一覧を書くのは Rust だけで、
//! 変わるたびに `pl://plugins` で全部を送る。足す・探すは待たない（結果は見た目と知らせで返す）

use std::time::Instant;

use tauri::{State, Window};

use super::AppState;
use crate::error::AppResult;
use crate::playback::plugin_control::PluginsView;
use crate::plugins::store::CatalogDoc;

#[tauri::command]
pub async fn plugins_get(state: State<'_, AppState>) -> AppResult<PluginsView> {
    Ok(state.controller.plugins.view())
}

/// 見つかったプラグインの一覧（最後に探した結果。2.3）
#[tauri::command]
pub async fn plugin_catalog(state: State<'_, AppState>) -> AppResult<CatalogDoc> {
    Ok(state.controller.plugins.with(|p| p.catalog()))
}

#[tauri::command]
pub async fn plugin_add(state: State<'_, AppState>, slot: usize, cid: String, path: String) -> AppResult<()> {
    state.controller.plugins.with(|p| p.add(slot, &cid, &path, Instant::now()))
}

#[tauri::command]
pub async fn plugin_remove(state: State<'_, AppState>, slot: usize, index: usize) -> AppResult<()> {
    state.controller.plugins.with(|p| p.remove(slot, index))
}

#[tauri::command]
pub async fn plugin_move(state: State<'_, AppState>, slot: usize, from: usize, to: usize) -> AppResult<()> {
    state.controller.plugins.with(|p| p.move_item(slot, from, to))
}

#[tauri::command]
pub async fn plugin_set_bypass(state: State<'_, AppState>, slot: usize, index: usize, on: bool) -> AppResult<()> {
    state.controller.plugins.with(|p| p.set_bypass(slot, index, on))
}

#[tauri::command]
pub async fn plugin_set_strong_reset(state: State<'_, AppState>, slot: usize, index: usize, on: bool) -> AppResult<()> {
    state.controller.plugins.with(|p| p.set_strong_reset(slot, index, on))
}

/// プラグインの画面を開く（2.6）。題に出力の名前を付ける（無ければ「出力<番号>」）。
/// 呼んだ窓（本体の窓）のハンドルを子に渡し、子は新しく開く窓を本体の窓のある画面の、本体の窓の真ん中に置く（4段目のあとの直し）
#[tauri::command]
pub async fn plugin_open_editor(window: Window, state: State<'_, AppState>, slot: usize, index: usize) -> AppResult<()> {
    let near = window.hwnd().map(|h| h.0 as usize as u64).unwrap_or(0);
    let v = state.controller.outputs_view();
    let name = v
        .slots
        .get(slot)
        .and_then(|s| s.as_ref())
        .and_then(|s| s.device_name.clone().filter(|n| !n.is_empty()).or_else(|| Some(s.saved_name.clone()).filter(|n| !n.is_empty())))
        .unwrap_or_else(|| format!("出力{}", slot + 1));
    state.controller.plugins.with(|p| p.open_editor(slot, index, &name, near))
}

/// 読み直す（3.9）
#[tauri::command]
pub async fn plugin_reload(state: State<'_, AppState>, slot: usize) -> AppResult<()> {
    state.controller.plugins.with(|p| p.reload(slot, Instant::now()))
}

/// 新しい場所から読む（5.4・A38。押したときだけ）
#[tauri::command]
pub async fn plugin_relocate(state: State<'_, AppState>, slot: usize, index: usize) -> AppResult<()> {
    state.controller.plugins.with(|p| p.relocate(slot, index, Instant::now()))
}

/// 初めて足すときの断りを見た（2.4。zip には入れない）
#[tauri::command]
pub async fn plugin_notice_seen(state: State<'_, AppState>) -> AppResult<()> {
    state.controller.plugins.with(|p| p.set_notice_seen());
    Ok(())
}

#[tauri::command]
pub async fn plugin_scan_start(state: State<'_, AppState>) -> AppResult<()> {
    state.controller.plugins.with(|p| p.scan_start())
}

#[tauri::command]
pub async fn plugin_scan_cancel(state: State<'_, AppState>) -> AppResult<()> {
    state.controller.plugins.with(|p| p.scan_cancel());
    Ok(())
}

/// 探すフォルダを足す：Rust がフォルダを選ぶ画面を出す（2.3）。選ばなければ false
#[tauri::command]
pub async fn plugin_folder_add(window: Window, state: State<'_, AppState>) -> AppResult<bool> {
    let picked = super::file_dialog(&window).set_title("プラグインを探すフォルダを選ぶ").blocking_pick_folder();
    let Some(folder) = picked.and_then(|f| f.into_path().ok()) else {
        return Ok(false);
    };
    let path = folder.to_string_lossy().into_owned();
    state.controller.plugins.with(|p| p.folder_add(&path))?;
    Ok(true)
}

#[tauri::command]
pub async fn plugin_folder_remove(state: State<'_, AppState>, path: String) -> AppResult<()> {
    state.controller.plugins.with(|p| p.folder_remove(&path));
    Ok(())
}

/// 並びを保存する（2.5）。同じ名前があれば `overwrite` のときだけ上書き（画面が先に確かめる）
#[tauri::command]
pub async fn plugin_preset_save(state: State<'_, AppState>, slot: usize, name: String, overwrite: bool) -> AppResult<()> {
    state.controller.plugins.with(|p| p.preset_save(slot, &name, overwrite))
}

#[tauri::command]
pub async fn plugin_preset_load(state: State<'_, AppState>, slot: usize, name: String) -> AppResult<()> {
    state.controller.plugins.with(|p| p.preset_load(slot, &name, Instant::now()))
}

#[tauri::command]
pub async fn plugin_preset_delete(state: State<'_, AppState>, name: String) -> AppResult<()> {
    state.controller.plugins.with(|p| p.preset_delete(&name))
}

/// 第三者の表記（VST 3 SDK・vst3・com-scrape-types の著作権表記と MIT の全文。プラグインの仕様 6章）。
/// exe に埋め込む（インストーラーで入れた人・exe 1本だけを持つ人の手元にも表記がある）
const THIRD_PARTY_NOTICES: &str = include_str!("../../../THIRD-PARTY-NOTICES.md");

#[tauri::command]
pub async fn plugin_notices() -> AppResult<String> {
    Ok(THIRD_PARTY_NOTICES.to_string())
}
