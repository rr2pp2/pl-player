//! v3.15.0 のテスト：設定のバックアップ（zip）に入るスキン（置き換え）・手で入れたアイコンの画像（置き換え）・歌詞（同じパスの曲に上書き）と、
//! 設定の zip とスキンの zip を取り違えたときの知らせ。画像は testkit がその場で作る図形だけ、歌詞はダミーの文だけ。
//! PC を2台に見立て、別の DB・別のデータフォルダへ読み込む（作者のふだんのデータフォルダは使わない。置き場所は target\test-tmp）。

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::tests_v3_14::{still, track, tree, with_data, write_zip, Pc};
use super::*;
use crate::db::lyrics::StoredKind;
use crate::skins::icons;
use crate::skins::package;
use crate::skins::testkit::*;

pub(super) const VER: &str = "3.15.0";

/// 1台の PC（tests_v3_14 と同じ形。置き場所の名前が tests_v3_14 と重ならないように頭に v15 を付ける。並んで走っても互いのフォルダを消さない）
pub(super) fn pc(tag: &str) -> Pc {
    super::tests_v3_14::pc(&format!("v15-{tag}"))
}

/// スキンの zip（「書き出す…」と同じ形。色・ボタンのアイコン・ウィンドウのアイコン・動く立ち絵）
pub(super) fn skin_zip_bytes(id: &str, color: [u8; 3]) -> Vec<u8> {
    let manifest = serde_json::json!({
        "format": "pl-player-skin",
        "schemaVersion": 1,
        "id": id,
        "name": format!("見本 {id}"),
        "version": "1.0.0",
        "parts": {
            "appearance": {"themes": {"dark": {"tokens": {"--c-accent": "#d08a55"}}}},
            "icons": {"IconPlay": "icons/play.png"},
            "application": {"window": "app/window.png"},
            "character": {"states": {"playing": "character/playing.gif", "stopped": "character/stopped.png"}, "placement": {"mode": "right-rail"}}
        }
    });
    zip(&[
        Z::file("skin.json", &serde_json::to_vec_pretty(&manifest).unwrap()),
        Z::file("icons/play.png", &png(&shape(48, 48, color, true))),
        Z::file("app/window.png", &png(&shape(64, 64, color, true))),
        Z::file("character/playing.gif", &gif_anim(&moving(24, 32, 3), 10)),
        Z::file("character/stopped.png", &png(&figure(24, 32, color, 0))),
    ])
}

/// スキンを取り込む（使う人が「＋ zip を取り込む…」で入れるのと同じ道）
pub(super) fn install_skin(d: &Dirs, id: &str, color: [u8; 3]) {
    let (_, staged) = package::inspect_bytes(&skin_zip_bytes(id, color), d, VER).unwrap();
    package::commit(&staged, d, VER).unwrap();
}

/// 手でアイコンを入れる（枠に画像を落としたのと同じ確かめと置き方）
pub(super) fn put_icon(d: &Dirs, s: &mut AppSettings, name: &str, state: &str, data: Vec<u8>, file: &str) {
    let p = icons::prepare(name, state, data, file).unwrap();
    icons::write(d, &p).unwrap();
    icons::set(&mut s.skin.icons, p.name, p.state, Some(p.ext));
}

pub(super) fn lyric(db: &Db, id: i64, kind: StoredKind, text: &str) {
    let fmt = if text.starts_with('[') { "timed" } else { "plain" };
    db::lyrics::upsert(&db.writer(), id, kind, text, fmt).unwrap();
}

/// 歌詞の表の中身（パス・種類・原文・形式）と時刻の補正（パス・ms）
fn lyrics_dump(db: &Db) -> (Vec<(String, String, String, String)>, BTreeMap<String, i64>) {
    let conn = db.reader();
    let mut st = conn
        .prepare("SELECT t.path, s.source_kind, s.raw_text, s.format FROM lyrics_sources s JOIN tracks t ON t.id = s.track_id ORDER BY t.path, s.source_kind")
        .unwrap();
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(|r| r.unwrap()).collect();
    let mut st = conn.prepare("SELECT t.path, d.user_delay_ms FROM track_lyrics_settings d JOIN tracks t ON t.id = d.track_id").unwrap();
    let delays = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
    (rows, delays)
}

/// 読み込みで変わりうるものの全部（設定・DB・スキン・アイコン・立ち絵・一時の場所・背景）
pub(super) fn snap(p: &Pc) -> String {
    format!(
        "app={:?}\nplaylists={:?}\nfolders={:?}\nfavorites={:?}\nmarks={:?}\nlyrics={:?}\nskins={:?}\nskins-staging={:?}\nicons={:?}\nicons-staging={:?}\navatars={:?}\navatars-staging={:?}\nbg={:?}",
        db::settings::get(&p.db, "app").unwrap(),
        db::playlists::export_all(&p.db).unwrap(),
        import::library_folders(&p.db),
        db::tracks::favorite_paths(&p.db).unwrap(),
        db::tracks::manual_edits_by_path(&p.db).unwrap(),
        lyrics_dump(&p.db),
        tree(&p.dirs.skins),
        tree(&p.dirs.staging),
        tree(&p.dirs.icons),
        tree(&p.dirs.icon_staging),
        tree(&p.dirs.avatars),
        tree(&p.dirs.avatar_staging),
        tree(&p.bg),
    )
}

/// 書き出す側の PC：スキン2つ（sky-a を使っている）・手で入れたアイコン3枠（動く GIF・アプリのトレイを含む）・
/// 歌詞（手動＋外部＋補正・外部だけ・補正だけ・B に無い曲）
pub(super) fn pc_a(tag: &str) -> (Pc, AppSettings) {
    let a = pc(tag);
    install_skin(&a.dirs, "sky-a", [40, 90, 200]);
    install_skin(&a.dirs, "sea-a", [20, 160, 120]);
    let mut s = AppSettings::default();
    s.theme = "light".into();
    s.skin.active_skin_id = "sky-a".into();
    put_icon(&a.dirs, &mut s, "IconPlay", "default", png(&shape(40, 40, [250, 250, 250], true)), "play.png");
    put_icon(&a.dirs, &mut s, "IconStar", "filled", gif_anim(&moving(20, 20, 3), 10), "star.gif");
    put_icon(&a.dirs, &mut s, "AppTray", "default", png(&shape(32, 32, [124, 108, 255], true)), "tray.png");
    let t1 = track(&a.db, "C:/m/1.mp3");
    let t2 = track(&a.db, "C:/m/2.mp3");
    let t3 = track(&a.db, "C:/m/3.mp3");
    let t9 = track(&a.db, "C:/m/9.mp3");
    lyric(&a.db, t1, StoredKind::Manual, "[00:01.00]A の手動の一行");
    lyric(&a.db, t1, StoredKind::External, "A の外部の一行");
    db::lyrics::set_delay(&a.db, t1, 250).unwrap();
    lyric(&a.db, t2, StoredKind::External, "[00:02.00]A の外部の二行目");
    db::lyrics::set_delay(&a.db, t3, -400).unwrap();
    lyric(&a.db, t9, StoredKind::Manual, "A にだけある曲");
    store::save(&a.db, &s).unwrap();
    (a, s)
}

/// 読み込む側の PC：別のスキン（使っている）・別の手のアイコン・歌詞（同じ曲に別の歌詞・B にだけある曲）
pub(super) fn pc_b(tag: &str) -> Pc {
    fill_b(pc(tag))
}

/// v3.15.1：B の中身を入れる（DB がファイルの PC にも使う。起動の順を通すテストは、本物と同じくファイルの DB を閉じて開き直す）
pub(super) fn fill_b(b: Pc) -> Pc {
    install_skin(&b.dirs, "old-b", [200, 60, 60]);
    let mut s = AppSettings::default();
    s.theme = "dark".into();
    s.skin.active_skin_id = "old-b".into();
    put_icon(&b.dirs, &mut s, "IconNext", "default", png(&shape(40, 40, [9, 9, 9], false)), "next.png");
    put_icon(&b.dirs, &mut s, "AppWindow", "default", png(&shape(64, 64, [9, 99, 9], false)), "win.png");
    let t1 = track(&b.db, "C:/m/1.mp3");
    let t2 = track(&b.db, "C:/m/2.mp3");
    let t3 = track(&b.db, "C:/m/3.mp3");
    let t4 = track(&b.db, "C:/m/4.mp3");
    lyric(&b.db, t1, StoredKind::Manual, "B の手動1");
    lyric(&b.db, t1, StoredKind::External, "B の外部1");
    db::lyrics::set_delay(&b.db, t1, 999).unwrap();
    lyric(&b.db, t2, StoredKind::Manual, "B の手動2");
    lyric(&b.db, t3, StoredKind::Manual, "B の手動3");
    lyric(&b.db, t4, StoredKind::Manual, "B にだけある曲");
    store::save(&b.db, &s).unwrap();
    b
}

pub(super) fn export_a(tag: &str) -> (Pc, AppSettings, Vec<zip::Entry>) {
    let (a, s) = pc_a(tag);
    let (entries, r) = export_entries(&a.db, &s, &a.bg, &a.dirs).unwrap();
    assert_eq!((r.skins, r.skins_skipped, r.icons, r.icons_skipped, r.lyrics, r.lyrics_skipped), (2, 0, 3, 0, 4, 0));
    (a, s, entries)
}

fn index(entries: &[zip::Entry], name: &str) -> serde_json::Value {
    serde_json::from_slice(&entries.iter().find(|e| e.name == name).unwrap().data).unwrap()
}

fn with_json(mut entries: Vec<zip::Entry>, name: &str, f: impl FnOnce(&mut serde_json::Value)) -> Vec<zip::Entry> {
    let i = entries.iter().position(|e| e.name == name).unwrap();
    let mut v: serde_json::Value = serde_json::from_slice(&entries[i].data).unwrap();
    f(&mut v);
    entries[i].data = serde_json::to_vec(&v).unwrap();
    entries
}

fn without(entries: &[zip::Entry], name: &str) -> Vec<zip::Entry> {
    entries.iter().filter(|e| e.name != name).cloned().collect()
}

pub(super) fn plus(entries: &[zip::Entry], name: &str, data: Vec<u8>) -> Vec<zip::Entry> {
    let mut v = entries.to_vec();
    v.push(zip::Entry { name: name.into(), data });
    v
}

/// 書き出し → 別の DB・別のデータフォルダへ読み込むと、スキンと手のアイコンは zip のものに置き換わり（前のものは消える）、使うスキンは
/// 書き出したときのスキン。歌詞は同じパスの曲に入り、もう歌詞があれば上書き（zip に無い種類は消える）・補正だけの曲は補正だけ・
/// zip に無い曲の歌詞は残る・ライブラリに無い曲は数える。退けた前のものと一時の場所は残らない
#[test]
fn skins_icons_and_lyrics_round_trip() {
    let (a, s_a, _) = export_a("rt-a");
    let z = a.base.join("backup.zip");
    let r = export(&a.db, &s_a, &a.bg, &a.dirs, &z).unwrap();
    assert_eq!((r.skins, r.icons, r.lyrics), (2, 3, 4));
    // zip の中：スキンは1つずつ zip（derived は入れない）・アイコンは画像だけ（最初の1コマは入れない）・歌詞は1つの JSON
    let all = zip::read(&mut fs::File::open(&z).unwrap(), &|_| true).unwrap();
    let mut names: Vec<&str> = all.iter().map(|e| e.name.as_str()).filter(|n| n.starts_with("skins/") || n.starts_with("icons/") || *n == LYRICS).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "icons/AppTray/default.png",
            "icons/IconPlay/default.png",
            "icons/IconStar/filled.gif",
            "icons/index.json",
            "lyrics.json",
            "skins/index.json",
            "skins/sea-a.zip",
            "skins/sky-a.zip",
        ]
    );
    assert_eq!(index(&all, skin_zip::INDEX_ENTRY), serde_json::json!({"version": 1, "skins": [{"id": "sea-a"}, {"id": "sky-a"}]}));
    // 中の zip は「書き出す…」と同じ中身（skin.json と使う画像だけ）
    let inner = zip::read_bytes(&all.iter().find(|e| e.name == "skins/sky-a.zip").unwrap().data, &|_| true).unwrap();
    let mut inner_names: Vec<&str> = inner.iter().map(|e| e.name.as_str()).collect();
    inner_names.sort();
    assert_eq!(inner_names, vec!["app/window.png", "character/playing.gif", "character/stopped.png", "icons/play.png", "skin.json"]);
    let lj: serde_json::Value = index(&all, LYRICS);
    assert_eq!(lj[0], serde_json::json!({"path": "C:/m/1.mp3", "manual": "[00:01.00]A の手動の一行", "external": "A の外部の一行", "delayMs": 250}));
    assert_eq!(lj[2], serde_json::json!({"path": "C:/m/3.mp3", "manual": null, "external": null, "delayMs": -400}));

    let b = pc_b("rt-b");
    let imp = import_full(&b.db, &z, &b.bg, &b.dirs).unwrap();
    let rep = imp.report.clone();
    assert!(rep.skins_replaced && rep.icons_replaced && !rep.skin_active_missing);
    assert_eq!((rep.skins, rep.icons, rep.lyrics, rep.lyrics_missing), (2, 3, 3, 1));
    // スキン：zip の2つだけ（B の old-b は消えた）。使うスキンは書き出したときの sky-a。取り込みと同じく読み込める（最初の1コマも作り直してある）
    let ids: Vec<String> = package::list(&b.dirs, VER).into_iter().filter(|x| !x.builtin).map(|x| x.id).collect();
    assert_eq!(ids, vec!["sea-a", "sky-a"]);
    assert!(!b.dirs.skins.join("old-b").exists());
    assert_eq!(imp.settings.skin.active_skin_id, "sky-a");
    assert_eq!(store::load(&b.db).skin.active_skin_id, "sky-a");
    let inst = package::load(&b.dirs, "sky-a", VER).unwrap();
    let ch = inst.resolve().character.unwrap();
    assert!(PathBuf::from(ch.playing.still.as_ref().unwrap()).is_file());
    assert!(PathBuf::from(&ch.playing.path).starts_with(b.dirs.skins.join("sky-a")));
    assert_eq!(fs::read(&ch.playing.path).unwrap(), fs::read(package::load(&a.dirs, "sky-a", VER).unwrap().resolve().character.unwrap().playing.path).unwrap());
    // 手のアイコン：zip の3枠だけ（B の IconNext・AppWindow は消えた）。画像は同じバイト列・動く画像の最初の1コマは作り直し
    assert_eq!(imp.settings.skin.icons, s_a.skin.icons);
    assert_eq!(store::load(&b.db).skin.icons, s_a.skin.icons);
    let (resolved, missing) = icons::resolve(&b.dirs, &s_a.skin.icons);
    assert!(missing.is_empty(), "{missing:?}");
    for (n, st) in [("IconPlay", "default"), ("IconStar", "filled"), ("AppTray", "default")] {
        let (ra, _) = icons::resolve(&a.dirs, &s_a.skin.icons);
        assert_eq!(fs::read(&resolved[n][st].path).unwrap(), fs::read(&ra[n][st].path).unwrap(), "{n}/{st}");
    }
    assert!(resolved["IconStar"]["filled"].still.is_some());
    assert!(!b.dirs.icons.join("IconNext").exists() && !b.dirs.icons.join("AppWindow").exists());
    // 歌詞：1.mp3 は zip の手動・外部・補正に上書き、2.mp3 は zip の外部だけ（B の手動は消える。zip の歌詞が出るように）、
    // 3.mp3 は補正だけ（B の手動は残る）、4.mp3（zip に無い曲）は B のまま、9.mp3（B に無い曲）は数える
    let (rows, delays) = lyrics_dump(&b.db);
    let r = |p: &str, k: &str, t: &str, f: &str| (p.to_string(), k.to_string(), t.to_string(), f.to_string());
    assert_eq!(
        rows,
        vec![
            r("C:/m/1.mp3", "external", "A の外部の一行", "plain"),
            r("C:/m/1.mp3", "manual", "[00:01.00]A の手動の一行", "timed"),
            r("C:/m/2.mp3", "external", "[00:02.00]A の外部の二行目", "timed"),
            r("C:/m/3.mp3", "manual", "B の手動3", "plain"),
            r("C:/m/4.mp3", "manual", "B にだけある曲", "plain"),
        ]
    );
    assert_eq!(delays, BTreeMap::from([("C:/m/1.mp3".to_string(), 250), ("C:/m/2.mp3".to_string(), 0), ("C:/m/3.mp3".to_string(), -400)]));
    // 退けた前のもの・一時の場所は、戻り値を手放した時点で消える
    drop(imp);
    for d in [&b.dirs.staging, &b.dirs.icon_staging, &b.dirs.avatar_staging] {
        assert!(tree(d).is_empty(), "{}: {:?}", d.display(), tree(d));
    }
    // もう一度書き出すと同じ2つ・3枠が入る（読み込んだものも、ほかと区別しない）
    let (again, r2) = export_entries(&b.db, &store::load(&b.db), &b.bg, &b.dirs).unwrap();
    assert_eq!((r2.skins, r2.icons), (2, 3));
    assert_eq!(index(&again, icon_zip::INDEX_ENTRY)["icons"].as_array().unwrap().len(), 3);
}

/// スキン・アイコンの画像・歌詞の欄の無い zip（3.14.0 まで）は、この PC のスキン・使うスキン・手のアイコン（画像と選択）・歌詞に触らない
#[test]
fn zip_without_the_new_entries_leaves_them_alone() {
    let (_a, _, entries) = export_a("old-a");
    // 3.14.0 の zip は settings.json に skin.icons（選択）を持つ。ここでは選択の項目も無い 3.10.0 までの形にして、画像の欄が無いと触らないことだけを見る
    let old: Vec<zip::Entry> = with_json(
        entries.into_iter().filter(|e| !e.name.starts_with("skins/") && !e.name.starts_with("icons/") && e.name != LYRICS).collect(),
        "settings.json",
        |v| {
            v["skin"].as_object_mut().unwrap().remove("icons");
        },
    );
    let b = pc_b("old-b");
    let before = (tree(&b.dirs.skins), tree(&b.dirs.icons), lyrics_dump(&b.db), store::load(&b.db).skin);
    let imp = import_entries(&b.db, &old, &b.bg, &b.dirs).unwrap();
    assert!(!imp.report.skins_replaced && !imp.report.icons_replaced && imp.replaced_skins.is_none() && imp.replaced_icons.is_none());
    assert_eq!((imp.report.lyrics, imp.report.lyrics_missing), (0, 0));
    assert_eq!(imp.settings.theme, "light");
    drop(imp);
    let mut sk = store::load(&b.db).skin;
    // 立ち絵の選択は zip の値（3.9.0 から）。ほかはこの PC のまま
    sk.avatar = before.3.avatar.clone();
    sk.character_visible = before.3.character_visible;
    assert_eq!((tree(&b.dirs.skins), tree(&b.dirs.icons), lyrics_dump(&b.db), sk), before);
}

/// スキンが0個の PC から書き出した zip は、この PC のスキンを全部消して既定の見た目にする（手のアイコンも、0 個の目録なら全部消える）
#[test]
fn empty_indexes_remove_everything() {
    let a = pc("empty-a");
    let (entries, r) = export_entries(&a.db, &AppSettings::default(), &a.bg, &a.dirs).unwrap();
    assert_eq!((r.skins, r.icons, r.lyrics), (0, 0, 0));
    assert_eq!(index(&entries, skin_zip::INDEX_ENTRY), serde_json::json!({"version": 1, "skins": []}));
    assert_eq!(index(&entries, icon_zip::INDEX_ENTRY), serde_json::json!({"version": 1, "icons": []}));
    assert_eq!(index(&entries, LYRICS), serde_json::json!([]));
    let b = pc_b("empty-b");
    let lyrics_before = lyrics_dump(&b.db);
    let imp = import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    assert!(imp.report.skins_replaced && imp.report.icons_replaced);
    assert_eq!(imp.settings.skin.active_skin_id, BUILTIN_ID);
    assert!(imp.settings.skin.icons.is_empty());
    drop(imp);
    assert_eq!(package::list(&b.dirs, VER).len(), 1);
    assert!(b.dirs.skins.is_dir() && tree(&b.dirs.skins).is_empty());
    assert!(tree(&b.dirs.icons).is_empty());
    // 歌詞は 0 曲の zip でも消えない（同じパスの曲に入れるだけ）
    assert_eq!(lyrics_dump(&b.db), lyrics_before);
}

/// 書き出したときに使っていたスキンが zip に無い（読めなくて入れなかった）なら、既定の見た目にして知らせる
#[test]
fn a_missing_active_skin_falls_back_to_the_default_look() {
    let (a, mut s) = pc_a("active-a");
    // sky-a を読めなくする（info.json を消す）。書き出しは入れずに数える
    fs::remove_file(a.dirs.skins.join("sky-a").join("derived").join("info.json")).unwrap();
    s.skin.active_skin_id = "sky-a".into();
    let (entries, r) = export_entries(&a.db, &s, &a.bg, &a.dirs).unwrap();
    assert_eq!((r.skins, r.skins_skipped), (1, 1));
    let b = pc_b("active-b");
    let imp = import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    assert!(imp.report.skin_active_missing);
    assert_eq!(imp.settings.skin.active_skin_id, BUILTIN_ID);
    assert_eq!(package::list(&b.dirs, VER).into_iter().filter(|x| !x.builtin).map(|x| x.id).collect::<Vec<_>>(), vec!["sea-a"]);
}

/// zip のスキンが1つでもスキンの取り込みの確かめに落ちる・目録が壊れている・目録に無い項目があるなら、zip 全体を断り何も変えない
#[test]
fn a_bad_skin_rejects_the_whole_zip() {
    let (_a, _, good) = export_a("badskin-a");
    let sky = good.iter().find(|e| e.name == "skins/sky-a.zip").unwrap().data.clone();
    let sea = good.iter().find(|e| e.name == "skins/sea-a.zip").unwrap().data.clone();
    let mut half = sky.clone();
    half.truncate(sky.len() / 2);
    // スキンの中に実行ファイル（スキンの取り込みが断る）
    let mut with_exe = zip::read_bytes(&sky, &|_| true).unwrap();
    with_exe.push(zip::Entry { name: "setup.exe".into(), data: b"MZ\x90\x00".to_vec() });
    let mut exe = vec![];
    zip::write(&mut exe, &with_exe).unwrap();
    // スキンの中が設定の zip
    let mut settings_zip = vec![];
    zip::write(&mut settings_zip, &good[..3]).unwrap();
    let cases: Vec<(&str, Vec<zip::Entry>)> = vec![
        ("broken-zip", with_data(good.clone(), "skins/sky-a.zip", half)),
        ("id-mismatch", with_data(good.clone(), "skins/sky-a.zip", sea)),
        ("executable", with_data(good.clone(), "skins/sky-a.zip", exe)),
        ("settings-zip", with_data(good.clone(), "skins/sky-a.zip", settings_zip)),
        ("index-version", with_json(good.clone(), skin_zip::INDEX_ENTRY, |v| v["version"] = serde_json::json!(2))),
        ("index-broken", with_data(good.clone(), skin_zip::INDEX_ENTRY, b"{\"version\":1,\"skins\":[".to_vec())),
        ("dup-id", with_json(good.clone(), skin_zip::INDEX_ENTRY, |v| v["skins"][1]["id"] = serde_json::json!("sea-a"))),
        ("upper-id", with_json(good.clone(), skin_zip::INDEX_ENTRY, |v| v["skins"][0]["id"] = serde_json::json!("Sea-A"))),
        ("builtin-id", with_json(good.clone(), skin_zip::INDEX_ENTRY, |v| v["skins"][0]["id"] = serde_json::json!(BUILTIN_ID))),
        ("dots-id", with_json(good.clone(), skin_zip::INDEX_ENTRY, |v| v["skins"][0]["id"] = serde_json::json!(".."))),
        ("missing-zip", without(&good, "skins/sea-a.zip")),
        ("extra-zip", plus(&good, "skins/other.zip", skin_zip_bytes("other", [1, 2, 3]))),
        ("unpacked-file", plus(&good, "skins/sky-a/skin.json", b"{}".to_vec())),
    ];
    for (name, entries) in cases {
        let b = pc_b(&format!("badskin-{name}"));
        let before = snap(&b);
        let z = write_zip(&b.base, "x.zip", &entries);
        let e = import(&b.db, &z, &b.bg, &b.dirs).err().unwrap_or_else(|| panic!("{name}: imported"));
        assert_eq!(e.kind, ErrorKind::SettingsSkinsInvalid, "{name}: {}", e.detail);
        if name == "id-mismatch" {
            // 書く前の確かめで断る（読み込みの確かめ（フォルダの名前と id）より先）
            assert!(e.detail.contains("skin.json says id sea-a"), "{}", e.detail);
        }
        println!("{name}: {}", e.detail);
        assert_eq!(snap(&b), before, "{name}: something changed");
    }
}

/// zip の手のアイコンが1つでも、手で入れるときの確かめに落ちる・目録が壊れている・目録に無い項目があるなら、zip 全体を断り何も変えない
#[test]
fn a_bad_icon_rejects_the_whole_zip() {
    let (_a, _, good) = export_a("badicon-a");
    let mut pe = b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff".to_vec();
    pe.resize(256, 0);
    let moving_tray = {
        let mut v = with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| {
            let i = v["icons"].as_array().unwrap().iter().position(|r| r["name"] == "AppTray").unwrap();
            v["icons"][i]["file"] = serde_json::json!("default.gif");
        });
        v.retain(|e| e.name != "icons/AppTray/default.png");
        v.push(zip::Entry { name: "icons/AppTray/default.gif".into(), data: gif_anim(&moving(32, 32, 3), 10) });
        v
    };
    let row_of = |v: &serde_json::Value, n: &str| v["icons"].as_array().unwrap().iter().position(|r| r["name"] == n).unwrap();
    let cases: Vec<(&str, Vec<zip::Entry>)> = vec![
        ("unknown-slot", with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| {
            let i = row_of(v, "IconPlay");
            v["icons"][i]["name"] = serde_json::json!("IconNope");
        })),
        ("star-default", with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| {
            let i = row_of(v, "IconStar");
            v["icons"][i]["state"] = serde_json::json!("default");
        })),
        ("file-upper", with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| {
            let i = row_of(v, "IconStar");
            v["icons"][i]["file"] = serde_json::json!("filled.GIF");
        })),
        ("file-other-state", with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| {
            let i = row_of(v, "IconStar");
            v["icons"][i]["file"] = serde_json::json!("outline.gif");
        })),
        ("file-path", with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| {
            let i = row_of(v, "IconPlay");
            v["icons"][i]["file"] = serde_json::json!("../default.png");
        })),
        ("dup-slot", with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| {
            let first = v["icons"][0].clone();
            v["icons"].as_array_mut().unwrap().push(first);
        })),
        ("missing-image", without(&good, "icons/IconPlay/default.png")),
        ("extra-still", plus(&good, "icons/IconStar/derived/filled.png", still([1, 1, 1]))),
        ("extra-other", plus(&good, "icons/IconNext/default.png", still([1, 1, 1]))),
        ("executable", with_data(good.clone(), "icons/IconPlay/default.png", pe)),
        ("gif-as-png", with_data(good.clone(), "icons/IconPlay/default.png", gif_anim(&moving(8, 8, 2), 10))),
        ("moving-tray", moving_tray),
        ("index-version", with_json(good.clone(), icon_zip::INDEX_ENTRY, |v| v["version"] = serde_json::json!(3))),
        ("index-broken", with_data(good.clone(), icon_zip::INDEX_ENTRY, b"[".to_vec())),
    ];
    for (name, entries) in cases {
        let b = pc_b(&format!("badicon-{name}"));
        let before = snap(&b);
        let z = write_zip(&b.base, "x.zip", &entries);
        let e = import(&b.db, &z, &b.bg, &b.dirs).err().unwrap_or_else(|| panic!("{name}: imported"));
        assert_eq!(e.kind, ErrorKind::SettingsIconsInvalid, "{name}: {}", e.detail);
        println!("{name}: {}", e.detail);
        assert_eq!(snap(&b), before, "{name}: something changed");
    }
}

/// zip の歌詞が、歌詞の取り込みと同じ確かめ（1MiB まで・中身があること）・補正の上限（±10 分）に落ちる・同じ曲が2つ・形が違うなら、
/// zip 全体を断り何も変えない（スキン・アイコンも置き換えない）
#[test]
fn bad_lyrics_reject_the_whole_zip() {
    let (_a, _, good) = export_a("badlyr-a");
    let big = "あ".repeat(lrc::MAX_TEXT_BYTES / 3 + 1);
    let set = |f: Box<dyn FnOnce(&mut serde_json::Value)>| with_json(good.clone(), LYRICS, f);
    let cases: Vec<(&str, Vec<zip::Entry>)> = vec![
        ("too-large", set(Box::new(move |v| v[0]["manual"] = serde_json::json!(big)))),
        ("blank", set(Box::new(|v| v[0]["external"] = serde_json::json!("  \n\n ")))),
        ("only-times", set(Box::new(|v| v[1]["external"] = serde_json::json!("[00:01.00]\n[00:02.00]")))),
        ("delay-high", set(Box::new(|v| v[2]["delayMs"] = serde_json::json!(600_001)))),
        ("delay-low", set(Box::new(|v| v[2]["delayMs"] = serde_json::json!(-600_001)))),
        ("delay-text", set(Box::new(|v| v[2]["delayMs"] = serde_json::json!("5")))),
        ("no-delay", set(Box::new(|v| {
            v[2].as_object_mut().unwrap().remove("delayMs");
        }))),
        ("text-number", set(Box::new(|v| v[0]["manual"] = serde_json::json!(5)))),
        ("dup-path", set(Box::new(|v| {
            let first = v[0].clone();
            v.as_array_mut().unwrap().push(first);
        }))),
        ("object", with_data(good.clone(), LYRICS, br#"{"C:/m/1.mp3":"x"}"#.to_vec())),
        ("json", with_data(good.clone(), LYRICS, b"[{".to_vec())),
    ];
    for (name, entries) in cases {
        let b = pc_b(&format!("badlyr-{name}"));
        let before = snap(&b);
        let e = import_entries(&b.db, &entries, &b.bg, &b.dirs).err().unwrap_or_else(|| panic!("{name}: imported"));
        assert_eq!(e.kind, ErrorKind::SettingsLyricsInvalid, "{name}: {}", e.detail);
        println!("{name}: {}", e.detail.chars().take(160).collect::<String>());
        assert_eq!(snap(&b), before, "{name}: something changed");
    }
    // 取り込みと同じく、BOM を外して改行を LF にそろえてから入れる（形式も読み解き直す。zip の値は信じない）
    let b = pc_b("badlyr-crlf");
    let entries = with_json(good.clone(), LYRICS, |v| v[1]["external"] = serde_json::json!("\u{feff}[00:03.00]一\r\n[00:04.00]二\r三"));
    import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    let rows = lyrics_dump(&b.db).0;
    let r2 = rows.iter().find(|r| r.0 == "C:/m/2.mp3").unwrap();
    assert_eq!((r2.2.as_str(), r2.3.as_str()), ("[00:03.00]一\n[00:04.00]二\n三", "timed"));
}

/// 書き出し：決まりに合わない歌詞（前の版のデータなど）は入れずに数える（読み込みで zip 全体が断られないように）。補正だけの曲・
/// 歌詞の無い曲の扱い
#[test]
fn export_drops_lyrics_that_would_be_refused() {
    let a = pc("lyrexp");
    let t1 = track(&a.db, "C:/m/1.mp3");
    let t2 = track(&a.db, "C:/m/2.mp3");
    track(&a.db, "C:/m/3.mp3");
    // DB に直接、決まりに合わない原文を入れる（この版の保存の道では入らない）
    db::lyrics::upsert(&a.db.writer(), t1, StoredKind::Manual, "   ", "plain").unwrap();
    lyric(&a.db, t1, StoredKind::External, "外部は使える");
    db::lyrics::upsert(&a.db.writer(), t2, StoredKind::External, &"x".repeat(lrc::MAX_TEXT_BYTES + 1), "plain").unwrap();
    let (entries, r) = export_entries(&a.db, &AppSettings::default(), &a.bg, &a.dirs).unwrap();
    assert_eq!((r.lyrics, r.lyrics_skipped), (1, 2));
    assert_eq!(index(&entries, LYRICS), serde_json::json!([{"path": "C:/m/1.mp3", "manual": null, "external": "外部は使える", "delayMs": 0}]));
    // 書いた zip は読み込める
    let b = pc("lyrexp-b");
    track(&b.db, "C:/m/1.mp3");
    let imp = import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    assert_eq!(imp.report.lyrics, 1);
}

/// スキン・アイコンを入れ替えたあとで DB に書けなかったら、入れ替えを全部戻す（前のスキン・アイコン・立ち絵が残る。設定も書かない）
#[test]
fn failed_db_write_puts_everything_back() {
    let (_a, _, good) = export_a("rollback-a");
    let b = pc_b("rollback-b");
    let before = (tree(&b.dirs.skins), tree(&b.dirs.icons), tree(&b.dirs.avatars), db::settings::get(&b.db, "app").unwrap());
    // 歌詞を書く段（印のあと・設定の前）で失敗させる
    b.db.writer().execute("DROP TABLE track_lyrics_settings", []).unwrap();
    let e = import_entries(&b.db, &good, &b.bg, &b.dirs).err().expect("imported");
    assert_eq!(e.kind, ErrorKind::Database, "{}", e.detail);
    assert_eq!((tree(&b.dirs.skins), tree(&b.dirs.icons), tree(&b.dirs.avatars), db::settings::get(&b.db, "app").unwrap()), before);
    for d in [&b.dirs.staging, &b.dirs.icon_staging, &b.dirs.avatar_staging] {
        assert!(tree(d).is_empty(), "{}: {:?}", d.display(), tree(d));
    }
    // 歌詞は1つのトランザクションなので、途中まで書いた歌詞も残らない
    let rows = b.db.reader().query_row("SELECT COUNT(*) FROM lyrics_sources", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(rows, 5);
}

/// 本物の起動と同じ順（lib.rs の setup：データの置き場所の用意 → DB → 立ち絵の用意、runtime::startup：スキン・アイコンの一時の場所の片付け）
pub(super) fn start(p: &Pc) {
    crate::prepare_data_dirs(&crate::data_paths(&p.base.join("data"))).unwrap();
    let mut s = store::load(&p.db);
    crate::start_avatars(&p.db, &p.dirs, false, &mut s);
    package::clean_staging(&p.dirs);
    icons::start_clean_staging(&p.dirs);
}

/// 入れ替えの2回の名前の変えの間で落ちた形（`skins\` か `icons\` が無く、前のものは一時の場所の `replaced-…` だけ）でも、
/// 次の起動で前のものが戻る（作る前に戻す。作ってからでは「ある」になって戻らない）。2回とも済んでから落ちた形では zip のものが残る
#[test]
fn an_interrupted_replace_is_recovered_at_start() {
    let (_a, _, good) = export_a("crash-a");
    // スキンの入れ替えの間で落ちた
    let b = pc_b("crash-skins");
    let before = tree(&b.dirs.skins);
    skin_zip::tests::stop_between_renames_next();
    assert!(import_entries(&b.db, &good, &b.bg, &b.dirs).is_err());
    assert!(fs::symlink_metadata(&b.dirs.skins).is_err(), "skins should be missing in the middle");
    start(&b);
    assert_eq!(tree(&b.dirs.skins), before);
    assert!(!b.dirs.staging.exists());
    assert!(package::load(&b.dirs, "old-b", VER).is_ok());
    // アイコンの入れ替えの間で落ちた（その前のスキンの入れ替えは、読み込みが失敗として戻している）
    let c = pc_b("crash-icons");
    let before = (tree(&c.dirs.skins), tree(&c.dirs.icons));
    icon_zip::tests::stop_between_renames_next();
    assert!(import_entries(&c.db, &good, &c.bg, &c.dirs).is_err());
    assert!(fs::symlink_metadata(&c.dirs.icons).is_err(), "icons should be missing in the middle");
    start(&c);
    assert_eq!((tree(&c.dirs.skins), tree(&c.dirs.icons)), before);
    assert!(!c.dirs.icon_staging.exists());
    // 起動の片付け（スキンの clean_staging・アイコンの start_clean_staging）だけでも戻す（呼ぶ側を1つ忘れても失わない）
    let e = pc_b("crash-clean-only");
    let before = (tree(&e.dirs.skins), tree(&e.dirs.icons));
    skin_zip::tests::stop_between_renames_next();
    assert!(import_entries(&e.db, &good, &e.bg, &e.dirs).is_err());
    package::clean_staging(&e.dirs);
    assert_eq!(tree(&e.dirs.skins), before.0);
    assert!(!e.dirs.staging.exists());
    icon_zip::tests::stop_between_renames_next();
    assert!(import_entries(&e.db, &good, &e.bg, &e.dirs).is_err());
    icons::start_clean_staging(&e.dirs);
    assert_eq!((tree(&e.dirs.skins), tree(&e.dirs.icons)), before);
    assert!(!e.dirs.icon_staging.exists());
    // 動いている間の片付け（「全部戻す」から呼ぶ clean_staging）では戻さない（読み込みが退けた前のアイコンを、消す前に戻さない）
    let f = pc_b("crash-runtime-clean");
    icon_zip::tests::stop_between_renames_next();
    assert!(import_entries(&f.db, &good, &f.bg, &f.dirs).is_err());
    icons::clean_staging(&f.dirs);
    assert!(fs::symlink_metadata(&f.dirs.icons).is_err());
    // 2回とも済んでから落ちた（退けた前のものを消す前）：zip のものが残り、退けたものは掃除で消える
    let d = pc_b("crash-after");
    std::mem::forget(import_entries(&d.db, &good, &d.bg, &d.dirs).unwrap());
    start(&d);
    assert_eq!(package::list(&d.dirs, VER).into_iter().filter(|x| !x.builtin).map(|x| x.id).collect::<Vec<_>>(), vec!["sea-a", "sky-a"]);
    assert!(d.dirs.icons.join("IconStar").is_dir() && !d.dirs.icons.join("IconNext").exists());
    assert!(!d.dirs.staging.exists() && !d.dirs.icon_staging.exists());
    // 本物の起動がこの順で呼んでいること：prepare_data_dirs は3つとも、作る前に戻す。runtime::startup の片付けも戻してから消す
    let lib = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).unwrap();
    let prep = &lib[lib.find("pub(crate) fn prepare_data_dirs(").unwrap()..lib.find("pub(crate) fn start_avatars(").unwrap()];
    let make = prep.find("create_dir_all(").unwrap();
    for r in ["skins::avatars::backup::recover_interrupted(", "skins::package::backup::recover_interrupted(", "skins::icons::backup::recover_interrupted("] {
        assert!(prep.find(r).unwrap_or(usize::MAX) < make, "{r}");
    }
    let rt = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skins/runtime.rs")).unwrap();
    let startup = &rt[rt.find("pub fn startup(").unwrap()..rt.find("fn startup_inner(").unwrap()];
    assert!(startup.contains("icons::start_clean_staging(&dirs(&state));") && !startup.contains("icons::clean_staging("));
    let pkg = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skins/package.rs")).unwrap();
    let clean = &pkg[pkg.find("pub fn clean_staging(").unwrap()..];
    assert!(clean.find("backup::recover_interrupted(dirs);").unwrap() < clean.find("swap::clean_staging(&dirs.staging);").unwrap());
}

/// この PC の置き場所がリンク（ジャンクション）なら、zip の不備とは別の種別で断り何も変えない（リンクの先も）
#[test]
fn linked_folders_are_refused() {
    let (_a, _, good) = export_a("link-a");
    let junction = |at: &Path, to: &Path| std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().map(|o| o.status.success()).unwrap_or(false);
    for (which, kind) in [("skins", ErrorKind::SettingsSkinsFolder), ("icons", ErrorKind::SettingsIconsFolder), ("icons-staging", ErrorKind::SettingsIconsFolder)] {
        let c = pc_b(&format!("link-{which}"));
        let outside = c.base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let at = c.base.join("data").join(which);
        if at.exists() {
            fs::rename(&at, c.base.join("moved-away")).unwrap();
        }
        if !junction(&at, &outside) {
            println!("junction not made: {which}");
            continue;
        }
        let before = snap(&c);
        let e = import_entries(&c.db, &good, &c.bg, &c.dirs).err().expect("imported");
        assert_eq!(e.kind, kind, "{which}: {}", e.detail);
        assert!(e.detail.contains("link"), "{}", e.detail);
        assert_eq!(snap(&c), before, "{which}");
        assert_eq!(tree(&outside), BTreeMap::from([("keep.txt".to_string(), format!("4 {:08x}", zip::crc32(b"keep")))]));
        let _ = fs::remove_dir(&at);
    }
}

/// 手のアイコンの画像をほかのアプリが開いたままなら、やり直したあとこの PC の側の理由で断り、入れ替えたスキンも戻す（何も変えない）
#[cfg(windows)]
#[test]
fn a_held_icon_file_refuses_and_puts_the_skins_back() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_a, _, good) = export_a("held-a");
    let b = pc_b("held-b");
    let before = snap(&b);
    let f = fs::OpenOptions::new().read(true).share_mode(0).open(b.dirs.icons.join("IconNext").join("default.png")).unwrap();
    let e = import_entries(&b.db, &good, &b.bg, &b.dirs).err().expect("imported while held");
    drop(f);
    assert_eq!(e.kind, ErrorKind::SettingsIconsFolder, "{}", e.detail);
    assert!(e.detail.contains("in use"), "{}", e.detail);
    assert_eq!(snap(&b), before);
}

/// 書き出し：スキン1つがスキンの zip の大きさ（25MB）に収まらなければ入れずに数え、スキン・アイコンが残りの大きさに収まらなければ
/// zip を作らずに断る（画像を読む前にファイルの大きさで数える）
#[test]
fn export_size_limits_for_skins_and_icons() {
    let a = pc("big");
    install_skin(&a.dirs, "big-a", [1, 1, 1]);
    install_skin(&a.dirs, "small-a", [2, 2, 2]);
    // big-a の画像を 13MB ずつに膨らませる（頭は PNG・GIF のまま。読み込みの軽い確かめは頭と大きさだけを見る）
    for rel in ["app/window.png", "character/stopped.png"] {
        let p = a.dirs.skins.join("big-a").join(rel);
        let mut data = fs::read(&p).unwrap();
        data.resize(13 * 1024 * 1024, 0);
        fs::write(&p, data).unwrap();
    }
    assert!(package::load(&a.dirs, "big-a", VER).is_ok());
    let sk = skin_zip::export_entries(&a.dirs, zip::MAX_ZIP_BYTES, VER).unwrap();
    assert_eq!((sk.count, sk.skipped), (1, 1));
    assert_eq!(index(&sk.entries, skin_zip::INDEX_ENTRY), serde_json::json!({"version": 1, "skins": [{"id": "small-a"}]}));
    // 残りの大きさに収まらない
    assert_eq!(skin_zip::export_entries(&a.dirs, 1000, VER).err().unwrap().kind, ErrorKind::SettingsTooLarge);
    let mut s = AppSettings::default();
    put_icon(&a.dirs, &mut s, "IconPlay", "default", png(&shape(40, 40, [9, 9, 9], true)), "p.png");
    assert_eq!(icon_zip::export_entries(&a.dirs, &s.skin.icons, 100).err().unwrap().kind, ErrorKind::SettingsTooLarge);
    // 画像の無い枠は入れずに数える
    icons::set(&mut s.skin.icons, "IconNext", "default", Some("png"));
    let ic = icon_zip::export_entries(&a.dirs, &s.skin.icons, zip::MAX_ZIP_BYTES).unwrap();
    assert_eq!((ic.count, ic.skipped), (1, 1));
}

/// 書き出しは、スキンの取り込み・削除と同じ鍵を持つ（鍵を持たれている間は待つ）。設定の書き出し・読み込みの窓口は、手のアイコンの鍵を
/// 書く鍵より先に取る（アイコンの鍵の順番と同じ。逆だとアイコンを入れる操作と行き違って固まる）
#[test]
fn locks_are_taken_in_order() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (a, _) = pc_a("lock-a");
    let done = AtomicBool::new(false);
    std::thread::scope(|sc| {
        let held = package::files_lock();
        let h = sc.spawn(|| {
            let r = skin_zip::export_entries(&a.dirs, zip::MAX_ZIP_BYTES, VER).map(|x| x.count);
            done.store(true, Ordering::SeqCst);
            r
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!done.load(Ordering::SeqCst), "export did not wait for the skins lock");
        drop(held);
        assert_eq!(h.join().unwrap().unwrap(), 2);
    });
    let cmd = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands/settings.rs")).unwrap();
    let imp = &cmd[cmd.find("pub async fn settings_import(").unwrap()..];
    assert!(imp.find("crate::skins::icons::files_lock()").unwrap() < imp.find("state.settings_write.lock()").unwrap());
    let exp = &cmd[cmd.find("pub async fn settings_export(").unwrap()..cmd.find("pub async fn settings_import(").unwrap()];
    assert!(exp.find("crate::skins::icons::files_lock()").unwrap() < exp.find("state.settings()").unwrap());
    // 取り込み・削除・書き出し（スキン1つ）も同じ鍵を持つ
    let pkg = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skins/package.rs")).unwrap();
    for f in ["pub fn commit(", "pub fn delete(", "pub fn export("] {
        let body = &pkg[pkg.find(f).unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        assert!(body.contains("let _f = files_lock();"), "{f}");
    }
}

/// 使うスキンを読めないと分かって既定に戻すのは、まだその選択のままのときだけ（間に別の操作がスキンを替えていたら上書きしない）
#[test]
fn stale_skin_fallback_does_not_overwrite() {
    use crate::skins::runtime::fallback_skin;
    let mut s = AppSettings::default();
    s.skin.active_skin_id = "sky-a".into();
    assert_eq!(fallback_skin(&s, "sky-a").unwrap().skin.active_skin_id, BUILTIN_ID);
    assert!(fallback_skin(&s, "old-b").is_none());
    s.skin.active_skin_id = BUILTIN_ID.into();
    assert!(fallback_skin(&s, BUILTIN_ID).is_none());
}

/// 3.14.0 までの版が 3.15.0 の zip を読むとき：取り出す名前（3.14.0 の `wanted`）は今までの名前だけで、スキン・アイコン・歌詞の項目は読み飛ばす。
/// manifest の版は 1 のまま（上げると古い版は zip 全体を断る）。読み飛ばした残りは 3.14.0 の形のまま読める
#[test]
fn a_3_14_0_reader_skips_the_new_entries() {
    let (a, s, _) = export_a("v3140-a");
    let z = a.base.join("new.zip");
    export(&a.db, &s, &a.bg, &a.dirs, &z).unwrap();
    // 3.14.0 の settings::backup::wanted（そのままの写し）
    let wanted_3140 = |name: &str| {
        matches!(name, "manifest.json" | "settings.json" | "playlists.json" | "favorites.json" | "library.json" | "outputs.json" | "tag_edits.json")
            || name.starts_with("background/")
            || name.starts_with("avatars/")
    };
    let got = zip::read(&mut fs::File::open(&z).unwrap(), &wanted_3140).unwrap();
    assert!(got.iter().all(|e| !e.name.starts_with("skins/") && !e.name.starts_with("icons/") && e.name != LYRICS));
    let m: serde_json::Value = serde_json::from_slice(&got.iter().find(|e| e.name == "manifest.json").unwrap().data).unwrap();
    assert_eq!(m["formatVersion"], 1);
    assert_eq!(FORMAT_VERSION, 1);
    // 3.14.0 と同じ中身として読むと、スキン・アイコンの画像・歌詞に触らずに読める（3.14.0 は使うスキンを変えない。選択だけのアイコンは
    // この PC に画像が無ければ、あとで after_settings_import が外す）
    let b = pc_b("v3140-b");
    let before = (tree(&b.dirs.skins), tree(&b.dirs.icons), lyrics_dump(&b.db));
    let imp = import_entries(&b.db, &got, &b.bg, &b.dirs).unwrap();
    assert_eq!(imp.settings.theme, "light");
    assert_eq!(imp.settings.skin.active_skin_id, "old-b");
    assert!(!imp.report.skins_replaced && !imp.report.icons_replaced);
    drop(imp);
    assert_eq!((tree(&b.dirs.skins), tree(&b.dirs.icons), lyrics_dump(&b.db)), before);
    // 書き出した zip の中に、まだ数えていない新しい名前が無い（足したらこのテストも見直す）
    let all = zip::read(&mut fs::File::open(&z).unwrap(), &|_| true).unwrap();
    assert!(all.iter().all(|e| wanted_3140(&e.name) || e.name.starts_with("skins/") || e.name.starts_with("icons/") || e.name == LYRICS));
}

/// 取り違え：設定の zip をスキンの取り込みで開くと「設定のバックアップ」と知らせ（ほかの道具で圧縮し直した zip・25MB を超える zip でも）、
/// スキンの zip を設定の読み込みで開くと「スキンの zip」と知らせる。どちらも詳しいところ（英語の文）は出さず、何も変えない
#[test]
fn swapped_zips_are_named() {
    let (_a, _, good) = export_a("swap-a");
    let b = pc_b("swap-b");
    let before = snap(&b);
    // 設定の zip → スキンの取り込み
    let mut settings_zip = vec![];
    zip::write(&mut settings_zip, &good).unwrap();
    let e = package::inspect_bytes(&settings_zip, &b.dirs, VER).unwrap_err();
    assert_eq!((e.kind, e.detail.as_str()), (ErrorKind::SkinZipIsSettings, ""));
    let deflated: Vec<Z> = good.iter().map(|e| Z::file(&e.name, &e.data).deflated()).collect();
    assert_eq!(package::inspect_bytes(&zip(&deflated), &b.dirs, VER).unwrap_err().kind, ErrorKind::SkinZipIsSettings);
    // 25MB を超える設定の zip（背景が大きい）：スキンの zip の上限で断る前に、設定の zip と知らせる
    let mut big = good[..2].to_vec();
    big.push(zip::Entry { name: "background/big.png".into(), data: vec![7; 26 * 1024 * 1024] });
    let p = write_zip(&b.base, "big-settings.zip", &big);
    assert_eq!(package::inspect_zip(&p, &b.dirs, VER).unwrap_err().kind, ErrorKind::SkinZipIsSettings);
    // 設定の目印でないもの（manifest.json という名前の別のもの）は、今までどおりスキンの決まりで断る
    let fake = zip(&[Z::file("skin.json", b"{}"), Z::file("manifest.json", b"{\"name\":\"x\"}")]);
    assert_ne!(package::inspect_bytes(&fake, &b.dirs, VER).unwrap_err().kind, ErrorKind::SkinZipIsSettings);
    // スキンの zip → 設定の読み込み（アプリが書き出した無圧縮の形・エクスプローラーで圧縮した形・フォルダごとの形）
    let stored = skin_zip_bytes("swap-skin", [3, 3, 3]);
    let inner = zip::read_bytes(&stored, &|_| true).unwrap();
    let deflated: Vec<Z> = inner.iter().map(|e| Z::file(&e.name, &e.data).deflated()).collect();
    let folder: Vec<Z> = inner.iter().map(|e| Z::file(&format!("くじら/{}", e.name), &e.data)).collect();
    for (name, bytes) in [("stored", stored.clone()), ("deflated", zip(&deflated)), ("folder", zip(&folder))] {
        let p = b.base.join(format!("{name}.zip"));
        fs::write(&p, &bytes).unwrap();
        let e = import(&b.db, &p, &b.bg, &b.dirs).err().unwrap_or_else(|| panic!("{name}: imported"));
        assert_eq!((e.kind, e.detail.as_str()), (ErrorKind::SettingsZipIsSkin, ""), "{name}");
    }
    // どちらでもない zip は、今までどおり「この形式には対応していません」
    let p = b.base.join("other.zip");
    fs::write(&p, zip(&[Z::file("readme.txt", b"x")])).unwrap();
    assert_eq!(import(&b.db, &p, &b.bg, &b.dirs).unwrap_err().kind, ErrorKind::UnsupportedFormat);
    assert_eq!(snap(&b), before);
    // 画面の文（Rust の種別と同じ名前）
    let ja = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/messages/ja.ts")).unwrap();
    let text = |k: ErrorKind| {
        let code = serde_json::to_value(k).unwrap().as_str().unwrap().to_string();
        ja.lines().find(|l| l.starts_with(&format!("  {code}: \""))).unwrap_or_else(|| panic!("{code}")).to_string()
    };
    assert!(text(ErrorKind::SkinZipIsSettings).contains("これは設定のバックアップの zip です。") && text(ErrorKind::SkinZipIsSettings).contains("「読み込む…」"));
    assert!(text(ErrorKind::SettingsZipIsSkin).contains("これはスキンの zip です。") && text(ErrorKind::SettingsZipIsSkin).contains("「＋ zip を取り込む…」"));
    for k in [ErrorKind::SettingsSkinsInvalid, ErrorKind::SettingsSkinsFolder, ErrorKind::SettingsIconsInvalid, ErrorKind::SettingsIconsFolder, ErrorKind::SettingsLyricsInvalid] {
        assert!(text(k).contains("何も読み込みませんでした"), "{k:?}");
    }
}

/// zip のフォルダの項目（ほかの道具で作り直した zip に入る）は、スキン・アイコンの欄でも読み飛ばす（中身があれば断る）
#[test]
fn folder_entries_are_skipped() {
    let (_a, _, good) = export_a("dirs-a");
    let mut v = vec![
        zip::Entry { name: "skins/".into(), data: vec![] },
        zip::Entry { name: "icons/".into(), data: vec![] },
        zip::Entry { name: "icons/IconStar/".into(), data: vec![] },
    ];
    v.extend(good.iter().cloned());
    let b = pc_b("dirs-b");
    let imp = import_entries(&b.db, &v, &b.bg, &b.dirs).unwrap_or_else(|e| panic!("{:?} {}", e.kind, e.detail));
    assert!(imp.report.skins_replaced && imp.report.icons_replaced);
    let c = pc_b("dirs-c");
    let before = snap(&c);
    let e = import_entries(&c.db, &plus(&good, "icons/IconStar/", b"x".to_vec()), &c.bg, &c.dirs).err().expect("imported");
    assert_eq!(e.kind, ErrorKind::SettingsIconsInvalid);
    let e = import_entries(&c.db, &plus(&good, "skins/", b"x".to_vec()), &c.bg, &c.dirs).err().expect("imported");
    assert_eq!(e.kind, ErrorKind::SettingsSkinsInvalid);
    assert_eq!(snap(&c), before);
}

/// 手で走らせる補助：3.15.0 の zip（スキン2つ・手のアイコン3枠・歌詞・背景・プレイリスト入り）を書き出す。3.14.0 のソースで読めるかを確かめるため。
/// 走らせ方：`PL_BACKUP_ZIP_OUT=<書く zip のパス> cargo test --lib settings::backup::tests_v3_15::write_zip_for_an_old_version_v3_15 -- --ignored --nocapture`
#[test]
#[ignore]
fn write_zip_for_an_old_version_v3_15() {
    let Ok(out) = std::env::var("PL_BACKUP_ZIP_OUT") else {
        println!("PL_BACKUP_ZIP_OUT is not set");
        return;
    };
    let (a, s) = pc_a("old-version-15");
    let pl = db::playlists::create(&a.db, "朝").unwrap();
    let t = db::tracks::id_by_path(&a.db, "C:/m/1.mp3").unwrap().unwrap();
    db::playlists::add_tracks(&a.db, pl, &[t]).unwrap();
    let r = export(&a.db, &s, &a.bg, &a.dirs, Path::new(&out)).unwrap();
    println!("written: {out} (skins {}, icons {}, lyrics {}, playlists {})", r.skins, r.icons, r.lyrics, r.playlists);
}

/// 手で走らせる補助：スキンと手のアイコンの入れ替えの、2回の名前の変えの間で落ちた形のデータフォルダを作る（本物の exe を
/// `PL_PLAYER_DATA_DIR` で起動して、前のスキン・アイコンが戻るかを見るため）。スキン「crash-skin」を使っていて、手のアイコン（再生・トレイ）があり、
/// `skins\` と `icons\` を `skins-staging\replaced-…`・`icons-staging\replaced-…` に退けて、`skins\`・`icons\` は無し。立ち絵の印もしておく。
/// 走らせ方：`PL_CRASH_DATA_DIR=<まだ無いフォルダ> cargo test --lib settings::backup::tests_v3_15::seed_interrupted_looks -- --ignored --nocapture`
#[test]
#[ignore]
fn seed_interrupted_looks() {
    let Ok(out) = std::env::var("PL_CRASH_DATA_DIR") else {
        println!("PL_CRASH_DATA_DIR is not set");
        return;
    };
    let data = PathBuf::from(out);
    assert!(!data.exists(), "use a folder that does not exist yet");
    fs::create_dir_all(&data).unwrap();
    let db = Db::open(&data.join("library.db"), data.join("artwork").join("embedded")).unwrap();
    db::settings::set(&db, crate::skins::sample::MARK_KEY, &serde_json::json!({"kujira": "added", "penguin": "added"})).unwrap();
    let d = Dirs::new(&data);
    install_skin(&d, "crash-skin", [230, 120, 40]);
    let mut s = AppSettings::default();
    s.skin.active_skin_id = "crash-skin".into();
    put_icon(&d, &mut s, "IconPlay", "default", png(&shape(40, 40, [230, 60, 60], true)), "p.png");
    put_icon(&d, &mut s, "AppTray", "default", png(&shape(32, 32, [60, 200, 60], true)), "t.png");
    store::save(&db, &s).unwrap();
    drop(db);
    let at = |live: &Path, staging: &Path| {
        fs::create_dir_all(staging).unwrap();
        let to = crate::settings::swap::replaced_name(staging);
        fs::rename(live, &to).unwrap();
        to
    };
    let sk = at(&d.skins, &d.staging);
    let ic = at(&d.icons, &d.icon_staging);
    println!("seeded: {} (skins in {}, icons in {})", data.display(), sk.display(), ic.display());
}

// ---------------- v3.15.0 の直し（検査 1 回目） ----------------

/// zip の skins 欄を、`ids` のスキン（どれも正しい小さなスキン）に入れ替える
fn with_skins(good: &[zip::Entry], ids: &[String]) -> Vec<zip::Entry> {
    let mut v: Vec<zip::Entry> = good.iter().filter(|e| !e.name.starts_with("skins/")).cloned().collect();
    let rows: Vec<serde_json::Value> = ids.iter().map(|id| serde_json::json!({ "id": id })).collect();
    v.push(zip::Entry { name: skin_zip::INDEX_ENTRY.into(), data: serde_json::to_vec(&serde_json::json!({"version": 1, "skins": rows})).unwrap() });
    for id in ids {
        v.push(zip::Entry { name: format!("skins/{id}.zip"), data: skin_zip_bytes(id, [5, 5, 5]) });
    }
    v
}

/// N1（作者の決定）：設定の zip のスキンは 30 個まで。31 個の zip は中を展開する前に全体を断り何も変えない。30 個は読み込める。
/// 書き出しは、この PC のスキンが 30 個を超えたら zip を作らずに断る（スキンの取り込みそのものには上限を足さない）
#[test]
fn skins_are_limited_to_30() {
    let (_a, _, good) = export_a("max30-a");
    let ids = |n: usize| (0..n).map(|i| format!("s{i:02}")).collect::<Vec<_>>();
    // 31 個：断る（一時の場所にも何も書かない）
    let b = pc_b("max30-b");
    let before = snap(&b);
    let e = import_entries(&b.db, &with_skins(&good, &ids(31)), &b.bg, &b.dirs).err().expect("imported 31 skins");
    assert_eq!(e.kind, ErrorKind::SettingsSkinsInvalid, "{}", e.detail);
    assert!(e.detail.contains("31 skins (max 30)"), "{}", e.detail);
    assert_eq!(snap(&b), before);
    assert_eq!(skin_zip::MAX_SKINS, 30);
    // 30 個：読み込める
    let c = pc_b("max30-c");
    let imp = import_entries(&c.db, &with_skins(&good, &ids(30)), &c.bg, &c.dirs).unwrap_or_else(|e| panic!("{:?} {}", e.kind, e.detail));
    assert_eq!(imp.report.skins, 30);
    drop(imp);
    assert_eq!(package::list(&c.dirs, VER).len(), 31);
    // v3.15.1：取り込みも 30 個まで（3.15.0 は 31 個目も取り込めた）。31 個目の新しい id は断り、何も入れない
    let (_, staged) = package::inspect_bytes(&skin_zip_bytes("x-new", [6, 6, 6]), &c.dirs, VER).unwrap();
    assert_eq!(package::commit(&staged, &c.dirs, VER).err().unwrap().kind, ErrorKind::SkinLimit);
    assert!(!c.dirs.skins.join("x-new").exists());
    // 書き出し：31 個あれば zip を作らずに断る（3.15.0 までの版で取り込んだ・手で置いたなど、取り込みの上限の前から 31 個以上ある PC）
    for id in ids(3) {
        fs::create_dir_all(c.dirs.skins.join(format!("x-{id}"))).unwrap();
    }
    let dest = c.base.join("too-many.zip");
    let e = export(&c.db, &store::load(&c.db), &c.bg, &c.dirs, &dest).err().expect("exported 33 skins");
    assert_eq!(e.kind, ErrorKind::SettingsTooManySkins, "{}", e.detail);
    assert!(!dest.exists());
    // 30 個に減らせば書ける
    for id in ids(3) {
        package::delete(&c.dirs, &format!("x-{id}")).unwrap();
    }
    assert_eq!(export(&c.db, &store::load(&c.db), &c.bg, &c.dirs, &dest).unwrap().skins, 30);
}

/// N2：書き出しで `skins\`・`icons\`・`avatars\` がリンクなら、その欄の目録を置かない（「0 個」の目録で、読み込んだ PC のものを全部消さない）。
/// 報告で知らせ、その zip を読み込んでも、その欄は読み込む PC のまま。
/// 検査 2 回目 N2'：選択（settings.json の `skin.icons`・`skin.avatar`）の項目も zip から外す。読み込みのあとの後始末（`after_settings_import` の
/// `icons::remove_unused` と、読めない枠を外す `resolve`）まで通しても、読み込む PC の手のアイコンの画像と選択・使う立ち絵・使うスキンが残る
#[test]
fn unreadable_folders_are_left_out_of_the_zip() {
    let junction = |at: &Path, to: &Path| std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().map(|o| o.status.success()).unwrap_or(false);
    let mut ran = 0;
    for which in ["skins", "icons", "avatars"] {
        let (a, mut s) = pc_a(&format!("unread-{which}"));
        // A は立ち絵を「出さない」にしておく（B の選択と違う値。zip に入れば B の選択が替わる）
        s.skin.set_avatar("none");
        let at = a.base.join("data").join(which);
        if at.exists() {
            fs::rename(&at, a.base.join("moved-away")).unwrap();
        }
        let outside = a.base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        if !junction(&at, &outside) {
            println!("junction not made: {which}");
            continue;
        }
        ran += 1;
        let (entries, r) = export_entries(&a.db, &s, &a.bg, &a.dirs).unwrap();
        let index = format!("{which}/index.json");
        assert!(entries.iter().all(|e| !e.name.starts_with(&format!("{which}/"))), "{which}: {:?}", entries.iter().map(|e| &e.name).collect::<Vec<_>>());
        assert_eq!((r.skins_unreadable, r.icons_unreadable, r.avatars_unreadable), (which == "skins", which == "icons", which == "avatars"), "{which}");
        // ほかの欄は今までどおり入る
        for other in ["skins/index.json", "icons/index.json", "avatars/index.json"].iter().filter(|n| **n != index) {
            assert!(entries.iter().any(|e| e.name == *other), "{which}: {other}");
        }
        // settings.json：読めなかった欄の選択の項目だけが無い（空の値ではなく、項目ごと無い）
        let sj = index_settings(&entries);
        assert_eq!(sj["skin"].get("icons").is_some(), which != "icons", "{which}: {}", sj["skin"]);
        assert_eq!(sj["skin"].get("avatar").is_some(), which != "avatars", "{which}: {}", sj["skin"]);
        assert!(sj["skin"].get("activeSkinId").is_some());
        // 読み込み → 後始末（after_settings_import と同じ2つ）まで通しても、その欄は B のまま
        let b = pc_b(&format!("unread-{which}-b"));
        let mut mine = store::load(&b.db);
        mine.skin.set_avatar("skin");
        store::save(&b.db, &mine).unwrap();
        let live = b.base.join("data").join(which);
        let before = (tree(&live), store::load(&b.db).skin.icons, store::load(&b.db).skin.avatar);
        let imp = import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
        drop(imp);
        let now = store::load(&b.db).skin;
        icons::remove_unused(&b.dirs, &now.icons);
        let (_, missing) = icons::resolve(&b.dirs, &now.icons);
        assert!(missing.is_empty(), "{which}: {missing:?}");
        match which {
            "icons" => assert_eq!((tree(&live), now.icons.clone()), (before.0.clone(), before.1.clone()), "icons"),
            "avatars" => assert_eq!((tree(&live), now.avatar.clone()), (before.0.clone(), before.2.clone()), "avatars"),
            _ => {
                assert_eq!(tree(&live), before.0, "skins");
                assert_eq!(now.active_skin_id, "old-b");
            }
        }
        let _ = fs::remove_dir(&at);
    }
    // 後始末は本物の after_settings_import も同じ順（読み込んだ設定の選択で remove_unused → refresh_icons）
    let rt = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skins/runtime.rs")).unwrap();
    let after = &rt[rt.find("pub fn after_settings_import(").unwrap()..rt.find("fn reload_skin(").unwrap()];
    assert!(after.find("icons::remove_unused(&dirs(&state), &state.settings().skin.icons);").unwrap() < after.find("refresh_icons(app, &state, true);").unwrap());
    println!("junction cases run: {ran}");
}

fn index_settings(entries: &[zip::Entry]) -> serde_json::Value {
    serde_json::from_slice(&entries.iter().find(|e| e.name == "settings.json").unwrap().data).unwrap()
}

/// N3：読み込みに失敗して入れ替えを戻すとき、戻せなかったものがあれば、元のエラーではなく「戻せなかった」種別で知らせる
/// （詳しいところに、戻せなかったものと元の失敗）。戻せたものは戻っている
#[test]
fn a_failed_rollback_is_reported() {
    let (_a, _, good) = export_a("rbfail-a");
    let b = pc_b("rbfail-b");
    let before = (tree(&b.dirs.skins), tree(&b.dirs.icons), tree(&b.dirs.avatars));
    b.db.writer().execute("DROP TABLE track_lyrics_settings", []).unwrap();
    crate::settings::swap::tests::fail_rollback_next("skins");
    let e = import_entries(&b.db, &good, &b.bg, &b.dirs).err().expect("imported");
    assert_eq!(e.kind, ErrorKind::SettingsRollbackFailed, "{}", e.detail);
    assert!(e.detail.contains("not put back: skins") && e.detail.contains("Database"), "{}", e.detail);
    // アイコンと立ち絵は戻った。スキンは zip のものが残っている（それを知らせる）
    assert_eq!((tree(&b.dirs.icons), tree(&b.dirs.avatars)), (before.1, before.2));
    assert_ne!(tree(&b.dirs.skins), before.0);
    // 画面の文
    let ja = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/messages/ja.ts")).unwrap();
    assert!(ja.lines().any(|l| l.starts_with("  settings_rollback_failed: \"") && l.contains("元に戻せなかった")));
    assert!(ja.lines().any(|l| l.starts_with("  settings_too_many_skins: \"") && l.contains("30 個")));
}

/// 検査 2 回目 N3'（v3.15.0）：断りの種別は、画面へ返す前に詳しいところ（英語の内部の文・DB の文）を外す（ログには残す）。
/// v3.15.1（3.15.0 の検査2）：3.15.0 で足した 7 種別だけでなく、3.14.0 までの種別（`settings_avatars_invalid` など）も全部。
/// 書き出し・読み込みが返しうる種別を洗い出して並べ、どれも日本語の文（ja.ts）があり、詳しいところが空になること。
/// 本物の道（壊れた zip・無いファイル・立ち絵の不備・大きすぎる書き出し）で作ったエラーでも見る。窓口（書き出し・読み込み）の両方がこれを通す
#[test]
fn every_refusal_shows_only_the_message() {
    let ja = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/messages/ja.ts")).unwrap();
    let reachable = [
        // 3.14.0 までの種別（v3.15.1 で足した）
        ErrorKind::UnsupportedFormat,
        ErrorKind::FileNotFound,
        ErrorKind::AccessDenied,
        ErrorKind::Database,
        ErrorKind::Other,
        ErrorKind::SettingsAvatarsInvalid,
        ErrorKind::SettingsAvatarsFolder,
        ErrorKind::SettingsTooLarge,
        // 3.15.0 で足した種別（前から空にしていた）
        ErrorKind::SettingsSkinsInvalid,
        ErrorKind::SettingsSkinsFolder,
        ErrorKind::SettingsIconsInvalid,
        ErrorKind::SettingsIconsFolder,
        ErrorKind::SettingsLyricsInvalid,
        ErrorKind::SettingsTooManySkins,
        ErrorKind::SettingsRollbackFailed,
        ErrorKind::SettingsZipIsSkin,
    ];
    for k in reachable {
        let e = for_screen(AppError::new(k, "settings.json is broken: expected value at line 1 column 1"));
        assert_eq!((e.kind, e.detail.as_str()), (k, ""), "{k:?}");
        let code = serde_json::to_value(k).unwrap();
        assert!(ja.contains(&format!("  {}: \"", code.as_str().unwrap())), "no Japanese text for {k:?}");
    }
    // 本物の道で作ったエラー（詳しいところに英語の文・パスが入る）も、通すと日本語の文だけになる
    let b = pc_b("screen-b");
    let mut real = vec![];
    real.push(import_full(&b.db, &b.base.join("no-such.zip"), &b.bg, &b.dirs).err().unwrap());
    let broken = b.base.join("broken.zip");
    zip::write(&mut fs::File::create(&broken).unwrap(), &[zip::Entry { name: "manifest.json".into(), data: b"{".to_vec() }, zip::Entry { name: "settings.json".into(), data: b"{}".to_vec() }]).unwrap();
    real.push(import_full(&b.db, &broken, &b.bg, &b.dirs).err().unwrap());
    let (_a, _, good) = export_a("screen-a");
    real.push(import_entries(&b.db, &plus(&good, "avatars/zzzz/playing.png", vec![1]), &b.bg, &b.dirs).err().unwrap());
    real.push(check_fits(&good, 10, 4096).err().unwrap());
    let kinds: Vec<ErrorKind> = real.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, vec![ErrorKind::FileNotFound, ErrorKind::UnsupportedFormat, ErrorKind::SettingsAvatarsInvalid, ErrorKind::SettingsTooLarge]);
    for e in real {
        assert!(!e.detail.is_empty(), "{:?}", e.kind);
        assert_eq!(for_screen(e).detail, "");
    }
    let cmd = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands/settings.rs")).unwrap();
    let exp = &cmd[cmd.find("pub async fn settings_export(").unwrap()..cmd.find("pub async fn settings_import(").unwrap()];
    assert!(exp.contains(".map_err(backup::for_screen)?"));
    let imp = &cmd[cmd.find("pub async fn settings_import(").unwrap()..];
    assert!(imp.contains("backup::import_full(&state.db, &src, &state.paths.bg_dir, &crate::skins::runtime::dirs(&state)).map_err(backup::for_screen)?;"));
}

/// 検査 2 回目 N4：書き出しの数に、スキンの id の形の名前のファイル・リンクは入れない（スキンのフォルダだけを数える）
#[test]
fn only_skin_folders_are_counted() {
    let a = pc("count-dirs");
    for i in 0..30 {
        fs::create_dir_all(a.dirs.skins.join(format!("d{i:02}"))).unwrap();
    }
    fs::write(a.dirs.skins.join("abc"), b"not a skin").unwrap();
    let outside = a.base.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let linked = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(a.dirs.skins.join("linked")).arg(&outside).output().map(|o| o.status.success()).unwrap_or(false);
    println!("junction made: {linked}");
    // 30 個（どれも読めないフォルダ）＋ファイル＋リンク：書ける（読めない 30 個は入れずに数える。
    // v3.15.1：リンクのスキンも「入れなかった」に数える。数（30 個まで）には入れない）
    let r = skin_zip::export_entries(&a.dirs, zip::MAX_ZIP_BYTES, VER).unwrap();
    assert_eq!((r.count, r.skipped), (0, if linked { 31 } else { 30 }));
    // フォルダが 31 個なら断る（読めないものも数える。作者の決定どおり）
    fs::create_dir_all(a.dirs.skins.join("d30")).unwrap();
    assert_eq!(skin_zip::export_entries(&a.dirs, zip::MAX_ZIP_BYTES, VER).err().unwrap().kind, ErrorKind::SettingsTooManySkins);
    let _ = fs::remove_dir(a.dirs.skins.join("linked"));
}
