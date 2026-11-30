//! 設定のバックアップ（zip）に入れる立ち絵（v3.14.0）。`skins::avatars` の子のモジュール（立ち絵の中の形をそのまま使う）。
//!
//! **zip の中の形**
//! - `avatars/index.json`：立ち絵の欄の目録（版・立ち絵ごとの id・名前・作った時刻・画像のファイル名）。**0 体でも置く。**
//!   これがあるかで、3.14.0 からの zip（立ち絵の欄がある）と 3.13.1 までの zip（無い）を見分ける
//! - `avatars/<id>/playing.<形式>`・`avatars/<id>/stopped.<形式>`（停止中は無くてよい）：画像そのもの（作ったときに写したバイト列）。
//!   「変更」で差し替えた絵（`playing-<印>.<形式>`）も、zip の中では `playing.<形式>` の名前にそろえる
//! - 動く画像の最初の1コマ（`derived\`）と `avatar.json` は入れない。読み込むときに、作るときと同じく画像から作り直す
//!   （zip の中の1コマや画像の情報を信じると、画像と食い違う1コマ・大きさを入れられるため）
//!
//! **読み込み（`plan_import` → `replace_all`）**
//! - 目印の無い zip では何もしない（この PC の立ち絵に触らない。3.13.1 までと同じ）
//! - 目印のある zip は、全部を確かめてから置き換える：目録の版・30 体まで・id の形（`valid_id`）と重なり・名前（`check_name`）・
//!   ファイル名（`playing.<png|webp|gif>`・`stopped.<…>` だけ）・目録の指す画像が在ること・目録の指さない `avatars/…` が無いこと・
//!   画像は作るときと同じ `images::check`（`as_avatar_error` で読み替え）・2枚の画素の合計（`limits::MAX_TOTAL_PIXELS`）。
//!   **1体でも落ちたら zip 全体を断る**（置き換えで今の立ち絵が消えるので、落ちた分だけ欠けた形にしない）
//! - 置き換えは、`avatars-staging\import-<印>\` に全部書いて読み込んで確かめてから、今の `avatars\` を `avatars-staging\replaced-<印>\` へ
//!   名前を変えて退け、書いたものを `avatars\` へ名前を変えて入れる。途中で失敗したら退けたものを戻す（前の立ち絵が残る）。
//!   退けたものは、呼び出し側が設定と DB を書き終えてから消す（`ReplacedAvatars` を手放したとき。`rollback` なら戻す）
//! - フォルダの名前を変えるだけなので、中のリンク（ジャンクション）は辿らない。`avatars\` と `avatars-staging\` そのものがリンクなら、
//!   書く前に断る
//!
//! v3.14.0 の直し（検査 1 回目）：
//! - 名前の変え（入れ替えの2回と戻し）は、使われていて失敗したら短く何回かやり直す（`rename_retrying`。ウイルス対策ソフトや
//!   エクスプローラーが一瞬掴んだだけで、読み込み全体を落とさない）。それでも変えられない・この PC の置き場所がリンクのときは、
//!   zip の立ち絵の不備（`SettingsAvatarsInvalid`）とは別の種別 `SettingsAvatarsFolder` で断る（原因はこの PC の側なので）
//! - zip のフォルダの項目（名前が `/` で終わる空の項目。ほかの道具で作り直した zip に入る）は読み飛ばす。中身のある項目は今までどおり確かめる
//! - 書き出しも `files_lock` を持つ（作る・消す・置き換えと行き違って、読めない・一部が欠けた zip にならないように）
//! - 入れ替えの2回の名前の変えの間でアプリが落ちると、`avatars\` が無く、前の立ち絵は `avatars-staging\replaced-<印>` にだけある。
//!   次の起動で、`avatars\` を作る前（lib.rs の `prepare_data_dirs`）と掃除（`clean_staging`）の頭で、`recover_interrupted` が戻す（戻してから `avatars-staging\` を消す）

use serde::{Deserialize, Serialize};

use super::*;
use crate::settings::zip;

/// 目録の名前（立ち絵の欄があるかの目印）
pub const INDEX_ENTRY: &str = "avatars/index.json";
/// zip の中の立ち絵の名前の頭
pub const PREFIX: &str = "avatars/";
const INDEX_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexDoc {
    version: u32,
    avatars: Vec<IndexRow>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexRow {
    id: String,
    name: String,
    created_at: i64,
    /// `playing.<形式>`
    playing: String,
    /// `stopped.<形式>`（無ければ再生中の絵）
    stopped: Option<String>,
}

fn invalid(why: impl std::fmt::Display) -> AppError {
    AppError::new(ErrorKind::SettingsAvatarsInvalid, why.to_string())
}

/// この PC の立ち絵の置き場所の側の理由で断る（リンク・名前を変えられない）。zip は悪くない
fn folder_error(why: impl std::fmt::Display) -> AppError {
    AppError::new(ErrorKind::SettingsAvatarsFolder, why.to_string())
}

/// 名前を変える。使われていて失敗したら（エクスプローラー・ウイルス対策ソフトが一瞬掴んだなど）、`RENAME_WAIT` ずつ待って
/// `RENAME_TRIES` 回までやり直す。無い・行き先が在る、はやり直さない
pub(crate) fn rename_retrying(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for i in 0..RENAME_TRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists) => return Err(e),
            Err(e) => {
                if i + 1 < RENAME_TRIES {
                    std::thread::sleep(RENAME_WAIT);
                }
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("rename")))
}

/// 名前を変えるやり直しの数と間（合わせて約 1.4 秒。設定の書く鍵を持っている間なので長くしない）
pub(crate) const RENAME_TRIES: u32 = 8;
pub(crate) const RENAME_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

fn in_avatar(id: &str, e: AppError) -> AppError {
    invalid(format!("{}: {:?}: {}", names::shown_name(id), e.kind, e.detail))
}

/// zip の中の名前（`avatars/<id>/<ファイル名>`）
fn entry_name(id: &str, file: &str) -> String {
    format!("{PREFIX}{id}/{file}")
}

/// 書き出した結果
pub struct Exported {
    pub entries: Vec<zip::Entry>,
    /// zip に入れた立ち絵の数
    pub count: usize,
    /// 読めないので入れなかった立ち絵の数
    pub skipped: usize,
}

/// zip に入れるときのファイル名（`<状態>.<形式>`。差し替えた絵の印は外す）
fn zip_file(slot: Slot, stored: &str) -> Option<String> {
    let ext = ext_of(stored)?;
    Some(image_file(slot, None, ext))
}

/// 登録した立ち絵を全部、zip の項目にする（作った順）。読めない立ち絵は入れずに数える。
/// `budget` は立ち絵の項目に使ってよい zip のバイト数。画像を読む前にファイルの大きさで数え、超えたら読まずに `SettingsTooLarge` で断る
/// （30 体 × 2 枚 × 15MB は 900MB になりうるので、全部を読んでから数えない）
pub fn export_entries(dirs: &Dirs, budget: u64) -> AppResult<Exported> {
    // 作る・消す・置き換えと行き違わないよう、画像を読み終えるまで鍵を持つ（v3.14.0 の直し）
    let _f = files_lock();
    let mut rows = vec![];
    let mut files: Vec<(String, PathBuf)> = vec![];
    let mut skipped = 0;
    let mut loaded: Vec<Avatar> = vec![];
    for id in ids(dirs) {
        match load(dirs, &id) {
            Ok(a) => loaded.push(a),
            Err(e) => {
                tracing::warn!("settings export: avatar {id} is broken and was not exported: {:?}", e.kind);
                skipped += 1;
            }
        }
    }
    loaded.sort_by(|a, b| a.meta.created_at.cmp(&b.meta.created_at).then(a.id.cmp(&b.id)));
    let mut used: u64 = 0;
    for a in &loaded {
        let mut row = IndexRow { id: a.id.clone(), name: a.meta.name.clone(), created_at: a.meta.created_at, playing: String::new(), stopped: None };
        let mut mine: Vec<(String, PathBuf)> = vec![];
        let mut ok = true;
        for (slot, m) in [(Slot::Playing, Some(&a.meta.playing)), (Slot::Stopped, a.meta.stopped.as_ref())] {
            let Some(m) = m else { continue };
            let (Some(name), Ok(path)) = (zip_file(slot, &m.file), package::safe_file(&a.dir, &m.file)) else {
                ok = false;
                break;
            };
            let len = fs::metadata(&path).map(|x| x.len()).unwrap_or(u64::MAX);
            let entry = entry_name(&a.id, &name);
            used = used.saturating_add(76 + 2 * entry.len() as u64 + len);
            if used > budget {
                return Err(AppError::new(
                    ErrorKind::SettingsTooLarge,
                    format!("avatar images are larger than {budget} bytes left in the zip (max {} bytes)", zip::MAX_ZIP_BYTES),
                ));
            }
            match slot {
                Slot::Playing => row.playing = name,
                Slot::Stopped => row.stopped = Some(name),
            }
            mine.push((entry, path));
        }
        if !ok {
            tracing::warn!("settings export: avatar {} has an unexpected file and was not exported", a.id);
            skipped += 1;
            continue;
        }
        rows.push(row);
        files.extend(mine);
    }
    let mut entries = vec![];
    let doc = IndexDoc { version: INDEX_VERSION, avatars: rows };
    entries.push(zip::Entry { name: INDEX_ENTRY.into(), data: serde_json::to_vec_pretty(&doc)? });
    for (name, path) in files {
        let data = package::read_capped(&path, images::MAX_IMAGE_BYTES)?;
        entries.push(zip::Entry { name, data });
    }
    Ok(Exported { entries, count: doc.avatars.len(), skipped })
}

/// 確かめた zip の立ち絵1体（まだどこにも書いていない）
struct PlannedAvatar {
    id: String,
    name: String,
    created_at: i64,
    playing: Picked,
    stopped: Option<Picked>,
}

/// 確かめた zip の立ち絵の全部（`replace_all` で置き換える）
pub struct Planned {
    avatars: Vec<PlannedAvatar>,
}

impl Planned {
    pub fn len(&self) -> usize {
        self.avatars.len()
    }
    pub fn is_empty(&self) -> bool {
        self.avatars.is_empty()
    }
    /// zip の立ち絵の id（作った順）
    pub fn ids(&self) -> Vec<String> {
        self.avatars.iter().map(|a| a.id.clone()).collect()
    }
}

impl std::fmt::Debug for Planned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Planned").field("ids", &self.ids()).finish()
    }
}

/// 目録のファイル名を確かめる（`<状態>.<形式>` だけ。形式は png・webp・gif の小文字）
fn planned_file(file: &str, slot: Slot) -> Option<&'static str> {
    let ext = ext_of(file)?;
    (file == image_file(slot, None, ext)).then_some(ext)
}

/// zip の立ち絵を全部確かめる（ファイルには触らない）。目印（`avatars/index.json`）が無ければ None（この PC の立ち絵に触らない）。
/// 1体でも落ちたら、zip 全体を断る（`SettingsAvatarsInvalid`）
pub fn plan_import(entries: &[zip::Entry]) -> AppResult<Option<Planned>> {
    let Some(index) = entries.iter().find(|e| e.name == INDEX_ENTRY) else {
        return Ok(None);
    };
    let doc: IndexDoc = serde_json::from_slice(&index.data).map_err(|e| invalid(format!("{INDEX_ENTRY} is broken: {e}")))?;
    if doc.version != INDEX_VERSION {
        return Err(invalid(format!("{INDEX_ENTRY}: version {}", doc.version)));
    }
    if doc.avatars.len() > MAX_AVATARS {
        return Err(invalid(format!("{} avatars (max {MAX_AVATARS})", doc.avatars.len())));
    }
    let mut expected: std::collections::HashSet<String> = std::collections::HashSet::new();
    expected.insert(INDEX_ENTRY.to_string());
    let mut out: Vec<PlannedAvatar> = vec![];
    for row in doc.avatars {
        let id = row.id;
        if !valid_id(&id) {
            return Err(invalid(format!("id is not an avatar id: {}", names::shown_name(&id))));
        }
        if out.iter().any(|a| a.id == id) {
            return Err(invalid(format!("duplicate id: {id}")));
        }
        let name = check_name(&row.name).map_err(|e| in_avatar(&id, e))?;
        let mut pick = |slot: Slot, file: &str| -> AppResult<Picked> {
            let ext = planned_file(file, slot).ok_or_else(|| invalid(format!("{id}: unexpected file name for {}: {}", slot.name(), names::shown_name(file))))?;
            let en = entry_name(&id, file);
            let data = entries.iter().find(|e| e.name == en).map(|e| e.data.clone()).ok_or_else(|| invalid(format!("{en} is missing")))?;
            expected.insert(en);
            let checked = images::check(&data, file).map_err(as_avatar_error).map_err(|e| in_avatar(&id, e))?;
            Ok(Picked { token: package::new_token(), slot, ext, data, checked, name_hint: name.clone() })
        };
        let playing = pick(Slot::Playing, &row.playing)?;
        let stopped = match row.stopped.as_deref() {
            Some(f) => Some(pick(Slot::Stopped, f)?),
            None => None,
        };
        let total = playing.checked.info.decoded_pixels + stopped.as_ref().map(|s| s.checked.info.decoded_pixels).unwrap_or(0);
        if total > limits::MAX_TOTAL_PIXELS {
            return Err(invalid(format!("{id}: images total more than {} pixels", limits::MAX_TOTAL_PIXELS)));
        }
        out.push(PlannedAvatar { id, name, created_at: row.created_at, playing, stopped });
    }
    // 目録の指さない立ち絵のファイル（知らない名前・余分な画像・derived など）があれば断る。
    // フォルダの項目（`/` で終わる名前で中身が空。ほかの道具で作り直した zip に入る）は読み飛ばす。中身があれば断る
    if let Some(extra) = entries.iter().find(|e| e.name.starts_with(PREFIX) && !expected.contains(&e.name) && !is_folder_entry(e)) {
        return Err(invalid(format!("not listed in {INDEX_ENTRY}: {}", names::shown_name(&extra.name))));
    }
    Ok(Some(Planned { avatars: out }))
}

/// zip のフォルダの項目（名前が `/` で終わり、中身が空）
fn is_folder_entry(e: &zip::Entry) -> bool {
    e.name.ends_with('/') && e.data.is_empty()
}

/// 置き換える前の確かめ（書く前に呼ぶ）：`avatars\`・`avatars-staging\` がリンクなら断る。`avatars` がフォルダでないものなら断る
pub fn check_target(dirs: &Dirs) -> AppResult<()> {
    for (p, what) in [(&dirs.avatars, "avatars"), (&dirs.avatar_staging, "avatars-staging")] {
        match fs::symlink_metadata(p) {
            Ok(m) if package::is_reparse(&m) => return Err(folder_error(format!("{what} folder is a link"))),
            Ok(m) if !m.is_dir() => return Err(folder_error(format!("{what} is not a folder"))),
            _ => {}
        }
    }
    Ok(())
}

fn fresh(dir: &Path, head: &str) -> PathBuf {
    loop {
        let p = dir.join(format!("{head}-{}", package::new_token()));
        if fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
}

/// 退けた前の立ち絵の置き場所の名前：`replaced-<退けた時刻（ミリ秒・20 桁）>-<印>`。戻すときは名前の順（時刻の順）で選ぶ
fn replaced_name(staging: &Path) -> PathBuf {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    fresh(staging, &format!("replaced-{at:020}"))
}

/// `replaced-<時刻>-<印>` の時刻（形の違う名前は None。戻す候補ではいちばん古い扱い）
fn replaced_time(name: &str) -> Option<u64> {
    let (at, token) = name.strip_prefix("replaced-")?.split_once('-')?;
    (at.len() == 20 && package::valid_token(token)).then(|| at.parse().ok()).flatten()
}

/// 置き換えたあとの、退けた前の立ち絵。手放すと消す（呼び出し側が設定と DB を書き終えてから）。
/// 設定や DB を書けなかったときは `rollback` で前の立ち絵に戻す
pub struct ReplacedAvatars {
    avatars: PathBuf,
    staging: PathBuf,
    /// 退けた前の `avatars\`（前に無かったときは None）
    old: Option<PathBuf>,
    done: bool,
}

impl ReplacedAvatars {
    /// 置き換えを戻す（入れた zip の立ち絵を退けて消し、前の立ち絵を戻す）。戻せなかったら false（ログに書く）
    pub fn rollback(mut self) -> bool {
        self.done = true;
        let _f = files_lock();
        let away = fresh(&self.staging, "rolled-back");
        let moved = match fs::symlink_metadata(&self.avatars) {
            Err(_) => true,
            Ok(_) => rename_retrying(&self.avatars, &away).is_ok(),
        };
        let back = moved
            && match &self.old {
                Some(old) => rename_retrying(old, &self.avatars).is_ok(),
                None => true,
            };
        if !back {
            tracing::warn!("settings import: avatars could not be put back after a failure");
        }
        let _ = fs::remove_dir_all(&away);
        back
    }
}

impl Drop for ReplacedAvatars {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Some(old) = &self.old {
            if let Err(e) = fs::remove_dir_all(old) {
                // 残っても、次の起動で avatars-staging ごと消す（`clean_staging`）
                tracing::warn!("settings import: the replaced avatars could not be removed yet: {e}");
            }
        }
    }
}

impl std::fmt::Debug for ReplacedAvatars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplacedAvatars").field("had_old", &self.old.is_some()).finish()
    }
}

/// zip の立ち絵で `avatars\` を丸ごと置き換える。全部を一時の場所に書いて読み込んで確かめてから入れ替えるので、
/// どこで失敗しても前の立ち絵が残る（一時の場所は消す）
pub fn replace_all(dirs: &Dirs, planned: &Planned) -> AppResult<ReplacedAvatars> {
    let _f = files_lock();
    check_target(dirs)?;
    let staging = staging_root(dirs)?.to_path_buf();
    let set = fresh(&staging, "import");
    fs::create_dir(&set).map_err(|e| AppError::from_io(&e, &set))?;
    if let Err(e) = write_set(dirs, &set, planned) {
        let _ = fs::remove_dir_all(&set);
        return Err(e);
    }
    // 入れ替え：今の avatars\ を退けてから、書いたものを avatars\ へ
    let old = match fs::symlink_metadata(&dirs.avatars) {
        Err(_) => None,
        Ok(_) => {
            let old = replaced_name(&staging);
            if let Err(e) = rename_retrying(&dirs.avatars, &old) {
                let _ = fs::remove_dir_all(&set);
                return Err(folder_error(format!("the avatars folder could not be moved (in use?): {}", AppError::from_io(&e, Path::new("avatars")).detail)));
            }
            Some(old)
        }
    };
    #[cfg(test)]
    if tests::stop_between_renames() {
        // テスト用：2回の名前の変えの間でアプリが落ちた形を、そのまま残して返す（片付けない）
        return Err(folder_error("stopped between the renames (test)"));
    }
    if let Err(e) = rename_retrying(&set, &dirs.avatars) {
        if let Some(o) = &old {
            if rename_retrying(o, &dirs.avatars).is_err() {
                tracing::warn!("settings import: avatars could not be put back after a failed replace");
            }
        }
        let _ = fs::remove_dir_all(&set);
        return Err(folder_error(format!("the new avatars could not be moved in: {}", AppError::from_io(&e, Path::new("avatars")).detail)));
    }
    tracing::info!("settings import: avatars replaced ({} from the zip)", planned.len());
    Ok(ReplacedAvatars { avatars: dirs.avatars.clone(), staging, old, done: false })
}

/// 一時の場所 `set` に、zip の立ち絵を作るときと同じ形で書き、読み込んで確かめる。
/// 画像は差し替えた絵と同じ `<状態>-<印>.<形式>` の新しい名前で書く（画面の URL が前と変わるので、同じ id・同じ形式の絵でも読み直される）
fn write_set(dirs: &Dirs, set: &Path, planned: &Planned) -> AppResult<()> {
    for a in &planned.avatars {
        let dir = set.join(&a.id);
        fs::create_dir(&dir).map_err(|e| AppError::from_io(&e, &dir))?;
        let rev = package::new_token();
        let mut written = vec![];
        let pm = write_image(&dir, &a.playing, Some(&rev), &mut written)?;
        let sm = match &a.stopped {
            Some(s) => Some(write_image(&dir, s, Some(&rev), &mut written)?),
            None => None,
        };
        let meta = Meta { version: META_VERSION, name: a.name.clone(), created_at: a.created_at, playing: pm, stopped: sm };
        package::write_new(&dir, META_FILE, &serde_json::to_vec_pretty(&meta)?)?;
    }
    let at = Dirs { avatars: set.to_path_buf(), ..dirs.clone() };
    for a in &planned.avatars {
        load(&at, &a.id).map_err(|e| in_avatar(&a.id, e))?;
    }
    Ok(())
}

/// 入れ替えの途中で落ちたあとの戻し（起動のとき。**`avatars\` を作るより前**に呼ぶ（作ったあとでは「ある」になって戻せない）。`avatars-staging\` を消す前に呼ぶ）。`avatars\` が無く、退けた前の立ち絵
/// （`avatars-staging\replaced-<印>`）があれば、いちばん新しいものを `avatars\` へ戻す。戻したら true。
/// `avatars\` があれば何もしない（入れ替えが済んでいる。退けたものは掃除で消える）。リンクは戻さない（辿らない）
pub fn recover_interrupted(dirs: &Dirs) -> bool {
    let _f = files_lock();
    if fs::symlink_metadata(&dirs.avatars).is_ok() {
        return false;
    }
    match fs::symlink_metadata(&dirs.avatar_staging) {
        Ok(m) if m.is_dir() && !package::is_reparse(&m) => {}
        _ => return false,
    }
    let Ok(rd) = fs::read_dir(&dirs.avatar_staging) else { return false };
    // 選ぶのは名前の順でいちばん新しいもの（名前に退けた時刻を入れてある。更新時刻は、前の退け残しを消しかけて進むことがあるので使わない）
    let mut found: Vec<(u64, String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !name.starts_with("replaced-") {
                return None;
            }
            // 形の違う名前（このアプリが書く形でないもの）は時刻 0（いちばん古い）として、ほかに無いときだけ戻す
            let at = replaced_time(&name).unwrap_or(0);
            let m = fs::symlink_metadata(e.path()).ok()?;
            (m.is_dir() && !package::is_reparse(&m)).then(|| (at, name, e.path()))
        })
        .collect();
    found.sort();
    let Some((_, _, newest)) = found.pop() else { return false };
    match rename_retrying(&newest, &dirs.avatars) {
        Ok(()) => {
            tracing::warn!("avatars were put back after an interrupted settings import");
            true
        }
        Err(e) => {
            tracing::warn!("avatars could not be put back after an interrupted settings import: {e}");
            false
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    thread_local! {
        static STOP: Cell<bool> = const { Cell::new(false) };
    }

    /// テスト用：この糸（スレッド）の次の置き換えを、2回の名前の変えの間で止める
    pub(crate) fn stop_between_renames_next() {
        STOP.with(|s| s.set(true));
    }

    pub(super) fn stop_between_renames() -> bool {
        STOP.with(|s| s.replace(false))
    }
}
