//! 画面との窓口。薄く保ち、判断を持たない（判断は playback / library / settings が持つ）。

pub mod avatars;
pub mod devices;
pub mod icons;
pub mod latency;
pub mod library;
pub mod lyrics;
pub mod metadata;
pub mod outputs;
pub mod playback;
pub mod playlist;
pub mod plugins;
pub mod queue;
pub mod settings;
pub mod skins;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::db::Db;
use crate::playback::plugin_control::PluginsView;
use crate::playback::{Controller, Notice, OutputsView, PlaybackListener, Snapshot};
use crate::settings::store::AppSettings;

/// 画面へ送る通知の名前（src/ipc/events.ts と同じ）
pub mod ev {
    pub const PLAYBACK: &str = "pl://playback";
    pub const POSITION: &str = "pl://position";
    pub const QUEUE: &str = "pl://queue";
    pub const NOTICE: &str = "pl://notice";
    pub const DEVICES: &str = "pl://devices";
    pub const LIBRARY: &str = "pl://library";
    pub const PLAYLISTS: &str = "pl://playlists";
    pub const IMPORT_PROGRESS: &str = "pl://import-progress";
    pub const IMPORT_DONE: &str = "pl://import-done";
    pub const HOTKEYS: &str = "pl://hotkeys";
    pub const SETTINGS: &str = "pl://settings";
    pub const UI_COMMAND: &str = "pl://ui-command";
    /// v3.1.0：歌詞をネットから取る（一括）の進み具合と終わり
    pub const LYRICS_FETCH_PROGRESS: &str = "pl://lyrics-fetch-progress";
    pub const LYRICS_FETCH_DONE: &str = "pl://lyrics-fetch-done";
    /// v3.2.0：着せ替えの状態（適用・既定に戻す・セーフモード）
    pub const SKIN: &str = "pl://skin";
    /// v3.5.0：古い文字コードのタグの読み直しの進み具合と終わり
    pub const LEGACY_REREAD_PROGRESS: &str = "pl://legacy-reread-progress";
    pub const LEGACY_REREAD_DONE: &str = "pl://legacy-reread-done";
    /// v3.8.0：出力先の設定・状態・表示のモード（変わるたびに全部）
    pub const OUTPUTS: &str = "pl://outputs";
    /// 4段目：プラグインの並び・状態・探す進み具合（変わるたびに全部。プラグインの仕様 2章）
    pub const PLUGINS: &str = "pl://plugins";
}

pub struct Paths {
    pub data_dir: PathBuf,
    pub thumbs_dir: PathBuf,
    pub art_dir: PathBuf,
    pub bg_dir: PathBuf,
}

pub struct AppState {
    pub db: Arc<Db>,
    pub controller: Arc<Controller>,
    pub paths: Paths,
    pub settings: Mutex<AppSettings>,
    /// v3.10.0：設定を書く人どうしの鍵。「今の設定を読む → 直す → DB に書く → 写しを置き換える」を一続きにする
    /// （commands::settings::update_and_emit）。読んでから書くまでの間に別の書き込みが入ると、片方の変更（手で選んだ色など）が
    /// 古い値に戻るため。鍵を持っている間は DB に書くだけで、メインのスレッド・Runtime の鍵・再生の司令塔を待たない。知らせは鍵を外してから
    pub settings_write: Mutex<()>,
    /// v3.10.0：設定の知らせ（`pl://settings`）を送る人どうしの鍵。鍵の中で最新の設定を読み直してから送るので、
    /// 知らせは読んだ順に並び、最後に届く知らせは最後に書いた値になる（commands::settings::emit_latest）。
    /// settings_write とは入れ子にしない（書く鍵を外してから取る）
    pub settings_emit: Mutex<()>,
    /// 取り込みが走っている間は true（二重に走らせない）
    pub importing: Mutex<bool>,
    /// v3.1.0：歌詞をネットから取る処理（同時に1つだけ・やめるボタン・要求の間隔・進み具合）
    pub lyrics_fetch: crate::lyrics::online::Control,
    /// v3.2.0：着せ替えの、起動中だけの状態（セーフモード・確認待ちの取り込み・いま当てているスキン）
    pub skin: Mutex<crate::skins::runtime::Runtime>,
    /// v3.5.0：古い文字コードのタグの読み直し（同時に1つだけ・取り込みとは同時に走らせない・やめるボタン・進み具合）
    pub legacy_reread: crate::library::legacy_reread::Control,
    /// v3.8.0：メーターの送り役（同時に1つだけ）
    pub meter: outputs::MeterControl,
    /// v3.8.0：遅れを測る（同時に1つだけ・やめる）
    pub latency: latency::LatencyControl,
}

impl AppState {
    pub fn settings(&self) -> AppSettings {
        self.settings.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// 再生の司令塔からの知らせを、画面へ流す
pub struct UiEmitter(pub AppHandle);

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PositionPayload {
    position_ms: u64,
    duration_ms: u64,
}

impl PlaybackListener for UiEmitter {
    fn on_snapshot(&self, s: &Snapshot) {
        let _ = self.0.emit(ev::PLAYBACK, s);
    }
    fn on_position(&self, position_ms: u64, duration_ms: u64) {
        let _ = self.0.emit(ev::POSITION, PositionPayload { position_ms, duration_ms });
    }
    fn on_queue_changed(&self) {
        let _ = self.0.emit(ev::QUEUE, ());
    }
    fn on_notice(&self, n: &Notice) {
        let _ = self.0.emit(ev::NOTICE, n);
    }
    fn on_devices_changed(&self) {
        let _ = self.0.emit(ev::DEVICES, ());
    }
    fn on_outputs(&self, v: &OutputsView) {
        let _ = self.0.emit(ev::OUTPUTS, v);
    }
    fn on_plugins(&self, v: &PluginsView) {
        let _ = self.0.emit(ev::PLUGINS, v);
    }
}

/// 選ぶ窓（ファイル・フォルダ・保存先）を作る。窓口を呼んだ窓（本体の窓）を持ち主にする（4段目のあとの直し）。
/// 持ち主が無いと、本体を最大化しているとき選ぶ窓が本体の後ろに開いて見えなかった。持ち主があると選ぶ窓は本体の前に出て、
/// 出ている間は本体の窓を押せない（Windows の IFileDialog::Show の作法）。tauri-plugin-dialog が画面（JS）から開くときと同じ形
/// （プラグインの `open` の窓口も、呼んだ窓を `set_parent` に渡している）。選ぶ窓はどれもここを通す（テストがソースを見る）
pub fn file_dialog(window: &tauri::Window) -> tauri_plugin_dialog::FileDialogBuilder<tauri::Wry> {
    use tauri_plugin_dialog::DialogExt;
    window.dialog().file().set_parent(window)
}

pub fn notice_error(app: &AppHandle, e: &crate::error::AppError) {
    let _ = app.emit(ev::NOTICE, Notice::error(e));
}

#[cfg(test)]
mod tests {
    /// 4段目のあとの直し：選ぶ窓（ファイル・フォルダ・保存先）は、どれも本体の窓を持ち主にする `file_dialog` を通す。
    /// 直に `.dialog().file()` を作ると持ち主が無く、本体を最大化していると後ろに開いて見えない
    #[test]
    fn every_file_dialog_has_the_main_window_as_its_owner() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src").join("commands");
        let mut opened = 0;
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "rs")).collect();
        files.sort();
        for p in &files {
            let all = std::fs::read_to_string(p).unwrap();
            // テストの中の文字列は数えない
            let src = all.split("#[cfg(test)]").next().unwrap();
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            let picks = ["blocking_pick_file()", "blocking_pick_files()", "blocking_pick_folder()", "blocking_save_file()"].iter().map(|k| src.matches(k).count()).sum::<usize>();
            let helper = src.matches("super::file_dialog(&window)").count();
            assert_eq!(picks, helper, "{name}: every picker goes through file_dialog");
            opened += helper;
            if name == "mod.rs" {
                assert_eq!(src.matches(".dialog()").count(), 1, "only file_dialog makes a dialog");
                assert!(src.contains("window.dialog().file().set_parent(window)"));
            } else {
                assert!(!src.contains(".dialog()"), "{name}: make dialogs with file_dialog");
            }
        }
        // 曲・フォルダの取り込み・画像（アルバムアート・背景）・立ち絵・アイコン・スキン（取り込み・書き出し）・設定（書き出し・読み込み）・プラグインを探すフォルダ
        assert_eq!(opened, 10);
    }
}
