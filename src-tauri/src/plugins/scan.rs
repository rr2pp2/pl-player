//! 探す（プラグインの仕様 4章。4段目）。
//!
//! - いつ：画面の「探し直す」を押したときだけ（起動のたびには探さない）
//! - どこ：`C:\Program Files\Common Files\VST3` と、作者が足したフォルダ（8 個まで）。下の階層もたどる（深さ 8 まで）。
//!   同じフォルダは2回見ない。リンク（シンボリックリンク・ジャンクション）はたどらない
//! - 何を：名前が `.vst3` で終わるもの。束（フォルダ）は `Contents\x86_64-win\<名前>.vst3` を DLL とし、古い1ファイルの形は
//!   そのファイルが DLL。DLL の頭（PE）が x64 でなければ読まずに外す。`x86-win` しか無い束も外す（B23）
//! - 調べ方：`moduleinfo.json`（`Contents\Resources\` か、SDK 3.7.5〜3.7.7 の置き方の `Contents\`）があれば読み、DLL を読まない。
//!   無ければ探す役の子（`--pl-plugin-host` の枠 3）に DLL を読ませてクラスの一覧をもらう（`Request::Scan`）。
//!   残すのは種類が `Audio Module Class` で、サブカテゴリに `Fx` を含むもの（楽器は外す。A23）
//! - 探す役が落ちた・30 秒返事が無いときは、そのファイルを「読めなかった」として覚え、子を立て直して続きから探す（B24）
//!
//! moduleinfo.json は JSON5（SDK の書き手は最後の要素のあとにもカンマを書く）。CID は Windows では COM の並び
//! （`Data1`・`Data2`・`Data3` を数として書く。SDK の `VST3::UID::toString` の既定）なので、子が返す並び（`TUID` のメモリの
//! 並びのまま。3.13）に直してから一覧に入れる。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::limits::{CATALOG_MAX, FAILED_MAX, SCAN_DEPTH, SCAN_DIRS_MAX, SCAN_FILE_TIMEOUT, SCAN_READY_TIMEOUT, SCAN_SLOT};
use super::store::{CatalogDoc, CatalogEntry, FailedFile, ScanFailure};
use super::supervisor::{Child, ReqError, Supervisor};
use super::vst3_host::pe_machine;
use super::wire::{cid_ok, clean_name, ClassReport, FromChild, PluginStatus, Request};

/// moduleinfo.json の大きさの上限（これより大きければ読まずに DLL を読ませる）
const MODULEINFO_MAX_BYTES: u64 = 1 << 20;
const MACHINE_X64: u16 = 0x8664;

/// `.vst3` を集める（深さ `max_depth` まで。同じフォルダは2回見ない・リンクはたどらない）。束の中には入らない
pub fn walk(roots: &[PathBuf], max_depth: usize) -> Vec<PathBuf> {
    walk_with(roots, max_depth, SCAN_DIRS_MAX, &|| false, &mut |_| {}).map(|w| w.files).unwrap_or_default()
}

/// 歩いた結果
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Walked {
    pub files: Vec<PathBuf>,
    /// たどるフォルダの数の上限に当たって、途中までしか歩けなかった根（画面に出す。4段目の直し2回目）
    pub limited: Vec<PathBuf>,
}

/// 歩いている間の進み具合を知らせる間隔（たどったフォルダの数）
const WALK_PROGRESS_EVERY: usize = 50;

/// 歩く途中の決まり
struct WalkLimits<'a> {
    max_depth: usize,
    /// たどるフォルダの数の上限（根ごと。超えたら、その根はそこまでに見つけた分で終える）
    max_dirs: usize,
    /// 今の根でたどった数
    dirs: usize,
    /// 今の根で、上限のために開かなかったフォルダがあった（4段目のあとの直し：ちょうど上限で歩き終えた根は「途中まで」にしない）
    hit: bool,
    /// 全部の根でたどった数（進み具合）
    walked: usize,
    on_dir: &'a mut dyn FnMut(usize),
    /// やめる（フォルダを1つ開くごとに見る。4段目の直し：歩き終えるまで「やめる」が効かなかった）
    cancel: &'a dyn Fn() -> bool,
    cancelled: bool,
}

/// `walk` に、たどるフォルダの数の上限（根ごと）・やめる・進み具合（たどったフォルダの数。`WALK_PROGRESS_EVERY` ごと）を
/// 足したもの。やめたら None。上限は根ごとに数える（先の根が大きくても、後ろの根を歩く。4段目の直し2回目）
pub fn walk_with(roots: &[PathBuf], max_depth: usize, max_dirs: usize, cancel: &dyn Fn() -> bool, on_dir: &mut dyn FnMut(usize)) -> Option<Walked> {
    let mut w = Walked::default();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut seen_found: HashSet<String> = HashSet::new();
    let mut lim = WalkLimits { max_depth, max_dirs, dirs: 0, hit: false, walked: 0, on_dir, cancel, cancelled: false };
    for r in roots {
        lim.dirs = 0;
        lim.hit = false;
        walk_dir(r, 0, &mut lim, &mut seen_dirs, &mut seen_found, &mut w.files);
        if lim.cancelled {
            return None;
        }
        // 数が上限に届いただけでは「途中まで」にしない。上限のために開かなかったフォルダがあったときだけ（4段目のあとの直し）
        if lim.hit {
            tracing::warn!("plugin scan: stopped walking a folder after {} folders", lim.dirs);
            w.limited.push(r.clone());
        }
    }
    Some(w)
}

fn key_of(p: &Path) -> String {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase()
}

fn is_vst3_name(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("vst3"))
}

fn walk_dir(dir: &Path, depth: usize, lim: &mut WalkLimits, seen: &mut HashSet<String>, found: &mut HashSet<String>, out: &mut Vec<PathBuf>) {
    if lim.cancelled || lim.hit || depth > lim.max_depth || out.len() >= CATALOG_MAX * 4 {
        return;
    }
    if (lim.cancel)() {
        lim.cancelled = true;
        return;
    }
    // リンクはたどらない（根もリンクなら見ない）
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
        _ => return,
    }
    let key = key_of(dir);
    if seen.contains(&key) {
        return;
    }
    // 上限は、本当に開くはずのフォルダ（リンクでも、見たものでもない）が残っていたときだけ「当たった」とする。
    // 前は数が上限に届いた時点で当たったことにしていて、ちょうど上限で歩き終えた根も「途中まで」と出した（4段目のあとの直し）。
    // 当たったら、この根の残りは見ない（1つ開かなかった時点で「途中まで」は決まる）
    if lim.dirs >= lim.max_dirs {
        lim.hit = true;
        return;
    }
    seen.insert(key);
    lim.dirs += 1;
    lim.walked += 1;
    if lim.walked % WALK_PROGRESS_EVERY == 0 {
        (lim.on_dir)(lim.walked);
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let p = e.path();
        if is_vst3_name(&p) {
            if found.insert(key_of(&p)) {
                out.push(p);
            }
        } else if ft.is_dir() {
            walk_dir(&p, depth + 1, lim, seen, found, out);
            if lim.cancelled {
                return;
            }
        }
    }
}

/// 1つの `.vst3` の中身の見立て
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Candidate {
    /// 読める形。`moduleinfo` があれば DLL を読まない
    Module { dll: PathBuf, moduleinfo: Option<PathBuf> },
    /// 読まずに外す
    Skip(ScanFailure),
}

/// `.vst3` の場所から、DLL と moduleinfo.json を決める（PE も見る）
pub fn inspect(path: &Path) -> Candidate {
    let dll = if path.is_dir() {
        let Some(name) = path.file_name() else { return Candidate::Skip(ScanFailure::File) };
        let c = path.join("Contents");
        let dll = c.join("x86_64-win").join(name);
        if !dll.is_file() {
            return Candidate::Skip(if c.join("x86-win").is_dir() { ScanFailure::NotX64 } else { ScanFailure::File });
        }
        dll
    } else {
        path.to_path_buf()
    };
    match pe_machine(&dll) {
        None => return Candidate::Skip(ScanFailure::File),
        Some(m) if m != MACHINE_X64 => return Candidate::Skip(ScanFailure::NotX64),
        Some(_) => {}
    }
    let moduleinfo = if path.is_dir() {
        let c = path.join("Contents");
        [c.join("Resources").join("moduleinfo.json"), c.join("moduleinfo.json")].into_iter().find(|p| p.is_file())
    } else {
        None
    };
    Candidate::Module { dll, moduleinfo }
}

/// JSON5 の書き方のうち、SDK の書き手が使うもの（最後の要素のあとのカンマ）と、注釈（`//`・`/* */`）を外して JSON にする
pub fn relax_json5(text: &str) -> String {
    let b: Vec<char> = text.trim_start_matches('\u{feff}').chars().collect();
    let mut out = String::with_capacity(b.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '/' if b.get(i + 1) == Some(&'/') => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '/' if b.get(i + 1) == Some(&'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            ',' => {
                // 次の空白でない文字が閉じかっこなら、このカンマは捨てる
                let mut j = i + 1;
                while j < b.len() && b[j].is_whitespace() {
                    j += 1;
                }
                if !matches!(b.get(j), Some('}') | Some(']')) {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// COM の並びの CID（moduleinfo.json）を、`TUID` のメモリの並びの16進にする（3.13・4章）
pub fn cid_from_com(s: &str) -> Option<String> {
    if !cid_ok(s) {
        return None;
    }
    let h = s.to_ascii_uppercase();
    let bytes: Vec<&str> = (0..16).map(|i| &h[2 * i..2 * i + 2]).collect();
    let order = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    Some(order.iter().map(|&i| bytes[i]).collect())
}

/// moduleinfo.json を読む（種類が `Audio Module Class` のクラスだけ。CID はメモリの並びに直す）。読めなければ None
pub fn parse_moduleinfo(text: &str) -> Option<Vec<ClassReport>> {
    let v: serde_json::Value = serde_json::from_str(&relax_json5(text)).ok()?;
    let factory_vendor = v.get("Factory Info").and_then(|f| f.get("Vendor")).and_then(|x| x.as_str()).unwrap_or("");
    let classes = v.get("Classes")?.as_array()?;
    let mut out = vec![];
    for c in classes.iter().take(super::wire::SCAN_CLASSES_MAX) {
        if c.get("Category").and_then(|x| x.as_str()) != Some("Audio Module Class") {
            continue;
        }
        let Some(cid) = c.get("CID").and_then(|x| x.as_str()).and_then(cid_from_com) else { continue };
        let s = |k: &str| c.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut vendor = s("Vendor");
        if vendor.is_empty() {
            vendor = factory_vendor.to_string();
        }
        let sub = c
            .get("Sub Categories")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).flat_map(|x| x.split('|')).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).take(16).collect())
            .unwrap_or_default();
        out.push(ClassReport { cid, name: s("Name"), vendor, version: s("Version"), sub_categories: sub });
    }
    Some(out)
}

/// サブカテゴリに Fx を含むか（楽器 `Instrument` だけのものは外す。A23）
pub fn is_fx(sub: &[String]) -> bool {
    sub.iter().any(|s| s.eq_ignore_ascii_case("Fx"))
}

/// 種類：サブカテゴリから Fx を除いた最初の1つ（2.3）
pub fn kind_of(sub: &[String]) -> String {
    sub.iter().find(|s| !s.eq_ignore_ascii_case("Fx")).cloned().unwrap_or_default()
}

/// クラスの一覧から、一覧に入れるもの（Fx だけ）
pub fn entries_from(path: &Path, classes: &[ClassReport]) -> Vec<CatalogEntry> {
    classes
        .iter()
        .filter(|c| is_fx(&c.sub_categories) && cid_ok(&c.cid))
        .map(|c| CatalogEntry {
            cid: c.cid.to_ascii_uppercase(),
            path: path.to_string_lossy().into_owned(),
            name: clean_name(&c.name),
            vendor: clean_name(&c.vendor),
            version: clean_name(&c.version),
            kind: clean_name(&kind_of(&c.sub_categories)),
        })
        .collect()
}

/// DLL を読んでクラスの一覧をもらう役（本物は探す役の子。テストは偽物）
pub trait Loader {
    fn load(&mut self, path: &Path) -> Result<Vec<ClassReport>, ScanFailure>;
}

/// 探した進み具合（画面へ送る）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// 見た `.vst3` の数（今見ているものを含む）
    pub done: usize,
    pub total: usize,
    pub found: usize,
    pub failed: usize,
    /// たどったフォルダの数（`.vst3` を集めている間。`total` が 0 の間は、これを出す。4段目の直し2回目）
    pub walked: usize,
}

/// 探す。`roots` の下の `.vst3` を順に見て、一覧を作る。`cancel` が真を返したら（フォルダを歩いている間も）、途中の結果は
/// 捨てて None を返す（呼ぶ側は前の一覧をそのまま使う。4章）
pub fn run(roots: &[PathBuf], loader: &mut dyn Loader, progress: &mut dyn FnMut(Progress), cancel: &dyn Fn() -> bool, now_ms: i64) -> Option<CatalogDoc> {
    run_in(roots, SCAN_DIRS_MAX, loader, progress, cancel, now_ms)
}

/// `run` の中身（たどるフォルダの数の上限を渡せる。テストで小さくする）
fn run_in(roots: &[PathBuf], max_dirs: usize, loader: &mut dyn Loader, progress: &mut dyn FnMut(Progress), cancel: &dyn Fn() -> bool, now_ms: i64) -> Option<CatalogDoc> {
    let w = walk_with(roots, SCAN_DEPTH, max_dirs, cancel, &mut |walked| progress(Progress { walked, ..Default::default() }))?;
    let files = w.files;
    let mut doc = CatalogDoc { scanned_at: now_ms, ..Default::default() };
    doc.limited = w.limited.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let mut seen = HashSet::new();
    let total = files.len();
    for (n, f) in files.iter().enumerate() {
        if cancel() {
            return None;
        }
        progress(Progress { done: n + 1, total, found: doc.entries.len(), failed: doc.failed.len(), walked: 0 });
        let classes = match inspect(f) {
            Candidate::Skip(why) => Err(why),
            Candidate::Module { moduleinfo: Some(mi), dll } => {
                let text = std::fs::metadata(&mi)
                    .ok()
                    .filter(|m| m.len() <= MODULEINFO_MAX_BYTES)
                    .and_then(|_| std::fs::read_to_string(&mi).ok());
                match text.as_deref().and_then(parse_moduleinfo) {
                    Some(c) => Ok(c),
                    // 読めない moduleinfo.json は、DLL を読ませて確かめる
                    None => {
                        let _ = dll;
                        loader.load(f)
                    }
                }
            }
            Candidate::Module { moduleinfo: None, .. } => loader.load(f),
        };
        match classes {
            Ok(c) => {
                for e in entries_from(f, &c) {
                    if doc.entries.len() < CATALOG_MAX && seen.insert((e.cid.clone(), e.path.to_lowercase())) {
                        doc.entries.push(e);
                    }
                }
            }
            Err(reason) => {
                if doc.failed.len() < FAILED_MAX {
                    doc.failed.push(FailedFile { path: f.to_string_lossy().into_owned(), reason });
                }
            }
        }
    }
    progress(Progress { done: total, total, found: doc.entries.len(), failed: doc.failed.len(), walked: 0 });
    doc.entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
    Some(doc)
}

/// 本物の読み役：探す役の子（枠 3）に読ませる。子が落ちた・時間切れなら、そのファイルを「読めなかった」とし、
/// 次のファイルの前に子を立て直す（B24）。子の用意に3回続けて失敗したら、残りは全部「読めなかった」
pub struct ChildLoader {
    sup: Supervisor,
    child: Option<Child>,
    ready_failures: u32,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ChildLoader {
    pub fn new(sup: Supervisor, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self { sup, child: None, ready_failures: 0, cancel }
    }

    fn ensure(&mut self) -> Option<&Child> {
        if self.child.as_ref().is_some_and(|c| c.is_stopped()) {
            self.child = None;
        }
        if self.child.is_none() {
            if self.ready_failures >= 3 {
                return None;
            }
            let c = match self.sup.spawn(SCAN_SLOT, 48_000) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("plugin scan: the scan host could not start: {e}");
                    self.ready_failures += 1;
                    return None;
                }
            };
            let end = Instant::now() + SCAN_READY_TIMEOUT;
            while !c.is_ready() {
                if c.is_stopped() || Instant::now() >= end || self.cancel.load(std::sync::atomic::Ordering::Acquire) {
                    self.ready_failures += 1;
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.ready_failures = 0;
            self.child = Some(c);
        }
        self.child.as_ref()
    }
}

impl Loader for ChildLoader {
    fn load(&mut self, path: &Path) -> Result<Vec<ClassReport>, ScanFailure> {
        let Some(c) = self.ensure() else { return Err(ScanFailure::Crashed) };
        let rx = c.request(Request::Scan { path: path.to_string_lossy().into_owned() });
        // 頼みの上限は 30 秒（`Request::Scan` は `REPLY_TIMEOUT` の 10 秒ではなく、ここで待つ。子は止めて立て直す）
        let r = rx.recv_timeout(SCAN_FILE_TIMEOUT);
        match r {
            Ok(Ok(FromChild::Classes { status: None, classes, .. })) => Ok(classes),
            Ok(Ok(FromChild::Classes { status: Some(st), .. })) => Err(ScanFailure::from_status(st)),
            Ok(Ok(_)) | Ok(Err(ReqError::Failed(_))) | Ok(Err(ReqError::LatencyTooLarge(_))) => Err(ScanFailure::File),
            Ok(Err(ReqError::Stopped)) => {
                self.child = None;
                Err(ScanFailure::Crashed)
            }
            Ok(Err(ReqError::Timeout)) | Err(_) => {
                // 固まった：止めて（落とすと TerminateProcess）次のファイルで立て直す
                self.child = None;
                Err(ScanFailure::Timeout)
            }
        }
    }
}

impl Drop for ChildLoader {
    fn drop(&mut self) {
        if let Some(c) = self.child.take() {
            let _ = c.stop();
        }
    }
}

/// 探す場所の一覧（決まった場所と、作者が足したフォルダ）
pub fn roots(folders: &[String]) -> Vec<PathBuf> {
    let mut v = vec![PathBuf::from(super::limits::DEFAULT_FOLDER)];
    v.extend(folders.iter().map(PathBuf::from));
    v
}

/// PluginStatus から探すときの理由へ（子が読んだ結果）
pub fn failure_of(s: PluginStatus) -> ScanFailure {
    ScanFailure::from_status(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = crate::test_tmp().join(format!("plp-scan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// PE の頭だけの偽の DLL（機械の種類を指定）
    fn fake_dll(path: &Path, machine: u16) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut b = vec![0u8; 0x80 + 6];
        b[0] = b'M';
        b[1] = b'Z';
        b[60] = 0x80;
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        std::fs::write(path, b).unwrap();
    }

    fn bundle(root: &Path, name: &str, arch: &str, machine: u16) -> PathBuf {
        let b = root.join(format!("{name}.vst3"));
        fake_dll(&b.join("Contents").join(arch).join(format!("{name}.vst3")), machine);
        b
    }

    const MI: &str = r#"{
  "Name": "fx",
  "Factory Info": { "Vendor": "Factory Vendor", },
  // 注釈
  "Classes": [
    { "CID": "BD58B550F9E5634E9D2EFF39EA0927B1", "Category": "Audio Module Class", "Name": "Echo, \"Big\"", "Vendor": "", "Version": "1.0", "Sub Categories": ["Fx", "Delay",], },
    { "CID": "00000000000000000000000000000001", "Category": "Audio Module Class", "Name": "Synth", "Sub Categories": ["Instrument"], },
    { "CID": "00000000000000000000000000000002", "Category": "Component Controller Class", "Name": "Ctl", },
  ],
}"#;

    struct FakeLoader {
        /// 読んだファイルの名前
        calls: Vec<String>,
        /// この名前のファイルで落ちる
        crash_on: Option<String>,
    }

    impl Loader for FakeLoader {
        fn load(&mut self, path: &Path) -> Result<Vec<ClassReport>, ScanFailure> {
            let n = path.file_name().unwrap().to_string_lossy().into_owned();
            self.calls.push(n.clone());
            if self.crash_on.as_deref() == Some(n.as_str()) {
                return Err(ScanFailure::Crashed);
            }
            Ok(vec![ClassReport { cid: format!("{:0>32}", self.calls.len()), name: n, vendor: "V".into(), version: "1".into(), sub_categories: vec!["Fx".into(), "EQ".into()] }])
        }
    }

    /// moduleinfo.json：JSON5 の最後のカンマと注釈を読める・COM の並びの CID をメモリの並びに直す・Audio Module Class だけ・
    /// 作り手が空なら工場の作り手
    #[test]
    fn moduleinfo_is_read_as_json5_with_com_cids() {
        let c = parse_moduleinfo(MI).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].cid, "50B558BDE5F94E639D2EFF39EA0927B1");
        assert_eq!(c[0].name, "Echo, \"Big\"");
        assert_eq!(c[0].vendor, "Factory Vendor");
        assert!(is_fx(&c[0].sub_categories) && !is_fx(&c[1].sub_categories));
        assert_eq!(kind_of(&c[0].sub_categories), "Delay");
        assert_eq!(cid_from_com("bd58b550f9e5634e9d2eff39ea0927b1").as_deref(), Some("50B558BDE5F94E639D2EFF39EA0927B1"));
        assert!(parse_moduleinfo("{ broken").is_none());
        // 文字列の中のカンマと // はそのまま
        assert_eq!(relax_json5(r#"{"a": "x, }", "b": "//y",}"#), r#"{"a": "x, }", "b": "//y"}"#);
    }

    /// 偽のフォルダ：束（新旧の moduleinfo の置き場所・無いもの）・1ファイルの形・Fx 以外・x86 の PE・x86-win だけの束・
    /// PE でないファイル・深さ・同じフォルダ（根を2回）で一覧が合う。moduleinfo のあるものは DLL を読ませない
    #[test]
    fn a_fake_tree_gives_the_expected_catalog() {
        let root = tmp("tree");
        let new_mi = bundle(&root, "NewInfo", "x86_64-win", MACHINE_X64);
        std::fs::create_dir_all(new_mi.join("Contents").join("Resources")).unwrap();
        std::fs::write(new_mi.join("Contents").join("Resources").join("moduleinfo.json"), MI).unwrap();
        let old_mi = bundle(&root.join("Vendor"), "OldInfo", "x86_64-win", MACHINE_X64);
        std::fs::write(old_mi.join("Contents").join("moduleinfo.json"), MI.replace("BD58B550", "BD58B551")).unwrap();
        bundle(&root, "NoInfo", "x86_64-win", MACHINE_X64);
        bundle(&root, "Only32", "x86-win", 0x014c);
        fake_dll(&root.join("Single.vst3"), MACHINE_X64);
        fake_dll(&root.join("Single32.vst3"), 0x014c);
        std::fs::write(root.join("NotPe.vst3"), b"hello").unwrap();
        // 深さ 9 の所は見ない
        let mut deep = root.clone();
        for n in 0..9 {
            deep = deep.join(format!("d{n}"));
        }
        fake_dll(&deep.join("Deep.vst3"), MACHINE_X64);
        let mut loader = FakeLoader { calls: vec![], crash_on: None };
        let mut last = Progress::default();
        let doc = run(&[root.clone(), root.clone()], &mut loader, &mut |p| last = p, &|| false, 42).unwrap();
        loader.calls.sort();
        assert_eq!(loader.calls, vec!["NoInfo.vst3", "Single.vst3"], "moduleinfo のあるものは読ませない");
        let mut names: Vec<&str> = doc.entries.iter().map(|e| e.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["Echo, \"Big\"", "Echo, \"Big\"", "NoInfo.vst3", "Single.vst3"]);
        let mut failed: Vec<(String, ScanFailure)> =
            doc.failed.iter().map(|f| (Path::new(&f.path).file_name().unwrap().to_string_lossy().into_owned(), f.reason)).collect();
        failed.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            failed,
            vec![("NotPe.vst3".into(), ScanFailure::File), ("Only32.vst3".into(), ScanFailure::NotX64), ("Single32.vst3".into(), ScanFailure::NotX64)]
        );
        assert_eq!(doc.scanned_at, 42);
        assert_eq!((last.done, last.total, last.found, last.failed), (7, 7, 4, 3));
        assert!(doc.entries.iter().all(|e| e.kind == "Delay" || e.kind == "EQ"));
    }

    /// 読む途中で落ちたファイルを「読めなかった」として覚え、続きから探す（B24）。やめると結果は残さない
    #[test]
    fn a_crash_is_remembered_and_the_scan_goes_on() {
        let root = tmp("crash");
        for n in ["A", "B", "C"] {
            fake_dll(&root.join(format!("{n}.vst3")), MACHINE_X64);
        }
        let mut loader = FakeLoader { calls: vec![], crash_on: Some("B.vst3".into()) };
        let doc = run(&[root.clone()], &mut loader, &mut |_| {}, &|| false, 0).unwrap();
        assert_eq!(loader.calls, vec!["A.vst3", "B.vst3", "C.vst3"]);
        assert_eq!(doc.entries.len(), 2);
        assert_eq!(doc.failed.len(), 1);
        assert_eq!(doc.failed[0].reason, ScanFailure::Crashed);
        let mut l2 = FakeLoader { calls: vec![], crash_on: None };
        assert!(run(&[root], &mut l2, &mut |_| {}, &|| true, 0).is_none());
        assert!(l2.calls.is_empty());
    }

    /// 4段目の直し（検査1回目の3）：フォルダを歩いている間も「やめる」が効く（フォルダを1つ開くごとに見る）。
    /// たどるフォルダの数に上限があり、超えたらそこまでに見つけた分で終える
    #[test]
    fn walking_stops_on_cancel_and_at_the_folder_limit() {
        let root = tmp("walk");
        for n in 0..6 {
            fake_dll(&root.join(format!("f{n}")).join(format!("P{n}.vst3")), MACHINE_X64);
        }
        // 3つ目のフォルダを開く前にやめる：歩き終えずに None（探す役は DLL を1つも読まない）
        let seen = std::cell::Cell::new(0);
        let cancel = || {
            seen.set(seen.get() + 1);
            seen.get() > 3
        };
        assert!(walk_with(&[root.clone()], SCAN_DEPTH, SCAN_DIRS_MAX, &cancel, &mut |_| {}).is_none());
        assert_eq!(seen.get(), 4, "やめたら、その先のフォルダは開かない");
        let seen = std::cell::Cell::new(0);
        let mut loader = FakeLoader { calls: vec![], crash_on: None };
        let cancel = || {
            seen.set(seen.get() + 1);
            seen.get() > 2
        };
        assert!(run(&[root.clone()], &mut loader, &mut |_| {}, &cancel, 0).is_none());
        assert!(loader.calls.is_empty());
        // 上限：根と f0・f1 の3つまで（f2 から後ろは開かない）
        let got = walk_with(&[root.clone()], SCAN_DEPTH, 3, &|| false, &mut |_| {}).unwrap();
        let mut names: Vec<String> = got.files.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, vec!["P0.vst3", "P1.vst3"]);
        assert_eq!(got.limited, vec![root.clone()]);
        assert_eq!(walk(&[root], SCAN_DEPTH).len(), 6);
    }

    /// 上限は根ごとに数える：先の根が上限に当たっても、後ろの根は歩く。当たった根だけが一覧の `limited` に載る
    /// （4段目の直し2回目。前は全部の根で数え、後ろの根を黙って落としていた）
    #[test]
    fn the_folder_limit_counts_each_root_and_is_kept_in_the_catalog() {
        let base = tmp("perroot");
        let big = base.join("big");
        let small = base.join("small");
        for n in 0..6 {
            fake_dll(&big.join(format!("f{n}")).join(format!("B{n}.vst3")), MACHINE_X64);
        }
        fake_dll(&small.join("S.vst3"), MACHINE_X64);
        let got = walk_with(&[big.clone(), small.clone()], SCAN_DEPTH, 3, &|| false, &mut |_| {}).unwrap();
        assert!(got.files.iter().any(|p| p.ends_with("S.vst3")), "後ろの根も歩く: {:?}", got.files);
        assert_eq!(got.limited, vec![big.clone()], "上限に当たったのは先の根だけ");
        // 一覧（run の結果）にも残る。上限に当たらなければ空
        let mut loader = FakeLoader { calls: vec![], crash_on: None };
        let doc = run_in(&[big.clone(), small.clone()], 3, &mut loader, &mut |_| {}, &|| false, 0).unwrap();
        assert_eq!(doc.limited, vec![big.to_string_lossy().into_owned()]);
        assert!(doc.entries.iter().any(|e| e.path.ends_with("S.vst3")) || doc.failed.iter().any(|f| f.path.ends_with("S.vst3")), "{doc:?}");
        let doc = run(&[small.clone()], &mut loader, &mut |_| {}, &|| false, 0).unwrap();
        assert!(doc.limited.is_empty());
        let doc = CatalogDoc { limited: vec![big.to_string_lossy().into_owned(), "relative\\x".into()], ..Default::default() }.sanitize();
        assert_eq!(doc.limited, vec![big.to_string_lossy().into_owned()], "一覧を読むときは、フルパスでないものを落とす");
    }

    /// 4段目のあとの直し：ちょうど上限の数で歩き終えた根は「途中まで」にしない。上限のために開かなかったフォルダがあるときだけ `limited` に載る。
    /// 開かなかったものが、もう見たフォルダ（重なった根）だけなら数えない
    #[test]
    fn a_root_that_ends_exactly_at_the_folder_limit_is_not_limited() {
        let root = tmp("exact");
        for n in 0..4 {
            fake_dll(&root.join(format!("f{n}")).join(format!("P{n}.vst3")), MACHINE_X64);
        }
        // フォルダは根と f0〜f3 の 5 個（束 .vst3 の中には入らない）
        let exact = walk_with(&[root.clone()], SCAN_DEPTH, 5, &|| false, &mut |_| {}).unwrap();
        assert_eq!(exact.files.len(), 4);
        assert!(exact.limited.is_empty(), "ending exactly at the limit is not limited: {:?}", exact.limited);
        // 1 個足りなければ「途中まで」（f3 を開かない）
        let short = walk_with(&[root.clone()], SCAN_DEPTH, 4, &|| false, &mut |_| {}).unwrap();
        assert_eq!(short.files.len(), 3);
        assert_eq!(short.limited, vec![root.clone()]);
        // 根の数え直し：後ろの根（f0。もう見た）がちょうど上限の根に重なっても、どちらも「途中まで」にならない
        let both = walk_with(&[root.clone(), root.join("f0")], SCAN_DEPTH, 5, &|| false, &mut |_| {}).unwrap();
        assert!(both.limited.is_empty(), "{:?}", both.limited);
        // 一覧（run の結果）でも同じ
        let mut loader = FakeLoader { calls: vec![], crash_on: None };
        assert!(run_in(&[root.clone()], 5, &mut loader, &mut |_| {}, &|| false, 0).unwrap().limited.is_empty());
        let mut loader = FakeLoader { calls: vec![], crash_on: None };
        assert_eq!(run_in(&[root.clone()], 4, &mut loader, &mut |_| {}, &|| false, 0).unwrap().limited, vec![root.to_string_lossy().into_owned()]);
    }

    /// 歩いている間も進み具合（たどったフォルダの数）を知らせる。`.vst3` を見始めたら walked は 0 で、done／total を出す
    /// （4段目の直し2回目。前は歩き終えるまで 0 / 0 のままだった）
    #[test]
    fn walking_reports_the_number_of_folders() {
        let root = tmp("walked");
        for n in 0..(WALK_PROGRESS_EVERY * 2 + 3) {
            std::fs::create_dir_all(root.join(format!("d{n}"))).unwrap();
        }
        fake_dll(&root.join("P.vst3"), MACHINE_X64);
        let mut seen = vec![];
        let mut loader = FakeLoader { calls: vec![], crash_on: None };
        run(&[root], &mut loader, &mut |p| seen.push(p), &|| false, 0).unwrap();
        let walking: Vec<usize> = seen.iter().filter(|p| p.total == 0).map(|p| p.walked).collect();
        assert_eq!(walking, vec![WALK_PROGRESS_EVERY, WALK_PROGRESS_EVERY * 2], "{seen:?}");
        assert!(seen.iter().filter(|p| p.total > 0).all(|p| p.walked == 0));
        assert_eq!(seen.last().map(|p| (p.done, p.total)), Some((1, 1)));
    }

    /// リンク（ジャンクション）はたどらない。作れない環境（権限）では確かめずに通す
    #[test]
    fn links_are_not_followed() {
        let root = tmp("link");
        let real = root.join("real");
        fake_dll(&real.join("R.vst3"), MACHINE_X64);
        let scan_root = root.join("scan");
        std::fs::create_dir_all(&scan_root).unwrap();
        let link = scan_root.join("jump");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !made {
            return;
        }
        assert!(walk(&[scan_root], SCAN_DEPTH).is_empty());
        let _ = std::fs::remove_dir(&link);
    }
}
