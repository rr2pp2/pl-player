//! 設定の読み込み（zip）で、データのフォルダの中のフォルダを丸ごと入れ替える部品（v3.15.0）。
//!
//! v3.14.0 の立ち絵の入れ替え（`skins::avatars::backup`）から切り出し、立ち絵 `avatars\`・スキン `skins\`・手で入れたアイコン `icons\`
//! の3つで同じ作りを使う（同じ決まりを3か所に書かないため）。
//!
//! **入れ替え方**（どれも同じ）
//! 1. `<staging>\import-<印>\` に全部書いて確かめる（書くのと確かめるのは呼び出し側。`new_set` で場所を作る）
//! 2. 今の `<live>\` を `<staging>\replaced-<退けた時刻（ミリ秒・20 桁）>-<印>\` へ名前を変えて退ける
//! 3. 書いたものを `<live>\` へ名前を変えて入れる
//! 4. 呼び出し側が設定と DB を書き終え、画面が前の絵を手放してから、退けたものを消す（`Replaced` を手放したとき）。
//!    書けなかったら `rollback` で前のものに戻す
//!
//! - どの段で失敗しても、前のものが残る（2・3 が失敗したら書いたものを消して前のものを戻す）
//! - 名前の変えは、使われていて失敗したら 200ms ずつ 8 回までやり直す（`rename_retrying`。ウイルス対策ソフトやエクスプローラーが一瞬掴んだだけで、
//!   読み込み全体を落とさない）。それでも変えられないとき・`<live>\`・`<staging>\` がリンクのときは、呼び出し側が決めた「この PC の側の理由」の
//!   種別（`folder_kind`）で断る
//! - フォルダの名前を変えるだけなので、中のリンク（ジャンクション）は辿らない（消すときも `remove_dir_all` はリンクの先へ入らない）
//! - **2 と 3 の間でアプリが落ちると**、`<live>\` が無く、前のものは `<staging>\replaced-…` にだけある。次の起動で、`<live>\` を作る前に
//!   `recover_interrupted` が戻す（lib.rs の `prepare_data_dirs`。作ったあとでは「ある」になって戻せない。v3.14.0 の検査 2 回目の指摘）
//! - 戻すものは名前（退けた時刻）でいちばん新しいものを選ぶ（更新時刻は、前の退け残しを消しかけると進むので使わない）。
//!   v3.15.0：退けるときの時刻は、残っている退け残しのどれよりも大きくする（PC の時計が戻っていても、新しく退けたものがいちばん新しい名前になる）
//! - v3.15.1：`replaced-` で始まるのに形の違う名前（このアプリが書く `replaced-<20 桁>-<16 桁>` でないもの）は、戻す候補から外し、
//!   起動の片付け（`clean_staging`）でも消さずにそのまま残す（3.15.0 までは「いちばん古い」扱いで、ほかに無ければ戻していた。
//!   何が入っているか分からないものを正式の場所へ入れない・消さない）
//! - v3.15.1：設定の読み込みでは、退けた名前の印（最後の 16 桁）に読み込みの印（`settings::journal`）を使う。DB を確定させる前に落ちたとき、
//!   次の起動で「どの退けたものが、この読み込みのものか」を名前で見分けて戻すため（`undo_interrupted`）

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use crate::error::{AppError, AppResult, ErrorKind};
use crate::skins::package;

/// 名前を変えるやり直しの数と間（合わせて約 1.4 秒。設定の書く鍵を持っている間なので長くしない）
pub(crate) const RENAME_TRIES: u32 = 8;
pub(crate) const RENAME_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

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

/// 入れ替えの途中で落ちたあとを戻すとき・戻したあとで、退けたものを消すときに持つ鍵（`<live>\` の中を作る・消す処理と同じ鍵）
pub(crate) type LockFn = fn() -> MutexGuard<'static, ()>;

/// 入れ替える場所
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    /// 正式の場所（`avatars\`・`skins\`・`icons\`）
    pub live: &'a Path,
    /// 一時の場所（`avatars-staging\`・`skins-staging\`・`icons-staging\`）。画面からは読めない
    pub staging: &'a Path,
    /// ログと、テストで止める印に使う名前
    pub label: &'static str,
    /// この PC の側の理由（リンク・使われていて名前を変えられない）で断るときの種別（zip の不備とは別の文）
    pub folder_kind: ErrorKind,
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Place<'_> {
    pub(crate) fn folder_error(&self, why: impl std::fmt::Display) -> AppError {
        AppError::new(self.folder_kind, why.to_string())
    }

    /// 書く前の確かめ：正式の場所・一時の場所がリンクなら断る。フォルダでないものなら断る（無いのはよい）
    pub(crate) fn check(&self) -> AppResult<()> {
        for p in [self.live, self.staging] {
            match fs::symlink_metadata(p) {
                Ok(m) if package::is_reparse(&m) => return Err(self.folder_error(format!("{} folder is a link", name_of(p)))),
                Ok(m) if !m.is_dir() => return Err(self.folder_error(format!("{} is not a folder", name_of(p)))),
                _ => {}
            }
        }
        Ok(())
    }

    /// 書く場所（`<staging>\import-<印>\`）を作って返す。一時の場所がリンクなら断る
    pub(crate) fn new_set(&self) -> AppResult<PathBuf> {
        fs::create_dir_all(self.staging).map_err(|e| AppError::from_io(&e, self.staging))?;
        if fs::symlink_metadata(self.staging).map(|m| package::is_reparse(&m)).unwrap_or(false) {
            return Err(self.folder_error(format!("{} folder is a link", name_of(self.staging))));
        }
        let set = fresh(self.staging, "import");
        fs::create_dir(&set).map_err(|e| AppError::from_io(&e, &set))?;
        Ok(set)
    }

    /// 書いて確かめた `set` を正式の場所へ入れる（今のものは退ける）。失敗したら `set` を消し、前のものを戻して断る。
    /// `lock` は、あとで `rollback` するときに持つ鍵（呼び出し側がもう持っている鍵なら None）。
    /// v3.15.1：`token` は設定の読み込みの印（`settings::journal`）。退けたものの名前の最後に付ける（起動のとき、この読み込みで退けたものを見分ける）
    pub(crate) fn swap_in(&self, set: &Path, lock: Option<LockFn>, token: &str) -> AppResult<Replaced> {
        let old = match fs::symlink_metadata(self.live) {
            Err(_) => None,
            Ok(_) => {
                let old = replaced_name_with(self.staging, token);
                if let Err(e) = rename_retrying(self.live, &old) {
                    let _ = fs::remove_dir_all(set);
                    return Err(self.folder_error(format!(
                        "the {} folder could not be moved (in use?): {}",
                        self.label,
                        AppError::from_io(&e, Path::new(self.label)).detail
                    )));
                }
                Some(old)
            }
        };
        #[cfg(test)]
        if tests::stop_here(self.label) {
            // テスト用：2回の名前の変えの間でアプリが落ちた形を、そのまま残して返す（片付けない）
            return Err(self.folder_error("stopped between the renames (test)"));
        }
        if let Err(e) = rename_retrying(set, self.live) {
            if let Some(o) = &old {
                if rename_retrying(o, self.live).is_err() {
                    tracing::warn!("settings import: {} could not be put back after a failed replace", self.label);
                }
            }
            let _ = fs::remove_dir_all(set);
            return Err(self.folder_error(format!(
                "the new {} could not be moved in: {}",
                self.label,
                AppError::from_io(&e, Path::new(self.label)).detail
            )));
        }
        Ok(Replaced { live: self.live.to_path_buf(), staging: self.staging.to_path_buf(), old, done: false, lock, label: self.label })
    }
}

/// v3.15.0（検査 1 回目 N2）：書き出しで、正式の場所の中を一覧にしてよいか。無い（まだ1つも作っていない）か、リンクでないフォルダで
/// 中を読めるなら true。リンク・フォルダでないもの・読めない（権限など）なら false。false のときに「0 個」の目録を書くと、読み込んだ別の PC の
/// 中身が全部消える（置き換えは戻せない）ので、呼び出し側は目録を置かない（3.14.0 までの zip と同じく、読み込んでも触らない扱いにする）
pub(crate) fn listable(live: &Path) -> bool {
    match fs::symlink_metadata(live) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
        Ok(m) if package::is_reparse(&m) || !m.is_dir() => false,
        Ok(_) => fs::read_dir(live).is_ok(),
    }
}

/// `<dir>\<head>-<印>` の、まだ無い名前
fn fresh(dir: &Path, head: &str) -> PathBuf {
    loop {
        let p = dir.join(format!("{head}-{}", package::new_token()));
        if fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
}

/// `replaced-<時刻>-<印>` の時刻（形の違う名前は None。v3.15.1：戻す候補から外し、片付けでも消さない）
pub(crate) fn replaced_time(name: &str) -> Option<u64> {
    let (at, token) = name.strip_prefix("replaced-")?.split_once('-')?;
    (at.len() == 20 && package::valid_token(token)).then(|| at.parse().ok()).flatten()
}

/// 一時の場所に残っている退けたものの、いちばん大きい時刻
fn newest_replaced(staging: &Path) -> Option<u64> {
    fs::read_dir(staging).ok()?.flatten().filter_map(|e| replaced_time(e.file_name().to_str()?)).max()
}

/// 退けるときの時刻：今の時刻と、残っている退け残しの時刻 + 1 の大きいほう（時計が戻っていても、いちばん新しい名前になる）
fn replaced_at(staging: &Path) -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    match newest_replaced(staging) {
        Some(n) => now.max(n.saturating_add(1)),
        None => now,
    }
}

/// 退けたものの置き場所の名前：`replaced-<退けた時刻（ミリ秒・20 桁）>-<印>`。戻すときは名前の順（時刻の順）で選ぶ。
/// v3.15.1：読み込みは印を決めた `replaced_name_with` を使う。こちらはテストで落ちた形を作るときだけ
#[cfg(test)]
pub(crate) fn replaced_name(staging: &Path) -> PathBuf {
    fresh(staging, &format!("replaced-{:020}", replaced_at(staging)))
}

/// v3.15.1：印を決めた名前（`replaced-<時刻>-<token>`）。設定の読み込みの印を使う（`undo_interrupted` が名前で見分ける）。
/// 同じ名前がもうあれば（同じ印を2回使った。ふつうは起きない）時刻を 1 ずつ進める
pub(crate) fn replaced_name_with(staging: &Path, token: &str) -> PathBuf {
    debug_assert!(package::valid_token(token));
    let mut at = replaced_at(staging);
    loop {
        let p = staging.join(format!("replaced-{at:020}-{token}"));
        if fs::symlink_metadata(&p).is_err() {
            return p;
        }
        at = at.saturating_add(1);
    }
}

/// v3.15.1：印が `token` の退けたもの（`replaced-<20 桁>-<token>`）のうち、いちばん新しいもの。無ければ None。リンク・フォルダでないものは見ない
fn replaced_by(staging: &Path, token: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(staging).ok()?;
    let tail = format!("-{token}");
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let at = replaced_time(&name)?;
            if !name.ends_with(&tail) {
                return None;
            }
            let m = fs::symlink_metadata(e.path()).ok()?;
            (m.is_dir() && !package::is_reparse(&m)).then(|| (at, e.path()))
        })
        .max()
        .map(|(_, p)| p)
}

/// v3.15.1：設定の読み込みが DB を確定させる前に落ちたとき（`settings::journal::recover_at_start`）の戻し。
/// この読み込み（`token`）で退けたものがあれば、今の `<live>\`（入れたもの。無いこともある）を退けて消し、退けたものを `<live>\` へ戻す。
/// 退けたものが無く、読み込みの前に `<live>\` が無かった（`had_live` が false）のに今はあれば、それは入れたものなので退けて消す。
/// どちらでもなければ、この場所の入れ替えはまだ始まっていなかった（何もしない）。戻せなかったら false（ログに書く）
pub(crate) fn undo_interrupted(live: &Path, staging: &Path, token: &str, had_live: bool, label: &str) -> bool {
    let old = replaced_by(staging, token);
    let live_now = fs::symlink_metadata(live).ok();
    if old.is_none() && (had_live || live_now.is_none()) {
        return true;
    }
    if let Some(m) = &live_now {
        if package::is_reparse(m) {
            // 入れたものはリンクにならない。何が起きたか分からないので触らない
            tracing::warn!("{label}: the folder is a link; an interrupted settings import was not undone");
            return false;
        }
        let away = fresh(staging, "rolled-back");
        if let Err(e) = rename_retrying(live, &away) {
            tracing::warn!("{label} could not be moved away after an interrupted settings import: {e}");
            return false;
        }
        let _ = fs::remove_dir_all(&away);
    }
    if let Some(old) = old {
        if let Err(e) = rename_retrying(&old, live) {
            tracing::warn!("{label} could not be put back after an interrupted settings import: {e}");
            return false;
        }
    }
    tracing::warn!("{label} were put back: the settings import before the last exit did not finish");
    true
}

/// v3.15.1：起動のときの一時の場所の片付け。中身を消すが、`replaced-` で始まるのに形の違う名前のものは消さずに残す
/// （戻す候補にもしない。何が入っているか分からないため）。残すものが無ければ一時の場所ごと消す。一時の場所がリンクなら触らない
pub(crate) fn clean_staging(staging: &Path) {
    match fs::symlink_metadata(staging) {
        Ok(m) if m.is_dir() && !package::is_reparse(&m) => {}
        _ => return,
    }
    let Ok(rd) = fs::read_dir(staging) else { return };
    let mut kept = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("replaced-") && replaced_time(&name).is_none() {
            tracing::warn!("{}: left a folder of an unknown form alone: {name}", name_of(staging));
            kept += 1;
            continue;
        }
        let p = e.path();
        match fs::symlink_metadata(&p) {
            // リンクはリンクだけを外す（先は辿らない）
            Ok(m) if package::is_reparse(&m) => {
                let _ = fs::remove_dir(&p).or_else(|_| fs::remove_file(&p));
            }
            Ok(m) if m.is_dir() => {
                let _ = fs::remove_dir_all(&p);
            }
            Ok(_) => {
                let _ = fs::remove_file(&p);
            }
            Err(_) => {}
        }
    }
    if kept == 0 {
        let _ = fs::remove_dir_all(staging);
    }
}

/// 入れ替えたあとの、退けた前のもの。手放すと消す（呼び出し側が設定と DB を書き終え、画面が前の絵を手放してから）。
/// 設定や DB を書けなかったときは `rollback` で前のものに戻す
pub struct Replaced {
    live: PathBuf,
    staging: PathBuf,
    /// 退けた前のもの（前に無かったときは None）
    old: Option<PathBuf>,
    done: bool,
    lock: Option<LockFn>,
    label: &'static str,
}

impl Replaced {
    /// 入れ替えを戻す（入れたものを退けて消し、前のものを戻す）。戻せなかったら false（ログに書く）
    pub fn rollback(mut self) -> bool {
        self.done = true;
        let _f = self.lock.map(|l| l());
        #[cfg(test)]
        if tests::fail_rollback_here(self.label) {
            // テスト用：戻せなかった形（入れたものが残り、退けたものは一時の場所に残る）
            tracing::warn!("settings import: {} could not be put back after a failure (test)", self.label);
            return false;
        }
        let away = fresh(&self.staging, "rolled-back");
        let moved = match fs::symlink_metadata(&self.live) {
            Err(_) => true,
            Ok(_) => rename_retrying(&self.live, &away).is_ok(),
        };
        let back = moved
            && match &self.old {
                Some(old) => rename_retrying(old, &self.live).is_ok(),
                None => true,
            };
        if !back {
            tracing::warn!("settings import: {} could not be put back after a failure", self.label);
        }
        let _ = fs::remove_dir_all(&away);
        back
    }
}

impl Drop for Replaced {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Some(old) = &self.old {
            if let Err(e) = fs::remove_dir_all(old) {
                // 残っても、次の起動で一時の場所ごと消す（それぞれの clean_staging）
                tracing::warn!("settings import: the replaced {} could not be removed yet: {e}", self.label);
            }
        }
    }
}

impl std::fmt::Debug for Replaced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Replaced").field("label", &self.label).field("had_old", &self.old.is_some()).finish()
    }
}

/// 入れ替えの途中で落ちたあとの戻し（起動のとき。**`<live>\` を作るより前**、一時の場所を消す前に呼ぶ）。`<live>\` が無く、
/// 退けたもの（`<staging>\replaced-…`）があれば、名前の順でいちばん新しいものを `<live>\` へ戻す。戻したら true。
/// `<live>\` があれば何もしない（入れ替えが済んでいる。空でも「ある」。退けたものは掃除で消える）。リンクは戻さない（辿らない）
pub(crate) fn recover_interrupted(live: &Path, staging: &Path, label: &str) -> bool {
    if fs::symlink_metadata(live).is_ok() {
        return false;
    }
    match fs::symlink_metadata(staging) {
        Ok(m) if m.is_dir() && !package::is_reparse(&m) => {}
        _ => return false,
    }
    let Ok(rd) = fs::read_dir(staging) else { return false };
    let mut found: Vec<(u64, String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            // v3.15.1：形の違う名前（このアプリが書く形でないもの）は戻す候補にしない（消さずにそのまま残す。clean_staging も残す）。
            // 3.15.0 までは時刻 0（いちばん古い）として、ほかに無いときは戻していた
            let at = replaced_time(&name)?;
            let m = fs::symlink_metadata(e.path()).ok()?;
            (m.is_dir() && !package::is_reparse(&m)).then(|| (at, name, e.path()))
        })
        .collect();
    found.sort();
    let Some((_, _, newest)) = found.pop() else { return false };
    match rename_retrying(&newest, live) {
        Ok(()) => {
            tracing::warn!("{label} were put back after an interrupted settings import");
            true
        }
        Err(e) => {
            tracing::warn!("{label} could not be put back after an interrupted settings import: {e}");
            false
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    thread_local! {
        static STOP: Cell<Option<&'static str>> = const { Cell::new(None) };
    }

    /// テスト用：この糸（スレッド）の、`label` の次の入れ替えを、2回の名前の変えの間で止める
    pub(crate) fn stop_between_renames_next(label: &'static str) {
        STOP.with(|s| s.set(Some(label)));
    }

    thread_local! {
        static FAIL_ROLLBACK: Cell<Option<&'static str>> = const { Cell::new(None) };
    }

    /// テスト用：この糸（スレッド）の、`label` の次の戻しを失敗させる（v3.15.0 の検査 1 回目 N3）
    pub(crate) fn fail_rollback_next(label: &'static str) {
        FAIL_ROLLBACK.with(|s| s.set(Some(label)));
    }

    pub(super) fn fail_rollback_here(label: &str) -> bool {
        FAIL_ROLLBACK.with(|s| {
            if s.get() == Some(label) {
                s.set(None);
                true
            } else {
                false
            }
        })
    }

    pub(super) fn stop_here(label: &str) -> bool {
        STOP.with(|s| {
            if s.get() == Some(label) {
                s.set(None);
                true
            } else {
                false
            }
        })
    }

    use super::*;

    /// 時計が戻っていても、新しく退けたものの名前は、残っている退け残しのどれよりも新しい
    #[test]
    fn replaced_names_keep_going_up_when_the_clock_goes_back() {
        let d = crate::test_tmp().join(format!("plp-swap-clock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        // 未来の時刻（時計を戻す前に退けたもの）が残っている
        let future = format!("replaced-{:020}-{}", u64::MAX / 4, package::new_token());
        fs::create_dir(d.join(&future)).unwrap();
        let p = replaced_name(&d);
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(replaced_time(&name).unwrap() > replaced_time(&future).unwrap(), "{name} <= {future}");
        fs::create_dir(&p).unwrap();
        // もう一度退けても、さらに新しい
        let q = replaced_name(&d);
        assert!(replaced_time(&q.file_name().unwrap().to_string_lossy()).unwrap() > replaced_time(&name).unwrap());
        // 戻すときは、いちばん新しい名前（あとで退けたもの）を選ぶ
        let live = d.join("live");
        fs::create_dir(&q).unwrap();
        fs::write(q.join("mark"), b"newest").unwrap();
        assert!(recover_interrupted(&live, &d, "test"));
        assert_eq!(fs::read(live.join("mark")).unwrap(), b"newest");
        let _ = fs::remove_dir_all(&d);
    }

    /// v3.15.1（3.14.0 の検査3）：`replaced-` で始まるのに形の違う名前は、戻す候補にしない（いちばん古い扱いにもしない）。
    /// 形の合うものだけから、いちばん新しいものを戻す。形の違うものは、起動の片付けでも消さずに残す
    #[test]
    fn odd_replaced_names_are_never_put_back_nor_removed() {
        let d = crate::test_tmp().join(format!("plp-swap-odd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let staging = d.join("staging");
        let live = d.join("live");
        fs::create_dir_all(&staging).unwrap();
        let odd = [
            "replaced-x".to_string(),
            "replaced-123-0123456789abcdef".to_string(),
            format!("replaced-{:020}-NOTATOKEN", 5u64),
            format!("replaced-{:020}-0123456789abcdef-extra", 9u64),
            format!("replaced-{:020}", 7u64),
        ];
        for n in &odd {
            fs::create_dir(staging.join(n)).unwrap();
            fs::write(staging.join(n).join("mark"), n.as_bytes()).unwrap();
        }
        // 形の違うものしか無い：戻さない（`live\` は無いまま）
        assert!(!recover_interrupted(&live, &staging, "test"));
        assert!(fs::symlink_metadata(&live).is_err());
        // 形の合う古いもの（時刻 1）と形の違うものがある：形の合うものを戻す（3.15.0 までも同じ。形の違うものが「新しい」名前の並びでも選ばない）
        let good = staging.join(format!("replaced-{:020}-{}", 1u64, package::new_token()));
        fs::create_dir(&good).unwrap();
        fs::write(good.join("mark"), b"good").unwrap();
        assert!(recover_interrupted(&live, &staging, "test"));
        assert_eq!(fs::read(live.join("mark")).unwrap(), b"good");
        // 片付け：形の違うものは中身ごと残り、ほかの一時のもの（書きかけ・退け残し・ファイル）は消える
        fs::create_dir(staging.join("import-0123456789abcdef")).unwrap();
        fs::create_dir(staging.join(format!("replaced-{:020}-{}", 2u64, package::new_token()))).unwrap();
        fs::write(staging.join("loose.tmp"), b"x").unwrap();
        clean_staging(&staging);
        let mut left: Vec<String> = fs::read_dir(&staging).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        let mut want = odd.to_vec();
        want.sort();
        assert_eq!(left, want);
        for n in &odd {
            assert_eq!(fs::read(staging.join(n).join("mark")).unwrap(), n.as_bytes());
        }
        // 形の違うものが無ければ、一時の場所ごと消える（3.15.0 までと同じ）
        for n in &odd {
            fs::remove_dir_all(staging.join(n)).unwrap();
        }
        fs::create_dir(staging.join("import-0123456789abcdef")).unwrap();
        clean_staging(&staging);
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// v3.15.1：DB を確定させる前に落ちた読み込みの戻し（`undo_interrupted`）は、その読み込みの印の退けたものだけを戻す
    #[test]
    fn undo_puts_back_only_this_imports_folder() {
        let d = crate::test_tmp().join(format!("plp-swap-undo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let staging = d.join("staging");
        let live = d.join("live");
        fs::create_dir_all(&staging).unwrap();
        let (mine, other) = (package::new_token(), package::new_token());
        // 前の読み込みの退け残し（別の印）と、この読み込みで退けたもの。live は入れたもの
        fs::create_dir(staging.join(format!("replaced-{:020}-{other}", 9u64))).unwrap();
        fs::create_dir(staging.join(format!("replaced-{:020}-{mine}", 3u64))).unwrap();
        fs::write(staging.join(format!("replaced-{:020}-{mine}", 3u64)).join("mark"), b"before").unwrap();
        fs::create_dir(&live).unwrap();
        fs::write(live.join("mark"), b"zip").unwrap();
        assert!(undo_interrupted(&live, &staging, &mine, true, "test"));
        assert_eq!(fs::read(live.join("mark")).unwrap(), b"before");
        assert!(staging.join(format!("replaced-{:020}-{other}", 9u64)).is_dir(), "the other import's folder is not touched");
        // この場所の入れ替えが始まる前に落ちた（印の退けたものが無く、前から live があった）：何もしない
        assert!(undo_interrupted(&live, &staging, &package::new_token(), true, "test"));
        assert_eq!(fs::read(live.join("mark")).unwrap(), b"before");
        // 前は live が無かったのに今はある（入れたもの）：退けて消す
        let fresh_live = d.join("fresh");
        fs::create_dir(&fresh_live).unwrap();
        assert!(undo_interrupted(&fresh_live, &staging, &package::new_token(), false, "test"));
        assert!(!fresh_live.exists());
        // 2回の名前の変えの間（live が無い）：退けたものを戻す
        let t = package::new_token();
        let mid = d.join("mid");
        fs::create_dir(staging.join(format!("replaced-{:020}-{t}", 4u64))).unwrap();
        assert!(undo_interrupted(&mid, &staging, &t, true, "test"));
        assert!(mid.is_dir());
        let _ = fs::remove_dir_all(&d);
    }
}
