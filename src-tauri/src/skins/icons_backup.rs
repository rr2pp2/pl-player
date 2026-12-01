//! 設定のバックアップ（zip）に入れる手で入れたアイコンの画像（v3.15.0）。`skins::icons` の子のモジュール（手で入れるときの確かめをそのまま使う）。
//!
//! **zip の中の形**
//! - `icons/index.json`：手で入れたアイコンの欄の目録（版・枠ごとの名前・状態・ファイル名 `<状態>.<形式>`）。**0 個でも置く。**
//!   これがあるかで、3.15.0 からの zip（画像の欄がある）と 3.14.0 までの zip（どの枠に入れたかだけ）を見分ける
//! - `icons/<名前>/<状態>.<形式>`：画像そのもの（入れたときに写したバイト列）。動く画像の最初の1コマ（`derived\`）は入れない（読み込むときに作り直す）
//!
//! **読み込み（`plan_import` → `replace_all`）**
//! - 目印の無い zip では、今までどおり（`settings.json` の `skin.icons` の選択だけを入れ、画像の無い枠は外して知らせる）
//! - 目印のある zip は、全部を確かめてから置き換える：目録の版・枠（`slot`）と重なり・ファイル名（`<状態>.<png|webp|gif>` の小文字だけ）・
//!   目録の指す画像が在ること・目録の指さない `icons/…` が無いこと・画像は手で入れるときと同じ `prepare`（`images::check`・アプリのアイコンは
//!   静止画で正方形に整えられること）。**1つでも落ちたら zip 全体を断る**（`SettingsIconsInvalid`）
//! - 置き換えは立ち絵・スキンと同じ作り（`settings::swap`）。手で入れたアイコンの選択（設定の `skin.icons`）は目録のとおりになる
//!
//! **鍵**：アイコンの鍵は「`files_lock` → 設定の書く鍵」の順（icons.rs）。設定の読み込みは設定の書く鍵を持って走るので、
//! 読み込みの窓口（commands::settings::settings_import）が、書く鍵より先にこの鍵を取る（ここの関数は鍵を取らない。取ると逆の順になる）。
//! 書き出しの窓口も、この鍵を持ってから今の設定を読み、画像を読む（入れる・外すと行き違わない）

use serde::{Deserialize, Serialize};

use super::*;
use crate::settings::{swap, zip};
use crate::skins::manifest::from_skin;
use crate::skins::names::shown_name;

/// 目録の名前（手で入れたアイコンの画像の欄があるかの目印）
pub const INDEX_ENTRY: &str = "icons/index.json";
/// zip の中のアイコンの名前の頭
pub const PREFIX: &str = "icons/";
const INDEX_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexDoc {
    version: u32,
    icons: Vec<IndexRow>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexRow {
    name: String,
    state: String,
    /// `<状態>.<形式>`
    file: String,
}

fn invalid(why: impl std::fmt::Display) -> AppError {
    AppError::new(ErrorKind::SettingsIconsInvalid, why.to_string())
}

pub(crate) fn place(dirs: &Dirs) -> swap::Place<'_> {
    swap::Place { live: &dirs.icons, staging: &dirs.icon_staging, label: "icons", folder_kind: ErrorKind::SettingsIconsFolder }
}

/// zip の中の名前（`icons/<名前>/<状態>.<形式>`）
fn entry_name(name: &str, state: &str, ext: &str) -> String {
    format!("{PREFIX}{}", rel(name, state, ext))
}

/// 書き出した結果
pub struct Exported {
    pub entries: Vec<zip::Entry>,
    /// zip に入れた画像の数（枠の数）
    pub count: usize,
    /// 画像が無い・読めないので入れなかった枠の数
    pub skipped: usize,
    /// v3.15.0（検査 1 回目 N2）：`icons\` がリンク・読めないので、目録を置かなかった（読み込む PC の手のアイコンの画像に触らない zip になる）
    pub unreadable: bool,
}

/// 設定の手で入れたアイコン（`chosen`）の画像を全部、zip の項目にする（目録は 0 個でも置く）。画像の無い・読めない枠は入れずに数える。
/// `budget` はアイコンの項目に使ってよい zip のバイト数。画像を読む前にファイルの大きさで数え、超えたら `SettingsTooLarge` で断る。
/// **呼び出し側が `files_lock` を持って呼ぶ**（モジュールの頭の「鍵」）
pub fn export_entries(dirs: &Dirs, chosen: &Icons, budget: u64) -> AppResult<Exported> {
    // 置き場所がリンク・読めないときに「0 個」の目録を置くと、読み込んだ PC の手のアイコンが全部消える。目録を置かずに知らせる（検査 1 回目 N2）
    if !swap::listable(&dirs.icons) {
        tracing::warn!("settings export: the icons folder is a link or cannot be read; manual icons were not exported");
        return Ok(Exported { entries: vec![], count: 0, skipped: 0, unreadable: true });
    }
    let mut rows = vec![];
    let mut files: Vec<(String, PathBuf)> = vec![];
    let mut skipped = 0;
    let mut used: u64 = 0;
    for (n, states) in normalize(chosen) {
        for (s, ext) in states {
            let Some(e) = ext_ok(&ext) else { continue };
            let path = match stored(dirs, &n, &s, e) {
                Ok(m) => PathBuf::from(m.path),
                Err(err) => {
                    tracing::warn!("settings export: manual icon {n}/{s} is missing or broken and was not exported: {:?}", err.kind);
                    skipped += 1;
                    continue;
                }
            };
            let len = fs::metadata(&path).map(|m| m.len()).unwrap_or(u64::MAX / 4);
            let en = entry_name(&n, &s, e);
            used = used.saturating_add(76 + 2 * en.len() as u64 + len);
            if used > budget {
                return Err(AppError::new(
                    ErrorKind::SettingsTooLarge,
                    format!("manual icons are larger than {budget} bytes left in the zip (max {} bytes)", zip::MAX_ZIP_BYTES),
                ));
            }
            rows.push(IndexRow { name: n.clone(), state: s.clone(), file: format!("{s}.{e}") });
            files.push((en, path));
        }
    }
    let mut entries = vec![];
    let doc = IndexDoc { version: INDEX_VERSION, icons: rows };
    entries.push(zip::Entry { name: INDEX_ENTRY.into(), data: serde_json::to_vec_pretty(&doc)? });
    for (name, path) in files {
        let data = package::read_capped(&path, images::MAX_IMAGE_BYTES)?;
        entries.push(zip::Entry { name, data });
    }
    Ok(Exported { entries, count: doc.icons.len(), skipped, unreadable: false })
}

/// 確かめた zip のアイコン（まだどこにも書いていない）
pub struct Planned {
    prepared: Vec<Prepared>,
}

impl Planned {
    pub fn len(&self) -> usize {
        self.prepared.len()
    }
    pub fn is_empty(&self) -> bool {
        self.prepared.is_empty()
    }
    /// 設定の `skin.icons` にする値（目録のとおり）
    pub fn icons(&self) -> Icons {
        let mut i = Icons::new();
        for p in &self.prepared {
            set(&mut i, p.name, p.state, Some(p.ext));
        }
        i
    }
}

impl std::fmt::Debug for Planned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Planned").field("icons", &self.icons()).finish()
    }
}

/// zip のフォルダの項目（名前が `/` で終わり、中身が空）
fn is_folder_entry(e: &zip::Entry) -> bool {
    e.name.ends_with('/') && e.data.is_empty()
}

/// zip のアイコンを全部確かめる（ファイルには触らない）。目印（`icons/index.json`）が無ければ None（今までどおり選択だけ）。
/// 1つでも落ちたら、zip 全体を断る（`SettingsIconsInvalid`）
pub fn plan_import(entries: &[zip::Entry]) -> AppResult<Option<Planned>> {
    let Some(index) = entries.iter().find(|e| e.name == INDEX_ENTRY) else {
        return Ok(None);
    };
    let doc: IndexDoc = serde_json::from_slice(&index.data).map_err(|e| invalid(format!("{INDEX_ENTRY} is broken: {e}")))?;
    if doc.version != INDEX_VERSION {
        return Err(invalid(format!("{INDEX_ENTRY}: version {}", doc.version)));
    }
    let mut expected: std::collections::HashSet<String> = std::collections::HashSet::new();
    expected.insert(INDEX_ENTRY.to_string());
    let mut out: Vec<Prepared> = vec![];
    for row in doc.icons {
        let (n, s) = slot(&row.name, &row.state).ok_or_else(|| invalid(format!("unknown slot: {}/{}", from_skin(&row.name), from_skin(&row.state))))?;
        if out.iter().any(|p| p.name == n && p.state == s) {
            return Err(invalid(format!("duplicate slot: {n}/{s}")));
        }
        // ファイル名はアプリが書く形（`<状態>.<形式>` の小文字）だけ
        let ext = ext_of(&row.file).filter(|e| row.file == format!("{s}.{e}")).ok_or_else(|| invalid(format!("{n}/{s}: unexpected file name: {}", from_skin(&row.file))))?;
        let en = entry_name(n, s, ext);
        let data = entries.iter().find(|e| e.name == en).map(|e| e.data.clone()).ok_or_else(|| invalid(format!("{en} is missing")))?;
        expected.insert(en);
        let p = prepare(n, s, data, &row.file).map_err(|e| invalid(format!("{n}/{s}: {:?}: {}", e.kind, e.detail)))?;
        out.push(p);
    }
    if let Some(extra) = entries.iter().find(|e| e.name.starts_with(PREFIX) && !expected.contains(&e.name) && !is_folder_entry(e)) {
        return Err(invalid(format!("not listed in {INDEX_ENTRY}: {}", shown_name(&extra.name))));
    }
    Ok(Some(Planned { prepared: out }))
}

/// 置き換える前の確かめ（書く前に呼ぶ）：`icons\`・`icons-staging\` がリンク・フォルダでないものなら断る（無いのはよい）
pub fn check_target(dirs: &Dirs) -> AppResult<()> {
    place(dirs).check()
}

/// zip のアイコンで `icons\` を丸ごと置き換える。全部を一時の場所に書いて確かめてから入れ替えるので、どこで失敗しても前のアイコンが残る。
/// **呼び出し側が `files_lock` を持って呼ぶ**（戻すときもその鍵の中なので、戻しでは鍵を取らない）。v3.15.1：`token` は設定の読み込みの印（`settings::journal`）
pub fn replace_all(dirs: &Dirs, planned: &Planned, token: &str) -> AppResult<swap::Replaced> {
    let pl = place(dirs);
    pl.check()?;
    let set = pl.new_set()?;
    if let Err(e) = write_set(dirs, &set, planned) {
        let _ = fs::remove_dir_all(&set);
        return Err(e);
    }
    let r = pl.swap_in(&set, None, token)?;
    tracing::info!("settings import: manual icons replaced ({} from the zip)", planned.len());
    Ok(r)
}

/// 一時の場所 `set` に、手で入れるときと同じ名前で書き（`<名前>\<状態>.<形式>`・動く画像の最初の1コマは `<名前>\derived\<状態>.png`）、
/// 読み込むときと同じ確かめ（`resolve`）を通す
fn write_set(dirs: &Dirs, set: &Path, planned: &Planned) -> AppResult<()> {
    for p in &planned.prepared {
        let dir = set.join(p.name);
        fs::create_dir_all(&dir).map_err(|e| AppError::from_io(&e, &dir))?;
        write_new_file(&dir.join(format!("{}.{}", p.state, p.ext)), &p.data)?;
        if let Some(png) = &p.still {
            let sd = dir.join(STILL_DIR);
            fs::create_dir_all(&sd).map_err(|e| AppError::from_io(&e, &sd))?;
            write_new_file(&sd.join(format!("{}.png", p.state)), png)?;
        }
    }
    let at = Dirs { icons: set.to_path_buf(), ..dirs.clone() };
    let (_, missing) = resolve(&at, &planned.icons());
    if let Some((n, s, _)) = missing.first() {
        return Err(invalid(format!("{n}/{s} could not be read back")));
    }
    Ok(())
}

/// 入れ替えの途中で落ちたあとの戻し（起動のとき。**`icons\` を作るより前**、`icons-staging\` を消す前に呼ぶ）。決まりは settings::swap。
/// `icons\` は「手で入れたアイコンを全部戻す」で消えることがあるが、そのときは `icons-staging\` も一緒に消すので、退けたものだけが残る形は
/// 入れ替えの途中で落ちたときだけ
pub fn recover_interrupted(dirs: &Dirs) -> bool {
    let _f = files_lock();
    swap::recover_interrupted(&dirs.icons, &dirs.icon_staging, "manual icons")
}

#[cfg(test)]
pub(crate) mod tests {
    /// テスト用：この糸（スレッド）の次のアイコンの置き換えを、2回の名前の変えの間で止める
    pub(crate) fn stop_between_renames_next() {
        crate::settings::swap::tests::stop_between_renames_next("icons");
    }
}
