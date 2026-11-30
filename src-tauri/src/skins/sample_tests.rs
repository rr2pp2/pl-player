//! 見本の立ち絵「くじら」（v3.9.1）と「ペンギン」（v3.13.0）のテスト。新しく入れた人はくじらだけ選ぶ・上げた人は選ばない・
//! 3.12.x から上げた人（くじらを残した・消した）にはペンギンだけが一度足される・消したら戻らない・30 体の上限・
//! 入れられなかったら次の起動でもう一度・印を書けなければ作らない・作業中の印のまま落ちたら入れ直さない・設定の zip の読み込みで印が変わらない・ほかの立ち絵と同じに扱えること。
//! あわせて、配布の zip に入れるスキンの見本（くもくじら・ペンギン。v3.11.0 から全部入り。v3.13.0 でアイコンを Dark 用と Light 用に分けた）が
//! 今のアプリの取り込みを通り、アイコンが全部使われること。

use std::fs;
use std::path::PathBuf;

use super::*;
use crate::settings::backup;
use crate::skins::avatars::{StoppedChange, CHOICE_SKIN};
use crate::skins::package;
use crate::skins::testkit::*;

const VER: &str = "3.9.1";
/// 見本のスキンを通すアプリの版（今の版）。v3.12.0 から見本は IconShufflePlay を持つので、minAppVersion は 3.12.0
const SKIN_APP_VER: &str = env!("CARGO_PKG_VERSION");
/// 見本のスキンの minAppVersion（IconShufflePlay を知らない 3.11.1 までの版は、知らない名前として取り込みを断るため。
/// v3.13.0 の見本は 89 ファイルで、3.11.1 までの上限 64 も超える）
const SKIN_MIN_APP_VER: &str = "3.12.0";
const HANDLED: [Outcome; 2] = [Outcome::AlreadyHandled, Outcome::AlreadyHandled];

fn base(tag: &str) -> PathBuf {
    let b = crate::test_tmp().join(format!("plp-sample-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&b);
    fs::create_dir_all(&b).unwrap();
    b
}

fn dirs(tag: &str) -> Dirs {
    Dirs::new(&base(tag))
}

fn mem_db(tag: &str) -> Db {
    Db::open_memory(&format!("sample_{tag}")).unwrap()
}

fn mark_value(db: &Db) -> Option<serde_json::Value> {
    db::settings::get(db, MARK_KEY).unwrap()
}

/// 一覧の名前（並びは作った時刻の順。同じミリ秒に作ると id の順になるので、テストでは並べ替えて比べる）
fn names(d: &Dirs) -> Vec<String> {
    let mut v: Vec<String> = avatars::list(d).into_iter().map(|a| a.name).collect();
    v.sort();
    v
}

fn sorted(v: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn small_avatar(d: &Dirs, name: &str) -> String {
    let (p, _) = avatars::pick_bytes(png(&shape(16, 24, [90, 90, 200], true)), "p.png", Slot::Playing).unwrap();
    avatars::create(d, name, &p, None).unwrap().id
}

fn both_added(out: [Outcome; 2]) -> (String, String) {
    match out {
        [Outcome::Added(k), Outcome::Added(p)] => (k, p),
        other => panic!("{other:?}"),
    }
}

/// 3.12.x までの版で、くじらだけを入れた形（印は kujira だけ）
fn as_3_12(db: &Db, d: &Dirs) -> String {
    let Outcome::Added(id) = install_sample(db, d, &SAMPLES[0]) else { panic!() };
    assert_eq!(mark_value(db), Some(serde_json::json!({ "kujira": "added" })));
    id
}

/// 見本の並びと絵：くじら → ペンギン。絵はリポジトリの見本と同じファイル
#[test]
fn samples_are_kujira_then_penguin() {
    assert_eq!(SAMPLES.each_ref().map(|s| (s.key, s.name)), [(KUJIRA, KUJIRA_NAME), (PENGUIN, PENGUIN_NAME)]);
    assert_eq!(fs::read(samples_root().join("penguin").join("character").join("playing.png")).unwrap(), PENGUIN_PLAYING);
    assert_eq!(fs::read(samples_root().join("penguin").join("character").join("stopped.png")).unwrap(), PENGUIN_STOPPED);
    assert_ne!(KUJIRA_PLAYING, PENGUIN_PLAYING);
}

/// 新しく入れた人：くじらとペンギンを入れ、くじらだけを使う立ち絵にも選んで保存する（初めての起動から右にくじらが出る）。二度目からは何もしない
#[test]
fn fresh_install_adds_both_and_chooses_kujira() {
    let db = mem_db("fresh");
    let d = dirs("fresh");
    let mut s = store::load(&db);
    let (id, pid) = both_added(install_at_start(&db, &d, true, &mut s));
    assert_eq!(names(&d), sorted(&[KUJIRA_NAME, PENGUIN_NAME]));
    assert_eq!(s.skin.avatar, format!("avatar:{id}"));
    assert_ne!(s.skin.avatar, format!("avatar:{pid}"));
    assert!(s.skin.character_visible);
    // 保存してある（次の起動でも同じ）
    assert_eq!(store::load(&db).skin.avatar, format!("avatar:{id}"));
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "added", "penguin": "added" })));
    // 使う立ち絵として解ける（スキンは既定のまま）
    let r = avatars::resolve(&s.skin.avatar, None, false, |i| avatars::load(&d, i).map(|a| a.character()), |_| Ok(None));
    assert!(r.fallback.is_none());
    let c = r.character.unwrap();
    assert_eq!((c.playing.width, c.playing.height, c.stopped.width, c.stopped.height), (450, 950, 450, 950));
    // 一覧はくじらが先（作った順。同じミリ秒でなければ）
    let list = avatars::list(&d);
    assert!(list.iter().any(|a| a.id == id && a.name == KUJIRA_NAME));
    assert!(list.iter().any(|a| a.id == pid && a.name == PENGUIN_NAME));
    // 次の起動（DB がもうある）・もう一度「新しく入れた人」と言われても、入れ直さない
    for fresh in [false, true] {
        let mut again = store::load(&db);
        assert_eq!(install_at_start(&db, &d, fresh, &mut again), HANDLED);
        assert_eq!(again, store::load(&db));
    }
    assert_eq!(avatars::count(&d), 2);
}

/// 3.9.0 までの版から上げた人：一覧に2つとも足すだけ。使う立ち絵・見た目は変えない（設定を一度も変えていない人も、DB があれば上げた人）
#[test]
fn upgrade_adds_both_but_keeps_the_choice() {
    for (i, before) in [None, Some("skin"), Some("none"), Some("skin:quiet-paper"), Some("mine")].into_iter().enumerate() {
        let db = mem_db(&format!("upgrade_{i}"));
        let d = dirs(&format!("upgrade-{i}"));
        let mine = small_avatar(&d, "Mine");
        if let Some(v) = before {
            let mut s = store::load(&db);
            s.skin.set_avatar(&if v == "mine" { format!("avatar:{mine}") } else { v.to_string() });
            store::save(&db, &s).unwrap();
        }
        let raw_before = db::settings::get(&db, "app").unwrap();
        let mut s = store::load(&db);
        let loaded = s.clone();
        both_added(install_at_start(&db, &d, false, &mut s));
        assert_eq!(s, loaded, "{before:?}");
        // 設定は書かない（値が無かった人は無いまま）
        assert_eq!(db::settings::get(&db, "app").unwrap(), raw_before, "{before:?}");
        assert_eq!(names(&d), sorted(&["Mine", KUJIRA_NAME, PENGUIN_NAME]), "{before:?}");
    }
}

/// 3.12.x から上げた人（くじらの印がある）：くじらを残している人にも消した人にも、ペンギンだけが一度足される。
/// 使う立ち絵（くじら・スキン・出さない）は変えない。新しく入れた人と言われても、くじらはこの起動で入れていないので選び直さない
#[test]
fn upgrade_from_3_12_adds_only_penguin_once() {
    for keep_kujira in [true, false] {
        for (j, choose) in ["kujira", "skin", "none"].into_iter().enumerate() {
            let tag = format!("from312_{keep_kujira}_{j}");
            let db = mem_db(&tag);
            let d = dirs(&tag.replace('_', "-"));
            let kujira = as_3_12(&db, &d);
            if !keep_kujira {
                avatars::delete(&d, &kujira).unwrap();
            }
            if choose == "kujira" && keep_kujira {
                let mut s = store::load(&db);
                s.skin.set_avatar(&format!("avatar:{kujira}"));
                store::save(&db, &s).unwrap();
            } else if choose != "kujira" {
                let mut s = store::load(&db);
                s.skin.set_avatar(choose);
                store::save(&db, &s).unwrap();
            }
            let raw_before = db::settings::get(&db, "app").unwrap();
            for fresh in [false, true] {
                let mut s = store::load(&db);
                let loaded = s.clone();
                let out = install_at_start(&db, &d, fresh, &mut s);
                if fresh {
                    // 2回目の起動：もう何もしない
                    assert_eq!(out, HANDLED, "{tag}");
                } else {
                    assert_eq!(out[0], Outcome::AlreadyHandled, "{tag}");
                    assert!(matches!(out[1], Outcome::Added(_)), "{tag} {out:?}");
                }
                assert_eq!(s, loaded, "{tag}");
                assert_eq!(db::settings::get(&db, "app").unwrap(), raw_before, "{tag}");
            }
            let want: &[&str] = if keep_kujira { &[KUJIRA_NAME, PENGUIN_NAME] } else { &[PENGUIN_NAME] };
            assert_eq!(names(&d), sorted(want), "{tag}");
            assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "added", "penguin": "added" })), "{tag}");
            // ペンギンを消しても戻らない（くじらも戻らない）
            let penguin = avatars::list(&d).into_iter().find(|a| a.name == PENGUIN_NAME).unwrap().id;
            avatars::delete(&d, &penguin).unwrap();
            for fresh in [false, true] {
                let mut s = store::load(&db);
                assert_eq!(install_at_start(&db, &d, fresh, &mut s), HANDLED, "{tag}");
            }
            let want: &[&str] = if keep_kujira { &[KUJIRA_NAME] } else { &[] };
            assert_eq!(names(&d), sorted(want), "{tag}");
        }
    }
}

/// 使う人が消したら、次の起動でも戻らない（新しく入れた人として起動し直しても）。片方だけ消しても、もう片方は残る
#[test]
fn deleted_samples_do_not_come_back() {
    for which in [0usize, 1, 2] {
        let db = mem_db(&format!("deleted_{which}"));
        let d = dirs(&format!("deleted-{which}"));
        let mut s = store::load(&db);
        let (id, pid) = both_added(install_at_start(&db, &d, true, &mut s));
        if which != 1 {
            avatars::delete(&d, &id).unwrap();
        }
        if which != 0 {
            avatars::delete(&d, &pid).unwrap();
        }
        for fresh in [false, true] {
            let mut s = store::load(&db);
            assert_eq!(install_at_start(&db, &d, fresh, &mut s), HANDLED);
        }
        let want: &[&str] = match which {
            0 => &[PENGUIN_NAME],
            1 => &[KUJIRA_NAME],
            _ => &[],
        };
        assert_eq!(names(&d), sorted(want), "{which}");
    }
}

/// 30 体が埋まっていたら足さず、入れたことにする（あとで枠を空けても入らない）。新しく入れた人でも選ばない。
/// 29 体なら、くじらだけが入り、ペンギンは入れたことにする（新しく入れた人ならくじらを選ぶ）
#[test]
fn full_avatars_skip_samples_for_good() {
    let db = mem_db("full");
    let d = dirs("full");
    let ids: Vec<String> = (0..MAX_AVATARS).map(|i| small_avatar(&d, &format!("A{i}"))).collect();
    let mut s = store::load(&db);
    assert_eq!(install_at_start(&db, &d, true, &mut s), [Outcome::Full, Outcome::Full]);
    assert_eq!(s.skin.avatar, CHOICE_SKIN);
    assert_eq!(avatars::count(&d), MAX_AVATARS);
    assert!(!names(&d).iter().any(|n| n == KUJIRA_NAME || n == PENGUIN_NAME));
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "full", "penguin": "full" })));
    avatars::delete(&d, &ids[0]).unwrap();
    assert_eq!(install_once(&db, &d), HANDLED);
    assert_eq!(avatars::count(&d), MAX_AVATARS - 1);

    let db = mem_db("almost_full");
    let d = dirs("almost-full");
    for i in 0..MAX_AVATARS - 1 {
        small_avatar(&d, &format!("A{i}"));
    }
    let mut s = store::load(&db);
    let out = install_at_start(&db, &d, true, &mut s);
    let Outcome::Added(id) = &out[0] else { panic!("{out:?}") };
    assert_eq!(out[1], Outcome::Full);
    assert_eq!(s.skin.avatar, format!("avatar:{id}"));
    assert_eq!(avatars::count(&d), MAX_AVATARS);
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "added", "penguin": "full" })));
}

/// 入れられなかった（立ち絵のフォルダに書けない）ときは印を付けず、次の起動でもう一度試す。そのときは上げた人と同じ（選ばない）
#[test]
fn failed_install_is_retried_without_choosing() {
    let db = mem_db("failed");
    let b = base("failed");
    let d = Dirs::new(&b);
    fs::write(&d.avatars, b"not a folder").unwrap();
    let mut s = store::load(&db);
    let out = install_at_start(&db, &d, true, &mut s);
    assert!(out.iter().all(|o| matches!(o, Outcome::Failed(_))), "{out:?}");
    assert_eq!(s.skin.avatar, CHOICE_SKIN);
    assert_eq!(mark_value(&db), None);
    assert!(db::settings::get(&db, "app").unwrap().is_none());
    fs::remove_file(&d.avatars).unwrap();
    let mut s = store::load(&db);
    both_added(install_at_start(&db, &d, false, &mut s));
    assert_eq!(s.skin.avatar, CHOICE_SKIN);
    assert_eq!(names(&d), sorted(&[KUJIRA_NAME, PENGUIN_NAME]));
}

/// settings 表の印への書き込みを断る（ディスクが一杯・DB が壊れたなどの代わり）。`when` は SQLite の条件（NEW・OLD が使える）
fn block_mark(db: &Db, name: &str, ops: &[&str], when: &str) {
    for op in ops {
        let row = if *op == "DELETE" { "OLD" } else { "NEW" };
        db.writer()
            .execute_batch(&format!(
                "CREATE TRIGGER {name}_{op} BEFORE {op} ON settings WHEN {row}.key = '{MARK_KEY}' AND ({when}) \
                 BEGIN SELECT RAISE(ABORT, 'blocked'); END;"
            ))
            .unwrap();
    }
}

fn unblock_mark(db: &Db, name: &str, ops: &[&str]) {
    for op in ops {
        db.writer().execute_batch(&format!("DROP TRIGGER {name}_{op};")).unwrap();
    }
}

/// 印を書けないときは作らない。書けない間は何度起動しても増えない。書けるようになったら上げた人として足す
#[test]
fn unwritable_mark_adds_nothing() {
    let db = mem_db("nomark");
    let d = dirs("nomark");
    block_mark(&db, "nomark", &["INSERT", "UPDATE"], "1");
    for fresh in [true, false, false] {
        let mut s = store::load(&db);
        let out = install_at_start(&db, &d, fresh, &mut s);
        assert!(out.iter().all(|o| matches!(o, Outcome::Failed(_))), "{out:?}");
        assert_eq!(s.skin.avatar, CHOICE_SKIN);
        assert_eq!(avatars::count(&d), 0);
        assert_eq!(mark_value(&db), None);
    }
    assert!(db::settings::get(&db, "app").unwrap().is_none());
    unblock_mark(&db, "nomark", &["INSERT", "UPDATE"]);
    let mut s = store::load(&db);
    both_added(install_at_start(&db, &d, false, &mut s));
    assert_eq!(s.skin.avatar, CHOICE_SKIN);
    assert_eq!(names(&d), sorted(&[KUJIRA_NAME, PENGUIN_NAME]));
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "added", "penguin": "added" })));
}

/// 作業中の印が残っていたら（作った直後に落ちたなど）、次の起動では入れ直さない（新しく入れた人として起動しても）。
/// 印は見本ごとなので、くじらが作業中のままでもペンギンは入る
#[test]
fn pending_mark_is_not_retried() {
    let db = mem_db("pending");
    let d = dirs("pending");
    db::settings::set(&db, MARK_KEY, &serde_json::json!({ "kujira": "pending", "penguin": "pending" })).unwrap();
    for fresh in [true, false] {
        let mut s = store::load(&db);
        assert_eq!(install_at_start(&db, &d, fresh, &mut s), HANDLED);
        assert_eq!(s.skin.avatar, CHOICE_SKIN);
        assert_eq!(avatars::count(&d), 0);
    }
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "pending", "penguin": "pending" })));

    let db = mem_db("pending_kujira");
    let d = dirs("pending-kujira");
    db::settings::set(&db, MARK_KEY, &serde_json::json!({ "kujira": "pending" })).unwrap();
    let mut s = store::load(&db);
    let out = install_at_start(&db, &d, true, &mut s);
    assert_eq!(out[0], Outcome::AlreadyHandled);
    assert!(matches!(out[1], Outcome::Added(_)));
    // ペンギンは選ばない（新しく入れた人でも）
    assert_eq!(s.skin.avatar, CHOICE_SKIN);
    assert_eq!(names(&d), [PENGUIN_NAME]);
}

/// 作れたあと「入れた」の印を書けなかった：作業中の印が残り、次の起動で増えない。この起動の「選ぶ」は今までどおり
#[test]
fn added_mark_unwritable_keeps_pending() {
    let db = mem_db("noadded");
    let d = dirs("noadded");
    block_mark(&db, "noadded", &["INSERT", "UPDATE"], "NEW.value LIKE '%\"added\"%'");
    let mut s = store::load(&db);
    let (id, _) = both_added(install_at_start(&db, &d, true, &mut s));
    assert_eq!(s.skin.avatar, format!("avatar:{id}"));
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "pending", "penguin": "pending" })));
    for fresh in [true, false] {
        let mut again = store::load(&db);
        assert_eq!(install_at_start(&db, &d, fresh, &mut again), HANDLED);
    }
    assert_eq!(avatars::count(&d), 2);
}

/// 作れず、作業中の印も外せなかった：作業中のまま残り、もう試さない（入らない形が残るのは許す）。
/// 外せたときは、ほかの名前の印を残して外す
#[test]
fn failed_install_with_stuck_pending_is_not_retried() {
    let db = mem_db("stuck");
    let d = dirs("stuck");
    fs::write(&d.avatars, b"not a folder").unwrap();
    // 外せたとき：ほかの名前は残る
    db::settings::set(&db, MARK_KEY, &serde_json::json!({ "other": "added" })).unwrap();
    assert!(install_once(&db, &d).iter().all(|o| matches!(o, Outcome::Failed(_))));
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "other": "added" })));
    // 外せないとき（キーを消すのを断る）：くじらは印がくじらだけなのでキーごと消そうとして断られ、作業中のまま残る。
    // ペンギンの印は、くじらの印が残っているので書き換え（UPDATE）で外せる
    db::settings::remove(&db, MARK_KEY).unwrap();
    block_mark(&db, "stuck", &["DELETE"], "1");
    let mut s = store::load(&db);
    let out = install_at_start(&db, &d, true, &mut s);
    assert!(out.iter().all(|o| matches!(o, Outcome::Failed(_))), "{out:?}");
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "kujira": "pending" })));
    unblock_mark(&db, "stuck", &["DELETE"]);
    fs::remove_file(&d.avatars).unwrap();
    let mut s = store::load(&db);
    let out = install_at_start(&db, &d, false, &mut s);
    assert_eq!(out[0], Outcome::AlreadyHandled);
    assert!(matches!(out[1], Outcome::Added(_)));
    assert_eq!(names(&d), [PENGUIN_NAME]);
}

/// 印が読めない形（手で書き換えたなど）なら、入れたことにする（二重に入れない側）。ほかの見本の名前は印を消さずに足せる
#[test]
fn unreadable_mark_counts_as_handled() {
    let db = mem_db("mark");
    let d = dirs("mark");
    db::settings::set(&db, MARK_KEY, &serde_json::json!("yes")).unwrap();
    assert_eq!(install_once(&db, &d), HANDLED);
    db::settings::set(&db, MARK_KEY, &serde_json::json!({ "other": "added" })).unwrap();
    both_added(install_once(&db, &d));
    assert_eq!(mark_value(&db), Some(serde_json::json!({ "other": "added", "kujira": "added", "penguin": "added" })));
}

/// 入れた見本の立ち絵は、使う人が追加した立ち絵と同じに扱える（使う・変更・停止中を外す・出さない・削除）
#[test]
fn samples_are_ordinary_avatars() {
    let db = mem_db("ordinary");
    let d = dirs("ordinary");
    let (id, pid) = both_added(install_once(&db, &d));
    for (sample, id) in SAMPLES.iter().zip([&id, &pid]) {
        let a = avatars::load(&d, id).unwrap();
        assert_eq!(a.name(), sample.name);
        let sum = a.summary();
        assert!(sum.has_stopped && !sum.animated && sum.broken.is_none());
        let c = a.character();
        assert_eq!((c.playing.width, c.playing.height, c.stopped.width, c.stopped.height), (450, 950, 450, 950));
        // 絵はアプリに埋め込んだものをそのまま写す
        let dir = d.avatars.join(id);
        assert_eq!(fs::read(dir.join("playing.png")).unwrap(), sample.playing);
        assert_eq!(fs::read(dir.join("stopped.png")).unwrap(), sample.stopped);
        // 使う
        assert_eq!(avatars::check_choice(&d, &format!("avatar:{id}"), VER).unwrap(), format!("avatar:{id}"));
    }
    // 変更：名前・停止中を外す
    let u = avatars::update(&d, &id, "くじら（青）", None, StoppedChange::Remove).unwrap();
    assert_eq!(u.name, "くじら（青）");
    assert!(!u.has_stopped);
    // 出さない（選んでいても出ない）
    let none = avatars::resolve("none", None, false, |i| avatars::load(&d, i).map(|a| a.character()), |_| Ok(None));
    assert!(none.character.is_none());
    // 削除
    avatars::delete(&d, &id).unwrap();
    avatars::delete(&d, &pid).unwrap();
    assert_eq!(avatars::count(&d), 0);
    assert_eq!(install_once(&db, &d), HANDLED);
}

/// 設定のバックアップ（zip）：印は zip に入らず、読み込んでも増えない・消えない。読み込んだあとの起動でも入れ直さない。
/// v3.14.0：立ち絵の画像は zip に入り、読み込むと置き換わる（A のくじらとペンギンが B に入る。B の印はそのままで、見本は足し直さない）
#[test]
fn settings_zip_does_not_touch_the_mark() {
    let bg = base("zip-bg");
    // A：新しく入れた人（くじらを選んでいる）
    let a = mem_db("zip_a");
    let da = dirs("zip-a");
    let mut sa = store::load(&a);
    let (ka, pa) = both_added(install_at_start(&a, &da, true, &mut sa));
    let (entries, _) = backup::export_entries(&a, &sa, &bg, &da).unwrap();
    for e in &entries {
        let text = String::from_utf8_lossy(&e.data);
        assert!(!text.contains(MARK_KEY) && !text.contains("sampleAvatars"), "{}", e.name);
    }
    // B：上げた人で見本を2つとも消した（印はある・立ち絵は無い）→ A の zip を読み込んでも印は同じ・見本は足し直さない
    let b = mem_db("zip_b");
    let db_ = dirs("zip-b");
    let (kb, pb) = both_added(install_once(&b, &db_));
    avatars::delete(&db_, &kb).unwrap();
    avatars::delete(&db_, &pb).unwrap();
    let mark_b = mark_value(&b);
    backup::import_entries(&b, &entries, &bg, &db_).unwrap();
    assert_eq!(mark_value(&b), mark_b);
    assert_eq!(install_once(&b, &db_), HANDLED);
    // 入っているのは A の2体（同じ id。くじらを選んだ設定もそのまま使える）
    let mut got: Vec<String> = avatars::list(&db_).into_iter().map(|x| x.id).collect();
    got.sort();
    let mut want = vec![ka.clone(), pa];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(store::load(&b).skin.avatar, format!("avatar:{ka}"));
    // C：まだ入れていない DB へ読み込んでも、印は付かない（読み込みは印を作らない。次の起動で上げた人として足す）
    let c = mem_db("zip_c");
    let dc = dirs("zip-c");
    backup::import_entries(&c, &entries, &bg, &dc).unwrap();
    assert_eq!(mark_value(&c), None);
    // 印に似た名前を書き足した zip（settings.json の項目・別のファイル）でも、印は変わらない
    let mut forged = entries.clone();
    for e in forged.iter_mut().filter(|e| e.name == "settings.json") {
        let mut v: serde_json::Value = serde_json::from_slice(&e.data).unwrap();
        v["sampleAvatars"] = serde_json::json!({});
        v[MARK_KEY] = serde_json::json!({});
        e.data = serde_json::to_vec(&v).unwrap();
    }
    forged.push(crate::settings::zip::Entry { name: format!("{MARK_KEY}.json"), data: b"{}".to_vec() });
    backup::import_entries(&b, &forged, &bg, &db_).unwrap();
    assert_eq!(mark_value(&b), mark_b);
    backup::import_entries(&c, &forged, &bg, &dc).unwrap();
    assert_eq!(mark_value(&c), None);
}

/// 新しく入れた人の見分け方：データのフォルダにライブラリの DB があるか
#[test]
fn fresh_install_is_told_by_the_library_db() {
    let b = base("fresh-check");
    assert!(is_fresh_install(&b));
    assert!(is_fresh_install(&b.join("missing-folder")));
    fs::write(b.join("library.db"), b"").unwrap();
    assert!(!is_fresh_install(&b));
}

/// 動作確認用：3.12.x から上げた人の形（くじらの印があり、立ち絵がまだ入っていない／入っている）をデータフォルダに作る。
/// アプリを起動すると、上げた人としてペンギンだけが足される。`PL_SAMPLE_312=kept` ならくじらを入れた形、`deleted` なら消した形。
/// 走らせ方：`PL_PLAYER_DATA_DIR=<プロジェクト内のフォルダ> PL_SAMPLE_312=kept cargo test --lib skins::sample::tests::seed_3_12_user -- --ignored --nocapture`
#[test]
#[ignore]
fn seed_3_12_user() {
    let data = PathBuf::from(std::env::var("PL_PLAYER_DATA_DIR").expect("PL_PLAYER_DATA_DIR"));
    let how = std::env::var("PL_SAMPLE_312").unwrap_or_else(|_| "kept".into());
    fs::create_dir_all(&data).unwrap();
    let db = Db::open(&data.join("library.db"), data.join("thumbs")).unwrap();
    let d = Dirs::new(&data);
    let Outcome::Added(id) = install_sample(&db, &d, &SAMPLES[0]) else { panic!("kujira was already handled here") };
    if how == "deleted" {
        avatars::delete(&d, &id).unwrap();
    }
    println!("3.12 user ({how}): mark {:?}, avatars {:?}", mark_value(&db), names(&d));
}

/// 見本のスキン（v3.11.0 から2つ）：samples\ の中のフォルダ・id・名前・フォルダの外から足すファイル（zip の中の名前, samples\ からの場所）。
/// scripts\release-samples.mts の `SAMPLE_SKINS` と同じ
const SAMPLE_SKINS: [(&str, &str, &str, &[(&str, &str)]); 2] = [
    ("kumokujira", "kumokujira-sample", "くもくじら（見本）", &[("character/playing.png", "kujira/playing.png"), ("character/stopped.png", "kujira/stopped.png")]),
    ("penguin", "penguin-sample", "ペンギン（見本）", &[]),
];

fn samples_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("samples")
}

fn walk(dir: &std::path::Path, prefix: &str, out: &mut Vec<String>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if e.path().is_dir() {
            walk(&e.path(), &rel, out);
        } else {
            out.push(rel);
        }
    }
}

/// 配布の zip の「見本」に入れるスキンの中身（zip の中の名前, samples\ からの場所）。scripts\release-samples.mts の `skinFileList` と同じ決まり：
/// フォルダの中のファイル全部と足すファイル。skin.json を先頭に、残りは zip の中の名前の順
fn sample_skin_files(dir: &str, extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut names = vec![];
    walk(&samples_root().join(dir), "", &mut names);
    let mut files: Vec<(String, String)> = names.into_iter().map(|n| (n.clone(), format!("{dir}/{n}"))).collect();
    files.extend(extra.iter().map(|(n, r)| (n.to_string(), r.to_string())));
    files.sort_by(|a, b| (a.0 != "skin.json", &a.0).cmp(&(b.0 != "skin.json", &b.0)));
    files
}

fn sample_skin_zip(dir: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let items: Vec<Z> = sample_skin_files(dir, extra)
        .into_iter()
        .map(|(name, rel)| Z::file(&name, &fs::read(samples_root().join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))).unwrap()).deflated())
        .collect();
    zip(&items)
}

/// 見本のスキンを今のアプリの取り込みに通す。警告なし・35 個のアイコン（状態ごと）とウィンドウ・トレイのアイコンが全部使われる・
/// 両テーマの色が確かめに通る（読みやすさの警告は画面が出すもので、取り込みを止めない。色の値の形が違えばここで断られる）
fn check_sample_skin(bytes: &[u8], tag: &str, id: &str, name: &str) {
    let d = dirs(tag);
    let (insp, staged) = package::inspect_bytes(bytes, &d, SKIN_APP_VER).unwrap_or_else(|e| panic!("{id}: {:?} {}", e.kind, e.detail));
    assert!(!insp.conflict);
    assert!(insp.warnings.is_empty(), "{id}: {:?}", insp.warnings);
    assert!(insp.ignored.is_empty() && !insp.unwrapped);
    assert_eq!(insp.id, id);
    assert_eq!(insp.name, name);
    assert!(insp.description.starts_with("スキン作りの見本。"), "{}", insp.description);
    assert!(insp.parts.appearance && insp.parts.application && insp.parts.character && !insp.parts.animated);
    assert_eq!(insp.min_app_version.as_deref(), Some(SKIN_MIN_APP_VER), "{id}");
    // v3.11.0：全部入り。skin.json・ボタンのアイコン 84 枚（35 個の状態ごと 42 × Dark・Light。v3.13.0 で分けた）・ウィンドウとトレイ・立ち絵2枚
    assert_eq!(insp.parts.icons, 35, "{id}");
    assert_eq!(insp.file_count, 1 + 84 + 2 + 2, "{id}");
    assert!(insp.file_count <= crate::skins::limits::MAX_FILES, "{id}");
    // 両テーマの色が入っている（形の違う値なら inspect_bytes が断る）
    let a = insp.appearance.as_ref().unwrap();
    assert!(a.dark.as_ref().map(|t| !t.tokens.is_empty()).unwrap_or(false), "{id}: dark");
    assert!(a.light.as_ref().map(|t| !t.tokens.is_empty()).unwrap_or(false), "{id}: light");
    package::commit(&staged, &d, SKIN_APP_VER).unwrap();
    package::discard(&staged);
    let inst = package::load(&d, id, SKIN_APP_VER).unwrap();
    let r = inst.resolve();
    // 35 個のアイコンの、状態ごとの絵が全部使われる（拒まれたり落とされたりしない）。手で入れるアイコンの枠と同じ数
    for (n, s) in crate::skins::icons::all_slots() {
        if crate::skins::icons::is_app(n) {
            continue;
        }
        let t = r.icons.get(n).and_then(|m| m.get(s)).unwrap_or_else(|| panic!("{id}: icon {n}/{s} is missing"));
        assert!(t.dark.is_some() && t.light.is_some(), "{id}: {n}/{s}");
        // v3.13.0：Dark 用と Light 用は別の絵
        assert_ne!(format!("{:?}", t.dark), format!("{:?}", t.light), "{id}: {n}/{s}");
    }
    assert_eq!(r.icons.values().map(|m| m.len()).sum::<usize>(), 42, "{id}");
    // ウィンドウとトレイのアイコンは、それぞれの絵（静止画で、正方形に整えられる）
    let (w, wrel) = inst.app_icon_exact(false).unwrap();
    let (t, trel) = inst.app_icon_exact(true).unwrap();
    assert_eq!((wrel.as_str(), trel.as_str()), ("app/window.png", "app/tray.png"));
    assert_eq!(crate::skins::images::app_icon_rgba(&fs::read(&w).unwrap(), &wrel, 256).unwrap().1, 256);
    assert_eq!(crate::skins::images::app_icon_rgba(&fs::read(&t).unwrap(), &trel, 64).unwrap().1, 64);
    let c = r.character.unwrap();
    assert_eq!((c.playing.width, c.playing.height, c.width_px, c.max_height_px), (450, 950, 220, 420));
    // 取り込んだスキンの立ち絵として選べる
    assert_eq!(avatars::check_choice(&d, &format!("skin:{id}"), SKIN_APP_VER).unwrap(), format!("skin:{id}"));
}

/// スキンの見本（くもくじら・ペンギン）は、今のアプリの確かめを警告なしで通る
#[test]
fn sample_skin_imports() {
    for (dir, id, name, extra) in SAMPLE_SKINS {
        check_sample_skin(&sample_skin_zip(dir, extra), &format!("skin-{dir}"), id, name);
    }
    // くじらの立ち絵は samples\kujira\ の1か所だけ（くもくじらのフォルダには置かない）。
    // v3.13.0 からペンギンの立ち絵もアプリに埋め込む（スキンの見本「ペンギン」の立ち絵と同じファイル）
    assert!(!samples_root().join("kumokujira").join("character").exists());
    let pfiles = sample_skin_files("penguin", SAMPLE_SKINS[1].3);
    assert!(pfiles.iter().any(|(n, r)| n == "character/playing.png" && r == "penguin/character/playing.png"));
    assert_eq!(fs::read(samples_root().join("penguin").join("character").join("playing.png")).unwrap(), PENGUIN_PLAYING);
    assert_eq!(fs::read(samples_root().join("penguin").join("character").join("stopped.png")).unwrap(), PENGUIN_STOPPED);
    // 埋め込んだくじらの絵が、くもくじらの zip の絵と同じ
    let files = sample_skin_files("kumokujira", SAMPLE_SKINS[0].3);
    assert!(files.iter().any(|(n, r)| n == "character/playing.png" && r == "kujira/playing.png"));
    assert_eq!(fs::read(samples_root().join("kujira").join("playing.png")).unwrap(), KUJIRA_PLAYING);
    assert_eq!(fs::read(samples_root().join("kujira").join("stopped.png")).unwrap(), KUJIRA_STOPPED);
}

/// v3.13.1：見本スキンのアイコン（ボタン・ウィンドウ・トレイ）は、絵と縁が画像の端に触れない。
/// いちばん外の1列（上下左右の端）の透明度はどれも 8 以下（縁の外側の薄いぼかしだけ。docs\着せ替え_仕様.md 6章「大きさ」の、
/// 縁の太さ＋1px の透明な余白）。96px のボタンのアイコンは、外から2列目も 128 未満（縁の外側の 1px は薄くする決まり）。
/// 3.13.0 のペンギンの「ごみ箱・削除」（Dark 用）は、上の端の列が 28・2列目が 237 で、縁が画像の端に触れていた。全数を数で当てる
#[test]
fn sample_icons_keep_a_transparent_margin() {
    let mut checked = 0;
    for (dir, ..) in SAMPLE_SKINS {
        for (name, rel) in sample_skin_files(dir, &[]) {
            if !name.ends_with(".png") || name.starts_with("character/") {
                continue;
            }
            let img = image::open(samples_root().join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))).unwrap().to_rgba8();
            let (w, h) = img.dimensions();
            let ring = |k: u32| -> u8 {
                let mut m = 0u8;
                for x in 0..w {
                    m = m.max(img.get_pixel(x, k)[3]).max(img.get_pixel(x, h - 1 - k)[3]);
                }
                for y in 0..h {
                    m = m.max(img.get_pixel(k, y)[3]).max(img.get_pixel(w - 1 - k, y)[3]);
                }
                m
            };
            assert!(ring(0) <= 8, "{rel}: the outermost ring has alpha {}", ring(0));
            if name.starts_with("icons/") {
                assert_eq!((w, h), (96, 96), "{rel}");
                assert!(ring(1) < 128, "{rel}: the second ring has alpha {}", ring(1));
            }
            checked += 1;
        }
    }
    // ボタンのアイコン 84 枚とウィンドウ・トレイ 2 枚ずつ、2つの見本で 172 枚
    assert_eq!(checked, 2 * (84 + 2));
}

/// 配布の zip に入れたスキンの見本（npm run release が作ったもの）を、今のアプリの確かめに通す。どちらの zip でもよい（id で見分ける）。
/// 走らせ方：`PL_SAMPLE_SKIN_ZIP=<release\PL-Player-<版>\見本\くもくじら.zip か ペンギン.zip> cargo test --lib skins::sample::tests::release_sample_skin_imports -- --ignored`
#[test]
#[ignore]
fn release_sample_skin_imports() {
    let p = PathBuf::from(std::env::var("PL_SAMPLE_SKIN_ZIP").expect("PL_SAMPLE_SKIN_ZIP"));
    let bytes = fs::read(&p).unwrap();
    let d = dirs("release-skin-peek");
    let (insp, staged) = package::inspect_bytes(&bytes, &d, SKIN_APP_VER).unwrap();
    package::discard(&staged);
    let (_, id, name, _) = SAMPLE_SKINS.iter().find(|s| s.1 == insp.id).unwrap_or_else(|| panic!("not a sample skin: {}", insp.id));
    check_sample_skin(&bytes, "release-skin", id, name);
    println!("ok: {} ({id})", p.file_name().unwrap().to_string_lossy());
}

/// 動作確認用のデータフォルダに、スキンの見本（くもくじら・ペンギン）を取り込む（アプリの取り込みと同じ処理。使うスキンは変えない）。
/// 「立ち絵」の欄に、取り込んだスキンの立ち絵のカードを並べて見るため（v3.12.0）。`skins::tests::seed_skins` と一緒に使える。
/// 走らせ方：`PL_PLAYER_DATA_DIR=<プロジェクト内のフォルダ> cargo test --lib skins::sample::tests::seed_sample_skins -- --ignored --nocapture`
#[test]
#[ignore]
fn seed_sample_skins() {
    let data = PathBuf::from(std::env::var("PL_PLAYER_DATA_DIR").expect("PL_PLAYER_DATA_DIR"));
    fs::create_dir_all(&data).unwrap();
    let d = Dirs::new(&data);
    for (dir, id, _, extra) in SAMPLE_SKINS {
        let (insp, staged) = package::inspect_bytes(&sample_skin_zip(dir, extra), &d, SKIN_APP_VER).unwrap_or_else(|e| panic!("{id}: {:?} {}", e.kind, e.detail));
        if insp.conflict {
            package::discard(&staged);
            println!("already installed {id}");
        } else {
            package::commit(&staged, &d, SKIN_APP_VER).unwrap();
            println!("installed {id}");
        }
    }
}
