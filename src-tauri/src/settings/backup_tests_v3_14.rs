//! v3.14.0 のテスト：設定のバックアップ（zip）に入る立ち絵の画像（置き換え）と、手で直したタグの印。
//! 画像は testkit がその場で作る図形だけ。PC を2台に見立て、別の DB・別のデータフォルダへ読み込む。

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::*;
use crate::db::tracks::{upsert, TrackInfo};
use crate::skins::avatars::{self, Slot};
use crate::skins::testkit::*;

/// 1台の PC（DB・着せ替えの置き場所・背景の置き場所）
pub(super) struct Pc {
    pub(super) db: Db,
    pub(super) dirs: Dirs,
    pub(super) bg: PathBuf,
    pub(super) base: PathBuf,
}

pub(super) fn pc(tag: &str) -> Pc {
    let base = crate::test_tmp().join(format!("plp-bk314-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let data = base.join("data");
    fs::create_dir_all(&data).unwrap();
    Pc { db: Db::open_memory(&format!("bk314_{tag}")).unwrap(), dirs: Dirs::new(&data), bg: data.join("backgrounds"), base }
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

pub(super) fn track(db: &Db, path: &str) -> i64 {
    upsert(&db.writer(), &TrackInfo { path: path.into(), ..Default::default() }).unwrap().0
}

fn mark(db: &Db, id: i64, bits: i64) {
    db::tracks::mark_manual_edits(&db.writer(), id, bits).unwrap();
}

fn marks(db: &Db) -> BTreeMap<String, i64> {
    db::tracks::manual_edits_by_path(db).unwrap().into_iter().collect()
}

/// 立ち絵を作る（使う人が「＋ 立ち絵を追加…」で足すのと同じ道）
pub(super) fn add(d: &Dirs, name: &str, playing: (Vec<u8>, &str), stopped: Option<(Vec<u8>, &str)>) -> String {
    let (p, _) = avatars::pick_bytes(playing.0, &format!("p.{}", playing.1), Slot::Playing).unwrap();
    let s = stopped.map(|(b, e)| avatars::pick_bytes(b, &format!("s.{e}"), Slot::Stopped).unwrap().0);
    avatars::create(d, name, &p, s.as_ref()).unwrap().id
}

pub(super) fn still(color: [u8; 3]) -> Vec<u8> {
    png(&figure(36, 64, color, 0))
}

/// フォルダの中身（相対パス → 大きさと CRC。リンクは「link」）。無いフォルダは空
pub(super) fn tree(dir: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let m = fs::symlink_metadata(&p).unwrap();
            if crate::skins::package::is_reparse(&m) {
                out.insert(rel, "link".into());
            } else if m.is_dir() {
                out.insert(format!("{rel}/"), "dir".into());
                walk(root, &p, out);
            } else {
                let data = fs::read(&p).unwrap();
                out.insert(rel, format!("{} {:08x}", data.len(), zip::crc32(&data)));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// 読み込みで変わりうるものの全部（設定・DB・立ち絵・一時の場所・背景）
fn snap(p: &Pc) -> String {
    format!(
        "app={:?}\nplaylists={:?}\nfolders={:?}\nfavorites={:?}\nmarks={:?}\navatars={:?}\nstaging={:?}\nbg={:?}",
        db::settings::get(&p.db, "app").unwrap(),
        db::playlists::export_all(&p.db).unwrap(),
        import::library_folders(&p.db),
        db::tracks::favorite_paths(&p.db).unwrap(),
        marks(&p.db),
        tree(&p.dirs.avatars),
        tree(&p.dirs.avatar_staging),
        tree(&p.bg),
    )
}

/// 書き出す側の PC：曲3つ（手で直した印つき）・お気に入り・プレイリスト・背景・立ち絵2体（動く画像を含む）。2つ目の立ち絵を使っている
fn pc_a(tag: &str) -> (Pc, AppSettings, Vec<String>) {
    let a = pc(tag);
    let t1 = track(&a.db, "C:/m/1.mp3");
    let t2 = track(&a.db, "C:/m/2.mp3");
    let t9 = track(&a.db, "C:/m/9.mp3");
    mark(&a.db, t1, 1 | 4);
    mark(&a.db, t2, 64);
    mark(&a.db, t9, 2);
    db::tracks::set_favorite(&a.db, &[t2], true).unwrap();
    let pl = db::playlists::create(&a.db, "朝").unwrap();
    db::playlists::add_tracks(&a.db, pl, &[t1, t2]).unwrap();
    fs::create_dir_all(&a.bg).unwrap();
    let bg = a.bg.join("bg-a.png");
    fs::write(&bg, still([1, 2, 3])).unwrap();
    let blue = add(&a.dirs, "あお", (still([20, 40, 200]), "png"), Some((gif_anim(&moving(24, 32, 4), 10), "gif")));
    // 一覧は作った時刻（ミリ秒）の順なので、同じミリ秒にしない
    std::thread::sleep(std::time::Duration::from_millis(5));
    let green = add(&a.dirs, "みどり", (apng(&moving(24, 32, 3), 100), "png"), None);
    let mut s = AppSettings::default();
    s.theme = "light".into();
    s.background.path = Some(bg.to_string_lossy().into_owned());
    s.skin.set_avatar(&format!("avatar:{green}"));
    store::save(&a.db, &s).unwrap();
    (a, s, vec![blue, green])
}

/// 読み込む側の PC：曲2つ（1つは A と同じパスで、前の印 8）・プレイリスト・お気に入り・フォルダ・背景・立ち絵2体・設定
fn pc_b(tag: &str) -> (Pc, Vec<String>) {
    let b = pc(tag);
    let t1 = track(&b.db, "C:/m/1.mp3");
    let t2 = track(&b.db, "C:/m/2.mp3");
    track(&b.db, "C:/m/3.mp3");
    mark(&b.db, t1, 8);
    db::tracks::set_favorite(&b.db, &[t1], true).unwrap();
    let pl = db::playlists::create(&b.db, "Bの").unwrap();
    db::playlists::add_tracks(&b.db, pl, &[t1, t2]).unwrap();
    b.db.writer()
        .execute("INSERT INTO library_folders (path, recursive, added_at) VALUES ('C:\\Music-b', 1, 0)", [])
        .unwrap();
    fs::create_dir_all(&b.bg).unwrap();
    let bg = b.bg.join("bg-b.png");
    fs::write(&bg, still([7, 7, 7])).unwrap();
    let one = add(&b.dirs, "B1", (still([200, 0, 0]), "png"), None);
    let two = add(&b.dirs, "B2", (webp(&shape(30, 40, [0, 200, 0], true)), "webp"), Some((still([0, 0, 200]), "png")));
    let mut s = AppSettings::default();
    s.theme = "dark".into();
    s.background.path = Some(bg.to_string_lossy().into_owned());
    s.skin.set_avatar(&format!("avatar:{one}"));
    store::save(&b.db, &s).unwrap();
    (b, vec![one, two])
}

fn export_a(tag: &str) -> (Pc, Vec<String>, Vec<zip::Entry>) {
    let (a, s, ids) = pc_a(tag);
    let (entries, r) = export_entries(&a.db, &s, &a.bg, &a.dirs).unwrap();
    assert_eq!((r.avatars, r.avatars_skipped, r.tag_edits), (2, 0, 3));
    (a, ids, entries)
}

pub(super) fn write_zip(dir: &Path, name: &str, entries: &[zip::Entry]) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    zip::write(&mut fs::File::create(&p).unwrap(), entries).unwrap();
    p
}

fn index_of(entries: &[zip::Entry]) -> serde_json::Value {
    serde_json::from_slice(&entries.iter().find(|e| e.name == avatar_zip::INDEX_ENTRY).unwrap().data).unwrap()
}

fn with_index(mut entries: Vec<zip::Entry>, f: impl FnOnce(&mut serde_json::Value)) -> Vec<zip::Entry> {
    let i = entries.iter().position(|e| e.name == avatar_zip::INDEX_ENTRY).unwrap();
    let mut v: serde_json::Value = serde_json::from_slice(&entries[i].data).unwrap();
    f(&mut v);
    entries[i].data = serde_json::to_vec(&v).unwrap();
    entries
}

pub(super) fn with_data(mut entries: Vec<zip::Entry>, name: &str, data: Vec<u8>) -> Vec<zip::Entry> {
    entries.iter_mut().find(|e| e.name == name).unwrap_or_else(|| panic!("{name}")).data = data;
    entries
}

fn avatar_files(d: &Dirs, id: &str) -> Vec<String> {
    let mut v: Vec<String> = tree(&d.avatars.join(id)).into_keys().collect();
    v.sort();
    v
}

/// 書き出し → 別の DB・別のデータフォルダへ読み込むと、立ち絵が zip のものに置き換わる（前の立ち絵は消える）。画像は同じバイト列、
/// 動く画像の最初の1コマは作り直し、名前・作った順・使う立ち絵も zip のとおり。退けた前の立ち絵と一時の場所は残らない
#[test]
fn avatars_are_replaced_by_the_zip() {
    let (a, ids_a, _) = export_a("rt-a");
    let s = store::load(&a.db);
    let z = a.base.join("backup.zip");
    let r = export(&a.db, &s, &a.bg, &a.dirs, &z).unwrap();
    assert_eq!((r.avatars, r.tag_edits), (2, 3));
    // zip の中：目録と画像だけ（derived と avatar.json は入れない。差し替えた絵の名前の印も外す）
    let all = zip::read(&mut fs::File::open(&z).unwrap(), &|_| true).unwrap();
    let mut names: Vec<&str> = all.iter().map(|e| e.name.as_str()).filter(|n| n.starts_with("avatars/")).collect();
    names.sort();
    let mut want = vec![
        "avatars/index.json".to_string(),
        format!("avatars/{}/playing.png", ids_a[0]),
        format!("avatars/{}/stopped.gif", ids_a[0]),
        format!("avatars/{}/playing.png", ids_a[1]),
    ];
    want.sort();
    assert_eq!(names, want);
    let idx = index_of(&all);
    assert_eq!(idx["version"], 1);
    assert_eq!(idx["avatars"][0]["name"], "あお");
    assert_eq!(idx["avatars"][1]["stopped"], serde_json::Value::Null);

    let (b, ids_b) = pc_b("rt-b");
    let (s2, r2, _) = import(&b.db, &z, &b.bg, &b.dirs).unwrap();
    assert!(r2.avatars_replaced);
    assert_eq!(r2.avatars, 2);
    // 一覧は zip の2体だけ（作った順・名前も zip のとおり）。B の立ち絵のフォルダは消えた
    let list = avatars::list(&b.dirs);
    assert_eq!(list.iter().map(|x| (x.id.clone(), x.name.clone())).collect::<Vec<_>>(), vec![(ids_a[0].clone(), "あお".to_string()), (ids_a[1].clone(), "みどり".to_string())]);
    assert!(list.iter().all(|x| x.broken.is_none()));
    for id in &ids_b {
        assert!(!b.dirs.avatars.join(id).exists(), "{id} is left");
    }
    // 画像は A の画像と同じバイト列。名前は差し替えた絵と同じ新しい形（画面の URL が変わる）。最初の1コマは作り直してある
    for id in &ids_a {
        let src = avatars::load(&a.dirs, id).unwrap().character();
        let dst = avatars::load(&b.dirs, id).unwrap().character();
        assert_eq!(fs::read(&src.playing.path).unwrap(), fs::read(&dst.playing.path).unwrap());
        assert_eq!(fs::read(&src.stopped.path).unwrap(), fs::read(&dst.stopped.path).unwrap());
        assert_eq!((src.playing.animated, src.stopped.animated), (dst.playing.animated, dst.stopped.animated));
        let file = Path::new(&dst.playing.path).file_name().unwrap().to_string_lossy().into_owned();
        assert!(file.starts_with("playing-") && file.len() == "playing-".len() + 16 + 4, "{file}");
        if let Some(st) = &dst.playing.still {
            assert_eq!(fs::read(st).unwrap(), fs::read(src.playing.still.as_ref().unwrap()).unwrap());
        }
    }
    let files = avatar_files(&b.dirs, &ids_a[0]);
    assert_eq!(files.len(), 5, "{files:?}"); // avatar.json・再生中・停止中・derived/・停止中の最初の1コマ
    // 使う立ち絵は zip のとおり（zip の立ち絵を指している）
    assert_eq!(s2.skin.avatar, format!("avatar:{}", ids_a[1]));
    assert_eq!(avatars::check_choice(&b.dirs, &s2.skin.avatar, "3.14.0").unwrap(), s2.skin.avatar);
    // 退けた前の立ち絵・一時の場所は残らない（読み込みの戻り値を手放した時点で消える）
    assert!(tree(&b.dirs.avatar_staging).is_empty(), "{:?}", tree(&b.dirs.avatar_staging));
    // 手で直した印：B にある曲は OR（1.mp3 は 8 | 1 | 4）、無い曲（9.mp3）は数える。印の無い曲（3.mp3）は印の無いまま
    assert_eq!(marks(&b.db), BTreeMap::from([("C:/m/1.mp3".to_string(), 13), ("C:/m/2.mp3".to_string(), 64)]));
    assert_eq!((r2.tag_edits, r2.tag_edits_missing), (2, 1));
    // もう一度書き出すと同じ2体が入る（読み込んだ立ち絵も、ほかの立ち絵と区別しない）
    let (again, _) = export_entries(&b.db, &s2, &b.bg, &b.dirs).unwrap();
    assert_eq!(index_of(&again)["avatars"].as_array().unwrap().len(), 2);
}

/// 立ち絵の欄（目録）の無い zip（3.13.1 まで）は、この PC の立ち絵に一切触らない（ほかの設定は今までどおり入る）
#[test]
fn zip_without_avatars_leaves_avatars_alone() {
    let (_a, _, entries) = export_a("old-a");
    let old: Vec<zip::Entry> = entries.into_iter().filter(|e| !e.name.starts_with("avatars/") && e.name != TAG_EDITS).collect();
    let (b, ids_b) = pc_b("old-b");
    let before = (tree(&b.dirs.avatars), marks(&b.db));
    let r = import_entries(&b.db, &old, &b.bg, &b.dirs).unwrap();
    assert!(!r.report.avatars_replaced && r.report.avatars == 0 && r.replaced_avatars.is_none());
    assert_eq!(r.settings.theme, "light");
    drop(r);
    assert_eq!((tree(&b.dirs.avatars), marks(&b.db)), before);
    assert_eq!(avatars::list(&b.dirs).len(), ids_b.len());
    assert!(tree(&b.dirs.avatar_staging).is_empty());
}

/// 目録が 0 体の zip（立ち絵の無い PC から書き出したもの）を読むと、この PC の立ち絵が全部消える
#[test]
fn empty_avatar_index_removes_every_avatar() {
    let a = pc("empty-a");
    let (entries, r) = export_entries(&a.db, &AppSettings::default(), &a.bg, &a.dirs).unwrap();
    assert_eq!(r.avatars, 0);
    assert_eq!(index_of(&entries), serde_json::json!({"version": 1, "avatars": []}));
    let (b, ids_b) = pc_b("empty-b");
    let imp = import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    assert!(imp.report.avatars_replaced && imp.report.avatars == 0);
    drop(imp);
    assert!(avatars::list(&b.dirs).is_empty());
    assert_eq!(avatars::count(&b.dirs), 0);
    assert!(b.dirs.avatars.is_dir() && tree(&b.dirs.avatars).is_empty());
    for id in ids_b {
        assert_eq!(avatars::load(&b.dirs, &id).unwrap_err().kind, ErrorKind::AvatarNotFound);
    }
}

/// zip の立ち絵が1体でも確かめに落ちる・31 体・変な id や名前・画像の偽装・目録に無いファイルなら、zip 全体を断り何も変えない
/// （設定・DB（プレイリスト・お気に入り・フォルダ・手で直した印）・立ち絵・一時の場所・背景）
#[test]
fn a_bad_avatar_rejects_the_whole_zip() {
    let (_a, ids, good) = export_a("bad-a");
    let (p0, s0, p1) = (format!("avatars/{}/playing.png", ids[0]), format!("avatars/{}/stopped.gif", ids[0]), format!("avatars/{}/playing.png", ids[1]));
    let mut half = still([1, 1, 1]);
    half.truncate(half.len() / 2);
    let mut pe = b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff".to_vec();
    pe.resize(256, 0);
    let mut huge = png(&shape(1, 1, [0, 0, 0], false));
    huge[16..20].copy_from_slice(&65_535u32.to_be_bytes());
    huge[20..24].copy_from_slice(&65_535u32.to_be_bytes());
    let c = crate::settings::test_crc32(&huge[12..29]);
    huge[29..33].copy_from_slice(&c.to_be_bytes());
    // 31 体（どれも正しい小さな立ち絵）
    let many = {
        let mut v: Vec<zip::Entry> = good.iter().filter(|e| !e.name.starts_with("avatars/")).cloned().collect();
        let rows: Vec<serde_json::Value> = (0..31)
            .map(|i| {
                let id = format!("{:016x}", 0xabc000 + i);
                v.push(zip::Entry { name: format!("avatars/{id}/playing.png"), data: png(&shape(4, 4, [9, 9, 9], true)) });
                serde_json::json!({"id": id, "name": format!("A{i}"), "createdAt": i, "playing": "playing.png", "stopped": null})
            })
            .collect();
        v.push(zip::Entry { name: avatar_zip::INDEX_ENTRY.into(), data: serde_json::to_vec(&serde_json::json!({"version": 1, "avatars": rows})).unwrap() });
        v
    };
    let rename_id = |to: &'static str| {
        let from = ids[1].clone();
        move |mut es: Vec<zip::Entry>| {
            for e in es.iter_mut() {
                e.name = e.name.replace(&from, to);
            }
            with_index(es, |v| v["avatars"][1]["id"] = serde_json::json!(to))
        }
    };
    let cases: Vec<(&str, Vec<zip::Entry>)> = vec![
        ("broken-png", with_data(good.clone(), &p1, half)),
        ("executable", with_data(good.clone(), &p0, pe)),
        ("gif-as-png", with_data(good.clone(), &p0, gif_anim(&moving(8, 8, 2), 10))),
        ("png-as-gif", with_data(good.clone(), &s0, still([3, 3, 3]))),
        ("65535px", with_data(good.clone(), &p1, huge)),
        ("31-avatars", many),
        ("id-upper", rename_id("0123456789ABCDEF")(good.clone())),
        ("id-short", rename_id("0123456789abcde")(good.clone())),
        ("id-dots", rename_id("..")(good.clone())),
        ("id-dup", with_index(good.clone(), |v| {
            let first = v["avatars"][0]["id"].clone();
            v["avatars"][1]["id"] = first;
        })),
        ("name-rlo", with_index(good.clone(), |v| v["avatars"][0]["name"] = serde_json::json!("あお\u{202E}gnp"))),
        ("name-empty", with_index(good.clone(), |v| v["avatars"][0]["name"] = serde_json::json!("  "))),
        ("name-long", with_index(good.clone(), |v| v["avatars"][0]["name"] = serde_json::json!("あ".repeat(41)))),
        ("file-other", with_index(good.clone(), |v| v["avatars"][0]["playing"] = serde_json::json!("../playing.png"))),
        ("file-rev", with_index(good.clone(), |v| v["avatars"][0]["playing"] = serde_json::json!("playing-0123456789abcdef.png"))),
        ("file-upper", with_index(good.clone(), |v| v["avatars"][0]["playing"] = serde_json::json!("playing.PNG"))),
        ("file-slot", with_index(good.clone(), |v| v["avatars"][0]["playing"] = serde_json::json!("stopped.gif"))),
        ("file-missing", good.iter().filter(|e| e.name != s0).cloned().collect()),
        ("extra-file", {
            let mut v = good.clone();
            v.push(zip::Entry { name: format!("avatars/{}/derived/playing.png", ids[1]), data: still([5, 5, 5]) });
            v
        }),
        ("extra-folder", {
            let mut v = good.clone();
            v.push(zip::Entry { name: "avatars/0000000000000000/playing.png".into(), data: still([5, 5, 5]) });
            v
        }),
        ("index-version", with_index(good.clone(), |v| v["version"] = serde_json::json!(2))),
        ("index-broken", with_data(good.clone(), avatar_zip::INDEX_ENTRY, b"{\"version\":1,\"avatars\":[".to_vec())),
        ("index-type", with_index(good.clone(), |v| v["avatars"][0]["createdAt"] = serde_json::json!("now"))),
    ];
    for (name, entries) in cases {
        let (b, _) = pc_b(&format!("bad-{name}"));
        let before = snap(&b);
        let z = write_zip(&b.base, "x.zip", &entries);
        let e = import(&b.db, &z, &b.bg, &b.dirs).err().unwrap_or_else(|| panic!("{name}: imported"));
        assert_eq!(e.kind, ErrorKind::SettingsAvatarsInvalid, "{name}: {}", e.detail);
        println!("{name}: {}", e.detail);
        assert_eq!(snap(&b), before, "{name}: something changed");
    }
}

/// リンク：zip の中の立ち絵の画像がリンクの印を持つ・この PC の `avatars\` や `avatars-staging\` がリンク（ジャンクション）なら、
/// zip 全体を断り何も変えない（リンクの先も）。`avatars\` の中のリンクは、置き換えのときに辿らずに外す
#[test]
fn links_are_refused_or_not_followed() {
    let (_a, ids, good) = export_a("link-a");
    // zip の中の項目に Unix のシンボリックリンクの印（このアプリが書く zip には付かない）
    let target = format!("avatars/{}/playing.png", ids[1]);
    let zs: Vec<Z> = good
        .iter()
        .map(|e| {
            let mut z = Z::file(&e.name, &e.data);
            if e.name == target {
                z.made_by = (3 << 8) | 20;
                z.external_attr = 0o120777 << 16;
            }
            z
        })
        .collect();
    let (b, _) = pc_b("link-entry");
    let before = snap(&b);
    let p = b.base.join("link.zip");
    fs::write(&p, zip(&zs)).unwrap();
    let e = import(&b.db, &p, &b.bg, &b.dirs).unwrap_err();
    assert_eq!(e.kind, ErrorKind::UnsupportedFormat);
    assert!(e.detail.contains("link or special file") && e.detail.contains(&ids[1]), "{}", e.detail);
    assert_eq!(snap(&b), before);
    // 印の無い同じ zip は読める（作り方が正しいことの確かめ）
    let zs: Vec<Z> = good.iter().map(|e| Z::file(&e.name, &e.data)).collect();
    fs::write(&p, zip(&zs)).unwrap();
    assert!(import(&b.db, &p, &b.bg, &b.dirs).is_ok());

    // ジャンクション（管理者の権限は要らない）。作れなければ、その確かめだけ飛ばす
    let junction = |at: &Path, to: &Path| std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().map(|o| o.status.success()).unwrap_or(false);
    let z = write_zip(&b.base, "good.zip", &good);
    for which in ["avatars", "avatars-staging"] {
        let (c, _) = pc_b(&format!("link-{which}"));
        let outside = c.base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let at = if which == "avatars" { c.dirs.avatars.clone() } else { c.dirs.avatar_staging.clone() };
        if at.exists() {
            fs::rename(&at, c.base.join("moved-away")).unwrap();
        }
        if !junction(&at, &outside) {
            println!("junction not made: {which}");
            continue;
        }
        let before = snap(&c);
        let e = import(&c.db, &z, &c.bg, &c.dirs).unwrap_err();
        // v3.14.0 の直し：原因はこの PC の置き場所なので、zip の不備とは別の種別（別の文）で断る
        assert_eq!(e.kind, ErrorKind::SettingsAvatarsFolder, "{which}: {}", e.detail);
        assert!(e.detail.contains("link"), "{}", e.detail);
        assert_eq!(snap(&c), before, "{which}");
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
        let _ = fs::remove_dir(&at);
    }
    // avatars\ の中のリンク（立ち絵の形の名前のジャンクション）：置き換えで外れ、先の中身は残る
    let (d, _) = pc_b("link-inside");
    let outside = d.base.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let inner = d.dirs.avatars.join("abcdefabcdef0123");
    if junction(&inner, &outside) {
        import(&d.db, &z, &d.bg, &d.dirs).unwrap();
        assert!(fs::symlink_metadata(&inner).is_err(), "the junction is left");
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep", "the replace followed the link");
        assert_eq!(avatars::list(&d.dirs).len(), 2);
    } else {
        println!("junction not made: inside");
    }
}

/// 立ち絵を入れ替えたあとで DB に書けなかったら、入れ替えを戻す（前の立ち絵が残る。設定も書かない）
#[test]
fn failed_db_write_puts_the_avatars_back() {
    let (_a, _, good) = export_a("rollback-a");
    let (b, ids_b) = pc_b("rollback-b");
    let before_avatars = tree(&b.dirs.avatars);
    let before_app = db::settings::get(&b.db, "app").unwrap();
    // 手で直した印を書く段（プレイリストのあと・設定の前）で失敗させる
    b.db.writer().execute("DROP TABLE tag_manual_edits", []).unwrap();
    let e = import_entries(&b.db, &good, &b.bg, &b.dirs).err().expect("imported");
    assert_eq!(e.kind, ErrorKind::Database, "{}", e.detail);
    assert_eq!(tree(&b.dirs.avatars), before_avatars);
    assert!(tree(&b.dirs.avatar_staging).is_empty(), "{:?}", tree(&b.dirs.avatar_staging));
    assert_eq!(db::settings::get(&b.db, "app").unwrap(), before_app);
    let mut got: Vec<String> = avatars::list(&b.dirs).into_iter().map(|x| x.id).collect();
    got.sort();
    let mut want = ids_b.clone();
    want.sort();
    assert_eq!(got, want);
}

/// 手で直した印：書き出し → 読み込みで、この PC にある曲の印に OR で足す（消さない）。無い曲は数える。書き出しは知らないビットを落とす
#[test]
fn tag_edit_marks_round_trip() {
    let a = pc("marks-a");
    let t1 = track(&a.db, "C:/m/1.mp3");
    let t2 = track(&a.db, "C:/m/2.mp3");
    let t3 = track(&a.db, "D:/gone/3.mp3");
    track(&a.db, "C:/m/plain.mp3");
    mark(&a.db, t1, 1 | 2);
    mark(&a.db, t2, 64);
    mark(&a.db, t3, 4);
    // DB に知らないビットが入っていても（この版では書かないが）、zip には 7 項目の分だけ
    a.db.writer().execute("UPDATE tag_manual_edits SET fields = fields | 256 WHERE track_id = ?1", [t2]).unwrap();
    let (entries, r) = export_entries(&a.db, &AppSettings::default(), &a.bg, &a.dirs).unwrap();
    assert_eq!(r.tag_edits, 3);
    let j: serde_json::Value = serde_json::from_slice(&entries.iter().find(|e| e.name == TAG_EDITS).unwrap().data).unwrap();
    assert_eq!(
        j,
        serde_json::json!([{"path": "C:/m/1.mp3", "fields": 3}, {"path": "C:/m/2.mp3", "fields": 64}, {"path": "D:/gone/3.mp3", "fields": 4}])
    );
    let b = pc("marks-b");
    let b1 = track(&b.db, "C:/m/1.mp3");
    track(&b.db, "C:/m/2.mp3");
    track(&b.db, "C:/m/plain.mp3");
    mark(&b.db, b1, 8 | 1);
    let imp = import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    assert_eq!((imp.report.tag_edits, imp.report.tag_edits_missing), (2, 1));
    assert_eq!(marks(&b.db), BTreeMap::from([("C:/m/1.mp3".to_string(), 11), ("C:/m/2.mp3".to_string(), 64)]));
    // 印の無い曲は印の無いまま（3.4.0 までに保存した値と同じ扱い。行を作らない）
    let n: i64 = b.db.reader().query_row("SELECT COUNT(*) FROM tag_manual_edits", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 2);
    // 同じ zip をもう一度読んでも変わらない（OR）
    import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    assert_eq!(marks(&b.db), BTreeMap::from([("C:/m/1.mp3".to_string(), 11), ("C:/m/2.mp3".to_string(), 64)]));
    // ファイルの無い zip（3.13.1 まで）は印に触らない
    let old: Vec<zip::Entry> = entries.iter().filter(|e| e.name != TAG_EDITS).cloned().collect();
    let imp = import_entries(&b.db, &old, &b.bg, &b.dirs).unwrap();
    assert_eq!((imp.report.tag_edits, imp.report.tag_edits_missing), (0, 0));
    assert_eq!(marks(&b.db).len(), 2);
}

/// 手で直した印の JSON が壊れている・知らないビット・0・形の違う値なら、zip 全体を断り何も変えない（立ち絵も置き換えない）
#[test]
fn broken_tag_edits_reject_the_whole_zip() {
    let (_a, _, good) = export_a("badmarks-a");
    let cases: [(&str, &[u8]); 9] = [
        ("json", b"[{\"path\":"),
        ("bit-128", br#"[{"path":"C:/m/1.mp3","fields":128}]"#),
        ("bit-high", br#"[{"path":"C:/m/1.mp3","fields":257}]"#),
        ("zero", br#"[{"path":"C:/m/1.mp3","fields":0}]"#),
        ("negative", br#"[{"path":"C:/m/1.mp3","fields":-1}]"#),
        ("text", br#"[{"path":"C:/m/1.mp3","fields":"5"}]"#),
        ("float", br#"[{"path":"C:/m/1.mp3","fields":1.5}]"#),
        ("no-path", br#"[{"fields":1}]"#),
        ("object", br#"{"C:/m/1.mp3":1}"#),
    ];
    for (name, data) in cases {
        let (b, _) = pc_b(&format!("badmarks-{name}"));
        let before = snap(&b);
        let entries = with_data(good.clone(), TAG_EDITS, data.to_vec());
        let e = import_entries(&b.db, &entries, &b.bg, &b.dirs).err().unwrap_or_else(|| panic!("{name}: imported"));
        assert_eq!(e.kind, ErrorKind::UnsupportedFormat, "{name}");
        assert!(e.detail.contains(TAG_EDITS), "{name}: {}", e.detail);
        println!("{name}: {}", e.detail);
        assert_eq!(snap(&b), before, "{name}: something changed");
    }
}

/// 書き出した zip がこの版の読み込みの上限（96MB）を超えるなら、zip を書かずに断る（`settings_too_large`）。
/// 立ち絵の画像は1つ 15MB までなので、7 枚（105MB）で超える。超えない分は書けて、読み込める
#[test]
fn export_refuses_a_zip_this_version_cannot_read() {
    let a = pc("big");
    let mut ids = vec![];
    for i in 0..7 {
        ids.push(add(&a.dirs, &format!("大{i}"), (still([i as u8, 0, 0]), "png"), None));
    }
    // 画像を 15MB（上限いっぱい）に膨らませる：PNG の頭のまま後ろを埋める（読み込みの軽い確かめは頭と大きさだけを見る）
    for id in &ids {
        let path = avatars::load(&a.dirs, id).unwrap().character().playing.path;
        let mut data = fs::read(&path).unwrap();
        data.resize(crate::skins::images::MAX_IMAGE_BYTES as usize, 0);
        fs::write(&path, data).unwrap();
        assert!(avatars::load(&a.dirs, id).is_ok());
    }
    let dest = a.base.join("big.zip");
    let e = export(&a.db, &AppSettings::default(), &a.bg, &a.dirs, &dest).unwrap_err();
    assert_eq!(e.kind, ErrorKind::SettingsTooLarge, "{}", e.detail);
    assert!(!dest.exists(), "a zip was written");
    // 6 体（90MB）なら書けて、この版の読み込みで読める
    avatars::delete(&a.dirs, &ids[6]).unwrap();
    let r = export(&a.db, &AppSettings::default(), &a.bg, &a.dirs, &dest).unwrap();
    assert_eq!(r.avatars, 6);
    let len = fs::metadata(&dest).unwrap().len();
    assert!(len > 6 * crate::skins::images::MAX_IMAGE_BYTES && len <= zip::MAX_ZIP_BYTES, "{len}");
    let read = zip::read(&mut fs::File::open(&dest).unwrap(), &wanted).unwrap();
    assert_eq!(read.iter().filter(|e| e.name.ends_with("/playing.png")).count(), 6);
    // 読み込みでも大きさで断らない（画像の確かめで断るかは、膨らませた画像の形しだい。大きさの上限の文でないことだけを見る）
    let b = pc("big-b");
    if let Err(e) = import(&b.db, &dest, &b.bg, &b.dirs) {
        assert_ne!(e.kind, ErrorKind::UnsupportedFormat, "{}", e.detail);
    }
}

/// 書き出しの大きさの確かめは、書く zip のバイト数（`zip::written_size`）で、読み込みの上限と同じ境目で断る
#[test]
fn check_fits_uses_the_written_size() {
    let entries = vec![zip::Entry { name: "a.json".into(), data: vec![b'x'; 1000] }, zip::Entry { name: "avatars/x".into(), data: vec![1; 10] }];
    let mut buf = Vec::new();
    zip::write(&mut buf, &entries).unwrap();
    let size = buf.len() as u64;
    assert_eq!(zip::written_size(&entries), size);
    assert!(check_fits(&entries, size, 2).is_ok());
    assert_eq!(check_fits(&entries, size - 1, 2).unwrap_err().kind, ErrorKind::SettingsTooLarge);
    assert_eq!(check_fits(&entries, size, 1).unwrap_err().kind, ErrorKind::SettingsTooLarge);
    // 入れられる最大の数（30 体 × 2 枚＋目録＋ほかの項目）でも、項目の数の上限には遠い。ほかの項目の数は、背景・出力先まで入れた
    // 実際の書き出しで数える（項目を足したら、ここも増える）
    let (a, s, _) = pc_a("fits-count");
    db::settings::set(&a.db, crate::playback::outputs::OUTPUTS_KEY, &serde_json::json!({"version": 1, "slots": [null, null, null], "master": {"normal": 1.0, "detail": 1.0}, "remembered": []})).unwrap();
    let (entries, r) = export_entries(&a.db, &s, &a.bg, &a.dirs).unwrap();
    assert!(r.background && r.outputs);
    let others = entries.iter().filter(|e| !e.name.starts_with("avatars/")).count();
    // v3.15.0：歌詞・手で入れたアイコンの目録・スキンの目録の3つが増えた（11）。アイコンの画像は 43 枠まで、スキンは1つ1項目
    assert_eq!(others, 11, "{:?}", entries.iter().map(|e| &e.name).collect::<Vec<_>>());
    assert!(others + 1 + avatars::MAX_AVATARS * 2 + crate::skins::icons::all_slots().len() + 1000 <= zip::MAX_ENTRIES);
}

/// 3.13.1 までの版が 3.14.0 の zip を読むとき：取り出す名前（3.13.1 の `wanted`）は今までの名前だけで、立ち絵と印の項目は読み飛ばす。
/// 読み飛ばした残りは 3.13.1 の形のまま（manifest の版も 1）なので、立ち絵のほかは今までどおり読める
#[test]
fn a_3_13_1_reader_skips_the_new_entries() {
    let (a, _, _) = export_a("v3131-a");
    let z = a.base.join("new.zip");
    export(&a.db, &store::load(&a.db), &a.bg, &a.dirs, &z).unwrap();
    // 3.13.1 の settings::backup::wanted（そのままの写し）
    let wanted_3131 = |name: &str| {
        matches!(name, "manifest.json" | "settings.json" | "playlists.json" | "favorites.json" | "library.json" | "outputs.json")
            || name.starts_with("background/")
    };
    let got = zip::read(&mut fs::File::open(&z).unwrap(), &wanted_3131).unwrap();
    let mut names: Vec<&str> = got.iter().map(|e| e.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["background/bg-a.png", "favorites.json", "library.json", "manifest.json", "playlists.json", "settings.json"]);
    let m: serde_json::Value = serde_json::from_slice(&got.iter().find(|e| e.name == "manifest.json").unwrap().data).unwrap();
    assert_eq!(m["formatVersion"], 1);
    // 3.13.1 と同じく立ち絵の欄の無い中身として読むと、立ち絵に触らずに読める
    let (b, _) = pc_b("v3131-b");
    let before = tree(&b.dirs.avatars);
    let imp = import_entries(&b.db, &got, &b.bg, &b.dirs).unwrap();
    assert_eq!(imp.settings.theme, "light");
    assert!(!imp.report.avatars_replaced);
    drop(imp);
    assert_eq!(tree(&b.dirs.avatars), before);
    // 書き出した zip の中に、まだ数えていない新しい名前が無い（足したら上のテストも見直す。v3.15.0 の歌詞・スキン・アイコンは tests_v3_15 で見る）
    let all = zip::read(&mut fs::File::open(&z).unwrap(), &|_| true).unwrap();
    assert!(all.iter().all(|e| wanted_3131(&e.name)
        || e.name == TAG_EDITS
        || e.name.starts_with("avatars/")
        || e.name == LYRICS
        || e.name.starts_with("skins/")
        || e.name.starts_with("icons/")));
}

/// 手で走らせる補助：3.14.0 の zip（立ち絵2体・手で直した印・背景・プレイリスト入り）を書き出す。3.13.1 のソースで読めるかを確かめるため
/// （3.13.1 の `settings::backup::import` で読み、立ち絵のほかが入ることを見る。手順は README の「テスト」の表）。
/// 走らせ方：`PL_BACKUP_ZIP_OUT=<書く zip のパス> cargo test --lib settings::backup::tests_v3_14::write_zip_for_an_old_version -- --ignored --nocapture`
#[test]
#[ignore]
fn write_zip_for_an_old_version() {
    let Ok(out) = std::env::var("PL_BACKUP_ZIP_OUT") else {
        println!("PL_BACKUP_ZIP_OUT is not set");
        return;
    };
    let (a, _, _) = export_a("old-version");
    let r = export(&a.db, &store::load(&a.db), &a.bg, &a.dirs, Path::new(&out)).unwrap();
    println!("written: {out} (avatars {}, tag edits {}, playlists {})", r.avatars, r.tag_edits, r.playlists);
}

// ---------------- v3.14.0 の直し（検査 1 回目） ----------------

/// 指摘1：立ち絵の画像をほかのアプリが一瞬開いていても、名前の変えをやり直して読み込める。開いたままなら、この PC の側の理由
/// （`settings_avatars_folder`。zip の不備の文ではない）で断り、何も変えない
#[cfg(windows)]
#[test]
fn replace_retries_while_a_file_is_held() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_a, _, good) = export_a("held-a");
    let hold = |b: &Pc, id: &str| {
        let path = avatars::load(&b.dirs, id).unwrap().character().playing.path;
        // 共有なし（エクスプローラーやウイルス対策ソフトが掴んだ形。検査では共有 7 でもフォルダの名前は変えられなかった）
        fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
    };
    // 開いたまま：やり直しても変えられないので断る
    let (b, ids_b) = pc_b("held-b");
    let before = snap(&b);
    let f = hold(&b, &ids_b[0]);
    let t = std::time::Instant::now();
    let e = import_entries(&b.db, &good, &b.bg, &b.dirs).err().expect("imported while held");
    let waited = t.elapsed();
    drop(f);
    assert_eq!(e.kind, ErrorKind::SettingsAvatarsFolder, "{}", e.detail);
    assert!(e.detail.contains("in use"), "{}", e.detail);
    // やり直した分だけ待った（やり直しの数と間から）
    let floor = avatar_zip::RENAME_WAIT * (avatar_zip::RENAME_TRIES - 1);
    assert!(waited >= floor, "{waited:?} < {floor:?}");
    assert_eq!(snap(&b), before);
    // 途中で放す：やり直しのうちに変えられて、読み込める
    let (c, ids_c) = pc_b("held-c");
    let f = hold(&c, &ids_c[1]);
    let release = std::thread::spawn(move || {
        std::thread::sleep(avatar_zip::RENAME_WAIT * 2);
        drop(f);
    });
    let imp = import_entries(&c.db, &good, &c.bg, &c.dirs).unwrap_or_else(|e| panic!("{:?} {}", e.kind, e.detail));
    release.join().unwrap();
    assert!(imp.report.avatars_replaced && imp.report.avatars == 2);
    drop(imp);
    assert_eq!(avatars::list(&c.dirs).len(), 2);
    assert!(ids_c.iter().all(|id| !c.dirs.avatars.join(id).exists()));
}

/// 指摘2：この PC の置き場所の理由の文と、zip の不備の文は別（画面の文がずれない）
#[test]
fn folder_problems_have_their_own_text() {
    let ja = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/messages/ja.ts")).unwrap();
    let text = |code: &str| ja.lines().find(|l| l.starts_with(&format!("  {code}: \""))).unwrap_or_else(|| panic!("{code}")).to_string();
    let folder = text(serde_json::to_value(ErrorKind::SettingsAvatarsFolder).unwrap().as_str().unwrap());
    let invalid = text(serde_json::to_value(ErrorKind::SettingsAvatarsInvalid).unwrap().as_str().unwrap());
    assert!(folder.contains("この PC の立ち絵のフォルダ") && folder.contains("zip は読めます"), "{folder}");
    assert!(invalid.contains("zip の立ち絵に使えないもの") && !folder.contains("zip の立ち絵に使えないもの"));
    // 置き場所がフォルダでない（avatars という名前のファイル）も、この PC の側の理由
    let (b, _) = pc_b("not-a-folder");
    fs::rename(&b.dirs.avatars, b.base.join("away")).unwrap();
    fs::write(&b.dirs.avatars, b"x").unwrap();
    let (_a, _, good) = export_a("not-a-folder-a");
    let e = import_entries(&b.db, &good, &b.bg, &b.dirs).err().expect("imported");
    assert_eq!(e.kind, ErrorKind::SettingsAvatarsFolder, "{}", e.detail);
    assert_eq!(fs::read(&b.dirs.avatars).unwrap(), b"x");
}

/// 指摘3：手で直した印の数は曲で数える（同じパスの行が2つあっても1曲。無かった曲も同じ）
#[test]
fn tag_edit_counts_are_tracks_not_rows() {
    let b = pc("marks-dup");
    let t1 = track(&b.db, "C:/m/1.mp3");
    track(&b.db, "C:\\m\\2.mp3");
    mark(&b.db, t1, 8);
    let rows = serde_json::json!([
        {"path": "C:/m/1.mp3", "fields": 1},
        {"path": "C:/m/1.mp3", "fields": 2},
        {"path": "C:\\m\\2.mp3", "fields": 4},
        {"path": "D:/gone.mp3", "fields": 1},
        {"path": "D:/gone.mp3", "fields": 2},
        {"path": "c:/m/1.mp3", "fields": 64}
    ]);
    let entries = vec![
        zip::Entry { name: "manifest.json".into(), data: br#"{"app":"PL Player","formatVersion":1,"exportedAt":0}"#.to_vec() },
        zip::Entry { name: "settings.json".into(), data: b"{}".to_vec() },
        zip::Entry { name: TAG_EDITS.into(), data: serde_json::to_vec(&rows).unwrap() },
    ];
    let imp = import_entries(&b.db, &entries, &b.bg, &b.dirs).unwrap();
    // 印が付いたのは 1.mp3 と 2.mp3 の2曲。無かったのは D:/gone.mp3 と、大文字小文字の違う c:/m/1.mp3（パスは完全に同じものだけ。お気に入りと同じ）
    assert_eq!((imp.report.tag_edits, imp.report.tag_edits_missing), (2, 2));
    assert_eq!(marks(&b.db), BTreeMap::from([("C:/m/1.mp3".to_string(), 1 | 2 | 8), ("C:\\m\\2.mp3".to_string(), 4)]));
}

/// 指摘4：zip のフォルダの項目（中身が空で `/` で終わる名前。ほかの道具で作り直した zip）は読み飛ばす。中身があれば今までどおり断る
#[test]
fn folder_entries_in_the_zip_are_skipped() {
    let (_a, ids, good) = export_a("dirs-a");
    let with = |extra: Vec<zip::Entry>| {
        let mut v: Vec<zip::Entry> = extra;
        v.extend(good.iter().cloned());
        v
    };
    let folders = vec![
        zip::Entry { name: "avatars/".into(), data: vec![] },
        zip::Entry { name: format!("avatars/{}/", ids[0]), data: vec![] },
        zip::Entry { name: format!("avatars/{}/derived/", ids[0]), data: vec![] },
        zip::Entry { name: "avatars/0000000000000000/".into(), data: vec![] },
    ];
    let (b, _) = pc_b("dirs-b");
    let z = write_zip(&b.base, "dirs.zip", &with(folders));
    let (_, r, _) = import(&b.db, &z, &b.bg, &b.dirs).unwrap_or_else(|e| panic!("{:?} {}", e.kind, e.detail));
    assert!(r.avatars_replaced && r.avatars == 2);
    assert_eq!(avatars::list(&b.dirs).iter().map(|x| x.id.clone()).collect::<Vec<_>>(), ids);
    // フォルダの名前でも中身があれば断る（何も変えない）
    let (c, _) = pc_b("dirs-c");
    let before = snap(&c);
    let z = write_zip(&c.base, "dirs-data.zip", &with(vec![zip::Entry { name: format!("avatars/{}/", ids[0]), data: b"x".to_vec() }]));
    let e = import(&c.db, &z, &c.bg, &c.dirs).expect_err("imported");
    assert_eq!(e.kind, ErrorKind::SettingsAvatarsInvalid, "{}", e.detail);
    assert_eq!(snap(&c), before);
}

/// 指摘5：書き出しは、作る・消す・置き換えと同じ鍵を持つ（鍵を持たれている間は待つ）
#[test]
fn export_waits_for_the_avatar_files_lock() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (a, s, _) = pc_a("export-lock");
    let done = AtomicBool::new(false);
    std::thread::scope(|sc| {
        let held = avatars::files_lock();
        let h = sc.spawn(|| {
            let r = export_entries(&a.db, &s, &a.bg, &a.dirs).map(|(_, r)| r.avatars);
            done.store(true, Ordering::SeqCst);
            r
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!done.load(Ordering::SeqCst), "export did not wait for the lock");
        drop(held);
        assert_eq!(h.join().unwrap().unwrap(), 2);
    });
    assert!(done.load(Ordering::SeqCst));
}

/// 指摘6：使う立ち絵が使えないと分かって「スキンの立ち絵」に戻すのは、書く鍵の中で、まだその選択のままのときだけ
/// （読み込みが zip の選択を書いたあとに、古い選択を見た当て直しが走っても、zip の選択を上書きしない）
#[test]
fn stale_fallback_does_not_overwrite_the_imported_choice() {
    use crate::skins::runtime::fallback_avatar;
    let db = Db::open_memory("bk314_fallback").unwrap();
    let write = std::sync::Mutex::new(());
    let mut old = AppSettings::default();
    old.skin.set_avatar("avatar:0123456789abcdef");
    // 読み込みが書いた値（zip の立ち絵）
    let mut imported = old.clone();
    imported.skin.set_avatar("avatar:fedcba9876543210");
    store::save(&db, &imported).unwrap();
    let cur = std::sync::Mutex::new(imported.clone());
    // 古い選択（消えた立ち絵）を見て戻そうとしても、書かない
    let w = crate::commands::settings::write_locked(&db, &write, &cur, |s| Ok(fallback_avatar(s, &old.skin.avatar))).unwrap();
    assert!(w.after.is_none());
    assert_eq!(store::load(&db).skin.avatar, "avatar:fedcba9876543210");
    // まだその選択のままなら戻す（今までと同じ）
    let w = crate::commands::settings::write_locked(&db, &write, &cur, |s| Ok(fallback_avatar(s, "avatar:fedcba9876543210"))).unwrap();
    assert_eq!(w.after.unwrap().skin.avatar, "skin");
    assert_eq!(store::load(&db).skin.avatar, "skin");
    assert!(fallback_avatar(&store::load(&db), "skin").is_none());
    // 当て直し（refresh_character）がこの決まりで書き、書かなかったときは知らせない
    let rt = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skins/runtime.rs")).unwrap();
    let body = &rt[rt.find("fn refresh_character(").unwrap()..rt.find("pub(crate) fn fallback_avatar(").unwrap()];
    assert!(body.contains("update_and_emit(app, state, |s| Ok(fallback_avatar(s, &choice)))"), "{body}");
    assert!(body.contains("if notify && wrote {"));
    assert!(!body.contains("save_avatar(app, state, avatars::CHOICE_SKIN)"));
}

/// 指摘7：入れ替えの2回の名前の変えの間で落ちた形（`avatars\` が無く、前の立ち絵は `avatars-staging\replaced-…` だけ）でも、
/// 次の起動で前の立ち絵が戻る。起動の順番は本物と同じ関数を通す（lib.rs の setup が呼ぶ `prepare_data_dirs`（データの置き場所の用意。
/// `avatars\` を作る）→ DB → `start_avatars`（掃除と見本の立ち絵））。検査 2 回目の直し：前は `avatars\` を作ってから戻そうとしていたので、
/// 本物の起動では戻らず、掃除で前の立ち絵が消えていた。2回とも済んでから落ちた形（退けた前の立ち絵が残った）では、zip の立ち絵が残る
#[test]
fn an_interrupted_replace_is_recovered_at_start() {
    use crate::skins::avatars::backup::{recover_interrupted, tests::stop_between_renames_next};
    let (_a, ids_a, good) = export_a("crash-a");
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    let ids_of = |d: &Dirs| sorted(avatars::list(d).into_iter().map(|x| x.id).collect());
    // 見本の立ち絵を入れたことのある PC（ふだんの使う人の形）
    let marked = |db: &Db| db::settings::set(db, crate::skins::sample::MARK_KEY, &serde_json::json!({"kujira": "added", "penguin": "added"})).unwrap();
    // setup と同じ順で、同じ関数を呼ぶ（DB はテストの DB）
    let start = |p: &Pc| {
        crate::prepare_data_dirs(&crate::data_paths(&p.base.join("data"))).unwrap();
        let mut s = store::load(&p.db);
        crate::start_avatars(&p.db, &p.dirs, false, &mut s);
    };
    // 間で落ちた（本物の置き換えの道を、2回目の名前の変えの直前で止める）
    let (b, ids_b) = pc_b("crash-b");
    marked(&b.db);
    let before = tree(&b.dirs.avatars);
    stop_between_renames_next();
    assert!(import_entries(&b.db, &good, &b.bg, &b.dirs).is_err());
    assert!(fs::symlink_metadata(&b.dirs.avatars).is_err(), "avatars should be missing in the middle");
    let left: Vec<String> = fs::read_dir(&b.dirs.avatar_staging).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(left.iter().any(|n| n.starts_with("replaced-")) && left.iter().any(|n| n.starts_with("import-")), "{left:?}");
    start(&b);
    assert_eq!(tree(&b.dirs.avatars), before);
    assert!(!b.dirs.avatar_staging.exists());
    assert_eq!(ids_of(&b.dirs), sorted(ids_b.clone()));
    // 見本の印が無い PC でも、前の立ち絵は戻り、見本はその横に足される（前は見本だけが残り、前の立ち絵が消えた）
    let (c, ids_c) = pc_b("crash-c");
    stop_between_renames_next();
    assert!(import_entries(&c.db, &good, &c.bg, &c.dirs).is_err());
    start(&c);
    let got = ids_of(&c.dirs);
    assert_eq!(got.len(), ids_c.len() + 2, "{got:?}");
    assert!(ids_c.iter().all(|id| got.contains(id)), "{got:?}");
    // 掃除（clean_staging）だけでも戻す（呼ぶ側を1つ忘れても失わない）
    let (e, ids_e) = pc_b("crash-e");
    stop_between_renames_next();
    assert!(import_entries(&e.db, &good, &e.bg, &e.dirs).is_err());
    avatars::clean_staging(&e.dirs);
    assert_eq!(ids_of(&e.dirs), sorted(ids_e));
    // 2回とも済んでから落ちた（退けた前の立ち絵を消す前）：avatars\ は zip の立ち絵のまま、退けたものは掃除で消える
    let (d, _) = pc_b("crash-d");
    marked(&d.db);
    let imp = import_entries(&d.db, &good, &d.bg, &d.dirs).unwrap();
    std::mem::forget(imp);
    assert!(fs::read_dir(&d.dirs.avatar_staging).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("replaced-")));
    start(&d);
    assert_eq!(ids_of(&d.dirs), sorted(ids_a.clone()));
    assert!(!d.dirs.avatar_staging.exists());
    // 戻すものが無い（avatars\ も avatars-staging\ も無い）：何もしない
    let f = pc("crash-f");
    assert!(!recover_interrupted(&f.dirs));
    // 本物の setup がこの順で呼んでいること（データの置き場所の用意 → DB を開く → 立ち絵の用意）と、
    // 起動で avatars\ を作るのは prepare_data_dirs の中の、戻したあとだけであること
    let lib = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).unwrap();
    let setup = &lib[lib.find("fn setup(").unwrap()..lib.find("pub(crate) fn data_paths(").unwrap()];
    let at = |s: &str| setup.find(s).unwrap_or_else(|| panic!("{s} is not in setup"));
    assert!(at("prepare_data_dirs(&paths)?;") < at("db::Db::open(") && at("db::Db::open(") < at("start_avatars(&db,"));
    assert!(!setup.contains("create_dir_all") && !setup.contains("\"avatars\""), "setup makes folders outside prepare_data_dirs");
    let prep = &lib[lib.find("pub(crate) fn prepare_data_dirs(").unwrap()..lib.find("pub(crate) fn start_avatars(").unwrap()];
    assert!(prep.find("recover_interrupted(").unwrap() < prep.find("create_dir_all(").unwrap());
}

/// 7 の続き（検査 2 回目の B）：退けたものが2つ残っていたら、名前（退けた時刻）でいちばん新しいほうを戻す。更新時刻には頼らない
/// （前の退け残しを消しかけて更新時刻が進んだあとで、次の置き換えの間で落ちても、落ちる直前の立ち絵が戻る）
#[test]
fn the_newest_replaced_folder_is_chosen_by_name() {
    use crate::skins::avatars::backup::tests::stop_between_renames_next;
    let (_a, ids_a, good) = export_a("newest-a");
    let (b, _ids_b) = pc_b("newest-b");
    // 1回目：置き換えは済んだが、退けた前の立ち絵（B の2体）を消せずに残した
    std::mem::forget(import_entries(&b.db, &good, &b.bg, &b.dirs).unwrap());
    let replaced = |d: &Dirs| {
        let mut v: Vec<String> = fs::read_dir(&d.avatar_staging).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("replaced-")).collect();
        v.sort();
        v
    };
    let first = replaced(&b.dirs);
    assert_eq!(first.len(), 1);
    std::thread::sleep(std::time::Duration::from_millis(5));
    // 2回目：今の立ち絵（zip の2体）を退けたところで落ちた
    stop_between_renames_next();
    assert!(import_entries(&b.db, &good, &b.bg, &b.dirs).is_err());
    let both = replaced(&b.dirs);
    assert_eq!(both.len(), 2, "{both:?}");
    // 名前の順は退けた順（時刻を 20 桁で入れてある）
    assert_eq!(both[0], first[0]);
    // 古い退け残しの更新時刻を進める（消しかけたときと同じく、中が変わる）
    let old = b.dirs.avatar_staging.join(&first[0]);
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(old.join("touched.txt"), b"x").unwrap();
    assert!(fs::metadata(&old).unwrap().modified().unwrap() > fs::metadata(b.dirs.avatar_staging.join(&both[1])).unwrap().modified().unwrap());
    // 起動：落ちる直前の立ち絵（zip の2体）が戻る。古い退け残し（B の2体）は掃除で消える
    crate::prepare_data_dirs(&crate::data_paths(&b.base.join("data"))).unwrap();
    let mut got: Vec<String> = avatars::list(&b.dirs).into_iter().map(|x| x.id).collect();
    got.sort();
    let mut want = ids_a.clone();
    want.sort();
    assert_eq!(got, want);
    let mut s = store::load(&b.db);
    db::settings::set(&b.db, crate::skins::sample::MARK_KEY, &serde_json::json!({"kujira": "added", "penguin": "added"})).unwrap();
    crate::start_avatars(&b.db, &b.dirs, false, &mut s);
    assert!(!b.dirs.avatar_staging.exists());
    assert_eq!(avatars::list(&b.dirs).len(), 2);
}

/// 手で走らせる補助：入れ替えの2回の名前の変えの間で落ちた形のデータフォルダを作る（本物の exe を `PL_PLAYER_DATA_DIR` で起動して、
/// 前の立ち絵が戻るかを見るため。見本の立ち絵を入れたことのある DB・立ち絵2体を `avatars-staging\replaced-crash\` に退け、`avatars\` は無し）。
/// 走らせ方：`PL_CRASH_DATA_DIR=<まだ無いフォルダ> cargo test --lib settings::backup::tests_v3_14::seed_interrupted_replace -- --ignored --nocapture`
#[test]
#[ignore]
fn seed_interrupted_replace() {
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
    let one = add(&d, "前の立ち絵1", (still([200, 0, 0]), "png"), None);
    let two = add(&d, "前の立ち絵2", (still([0, 0, 200]), "png"), None);
    let mut s = AppSettings::default();
    s.skin.set_avatar(&format!("avatar:{one}"));
    store::save(&db, &s).unwrap();
    fs::create_dir_all(&d.avatar_staging).unwrap();
    fs::rename(&d.avatars, d.avatar_staging.join("replaced-crash")).unwrap();
    println!("seeded: {} (avatars {one}, {two} in avatars-staging/replaced-crash)", data.display());
}
