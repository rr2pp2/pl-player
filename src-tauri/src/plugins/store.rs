//! 並び・プリセット・見つかった一覧・状態の読み書き（プラグインの仕様 5章。4段目）。
//!
//! - 並び・外した出力の並びの覚え・探すフォルダ・断りを見た印：settings のキー `plugins`（`PluginsDoc`）
//! - プリセット：キー `plugin_presets`（`PresetsDoc`）。見つかった一覧：キー `plugin_catalog`（`CatalogDoc`）
//! - 各プラグインの状態：表 `plugin_states`（移行 7）。並びの1つかプリセットの1つだけが1行を指す（写すので共有しない。2.5・5.2）
//! - どれも書くのは Rust だけ。AppSettings には入れない（設定の zip にも入らない。5.1・5.5）
//! - 並びはデバイスの鍵（`playback::outputs::device_key`）ごと。外した出力の並びは 32 件まで覚える（5.2）
//!
//! ここは形と決まりと DB の読み書きだけ（子にも音声スレッドにも触らない）。

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::limits::{CATALOG_MAX, CHAIN_MAX, FAILED_MAX, FOLDERS_MAX, PRESETS_MAX, PRESET_NAME_MAX_CHARS, REMEMBER_CHAINS_MAX, STATE_MAX_BYTES};
use super::wire::{b64_decode, b64_encode, cid_ok, clean_name, PluginSpec, PluginStatus, StateBlob};
use crate::db::{self, Db};
use crate::error::{AppError, AppResult, ErrorKind};

pub const PLUGINS_KEY: &str = "plugins";
pub const PRESETS_KEY: &str = "plugin_presets";
pub const CATALOG_KEY: &str = "plugin_catalog";
/// 形の版。知らない新しい版は読むが、知っている欄だけを使う（5.5）
pub const DOC_VERSION: u32 = 1;
/// パスの長さの上限（字）
pub const PATH_MAX_CHARS: usize = 1024;

/// 並びの1つ（5.1）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainItem {
    pub cid: String,
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub strong_reset: bool,
    /// `plugin_states` の行（無ければプラグインの既定）
    #[serde(default)]
    pub state_id: Option<i64>,
    /// 子へ渡す札（保存しない。0 はまだ付けていない。司令塔が子へ送る前に付ける。`PluginSpec::uid`。4段目の直し）
    #[serde(skip)]
    pub uid: u64,
}

impl ChainItem {
    fn clean(mut self) -> Option<Self> {
        if !cid_ok(&self.cid) || !path_ok(&self.path) {
            return None;
        }
        self.cid = self.cid.to_ascii_uppercase();
        self.name = clean_name(&self.name);
        self.vendor = clean_name(&self.vendor);
        self.version = clean_name(&self.version);
        Some(self)
    }
}

/// 絶対パスで、長すぎず、制御文字を含まない
pub fn path_ok(p: &str) -> bool {
    !p.is_empty() && p.chars().count() <= PATH_MAX_CHARS && !p.chars().any(|c| c.is_control()) && Path::new(p).is_absolute()
}

/// キー `plugins` の中身（5.1）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsDoc {
    #[serde(default = "doc_version")]
    pub version: u32,
    #[serde(default)]
    pub notice_seen: bool,
    /// 作者が足した探すフォルダ（決まった場所は入れない）
    #[serde(default)]
    pub folders: Vec<String>,
    /// デバイスの鍵 → 並び
    #[serde(default)]
    pub chains: BTreeMap<String, Vec<ChainItem>>,
    /// 外した出力の並びの鍵（新しく外したものから）
    #[serde(default)]
    pub removed_order: Vec<String>,
}

fn doc_version() -> u32 {
    DOC_VERSION
}

impl Default for PluginsDoc {
    fn default() -> Self {
        Self { version: DOC_VERSION, notice_seen: false, folders: vec![], chains: BTreeMap::new(), removed_order: vec![] }
    }
}

impl PluginsDoc {
    /// DB から読んだ値を整える（読めない値は外す。断らない）
    pub fn sanitize(mut self) -> Self {
        self.version = DOC_VERSION;
        let mut seen = HashSet::new();
        self.folders.retain(|f| path_ok(f) && seen.insert(f.to_lowercase()));
        self.folders.truncate(FOLDERS_MAX);
        let chains = std::mem::take(&mut self.chains);
        for (k, v) in chains {
            if k.is_empty() || k.chars().count() > PATH_MAX_CHARS {
                continue;
            }
            let v: Vec<ChainItem> = v.into_iter().filter_map(ChainItem::clean).take(CHAIN_MAX).collect();
            if !v.is_empty() {
                self.chains.insert(k, v);
            }
        }
        let mut seen = HashSet::new();
        self.removed_order.retain(|k| seen.insert(k.clone()));
        self.removed_order.truncate(REMEMBER_CHAINS_MAX);
        // 同じ状態の行を2か所から指さない（壊れた値。2つ目から外す）
        let mut ids = HashSet::new();
        for v in self.chains.values_mut() {
            for it in v.iter_mut() {
                if let Some(id) = it.state_id {
                    if !ids.insert(id) {
                        it.state_id = None;
                    }
                }
            }
        }
        self
    }

    pub fn chain(&self, key: &str) -> &[ChainItem] {
        self.chains.get(key).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn chain_mut(&mut self, key: &str) -> &mut Vec<ChainItem> {
        self.chains.entry(key.to_string()).or_default()
    }

    /// 出力の枠のデバイスの鍵（`active`）に合わせて、外した出力の並びの覚えを整える（5.2）。
    /// 枠に無い鍵の並びは覚えに入れ（新しく外したものを先頭に）、枠に戻った鍵は覚えから出す。空の並びは消す。
    /// 32 件を超えた古い並びは消す。消した並びが指していた状態の行を返す（呼ぶ側が消す）
    pub fn reconcile(&mut self, active: &[String]) -> Vec<i64> {
        self.chains.retain(|_, v| !v.is_empty());
        self.removed_order.retain(|k| !active.contains(k) && self.chains.contains_key(k));
        let newly: Vec<String> =
            self.chains.keys().filter(|k| !active.contains(k) && !self.removed_order.contains(k)).cloned().collect();
        for k in newly.into_iter().rev() {
            self.removed_order.insert(0, k);
        }
        let mut gone = vec![];
        while self.removed_order.len() > REMEMBER_CHAINS_MAX {
            if let Some(k) = self.removed_order.pop() {
                if let Some(v) = self.chains.remove(&k) {
                    gone.extend(v.into_iter().filter_map(|i| i.state_id));
                }
            }
        }
        gone
    }

    /// 並びと覚えが指している状態の行
    pub fn state_ids(&self) -> HashSet<i64> {
        self.chains.values().flatten().filter_map(|i| i.state_id).collect()
    }
}

/// プリセット1つ（2.5）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub name: String,
    #[serde(default)]
    pub saved_at: i64,
    #[serde(default)]
    pub items: Vec<ChainItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetsDoc {
    #[serde(default = "doc_version")]
    pub version: u32,
    #[serde(default)]
    pub presets: Vec<Preset>,
}

impl Default for PresetsDoc {
    fn default() -> Self {
        Self { version: DOC_VERSION, presets: vec![] }
    }
}

/// プリセットの名前を確かめる（1〜64 字・前後の空白を外す・制御文字と向きを変える文字は外す）
pub fn preset_name(raw: &str) -> Option<String> {
    let n = clean_name(raw.trim());
    let n = n.trim().to_string();
    (!n.is_empty() && raw.trim().chars().count() <= PRESET_NAME_MAX_CHARS).then(|| n.chars().take(PRESET_NAME_MAX_CHARS).collect())
}

impl PresetsDoc {
    pub fn sanitize(mut self, taken: &mut HashSet<i64>) -> Self {
        self.version = DOC_VERSION;
        let mut names = HashSet::new();
        self.presets.retain_mut(|p| {
            let Some(n) = preset_name(&p.name) else { return false };
            p.name = n;
            p.items = std::mem::take(&mut p.items).into_iter().filter_map(ChainItem::clean).take(CHAIN_MAX).collect();
            for it in p.items.iter_mut() {
                if let Some(id) = it.state_id {
                    if !taken.insert(id) {
                        it.state_id = None;
                    }
                }
            }
            names.insert(p.name.to_lowercase())
        });
        self.presets.truncate(PRESETS_MAX);
        self
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        let n = name.to_lowercase();
        self.presets.iter().position(|p| p.name.to_lowercase() == n)
    }

    pub fn state_ids(&self) -> HashSet<i64> {
        self.presets.iter().flat_map(|p| p.items.iter()).filter_map(|i| i.state_id).collect()
    }
}

/// 見つかったプラグイン1つ（4章・2.3）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub cid: String,
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    /// 種類（サブカテゴリから Fx を除いた最初の1つ。例 EQ・Reverb。無ければ空）
    #[serde(default)]
    pub kind: String,
}

/// 探して読めなかった理由（4章。画面の文は 2.8 の「読み込めない理由」と同じものを使う）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanFailure {
    /// 64bit の VST3 ではない（x86 の DLL・`x86-win` しか無い束）
    NotX64,
    /// ファイルを開けない・束の中に DLL が無い・PE でない
    File,
    /// プラグインが読み込みを断った（`InitDll`・工場が無い など）
    Init,
    /// 読む途中で探す役の子が止まった
    Crashed,
    /// 時間内に読み込めなかった（30 秒。B2）
    Timeout,
}

impl ScanFailure {
    pub fn from_status(s: PluginStatus) -> Self {
        match s {
            PluginStatus::NotX64 => Self::NotX64,
            PluginStatus::Init => Self::Init,
            _ => Self::File,
        }
    }
}

/// 読めなかったファイル
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedFile {
    pub path: String,
    pub reason: ScanFailure,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogDoc {
    #[serde(default = "doc_version")]
    pub version: u32,
    /// 最後に探した時刻（ミリ秒。0 はまだ探していない）
    #[serde(default)]
    pub scanned_at: i64,
    #[serde(default)]
    pub entries: Vec<CatalogEntry>,
    #[serde(default)]
    pub failed: Vec<FailedFile>,
    /// たどるフォルダの数の上限に当たって、途中までしか探せなかった探す場所（4段目の直し2回目。画面に出す）
    #[serde(default)]
    pub limited: Vec<String>,
}

impl Default for CatalogDoc {
    fn default() -> Self {
        Self { version: DOC_VERSION, scanned_at: 0, entries: vec![], failed: vec![], limited: vec![] }
    }
}

impl CatalogDoc {
    pub fn sanitize(mut self) -> Self {
        self.version = DOC_VERSION;
        let mut seen = HashSet::new();
        self.entries.retain_mut(|e| {
            e.cid = e.cid.to_ascii_uppercase();
            e.name = clean_name(&e.name);
            e.vendor = clean_name(&e.vendor);
            e.version = clean_name(&e.version);
            e.kind = clean_name(&e.kind);
            cid_ok(&e.cid) && path_ok(&e.path) && seen.insert((e.cid.clone(), e.path.to_lowercase()))
        });
        self.entries.truncate(CATALOG_MAX);
        self.failed.retain(|f| path_ok(&f.path));
        self.failed.truncate(FAILED_MAX);
        self.limited.retain(|p| path_ok(p));
        self.limited.truncate(FOLDERS_MAX + 1);
        self
    }

    /// `cid` と `path` の組が一覧にあるか（`plugin_add` は一覧に無いものを断る。8章）
    pub fn find(&self, cid: &str, path: &str) -> Option<&CatalogEntry> {
        self.entries.iter().find(|e| e.cid.eq_ignore_ascii_case(cid) && e.path.eq_ignore_ascii_case(path))
    }

    /// 同じ CID で、`path` と違う場所にあるもの（5.4 の「新しい場所から読む」。A38）
    pub fn elsewhere(&self, cid: &str, path: &str) -> Option<&CatalogEntry> {
        self.entries.iter().find(|e| e.cid.eq_ignore_ascii_case(cid) && !e.path.eq_ignore_ascii_case(path))
    }
}

// ---------------- DB ----------------

/// 読んだ結果。無い（初めて）と、読めなかった（DB の読み込みの失敗・JSON でない・形が違う）を分ける（4段目の直し）。
/// 読めなかったときに空として扱うと、起動の掃除（`gc_states`）が状態の行を全部消し、次の保存が並びを空で上書きするため
fn read_json<T: for<'de> Deserialize<'de> + Default>(db: &Db, key: &str) -> Option<T> {
    let raw: rusqlite::Result<Option<String>> =
        db.reader().query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional();
    match raw {
        Ok(None) => Some(T::default()),
        Ok(Some(s)) => match serde_json::from_str::<T>(&s) {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!("plugins: the saved {key} could not be read ({e}); leaving it as it is");
                None
            }
        },
        Err(e) => {
            tracing::warn!("plugins: reading the saved {key} failed ({e}); leaving it as it is");
            None
        }
    }
}

fn load_json<T: for<'de> Deserialize<'de> + Default>(db: &Db, key: &str) -> T {
    read_json(db, key).unwrap_or_default()
}

fn save_json<T: Serialize>(db: &Db, key: &str, v: &T) -> AppResult<()> {
    db::settings::set(db, key, &serde_json::to_value(v)?)
}

pub fn load_doc(db: &Db) -> PluginsDoc {
    load_json::<PluginsDoc>(db, PLUGINS_KEY).sanitize()
}

pub fn save_doc(db: &Db, d: &PluginsDoc) -> AppResult<()> {
    save_json(db, PLUGINS_KEY, d)
}

/// プリセットを読む。並びが指している行は、プリセットからは指させない（`taken` に並びの行を入れて渡す）
pub fn load_presets(db: &Db, taken: &mut HashSet<i64>) -> PresetsDoc {
    load_json::<PresetsDoc>(db, PRESETS_KEY).sanitize(taken)
}

pub fn save_presets(db: &Db, d: &PresetsDoc) -> AppResult<()> {
    save_json(db, PRESETS_KEY, d)
}

pub fn load_catalog(db: &Db) -> CatalogDoc {
    load_json::<CatalogDoc>(db, CATALOG_KEY).sanitize()
}

pub fn save_catalog(db: &Db, d: &CatalogDoc) -> AppResult<()> {
    save_json(db, CATALOG_KEY, d)
}

/// 状態を読む（子へ渡す形。base64）。無い・壊れていれば None
pub fn state_get(db: &Db, id: i64) -> Option<StateBlob> {
    let conn = db.reader();
    let row: Option<(Vec<u8>, Option<Vec<u8>>)> = conn
        .query_row("SELECT component, controller FROM plugin_states WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .ok()
        .flatten();
    let (c, k) = row?;
    if c.len() + k.as_ref().map(|k| k.len()).unwrap_or(0) > STATE_MAX_BYTES {
        return None;
    }
    Some(StateBlob { component: b64_encode(&c), controller: k.map(|k| b64_encode(&k)) })
}

/// 状態を書く。`id` があればその行を書き換え（無くなっていれば新しく作る）、無ければ新しい行。書いた行を返す。
/// 形が違う・大きすぎる状態は書かない（3.14）
pub fn state_put(db: &Db, id: Option<i64>, blob: &StateBlob) -> AppResult<i64> {
    if !super::wire::blob_ok(blob) {
        return Err(AppError::new(ErrorKind::Other, "plugin state too large or malformed"));
    }
    let c = b64_decode(&blob.component).ok_or_else(|| AppError::other("plugin state is not base64"))?;
    let k = match &blob.controller {
        Some(s) => Some(b64_decode(s).ok_or_else(|| AppError::other("plugin state is not base64"))?),
        None => None,
    };
    if c.len() + k.as_ref().map(|k| k.len()).unwrap_or(0) > STATE_MAX_BYTES {
        return Err(AppError::new(ErrorKind::Other, "plugin state too large"));
    }
    let now = db::now_ms().to_string();
    let conn = db.writer();
    if let Some(id) = id {
        let n = conn.execute(
            "UPDATE plugin_states SET component = ?2, controller = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, c, k, now],
        )?;
        if n == 1 {
            return Ok(id);
        }
    }
    conn.execute("INSERT INTO plugin_states (component, controller, updated_at) VALUES (?1, ?2, ?3)", params![c, k, now])?;
    Ok(conn.last_insert_rowid())
}

/// 状態の行を写して新しい行にする（プリセットの保存・呼び出し・デバイスの差し替え。2.5・5.2）。無ければ None
pub fn state_copy(db: &Db, id: i64) -> AppResult<Option<i64>> {
    let conn = db.writer();
    let n = conn.execute(
        "INSERT INTO plugin_states (component, controller, updated_at) SELECT component, controller, ?2 FROM plugin_states WHERE id = ?1",
        params![id, db::now_ms().to_string()],
    )?;
    Ok((n == 1).then(|| conn.last_insert_rowid()))
}

/// 状態の行を消す
pub fn state_delete(db: &Db, ids: &[i64]) -> AppResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let conn = db.writer();
    for id in ids {
        conn.execute("DELETE FROM plugin_states WHERE id = ?1", [id])?;
    }
    Ok(())
}

/// 並びの写し：各プラグインの状態を新しい行に写した並び（行は別々。2.5・5.2）
pub fn copy_items(db: &Db, items: &[ChainItem]) -> AppResult<Vec<ChainItem>> {
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let mut n = it.clone();
        n.state_id = match it.state_id {
            Some(id) => state_copy(db, id)?,
            None => None,
        };
        // 札は写さない（写した先の並びで付け直す）
        n.uid = 0;
        out.push(n);
    }
    Ok(out)
}

/// どこからも指されていない状態の行を消す（起動のとき。5.1）。消した数を返す
pub fn gc_states(db: &Db, keep: &HashSet<i64>) -> AppResult<usize> {
    let ids: Vec<i64> = {
        let conn = db.reader();
        let mut s = conn.prepare("SELECT id FROM plugin_states")?;
        let v = s.query_map([], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        v
    };
    let gone: Vec<i64> = ids.into_iter().filter(|i| !keep.contains(i)).collect();
    state_delete(db, &gone)?;
    Ok(gone.len())
}

/// 子へ渡す並び（状態は DB から読む）
pub fn specs(db: &Db, items: &[ChainItem]) -> Vec<PluginSpec> {
    items.iter().map(|it| spec_of(db, it)).collect()
}

pub fn spec_of(db: &Db, it: &ChainItem) -> PluginSpec {
    PluginSpec {
        path: it.path.clone(),
        cid: it.cid.clone(),
        bypass: it.bypass,
        strong_reset: it.strong_reset,
        state: it.state_id.and_then(|id| state_get(db, id)),
        uid: it.uid,
    }
}

/// 起動のときに読んだもの。`doc_ok`・`presets_ok` が偽なら、保存してあった値を読めなかった（中身は空。書き戻さない）
pub struct LoadedAll {
    pub doc: PluginsDoc,
    pub presets: PresetsDoc,
    pub catalog: CatalogDoc,
    pub doc_ok: bool,
    pub presets_ok: bool,
}

/// 起動のとき：3つを読み、どこからも指されていない状態の行を消す（5.1）。
/// 並びかプリセットを読めなかったときは消さない（どの行が指されているか分からない。4段目の直し）
pub fn load_all(db: &Db) -> LoadedAll {
    let doc = read_json::<PluginsDoc>(db, PLUGINS_KEY).map(PluginsDoc::sanitize);
    let doc_ok = doc.is_some();
    let doc = doc.unwrap_or_default();
    let mut taken = doc.state_ids();
    let presets = read_json::<PresetsDoc>(db, PRESETS_KEY).map(|p| p.sanitize(&mut taken));
    let presets_ok = presets.is_some();
    let presets = presets.unwrap_or_default();
    let catalog = load_catalog(db);
    if doc_ok && presets_ok {
        match gc_states(db, &taken) {
            Ok(0) => {}
            Ok(n) => tracing::info!("plugins: removed {n} unused plugin state(s)"),
            Err(e) => tracing::warn!("plugins: cleaning plugin states failed: {e}"),
        }
    } else {
        tracing::warn!("plugins: the saved chains or presets could not be read; keeping every plugin state and not writing them back");
    }
    LoadedAll { doc, presets, catalog, doc_ok, presets_ok }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(cid_last: char, state_id: Option<i64>) -> ChainItem {
        ChainItem {
            cid: format!("{:0>32}", cid_last),
            path: r"C:\Program Files\Common Files\VST3\Test.vst3".into(),
            name: "Test".into(),
            vendor: "Vendor".into(),
            version: "1.0".into(),
            bypass: false,
            strong_reset: false,
            state_id,
            uid: 0,
        }
    }

    fn blob(bytes: &[u8]) -> StateBlob {
        StateBlob { component: b64_encode(bytes), controller: Some(b64_encode(b"ctl")) }
    }

    /// 並びはデバイスごと。外すと覚えに入り（新しいものから）、同じデバイスを足すと戻る。32 件を超えた古い並びは
    /// 状態の行ごと消える。空の並びは覚えない
    #[test]
    fn chains_follow_the_device_and_are_remembered_up_to_32() {
        let mut d = PluginsDoc::default();
        d.chain_mut("a").push(item('1', Some(1)));
        d.chain_mut("b").push(item('2', Some(2)));
        assert!(d.reconcile(&["a".into(), "b".into()]).is_empty());
        assert!(d.removed_order.is_empty());
        // b を外した
        assert!(d.reconcile(&["a".into()]).is_empty());
        assert_eq!(d.removed_order, vec!["b".to_string()]);
        assert_eq!(d.chain("b").len(), 1);
        // b を足し直すと戻る
        d.reconcile(&["a".into(), "b".into()]);
        assert!(d.removed_order.is_empty());
        assert_eq!(d.chain("b")[0].state_id, Some(2));
        // 33 個を順に外すと、いちばん古い並びと状態が消える
        let mut gone = vec![];
        for n in 0..33 {
            let k = format!("dev{n}");
            d.chain_mut(&k).push(item('3', Some(100 + n)));
            gone.extend(d.reconcile(&["a".into(), "b".into(), k.clone()]));
            gone.extend(d.reconcile(&["a".into(), "b".into()]));
        }
        assert_eq!(d.removed_order.len(), REMEMBER_CHAINS_MAX);
        assert_eq!(d.removed_order[0], "dev32");
        assert_eq!(gone, vec![100]);
        assert!(d.chain("dev0").is_empty());
        // 空の並びは覚えない
        d.chain_mut("empty");
        d.reconcile(&["a".into()]);
        assert!(!d.removed_order.contains(&"empty".to_string()));
        assert!(!d.chains.contains_key("empty"));
    }

    /// 読めない値は外す：CID の形・相対パス・9 つ目・同じ状態の行を2か所から指す・探すフォルダの数と形
    #[test]
    fn sanitize_drops_bad_values() {
        let mut d = PluginsDoc::default();
        let mut bad = item('1', Some(5));
        bad.cid = "XYZ".into();
        let mut rel = item('2', None);
        rel.path = r"Test.vst3".into();
        let v = d.chain_mut("a");
        v.push(bad);
        v.push(rel);
        for _ in 0..9 {
            v.push(item('3', None));
        }
        d.chain_mut("b").push(item('4', Some(7)));
        d.chain_mut("c").push(item('4', Some(7)));
        d.folders = (0..10).map(|n| format!(r"D:\vst{n}")).collect();
        d.folders.insert(0, "relative".into());
        d.folders.insert(0, r"D:\VST0".into());
        let d = d.sanitize();
        assert_eq!(d.chain("a").len(), CHAIN_MAX);
        let ids: Vec<Option<i64>> = ["b", "c"].iter().map(|k| d.chain(k)[0].state_id).collect();
        assert_eq!(ids.iter().filter(|x| x.is_some()).count(), 1, "同じ行を2か所から指さない");
        assert_eq!(d.folders.len(), FOLDERS_MAX);
        assert_eq!(d.folders[0], r"D:\VST0");
        assert!(!d.folders.iter().any(|f| f == r"D:\vst0"), "大文字小文字だけ違う同じフォルダ");
    }

    /// 移行 7：3.16.1（版 6）の DB から上げると表が足されるだけで、今のデータ（settings）は変わらない。
    /// `plugins` が無いので並びは空。上げたあとは状態の行を書いて読める
    #[test]
    fn migration_7_from_3_16_1_adds_the_table_only() {
        let conn = crate::db::test_conn_at_version("plugins_mig7", 6);
        conn.execute("INSERT INTO settings (key, value) VALUES ('outputs', '{\"version\":1}')", []).unwrap();
        // 名前付きのメモリの DB は、最後の接続を閉じると消える。`conn` はこのテストの終わりまで持つ
        let db = Db::open_memory("plugins_mig7").unwrap();
        let v: i64 = db.reader().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 7);
        let outputs: String = db.reader().query_row("SELECT value FROM settings WHERE key = 'outputs'", [], |r| r.get(0)).unwrap();
        assert_eq!(outputs, "{\"version\":1}");
        let LoadedAll { doc, presets, catalog, doc_ok, presets_ok } = load_all(&db);
        assert!(doc_ok && presets_ok, "無いのは読めなかったのではない");
        assert_eq!(doc, PluginsDoc::default());
        assert!(presets.presets.is_empty() && catalog.entries.is_empty());
        let id = state_put(&db, None, &blob(b"abc")).unwrap();
        assert_eq!(state_get(&db, id), Some(blob(b"abc")));
    }

    /// この版の DB を 3.16.1 で開いたとき：3.16.1 の移行は 1〜6 だけで、版 7 の DB には何も当てない（知らない表と
    /// キーは読まずに残る）。3.16.1 が設定を書いても `plugins` と `plugin_states` は残り、この版に戻すと並びはそのまま
    #[test]
    fn a_v7_db_opened_by_3_16_1_keeps_the_chains() {
        let db = Db::open_memory("plugins_back").unwrap();
        let id = state_put(&db, None, &blob(b"keep")).unwrap();
        let mut d = PluginsDoc::default();
        d.chain_mut("default").push(item('1', Some(id)));
        save_doc(&db, &d).unwrap();
        {
            let conn = db.writer();
            let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
            // 3.16.1 の移行の当て方（今の版より大きいものだけ。1〜6 のどれも 7 より大きくない）
            assert!((1..=6).all(|v| v <= current));
            // 3.16.1 の書き込み（設定・出力先）
            conn.execute("INSERT INTO settings (key, value) VALUES ('outputs', '{}') ON CONFLICT(key) DO UPDATE SET value = excluded.value", []).unwrap();
        }
        let doc = load_all(&db).doc;
        assert_eq!(doc.chain("default")[0].state_id, Some(id));
        assert_eq!(state_get(&db, id), Some(blob(b"keep")));
    }

    /// 状態は写すので共有しない：同じプリセットを2つの出力に呼び出すと行は別々で、一方を書いてももう一方とプリセットは変わらない。
    /// プリセットの上書き・消すで前の行が消える。指されていない行は起動で消える
    #[test]
    fn presets_copy_states_and_never_share_a_row() {
        let db = Db::open_memory("plugins_presets").unwrap();
        let s1 = state_put(&db, None, &blob(b"one")).unwrap();
        let mut d = PluginsDoc::default();
        d.chain_mut("a").push(item('1', Some(s1)));
        // 保存：写す
        let mut presets = PresetsDoc::default();
        let items = copy_items(&db, d.chain("a")).unwrap();
        assert_ne!(items[0].state_id, Some(s1));
        presets.presets.push(Preset { name: "P".into(), saved_at: 1, items });
        // 2つの出力に呼び出す
        let p = presets.presets[0].items.clone();
        *d.chain_mut("a") = copy_items(&db, &p).unwrap();
        *d.chain_mut("b") = copy_items(&db, &p).unwrap();
        let (ia, ib, ip) = (d.chain("a")[0].state_id.unwrap(), d.chain("b")[0].state_id.unwrap(), p[0].state_id.unwrap());
        assert!(ia != ib && ib != ip && ia != ip);
        state_put(&db, Some(ia), &blob(b"changed")).unwrap();
        assert_eq!(state_get(&db, ib), Some(blob(b"one")));
        assert_eq!(state_get(&db, ip), Some(blob(b"one")));
        // 並びとプリセットのどちらも同じ行を指さない
        let mut taken = d.state_ids();
        assert!(taken.is_disjoint(&presets.state_ids()));
        save_doc(&db, &d).unwrap();
        save_presets(&db, &presets).unwrap();
        // 読み直しても、プリセットは並びと同じ行を指さない（壊れた値は外す）
        let mut broken = presets.clone();
        broken.presets[0].items[0].state_id = Some(ia);
        let fixed = broken.sanitize(&mut taken);
        assert_eq!(fixed.presets[0].items[0].state_id, None);
        // 指されていない行（最初の s1）は起動で消える
        let LoadedAll { doc, presets: pr, .. } = load_all(&db);
        assert!(state_get(&db, s1).is_none());
        assert_eq!(doc.chain("a")[0].state_id, Some(ia));
        assert_eq!(pr.presets[0].items[0].state_id, Some(ip));
    }

    /// 4段目の直し（検査1回目の2）：並びかプリセットの保存が読めない（JSON でない・形が違う）ときは、起動の掃除で状態の行を
    /// 消さず、読めなかったことを返す（書き戻さないのは司令塔。plugin_control のテスト）。無いだけなら空として読み、掃除する
    #[test]
    fn unreadable_chains_or_presets_keep_every_state_row() {
        let db = Db::open_memory("plugins_unreadable").unwrap();
        let id = state_put(&db, None, &blob(b"keep")).unwrap();
        let mut d = PluginsDoc::default();
        d.chain_mut("default").push(item('1', Some(id)));
        save_doc(&db, &d).unwrap();
        let set_raw = |key: &str, raw: &str| {
            db.writer()
                .execute("INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, raw])
                .unwrap();
        };
        // 並びの形が違う（数の欄に文字）
        set_raw(PLUGINS_KEY, r#"{"version":1,"chains":{"default":"not a list"}}"#);
        let l = load_all(&db);
        assert!(!l.doc_ok && l.presets_ok);
        assert!(l.doc.chains.is_empty());
        assert_eq!(state_get(&db, id), Some(blob(b"keep")), "読めなかった並びが指していた行は消さない");
        // JSON でない
        set_raw(PLUGINS_KEY, "{broken");
        assert!(!load_all(&db).doc_ok);
        assert_eq!(state_get(&db, id), Some(blob(b"keep")));
        // 並びは読めて、プリセットが読めない：プリセットの行が分からないので消さない
        save_doc(&db, &PluginsDoc::default()).unwrap();
        set_raw(PRESETS_KEY, r#"{"presets":7}"#);
        let l = load_all(&db);
        assert!(l.doc_ok && !l.presets_ok);
        assert_eq!(state_get(&db, id), Some(blob(b"keep")));
        // どちらも読めれば（無いのも含む）掃除する
        db.writer().execute("DELETE FROM settings WHERE key = ?1", [PRESETS_KEY]).unwrap();
        let l = load_all(&db);
        assert!(l.doc_ok && l.presets_ok);
        assert_eq!(state_get(&db, id), None);
    }

    /// プリセットの名前：1〜64 字・前後の空白は外す・空はだめ・制御文字は外す。50 個まで
    #[test]
    fn preset_names_and_limit() {
        assert_eq!(preset_name("  夜の配信 "), Some("夜の配信".into()));
        assert_eq!(preset_name("   "), None);
        assert_eq!(preset_name(&"あ".repeat(64)).map(|n| n.chars().count()), Some(64));
        assert_eq!(preset_name(&"あ".repeat(65)), None);
        assert_eq!(preset_name("a\u{202E}b\nc"), Some("abc".into()));
        let mut p = PresetsDoc::default();
        for n in 0..60 {
            p.presets.push(Preset { name: format!("p{n}"), saved_at: 0, items: vec![] });
        }
        p.presets.push(Preset { name: "P1".into(), saved_at: 0, items: vec![] });
        let p = p.sanitize(&mut HashSet::new());
        assert_eq!(p.presets.len(), PRESETS_MAX);
        assert_eq!(p.find("P0"), Some(0), "大文字小文字は同じ名前");
    }

    /// 一覧：`plugin_add` は一覧に無い cid／path を断る（find が None）。別の場所の同じ CID を探せる（A38）
    #[test]
    fn catalog_find_and_elsewhere() {
        let c = CatalogDoc {
            entries: vec![CatalogEntry { cid: "0".repeat(31) + "A", path: r"D:\VST3\A.vst3".into(), name: "A".into(), vendor: String::new(), version: String::new(), kind: "EQ".into() }],
            ..Default::default()
        }
        .sanitize();
        assert!(c.find(&("0".repeat(31) + "a"), r"d:\vst3\a.vst3").is_some());
        assert!(c.find(&("0".repeat(31) + "A"), r"C:\other\A.vst3").is_none());
        assert!(c.find(&("0".repeat(31) + "B"), r"D:\VST3\A.vst3").is_none());
        assert_eq!(c.elsewhere(&("0".repeat(31) + "A"), r"C:\old\A.vst3").map(|e| e.path.as_str()), Some(r"D:\VST3\A.vst3"));
        assert!(c.elsewhere(&("0".repeat(31) + "A"), r"D:\VST3\A.vst3").is_none());
    }

    /// 大きすぎる・形の違う状態は書かない（3.14）
    #[test]
    fn oversized_states_are_refused() {
        let db = Db::open_memory("plugins_big").unwrap();
        let big = StateBlob { component: b64_encode(&vec![0u8; STATE_MAX_BYTES + 3]), controller: None };
        assert!(state_put(&db, None, &big).is_err());
        assert!(state_put(&db, None, &StateBlob { component: "***".into(), controller: None }).is_err());
        // 消えた行を書き換えようとしたら新しく作る
        let id = state_put(&db, Some(999), &blob(b"x")).unwrap();
        assert_eq!(state_get(&db, id), Some(blob(b"x")));
    }
}
