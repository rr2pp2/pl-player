//! 組み立てだけ（プラグイン登録・状態の注入・起動時の復元）。判断はそれぞれの部品が持つ。

pub mod audio;
pub mod commands;
pub mod db;
pub mod error;
pub mod library;
mod logging;
pub mod lyrics;
pub mod platform;
pub mod playback;
pub mod plugins;
pub mod settings;
pub mod skins;

use std::sync::{Arc, Mutex};

/// テストが書く一時ファイルの置き場所（プロジェクトの中の target\test-tmp。PC の一時フォルダは使わない）
#[cfg(test)]
pub(crate) fn test_tmp() -> std::path::PathBuf {
    let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("test-tmp");
    let _ = std::fs::create_dir_all(&d);
    d
}

use tauri::{Emitter, Manager, RunEvent, WindowEvent};

use commands::{ev, AppState, Paths, UiEmitter};
use platform::windows::{device_watch, hotkeys, smtc, thumbbar, tray};

/// データの置き場所。既定は `%APPDATA%\<識別子>`。
/// 環境変数 `PL_PLAYER_DATA_DIR` があればそちら（動作テストで、PC の既定の場所を汚さないため）。
fn data_dir_override() -> Option<std::path::PathBuf> {
    std::env::var_os("PL_PLAYER_DATA_DIR")
        .map(std::path::PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let data_dir = match data_dir_override() {
        Some(d) => d,
        None => app.path().app_data_dir()?,
    };
    // メインのウィンドウは設定（tauri.conf.json）から作る。置き場所を変えているときは WebView のデータもそこへ
    if let Some(cfg) = app.config().app.windows.iter().find(|w| w.label == "main").cloned() {
        let mut b = tauri::WebviewWindowBuilder::from_config(app, &cfg)?;
        if data_dir_override().is_some() {
            b = b.data_directory(data_dir.join("webview"));
        }
        b.build()?;
    }
    let paths = data_paths(&data_dir);
    // ログを先に始める（v3.14.0：prepare_data_dirs が前の立ち絵を戻したことをログに残すため。ログは logs\ だけを作る）
    logging::init(data_dir.join("logs"));
    prepare_data_dirs(&paths)?;
    // 画面が読める画像は、データフォルダの artwork と backgrounds の中だけ（v3.1.1。ペネトレーションテスト v3.0.2 の14）。
    // 設定（tauri.conf.json）の $APPDATA/artwork・$APPDATA/backgrounds に加え、置き場所を変えたときもそこだけを許す。
    // データフォルダ全体（library.db・logs・lyrics・webview）は許さない
    for d in asset_dirs(&data_dir) {
        let _ = app.asset_protocol_scope().allow_directory(&d, true);
    }
    tracing::info!("start {}", app.package_info().version);

    // v3.9.1：新しく入れた人か（ライブラリの DB がまだ無い）。見本の立ち絵を使う立ち絵にも選ぶかを決める。DB を開く前に見る
    let fresh_install = skins::sample::is_fresh_install(&data_dir);
    let db = match db::Db::open(&data_dir.join("library.db"), paths.thumbs_dir.clone()) {
        Ok(db) => Arc::new(db),
        Err(e) => {
            // データベースが開けないと何もできない：知らせて終わる
            tracing::error!("database open failed: {e}");
            use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
            handle
                .dialog()
                .message(format!(
                    "ライブラリのデータベースを開けませんでした。\n\n{}\n\n場所：{}",
                    e.detail,
                    data_dir.display()
                ))
                .title("PL Player")
                .kind(MessageDialogKind::Error)
                .blocking_show();
            return Err(Box::new(e));
        }
    };
    let mut settings = settings::store::load(&db);
    // v3.9.1：見本の立ち絵「くじら」を一度だけ入れる（新しく入れた人は、使う立ち絵にも選ぶ）。v3.13.0 から「ペンギン」も一度だけ入れる（選ばない）。
    // 画面が最初に描く前（AppState に置く前）
    start_avatars(&db, &skins::Dirs::new(&data_dir), fresh_install, &mut settings);
    let controller = playback::Controller::new(db.clone());
    controller.add_listener(Arc::new(UiEmitter(handle.clone())));

    app.manage(AppState {
        db,
        controller: controller.clone(),
        paths,
        settings: Mutex::new(settings.clone()),
        settings_write: Mutex::new(()),
        settings_emit: Mutex::new(()),
        importing: Mutex::new(false),
        lyrics_fetch: Default::default(),
        skin: Default::default(),
        legacy_reread: Default::default(),
        meter: Default::default(),
        latency: Default::default(),
    });

    // タスクトレイ
    if tray::build(&handle).is_ok() {
        controller.add_listener(tray::listener(&handle));
    }

    // 着せ替え（v3.2.0）：画面が最初に描く前に、使うスキンを確かめる（壊れていたら既定に戻して知らせる）。
    // ウィンドウ・トレイのアイコンもここで差し替える。起動の指定 --safe-mode か「次の起動を既定の見た目にする」なら既定の見た目
    skins::runtime::startup(&handle, has_safe_mode_arg(std::env::args()));

    // SMTC（メディアキー）とサムネイルボタン：ウィンドウに結びつける
    if let Some(w) = app.get_webview_window("main") {
        if let Ok(hwnd) = w.hwnd() {
            if let Some(l) = smtc::attach(&handle, hwnd) {
                controller.add_listener(l);
            }
            if let Some(l) = thumbbar::attach(&handle, hwnd) {
                controller.add_listener(l);
            }
        }
    }

    // デバイスの抜き差し
    let c2 = controller.clone();
    device_watch::start(move || c2.notify_devices_changed());

    // グローバルホットキー（設定にあるものだけ）
    let statuses = hotkeys::apply(&handle, &settings.hotkeys);
    let _ = handle.emit(ev::HOTKEYS, &statuses);

    if settings.rescan_on_start {
        // v3.1.1（ペネトレーションテスト v3.0.2 の5）：ここでは exists() を呼ばない（ネットワーク上の場所だと起動が止まり、
        // SMB の接続も出る）。在るかの確かめとネットワーク上の場所の断りは、取り込みのスレッドの中で行う
        let folders: Vec<std::path::PathBuf> = library::import::library_folders(&controller_db(&handle))
            .into_iter()
            .map(|(p, _)| std::path::PathBuf::from(p))
            .collect();
        if !folders.is_empty() {
            commands::library::start_rescan(&handle, folders);
        }
    }
    Ok(())
}

/// 画面（asset プロトコル）が読んでよいフォルダ（v3.1.1）。曲の縮小版（artwork\embedded）・外部画像と見本（artwork\external）・背景。
/// v3.2.0：入っているスキン（skins）。確認待ちの一時の場所（skins-staging）は入れない。
/// v3.9.0：登録した立ち絵（avatars）。作る途中の一時の場所（avatars-staging）は入れない。
/// v3.11.0：手で入れたアイコン（icons）。書く途中の一時の場所（icons-staging）は入れない
/// データの置き場所の中の決まった場所（v3.14.0 で setup から切り出した。テストも同じものを使う）
pub(crate) fn data_paths(data_dir: &std::path::Path) -> Paths {
    Paths {
        thumbs_dir: data_dir.join("artwork").join("embedded"),
        art_dir: data_dir.join("artwork").join("external"),
        bg_dir: data_dir.join("backgrounds"),
        data_dir: data_dir.to_path_buf(),
    }
}

/// 起動のときに、データの置き場所のフォルダを用意する（setup の最初。v3.14.0 で切り出した）。
/// **`avatars\` を作る前に**、設定の読み込みの立ち絵の入れ替えの途中で落ちた形（`avatars\` が無く、前の立ち絵が
/// `avatars-staging\replaced-…` にだけある）を戻す（`recover_interrupted`）。作ってからでは「`avatars\` がある」になって戻せず、
/// あとの掃除で前の立ち絵が消えていた（検査 2 回目の指摘。起動で `avatars\` を作るのはここだけ。ほかに作るのは立ち絵を作るとき）。
/// v3.15.0：設定の読み込みでスキン（`skins\`）と手で入れたアイコン（`icons\`）も同じ作りで入れ替えるので、同じくここで作る前に戻す
pub(crate) fn prepare_data_dirs(paths: &Paths) -> std::io::Result<()> {
    let data_dir = &paths.data_dir;
    // v3.15.1：前の起動の設定の読み込みが、フォルダを入れ替えたあと DB を確定させる前に落ちていたら、入れ替えを読み込みの前に戻す
    // （DB の印を見て決める。下の recover_interrupted より先。どちらも、フォルダを作るより先）
    settings::journal::recover_at_start(data_dir);
    // v3.15.0：スキン（`skins\`）と手で入れたアイコン（`icons\`）も、立ち絵と同じく作る前に戻す
    let looks = skins::Dirs::new(data_dir);
    skins::avatars::backup::recover_interrupted(&looks);
    skins::package::backup::recover_interrupted(&looks);
    skins::icons::backup::recover_interrupted(&looks);
    for d in [data_dir, &paths.thumbs_dir, &paths.art_dir, &paths.bg_dir, &data_dir.join("skins"), &data_dir.join("avatars"), &data_dir.join("icons")] {
        std::fs::create_dir_all(d)?;
    }
    Ok(())
}

/// 起動のとき（DB を開いて設定を読んだあと、AppState に置く前）の立ち絵の用意（v3.14.0 で切り出した）。
/// 立ち絵の一時の場所を片付け（`clean_staging`。頭でもう一度 `recover_interrupted` を通す）、見本の立ち絵を一度だけ入れる
/// （v3.9.1 のくじら・v3.13.0 のペンギン。新しく入れた人は、くじらを使う立ち絵にも選ぶ）。runtime::startup の clean_staging は残す（重ねても同じ）
pub(crate) fn start_avatars(db: &db::Db, dirs: &skins::Dirs, fresh_install: bool, settings: &mut settings::store::AppSettings) {
    skins::avatars::clean_staging(dirs);
    skins::sample::install_at_start(db, dirs, fresh_install, settings);
}

pub(crate) fn asset_dirs(data_dir: &std::path::Path) -> [std::path::PathBuf; 5] {
    [data_dir.join("artwork"), data_dir.join("backgrounds"), data_dir.join("skins"), data_dir.join("avatars"), data_dir.join("icons")]
}

/// 起動の指定に `--safe-mode` があるか（v3.2.0。既定の見た目で起動する）
pub(crate) fn has_safe_mode_arg<I: IntoIterator<Item = String>>(args: I) -> bool {
    args.into_iter().skip(1).any(|a| a.eq_ignore_ascii_case("--safe-mode"))
}

fn controller_db(app: &tauri::AppHandle) -> Arc<db::Db> {
    app.state::<AppState>().db.clone()
}

/// 子（プラグインを動かす別の処理）の入口（プラグインの仕様 3.2）。`main.rs` の頭で呼ぶ。
/// 最初の引数がちょうど `--pl-plugin-host` のときだけ子として動き、終わったら終了コードを返す。それ以外は None
/// （今までどおり `run()` へ進む）。子は `run()` を通らないので、Tauri・二重起動の防止・画面・DB・ログのファイルに触らない
pub fn plugin_host_main() -> Option<i32> {
    plugins::host_main::entry(std::env::args_os())
}

pub fn run() {
    let app = tauri::Builder::default()
        // 二重起動の防止：2つ目を起動したら1つ目を前に出す（最初に登録する）。
        // v3.2.0：2つ目の起動に --safe-mode が付いていたら、前からあるアプリを既定の見た目にする
        // （閉じてもトレイに残るので、2つ目の起動の指定はこの知らせでしか届かない）
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if has_safe_mode_arg(args) && app.try_state::<AppState>().is_some() {
                skins::runtime::enter_safe_mode(app);
            }
            tray::show_main(app);
        }))
        .plugin({
            let b = tauri_plugin_window_state::Builder::default();
            match data_dir_override() {
                // 絶対パスを渡すと、既定の設定フォルダではなくそこへ書く
                Some(d) => b.with_filename(d.join("window-state.json").to_string_lossy()),
                None => b,
            }
            .build()
        })
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .setup(setup)
        .on_window_event(|window, event| {
            // v3.11.0：OS からファイルを落とされたら、パスと位置を控える（アイコンの枠に落としたときは、画面が位置だけを知らせ、
            // Rust がここで控えたパスを使う。画面からパスを受け取らないため）。曲の取り込みは今までどおり画面の知らせで動く
            if let WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, position }) = event {
                if window.label() == "main" {
                    skins::icons::record_drop(paths, position.x, position.y);
                }
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() != "main" {
                    return;
                }
                let app = window.app_handle();
                let to_tray = app
                    .try_state::<AppState>()
                    .map(|s| s.settings().close_to_tray)
                    .unwrap_or(false);
                if to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                    if let Some(s) = app.try_state::<AppState>() {
                        s.controller.save_all();
                    }
                } else {
                    tray::quit(app);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::library::app_info,
            commands::library::library_query,
            commands::library::library_yearly_top,
            commands::library::library_groups,
            commands::library::track_get,
            commands::library::tracks_get,
            commands::library::set_favorite,
            commands::library::library_import,
            commands::library::library_pick_files,
            commands::library::library_pick_folder,
            commands::library::library_folders,
            commands::library::library_remove_folder,
            commands::library::library_rescan,
            commands::library::library_remove_tracks,
            commands::library::library_trash_tracks,
            commands::library::legacy_reread_start,
            commands::library::legacy_reread_cancel,
            commands::library::legacy_reread_status,
            commands::library::reveal_in_explorer,
            commands::playback::playback_snapshot,
            commands::playback::play_context,
            commands::playback::playback_action,
            commands::playback::playback_seek,
            commands::playback::playback_set_volume,
            commands::playback::playback_commit_volume,
            commands::playback::playback_set_muted,
            commands::playback::playback_set_shuffle,
            commands::playback::playback_set_repeat,
            commands::queue::queue_get,
            commands::queue::queue_add,
            commands::queue::queue_play_next,
            commands::queue::queue_remove,
            commands::queue::queue_move,
            commands::queue::queue_clear,
            commands::queue::queue_play_at,
            commands::playlist::playlists_list,
            commands::playlist::playlist_create,
            commands::playlist::playlist_rename,
            commands::playlist::playlist_delete,
            commands::playlist::playlist_add_tracks,
            commands::playlist::playlist_remove_items,
            commands::playlist::playlist_move_item,
            commands::playlist::playlist_entries,
            commands::playlist::playlist_play,
            commands::metadata::metadata_read,
            commands::metadata::metadata_write,
            commands::metadata::pick_image,
            commands::metadata::stage_image,
            commands::metadata::album_art_set_external,
            commands::metadata::album_art_clear_external,
            commands::settings::settings_get,
            commands::settings::settings_set,
            commands::settings::hotkeys_status,
            commands::settings::background_set,
            commands::settings::background_clear,
            commands::settings::settings_export,
            commands::settings::settings_import,
            commands::devices::devices_list,
            commands::outputs::outputs_get,
            commands::outputs::output_add,
            commands::outputs::output_remove,
            commands::outputs::output_set_on,
            commands::outputs::output_set_volume,
            commands::outputs::output_commit_volume,
            commands::outputs::output_set_delay,
            commands::outputs::output_set_follow,
            commands::outputs::output_set_icon,
            commands::outputs::output_set_device,
            commands::outputs::view_mode_set,
            commands::outputs::meter_start,
            commands::outputs::meter_stop,
            commands::latency::latency_setup,
            commands::latency::latency_measure,
            commands::latency::latency_cancel,
            commands::latency::latency_apply,
            commands::lyrics::get_lyrics,
            commands::lyrics::preview_lyrics,
            commands::lyrics::save_manual_lyrics,
            commands::lyrics::delete_manual_lyrics,
            commands::lyrics::set_lyrics_delay,
            commands::lyrics::import_lyrics_inbox,
            commands::lyrics::open_lyrics_inbox,
            commands::lyrics::lyrics_fetch_start,
            commands::lyrics::lyrics_fetch_cancel,
            commands::lyrics::lyrics_fetch_status,
            commands::lyrics::lyrics_fetch_track,
            commands::skins::skins_state,
            commands::skins::skins_list,
            commands::skins::skins_pick_and_inspect,
            commands::skins::skins_import_commit,
            commands::skins::skins_import_cancel,
            commands::skins::skins_apply,
            commands::skins::skins_reset,
            commands::skins::skins_color_set,
            commands::skins::skins_colors_clear,
            commands::skins::skins_exit_safe_mode,
            commands::skins::skins_delete,
            commands::skins::skins_export,
            commands::avatars::avatars_list,
            commands::avatars::avatars_pick_image,
            commands::avatars::avatars_cancel_pick,
            commands::avatars::avatars_create,
            commands::avatars::avatars_update,
            commands::avatars::avatars_delete,
            commands::avatars::avatars_use,
            commands::avatars::avatars_hide,
            commands::icons::icons_pick,
            commands::icons::icons_drop,
            commands::icons::icons_reset,
            commands::icons::icons_clear,
            commands::icons::icons_app_preview,
            commands::plugins::plugins_get,
            commands::plugins::plugin_catalog,
            commands::plugins::plugin_add,
            commands::plugins::plugin_remove,
            commands::plugins::plugin_move,
            commands::plugins::plugin_set_bypass,
            commands::plugins::plugin_set_strong_reset,
            commands::plugins::plugin_open_editor,
            commands::plugins::plugin_reload,
            commands::plugins::plugin_relocate,
            commands::plugins::plugin_notice_seen,
            commands::plugins::plugin_scan_start,
            commands::plugins::plugin_scan_cancel,
            commands::plugins::plugin_folder_add,
            commands::plugins::plugin_folder_remove,
            commands::plugins::plugin_preset_save,
            commands::plugins::plugin_preset_load,
            commands::plugins::plugin_preset_delete,
            commands::plugins::plugin_notices,
        ])
        .build(tauri::generate_context!())
        .expect("error while building PL Player");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            if let Some(s) = app.try_state::<AppState>() {
                // 4段目：プラグインの子を保存して止める（状態を書き終えるまで最大 5 秒。プラグインの仕様 3.2・5.3）
                s.controller.plugins.shutdown(std::time::Duration::from_secs(5));
                s.controller.save_all();
            }
            tracing::info!("exit");
        }
    });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn manifest_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn json(rel: &str) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(manifest_dir().join(rel)).unwrap()).unwrap()
    }

    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if matches!(p.extension().and_then(|x| x.to_str()), Some("ts" | "tsx")) {
                out.push(p);
            }
        }
    }

    /// 画面のソース（src\**\*.ts・*.tsx）が `@tauri-apps/...` から取り込んでいる名前（モジュール, 名前）
    fn tauri_imports() -> (BTreeSet<(String, String)>, Vec<(PathBuf, String)>) {
        let mut files = vec![];
        walk(&manifest_dir().join("..").join("src"), &mut files);
        assert!(files.len() > 20, "frontend sources not found");
        let mut names = BTreeSet::new();
        let mut texts = vec![];
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for line in text.lines() {
                let l = line.trim();
                if !(l.starts_with("import ") && l.contains("\"@tauri-apps/")) {
                    continue;
                }
                let module = l.split('"').nth(1).unwrap().to_string();
                let inner = l.split('{').nth(1).and_then(|x| x.split('}').next()).unwrap_or("*");
                for n in inner.split(',') {
                    let n = n.trim().trim_start_matches("type ").trim();
                    if !n.is_empty() {
                        names.insert((module.clone(), n.to_string()));
                    }
                }
            }
            texts.push((f, text));
        }
        (names, texts)
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の7）：画面に渡す権限を core:default から、event の listen と unlisten だけに絞った。
    ///
    /// 画面が使う Tauri の API を洗い出し、絞った権限で足りることを確かめる：
    /// - `invoke`（アプリのコマンド）：アプリが定義したコマンドは権限の外（build.rs に AppManifest を書いていない）
    /// - `listen`（pl://… の通知）：`plugin:event|listen`、やめるときは `plugin:event|unlisten` → allow-listen・allow-unlisten
    /// - `getCurrentWebview().onDragDropEvent`（ドラッグ＆ドロップ）：中で同じ `listen` を4つ（drag-enter・over・drop・leave）
    /// - `convertFileSrc`（画像の表示）：URL を作るだけで IPC を呼ばない。読めるかは assetProtocol.scope が決める
    /// - 通知（トースト）は pl://notice の listen。トレイ・ウィンドウ・ファイル選択・ホットキーは Rust 側だけ
    /// - `Channel`（v3.8.0 のメーター）：作るときは JS の中でコールバックを登録するだけ（IPC を呼ばない）。Rust からの送り物は
    ///   小さい JSON（8192 バイト未満）なので WebView へ直接書き込まれ、`plugin:__TAURI_CHANNEL__|fetch` を通らない
    ///   （tauri 2.12.1 の `ipc/channel.rs`）。権限は増やさない
    ///
    /// 画面に新しい API を足したら、このテストが落ちる（権限を見直す合図）
    #[test]
    fn capability_is_narrow_and_covers_the_frontend() {
        let cap = json("capabilities/default.json");
        let perms: Vec<&str> = cap["permissions"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(perms, ["core:event:allow-listen", "core:event:allow-unlisten"]);
        assert_eq!(cap["windows"], serde_json::json!(["main"]));
        // ほかの capability のファイルを置いていない（置くと権限が足される）
        let files: Vec<_> = std::fs::read_dir(manifest_dir().join("capabilities")).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        // build.rs はアプリのコマンドに権限を求めない形のまま
        assert!(std::fs::read_to_string(manifest_dir().join("build.rs")).unwrap().contains("tauri_build::build()"));

        let (names, texts) = tauri_imports();
        let allowed: BTreeSet<(String, String)> = [
            ("@tauri-apps/api/core", "invoke"),
            ("@tauri-apps/api/core", "convertFileSrc"),
            ("@tauri-apps/api/core", "Channel"),
            ("@tauri-apps/api/event", "listen"),
            ("@tauri-apps/api/event", "UnlistenFn"),
            ("@tauri-apps/api/webview", "getCurrentWebview"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let extra: Vec<_> = names.difference(&allowed).collect();
        assert!(extra.is_empty(), "frontend uses Tauri APIs not covered by the capability: {extra:?}");
        // 使っている API は、実際に使われている（洗い出しが空振りしていない）
        assert!(names.contains(&("@tauri-apps/api/event".into(), "listen".into())));
        assert!(names.contains(&("@tauri-apps/api/webview".into(), "getCurrentWebview".into())));
        for (f, text) in &texts {
            // 画面から直接 plugin:… を呼んでいない・emit していない
            assert!(!text.contains("plugin:"), "{}", f.display());
            // getCurrentWebview() から使うのはドラッグ＆ドロップの受け取りだけ
            for (i, _) in text.match_indices("getCurrentWebview()") {
                let after = text[i + "getCurrentWebview()".len()..].trim_start();
                assert!(after.starts_with(".onDragDropEvent"), "{}: getCurrentWebview() used for something else", f.display());
            }
        }
        // onDragDropEvent が中で使うのは listen だけ（unlisten は返り値の関数から）。取り込んだ版の実物で確かめる
        let api = std::fs::read_to_string(manifest_dir().join("..").join("node_modules/@tauri-apps/api/webview.js")).unwrap();
        let body = &api[api.find("async onDragDropEvent(").unwrap()..];
        let body = &body[..body.find("\n    }\n").unwrap()];
        assert_eq!(body.matches("await this.listen(").count(), 4);
        assert!(!body.contains("invoke("));
        let ev = std::fs::read_to_string(manifest_dir().join("..").join("node_modules/@tauri-apps/api/event.js")).unwrap();
        assert!(ev.contains("invoke('plugin:event|listen'") && ev.contains("invoke('plugin:event|unlisten'"));
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の14）：asset プロトコルで画面が読めるのは artwork と backgrounds だけ。
    /// v3.2.0：入っているスキン（skins）を足した。確認待ちの一時の場所（skins-staging）は読めない。
    /// v3.9.0：登録した立ち絵（avatars）を足した。作る途中の一時の場所（avatars-staging）は読めない
    /// v3.11.0：手で入れたアイコン（icons）を足した。書く途中の一時の場所（icons-staging）は読めない
    /// 画面が表示に使う画像（曲の縮小版・外部画像と見本・背景）はその中にあり、library.db・ログ・歌詞・WebView のデータは外。
    /// 音声は Rust が読んで鳴らすので、asset プロトコルは通らない
    #[test]
    fn asset_scope_is_artwork_and_backgrounds_only() {
        let conf = json("tauri.conf.json");
        assert_eq!(
            conf["app"]["security"]["assetProtocol"]["scope"],
            serde_json::json!(["$APPDATA/artwork/**", "$APPDATA/backgrounds/**", "$APPDATA/skins/**", "$APPDATA/avatars/**", "$APPDATA/icons/**"])
        );
        let data = Path::new(r"C:\Users\x\AppData\Roaming\jp.local.plplayer3");
        let dirs = super::asset_dirs(data);
        let allowed = |p: &Path| dirs.iter().any(|d| p.starts_with(d));
        // lib.rs の setup と同じ置き場所
        for ok in [
            data.join("artwork").join("embedded").join("0123456789abcdef.jpg"),
            data.join("artwork").join("external").join("album-0123456789abcdef.png"),
            data.join("artwork").join("external").join("staged-0123456789abcdef.png"),
            data.join("backgrounds").join("bg-0123456789abcdef.webp"),
            data.join("skins").join("shape-test").join("character").join("playing.gif"),
            data.join("skins").join("shape-test").join("derived").join("0123456789abcdef.png"),
            data.join("avatars").join("0123456789abcdef").join("playing.gif"),
            data.join("avatars").join("0123456789abcdef").join("derived").join("playing.png"),
            data.join("icons").join("IconPlay").join("default.png"),
            data.join("icons").join("IconStar").join("derived").join("filled.png"),
        ] {
            assert!(allowed(&ok), "{}", ok.display());
        }
        for ng in [
            data.join("library.db"),
            data.join("library.db-wal"),
            data.join("logs").join("pl-player.log"),
            data.join("lyrics").join("inbox").join("1.lrc"),
            data.join("webview").join("EBWebView"),
            data.join("window-state.json"),
            data.join("skins-staging").join("0123456789abcdef").join("skin.json"),
            data.join("avatars-staging").join("0123456789abcdef").join("playing.png"),
            data.join("icons-staging").join("0123456789abcdef.png"),
            data.parent().unwrap().join("jp.local.plplayer2").join("library.db"),
        ] {
            assert!(!allowed(&ng), "{}", ng.display());
        }
        // 画面が asset で開く URL は、events.ts の fileUrl（convertFileSrc）だけ
        let (_, texts) = tauri_imports();
        let users: Vec<_> = texts.iter().filter(|(_, t)| t.contains("convertFileSrc(")).map(|(f, _)| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(users, ["events.ts"]);
    }
}
