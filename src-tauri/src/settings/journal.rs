//! 設定の読み込み（zip）の「フォルダの入れ替え」と「DB の書き込み」を、どちらかだけが入った形で残さないための控え（v3.15.1）。
//!
//! 3.15.0 までは、スキン・手で入れたアイコン・立ち絵のフォルダを入れ替えてから、DB（フォルダ・お気に入り・プレイリスト・手で直した印・歌詞・
//! 設定）を1行ずつ書いていた。DB の書き込みは1つのトランザクションではなかったので、途中で失敗するとそこまで書いた分が残った（3.1.1 から）。
//! v3.15.1 で DB の書き込みを1つのトランザクションにした（`backup::write_rest`）。失敗すれば DB は読み込み前のままで、入れ替えたフォルダも戻す。
//!
//! それでも、入れ替えを済ませてから DB を確定させる（commit）までの間にアプリが落ちると（電源・強制終了）、フォルダは zip のもの、DB は前のもの、
//! という形が残る（SQLite は確定していない書き込みを次に開いたときに捨てるが、フォルダの名前の変えは戻らない）。これを次の起動で戻すのがこの控え。
//!
//! **流れ**（`backup::import_entries`）
//! 1. 全部を確かめる（ここまでは何も書かない）
//! 2. 控え（データのフォルダの `settings-import.json`）を書く：読み込みの印（16 桁）と、入れ替える場所ごとに「読み込みの前に正式の場所があったか」
//! 3. フォルダを入れ替える。退けた前のものの名前の最後に、読み込みの印を付ける（`replaced-<時刻>-<印>`。`swap::swap_in`）
//! 4. DB に1つのトランザクションで書き、同じトランザクションで設定の表に `settingsImportDone` = 印 を書いて確定させる
//! 5. 控えを消す
//!
//! 途中で失敗したとき（落ちたのではなく、エラーが返ったとき）は、その場で入れ替えを戻し（`Swaps::rollback_after`）、控えを消す。
//!
//! **次の起動**（lib.rs の `prepare_data_dirs` の頭。フォルダを作る前・ほかの戻し（`recover_interrupted`）の前）で控えが残っていたら
//! （`recover_at_start`）、DB の `settingsImportDone` を見る。
//! - 控えの印と同じ：DB は確定している（4 と 5 の間で落ちた）。入れ替えたフォルダはそのまま（zip のもの）。控えを消す（退けた前のものは、
//!   いつもの起動の片付けで消える）
//! - 違う・無い：DB は確定していない（読み込み前のまま）。入れ替えた場所を逆の順に戻す（`swap::undo_interrupted`：その印の退けたものを
//!   正式の場所へ戻し、入れたものを消す）。控えを消す
//! - DB を開けない：判断できないので何もしない（控えも残す。DB を開けないとアプリは起動しないので、次の起動でもう一度見る）
//!
//! 控えは一時のファイルに書いてから名前を変えて置く（途中まで書いた控えは残らない）。読めない控え（版が違う・壊れている）は、2 より前に
//! 落ちたときにしかできないので、何もせずに消す。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::settings::swap;
use crate::skins::{package, Dirs};

/// 控えのファイルの名前（データのフォルダの直下）
pub(crate) const FILE: &str = "settings-import.json";
/// 書きかけの控え（名前を変える前）
const TMP: &str = "settings-import.json.tmp";
/// DB の設定の表に書く、確定した読み込みの印のキー（DB の書き込みと同じトランザクションで書く）
pub(crate) const DB_KEY: &str = "settingsImportDone";
/// ライブラリの DB のファイルの名前（lib.rs の setup が開くものと同じ。テストで lib.rs の名前と同じことを見る）
pub(crate) const DB_FILE: &str = "library.db";
const VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Doc {
    version: u32,
    token: String,
    places: Vec<Row>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    /// `swap::Place::label`（`skins`・`icons`・`avatars`）
    label: String,
    /// 読み込みの前に正式の場所があったか
    had_live: bool,
}

/// 控えに書いた場所の名前 → (正式の場所, 一時の場所)。知らない名前は None（控えの中のパスは使わない）
fn place_of<'a>(dirs: &'a Dirs, label: &str) -> Option<(&'a Path, &'a Path)> {
    match label {
        "skins" => Some((&dirs.skins, &dirs.staging)),
        "icons" => Some((&dirs.icons, &dirs.icon_staging)),
        "avatars" => Some((&dirs.avatars, &dirs.avatar_staging)),
        _ => None,
    }
}

/// データのフォルダ（`Dirs` の置き場所の親）
fn data_dir(dirs: &Dirs) -> PathBuf {
    dirs.skins.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// 書いて、ディスクへ書き出してから閉じる
fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// 読み込みの途中の控え。`finish` で消す（手放すだけでは消さない。落ちたときと同じく残る）
#[derive(Debug)]
pub(crate) struct Journal {
    path: PathBuf,
    token: String,
}

impl Journal {
    /// 控えを書く（入れ替えの前に呼ぶ）。書けなければ断る（まだ何も変えていない）
    pub(crate) fn begin(dirs: &Dirs, places: &[swap::Place<'_>]) -> AppResult<Journal> {
        let data = data_dir(dirs);
        let token = package::new_token();
        let doc = Doc {
            version: VERSION,
            token: token.clone(),
            places: places.iter().map(|p| Row { label: p.label.to_string(), had_live: fs::symlink_metadata(p.live).is_ok() }).collect(),
        };
        let path = data.join(FILE);
        let tmp = data.join(TMP);
        write_synced(&tmp, &serde_json::to_vec_pretty(&doc)?).map_err(|e| AppError::from_io(&e, &tmp))?;
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            AppError::from_io(&e, &path)
        })?;
        Ok(Journal { path, token })
    }

    /// 読み込みの印（退けたものの名前と、DB の `DB_KEY` に書く）
    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    /// DB を確定させたあと・その場で戻したあとに消す
    pub(crate) fn finish(self) {
        if let Err(e) = fs::remove_file(&self.path) {
            // 残っても、次の起動で DB の印を見て「確定した」と分かれば何もしない。戻したあとなら、戻すものが無い
            tracing::warn!("settings import: the journal could not be removed: {e}");
        }
    }
}

/// DB に、この印の読み込みが確定しているか。DB のファイルが無ければ false（確定しようがない）。開けない・読めないなら None（判断しない）
fn committed(data_dir: &Path, token: &str) -> Option<bool> {
    let db = data_dir.join(DB_FILE);
    if fs::symlink_metadata(&db).is_err() {
        return Some(false);
    }
    // ファイルを作らない（READ_WRITE だけ。CREATE を付けない）。確定していない書き込みは、開いたときに SQLite が捨てる
    let conn = match rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("settings import journal: the database could not be opened: {e}");
            return None;
        }
    };
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    match conn.query_row("SELECT value FROM settings WHERE key = ?1", [DB_KEY], |r| r.get::<_, String>(0)).optional() {
        Ok(Some(v)) => Some(serde_json::from_str::<String>(&v).map(|t| t == token).unwrap_or(false)),
        Ok(None) => Some(false),
        Err(e) => {
            tracing::warn!("settings import journal: the database could not be read: {e}");
            None
        }
    }
}

/// 起動のとき（lib.rs の `prepare_data_dirs` の頭。正式の場所を作る前・`recover_interrupted` の前）。前の起動の読み込みが、DB を確定させる前に
/// 落ちていたら、入れ替えたフォルダを読み込みの前に戻す（モジュールの頭の「次の起動」）。戻したら true
pub(crate) fn recover_at_start(data_dir: &Path) -> bool {
    let _ = fs::remove_file(data_dir.join(TMP));
    let path = data_dir.join(FILE);
    let Ok(bytes) = fs::read(&path) else { return false };
    let doc = match serde_json::from_slice::<Doc>(&bytes) {
        Ok(d) if d.version == VERSION && package::valid_token(&d.token) => d,
        _ => {
            tracing::warn!("settings import journal: unreadable; removed");
            let _ = fs::remove_file(&path);
            return false;
        }
    };
    let undone = match committed(data_dir, &doc.token) {
        None => {
            tracing::warn!("settings import journal: could not tell whether the last import finished; left as is");
            return false;
        }
        Some(true) => {
            tracing::info!("settings import journal: the last import had finished");
            false
        }
        Some(false) => {
            let dirs = Dirs::new(data_dir);
            let mut all = true;
            for row in doc.places.iter().rev() {
                match place_of(&dirs, &row.label) {
                    Some((live, staging)) => all &= swap::undo_interrupted(live, staging, &doc.token, row.had_live, &row.label),
                    None => tracing::warn!("settings import journal: unknown place {:?}", row.label),
                }
            }
            if !all {
                tracing::warn!("settings import journal: some folders could not be put back");
            }
            true
        }
    };
    let _ = fs::remove_file(&path);
    undone
}
