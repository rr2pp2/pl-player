//! 設定のバックアップ（zip）に入れるスキン（v3.15.0）。`skins::package` の子のモジュール（取り込みと同じ確かめをそのまま使う）。
//!
//! **zip の中の形**
//! - `skins/index.json`：スキンの欄の目録（版・スキンの id の並び）。**0 個でも置く。**これがあるかで、3.15.0 からの zip（スキンの欄がある）と
//!   3.14.0 までの zip（無い）を見分ける
//! - `skins/<id>.zip`：スキン1つずつ、「書き出す…」と同じ zip（skin.json と、それが使う画像だけ。`derived\` は入れない。読み込むときに作り直す）。
//!   中身を zip のまま入れるので、読み込むときはスキンの取り込みと同じ確かめ（`package::inspect_bytes`。zip 25MB・展開後 80MB・ファイル 128 個・
//!   画像・skin.json・名前の決まりの全部）を、そのまま通す（決まりを2か所に書かない）
//! - 当てていたスキンは、今までどおり `settings.json` の `skin.activeSkinId` に入る
//!
//! **読み込み（`plan_import` → `replace_all`）**
//! - 目印の無い zip では何もしない（この PC のスキンにも、使うスキンの選択にも触らない。3.14.0 までと同じ）
//! - 目印のある zip は、目録（版・id の形と重なり・目録の指す zip が在ること・目録の指さない `skins/…` が無いこと）を確かめてから、
//!   スキンを1つずつ取り込みと同じく確かめて一時の場所に書き、全部書けてから `skins\` を丸ごと入れ替える（作りは `settings::swap`）。
//!   **1つでも落ちたら zip 全体を断り、何も変えない**（`SettingsSkinsInvalid`。置き換えで今のスキンが消えるので、欠けた形にしない）
//! - 退けた前のスキンは、呼び出し側が設定と DB を書き、画面がスキンを当て直してから消す

use serde::{Deserialize, Serialize};

use super::*;
use crate::settings::swap;

/// 目録の名前（スキンの欄があるかの目印）
pub const INDEX_ENTRY: &str = "skins/index.json";
/// zip の中のスキンの名前の頭
pub const PREFIX: &str = "skins/";
const INDEX_VERSION: u32 = 1;
/// v3.15.0（検査 1 回目 N1。作者の決定）：設定の zip に入れられるスキンの数。立ち絵と同じ 30。
/// 読み込み：zip の目録が 30 を超えたら zip 全体を断る（中のスキンは1つずつ展開して一時の場所に書くので、他人から受け取った zip 1つで
/// ディスクを埋めたり、長く固まったりしないように。中を deflate で縮めれば、96MB の中に数百のスキンを入れられるため）。
/// 書き出し：この PC のスキンが 30 を超えたら書き出さずに断る（`SettingsTooManySkins`）。
/// v3.15.1：スキンの取り込みも同じ 30 個まで（`package::check_room`）。値は `skins::limits::MAX_SKINS` の1か所だけに持ち、ここはそれを指す
pub use crate::skins::limits::MAX_SKINS;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexDoc {
    version: u32,
    skins: Vec<IndexRow>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexRow {
    id: String,
}

fn invalid(why: impl std::fmt::Display) -> AppError {
    AppError::new(ErrorKind::SettingsSkinsInvalid, why.to_string())
}

/// zip の中の名前（`skins/<id>.zip`）
fn entry_name(id: &str) -> String {
    format!("{PREFIX}{id}.zip")
}

/// 入れ替える場所
pub(crate) fn place(dirs: &Dirs) -> swap::Place<'_> {
    swap::Place { live: &dirs.skins, staging: &dirs.staging, label: "skins", folder_kind: ErrorKind::SettingsSkinsFolder }
}

/// 書き出した結果
pub struct Exported {
    pub entries: Vec<zip::Entry>,
    /// zip に入れたスキンの数
    pub count: usize,
    /// 読めない・スキンの取り込みの大きさ（25MB）に収まらないので入れなかったスキンの数。
    /// v3.15.1：`skins\` の中でリンク（シンボリックリンク・ジャンクション）になっているスキンも、ここに数える（3.15.0 は黙って入れなかった）
    pub skipped: usize,
    /// v3.15.0（検査 1 回目 N2）：`skins\` がリンク・読めないので、目録を置かなかった（読み込む PC のスキンに触らない zip になる）
    pub unreadable: bool,
}

/// 入っているスキンの id（名前の順）と、リンクになっているスキンの数。`skins\` が無ければ空。リンク・読めないなら None（0 個と区別する。検査 1 回目 N2）
fn ids(dirs: &Dirs) -> Option<InstalledCount> {
    if !swap::listable(&dirs.skins) {
        return None;
    }
    // 検査 2 回目 N4：数えるのはフォルダだけ（リンクでないもの）。スキンの id の形の名前のファイルやリンクは、スキンではないので数えない
    // （数えると、30 個のスキンと1つのファイルで 31 個とされ、一覧から消せないもののために書き出せなくなった）。
    // v3.15.1：リンクは数とは別に返し、書き出しの「入れなかった」に入れる（3.15.0 は黙って入れなかった）。数え方は取り込みの上限と同じ（`count_installed`）
    Some(count_installed(dirs).unwrap_or_default())
}

/// 入っているスキンを全部、zip の項目にする（目録は 0 個でも置く）。読めないスキン・取り込みの大きさに収まらないスキンは入れずに数える。
/// `budget` はスキンの項目に使ってよい zip のバイト数。画像を読む前にファイルの大きさで数え、超えたら `SettingsTooLarge` で断る
pub fn export_entries(dirs: &Dirs, budget: u64, app_version: &str) -> AppResult<Exported> {
    // 取り込み・削除・置き換えと行き違わないよう、読み終えるまで鍵を持つ
    let _f = files_lock();
    let Some(InstalledCount { ids: all, links }) = ids(dirs) else {
        // 「0 個」の目録を置くと、読み込んだ PC のスキンが全部消える。目録を置かず、読み込んでも触らない zip にして知らせる
        tracing::warn!("settings export: the skins folder is a link or cannot be read; skins were not exported");
        return Ok(Exported { entries: vec![], count: 0, skipped: 0, unreadable: true });
    };
    if all.len() > MAX_SKINS {
        return Err(AppError::new(ErrorKind::SettingsTooManySkins, format!("{} skins (max {MAX_SKINS})", all.len())));
    }
    if links > 0 {
        tracing::warn!("settings export: {links} skin(s) in the skins folder are links and were not exported");
    }
    let mut rows = vec![];
    let mut entries = vec![];
    let mut skipped = links;
    let mut used: u64 = 0;
    for id in all {
        let inst = match load(dirs, &id, app_version) {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!("settings export: skin {id} is broken and was not exported: {:?}", e.kind);
                skipped += 1;
                continue;
            }
        };
        // 読む前に、ファイルの大きさから書く zip の大きさを数える（`zip::written_size` と同じ数え方）
        let mut inner: u64 = 22 + 76 + 2 * "skin.json".len() as u64 + inst.manifest_bytes.len() as u64;
        for rel in inst.roles.keys() {
            let len = safe_file(&inst.dir, rel).ok().and_then(|p| fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(u64::MAX / 4);
            inner = inner.saturating_add(76 + 2 * rel.len() as u64 + len);
        }
        if inner > limits::MAX_ZIP_BYTES {
            tracing::warn!("settings export: skin {id} is larger than a skin zip can be ({inner} bytes) and was not exported");
            skipped += 1;
            continue;
        }
        let name = entry_name(&id);
        used = used.saturating_add(76 + 2 * name.len() as u64 + inner);
        if used > budget {
            return Err(AppError::new(
                ErrorKind::SettingsTooLarge,
                format!("skins are larger than {budget} bytes left in the zip (max {} bytes)", zip::MAX_ZIP_BYTES),
            ));
        }
        let files = match export_entries_of_skin(&inst) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("settings export: skin {id} could not be read and was not exported: {:?}", e.kind);
                skipped += 1;
                used -= 76 + 2 * name.len() as u64 + inner;
                continue;
            }
        };
        let mut data = Vec::with_capacity(inner as usize);
        zip::write(&mut data, &files).map_err(|e| AppError::from_io(&e, Path::new(&name)))?;
        rows.push(IndexRow { id: id.clone() });
        entries.push(zip::Entry { name, data });
    }
    let count = rows.len();
    let doc = IndexDoc { version: INDEX_VERSION, skins: rows };
    entries.insert(0, zip::Entry { name: INDEX_ENTRY.into(), data: serde_json::to_vec_pretty(&doc)? });
    Ok(Exported { entries, count, skipped, unreadable: false })
}

fn export_entries_of_skin(inst: &Installed) -> AppResult<Vec<zip::Entry>> {
    super::export_entries(inst)
}

/// 確かめた目録（まだどこにも書いていない。中身の確かめは `replace_all` で書きながら、取り込みと同じく行う）
pub struct Planned {
    skins: Vec<(String, Vec<u8>)>,
}

impl Planned {
    pub fn len(&self) -> usize {
        self.skins.len()
    }
    pub fn is_empty(&self) -> bool {
        self.skins.is_empty()
    }
    /// zip に入っているか（使うスキンの選択に使う）
    pub fn contains(&self, id: &str) -> bool {
        self.skins.iter().any(|(i, _)| i == id)
    }
    pub fn ids(&self) -> Vec<String> {
        self.skins.iter().map(|(i, _)| i.clone()).collect()
    }
}

impl std::fmt::Debug for Planned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Planned").field("ids", &self.ids()).finish()
    }
}

/// zip のフォルダの項目（名前が `/` で終わり、中身が空。ほかの道具で作り直した zip に入る）
fn is_folder_entry(e: &zip::Entry) -> bool {
    e.name.ends_with('/') && e.data.is_empty()
}

/// zip の目録を確かめる（ファイルには触らない）。目印（`skins/index.json`）が無ければ None（この PC のスキンに触らない）
pub fn plan_import(entries: &[zip::Entry]) -> AppResult<Option<Planned>> {
    let Some(index) = entries.iter().find(|e| e.name == INDEX_ENTRY) else {
        return Ok(None);
    };
    let doc: IndexDoc = serde_json::from_slice(&index.data).map_err(|e| invalid(format!("{INDEX_ENTRY} is broken: {e}")))?;
    if doc.version != INDEX_VERSION {
        return Err(invalid(format!("{INDEX_ENTRY}: version {}", doc.version)));
    }
    if doc.skins.len() > MAX_SKINS {
        return Err(invalid(format!("{} skins (max {MAX_SKINS})", doc.skins.len())));
    }
    let mut expected: std::collections::HashSet<String> = std::collections::HashSet::new();
    expected.insert(INDEX_ENTRY.to_string());
    let mut out: Vec<(String, Vec<u8>)> = vec![];
    for row in doc.skins {
        let id = row.id;
        if !names::valid_id(&id) {
            return Err(invalid(format!("id is not a skin id: {}", from_skin(&id))));
        }
        if out.iter().any(|(i, _)| *i == id) {
            return Err(invalid(format!("duplicate id: {id}")));
        }
        let en = entry_name(&id);
        let data = entries.iter().find(|e| e.name == en).map(|e| e.data.clone()).ok_or_else(|| invalid(format!("{en} is missing")))?;
        expected.insert(en);
        out.push((id, data));
    }
    // 目録の指さないスキンの項目（知らない名前・展開したスキンの中身など）があれば断る。フォルダの項目は読み飛ばす（中身があれば断る）
    if let Some(extra) = entries.iter().find(|e| e.name.starts_with(PREFIX) && !expected.contains(&e.name) && !is_folder_entry(e)) {
        return Err(invalid(format!("not listed in {INDEX_ENTRY}: {}", shown_name(&extra.name))));
    }
    Ok(Some(Planned { skins: out }))
}

/// 置き換える前の確かめ（書く前に呼ぶ）：`skins\`・`skins-staging\` がリンク・フォルダでないものなら断る
pub fn check_target(dirs: &Dirs) -> AppResult<()> {
    place(dirs).check()
}

/// スキンの取り込みの決まりで断った種別か（それ以外（書けない など）は、この PC の側の理由のまま返す）
fn is_skin_rule(kind: ErrorKind) -> bool {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(|s| s.starts_with("skin_"))).unwrap_or(false)
}

/// zip のスキンで `skins\` を丸ごと置き換える。スキンを1つずつ取り込みと同じく確かめて一時の場所に書き、読み込んで確かめてから入れ替えるので、
/// どこで失敗しても前のスキンが残る（一時の場所は消す）。v3.15.1：`token` は設定の読み込みの印（退けた前のスキンの名前に付ける。`settings::journal`）
pub fn replace_all(dirs: &Dirs, planned: &Planned, app_version: &str, token: &str) -> AppResult<swap::Replaced> {
    let _f = files_lock();
    let pl = place(dirs);
    pl.check()?;
    let set = pl.new_set()?;
    if let Err(e) = write_set(dirs, &set, planned, app_version) {
        let _ = fs::remove_dir_all(&set);
        return Err(e);
    }
    let r = pl.swap_in(&set, Some(files_lock), token)?;
    tracing::info!("settings import: skins replaced ({} from the zip)", planned.len());
    Ok(r)
}

/// 一時の場所 `set` に、zip のスキンを取り込むときと同じ形で書き（`inspect_bytes`。最初の1コマと `derived\info.json` も作り直す）、
/// 読み込んで確かめる
fn write_set(dirs: &Dirs, set: &Path, planned: &Planned, app_version: &str) -> AppResult<()> {
    // 取り込みの一時の場所は set の中（`_inspect` はスキンの id の形に入らない名前）。確かめたものを set\<id> へ移す
    let at = Dirs { skins: set.to_path_buf(), staging: set.join("_inspect"), ..dirs.clone() };
    for (id, bytes) in &planned.skins {
        let (insp, staged) = inspect_bytes(bytes, &at, app_version).map_err(|e| {
            if is_skin_rule(e.kind) {
                invalid(format!("{id}: {:?}: {}", e.kind, e.detail))
            } else {
                e
            }
        })?;
        if insp.id != *id {
            discard(&staged);
            return Err(invalid(format!("{id}: skin.json says id {}", from_skin(&insp.id))));
        }
        let to = set.join(id);
        fs::rename(&staged.dir, &to).map_err(|e| AppError::from_io(&e, &to))?;
    }
    let _ = fs::remove_dir(&at.staging);
    for (id, _) in &planned.skins {
        load(&at, id, app_version).map_err(|e| invalid(format!("{id}: {:?}: {}", e.kind, e.detail)))?;
    }
    Ok(())
}

/// 入れ替えの途中で落ちたあとの戻し（起動のとき。**`skins\` を作るより前**に呼ぶ。`skins-staging\` を消す前に呼ぶ）。決まりは settings::swap
pub fn recover_interrupted(dirs: &Dirs) -> bool {
    let _f = files_lock();
    swap::recover_interrupted(&dirs.skins, &dirs.staging, "skins")
}

#[cfg(test)]
pub(crate) mod tests {
    /// テスト用：この糸（スレッド）の次のスキンの置き換えを、2回の名前の変えの間で止める
    pub(crate) fn stop_between_renames_next() {
        crate::settings::swap::tests::stop_between_renames_next("skins");
    }
}
