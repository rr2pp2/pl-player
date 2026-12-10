//! 設定の書き出し・読み込み（原文「設定バックアップ」）。
//!
//! 対象：テーマ・背景・UI 設定・ショートカット・プレイリスト・お気に入り・ライブラリ設定。
//! 1つの zip（中身は JSON と背景画像）にまとめる。曲はパスで持つので、別の PC では見つからない曲が出る。
//! 読み込みのときに、その件数を知らせる。
//!
//! v3.8.0：出力先の設定（DB の `outputs`）を `outputs.json` として入れる（登録したデバイス・外した出力先の覚えも全部。
//! デバイスの名前が入るので、人に渡すときは注意。README）。FORMAT_VERSION は上げない（古い版は知らない名前を読まない）。
//! 読み込むときは全部を確かめてから書き、出力先は全部オフで入れる（一時停止は呼び出し側）。`outputs.json` の無い zip
//! （3.7.0 まで）では出力に触らない。表示のモード（DB の `mode`）は入れない
//!
//! v3.9.0：着せ替えの設定のうち、使う立ち絵の選択（`skin.avatar`）だけは読み込む（立ち絵の画像は入らない）
//!
//! v3.10.0：手で選んだ色（`skin.colors`）も読み込む（置き換える）。項目の無い zip（3.9.1 まで）では、この PC の手の色を変えない
//!
//! v3.11.0：手で入れたアイコンは、立ち絵と同じ扱い。どの枠に入れたか（`skin.icons`）は入り、画像は入らない。読み込むと zip の値に
//! 置き換える（項目の無い zip（3.10.0 まで）では、この PC の手のアイコンを変えない）。この PC に画像の無い枠は、呼び出し側
//! （skins::runtime::after_settings_import）が外して知らせる（ここではファイルを見ない）
//!
//! v3.14.0：
//! - 登録した立ち絵の画像も入れる（`avatars/index.json` と `avatars/<id>/…`。形と確かめは `skins::avatars::backup`）。目録は 0 体でも置き、
//!   これがある zip を読み込むと、この PC の立ち絵を全部消して zip の立ち絵だけにする（作者の決定：置き換え）。目録の無い zip
//!   （3.13.1 まで）では立ち絵に触らない。zip の立ち絵が1体でも確かめに落ちたら・30 体を超えたら、何も書く前に zip 全体を断る
//! - 手で直したタグの印（DB の `tag_manual_edits`）を、曲のパスと印のビットの組で `tag_edits.json` に入れる。読み込むと、この PC の
//!   ライブラリにある曲に印を足す（前の印に OR。消さない）。無かった曲は数えて知らせる。知らないビット・0・形の違う値は zip 全体を断る。
//!   ファイルの無い zip（3.13.1 まで）では何もしない
//! - 書き出す前に、この版の読み込みの上限（`zip::MAX_ZIP_BYTES`・`zip::MAX_ENTRIES`）に収まるかを確かめ、超えれば書かずに
//!   `SettingsTooLarge` で断る（立ち絵 30 体 × 2 枚 × 15MB＝900MB と背景 50MB は、どちらも 96MB を超えうるため）
//! - FORMAT_VERSION は上げない（3.8.0 の outputs.json と同じ。3.13.1 までの版は `wanted` で知らない名前を読まないので、
//!   立ち絵と印のほかは今までどおり読める）
//!
//! v3.15.0：
//! - 取り込んだスキンを全部入れる（`skins/index.json` と、スキン1つずつ「書き出す…」と同じ zip `skins/<id>.zip`。`derived\` は入れない。
//!   形と確かめは `skins::package::backup`）。目録のある zip を読み込むと、この PC のスキンを全部消して zip のスキンだけにし（作者の決定：置き換え）、
//!   使うスキンを zip を書き出したときに当てていたスキン（`settings.json` の `skin.activeSkinId`）にする。そのスキンが zip に無ければ既定の見た目。
//!   zip のスキンは、スキンの取り込みと同じ確かめ（`package::inspect_bytes`）を全部通し、1つでも落ちたら zip 全体を断る。目録の無い zip
//!   （3.14.0 まで）では、この PC のスキンにも使うスキンの選択にも触らない
//! - 手で入れたアイコンの画像も入れる（`icons/index.json` と `icons/<名前>/<状態>.<形式>`。`skins::icons::backup`）。目録のある zip を読み込むと、
//!   この PC の手のアイコンを全部 zip のものに置き換える（選択 `skin.icons` も目録のとおり）。確かめは手で入れるときと同じ。目録の無い zip では
//!   今までどおり選択だけ
//! - 曲ごとの歌詞のデータ（手動・外部の歌詞と時刻の補正。DB の `lyrics_sources`・`track_lyrics_settings`）を、曲のパスで `lyrics.json` に入れる。
//!   読み込むと、この PC のライブラリにある同じパスの曲に入れ、zip に歌詞がある曲は、その曲の歌詞（手動・外部・補正）を丸ごと zip のものにする
//!   （作者の決定。手動の歌詞が消えることもあり、読み込む前の確認に書いてある。検査 1 回目 P1）。zip に歌詞の無い曲は
//!   この PC の歌詞のまま。無かった曲は数えて知らせる。原文は歌詞の取り込みと同じ確かめ（改行をそろえる・1MiB まで・中身があること）と、
//!   補正の上限（±10 分）を通し、外れたら zip 全体を断る（`SettingsLyricsInvalid`）。ネットで見つからなかった曲の覚え（`lyrics_fetch_misses`）は
//!   入れない（歌詞ではなく、この PC から送った問い合わせの覚え。別の PC では聞き直してよい）
//! - スキンの zip を「読み込む…」で開いたら、専用の種別（`SettingsZipIsSkin`）で断る（前は「この形式には対応していません」だけだった）。
//!   逆向き（設定の zip をスキンの取り込みで開いた）は `is_backup_zip` を見て、スキンの側が `SkinZipIsSettings` で断る
//! - 検査 1 回目の直し：スキンは 30 個まで（読み込み・書き出しとも。`skins::package::backup::MAX_SKINS`）。書き出しで置き場所
//!   （`skins\`・`icons\`・`avatars\`）がリンク・読めないときは、その欄の目録を置かない（「0 個」で読み込んだ PC のものを消さない。報告で知らせる）。
//!   読み込みの失敗のあと、入れ替えを戻せなかったものがあれば `SettingsRollbackFailed` で知らせる（`Swaps::rollback_after`）
//! - FORMAT_VERSION は上げない（1 のまま）。3.14.0 までの版は、manifest の版が 1 より大きい zip を丸ごと断る（`import_entries` の頭）ので、
//!   上げると古い版ではテーマもプレイリストも何も入らなくなる。上げなければ、古い版は `wanted` で知らない名前（`skins/…`・`icons/…`・
//!   `lyrics.json`）の中身を読まず、ほかの設定は今までどおり入る（3.8.0・3.14.0 と同じ判断）。新しい項目は、それぞれの目印の有る無しで見分ける
//!
//! 読み込みで書く順番（v3.14.0）：全部を確かめる → 立ち絵を一時の場所に書いて確かめてから `avatars\` を入れ替える（前のものは退けて残す）
//! → 背景・DB・設定を書く → 書けたら退けた前の立ち絵を手放す（呼び出し側が画面の立ち絵を当て直してから消す）。
//! DB・設定の書き込みが失敗したら、立ち絵の入れ替えを戻す（前の立ち絵に戻る）。立ち絵の入れ替えを先にするのは、入れ替えが
//! （フォルダが使われている・書けない などで）失敗しうる段のうち、戻せる形でいちばん先に済ませられるため。逆の順だと、
//! 入れ替えに失敗したとき設定と DB だけが読み込まれた形が残る（DB の書き込みは1つのトランザクションではないので戻せない）
//!
//! v3.15.1：
//! - DB の書き込み（ライブラリのフォルダ・お気に入り・プレイリスト・手で直した印・歌詞・設定）を1つのトランザクションにした（`write_rest`）。
//!   途中で失敗したら DB は読み込みの前のままで、入れ替えたフォルダも戻す（3.1.1 から、そこまで書いた分が残っていた。仕様書 6.1）。
//!   順番は今までどおり「確かめる → フォルダを入れ替える → DB を書いて確定させる」（確定させた DB は戻せないので、戻せる入れ替えを先に済ませる）
//! - 入れ替えのあと DB を確定させる前に落ちたとき：入れ替えの前に控え（`settings::journal`）を書き、確定と同じトランザクションで印を書く。
//!   次の起動で照らし、確定していなければ入れ替えを戻す（どちらかだけが入った形を残さない）
//! - 断る文は、種別を選ばず詳しいところを画面に出さない（`for_screen`。3.15.0 は v3.15.0 の 7 種別だけ）

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::journal::{self, Journal};
use super::store::{self, AppSettings};
use super::zip;
use crate::db::{self, Db};
use crate::error::{AppError, AppResult, ErrorKind};
use crate::lyrics::{lrc, service::MAX_DELAY_MS};
use crate::settings::swap::Replaced;
use crate::skins::avatars::backup as avatar_zip;
use crate::skins::avatars::backup::ReplacedAvatars;
use crate::skins::icons::backup as icon_zip;
use crate::skins::names::BUILTIN_ID;
use crate::skins::package::backup as skin_zip;
use crate::skins::Dirs;
use crate::library::{artwork, import};
use crate::platform::windows::localpath;
use crate::playback::outputs::{OutputsDoc, OUTPUTS_KEY};

/// 上げない（3.14.0 までの版が zip 全体を断るようになるため。モジュールの頭の v3.15.0）
const FORMAT_VERSION: u32 = 1;

/// スキンの確かめに渡すアプリの版（skin.json の `minAppVersion` の警告にだけ使う。tauri.conf.json の版と同じ）
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    app: String,
    format_version: u32,
    exported_at: i64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistOut {
    name: String,
    paths: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FolderOut {
    path: String,
    recursive: bool,
}

/// v3.14.0：手で直したタグの印（`tag_edits.json` の1行）。`fields` は `db::tracks::LegacyFields` の並びのビット（曲名 1 … コメント 64）
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TagEditOut {
    path: String,
    fields: i64,
}

/// v3.14.0：手で直した印の JSON の名前
const TAG_EDITS: &str = "tag_edits.json";

/// v3.15.0：曲ごとの歌詞のデータ（`lyrics.json` の1行）。原文は保存してある形のまま（読み込むときに確かめ直し、形式も読み解き直す）
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LyricsOut {
    path: String,
    /// 手動の歌詞（無ければ null）
    manual: Option<String>,
    /// 外部（受け渡しフォルダ・ネット）の歌詞（無ければ null）
    external: Option<String>,
    /// 曲ごとの時刻補正（ms）
    delay_ms: i64,
}

/// v3.15.0：歌詞の JSON の名前
const LYRICS: &str = "lyrics.json";

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackupReport {
    pub playlists: usize,
    pub playlist_tracks: usize,
    /// プレイリストの曲のうち、この PC のライブラリに無かったもの
    pub playlist_tracks_missing: usize,
    pub favorites: usize,
    pub favorites_missing: usize,
    pub folders: usize,
    pub background: bool,
    /// v3.1.1：ネットワーク上の場所（`\\` で始まる・ネットワークドライブ）なので入れなかったライブラリのフォルダ
    pub folders_rejected: usize,
    /// v3.1.1：zip の背景が画像として読めなかったので、入れなかった
    pub background_rejected: bool,
    /// v3.8.0：出力先の設定（outputs.json）を書き出した・読み込んだ（読み込んだときは全部オフ）
    pub outputs: bool,
    /// v3.14.0：立ち絵の数（書き出し：zip に入れた数。読み込み：zip から入れた数。置き換えなかったときは 0）
    pub avatars: usize,
    /// v3.14.0：読み込み：zip に立ち絵の欄（目録）があり、この PC の立ち絵を zip のものに置き換えた
    pub avatars_replaced: bool,
    /// v3.14.0：書き出し：読めないので入れなかった立ち絵の数
    pub avatars_skipped: usize,
    /// v3.14.0：手で直したタグの印（書き出し：入れた曲の数。読み込み：この PC のライブラリにあって印を足した曲の数）
    pub tag_edits: usize,
    /// v3.14.0：読み込み：印のうち、この PC のライブラリに無かった曲の数
    pub tag_edits_missing: usize,
    /// v3.15.0：スキンの数（書き出し：zip に入れた数。読み込み：zip から入れた数。置き換えなかったときは 0）
    pub skins: usize,
    /// v3.15.0：読み込み：zip にスキンの欄（目録）があり、この PC のスキンを zip のものに置き換えた
    pub skins_replaced: bool,
    /// v3.15.0：書き出し：読めない・スキンの zip の大きさ（25MB）に収まらないので入れなかったスキンの数（v3.15.1：リンクになっているスキンも）
    pub skins_skipped: usize,
    /// v3.15.0：読み込み：書き出したときに当てていたスキンが zip に無かったので、既定の見た目にした
    pub skin_active_missing: bool,
    /// v3.15.0：手で入れたアイコンの数（書き出し：画像を入れた枠の数。読み込み：zip から入れた数。置き換えなかったときは 0）
    pub icons: usize,
    /// v3.15.0：読み込み：zip にアイコンの画像の欄（目録）があり、この PC の手のアイコンを zip のものに置き換えた
    pub icons_replaced: bool,
    /// v3.15.0：書き出し：画像が無い・読めないので入れなかった枠の数
    pub icons_skipped: usize,
    /// v3.15.0：歌詞（書き出し：入れた曲の数。読み込み：この PC のライブラリにあって入れた曲の数）
    pub lyrics: usize,
    /// v3.15.0：読み込み：歌詞のうち、この PC のライブラリに無かった曲の数
    pub lyrics_missing: usize,
    /// v3.15.0：書き出し：歌詞の決まり（1MiB まで・中身があること）に合わないので原文を入れなかった曲の数
    pub lyrics_skipped: usize,
    /// v3.15.0（検査 1 回目 N2）：書き出し：置き場所（`skins\`・`icons\`・`avatars\`）がリンク・読めないので、その欄（目録）を入れなかった。
    /// 「0 個」の目録を置くと、読み込んだ PC のものが全部消えるため（この zip を読み込んでも、その欄はその PC のまま）
    pub skins_unreadable: bool,
    pub icons_unreadable: bool,
    pub avatars_unreadable: bool,
}

/// 読み込みの結果（v3.8.0：出力先の設定を足した。`import` は 3.7.0 までと同じ3つを返す）
pub struct Imported {
    pub settings: AppSettings,
    pub report: BackupReport,
    pub folders: Vec<(String, bool)>,
    /// zip に outputs.json があれば、確かめて全部オフにしたもの。司令塔が一時停止して入れる
    pub outputs: Option<OutputsDoc>,
    /// v3.14.0：立ち絵を置き換えたときの、退けた前の立ち絵。手放すと消える（呼び出し側は画面の立ち絵を当て直してから手放す）
    pub replaced_avatars: Option<ReplacedAvatars>,
    /// v3.15.0：スキンを置き換えたときの、退けた前のスキン（立ち絵と同じく、画面が当て直してから手放す）
    pub replaced_skins: Option<Replaced>,
    /// v3.15.0：手で入れたアイコンを置き換えたときの、退けた前のアイコン（同じ）
    pub replaced_icons: Option<Replaced>,
}

/// 書き出し。`bg_dir` はデータフォルダの背景の置き場（v3.1.1：そこにある背景だけを zip に入れる）。
/// `dirs` は着せ替えの置き場所（v3.14.0：登録した立ち絵を入れる。v3.15.0：スキンと手で入れたアイコンの画像も）。
/// v3.14.0：この版の読み込みの上限に収まらない zip は書かない（ファイルを作る前に `SettingsTooLarge` で断る）。
/// v3.15.0：**手で入れたアイコンの鍵（`skins::icons::files_lock`）を持って呼ぶ**（`settings` もその鍵の中で読む。入れる・外すと行き違わない）
pub fn export(db: &Db, settings: &AppSettings, bg_dir: &Path, dirs: &Dirs, dest: &Path) -> AppResult<BackupReport> {
    let (entries, report) = export_entries(db, settings, bg_dir, dirs)?;
    check_fits(&entries, zip::MAX_ZIP_BYTES, zip::MAX_ENTRIES)?;
    let mut f = fs::File::create(dest).map_err(|e| AppError::from_io(&e, dest))?;
    zip::write(&mut f, &entries).map_err(|e| AppError::from_io(&e, dest))?;
    Ok(report)
}

/// v3.14.0：書く zip が、この版の読み込み（`zip::read`）の上限に収まるか。大きさは `zip::read` が数えるのと同じ、ファイル全体のバイト数
/// （項目の中身の合計より大きい）。項目の数は中央ディレクトリの数（u16 にも収まる）
fn check_fits(entries: &[zip::Entry], max_bytes: u64, max_entries: usize) -> AppResult<()> {
    let size = zip::written_size(entries);
    if size > max_bytes {
        return Err(AppError::new(ErrorKind::SettingsTooLarge, format!("the settings zip would be {size} bytes (max {max_bytes})")));
    }
    if entries.len() > max_entries.min(u16::MAX as usize) {
        return Err(AppError::new(ErrorKind::SettingsTooLarge, format!("{} entries (max {max_entries})", entries.len())));
    }
    Ok(())
}

/// zip に入れる中身を作る（テストは zip のファイルを作らずにここを呼べる）
pub(crate) fn export_entries(db: &Db, settings: &AppSettings, bg_dir: &Path, dirs: &Dirs) -> AppResult<(Vec<zip::Entry>, BackupReport)> {
    let mut entries = vec![];
    let mut report = BackupReport::default();
    entries.push(zip::Entry {
        name: "manifest.json".into(),
        data: serde_json::to_vec_pretty(&Manifest {
            app: "PL Player".into(),
            format_version: FORMAT_VERSION,
            exported_at: db::now_ms(),
        })?,
    });
    let mut s = settings.clone();
    // 背景画像は zip に入れ、設定には zip の中の名前を書く
    // v3.1.1（ペネトレーションテスト v3.0.2 の4）：背景のパスがデータフォルダの backgrounds の外を指していたら入れない。
    // 読むのも上限つき（50MB）
    if let Some(bg) = settings.background.path.as_deref() {
        let p = Path::new(bg);
        let inside = store::background_in_dir(bg, bg_dir);
        if !inside {
            tracing::warn!("settings export: background outside the data folder was not exported");
        }
        if let Some(data) = inside.then(|| artwork::read_image_file(p).ok()).flatten() {
            let name = format!(
                "background/{}",
                p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "bg".into())
            );
            entries.push(zip::Entry { name: name.clone(), data });
            s.background.path = Some(name);
            report.background = true;
        } else {
            s.background.path = None;
        }
    }
    entries.push(zip::Entry {
        name: "settings.json".into(),
        data: serde_json::to_vec_pretty(&s)?,
    });
    let pls: Vec<PlaylistOut> = db::playlists::export_all(db)?
        .into_iter()
        .map(|(name, paths)| PlaylistOut { name, paths })
        .collect();
    report.playlists = pls.len();
    report.playlist_tracks = pls.iter().map(|p| p.paths.len()).sum();
    entries.push(zip::Entry {
        name: "playlists.json".into(),
        data: serde_json::to_vec_pretty(&pls)?,
    });
    let favs = db::tracks::favorite_paths(db)?;
    report.favorites = favs.len();
    entries.push(zip::Entry {
        name: "favorites.json".into(),
        data: serde_json::to_vec_pretty(&favs)?,
    });
    let folders: Vec<FolderOut> = import::library_folders(db)
        .into_iter()
        .map(|(path, recursive)| FolderOut { path, recursive })
        .collect();
    report.folders = folders.len();
    entries.push(zip::Entry {
        name: "library.json".into(),
        data: serde_json::to_vec_pretty(&folders)?,
    });
    // v3.8.0：出力先の設定（Rust が保存している DB の値のまま。書き出す前に司令塔が保存し直す）
    if let Some(v) = db::settings::get(db, OUTPUTS_KEY)? {
        entries.push(zip::Entry { name: "outputs.json".into(), data: serde_json::to_vec_pretty(&v)? });
        report.outputs = true;
    }
    // v3.14.0：手で直したタグの印（曲のパスと印のビット。0 件でも置く）
    let marks: Vec<TagEditOut> = db::tracks::manual_edits_by_path(db)?.into_iter().map(|(path, fields)| TagEditOut { path, fields }).collect();
    report.tag_edits = marks.len();
    entries.push(zip::Entry { name: TAG_EDITS.into(), data: serde_json::to_vec_pretty(&marks)? });
    // v3.15.0：歌詞（曲のパスごと。0 曲でも置く）。読み込みと同じ確かめに通らない原文は入れずに数える（読み込みで zip 全体が断られないように）
    let (rows, skipped) = lyrics_rows(db)?;
    report.lyrics = rows.len();
    report.lyrics_skipped = skipped;
    entries.push(zip::Entry { name: LYRICS.into(), data: serde_json::to_vec_pretty(&rows)? });
    // v3.15.0：手で入れたアイコンの画像（目録は 0 個でも置く）。入れた枠は設定の値（呼び出し側がアイコンの鍵の中で読んだもの）
    let budget = zip::MAX_ZIP_BYTES.saturating_sub(zip::written_size(&entries));
    let ic = icon_zip::export_entries(dirs, &settings.skin.icons, budget)?;
    report.icons = ic.count;
    report.icons_skipped = ic.skipped;
    report.icons_unreadable = ic.unreadable;
    entries.extend(ic.entries);
    // v3.15.0：取り込んだスキン（目録は 0 個でも置く。1つずつ「書き出す…」と同じ zip）。当てているスキンは settings.json の skin.activeSkinId
    let budget = zip::MAX_ZIP_BYTES.saturating_sub(zip::written_size(&entries));
    let sk = skin_zip::export_entries(dirs, budget, APP_VERSION)?;
    report.skins = sk.count;
    report.skins_skipped = sk.skipped;
    report.skins_unreadable = sk.unreadable;
    entries.extend(sk.entries);
    // v3.14.0：登録した立ち絵（目録は 0 体でも置く）。ほかの項目を入れたあとの残りの大きさを、画像を読む前に当てる
    let budget = zip::MAX_ZIP_BYTES.saturating_sub(zip::written_size(&entries));
    let av = avatar_zip::export_entries(dirs, budget)?;
    report.avatars = av.count;
    report.avatars_skipped = av.skipped;
    report.avatars_unreadable = av.unreadable;
    entries.extend(av.entries);
    // 検査 2 回目 N2'：置き場所を読めなかった欄は、settings.json の選択の項目も外す（空にはしない。空だと「全部外す」になる）。
    // 項目の無い zip は 3.10.0・3.8.1 までと同じく、読み込んでもその PC の選択を変えない（選択だけが替わると、手のアイコンは読み込みのあとの
    // `icons::remove_unused` で、その PC の画像まで消えた）。スキンは目録が無ければ使うスキンの選択を読まないので、外す項目は無い
    let drop_fields: Vec<&str> = [(report.icons_unreadable, "icons"), (report.avatars_unreadable, "avatar")]
        .into_iter()
        .filter_map(|(cut, f)| cut.then_some(f))
        .collect();
    if !drop_fields.is_empty() {
        let e = entries.iter_mut().find(|e| e.name == "settings.json").expect("settings.json is always written");
        let mut v: serde_json::Value = serde_json::from_slice(&e.data)?;
        if let Some(skin) = v.get_mut("skin").and_then(|s| s.as_object_mut()) {
            for f in &drop_fields {
                skin.remove(*f);
            }
        }
        e.data = serde_json::to_vec_pretty(&v)?;
    }
    Ok((entries, report))
}

/// 設定の書き出し・読み込みの窓口（`commands::settings`）が、断ったエラーを画面へ返す前に通す。詳しいところ（英語の内部の文・zip の中の名前・
/// DB の文・ファイルのパス）をログへ移して空にし、画面には種別の文（`src\messages\ja.ts`。日本語）だけを出す（手で入れるアイコンの
/// `icons::for_screen` と同じ考え）。
///
/// 3.15.0（検査 2 回目 N3'）は、3.15.0 で足した 7 種別（`settings_skins_invalid`・`settings_skins_folder`・`settings_icons_invalid`・
/// `settings_icons_folder`・`settings_lyrics_invalid`・`settings_too_many_skins`・`settings_rollback_failed`）だけを空にし、
/// それより前の種別は英語の詳しいところを出したままだった（言語がそろわない。3.15.0 の検査2）。
/// **v3.15.1 から、種別を選ばず全部空にする。**書き出し・読み込みが返しうる古い種別を洗い出すと、
/// 3.14.0 からの `settings_avatars_invalid`・`settings_avatars_folder`・`settings_too_large`、それより前からの `unsupported_format`
/// （zip・JSON が壊れている・manifest の版）・`file_not_found`・`access_denied`（選んだ zip・書く先・データのフォルダを開けない）・`database`・
/// `other`（JSON にできない・名前の変えの失敗など）。どれも種別の文だけで意味が通る。種別ごとに並べると、あとで足した種別が漏れるため、
/// 並べずに全部を通す（取り違えの `settings_zip_is_skin` は、もともと空）
pub fn for_screen(e: AppError) -> AppError {
    if e.detail.is_empty() {
        return e;
    }
    tracing::warn!("settings backup refused: {:?} {}", e.kind, e.detail);
    AppError::new(e.kind, String::new())
}

/// 設定 zip から取り出す名前（ほかの名前は中身を写さない。v3.1.1）
fn wanted(name: &str) -> bool {
    matches!(
        name,
        "manifest.json" | "settings.json" | "playlists.json" | "favorites.json" | "library.json" | "outputs.json" | TAG_EDITS | LYRICS
    )
        || name.starts_with("background/")
        // v3.14.0：立ち絵の目録と画像（確かめは skins::avatars::backup::plan_import。目録の指さない名前があれば断る）
        || name.starts_with(avatar_zip::PREFIX)
        // v3.15.0：スキンと手で入れたアイコンの目録と中身（確かめは skins::package::backup・skins::icons::backup の plan_import。目録の指さない名前があれば断る）
        || name.starts_with(skin_zip::PREFIX)
        || name.starts_with(icon_zip::PREFIX)
}

/// v3.15.0：歌詞の原文を、歌詞の取り込みと同じ決まりで確かめる（BOM を外して改行を LF に・1MiB まで・中身があること）。
/// 通れば（保存する原文, 形式 "timed"・"plain"）
fn checked_lyrics(raw: &str) -> Result<(String, String), &'static str> {
    let text = lrc::normalize(raw);
    if text.len() > lrc::MAX_TEXT_BYTES {
        return Err("larger than 1 MiB");
    }
    let parsed = lrc::parse(&text);
    if !parsed.has_content() {
        return Err("empty");
    }
    Ok((text, parsed.format.as_str().to_string()))
}

/// v3.15.0：書き出す歌詞の行と、決まりに合わないので原文を入れなかった曲の数（DB には決まりを通ったものだけが入るはずだが、
/// 前の版のデータが残っていても、読み込みで zip 全体が断られないように同じ確かめで落とす）
fn lyrics_rows(db: &Db) -> AppResult<(Vec<LyricsOut>, usize)> {
    let mut out = vec![];
    let mut skipped = 0;
    for r in db::lyrics::export_by_path(db)? {
        let keep = |t: Option<String>, bad: &mut bool| -> Option<String> {
            let t = t?;
            match checked_lyrics(&t) {
                Ok((text, _)) => Some(text),
                Err(why) => {
                    tracing::warn!("settings export: lyrics were not exported ({why})");
                    *bad = true;
                    None
                }
            }
        };
        let mut bad = false;
        let manual = keep(r.manual, &mut bad);
        let external = keep(r.external, &mut bad);
        let delay_ms = if r.delay_ms.abs() <= MAX_DELAY_MS { r.delay_ms } else { 0 };
        if bad {
            skipped += 1;
        }
        if manual.is_none() && external.is_none() && delay_ms == 0 {
            continue;
        }
        out.push(LyricsOut { path: r.path, manual, external, delay_ms });
    }
    Ok((out, skipped))
}

/// v3.15.0：lyrics.json を読んで確かめる（無ければ None）。原文が決まりに合わない・補正が ±10 分の外・同じ曲が2つ・JSON が壊れていれば、
/// zip 全体を断る（`SettingsLyricsInvalid`）
fn lyrics_entry(entries: &[zip::Entry]) -> AppResult<Option<Vec<db::lyrics::ImportLyrics>>> {
    let bad = |why: String| AppError::new(ErrorKind::SettingsLyricsInvalid, format!("{LYRICS}: {why}"));
    let Some(e) = entries.iter().find(|e| e.name == LYRICS) else { return Ok(None) };
    let rows: Vec<LyricsOut> = serde_json::from_slice(&e.data).map_err(|err| bad(format!("broken: {err}")))?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    for (i, r) in rows.into_iter().enumerate() {
        if !seen.insert(r.path.clone()) {
            return Err(bad(format!("row {i}: the same track twice")));
        }
        if r.delay_ms.abs() > MAX_DELAY_MS {
            return Err(bad(format!("row {i}: delay {} ms is out of range", r.delay_ms)));
        }
        let check = |t: Option<String>, what: &str| -> AppResult<Option<(String, String)>> {
            t.map(|t| checked_lyrics(&t).map_err(|why| bad(format!("row {i}: {what} lyrics: {why}")))).transpose()
        };
        let manual = check(r.manual, "manual")?;
        let external = check(r.external, "external")?;
        out.push(db::lyrics::ImportLyrics { path: r.path, manual, external, delay_ms: r.delay_ms });
    }
    Ok(Some(out))
}

/// v3.15.0：設定のバックアップの目印（`manifest.json` が設定の形で読める）がある zip か。スキンの取り込みが、設定の zip を選んだと
/// 知らせるために使う（ほかの道具で作り直して圧縮された zip でも見分けられるよう、スキンの取り込みと同じ読み方 `scan`・`extract` で読む）
pub fn is_backup_zip(bytes: &[u8]) -> bool {
    let Ok(all) = zip::scan(bytes, zip::MAX_ENTRIES) else { return false };
    let Some(e) = all.iter().find(|e| e.raw_name == b"manifest.json") else { return false };
    zip::extract(bytes, e, 64 * 1024).ok().map(|d| serde_json::from_slice::<Manifest>(&d).is_ok()).unwrap_or(false)
}

/// v3.15.0：スキンの zip に見えるか（`skin.json` がいちばん上か、ただ1つのフォルダの中にある）。設定の読み込みで、設定の目印が無いときだけ見る
fn looks_like_skin_zip(bytes: &[u8]) -> bool {
    let Ok(all) = zip::scan(bytes, crate::skins::limits::MAX_SCANNED_ENTRIES) else { return false };
    all.iter().any(|e| {
        let n = crate::skins::names::zip_name(&e.raw_name, e.utf8_name);
        n.as_ref() == b"skin.json" || n.strip_suffix(b"/skin.json").map(|d| !d.is_empty() && !d.contains(&b'/')).unwrap_or(false)
    })
}

fn broken(name: &str, e: impl std::fmt::Display) -> AppError {
    AppError::new(ErrorKind::UnsupportedFormat, format!("{name} is broken: {e}"))
}

/// zip の中の JSON を読む。無ければ None、あるのに読めなければエラー（v3.1.1：黙って既定値に戻さない）
fn json_entry<T: serde::de::DeserializeOwned>(entries: &[zip::Entry], name: &str) -> AppResult<Option<T>> {
    match entries.iter().find(|e| e.name == name) {
        None => Ok(None),
        Some(e) => serde_json::from_slice(&e.data).map(Some).map_err(|err| broken(name, err)),
    }
}

/// zip の settings.json の `skin` に、その項目があるか（値が壊れていても、項目があれば true）
fn skin_field_in_zip(entries: &[zip::Entry], field: &str) -> bool {
    entries
        .iter()
        .find(|e| e.name == "settings.json")
        .and_then(|e| serde_json::from_slice::<serde_json::Value>(&e.data).ok())
        .map(|v| v.get("skin").and_then(|s| s.get(field)).is_some())
        .unwrap_or(false)
}

/// v3.9.0：zip の settings.json に、使う立ち絵の項目（`skin.avatar`）があるか
fn avatar_in_zip(entries: &[zip::Entry]) -> bool {
    skin_field_in_zip(entries, "avatar")
}

/// v3.10.0：zip の settings.json に、手で選んだ色の項目（`skin.colors`）があるか
fn colors_in_zip(entries: &[zip::Entry]) -> bool {
    skin_field_in_zip(entries, "colors")
}

/// v3.11.0：zip の settings.json に、手で入れたアイコンの項目（`skin.icons`）があるか
fn icons_in_zip(entries: &[zip::Entry]) -> bool {
    skin_field_in_zip(entries, "icons")
}

/// 読み込んだ設定・報告・ライブラリのフォルダ（`import` の戻り値）
pub type ImportedParts = (AppSettings, BackupReport, Vec<(String, bool)>);

/// 読み込み。設定は戻り値で返し、呼び出し側が保存・反映する。
/// ライブラリのフォルダは記録だけ足す（取り込み直しは呼び出し側が行う）。
///
/// v3.1.1：中身を全部確かめてから、背景・DB に書く。`settings.json` が無い・壊れている、
/// ほかの JSON が壊れているときは、何も変えずにエラーを返す（ペネトレーションテスト v3.0.2 の13）
pub fn import(db: &Db, src: &Path, bg_dir: &Path, dirs: &Dirs) -> AppResult<ImportedParts> {
    let r = import_full(db, src, bg_dir, dirs)?;
    Ok((r.settings, r.report, r.folders))
}

/// 読み込み（v3.8.0：出力先の設定も返す）
///
/// v3.13.1：断るときの知らせ（エラーの `detail`）は、返す前に着せ替えの取り込みと同じ網（`skins::manifest::guard`）に通す。
/// zip の中の名前（`zip::read` が `shown_name` を通して入れる）・JSON の読み違いの文（zip の中の値が入ることがある）・選んだ zip の
/// ファイルのパスを含めて、見えない文字・制御文字は `[U+XXXX]` にし、512 文字で切る（docs\着せ替え_仕様.md 3章）。
/// 3.13.0 までは、zip の中の名前や値がそのまま画面の知らせに出ていた
pub fn import_full(db: &Db, src: &Path, bg_dir: &Path, dirs: &Dirs) -> AppResult<Imported> {
    crate::skins::manifest::guard(import_full_inner(db, src, bg_dir, dirs))
}

fn import_full_inner(db: &Db, src: &Path, bg_dir: &Path, dirs: &Dirs) -> AppResult<Imported> {
    use std::io::Read;
    let f = fs::File::open(src).map_err(|e| AppError::from_io(&e, src))?;
    let mut bytes = Vec::new();
    f.take(zip::MAX_ZIP_BYTES + 1).read_to_end(&mut bytes).map_err(|e| AppError::from_io(&e, src))?;
    let entries = match zip::read_bytes(&bytes, &wanted) {
        Ok(e) => e,
        // v3.15.0：スキンの zip（エクスプローラーで圧縮したものなど）を選んだときは、何が起きたかが分かる種別で断る
        Err(_) if looks_like_skin_zip(&bytes) => return Err(AppError::new(ErrorKind::SettingsZipIsSkin, String::new())),
        Err(e) => return Err(AppError::new(ErrorKind::UnsupportedFormat, format!("{}: {e}", src.display()))),
    };
    // v3.15.0：設定の目印（manifest.json）が無く、スキンの zip に見える（アプリが書き出したスキンの zip は無圧縮なので、読むだけなら読める）
    if !entries.iter().any(|e| e.name == "manifest.json") && looks_like_skin_zip(&bytes) {
        return Err(AppError::new(ErrorKind::SettingsZipIsSkin, String::new()));
    }
    drop(bytes);
    import_entries(db, &entries, bg_dir, dirs)
}

/// v3.14.0：tag_edits.json を読んで確かめる（無ければ None）。印のビットが 1〜127（7項目）の外なら、zip 全体を断る
fn tag_edits_entry(entries: &[zip::Entry]) -> AppResult<Option<Vec<(String, i64)>>> {
    let Some(rows) = json_entry::<Vec<TagEditOut>>(entries, TAG_EDITS)? else { return Ok(None) };
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        if r.fields <= 0 || r.fields & !db::tracks::MANUAL_EDIT_FIELDS_ALL != 0 {
            return Err(broken(TAG_EDITS, format!("unknown fields {}", r.fields)));
        }
        out.push((r.path, r.fields));
    }
    Ok(Some(out))
}

/// zip の中身から読み込む（テストは zip のファイルを作らずにここを呼べる）
pub(crate) fn import_entries(db: &Db, entries: &[zip::Entry], bg_dir: &Path, dirs: &Dirs) -> AppResult<Imported> {
    let manifest: Manifest = json_entry(entries, "manifest.json")?
        .ok_or_else(|| AppError::new(ErrorKind::UnsupportedFormat, "manifest.json missing"))?;
    if manifest.format_version > FORMAT_VERSION {
        return Err(AppError::new(
            ErrorKind::UnsupportedFormat,
            format!("format version {}", manifest.format_version),
        ));
    }
    let settings: AppSettings = json_entry(entries, "settings.json")?
        .ok_or_else(|| AppError::new(ErrorKind::UnsupportedFormat, "settings.json missing"))?;
    // v3.9.0：使う立ち絵の選択は zip の値を使う（整える前の値。値があって壊れていれば `skin`。store::de_avatar）。
    // 値が無い（3.8.1 までの zip。`skin` の項目ごと無い zip も）は None。有る無しは JSON の項目で見る（読んだ形では既定の値と見分けられないため）
    let zip_avatar = avatar_in_zip(entries).then(|| settings.skin.avatar.clone());
    // v3.10.0：手で選んだ色も同じく、項目があれば zip の値（15 個の名前と決まった値の形だけ残す。オブジェクトでなければ空）。
    // 項目が無い（3.9.1 までの zip）は None で、この PC の手の色を変えない
    let zip_colors = colors_in_zip(entries).then(|| crate::skins::colors::normalize(&settings.skin.colors));
    // v3.11.0：手で入れたアイコンも同じく、項目があれば zip の値（入れられる枠と形式だけ残す。オブジェクトでなければ空）。
    // 項目が無い（3.10.0 までの zip）は None で、この PC の手のアイコンを変えない
    let zip_icons = icons_in_zip(entries).then(|| crate::skins::icons::normalize(&settings.skin.icons));
    let folders: Vec<FolderOut> = json_entry(entries, "library.json")?.unwrap_or_default();
    let favs: Vec<String> = json_entry(entries, "favorites.json")?.unwrap_or_default();
    let pls: Vec<PlaylistOut> = json_entry(entries, "playlists.json")?.unwrap_or_default();
    // v3.8.0：出力先の設定も、何かを書く前に全部確かめる（外れた値があれば zip 全体を断る）
    let outputs = match entries.iter().find(|e| e.name == "outputs.json") {
        None => None,
        Some(e) => Some(OutputsDoc::from_zip(&e.data).map_err(|err| broken("outputs.json", err))?),
    };
    // v3.14.0：手で直した印と立ち絵も、何かを書く前に全部確かめる（立ち絵は画像を最後まで復号する。1体でも落ちれば zip 全体を断る）
    let tag_edits = tag_edits_entry(entries)?;
    // v3.15.0：歌詞（原文の決まり・補正の範囲）・スキンの目録・手で入れたアイコン（画像を最後まで復号する）も、何かを書く前に確かめる。
    // スキンの中身（画像の復号）は、スキンの取り込みと同じ関数で、一時の場所に書きながら確かめる（`skin_zip::replace_all`。落ちれば何も変えていない）
    let lyrics = lyrics_entry(entries)?;
    let planned_skins = skin_zip::plan_import(entries)?;
    let planned_icons = icon_zip::plan_import(entries)?;
    let planned = avatar_zip::plan_import(entries)?;
    if planned_skins.is_some() {
        skin_zip::check_target(dirs)?;
    }
    if planned_icons.is_some() {
        icon_zip::check_target(dirs)?;
    }
    if planned.is_some() {
        avatar_zip::check_target(dirs)?;
    }
    // v3.15.0：使うスキンは、zip を書き出したときに当てていたスキン（zip に入っていれば）。入っていなければ既定の見た目（知らせる）
    let zip_active = planned_skins.as_ref().map(|p| {
        let id = settings.skin.active_skin_id.clone();
        if id == BUILTIN_ID || p.contains(&id) {
            (id, false)
        } else {
            (BUILTIN_ID.to_string(), true)
        }
    });
    // v3.15.1：フォルダを入れ替えるときは、先に控えを書く（入れ替えたあと DB を確定させる前に落ちたら、次の起動で入れ替えを戻すため。
    // settings::journal）。書けなければ、まだ何も変えていないので、そのまま断る
    let places: Vec<crate::settings::swap::Place<'_>> = [
        planned_skins.is_some().then(|| skin_zip::place(dirs)),
        planned_icons.is_some().then(|| icon_zip::place(dirs)),
        planned.is_some().then(|| avatar_zip::place(dirs)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let journal = if places.is_empty() { None } else { Some(Journal::begin(dirs, &places)?) };
    let token = journal.as_ref().map(|j| j.token().to_string()).unwrap_or_else(crate::skins::package::new_token);
    // 入れ替える（スキン → 手で入れたアイコン → 立ち絵。ここが最初に書く段。スキンは取り込みと同じ確かめに落ちれば、まだ何も入れ替えていない）。
    // 途中で失敗したら、それまでの入れ替えを戻す。このあとの段（DB）が失敗しても、全部戻す
    let mut swaps = Swaps::default();
    if let Err(e) = swaps.run(dirs, planned_skins.as_ref(), planned_icons.as_ref(), planned.as_ref(), &token) {
        return Err(give_up(&mut swaps, journal, e));
    }
    let zip_icon_set = planned_icons.as_ref().map(|p| p.icons());
    // v3.15.1：DB（フォルダ・お気に入り・プレイリスト・手で直した印・歌詞・設定）は1つのトランザクション。控えがあれば、同じトランザクションで
    // 「この読み込みが確定した」印も書く。失敗すれば DB は読み込み前のまま（トランザクションごと捨てる）で、入れ替えも戻す
    let rest = write_rest(
        db,
        entries,
        bg_dir,
        Parsed { settings, zip_avatar, zip_colors, zip_icons, zip_icon_set, zip_active, folders, favs, pls, tag_edits, lyrics },
        journal.as_ref().map(|j| j.token()),
    );
    #[cfg(test)]
    if rest.is_ok() && crash::here("after-commit") {
        // テスト用：DB を確定させたあと、控えを消す前に落ちた形（退けた前のものも、控えも残す）
        std::mem::forget(std::mem::take(&mut swaps));
        return Err(AppError::other("crashed after the commit (test)"));
    }
    match rest {
        Ok((settings, mut report, folder_list)) => {
            if let Some(j) = journal {
                j.finish();
            }
            report.outputs = outputs.is_some();
            report.avatars_replaced = planned.is_some();
            report.avatars = planned.as_ref().map(|p| p.len()).unwrap_or(0);
            report.skins_replaced = planned_skins.is_some();
            report.skins = planned_skins.as_ref().map(|p| p.len()).unwrap_or(0);
            report.icons_replaced = planned_icons.is_some();
            report.icons = planned_icons.as_ref().map(|p| p.len()).unwrap_or(0);
            Ok(Imported {
                settings,
                report,
                folders: folder_list,
                outputs,
                replaced_avatars: swaps.avatars.take(),
                replaced_skins: swaps.skins.take(),
                replaced_icons: swaps.icons.take(),
            })
        }
        Err(e) => Err(give_up(&mut swaps, journal, e)),
    }
}

/// v3.15.1：読み込みの失敗の後始末。入れ替えを戻し（`Swaps::rollback_after`）、控えを消す（戻せなかったものがあっても消す。3.15.0 と同じく
/// `SettingsRollbackFailed` で知らせ、次の起動では戻さない：そのあと使う人が入れたスキンなどを、起動で消さないため）
fn give_up(swaps: &mut Swaps, journal: Option<Journal>, e: AppError) -> AppError {
    #[cfg(test)]
    if crash::here("fail") {
        // テスト用：その場で落ちた形（入れ替えを戻さず、控えも残す。退けた前のものも消さない）
        std::mem::forget(std::mem::take(swaps));
        return e;
    }
    let e = swaps.rollback_after(e);
    if let Some(j) = journal {
        j.finish();
    }
    e
}

/// テスト用：読み込みの途中でアプリが落ちた形を作る（この糸（スレッド）の次の読み込みだけ）
#[cfg(test)]
pub(crate) mod crash {
    use std::cell::Cell;
    thread_local! {
        static AT: Cell<Option<&'static str>> = const { Cell::new(None) };
    }
    /// `"before-commit"`：DB に全部書いたあと、確定させる前に落ちる。`"after-commit"`：確定させたあと、控えを消す前に落ちる。
    /// `"fail"`：次に失敗したところで落ちる（入れ替えの名前の変えの間で止める `swap::tests::stop_between_renames_next` と組み合わせる）
    pub(crate) fn next(stage: &'static str) {
        AT.with(|c| c.set(Some(stage)));
    }
    pub(crate) fn here(stage: &str) -> bool {
        AT.with(|c| {
            if c.get() == Some(stage) {
                c.set(None);
                true
            } else {
                false
            }
        })
    }
}

/// v3.15.0：読み込みで入れ替えたフォルダ（戻すときは入れ替えた逆の順に戻す）
#[derive(Default)]
struct Swaps {
    skins: Option<Replaced>,
    icons: Option<Replaced>,
    avatars: Option<ReplacedAvatars>,
}

impl Swaps {
    fn run(
        &mut self,
        dirs: &Dirs,
        skins: Option<&skin_zip::Planned>,
        icons: Option<&icon_zip::Planned>,
        avatars: Option<&avatar_zip::Planned>,
        token: &str,
    ) -> AppResult<()> {
        if let Some(p) = skins {
            self.skins = Some(skin_zip::replace_all(dirs, p, APP_VERSION, token)?);
        }
        if let Some(p) = icons {
            self.icons = Some(icon_zip::replace_all(dirs, p, token)?);
        }
        if let Some(p) = avatars {
            self.avatars = Some(avatar_zip::replace_all(dirs, p, token)?);
        }
        Ok(())
    }

    /// 入れ替えたものを逆の順に全部戻す。戻せなかったものの名前を返す
    fn rollback(&mut self) -> Vec<&'static str> {
        let mut failed = vec![];
        for (label, r) in [("avatars", self.avatars.take()), ("manual icons", self.icons.take()), ("skins", self.skins.take())] {
            if let Some(r) = r {
                if !r.rollback() {
                    failed.push(label);
                }
            }
        }
        failed
    }

    /// 失敗した読み込みの後始末（検査 1 回目 N3）。全部戻せたら元のエラーのまま。戻せなかったものがあれば、混ざった形が残っていることを
    /// 画面の知らせで伝える種別（`SettingsRollbackFailed`）にし、詳しいところに戻せなかったものと元の失敗を入れる（前はログにしか残らず、
    /// 元のエラーの文だけが出ていた）
    fn rollback_after(&mut self, e: AppError) -> AppError {
        let failed = self.rollback();
        if failed.is_empty() {
            return e;
        }
        tracing::warn!("settings import: could not put back {failed:?} after {:?}", e.kind);
        AppError::new(ErrorKind::SettingsRollbackFailed, format!("not put back: {}; first failure: {:?}: {}", failed.join(", "), e.kind, e.detail))
    }
}

/// 確かめ終えた zip の中身（`write_rest` に渡す）
struct Parsed {
    settings: AppSettings,
    zip_avatar: Option<String>,
    zip_colors: Option<crate::skins::colors::Colors>,
    zip_icons: Option<crate::skins::icons::Icons>,
    /// v3.15.0：手で入れたアイコンの画像の目録があれば、その枠（`zip_icons` より先に使う）
    zip_icon_set: Option<crate::skins::icons::Icons>,
    /// v3.15.0：スキンの目録があれば、使うスキン（id と、書き出したときのスキンが zip に無くて既定にしたか）
    zip_active: Option<(String, bool)>,
    folders: Vec<FolderOut>,
    favs: Vec<String>,
    pls: Vec<PlaylistOut>,
    tag_edits: Option<Vec<(String, i64)>>,
    lyrics: Option<Vec<db::lyrics::ImportLyrics>>,
}

/// 確かめたあとの書き込み（背景・ライブラリのフォルダ・お気に入り・プレイリスト・手で直した印・設定）。v3.14.0 で import_entries から分けた
/// （立ち絵の入れ替えのあとに走り、失敗したら呼び出し側が入れ替えを戻す）。
/// v3.15.1：DB の書き込み（フォルダ・お気に入り・プレイリスト・手で直した印・歌詞・設定）を1つのトランザクションにした（3.1.1 から、途中で失敗すると
/// そこまで書いた分が残っていた）。`token` があれば（フォルダを入れ替えたとき）、同じトランザクションで「この読み込みが確定した」印
/// （`journal::DB_KEY`）も書く。背景の画像はファイルなのでトランザクションの外（使うのは設定を書いたときだけ。失敗しても設定は前の背景を指したまま）
fn write_rest(db: &Db, entries: &[zip::Entry], bg_dir: &Path, parsed: Parsed, token: Option<&str>) -> AppResult<ImportedParts> {
    let Parsed { mut settings, zip_avatar, zip_colors, zip_icons, zip_icon_set, zip_active, folders, favs, pls, tag_edits, lyrics } = parsed;
    let mut report = BackupReport::default();
    // 背景画像：zip から取り出し、画像として最後まで読めるものだけを、自前の名前でデータフォルダへ（v3.1.1 の6）
    if let Some(name) = settings.background.path.take() {
        if let Some(e) = entries.iter().find(|e| e.name == name && name.starts_with("background/")) {
            match artwork::store_image_bytes(&e.data, bg_dir, "bg", &name) {
                Ok(dest) => {
                    settings.background.path = Some(dest.to_string_lossy().into_owned());
                    report.background = true;
                }
                Err(err) => {
                    tracing::warn!("settings import: background rejected: {}", err.detail);
                    report.background_rejected = true;
                }
            }
        }
    }
    let mut settings = settings.sanitize();
    // v3.1.0：「歌詞をネットから取る」は、読み込んだ値を使わず常にオフにする。
    // 他人から受け取った zip で、気づかないうちに通信がオンにならないように（オンにするのは設定画面でだけ）
    settings.lyrics_online = false;
    // v3.3.0：行の「ごみ箱へ移す」ボタンも同じ。曲ファイルを動かす操作のボタンなので、受け取った zip で気づかないうちに行に出ないように
    settings.ui.trash_button = false;
    // ライブラリのフォルダ。v3.1.1（ペネトレーションテスト v3.0.2 の5）：ネットワーク上の場所は入れない
    // （記録すると、起動時の再走査などで SMB の接続が出る）。判定は文字とドライブの種類だけで、そこへはつながない
    let (folders, rejected): (Vec<FolderOut>, Vec<FolderOut>) =
        folders.into_iter().partition(|fo| localpath::is_local(Path::new(&fo.path)));
    report.folders_rejected = rejected.len();
    if !rejected.is_empty() {
        tracing::warn!("settings import: {} network folder(s) were not added", rejected.len());
    }
    report.folders = folders.len();
    // v3.2.0：着せ替えの設定は読み込まない（スキンそのものは zip に入らず、別の PC には無いことがあるため）。
    // v3.15.0：ただしスキンの目録のある zip では、使うスキンも zip の値にする（スキンも置き換えたので。下の zip_active）。大きさなどは今もこの PC のまま。
    // v3.10.0：ただし手で選んだ色は zip の値にする（下。値そのものが入っていて、ファイルに頼らないため）。
    // v3.9.0：ただし使う立ち絵の選択は zip の値にする（3.13.1 までは立ち絵の画像は zip に入らなかった。v3.14.0 から入り、置き換える）。
    // - 値が無い（3.8.1 までの zip）：この PC の今の選択を変えない（3.8.1 で「立ち絵を出す」を切っていた人に出てしまわないように）
    // - 値があって壊れている（形の違う文字・文字でない値）：「スキンの立ち絵」（store::de_avatar と normalize_choice）
    // - この PC に無い立ち絵・スキンを指していたら、呼び出し側（skins::runtime::after_settings_import）が「スキンの立ち絵」に戻す（ここではファイルを見ない）
    let mut skin = store::load(db).skin;
    if let Some(v) = zip_avatar {
        skin.set_avatar(&v);
    }
    // v3.10.0：手で選んだ色（Dark・Light 共通の1組）。zip に項目があれば置き換え、無ければこの PC のまま
    if let Some(c) = zip_colors {
        skin.colors = c;
    }
    // v3.11.0：手で入れたアイコン（どの枠に入れたか）。zip に項目があれば置き換え、無ければこの PC のまま。
    // 画像は zip に入らないので、この PC に無い枠は after_settings_import が外す。
    // v3.15.0：画像の目録のある zip では、画像を入れ替えたので、目録のとおり（settings.json の skin.icons より先）
    if let Some(i) = zip_icon_set.or(zip_icons) {
        skin.icons = i;
    }
    // v3.15.0：使うスキン（スキンを置き換えたときだけ）
    if let Some((id, missing)) = zip_active {
        skin.active_skin_id = id;
        report.skin_active_missing = missing;
    }
    settings.skin = skin;
    // v3.15.1：ここから DB。1つのトランザクションで書き、全部書けたら確定させる。途中で失敗したら、トランザクションごと捨てる
    // （`tx` を確定させずに手放すと、SQLite が書いた分を全部取り消す。アプリが落ちたときも、次に開いたときに同じく取り消される）
    let mut conn = db.writer();
    let tx = conn.transaction()?;
    // ライブラリのフォルダ（3.15.0 までは書けなくても黙って続けていた。v3.15.1 から、書けなければ読み込み全体を断る）
    for fo in &folders {
        tx.execute(
            "INSERT OR IGNORE INTO library_folders (path, recursive, added_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![fo.path, fo.recursive as i64, db::now_ms()],
        )?;
    }
    // お気に入り
    let applied = db::tracks::set_favorite_by_paths_in(&tx, &favs)?;
    report.favorites = applied;
    report.favorites_missing = favs.len().saturating_sub(applied);
    // プレイリスト（同じ名前があれば「（読み込み）」を付けて別に作る）
    let existing: Vec<String> = db::playlists::names_in(&tx)?;
    for p in pls {
        let name = if existing.contains(&p.name) {
            format!("{}（読み込み）", p.name)
        } else {
            p.name.clone()
        };
        let id = db::playlists::create_in(&tx, &name)?;
        let mut ids = vec![];
        for path in &p.paths {
            match db::tracks::id_by_path_in(&tx, path)? {
                Some(t) => ids.push(t),
                None => report.playlist_tracks_missing += 1,
            }
        }
        report.playlist_tracks += ids.len();
        db::playlists::add_tracks_in(&tx, id, &ids)?;
        report.playlists += 1;
    }
    // v3.14.0：手で直したタグの印。この PC のライブラリにある曲にだけ足す（前の印に OR。消さない）
    if let Some(marks) = &tag_edits {
        let (applied, missing) = db::tracks::add_manual_edits_by_paths_in(&tx, marks)?;
        report.tag_edits = applied;
        report.tag_edits_missing = missing;
    }
    // v3.15.0：歌詞。この PC のライブラリにある同じパスの曲に入れる（もう歌詞があれば zip の歌詞で上書き）
    if let Some(rows) = &lyrics {
        let (applied, missing) = db::lyrics::import_by_paths_in(&tx, rows)?;
        report.lyrics = applied;
        report.lyrics_missing = missing;
    }
    store::save_in(&tx, &settings)?;
    // v3.15.1：フォルダを入れ替えたときは、この読み込みが確定した印（控えの印）も同じトランザクションで書く（settings::journal）
    if let Some(t) = token {
        db::settings::set_in(&tx, journal::DB_KEY, &serde_json::Value::String(t.to_string()))?;
    }
    #[cfg(test)]
    if crash::here("before-commit") {
        // テスト用：全部書いたあと、確定させる前に落ちた形（tx は確定させずに手放すので取り消される。入れ替えは呼び出し側が戻さずに残す）
        crash::next("fail");
        return Err(AppError::other("crashed before the commit (test)"));
    }
    tx.commit()?;
    drop(conn);
    let folder_list = folders.into_iter().map(|f| (f.path, f.recursive)).collect();
    Ok((settings, report, folder_list))
}

#[cfg(test)]
#[path = "backup_tests_v3_14.rs"]
mod tests_v3_14;

#[cfg(test)]
#[path = "backup_tests_v3_15.rs"]
mod tests_v3_15;

#[cfg(test)]
#[path = "backup_tests_v3_15_1.rs"]
mod tests_v3_15_1;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tracks::{upsert, TrackInfo};

    /// v3.14.0：着せ替えの置き場所（テストごとに別の空のデータフォルダ）。書き出しは立ち絵の目録（0 体）を入れ、読み込みはここを置き換える
    fn nd() -> Dirs {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let d = crate::test_tmp().join(format!("plp-backup-nd-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Dirs::new(&d)
    }

    #[test]
    fn export_then_import_into_fresh_db() {
        let tmp = crate::test_tmp().join(format!("plp-backup-{}", std::process::id()));
        let bg_dir = tmp.join("a-backgrounds");
        fs::create_dir_all(&bg_dir).unwrap();
        let bg = bg_dir.join("bg-1.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&bg).unwrap();

        let a = Db::open_memory("backup_a").unwrap();
        let (t1, _) = upsert(&a.writer(), &TrackInfo { path: "C:/m/1.mp3".into(), ..Default::default() }).unwrap();
        let (t2, _) = upsert(&a.writer(), &TrackInfo { path: "C:/m/2.mp3".into(), ..Default::default() }).unwrap();
        db::tracks::set_favorite(&a, &[t2], true).unwrap();
        let pl = db::playlists::create(&a, "朝").unwrap();
        db::playlists::add_tracks(&a, pl, &[t1, t2]).unwrap();
        let mut s = AppSettings::default();
        s.theme = "light".into();
        s.ui.lyrics_row = false;
        s.lyrics_online = true;
        // v3.3.0：隠した再生バーのボタン・サイドバーの項目は、書き出し・読み込みに入る。ごみ箱のボタンは読み込むとオフ
        s.ui.player_buttons.insert("shuffle".into(), false);
        s.ui.player_buttons.insert("lyricsRow".into(), false);
        s.ui.sidebar_items.insert("genre".into(), false);
        s.ui.sidebar_items.insert("playlists".into(), false);
        s.ui.trash_button = true;
        s.ui.settings_tabs = vec!["app".into(), "display".into()];
        // v3.4.0：コンパクト表示とサイドバーのアイコンの大きさも、書き出し・読み込みに入る
        s.ui.compact_list = "always".into();
        s.ui.sidebar_icon_px = 26;
        // v3.5.0：曲一覧の列のアーティストも、書き出し・読み込みに入る
        s.ui.columns.insert("artist".into(), false);
        s.background.path = Some(bg.to_string_lossy().into_owned());
        let zip_path = tmp.join("backup.zip");
        let r = export(&a, &s, &bg_dir, &nd(), &zip_path).unwrap();
        assert_eq!(r.playlists, 1);
        assert!(r.background);

        // 別の PC：1.mp3 だけがある
        let b = Db::open_memory("backup_b").unwrap();
        upsert(&b.writer(), &TrackInfo { path: "C:/m/1.mp3".into(), ..Default::default() }).unwrap();
        let (s2, r2, _) = import(&b, &zip_path, &tmp.join("bgs"), &nd()).unwrap();
        assert_eq!(s2.theme, "light");
        // v3.0.2：流れる歌詞の列のオン・オフも書き出し・読み込みに入る
        assert!(!s2.ui.lyrics_row);
        // v3.1.0：書き出しには入るが、読み込みでは常にオフ（オンの zip でも）
        assert!(std::str::from_utf8(&zip::read(&mut fs::File::open(&zip_path).unwrap(), &|_| true).unwrap().into_iter().find(|e| e.name == "settings.json").unwrap().data).unwrap().contains("\"lyricsOnline\": true"));
        assert!(!s2.lyrics_online);
        assert!(!store::load(&b).lyrics_online);
        assert_eq!(s2.ui.player_buttons.get("shuffle"), Some(&false));
        assert_eq!(s2.ui.player_buttons.get("lyricsRow"), Some(&false));
        assert_eq!(s2.ui.player_buttons.get("repeat"), Some(&true));
        assert_eq!(s2.ui.sidebar_items.get("genre"), Some(&false));
        assert_eq!(s2.ui.sidebar_items.get("playlists"), Some(&false));
        assert_eq!(s2.ui.sidebar_items.get("all"), Some(&true));
        assert!(!s2.ui.trash_button);
        assert_eq!(s2.ui.settings_tabs, vec!["app", "display"]);
        assert_eq!(s2.ui.compact_list, "always");
        assert_eq!(s2.ui.sidebar_icon_px, 26);
        assert_eq!(store::load(&b).ui.compact_list, "always");
        assert_eq!(store::load(&b).ui.sidebar_icon_px, 26);
        assert_eq!(s2.ui.columns.get("artist"), Some(&false));
        assert_eq!(store::load(&b).ui.columns.get("artist"), Some(&false));
        assert_eq!(s2.ui.columns.get("album"), Some(&true));
        let bg2 = Path::new(s2.background.path.as_ref().unwrap());
        assert!(bg2.exists());
        // v3.1.1：取り出した背景は自前の名前（bg-<鍵>.png）
        assert!(bg2.file_name().unwrap().to_string_lossy().starts_with("bg-"));
        assert!(bg2.starts_with(tmp.join("bgs")));
        assert_eq!(r2.playlists, 1);
        assert_eq!(r2.playlist_tracks, 1);
        assert_eq!(r2.playlist_tracks_missing, 1);
        assert_eq!(r2.favorites_missing, 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// 4段目（プラグインの仕様 5.1・5.5・10.1）：書き出した zip に、プラグインの並び・プリセット・一覧・状態が入らない。
    /// 読み込んでも、この PC の並び・状態・プリセットは変わらない
    #[test]
    fn plugins_are_neither_exported_nor_changed_by_import() {
        use crate::plugins::store as ps;
        let tmp = tmp_dir("plugins");
        let a = Db::open_memory("backup_plugins_a").unwrap();
        let blob = crate::plugins::wire::StateBlob { component: "UExVR0lO".into(), controller: None };
        let sid = ps::state_put(&a, None, &blob).unwrap();
        let mut doc = ps::PluginsDoc { notice_seen: true, folders: vec![r"D:\VST3".into()], ..Default::default() };
        let item = ps::ChainItem {
            cid: "000000000000000000000000000000AA".into(),
            path: r"C:\VST3\A.vst3".into(),
            name: "MarkerName".into(),
            vendor: "v".into(),
            version: "1".into(),
            bypass: false,
            strong_reset: false,
            state_id: Some(sid),
            uid: 0,
        };
        doc.chains.insert("default".into(), vec![item.clone()]);
        ps::save_doc(&a, &doc).unwrap();
        let presets = ps::PresetsDoc { presets: vec![ps::Preset { name: "PresetMarker".into(), saved_at: 1, items: vec![] }], ..Default::default() };
        ps::save_presets(&a, &presets).unwrap();
        ps::save_catalog(&a, &ps::CatalogDoc { scanned_at: 5, ..Default::default() }).unwrap();
        let zip_path = tmp.join("backup.zip");
        export(&a, &AppSettings::default(), &tmp.join("bgs"), &nd(), &zip_path).unwrap();
        let entries = zip::read(&mut fs::File::open(&zip_path).unwrap(), &|_| true).unwrap();
        for e in &entries {
            let text = String::from_utf8_lossy(&e.data);
            for needle in ["MarkerName", "PresetMarker", "UExVR0lO", "plugin_catalog", "plugin_presets", "noticeSeen", r"D:\VST3"] {
                assert!(!text.contains(needle), "{} contains {needle}", e.name);
            }
        }
        // 読み込む PC にも並びがある：読み込んでも変わらない
        let b = Db::open_memory("backup_plugins_b").unwrap();
        let sid_b = ps::state_put(&b, None, &blob).unwrap();
        let mut doc_b = ps::PluginsDoc::default();
        doc_b.chains.insert("default".into(), vec![ps::ChainItem { state_id: Some(sid_b), ..item }]);
        ps::save_doc(&b, &doc_b).unwrap();
        ps::save_presets(&b, &presets).unwrap();
        import(&b, &zip_path, &tmp.join("bgs2"), &nd()).unwrap();
        assert_eq!(ps::load_doc(&b), doc_b.sanitize());
        assert_eq!(ps::state_get(&b, sid_b), Some(blob));
        assert_eq!(ps::load_presets(&b, &mut Default::default()).presets.len(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = crate::test_tmp().join(format!("plp-backup-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn manifest() -> zip::Entry {
        zip::Entry { name: "manifest.json".into(), data: br#"{"app":"PL Player","formatVersion":1,"exportedAt":0}"#.to_vec() }
    }

    fn make_zip(dir: &Path, name: &str, entries: &[zip::Entry]) -> std::path::PathBuf {
        let p = dir.join(name);
        zip::write(&mut fs::File::create(&p).unwrap(), entries).unwrap();
        p
    }

    fn png_bytes() -> Vec<u8> {
        let mut v = vec![];
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([9, 9, 9])))
            .write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png)
            .unwrap();
        v
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の4）：背景のパスが backgrounds の外（ここではこのプロジェクトの Cargo.toml）を
    /// 指していても、その中身を zip に入れない
    #[test]
    fn export_ignores_background_outside_the_data_folder() {
        let tmp = tmp_dir("outside");
        let db = Db::open_memory("backup_outside").unwrap();
        let mut s = AppSettings::default();
        let secret = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        s.background.path = Some(secret.to_string_lossy().into_owned());
        let z = tmp.join("out.zip");
        let r = export(&db, &s, &tmp.join("backgrounds"), &nd(), &z).unwrap();
        assert!(!r.background);
        let entries = zip::read(&mut fs::File::open(&z).unwrap(), &|_| true).unwrap();
        assert!(entries.iter().all(|e| !e.name.starts_with("background/")));
        let settings = entries.iter().find(|e| e.name == "settings.json").unwrap();
        assert!(!String::from_utf8_lossy(&settings.data).contains("Cargo.toml"));
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.13.1：断るときの知らせ（detail）は、着せ替えの取り込みと同じ見え方。zip の中の名前・JSON の読み違いの文に入る
    /// zip の中の値に見えない文字があっても `[U+XXXX]` で出し、全体は 512 文字まで。何も変えない（3.13.0 までは、そのまま出ていた）
    #[test]
    fn rejected_zip_detail_is_shown_like_skins() {
        use crate::skins::manifest::DETAIL_MAX_CHARS;
        let tmp = tmp_dir("shown");
        let raw = |e: &AppError| e.detail.contains('\u{202E}') || e.detail.contains('\u{0007}') || e.detail.contains('\u{2028}');
        // zip の中の名前（同じ名前が2つ。取り出す名前なので、中身を読む前に断る）
        let long = format!("background/\u{202E}gnp.exe\u{0007}{}", "x".repeat(20_000));
        let z = make_zip(&tmp, "names.zip", &[manifest(), zip::Entry { name: long.clone(), data: vec![1] }, zip::Entry { name: long.clone(), data: vec![2] }]);
        let db = Db::open_memory("backup_shown_names").unwrap();
        let e = import(&db, &z, &tmp.join("bgs"), &nd()).err().unwrap();
        assert_eq!(e.kind, ErrorKind::UnsupportedFormat);
        assert!(!raw(&e), "raw characters leaked");
        assert!(e.detail.contains("duplicate entry") && e.detail.contains("[U+202E]") && e.detail.contains("[U+0007]"), "{}", e.detail.chars().take(200).collect::<String>());
        assert!(e.detail.chars().count() <= DETAIL_MAX_CHARS + 1, "{} chars", e.detail.chars().count());
        // 選んだ zip のファイルの場所は、今までどおり知らせに入る（ふつうの文字は変えない）
        assert!(e.detail.starts_with(&z.display().to_string()), "{}", e.detail.chars().take(200).collect::<String>());
        // JSON の読み違いの文に入る zip の中の値（manifest.json の formatVersion に文字）
        let z = make_zip(
            &tmp,
            "value.zip",
            &[zip::Entry { name: "manifest.json".into(), data: "{\"app\":\"PL Player\",\"formatVersion\":\"\u{202E}\u{2028}abc\",\"exportedAt\":0}".as_bytes().to_vec() }],
        );
        let e = import(&db, &z, &tmp.join("bgs"), &nd()).err().unwrap();
        assert_eq!(e.kind, ErrorKind::UnsupportedFormat);
        assert!(e.detail.starts_with("manifest.json is broken: "), "{}", e.detail);
        // JSON の部品は文字の値を `\u{202e}` の形で書くので、網を通しても同じ文字のまま（生の文字は出ない）
        assert!(!raw(&e) && e.detail.contains("\\u{202e}\\u{2028}abc"), "{}", e.detail);
        // 読めた zip は今までどおり（網を通しても変わらない）
        let z = make_zip(&tmp, "ok.zip", &[manifest(), zip::Entry { name: "settings.json".into(), data: b"{}".to_vec() }]);
        assert!(import(&db, &z, &tmp.join("bgs"), &nd()).is_ok());
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の13）：settings.json が壊れている・無い、ほかの JSON が壊れている zip は、
    /// 何も変えずにエラー（3.1.0 までは黙って既定値に戻していた）
    #[test]
    fn broken_json_stops_import_without_changes() {
        let tmp = tmp_dir("broken");
        let good_lib = zip::Entry { name: "library.json".into(), data: br#"[{"path":"C:\\Music","recursive":true}]"#.to_vec() };
        let good_pl = zip::Entry { name: "playlists.json".into(), data: br#"[{"name":"p","paths":[]}]"#.to_vec() };
        let cases = [
            ("settings-broken.zip", vec![manifest(), zip::Entry { name: "settings.json".into(), data: b"{\"theme\": ".to_vec() }, good_lib.clone(), good_pl.clone()]),
            ("settings-type.zip", vec![manifest(), zip::Entry { name: "settings.json".into(), data: br#"{"theme": 5}"#.to_vec() }, good_lib.clone(), good_pl.clone()]),
            ("settings-missing.zip", vec![manifest(), good_lib.clone(), good_pl.clone()]),
            ("playlists-broken.zip", vec![manifest(), zip::Entry { name: "settings.json".into(), data: b"{}".to_vec() }, good_lib.clone(), zip::Entry { name: "playlists.json".into(), data: b"[{".to_vec() }]),
        ];
        for (name, entries) in cases {
            let db = Db::open_memory(&format!("backup_broken_{name}")).unwrap();
            let z = make_zip(&tmp, name, &entries);
            let e = import(&db, &z, &tmp.join("bgs"), &nd()).err().unwrap_or_else(|| panic!("{name}: imported"));
            assert_eq!(e.kind, ErrorKind::UnsupportedFormat, "{name}");
            assert!(import::library_folders(&db).is_empty(), "{name}: folders added");
            assert!(db::playlists::list(&db).unwrap().is_empty(), "{name}: playlists added");
            assert!(db::settings::get(&db, "app").unwrap().is_none(), "{name}: settings saved");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の6）：zip の背景は画像として最後まで読めるものだけを、自前の名前で書く
    #[test]
    fn background_from_zip_must_be_an_image() {
        let tmp = tmp_dir("bgcheck");
        let bgs = tmp.join("bgs");
        let settings = |n: &str| zip::Entry {
            name: "settings.json".into(),
            data: format!(r#"{{"background":{{"path":"{n}"}}}}"#).into_bytes(),
        };
        // 画像でない（実行ファイルに見えるもの）・先頭だけ PNG のもの：書かない
        let mut half = png_bytes();
        half.truncate(20);
        for (i, data) in [b"MZ\x90\x00 this is not an image".to_vec(), half].into_iter().enumerate() {
            let db = Db::open_memory(&format!("backup_bg_bad_{i}")).unwrap();
            let z = make_zip(&tmp, &format!("bad{i}.zip"), &[manifest(), settings("background/evil.exe"), zip::Entry { name: "background/evil.exe".into(), data }]);
            let (s, r, _) = import(&db, &z, &bgs, &nd()).unwrap();
            assert!(!r.background && r.background_rejected, "{i}");
            assert!(s.background.path.is_none());
            assert!(!bgs.exists() || fs::read_dir(&bgs).unwrap().next().is_none(), "{i}: something was written");
        }
        // 本物の画像なら、名前が evil.exe でも bg-<鍵>.png で書く
        let db = Db::open_memory("backup_bg_good").unwrap();
        let z = make_zip(&tmp, "good.zip", &[manifest(), settings("background/evil.exe"), zip::Entry { name: "background/evil.exe".into(), data: png_bytes() }]);
        let (s, r, _) = import(&db, &z, &bgs, &nd()).unwrap();
        assert!(r.background && !r.background_rejected);
        let name = Path::new(s.background.path.as_ref().unwrap()).file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("bg-") && name.ends_with(".png"), "{name}");
        assert!(!bgs.join("evil.exe").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の5）：ライブラリのフォルダのうち、ネットワーク上の場所は入れない。
    /// 判定は文字だけで、そのパスには触らない（実在しない名前 .invalid とループバックを使うが、つながない）
    #[test]
    fn network_library_folders_are_not_added() {
        let tmp = tmp_dir("unc");
        let db = Db::open_memory("backup_unc").unwrap();
        let lib = r#"[{"path":"\\\\127.0.0.1\\share","recursive":true},{"path":"//pl-player-test.invalid/share","recursive":true},{"path":"\\\\?\\UNC\\pl-player-test.invalid\\s","recursive":true},{"path":"C:\\Music-plp-test","recursive":true}]"#;
        let z = make_zip(&tmp, "unc.zip", &[manifest(), zip::Entry { name: "settings.json".into(), data: b"{}".to_vec() }, zip::Entry { name: "library.json".into(), data: lib.as_bytes().to_vec() }]);
        let (_, r, folders) = import(&db, &z, &tmp.join("bgs"), &nd()).unwrap();
        assert_eq!(r.folders_rejected, 3);
        assert_eq!(r.folders, 1);
        assert_eq!(folders, vec![(r"C:\Music-plp-test".to_string(), true)]);
        assert_eq!(import::library_folders(&db), vec![(r"C:\Music-plp-test".to_string(), true)]);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.1.1（ペネトレーションテスト v3.0.2 の1）：重なりエントリの zip は、設定の読み込みでも断る
    #[test]
    fn overlapping_zip_is_refused_by_import() {
        let tmp = tmp_dir("bomb");
        let db = Db::open_memory("backup_bomb").unwrap();
        // settings.json を 500 回、同じデータで指す
        let mut one = Vec::new();
        zip::write(&mut one, &[zip::Entry { name: "settings.json".into(), data: vec![b' '; 64 * 1024] }]).unwrap();
        let local_len = 30 + 13 + 64 * 1024;
        let central = one[local_len..one.len() - 22].to_vec();
        let mut z = one[..local_len].to_vec();
        for _ in 0..500 {
            z.extend_from_slice(&central);
        }
        z.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        z.extend_from_slice(&[0, 0, 0, 0]);
        z.extend_from_slice(&500u16.to_le_bytes());
        z.extend_from_slice(&500u16.to_le_bytes());
        z.extend_from_slice(&((central.len() * 500) as u32).to_le_bytes());
        z.extend_from_slice(&(local_len as u32).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        let p = tmp.join("bomb.zip");
        fs::write(&p, &z).unwrap();
        assert_eq!(import(&db, &p, &tmp.join("bgs"), &nd()).unwrap_err().kind, ErrorKind::UnsupportedFormat);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.4.0：設定の zip の settings.json に、コンパクト表示・サイドバーのアイコンの大きさが無い（3.3.0 までの zip）なら既定。
    /// 知らない値・範囲の外の値・形の違う値は、その値だけを整えて読み込む（zip を断らない。ほかの設定は入る）。
    /// v3.8.0：3.7.0 までの zip の "narrow"（狭いときだけ）は、使わない＋「窓が狭いときは自動でコンパクトにする」オンで入る
    #[test]
    fn import_compact_list_and_sidebar_icon() {
        let tmp = tmp_dir("density");
        let cases: [(&str, &str, &str, bool, u32); 9] = [
            ("old", r#"{"theme":"light","ui":{"sidebarCollapsed":true}}"#, "off", false, 20),
            ("narrow", r#"{"theme":"light","ui":{"compactList":"narrow","sidebarIconPx":16}}"#, "off", true, 16),
            ("off", r#"{"theme":"light","ui":{"compactList":"off","sidebarIconPx":16}}"#, "off", false, 16),
            ("new", r#"{"theme":"light","ui":{"compactList":"off","compactAuto":true}}"#, "off", true, 20),
            ("unknown", r#"{"theme":"light","ui":{"compactList":"micro","sidebarIconPx":64}}"#, "off", false, 32),
            ("small", r#"{"theme":"light","ui":{"compactList":"always","sidebarIconPx":2}}"#, "always", false, 14),
            ("types", r#"{"theme":"light","ui":{"compactList":1,"sidebarIconPx":"28"}}"#, "off", false, 20),
            ("nulls", r#"{"theme":"light","ui":{"compactList":null,"sidebarIconPx":null,"compactAuto":null}}"#, "off", false, 20),
            ("auto-type", r#"{"theme":"light","ui":{"compactList":"always","compactAuto":"yes"}}"#, "always", false, 20),
        ];
        for (name, json, mode, auto, px) in cases {
            let db = Db::open_memory(&format!("backup_density_{name}")).unwrap();
            let z = make_zip(&tmp, &format!("{name}.zip"), &[manifest(), zip::Entry { name: "settings.json".into(), data: json.as_bytes().to_vec() }]);
            let (s, _, _) = import(&db, &z, &tmp.join("bgs"), &nd()).unwrap_or_else(|e| panic!("{name}: {}", e.detail));
            assert_eq!(s.theme, "light", "{name}");
            assert_eq!(s.ui.compact_list, mode, "{name}");
            assert_eq!(s.ui.compact_auto, auto, "{name}");
            assert_eq!(s.ui.sidebar_icon_px, px, "{name}");
            let saved = store::load(&db);
            assert_eq!(saved.ui.compact_list, mode, "{name}: saved");
            assert_eq!(saved.ui.compact_auto, auto, "{name}: saved");
            assert_eq!(saved.ui.sidebar_icon_px, px, "{name}: saved");
        }
        // 書き出した zip の settings.json に、画面と同じ名前で入る
        let a = Db::open_memory("backup_density_export").unwrap();
        let mut s = AppSettings::default();
        s.ui.compact_list = "off".into();
        s.ui.compact_auto = true;
        s.ui.sidebar_icon_px = 30;
        let z = tmp.join("export.zip");
        export(&a, &s, &tmp.join("no-bg"), &nd(), &z).unwrap();
        let entries = zip::read(&mut fs::File::open(&z).unwrap(), &|_| true).unwrap();
        let text = String::from_utf8(entries.into_iter().find(|e| e.name == "settings.json").unwrap().data).unwrap();
        assert!(text.contains("\"compactList\": \"off\"") && text.contains("\"sidebarIconPx\": 30"), "{text}");
        assert!(text.contains("\"compactAuto\": true"), "{text}");
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.5.0：曲一覧の列のアーティスト。3.4.0 までの zip（columns に artist が無い・columns が無い）はオンで読み込み、
    /// 切った値はそのまま入る。書き出した zip の settings.json に、画面と同じ名前で入る
    #[test]
    fn import_track_columns_artist() {
        let tmp = tmp_dir("columns");
        let cases: [(&str, &str, bool, bool); 4] = [
            ("old", r#"{"theme":"light","ui":{"columns":{"album":false,"genre":true,"duration":true,"favorite":true}}}"#, true, false),
            ("nocols", r#"{"theme":"light","ui":{"sidebarCollapsed":true}}"#, true, true),
            ("off", r#"{"theme":"light","ui":{"columns":{"artist":false,"album":true}}}"#, false, true),
            ("on", r#"{"theme":"light","ui":{"columns":{"artist":true}}}"#, true, true),
        ];
        for (name, json, artist, album) in cases {
            let db = Db::open_memory(&format!("backup_columns_{name}")).unwrap();
            let z = make_zip(&tmp, &format!("{name}.zip"), &[manifest(), zip::Entry { name: "settings.json".into(), data: json.as_bytes().to_vec() }]);
            let (s, _, _) = import(&db, &z, &tmp.join("bgs"), &nd()).unwrap_or_else(|e| panic!("{name}: {}", e.detail));
            assert_eq!(s.theme, "light", "{name}");
            assert_eq!(s.ui.columns.get("artist"), Some(&artist), "{name}");
            assert_eq!(s.ui.columns.get("album"), Some(&album), "{name}");
            let saved = store::load(&db);
            assert_eq!(saved.ui.columns.get("artist"), Some(&artist), "{name}: saved");
        }
        let a = Db::open_memory("backup_columns_export").unwrap();
        let mut s = AppSettings::default();
        s.ui.columns.insert("artist".into(), false);
        let z = tmp.join("export.zip");
        export(&a, &s, &tmp.join("no-bg"), &nd(), &z).unwrap();
        let entries = zip::read(&mut fs::File::open(&z).unwrap(), &|_| true).unwrap();
        let text = String::from_utf8(entries.into_iter().find(|e| e.name == "settings.json").unwrap().data).unwrap();
        assert!(text.contains("\"artist\": false"), "{text}");
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.2.0：設定の読み込みは着せ替えの設定を変えない（スキンそのものは zip に入らず、読み込む側の PC には無いことがある）。
    /// v3.15.0：スキンの欄（目録）のある zip では、使うスキンだけは zip の値になる（スキンも置き換えるので）。書き出したときのスキンが
    /// zip に無ければ（ここでは A に入っていない）既定の見た目にして知らせる。大きさ・次の起動の印などは、今までどおりこの PC の値のまま。
    /// 目録の無い zip（3.14.0 まで）では、使うスキンも含めて全部この PC の値のまま
    #[test]
    fn import_keeps_skin_settings_of_this_pc() {
        let tmp = tmp_dir("skin");
        let a = Db::open_memory("backup_skin_a").unwrap();
        let mut s = AppSettings::default();
        s.theme = "light".into();
        s.skin.active_skin_id = "from-other-pc".into();
        s.skin.character_visible = false;
        s.skin.character_scale = 1.25;
        s.skin.safe_mode_next_start = true;
        let zip_path = tmp.join("backup.zip");
        export(&a, &s, &tmp.join("no-bg"), &nd(), &zip_path).unwrap();

        let b = Db::open_memory("backup_skin_b").unwrap();
        let mut mine = AppSettings::default();
        mine.skin.active_skin_id = "quiet-paper".into();
        mine.skin.character_scale = 0.9;
        store::save(&b, &mine).unwrap();
        let (s2, r2, _) = import(&b, &zip_path, &tmp.join("bgs"), &nd()).unwrap();
        // ほかの設定は読み込む
        assert_eq!(s2.theme, "light");
        // 使うスキンは、zip に「from-other-pc」が入っていないので既定（知らせる）。ほかの着せ替えは、読み込む前のこの PC の値のまま
        let mut want = mine.skin.clone();
        want.active_skin_id = BUILTIN_ID.into();
        assert!(r2.skins_replaced && r2.skin_active_missing);
        assert_eq!(s2.skin, want);
        assert_eq!(store::load(&b).skin, want);
        // 目録の無い zip（3.14.0 まで）：使うスキンも、この PC の値のまま（返す値も、保存した値も）
        let old: Vec<zip::Entry> = zip::read(&mut fs::File::open(&zip_path).unwrap(), &wanted).unwrap().into_iter().filter(|e| !e.name.starts_with(skin_zip::PREFIX)).collect();
        let c = Db::open_memory("backup_skin_c").unwrap();
        store::save(&c, &mine).unwrap();
        let r3 = import_entries(&c, &old, &tmp.join("bgs"), &nd()).unwrap();
        assert!(!r3.report.skins_replaced && !r3.report.skin_active_missing && r3.replaced_skins.is_none());
        assert_eq!(r3.settings.skin, mine.skin);
        assert_eq!(store::load(&c).skin, mine.skin);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.9.0：使う立ち絵の選択は zip の値を使う（ほかの着せ替えの設定はこの PC の値のまま）。値が無い zip（3.8.1 まで）は
    /// この PC の今の選択を変えない。値があって壊れていれば「スキンの立ち絵」。立ち絵の画像は zip に入らない
    /// （この PC に無い立ち絵を指していたときに戻すのは skins::runtime::after_settings_import。決まりは skins::avatars::resolve のテスト）
    #[test]
    fn import_takes_avatar_choice_from_zip() {
        let tmp = tmp_dir("avatar");
        let mine_db = |tag: &str| {
            let b = Db::open_memory(tag).unwrap();
            let mut mine = AppSettings::default();
            mine.skin.active_skin_id = "quiet-paper".into();
            // v3.9.0：大きさの上限は 2.0。125% を超える値も、この PC の値のまま残る
            mine.skin.character_scale = 1.8;
            mine.skin.set_avatar("none");
            store::save(&b, &mine).unwrap();
            (b, mine)
        };
        // 3.9.0 の zip：選択が入る
        for v in ["avatar:0123456789abcdef", "skin:from-other-pc", "none", "skin"] {
            let a = Db::open_memory(&format!("backup_avatar_a_{v}")).unwrap();
            let mut s = AppSettings::default();
            s.skin.active_skin_id = "from-other-pc".into();
            s.skin.character_scale = 1.25;
            s.skin.set_avatar(v);
            let (entries, _) = export_entries(&a, &s, &tmp.join("no-bg"), &nd()).unwrap();
            let settings_json: serde_json::Value = serde_json::from_slice(&entries.iter().find(|e| e.name == "settings.json").unwrap().data).unwrap();
            assert_eq!(settings_json["skin"]["avatar"], v);
            // v3.14.0：立ち絵の欄は入る（この PC に立ち絵が無いので、目録だけ）
            assert_eq!(entries.iter().filter(|e| e.name.starts_with("avatars")).map(|e| e.name.as_str()).collect::<Vec<_>>(), vec![avatar_zip::INDEX_ENTRY]);
            let (b, mine) = mine_db(&format!("backup_avatar_b_{v}"));
            let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap();
            assert_eq!(r.settings.skin.avatar, v);
            assert_eq!(r.settings.skin.character_visible, v != "none");
            // v3.15.0：スキンの欄のある zip なので、使うスキンは zip の値（A に「from-other-pc」は入っていないので既定）
            assert_eq!(r.settings.skin.active_skin_id, BUILTIN_ID);
            assert_ne!(mine.skin.active_skin_id, BUILTIN_ID);
            assert!((r.settings.skin.character_scale - 1.8).abs() < 1e-6);
            assert!((store::load(&b).skin.character_scale - 1.8).abs() < 1e-6);
            assert_eq!(store::load(&b).skin.avatar, v);
        }
        // 値が無い zip（3.8.1 まで）：この PC の今の選択を変えない。この PC が「出さない」でも「作った立ち絵」でも、そのまま
        let old = br#"{"theme":"light","skin":{"activeSkinId":"from-other-pc","characterVisible":true,"characterScale":1.2,"safeModeNextStart":false}}"#;
        let no_skin_at_all = br#"{"theme":"light"}"#;
        for (i, json) in [&old[..], &no_skin_at_all[..]].into_iter().enumerate() {
            for mine_choice in ["none", "avatar:0123456789abcdef", "skin:quiet-paper", "skin"] {
                let (b, mine) = mine_db(&format!("backup_avatar_old_{i}_{mine_choice}"));
                let mut m = mine.clone();
                m.skin.set_avatar(mine_choice);
                store::save(&b, &m).unwrap();
                let entries = vec![manifest(), zip::Entry { name: "settings.json".into(), data: json.to_vec() }];
                let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap();
                assert_eq!(r.settings.theme, "light");
                assert_eq!(r.settings.skin.avatar, mine_choice, "{i}");
                assert_eq!(r.settings.skin.character_visible, mine_choice != "none");
                assert_eq!(r.settings.skin.active_skin_id, mine.skin.active_skin_id);
                assert_eq!(store::load(&b).skin, m.skin);
            }
        }
        // 値があって壊れている（形の違う文字・空の文字・文字でない値）→ スキンの立ち絵（この PC が「出さない」でも）
        let bad = br#"{"theme":"light","skin":{"avatar":"avatar:../../x"}}"#;
        let empty = br#"{"theme":"light","skin":{"avatar":""}}"#;
        let not_text = br#"{"theme":"light","skin":{"avatar":42}}"#;
        let null = br#"{"theme":"light","skin":{"avatar":null}}"#;
        for (i, json) in [&bad[..], &empty[..], &not_text[..], &null[..]].into_iter().enumerate() {
            let (b, mine) = mine_db(&format!("backup_avatar_bad_{i}"));
            let entries = vec![manifest(), zip::Entry { name: "settings.json".into(), data: json.to_vec() }];
            let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap();
            assert_eq!(r.settings.theme, "light");
            assert_eq!(r.settings.skin.avatar, "skin", "{i}");
            assert!(r.settings.skin.character_visible);
            assert_eq!(r.settings.skin.active_skin_id, mine.skin.active_skin_id);
            assert_eq!(store::load(&b).skin.avatar, "skin");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.10.0：手で選んだ色は zip に入り、読み込むと置き換わる（空の組の zip なら外れる）。項目の無い zip（3.9.1 まで・skin ごと無い）は
    /// この PC の手の色を変えない。値が壊れていても zip 全体は断らず、決まりに合う色だけを入れる（オブジェクトでなければ手の色なし）
    #[test]
    fn import_manual_colors_from_zip() {
        let tmp = tmp_dir("colors");
        let mine_db = |tag: &str| {
            let b = Db::open_memory(tag).unwrap();
            let mut mine = AppSettings::default();
            mine.skin.active_skin_id = "quiet-paper".into();
            mine.skin.set_avatar("none");
            mine.skin.colors.insert("--c-primary".into(), "#ffeedd".into());
            mine.skin.colors.insert("--c-hover".into(), "rgba(1, 2, 3, 0.5)".into());
            store::save(&b, &mine).unwrap();
            (b, mine)
        };
        // 書き出し：settings.json の skin.colors に、画面と同じ名前で入る
        let a = Db::open_memory("backup_colors_a").unwrap();
        let mut s = AppSettings::default();
        s.theme = "light".into();
        s.skin.colors.insert("--c-accent".into(), "#123456".into());
        s.skin.colors.insert("--c-panel-rgb".into(), "9, 8, 7".into());
        let (entries, _) = export_entries(&a, &s, &tmp.join("no-bg"), &nd()).unwrap();
        let j: serde_json::Value = serde_json::from_slice(&entries.iter().find(|e| e.name == "settings.json").unwrap().data).unwrap();
        assert_eq!(j["skin"]["colors"], serde_json::json!({"--c-accent": "#123456", "--c-panel-rgb": "9, 8, 7"}));
        // 読み込み：置き換わる（この PC の手の色は残らない）。スキン・立ち絵の選択はこの PC のまま（立ち絵は zip の値）
        let (b, mine) = mine_db("backup_colors_b");
        let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap();
        assert_eq!(r.settings.skin.colors, s.skin.colors);
        assert_eq!(store::load(&b).skin.colors, s.skin.colors);
        // v3.15.0：スキンの欄のある zip なので、使うスキンは zip の値（A は既定の見た目）
        assert_eq!(r.settings.skin.active_skin_id, BUILTIN_ID);
        assert_ne!(mine.skin.active_skin_id, BUILTIN_ID);
        assert_eq!(r.settings.theme, "light");
        // 手の色の無い PC から書き出した zip（空の組）：読み込むと手の色が外れる
        let (entries, _) = export_entries(&a, &AppSettings::default(), &tmp.join("no-bg"), &nd()).unwrap();
        let (b, _) = mine_db("backup_colors_empty");
        assert!(import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap().settings.skin.colors.is_empty());
        assert!(store::load(&b).skin.colors.is_empty());
        // 項目の無い zip（3.9.1 までの形・skin ごと無い形）：この PC の手の色を変えない
        let v391 = br#"{"theme":"light","skin":{"activeSkinId":"from-other-pc","avatar":"skin","characterVisible":true,"characterScale":1.2,"safeModeNextStart":false}}"#;
        let no_skin = br#"{"theme":"light"}"#;
        for (i, json) in [&v391[..], &no_skin[..]].into_iter().enumerate() {
            let (b, mine) = mine_db(&format!("backup_colors_old_{i}"));
            let entries = vec![manifest(), zip::Entry { name: "settings.json".into(), data: json.to_vec() }];
            let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap();
            assert_eq!(r.settings.theme, "light", "{i}");
            assert_eq!(r.settings.skin.colors, mine.skin.colors, "{i}");
            assert_eq!(store::load(&b).skin.colors, mine.skin.colors, "{i}");
        }
        // 値が壊れている：zip は断らない。決まりに合う色だけ入る・オブジェクトでなければ手の色なし
        let cases: [(&str, &[u8], &[(&str, &str)]); 5] = [
            ("mixed", br##"{"theme":"light","skin":{"colors":{"--c-bg":"#ABC","--c-primary":"red","--row-h":"#000000","--c-ok":5,"--c-panel-rgb":"1,2,3"}}}"##, &[("--c-bg", "#aabbcc"), ("--c-panel-rgb", "1, 2, 3")]),
            ("css", br##"{"theme":"light","skin":{"colors":{"--c-bg":"#000; background:url(https://example.invalid/x)"}}}"##, &[]),
            ("text", br##"{"theme":"light","skin":{"colors":"#000000"}}"##, &[]),
            ("null", br##"{"theme":"light","skin":{"colors":null}}"##, &[]),
            ("array", br##"{"theme":"light","skin":{"colors":[["--c-bg","#000000"]]}}"##, &[]),
        ];
        for (name, json, want) in cases {
            let (b, _) = mine_db(&format!("backup_colors_bad_{name}"));
            let entries = vec![manifest(), zip::Entry { name: "settings.json".into(), data: json.to_vec() }];
            let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap_or_else(|e| panic!("{name}: {}", e.detail));
            assert_eq!(r.settings.theme, "light", "{name}");
            let want: crate::skins::colors::Colors = want.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            assert_eq!(r.settings.skin.colors, want, "{name}");
            assert_eq!(store::load(&b).skin.colors, want, "{name}: saved");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    /// v3.11.0：手で入れたアイコンは立ち絵と同じ扱い。どの枠に入れたか（skin.icons）は zip に入り、画像は入らない。
    /// 読み込むと置き換わる（空の組なら外れる）。項目の無い zip（3.10.0 まで）ではこの PC のまま。壊れた値でも zip は断らない
    /// （この PC に画像の無い枠を外して知らせるのは skins::runtime::after_settings_import。決まりは skins::icons::resolve のテスト）。
    /// v3.15.0：画像も入るようになった（画像の目録 `icons/index.json` のある zip。tests_v3_15）。ここでは、目録の無い zip（3.14.0 まで）の
    /// 「選択だけが入る」決まりを見る（書き出した zip から目録と画像を外して読む）。この PC に画像の無い枠は、書き出さずに数える
    #[test]
    fn import_manual_icon_choice_from_zip() {
        let tmp = tmp_dir("icons");
        let icons_of = |pairs: &[(&str, &str, &str)]| {
            let mut i = crate::skins::icons::Icons::new();
            for (n, st, e) in pairs {
                crate::skins::icons::set(&mut i, n, st, Some(e));
            }
            i
        };
        let mine_db = |tag: &str| {
            let b = Db::open_memory(tag).unwrap();
            let mut mine = AppSettings::default();
            mine.skin.active_skin_id = "quiet-paper".into();
            mine.skin.icons = icons_of(&[("IconPause", "default", "gif")]);
            store::save(&b, &mine).unwrap();
            (b, mine)
        };
        let a = Db::open_memory("backup_icons_a").unwrap();
        let mut s = AppSettings::default();
        s.theme = "light".into();
        s.skin.icons = icons_of(&[("IconPlay", "default", "png"), ("IconStar", "filled", "webp"), ("AppTray", "default", "png")]);
        let (entries, rep) = export_entries(&a, &s, &tmp.join("no-bg"), &nd()).unwrap();
        let j: serde_json::Value = serde_json::from_slice(&entries.iter().find(|e| e.name == "settings.json").unwrap().data).unwrap();
        assert_eq!(j["skin"]["icons"], serde_json::json!({"AppTray": {"default": "png"}, "IconPlay": {"default": "png"}, "IconStar": {"filled": "webp"}}));
        // v3.15.0：A に画像が無いので、画像の欄は目録（0 個）だけで、3 枠を入れなかったと数える
        assert_eq!((rep.icons, rep.icons_skipped), (0, 3));
        assert_eq!(entries.iter().filter(|e| e.name.starts_with("icons")).map(|e| e.name.as_str()).collect::<Vec<_>>(), vec![icon_zip::INDEX_ENTRY]);
        // ここからは目録の無い zip（3.14.0 までの形）として読む
        let entries: Vec<zip::Entry> = entries.into_iter().filter(|e| !e.name.starts_with(icon_zip::PREFIX) && !e.name.starts_with(skin_zip::PREFIX)).collect();
        // 読み込み：置き換わる。スキンの選択はこの PC のまま（スキンの目録も外した、3.14.0 までの形）
        let (b, mine) = mine_db("backup_icons_b");
        let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap();
        assert_eq!(r.settings.skin.icons, s.skin.icons);
        assert_eq!(store::load(&b).skin.icons, s.skin.icons);
        assert_eq!(r.settings.skin.active_skin_id, mine.skin.active_skin_id);
        // 手のアイコンの無い PC から書き出した zip（空の組）：外れる（目録の無い形でも、目録のある形でも）
        let (with_index, _) = export_entries(&a, &AppSettings::default(), &tmp.join("no-bg"), &nd()).unwrap();
        let (b2, _) = mine_db("backup_icons_empty_index");
        assert!(import_entries(&b2, &with_index, &tmp.join("bgs"), &nd()).unwrap().settings.skin.icons.is_empty());
        let entries: Vec<zip::Entry> = with_index.into_iter().filter(|e| !e.name.starts_with(icon_zip::PREFIX)).collect();
        let (b, _) = mine_db("backup_icons_empty");
        assert!(import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap().settings.skin.icons.is_empty());
        // 項目の無い zip（3.10.0 までの形・skin ごと無い形）：この PC のまま
        let v3100 = br##"{"theme":"light","skin":{"activeSkinId":"from-other-pc","avatar":"skin","characterVisible":true,"characterScale":1.2,"safeModeNextStart":false,"colors":{"--c-bg":"#000000"}}}"##;
        let no_skin = br#"{"theme":"light"}"#;
        for (i, json) in [&v3100[..], &no_skin[..]].into_iter().enumerate() {
            let (b, mine) = mine_db(&format!("backup_icons_old_{i}"));
            let entries = vec![manifest(), zip::Entry { name: "settings.json".into(), data: json.to_vec() }];
            let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap();
            assert_eq!(r.settings.theme, "light", "{i}");
            assert_eq!(r.settings.skin.icons, mine.skin.icons, "{i}");
            assert_eq!(store::load(&b).skin.icons, mine.skin.icons, "{i}");
        }
        // 壊れた値：zip は断らない。入れられる枠と形式だけが入る・オブジェクトでなければ手のアイコンなし
        let cases: [(&str, &[u8], &[(&str, &str, &str)]); 4] = [
            ("mixed", br#"{"theme":"light","skin":{"icons":{"IconPlay":{"default":"PNG"},"IconStar":{"default":"png"},"IconNope":{"default":"png"},"IconNext":{"default":"exe"}}}}"#, &[("IconPlay", "default", "png")]),
            ("text", br#"{"theme":"light","skin":{"icons":"IconPlay"}}"#, &[]),
            ("null", br#"{"theme":"light","skin":{"icons":null}}"#, &[]),
            ("array", br#"{"theme":"light","skin":{"icons":[["IconPlay","default","png"]]}}"#, &[]),
        ];
        for (name, json, want) in cases {
            let (b, _) = mine_db(&format!("backup_icons_bad_{name}"));
            let entries = vec![manifest(), zip::Entry { name: "settings.json".into(), data: json.to_vec() }];
            let r = import_entries(&b, &entries, &tmp.join("bgs"), &nd()).unwrap_or_else(|e| panic!("{name}: {}", e.detail));
            assert_eq!(r.settings.skin.icons, icons_of(want), "{name}");
            assert_eq!(store::load(&b).skin.icons, icons_of(want), "{name}: saved");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    fn outputs_json(on: bool, delay: u32) -> serde_json::Value {
        serde_json::json!({
            "version": 1,
            "slots": [
                {"device": {"id": null, "name": ""}, "on": on, "delayMs": 0, "icon": null, "volume": {"normal": 1.0, "detail": 1.0}, "followMaster": true},
                {"device": {"id": "wasapi:{test-out-b}", "name": "テスト用スピーカー"}, "on": on, "delayMs": delay, "icon": "speaker", "volume": {"normal": 0.5, "detail": 0.25}, "followMaster": false},
                null
            ],
            "master": {"normal": 0.7, "detail": 0.4},
            "remembered": [{"key": "wasapi:{test-out-z}", "name": "外したテスト用デバイス", "delayMs": 12, "icon": null, "volume": {"normal": 1.0, "detail": 1.0}, "followMaster": true, "removedAt": 5}]
        })
    }

    /// v3.8.0：出力先の設定は outputs.json として書き出す（デバイス・覚えも全部）。表示のモードは入れない。
    /// 読み込むと全部オフで返り（一時停止は司令塔）、デバイス・音量・遅らせ量・アイコン・覚えは zip のとおり
    #[test]
    fn outputs_round_trip_and_import_all_off() {
        let a = Db::open_memory("backup_outputs_a").unwrap();
        db::settings::set(&a, OUTPUTS_KEY, &outputs_json(true, 300)).unwrap();
        crate::playback::outputs::save_mode(&a, crate::playback::outputs::Mode::Detail).unwrap();
        let (entries, r) = export_entries(&a, &AppSettings::default(), Path::new("no-bg"), &nd()).unwrap();
        assert!(r.outputs);
        assert!(entries.iter().any(|e| e.name == "outputs.json"));
        assert!(entries.iter().all(|e| !e.name.contains("mode")));
        let b = Db::open_memory("backup_outputs_b").unwrap();
        let before = serde_json::json!({"version": 1, "slots": [null, null, null], "master": {"normal": 1.0, "detail": 1.0}, "remembered": []});
        db::settings::set(&b, OUTPUTS_KEY, &before).unwrap();
        let imp = import_entries(&b, &entries, Path::new("no-bg"), &nd()).unwrap();
        assert!(imp.report.outputs);
        let o = imp.outputs.unwrap();
        assert!(o.slots.iter().flatten().all(|s| !s.on));
        let s1 = o.slot(1).unwrap();
        assert_eq!(s1.device.id.as_deref(), Some("wasapi:{test-out-b}"));
        assert_eq!((s1.delay_ms, s1.icon.as_deref(), s1.follow_master), (300, Some("speaker"), false));
        assert_eq!(o.master.detail, 0.4);
        assert_eq!(o.remembered.len(), 1);
        // DB へ書くのは司令塔（一時停止してから）。backup は書かない
        assert_eq!(db::settings::get(&b, OUTPUTS_KEY).unwrap().unwrap(), before);
        // 表示のモードは読み込まない
        assert!(db::settings::get(&b, crate::playback::outputs::MODE_KEY).unwrap().is_none());
    }

    /// v3.8.0：outputs.json の無い zip（3.7.0 まで）は出力に触らない
    #[test]
    fn old_zip_without_outputs_leaves_outputs_alone() {
        let b = Db::open_memory("backup_outputs_old").unwrap();
        let entries = vec![manifest(), zip::Entry { name: "settings.json".into(), data: br#"{"theme":"light"}"#.to_vec() }];
        let imp = import_entries(&b, &entries, Path::new("no-bg"), &nd()).unwrap();
        assert!(imp.outputs.is_none());
        assert!(!imp.report.outputs);
        assert_eq!(imp.settings.theme, "light");
        // 書き出しも、DB に出力先の設定が無ければ入れない
        let (entries, r) = export_entries(&b, &AppSettings::default(), Path::new("no-bg"), &nd()).unwrap();
        assert!(!r.outputs && entries.iter().all(|e| e.name != "outputs.json"));
    }

    /// v3.8.0：outputs.json の値が1つでも外れていたら、zip 全体を断る。何も書かない（ライブラリのフォルダ・プレイリスト・設定）
    #[test]
    fn broken_outputs_rejects_the_whole_zip() {
        let good_lib = zip::Entry { name: "library.json".into(), data: br#"[{"path":"C:\\Music","recursive":true}]"#.to_vec() };
        let good_pl = zip::Entry { name: "playlists.json".into(), data: br#"[{"name":"p","paths":[]}]"#.to_vec() };
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("delay", serde_json::to_vec(&outputs_json(true, 5000)).unwrap()),
            ("json", b"{\"slots\": [".to_vec()),
            ("slots", {
                let mut v = outputs_json(false, 0);
                v["slots"] = serde_json::json!([null, null, null, null]);
                serde_json::to_vec(&v).unwrap()
            }),
            ("dup", {
                let mut v = outputs_json(false, 0);
                v["slots"][2] = v["slots"][1].clone();
                serde_json::to_vec(&v).unwrap()
            }),
        ];
        for (name, data) in cases {
            let db = Db::open_memory(&format!("backup_outputs_bad_{name}")).unwrap();
            let entries = vec![
                manifest(),
                zip::Entry { name: "settings.json".into(), data: br#"{"theme":"light"}"#.to_vec() },
                good_lib.clone(),
                good_pl.clone(),
                zip::Entry { name: "outputs.json".into(), data },
            ];
            let e = import_entries(&db, &entries, Path::new("no-bg"), &nd()).err().unwrap_or_else(|| panic!("{name}: imported"));
            assert_eq!(e.kind, ErrorKind::UnsupportedFormat, "{name}");
            assert!(e.detail.contains("outputs.json"), "{name}: {}", e.detail);
            assert!(import::library_folders(&db).is_empty(), "{name}: folders added");
            assert!(db::playlists::list(&db).unwrap().is_empty(), "{name}: playlists added");
            assert!(db::settings::get(&db, "app").unwrap().is_none(), "{name}: settings saved");
        }
        // zip から取り出す名前に outputs.json が入っている
        assert!(wanted("outputs.json"));
    }
}
