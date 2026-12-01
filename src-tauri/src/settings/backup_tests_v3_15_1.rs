//! v3.15.1 のテスト：3.14.0・3.15.0 で「次でよい」にした小さな直し。
//! - 設定の読み込みの DB の書き込みを1つのトランザクションに（途中で失敗したら DB は読み込み前のまま。入れ替えたフォルダも戻す）
//! - フォルダを入れ替えたあと DB を確定させる前に落ちたら、次の起動（本物の起動と同じ順）で入れ替えを戻す（settings::journal）
//! - 入れ替えの途中で落ちたときの戻し先：形の違う名前は戻さず、消さずに残す（settings::swap）
//! - スキンの取り込みは 30 個まで（設定の zip と同じ1つの値）
//! - リンクのスキンは書き出しの「入れなかった」に数える
//! - スキンの画像の版（取り込み・入れ替えのたびに変わる。画面は URL に付ける）
//!
//! 画像は testkit がその場で作る図形だけ。置き場所は target\test-tmp（作者のふだんのデータフォルダは使わない）。

use std::path::Path;

use super::tests_v3_14::{tree, Pc};
use super::tests_v3_15::{fill_b, install_skin, pc, pc_a, pc_b, skin_zip_bytes, snap, VER};
use super::*;
use crate::skins::{avatars, icons, package};

/// B を、DB がファイル（`data\library.db`。本物の起動が開く場所）の PC として作る。見本の立ち絵は「入れた」印を付けておく
/// （起動の用意で見本の立ち絵が足され、読み込みの前後を比べられなくなるため。3.15.0 の `seed_interrupted_looks` と同じ）
fn pc_b_file(tag: &str) -> Pc {
    let base = crate::test_tmp().join(format!("plp-bk3151-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let data = base.join("data");
    fs::create_dir_all(&data).unwrap();
    let db = Db::open(&data.join(journal::DB_FILE), data.join("artwork").join("embedded")).unwrap();
    db::settings::set(&db, crate::skins::sample::MARK_KEY, &serde_json::json!({"kujira": "added", "penguin": "added"})).unwrap();
    fill_b(Pc { db, dirs: Dirs::new(&data), bg: data.join("backgrounds"), base })
}

/// アプリが落ちて、もう一度起動したのと同じ順で開き直す（lib.rs の setup：データの置き場所の用意 `prepare_data_dirs` → DB を開く →
/// 立ち絵の用意 `start_avatars`、runtime::startup：スキン・手のアイコンの一時の場所の片付け）。前の DB の接続は閉じる
fn restart(p: &mut Pc) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let data = p.base.join("data");
    p.db = Db::open_memory(&format!("bk3151_closed_{}_{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))).unwrap();
    crate::prepare_data_dirs(&crate::data_paths(&data)).unwrap();
    p.db = Db::open(&data.join(journal::DB_FILE), data.join("artwork").join("embedded")).unwrap();
    let mut s = store::load(&p.db);
    crate::start_avatars(&p.db, &p.dirs, false, &mut s);
    package::clean_staging(&p.dirs);
    icons::start_clean_staging(&p.dirs);
}

fn journal_file(p: &Pc) -> std::path::PathBuf {
    p.base.join("data").join(journal::FILE)
}

/// スキンのフォルダの中身を除いた snap（スキンの derived\info.json には取り込むたびに変わる印が入るので、別の PC とは比べない）
fn snap_but_skins(p: &Pc) -> String {
    snap(p).lines().filter(|l| !l.starts_with("skins=")).collect::<Vec<_>>().join("\n")
}

fn installed_ids(d: &Dirs) -> Vec<String> {
    package::list(d, VER).into_iter().filter(|x| !x.builtin).map(|x| x.id).collect()
}

fn junction(at: &Path, to: &Path) -> bool {
    std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().map(|o| o.status.success()).unwrap_or(false)
}

/// A（書き出す側）：3.15.0 の A に、お気に入り・プレイリスト・ライブラリのフォルダ・手で直した印を足した zip
fn full_zip(tag: &str) -> Vec<zip::Entry> {
    let (a, s) = pc_a(tag);
    let t1 = db::tracks::id_by_path(&a.db, "C:/m/1.mp3").unwrap().unwrap();
    let t2 = db::tracks::id_by_path(&a.db, "C:/m/2.mp3").unwrap().unwrap();
    db::tracks::set_favorite(&a.db, &[t1, t2], true).unwrap();
    let pl = db::playlists::create(&a.db, "朝").unwrap();
    db::playlists::add_tracks(&a.db, pl, &[t1, t2]).unwrap();
    a.db.writer().execute("INSERT INTO library_folders (path, recursive, added_at) VALUES ('C:\\m', 1, 0)", []).unwrap();
    db::tracks::mark_manual_edits(&a.db.writer(), t1, 1).unwrap();
    let (entries, _) = export_entries(&a.db, &s, &a.bg, &a.dirs).unwrap();
    entries
}

/// 5（3.1.1 からの穴。仕様書 6.1）：DB の書き込みのどこで失敗しても、DB は読み込み前のまま（フォルダ・お気に入り・プレイリスト・印・歌詞・設定の
/// どれも途中まで入らない）。入れ替えたスキン・アイコン・立ち絵も戻り、一時の場所と控えも残らない。止める所は、歌詞（途中）・設定（最後の手前）・
/// 「確定した」印（最後の1行）。止めるものを外せば、同じ zip が全部入る（zip に不備は無い）
#[test]
fn a_failed_db_write_leaves_the_db_as_it_was() {
    let good = full_zip("dbtx-a");
    let traps = [
        ("lyrics", "CREATE TRIGGER trap BEFORE INSERT ON track_lyrics_settings BEGIN SELECT RAISE(ABORT, 'trap'); END;"),
        ("settings", "CREATE TRIGGER trap BEFORE INSERT ON settings WHEN NEW.key = 'app' BEGIN SELECT RAISE(ABORT, 'trap'); END;"),
        ("done-mark", "CREATE TRIGGER trap BEFORE INSERT ON settings WHEN NEW.key = 'settingsImportDone' BEGIN SELECT RAISE(ABORT, 'trap'); END;"),
    ];
    for (at, sql) in traps {
        let b = pc_b(&format!("dbtx-{at}"));
        let before = snap(&b);
        b.db.writer().execute_batch(sql).unwrap();
        let e = import_entries(&b.db, &good, &b.bg, &b.dirs).err().unwrap_or_else(|| panic!("{at}: imported"));
        assert_eq!(e.kind, ErrorKind::Database, "{at}: {}", e.detail);
        assert_eq!(snap(&b), before, "{at}");
        assert!(!journal_file(&b).exists(), "{at}: the journal is left");
        assert_eq!(db::settings::get(&b.db, journal::DB_KEY).unwrap(), None, "{at}");
        // 止めるものを外せば入る（プレイリスト・お気に入り・フォルダ・印・歌詞が入り、確定の印も書く。控えは消す）
        b.db.writer().execute_batch("DROP TRIGGER trap;").unwrap();
        let imp = import_entries(&b.db, &good, &b.bg, &b.dirs).unwrap_or_else(|e| panic!("{at}: {:?} {}", e.kind, e.detail));
        assert_eq!((imp.report.playlists, imp.report.favorites, imp.report.folders, imp.report.tag_edits, imp.report.lyrics), (1, 2, 1, 1, 3), "{at}");
        drop(imp);
        assert_ne!(snap(&b), before, "{at}");
        assert!(!journal_file(&b).exists(), "{at}");
        assert!(db::settings::get(&b.db, journal::DB_KEY).unwrap().is_some(), "{at}");
    }
}

/// 5：フォルダを入れ替えない zip（3.14.0 までの形。スキン・アイコン・立ち絵の欄が無い）でも、DB は1つのトランザクション。控えは書かない
#[test]
fn a_zip_without_folder_swaps_is_one_transaction_too() {
    let good: Vec<zip::Entry> =
        full_zip("dbtx-old-a").into_iter().filter(|e| !["skins/", "icons/", "avatars/"].iter().any(|p| e.name.starts_with(p))).collect();
    let b = pc_b("dbtx-old-b");
    let before = snap(&b);
    b.db.writer().execute_batch("CREATE TRIGGER trap BEFORE INSERT ON settings WHEN NEW.key = 'app' BEGIN SELECT RAISE(ABORT, 'trap'); END;").unwrap();
    assert_eq!(import_entries(&b.db, &good, &b.bg, &b.dirs).err().unwrap().kind, ErrorKind::Database);
    assert_eq!(snap(&b), before);
    b.db.writer().execute_batch("DROP TRIGGER trap;").unwrap();
    drop(import_entries(&b.db, &good, &b.bg, &b.dirs).unwrap());
    assert!(!journal_file(&b).exists());
    assert_eq!(db::settings::get(&b.db, journal::DB_KEY).unwrap(), None, "no folders were swapped, so no mark");
    assert_eq!(installed_ids(&b.dirs), vec!["old-b"]);
}

/// 5（本物の起動の順）：フォルダを入れ替えたあと、DB を確定させる前に落ちた。落ちた形はフォルダが zip のもの・DB が前のもの・控えが残る。
/// 次の起動で、入れ替えた3つ（スキン・手のアイコン・立ち絵）が読み込みの前に戻り、DB も前のまま（読み込み前と同じ）。控えと一時の場所は残らない
#[test]
fn a_crash_before_the_commit_is_undone_at_the_next_start() {
    let good = full_zip("crash-pre-a");
    let mut b = pc_b_file("crash-pre-b");
    let before = snap(&b);
    let before_skins = tree(&b.dirs.skins);
    crash::next("before-commit");
    assert!(import_entries(&b.db, &good, &b.bg, &b.dirs).is_err());
    // 落ちた形（どちらかだけが入っている）
    assert!(journal_file(&b).exists());
    assert_eq!(installed_ids(&b.dirs), vec!["sea-a", "sky-a"]);
    assert_eq!(store::load(&b.db).skin.active_skin_id, "old-b");
    assert_eq!(db::settings::get(&b.db, journal::DB_KEY).unwrap(), None);
    restart(&mut b);
    assert_eq!(snap(&b), before);
    assert_eq!(tree(&b.dirs.skins), before_skins);
    assert!(package::load(&b.dirs, "old-b", VER).is_ok());
    assert!(!journal_file(&b).exists());
    // もう一度起動しても変わらない
    restart(&mut b);
    assert_eq!(snap(&b), before);
}

/// 5（本物の起動の順）：手のアイコンの2回の名前の変えの間で落ちた（スキンはもう入れ替え済み・`icons\` が無い）。次の起動で、スキンも手のアイコンも
/// 前に戻る（3.15.0 では、スキンは zip のものが残った：その場の戻しが走らないまま落ちると、`recover_interrupted` は無い場所しか戻さないため）
#[test]
fn a_crash_between_the_renames_is_undone_at_the_next_start() {
    let good = full_zip("crash-mid-a");
    let mut b = pc_b_file("crash-mid-b");
    let before = snap(&b);
    icon_zip::tests::stop_between_renames_next();
    crash::next("fail");
    assert!(import_entries(&b.db, &good, &b.bg, &b.dirs).is_err());
    assert!(fs::symlink_metadata(&b.dirs.icons).is_err(), "icons should be missing in the middle");
    assert_eq!(installed_ids(&b.dirs), vec!["sea-a", "sky-a"]);
    restart(&mut b);
    assert_eq!(snap(&b), before);
    assert!(!journal_file(&b).exists());
}

/// 5（本物の起動の順）：DB を確定させたあと、控えを消す前に落ちた。次の起動では戻さない（zip のものが全部残る。落ちずに読み込んで起動し直したのと同じ）
#[test]
fn a_crash_after_the_commit_keeps_the_import() {
    let good = full_zip("crash-post-a");
    let mut b = pc_b_file("crash-post-b");
    crash::next("after-commit");
    assert!(import_entries(&b.db, &good, &b.bg, &b.dirs).is_err());
    assert!(journal_file(&b).exists());
    assert!(db::settings::get(&b.db, journal::DB_KEY).unwrap().is_some());
    restart(&mut b);
    assert!(!journal_file(&b).exists());
    // 比べる相手：落ちずに読み込み、起動し直した PC
    let mut r = pc_b_file("crash-post-ref");
    drop(import_entries(&r.db, &good, &r.bg, &r.dirs).unwrap());
    restart(&mut r);
    assert_eq!(snap_but_skins(&b), snap_but_skins(&r));
    assert_eq!(installed_ids(&b.dirs), vec!["sea-a", "sky-a"]);
    assert_eq!(store::load(&b.db).skin.active_skin_id, "sky-a");
    assert!(!b.dirs.staging.exists() && !b.dirs.icon_staging.exists());
}

/// 5：控えの扱いの端。読めない控えは何もせず消す（入れ替えの前に落ちたときにしかできない）。DB のファイルが無ければ「確定していない」。
/// 本物の起動（lib.rs）は、フォルダを作る前・ほかの戻し（recover_interrupted）の前に控えを見る。DB のファイルの名前は lib.rs と同じ
#[test]
fn the_journal_is_read_first_at_start() {
    let d = crate::test_tmp().join(format!("plp-bk3151-journal-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join(journal::FILE), b"{ half").unwrap();
    assert!(!journal::recover_at_start(&d));
    assert!(!d.join(journal::FILE).exists());
    // DB が無い・控えの印の退けたものがある：戻す
    let dirs = Dirs::new(&d);
    let token = package::new_token();
    fs::create_dir_all(dirs.staging.join(format!("replaced-{:020}-{token}", 1u64))).unwrap();
    fs::write(dirs.staging.join(format!("replaced-{:020}-{token}", 1u64)).join("keep.txt"), b"before").unwrap();
    fs::create_dir_all(&dirs.skins).unwrap();
    fs::write(dirs.skins.join("zip.txt"), b"zip").unwrap();
    fs::write(d.join(journal::FILE), serde_json::to_vec(&serde_json::json!({"version": 1, "token": token, "places": [{"label": "skins", "hadLive": true}]})).unwrap())
        .unwrap();
    assert!(journal::recover_at_start(&d));
    assert_eq!(fs::read(dirs.skins.join("keep.txt")).unwrap(), b"before");
    assert!(!dirs.skins.join("zip.txt").exists());
    assert!(!d.join(journal::FILE).exists());
    let _ = fs::remove_dir_all(&d);
    let lib = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).unwrap();
    let prep = &lib[lib.find("pub(crate) fn prepare_data_dirs(").unwrap()..lib.find("pub(crate) fn start_avatars(").unwrap()];
    let j = prep.find("settings::journal::recover_at_start(data_dir);").expect("prepare_data_dirs reads the journal");
    assert!(j < prep.find("recover_interrupted(").unwrap() && j < prep.find("create_dir_all(").unwrap());
    assert!(lib.contains(&format!("data_dir.join(\"{}\")", journal::DB_FILE)));
}

/// 6（3.14.0 の検査3。本物の起動の順）：`skins\` が無く、一時の場所には形の違う名前の退けたもの（ほかの道具が名前を変えた など）しか無い。
/// 3.15.0 は「いちばん古い」として戻していた。v3.15.1 は戻さず（`skins\` は空で作る）、消さずにそのまま残す。形の合うものがあれば、そちらだけを戻す
#[test]
fn odd_replaced_names_are_left_alone_at_start() {
    let mut b = pc_b_file("odd-b");
    fs::create_dir_all(&b.dirs.staging).unwrap();
    let odd = b.dirs.staging.join("replaced-copy-of-skins");
    fs::rename(&b.dirs.skins, &odd).unwrap();
    let odd_tree = tree(&odd);
    restart(&mut b);
    assert!(b.dirs.skins.is_dir());
    assert_eq!(installed_ids(&b.dirs), Vec::<String>::new());
    assert_eq!(tree(&odd), odd_tree, "the odd folder is kept as it was");
    // 形の合う退けたもの（古い時刻）もあれば、そちらを戻す。形の違うものは残る
    fs::remove_dir(&b.dirs.skins).unwrap();
    let good = b.dirs.staging.join(format!("replaced-{:020}-{}", 1u64, package::new_token()));
    fs::create_dir_all(&good).unwrap();
    install_skin(&Dirs { skins: good.clone(), ..b.dirs.clone() }, "kept-b", [1, 2, 3]);
    let _ = fs::remove_dir_all(good.join("_staging"));
    restart(&mut b);
    assert_eq!(installed_ids(&b.dirs), vec!["kept-b"]);
    assert_eq!(tree(&odd), odd_tree);
}

/// 4（作者の代わりに決めた）：スキンの取り込みは 30 個まで。新しい id の 31 個目は、zip を確かめた段で日本語の文だけで断り、一時の場所に残さない。
/// 同じ id は今までどおり確認の画面の「同じ id」（数の上限では断らない）。確かめたあとで 30 個になったら（設定の読み込みなど）、入れる段でも断る。
/// リンクは数えない（一覧から消せないため。書き出しの数え方と同じ）。上限の値は設定の zip と同じ1つの定数
#[test]
fn skin_imports_are_limited_to_30() {
    let p = pc("limit");
    assert_eq!(skin_zip::MAX_SKINS, crate::skins::limits::MAX_SKINS);
    for i in 0..30 {
        install_skin(&p.dirs, &format!("s{i:02}"), [1, 2, 3]);
    }
    let new_zip = p.base.join("new.zip");
    fs::write(&new_zip, skin_zip_bytes("new-one", [4, 5, 6])).unwrap();
    let e = package::inspect_zip(&new_zip, &p.dirs, VER).err().expect("inspected the 31st");
    assert_eq!((e.kind, e.detail.as_str()), (ErrorKind::SkinLimit, ""));
    assert!(tree(&p.dirs.staging).is_empty(), "{:?}", tree(&p.dirs.staging));
    // 同じ id：確認の画面までは進み（conflict）、入れようとしても「同じ id」で断る
    let same = p.base.join("same.zip");
    fs::write(&same, skin_zip_bytes("s05", [7, 7, 7])).unwrap();
    let (insp, staged) = package::inspect_zip(&same, &p.dirs, VER).unwrap();
    assert!(insp.conflict);
    assert_eq!(package::commit(&staged, &p.dirs, VER).err().unwrap().kind, ErrorKind::SkinIdExists);
    package::discard(&staged);
    // 確かめたあとで 30 個に戻った：入れる段でも断る（何も入れず、確かめたものは残るので、1つ消せば入れられる）
    package::delete(&p.dirs, "s29").unwrap();
    let (_, staged) = package::inspect_zip(&new_zip, &p.dirs, VER).unwrap();
    install_skin(&p.dirs, "s29", [1, 2, 3]);
    assert_eq!(package::commit(&staged, &p.dirs, VER).err().unwrap().kind, ErrorKind::SkinLimit);
    assert!(!p.dirs.skins.join("new-one").exists());
    package::delete(&p.dirs, "s00").unwrap();
    assert_eq!(package::commit(&staged, &p.dirs, VER).unwrap().id, "new-one");
    package::discard(&staged);
    assert_eq!(installed_ids(&p.dirs).len(), 30);
    // リンクは数えない：29 個とリンク1つなら、30 個目を入れられる
    package::delete(&p.dirs, "s01").unwrap();
    let outside = p.base.join("outside");
    fs::create_dir_all(&outside).unwrap();
    if junction(&p.dirs.skins.join("linked"), &outside) {
        let (_, staged) = package::inspect_bytes(&skin_zip_bytes("after-link", [8, 8, 8]), &p.dirs, VER).unwrap();
        assert_eq!(package::commit(&staged, &p.dirs, VER).unwrap().id, "after-link");
        let _ = fs::remove_dir(p.dirs.skins.join("linked"));
    } else {
        println!("junction not made");
    }
    // 画面の文
    let ja = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/messages/ja.ts")).unwrap();
    assert!(ja.lines().any(|l| l.starts_with("  skin_limit: \"") && l.contains("30 個まで")));
}

/// 2（3.15.0 の検査3）：スキンの置き場の中でリンク（ジャンクション）になっているスキンは、zip に入れず、「入れなかった」に数える（3.15.0 は黙っていた）
#[test]
fn linked_skins_are_counted_as_left_out() {
    let (a, s) = pc_a("link-skin");
    let outside = a.base.join("outside");
    install_skin(&Dirs { skins: outside.clone(), ..a.dirs.clone() }, "far-skin", [3, 3, 3]);
    if !junction(&a.dirs.skins.join("far-skin"), &outside.join("far-skin")) {
        println!("junction not made");
        return;
    }
    let (entries, r) = export_entries(&a.db, &s, &a.bg, &a.dirs).unwrap();
    assert_eq!((r.skins, r.skins_skipped, r.skins_unreadable), (2, 1, false));
    assert!(entries.iter().all(|e| e.name != "skins/far-skin.zip"));
    let _ = fs::remove_dir(a.dirs.skins.join("far-skin"));
}

/// 1（3.15.0 の既知の制限）：スキンの画像には版（rev）が付き、取り込み・入れ替えのたびに変わる。画面へ渡す全部（アイコン・立ち絵・一覧の見本・
/// 立ち絵の欄の見本）に同じ版。消して同じ id を取り込み直す・設定の zip で同じ id の中身の違うスキンが入る、のどちらでも変わる。
/// 3.15.0 までに取り込んだスキン（info.json に印が無い）は、info.json の更新時刻と大きさ
#[test]
fn skin_images_carry_a_version_that_changes_on_every_import() {
    let p = pc("rev");
    install_skin(&p.dirs, "sky", [1, 2, 3]);
    let inst = package::load(&p.dirs, "sky", VER).unwrap();
    let r1 = inst.rev.clone();
    assert!(package::valid_token(&r1), "{r1}");
    let res = inst.resolve();
    let mut revs: Vec<Option<String>> = res.icons.values().flat_map(|s| s.values()).flat_map(|t| [t.dark.clone(), t.light.clone()]).flatten().map(|a| a.rev).collect();
    let c = res.character.clone().unwrap();
    revs.extend([c.playing.rev.clone(), c.stopped.rev.clone()]);
    assert!(!revs.is_empty() && revs.iter().all(|r| r.as_deref() == Some(r1.as_str())), "{revs:?}");
    assert_eq!(serde_json::to_value(&c).unwrap()["playing"]["rev"], serde_json::json!(r1));
    assert_eq!(package::summary(&inst).rev.as_deref(), Some(r1.as_str()));
    assert_eq!(avatars::skin_characters(&p.dirs, VER)[0].rev.as_deref(), Some(r1.as_str()));
    assert_eq!(package::builtin_summary().rev, None);
    // 消して、同じ id（中身は別）を取り込み直す：版が変わる
    package::delete(&p.dirs, "sky").unwrap();
    install_skin(&p.dirs, "sky", [200, 100, 50]);
    let r2 = package::load(&p.dirs, "sky", VER).unwrap().rev;
    assert_ne!(r2, r1);
    // 設定の zip で、同じ id の中身の違うスキンが入る：版が変わる
    let other = pc("rev-other");
    install_skin(&other.dirs, "sky", [9, 9, 9]);
    let (entries, _) = export_entries(&other.db, &AppSettings::default(), &other.bg, &other.dirs).unwrap();
    drop(import_entries(&p.db, &entries, &p.bg, &p.dirs).unwrap());
    let r3 = package::load(&p.dirs, "sky", VER).unwrap().rev;
    assert!(r3 != r2 && r3 != r1);
    // 3.15.0 までに取り込んだ形（印が無い）・印の形が違う：info.json の更新時刻と大きさ（空にしない）
    let info = p.dirs.skins.join("sky").join("derived").join("info.json");
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&info).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("stamp");
    fs::write(&info, serde_json::to_vec(&v).unwrap()).unwrap();
    let old = package::load(&p.dirs, "sky", VER).unwrap().rev;
    assert!(old.contains('-') && old != r3, "{old}");
    v["stamp"] = serde_json::json!("../x");
    fs::write(&info, serde_json::to_vec(&v).unwrap()).unwrap();
    assert!(package::load(&p.dirs, "sky", VER).unwrap().rev.contains('-'));
}

/// 手で走らせる補助（本物の exe で確かめるため）：設定の読み込みが、フォルダを入れ替えたあと DB を確定させる前に落ちた形のデータフォルダを作る。
/// 使うスキンは「old-b」（手のアイコン・歌詞つき）で、zip のスキン（sea-a・sky-a）が `skins\` に入り、前のものは `skins-staging\replaced-…-<印>` にあり、
/// 控え（`settings-import.json`）が残っている。あわせて `avatars-staging\replaced-copy`（形の違う名前のフォルダ）も置く。
/// 本物の exe を `PL_PLAYER_DATA_DIR` で起動すると、スキンは old-b だけに戻り、控えは消え、形の違うフォルダは残るはず。
/// 走らせ方：`PL_CRASH_DATA_DIR=<まだ無いフォルダ> cargo test --lib settings::backup::tests_v3_15_1::seed_crash_before_commit -- --ignored --nocapture`
#[test]
#[ignore]
fn seed_crash_before_commit() {
    let Ok(out) = std::env::var("PL_CRASH_DATA_DIR") else {
        println!("PL_CRASH_DATA_DIR is not set");
        return;
    };
    let data = std::path::PathBuf::from(out);
    assert!(!data.exists(), "use a folder that does not exist yet");
    let good = full_zip("seed-crash-a");
    fs::create_dir_all(&data).unwrap();
    let db = Db::open(&data.join(journal::DB_FILE), data.join("artwork").join("embedded")).unwrap();
    db::settings::set(&db, crate::skins::sample::MARK_KEY, &serde_json::json!({"kujira": "added", "penguin": "added"})).unwrap();
    let p = fill_b(Pc { db, dirs: Dirs::new(&data), bg: data.join("backgrounds"), base: crate::test_tmp().join("seed-crash-unused") });
    fs::create_dir_all(p.dirs.avatar_staging.join("replaced-copy")).unwrap();
    fs::write(p.dirs.avatar_staging.join("replaced-copy").join("keep.txt"), b"keep").unwrap();
    crash::next("before-commit");
    assert!(import_entries(&p.db, &good, &p.bg, &p.dirs).is_err());
    println!("seeded: {} (skins now {:?}, journal {})", data.display(), installed_ids(&p.dirs), data.join(journal::FILE).exists());
    // Pc の後片付けは base（使っていない場所）だけを消す
    std::mem::forget(p);
}

/// 手で走らせる補助：上の補助で作ったフォルダを本物の exe で起動したあとの DB を見る（使うスキン・プレイリストの数・確定の印）。
/// 走らせ方：`PL_CRASH_DATA_DIR=<同じフォルダ> cargo test --lib settings::backup::tests_v3_15_1::show_seeded_db -- --ignored --nocapture`
#[test]
#[ignore]
fn show_seeded_db() {
    let Ok(out) = std::env::var("PL_CRASH_DATA_DIR") else {
        println!("PL_CRASH_DATA_DIR is not set");
        return;
    };
    let data = std::path::PathBuf::from(out);
    let db = Db::open(&data.join(journal::DB_FILE), data.join("artwork").join("embedded")).unwrap();
    let s = store::load(&db);
    println!(
        "active skin: {}; theme: {}; playlists: {}; favorites: {}; done mark: {:?}; journal: {}",
        s.skin.active_skin_id,
        s.theme,
        db::playlists::export_all(&db).unwrap().len(),
        db::tracks::favorite_paths(&db).unwrap().len(),
        db::settings::get(&db, journal::DB_KEY).unwrap(),
        data.join(journal::FILE).exists()
    );
}
