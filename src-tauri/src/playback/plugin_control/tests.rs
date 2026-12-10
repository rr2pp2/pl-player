//! プラグインの司令塔のテスト（プラグインの仕様 10.1。偽の `Exec` で、知らせの順番・古い知らせ・読み直しと付け替えの重なり・
//! デバイスの抜き差し・用意の時間切れ・プリセットを確かめる）

use super::*;
use crate::audio::plugin_link::fake;
use crate::plugins::store::CatalogEntry;

#[derive(Default)]
struct Log {
    spawned: Vec<(usize, u32, u64)>,
    sent: Vec<(usize, u64, Request)>,
    /// 付けた受け渡し（枠・L・レート・子の番号）
    linked: Vec<(usize, u32, u32, u64)>,
    waits: Vec<(usize, Option<u64>)>,
    killed: Vec<usize>,
    stopped: Vec<(usize, u64, String, After)>,
    foreground: Vec<usize>,
    next_id: u64,
    rate: [u32; SLOTS],
    alive: [bool; SLOTS],
    /// 本物と同じく、既定のレートをあとで（`PlugMsg::Rate`）知らせる
    defer_rate: bool,
}

struct Fake(Arc<Mutex<Log>>);

impl Exec for Fake {
    fn spawn(&mut self, slot: usize, _key: &str, rate: Option<u32>, serial: u64) -> Result<Option<u32>, String> {
        let mut l = self.0.lock().unwrap();
        let r = rate.unwrap_or(48_000);
        l.spawned.push((slot, r, serial));
        l.alive[slot] = true;
        l.rate[slot] = r;
        Ok(if l.defer_rate && rate.is_none() { None } else { Some(r) })
    }
    fn send(&mut self, slot: usize, req: Request) -> Option<u64> {
        let mut l = self.0.lock().unwrap();
        if !l.alive[slot] {
            return None;
        }
        l.next_id += 1;
        let id = l.next_id;
        if let Request::SetRate { rate } = req {
            l.rate[slot] = rate;
        }
        l.sent.push((slot, id, req));
        Some(id)
    }
    fn link(&mut self, slot: usize, latency: u32, serial: u64) -> Result<PluginLink, LinkError> {
        let l = self.0.lock().unwrap();
        if !l.alive[slot] {
            return Err(LinkError::Stopped);
        }
        let (mut k, _) = fake::link(l.rate[slot], latency as usize, 0, 0.0);
        k.serial = serial;
        Ok(k)
    }
    fn stop(&mut self, slot: usize, serial: u64, key: String, then: After) {
        let mut l = self.0.lock().unwrap();
        l.alive[slot] = false;
        l.stopped.push((slot, serial, key, then));
    }
    fn kill(&mut self, slot: usize) {
        let mut l = self.0.lock().unwrap();
        l.alive[slot] = false;
        l.killed.push(slot);
    }
    fn audio(&mut self, cmd: Command) {
        let mut l = self.0.lock().unwrap();
        match cmd {
            Command::SetPlugin { slot, link: Some(k) } => l.linked.push((slot, k.latency, k.rate, k.serial)),
            Command::SetPluginWait { slot, serial } => l.waits.push((slot, serial)),
            _ => {}
        }
    }
    fn foreground(&mut self, slot: usize) {
        self.0.lock().unwrap().foreground.push(slot);
    }
    fn scan(&mut self, _roots: Vec<PathBuf>, _cancel: Arc<AtomicBool>) {}
}

const A: &str = "000000000000000000000000000000AA";
const B: &str = "000000000000000000000000000000BB";
const PA: &str = r"C:\VST3\A.vst3";
const PB: &str = r"C:\VST3\B.vst3";

fn entry(cid: &str, path: &str, name: &str) -> CatalogEntry {
    CatalogEntry { cid: cid.into(), path: path.into(), name: name.into(), vendor: "v".into(), version: "1".into(), kind: "EQ".into() }
}

fn item(cid: &str, path: &str) -> ChainItem {
    ChainItem {
        cid: cid.into(),
        path: path.into(),
        name: "x".into(),
        vendor: "v".into(),
        version: "1".into(),
        bypass: false,
        strong_reset: false,
        state_id: None,
        uid: 0,
    }
}

fn report(cid: &str, status: PluginStatus, latency: u32) -> PluginReport {
    PluginReport {
        cid: cid.into(),
        status,
        name: "x".into(),
        vendor: "v".into(),
        version: "1".into(),
        latency,
        has_bypass: true,
        bypass: false,
        strong_reset: false,
        uid: 0,
    }
}

/// 札付きの報告（子は `PluginSpec::uid` をそのまま返す）
fn report_u(cid: &str, status: PluginStatus, latency: u32, uid: u64) -> PluginReport {
    PluginReport { uid, ..report(cid, status, latency) }
}

/// 並びの札（位置の順）
fn uids(core: &Core, key: &str) -> Vec<u64> {
    core.doc.chain(key).iter().map(|c| c.uid).collect()
}

fn saved(index: u32, cid: &str, b: &str, uid: u64) -> SavedState {
    SavedState { index, cid: cid.into(), state: blob(b), uid }
}

fn state_of(core: &Core, key: &str, n: usize) -> Option<StateBlob> {
    core.doc.chain(key)[n].state_id.and_then(|id| store::state_get(&core.db, id))
}

fn blob(b: &str) -> StateBlob {
    StateBlob { component: b.into(), controller: None }
}

/// 一覧に A と B がある DB と、偽物の子で始める。`chains` は (デバイスの鍵, 並び)
fn rig(name: &str, chains: &[(&str, Vec<ChainItem>)]) -> (Core, Arc<Mutex<Log>>, Arc<Db>) {
    let db = Arc::new(Db::open_memory(&format!("plugin-control-{name}")).unwrap());
    let cat = CatalogDoc { scanned_at: 1, entries: vec![entry(A, PA, "Alpha"), entry(B, PB, "Beta")], ..Default::default() };
    store::save_catalog(&db, &cat).unwrap();
    let mut doc = PluginsDoc::default();
    for (k, v) in chains {
        doc.chains.insert(k.to_string(), v.clone());
    }
    store::save_doc(&db, &doc).unwrap();
    let log = Arc::new(Mutex::new(Log::default()));
    let core = Core::new(db.clone(), Box::new(Fake(log.clone())));
    (core, log, db)
}

fn keys(a: Option<&str>, b: Option<&str>) -> [Option<String>; SLOTS] {
    [a.map(String::from), b.map(String::from), None]
}

fn ev(core: &mut Core, slot: usize, e: ChildEvent) {
    let serial = core.slots[slot].serial;
    core.on_msg(PlugMsg::Child { slot, serial, ev: e }, Instant::now());
}

fn replied(core: &mut Core, slot: usize, id: u64, r: Result<FromChild, ReqError>) {
    ev(core, slot, ChildEvent::Replied { id, reply: r });
}

/// いちばん新しく送った頼み（枠ごと）
fn last_sent(log: &Arc<Mutex<Log>>, slot: usize) -> (u64, Request) {
    let l = log.lock().unwrap();
    let (_, id, r) = l.sent.iter().rev().find(|(s, _, _)| *s == slot).cloned().expect("nothing sent");
    (id, r)
}

fn notices(core: &mut Core) -> Vec<Notice> {
    core.drain()
        .into_iter()
        .filter_map(|o| match o {
            HubOut::Notice(n) => Some(n),
            _ => None,
        })
        .collect()
}

/// 立てて、用意ができて、並びを読み終えるまで（L は `latency`）
fn bring_up(core: &mut Core, log: &Arc<Mutex<Log>>, slot: usize, reports: Vec<PluginReport>, latency: u32) {
    ev(core, slot, ChildEvent::Ready);
    let (id, req) = last_sent(log, slot);
    let Request::LoadChain { plugins } = &req else { panic!("{req:?}") };
    // 本物の子と同じく、報告に札を付けて返す
    let reports = reports.into_iter().zip(plugins).map(|(r, p)| PluginReport { uid: p.uid, ..r }).collect();
    replied(core, slot, id, Ok(FromChild::Chain { id, latency, plugins: reports }));
}

#[test]
fn starts_waits_and_links_with_the_chain_latency_after_ready() {
    let (mut core, log, _db) = rig("start", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), Some("dev-b")), Instant::now());
    let serial = core.slots[0].serial;
    {
        let l = log.lock().unwrap();
        assert_eq!(l.spawned, vec![(0, 48_000, serial)], "only the output with a chain gets a child (A39)");
        assert!(l.waits.contains(&(0, Some(serial))), "the gate waits for the plugins (3.12)");
        assert!(l.sent.is_empty(), "nothing is sent before Ready");
    }
    assert!(core.preparing(0));
    assert_eq!(core.view().slots[0].as_ref().unwrap().state, "preparing");
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 480)], 480);
    assert_eq!(log.lock().unwrap().linked, vec![(0, 480, 48_000, serial)]);
    assert!(!core.preparing(0));
    let v = core.view();
    let s = v.slots[0].as_ref().unwrap();
    assert_eq!(s.state, "running");
    assert_eq!(s.latency_ms, Some(10.0));
    assert_eq!(s.items[0].status, "active");
    assert!(v.slots[1].as_ref().unwrap().items.is_empty());
}

#[test]
fn messages_from_an_old_child_are_dropped() {
    let (mut core, log, _db) = rig("stale", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let old = core.slots[0].serial;
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    let _ = notices(&mut core);
    core.reload(0, Instant::now()).unwrap();
    let new = core.slots[0].serial;
    assert_ne!(old, new);
    // 読み直す前の子が止まった知らせ・遅れた返事・L の知らせは、今の子のものではない
    let now = Instant::now();
    core.on_msg(PlugMsg::Child { slot: 0, serial: old, ev: ChildEvent::Stopped { reason: StopReason::Killed, exit_code: None, ran_for: Duration::ZERO } }, now);
    core.on_msg(PlugMsg::Child { slot: 0, serial: old, ev: ChildEvent::ChainChanged { latency: 999, plugins: vec![] } }, now);
    assert_eq!(core.slots[0].phase, Phase::Starting);
    assert!(notices(&mut core).is_empty(), "no 'stopped' notice for a child we stopped ourselves");
    assert_eq!(log.lock().unwrap().linked.len(), 1);
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 96)], 96);
    assert_eq!(log.lock().unwrap().linked.last(), Some(&(0, 96, 48_000, new)));
}

#[test]
fn replies_and_latency_notices_apply_in_the_order_the_child_wrote_them() {
    let (mut core, log, _db) = rig("order", &[("dev-a", vec![item(A, PA), item(B, PB)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let serial = core.slots[0].serial;
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 100), report(B, PluginStatus::Active, 0)], 100);
    // 外す返事（L 100）のあとに、子が L の知らせ（200）を書いた：最後に付くのは 200
    core.remove(0, 1).unwrap();
    let (id, req) = last_sent(&log, 0);
    assert_eq!(req, Request::Remove { index: 1 });
    let ua = uids(&core, "dev-a")[0];
    replied(&mut core, 0, id, Ok(FromChild::Chain { id, latency: 100, plugins: vec![report_u(A, PluginStatus::Active, 100, ua)] }));
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 200, plugins: vec![report_u(A, PluginStatus::Active, 200, ua)] });
    assert_eq!(log.lock().unwrap().linked.last(), Some(&(0, 200, 48_000, serial)));
    // 逆の順（知らせのあとに返事）なら、返事の L
    core.set_bypass(0, 0, true).unwrap();
    let (bid, _) = last_sent(&log, 0);
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 300, plugins: vec![report_u(A, PluginStatus::Active, 300, ua)] });
    replied(&mut core, 0, bid, Ok(FromChild::Done { id: bid }));
    assert_eq!(log.lock().unwrap().linked.last(), Some(&(0, 300, 48_000, serial)));
    assert!(core.doc.chain("dev-a")[0].bypass);
}

#[test]
fn a_rate_change_waits_and_links_again_at_the_new_rate() {
    let (mut core, log, _db) = rig("rate", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let serial = core.slots[0].serial;
    core.output_opened(0, 48_000);
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 480)], 480);
    let n = log.lock().unwrap().linked.len();
    core.output_opened(0, 44_100);
    let (id, req) = last_sent(&log, 0);
    assert_eq!(req, Request::SetRate { rate: 44_100 });
    assert!(core.preparing(0), "waits without playing while the rate is set (A2)");
    assert_eq!(log.lock().unwrap().linked.len(), n, "no link until the child answers");
    replied(&mut core, 0, id, Ok(FromChild::Latency { id, latency: 441 }));
    assert_eq!(log.lock().unwrap().linked.last(), Some(&(0, 441, 44_100, serial)));
    assert!(!core.preparing(0));
}

#[test]
fn a_rate_known_before_loading_is_set_before_the_first_link() {
    let (mut core, log, _db) = rig("rate-early", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let serial = core.slots[0].serial;
    // 子は既定の形式のレート（48000）で立った。用意の前に出力が 96000 で開いた
    core.output_opened(0, 96_000);
    assert!(log.lock().unwrap().sent.is_empty());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    let (id, req) = last_sent(&log, 0);
    assert_eq!(req, Request::SetRate { rate: 96_000 });
    assert!(log.lock().unwrap().linked.is_empty());
    replied(&mut core, 0, id, Ok(FromChild::Latency { id, latency: 0 }));
    assert_eq!(log.lock().unwrap().linked, vec![(0, 0, 96_000, serial)]);
    // 読み直すと、分かっているレートで立てる
    core.reload(0, Instant::now()).unwrap();
    assert_eq!(log.lock().unwrap().spawned.last().unwrap().1, 96_000);
}

#[test]
fn a_load_that_never_finishes_stops_once_and_plays_through() {
    let (mut core, log, _db) = rig("load-timeout", &[("dev-a", vec![item(A, PA), item(B, PB)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let _ = notices(&mut core);
    ev(&mut core, 0, ChildEvent::Ready);
    let (id, _) = last_sent(&log, 0);
    replied(&mut core, 0, id, Err(ReqError::Timeout));
    assert_eq!(core.slots[0].phase, Phase::Stopped);
    {
        let l = log.lock().unwrap();
        assert_eq!(l.killed, vec![0]);
        assert_eq!(l.waits.last(), Some(&(0, None)), "stops waiting: plays through (3.12)");
    }
    let n = notices(&mut core);
    assert_eq!(n.len(), 1);
    assert_eq!((n[0].code.as_str(), n[0].from.as_deref()), ("plugin_host_stopped", Some("1")));
    // 止まっている間：足せない。外す・一時的に切るはできて、子へは送らない（2.2）
    assert_eq!(core.add(0, A, PA, Instant::now()).unwrap_err().kind, ErrorKind::PluginHostStopped);
    let sent = log.lock().unwrap().sent.len();
    core.remove(0, 0).unwrap();
    core.set_bypass(0, 0, true).unwrap();
    assert_eq!(log.lock().unwrap().sent.len(), sent);
    assert_eq!(core.doc.chain("dev-a").len(), 1);
    assert_eq!(core.view().slots[0].as_ref().unwrap().items[0].status, "stopped");
}

#[test]
fn a_child_that_is_never_ready_stops_after_the_limit() {
    let (mut core, _log, _db) = rig("ready-timeout", &[("dev-a", vec![item(A, PA)])]);
    let t0 = Instant::now();
    core.set_outputs(keys(Some("dev-a"), None), t0);
    core.tick(t0 + READY_TIMEOUT / 2);
    assert_eq!(core.slots[0].phase, Phase::Starting);
    core.tick(t0 + READY_TIMEOUT + Duration::from_secs(1));
    assert_eq!(core.slots[0].phase, Phase::Stopped);
}

#[test]
fn a_crash_is_reported_once_and_reload_starts_a_new_child() {
    let (mut core, log, _db) = rig("crash", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    let _ = notices(&mut core);
    ev(&mut core, 0, ChildEvent::NotResponding(true));
    assert!(core.view().slots[0].as_ref().unwrap().not_responding);
    ev(&mut core, 0, ChildEvent::Stopped { reason: StopReason::Crashed, exit_code: Some(1), ran_for: Duration::from_secs(3) });
    assert_eq!(core.slots[0].serial, 0, "later messages from that child no longer match");
    assert_eq!(notices(&mut core).len(), 1);
    let v = core.view();
    let s = v.slots[0].as_ref().unwrap();
    assert_eq!((s.state, s.not_responding), ("stopped", false));
    core.reload(0, Instant::now()).unwrap();
    let new = core.slots[0].serial;
    assert!(new > 0);
    assert_eq!(log.lock().unwrap().waits.last(), Some(&(0, Some(new))));
    assert_eq!(log.lock().unwrap().spawned.len(), 2);
}

#[test]
fn unplugging_and_plugging_back_keeps_the_chain_and_its_states() {
    let (mut core, log, db) = rig("replug", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let serial = core.slots[0].serial;
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    // 出力を外した：保存して止め、並びは覚えに残る（5.2）
    core.set_outputs(keys(None, None), Instant::now());
    {
        let l = log.lock().unwrap();
        assert_eq!(l.stopped, vec![(0, serial, "dev-a".to_string(), After::Nothing)]);
        assert_eq!(l.waits.last(), Some(&(0, None)));
    }
    assert_eq!(core.doc.removed_order, vec!["dev-a".to_string()]);
    assert_eq!(core.stopping(), 1);
    let st = saved(0, A, "AQID", uids(&core, "dev-a")[0]);
    core.on_msg(PlugMsg::Saved { slot: 0, serial, key: "dev-a".into(), states: vec![st], then: After::Nothing }, Instant::now());
    assert_eq!(core.stopping(), 0);
    let sid = core.doc.chain("dev-a")[0].state_id.expect("state saved");
    assert_eq!(store::state_get(&db, sid), Some(blob("AQID")));
    // 同じデバイスを足し直した：その並びと状態で立てる
    core.set_outputs(keys(None, Some("dev-a")), Instant::now());
    assert!(core.doc.removed_order.is_empty());
    assert_eq!(log.lock().unwrap().spawned.last().unwrap().0, 1);
    ev(&mut core, 1, ChildEvent::Ready);
    let (_, req) = last_sent(&log, 1);
    let Request::LoadChain { plugins } = req else { panic!("{req:?}") };
    assert_eq!(plugins[0].state, Some(blob("AQID")));
}

#[test]
fn replacing_the_device_copies_the_chain_into_separate_state_rows() {
    let mut it = item(A, PA);
    let (mut core, _log, db) = rig("replace", &[]);
    it.state_id = Some(store::state_put(&db, None, &blob("AQID")).unwrap());
    core.doc.chains.insert("dev-a".into(), vec![it.clone()]);
    core.device_replaced("dev-a", "dev-b");
    let copied = core.doc.chain("dev-b")[0].state_id.unwrap();
    assert_ne!(Some(copied), it.state_id);
    assert_eq!(store::state_get(&db, copied), Some(blob("AQID")));
    // 差し替え先に並びがあれば、そのまま
    core.doc.chains.insert("dev-c".into(), vec![item(B, PB)]);
    core.device_replaced("dev-a", "dev-c");
    assert_eq!(core.doc.chain("dev-c")[0].cid, B);
}

#[test]
fn adding_checks_the_catalog_and_reports_why_it_was_not_added() {
    let (mut core, log, _db) = rig("add", &[]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    assert!(log.lock().unwrap().spawned.is_empty(), "no child for an empty chain");
    // 一覧に無いものは断る
    assert_eq!(core.add(0, A, PB, Instant::now()).unwrap_err().kind, ErrorKind::PluginInvalid);
    // 空の並びに足す：子を立て、用意ができたら並び（空）を読ませてから足す
    core.add(0, A, PA, Instant::now()).unwrap();
    assert_eq!(core.add(0, B, PB, Instant::now()).unwrap_err().kind, ErrorKind::PluginBusy);
    ev(&mut core, 0, ChildEvent::Ready);
    let sent: Vec<Request> = log.lock().unwrap().sent.iter().map(|x| x.2.clone()).collect();
    assert!(matches!(&sent[0], Request::LoadChain { plugins } if plugins.is_empty()));
    let Request::Add { plugin } = &sent[1] else { panic!("{sent:?}") };
    assert_eq!((plugin.cid.as_str(), plugin.path.as_str(), plugin.state.is_none()), (A, PA, true));
    let (load_id, add_id) = { let l = log.lock().unwrap(); (l.sent[0].1, l.sent[1].1) };
    replied(&mut core, 0, load_id, Ok(FromChild::Chain { id: load_id, latency: 0, plugins: vec![] }));
    // 合計の L が上限を超えた：足さない（遅れ 30000 フレーム＝625 ms）
    let mut r = report(A, PluginStatus::TooLate, 30_000);
    r.status = PluginStatus::TooLate;
    replied(&mut core, 0, add_id, Ok(FromChild::Rejected { id: add_id, plugin: r }));
    assert!(core.doc.chain("dev-a").is_empty());
    let e = core.view().slots[0].as_ref().unwrap().add_error.clone().unwrap();
    assert_eq!((e.code, e.latency_ms), ("too_late", Some(625.0)));
    // 足せた：並びに入れて保存する
    core.add(0, B, PB, Instant::now()).unwrap();
    let (id, req) = last_sent(&log, 0);
    let Request::Add { plugin } = req else { panic!("{req:?}") };
    assert_ne!(plugin.uid, 0, "足すものにも札を付ける");
    replied(&mut core, 0, id, Ok(FromChild::Chain { id, latency: 0, plugins: vec![report_u(B, PluginStatus::Active, 0, plugin.uid)] }));
    assert_eq!(core.doc.chain("dev-a").len(), 1);
    assert_eq!(uids(&core, "dev-a"), vec![plugin.uid]);
    assert_eq!(core.view().slots[0].as_ref().unwrap().items[0].status, "active");
    assert_eq!(store::load_doc(&core.db).chain("dev-a")[0].cid, B);
    // 8 つまで
    core.doc.chains.insert("dev-a".into(), (0..CHAIN_MAX).map(|_| item(B, PB)).collect());
    assert_eq!(core.add(0, A, PA, Instant::now()).unwrap_err().kind, ErrorKind::PluginLimit);
}

#[test]
fn reading_from_a_new_place_restarts_after_saving_and_ignores_the_old_child() {
    let (mut core, log, _db) = rig("relocate", &[("dev-a", vec![item(A, r"D:\Old\A.vst3")])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let old = core.slots[0].serial;
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::NotFound, 0)], 0);
    let v = core.view();
    assert_eq!(v.slots[0].as_ref().unwrap().items[0].elsewhere.as_deref(), Some(PA), "offered, never loaded by itself (A38)");
    core.relocate(0, 0, Instant::now()).unwrap();
    let new = core.slots[0].serial;
    {
        let l = log.lock().unwrap();
        assert_eq!(l.stopped.last(), Some(&(0, old, "dev-a".to_string(), After::Restart(new))));
        assert_eq!(l.waits.last(), Some(&(0, Some(new))), "keeps the gate closed until the new child is ready");
    }
    assert_eq!(core.doc.chain("dev-a")[0].path, PA);
    // 止めている子が止まる前に書いた L の知らせは、もう今の子のものではない
    let links = log.lock().unwrap().linked.len();
    core.on_msg(PlugMsg::Child { slot: 0, serial: old, ev: ChildEvent::ChainChanged { latency: 5, plugins: vec![] } }, Instant::now());
    assert_eq!(log.lock().unwrap().linked.len(), links);
    // 保存が済んだら、取っておいた番号で立て直す
    core.on_msg(PlugMsg::Saved { slot: 0, serial: old, key: "dev-a".into(), states: vec![], then: After::Restart(new) }, Instant::now());
    assert_eq!(log.lock().unwrap().spawned.last(), Some(&(0, 48_000, new)));
    // 一覧に同じ場所しか無ければ、もう断る
    assert_eq!(core.relocate(0, 0, Instant::now()).unwrap_err().kind, ErrorKind::PluginInvalid);
}

#[test]
fn presets_copy_states_and_never_share_rows() {
    let (mut core, log, db) = rig("preset", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), Some("dev-b")), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    core.preset_save(0, "  Voice  ", false).unwrap();
    let (id, req) = last_sent(&log, 0);
    assert_eq!(req, Request::GetState { index: 0 });
    assert!(core.presets.presets.is_empty(), "written after the states arrive");
    let st = saved(0, A, "AQID", uids(&core, "dev-a")[0]);
    replied(&mut core, 0, id, Ok(FromChild::States { id, states: vec![st] }));
    let p = core.presets.presets[0].clone();
    assert_eq!(p.name, "Voice");
    let pid = p.items[0].state_id.unwrap();
    assert_ne!(Some(pid), core.doc.chain("dev-a")[0].state_id, "the chain and the preset point to different rows");
    assert_eq!(core.preset_save(0, "voice", false).unwrap_err().kind, ErrorKind::PluginPresetExists);
    // 出力2へ呼び出す：行を写す。出力2の状態を書いても、プリセットは変わらない
    core.preset_load(1, "Voice", Instant::now()).unwrap();
    let bid = core.doc.chain("dev-b")[0].state_id.unwrap();
    assert_ne!(bid, pid);
    store::state_put(&db, Some(bid), &blob("BAUG")).unwrap();
    assert_eq!(store::state_get(&db, pid), Some(blob("AQID")));
    assert_eq!(log.lock().unwrap().spawned.last().unwrap().0, 1);
    // 消すと、プリセットの行も消える
    core.preset_delete("VOICE").unwrap();
    assert_eq!(store::state_get(&db, pid), None);
    assert!(core.presets.presets.is_empty());
}

#[test]
fn opening_a_plugin_window_allows_the_child_to_come_to_front_first() {
    let (mut core, log, _db) = rig("editor", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    assert_eq!(core.open_editor(0, 0, "Speakers", 0).unwrap_err().kind, ErrorKind::PluginInvalid, "not running yet");
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    core.open_editor(0, 0, "Speakers", 0x5150).unwrap();
    assert_eq!(log.lock().unwrap().foreground, vec![0]);
    let (_, req) = last_sent(&log, 0);
    assert_eq!(req, Request::OpenEditor { index: 0, title: "x - Speakers".into(), near: 0x5150 }, "the main window goes with the request");
}

#[test]
fn removing_the_last_plugin_closes_the_child() {
    let (mut core, log, _db) = rig("close", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    core.remove(0, 0).unwrap();
    let l = log.lock().unwrap();
    assert_eq!(l.stopped.len(), 1, "B7");
    assert_eq!(l.waits.last(), Some(&(0, None)));
    drop(l);
    assert_eq!(core.view().slots[0].as_ref().unwrap().state, "none");
    assert!(core.doc.chains.get("dev-a").is_none());
}

// ---- 4段目の直し（検査1回目） ----

/// 同じプラグインが2つの並び（つまみ x と y）。状態の行を別々に持つ
fn twin_rig(name: &str) -> (Core, Arc<Mutex<Log>>, Arc<Db>) {
    let (mut core, log, db) = rig(name, &[]);
    let mut a1 = item(A, PA);
    let mut a2 = item(A, PA);
    a1.state_id = Some(store::state_put(&db, None, &blob("eA==")).unwrap());
    a2.state_id = Some(store::state_put(&db, None, &blob("eQ==")).unwrap());
    core.doc.chains.insert("dev-a".into(), vec![a1, a2]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0), report(A, PluginStatus::TooLate, 0)], 0);
    (core, log, db)
}

/// 検査1回目の1：A(x)・A(y) を並べ替えた直後、子が並べ替えを処理する前に書いた（古い並びの位置 0 の）x の状態が届いても、
/// 並べ替えたあとの位置 0（y）には書かず、x の行に書く。札で引くため
#[test]
fn a_state_sent_before_a_move_lands_on_the_same_plugin() {
    let (mut core, _log, _db) = twin_rig("twin-state");
    let [ux, uy] = uids(&core, "dev-a")[..] else { panic!() };
    core.move_item(0, 0, 1).unwrap();
    assert_eq!(uids(&core, "dev-a"), vec![uy, ux]);
    // 古い並びの位置 0 の知らせ（子はまだ Move を処理していない）
    ev(&mut core, 0, ChildEvent::States(vec![saved(0, A, "eDE=", ux)]));
    assert_eq!(state_of(&core, "dev-a", 0), Some(blob("eQ==")), "y は変わらない");
    assert_eq!(state_of(&core, "dev-a", 1), Some(blob("eDE=")), "x の行に書く");
    // 外したものの知らせは書かない
    core.remove(0, 1).unwrap();
    ev(&mut core, 0, ChildEvent::States(vec![saved(1, A, "eDI=", ux)]));
    assert_eq!(core.doc.chain("dev-a").len(), 1);
    assert_eq!(state_of(&core, "dev-a", 0), Some(blob("eQ==")));
    // 札の無い知らせ（位置しか分からない）は書かない
    ev(&mut core, 0, ChildEvent::States(vec![saved(0, A, "eDM=", 0)]));
    assert_eq!(state_of(&core, "dev-a", 0), Some(blob("eQ==")));
}

/// 検査1回目の1の補足：プリセットの保存で状態を集めている間に並べ替えても、集めた状態は札で引いて同じプラグインに写す
#[test]
fn a_preset_collected_across_a_move_keeps_each_plugins_state() {
    let (mut core, log, _db) = twin_rig("twin-preset");
    let [ux, uy] = uids(&core, "dev-a")[..] else { panic!() };
    core.preset_save(0, "P", false).unwrap();
    let asks: Vec<u64> = log.lock().unwrap().sent.iter().filter(|x| matches!(x.2, Request::GetState { .. })).map(|x| x.1).collect();
    assert_eq!(asks.len(), 2);
    core.move_item(0, 0, 1).unwrap();
    // 子は並べ替えの前に頼みを受けた：位置 0 は x、位置 1 は y
    replied(&mut core, 0, asks[0], Ok(FromChild::States { id: asks[0], states: vec![saved(0, A, "eDI=", ux)] }));
    replied(&mut core, 0, asks[1], Ok(FromChild::States { id: asks[1], states: vec![saved(1, A, "eTI=", uy)] }));
    let p = core.presets.presets[0].clone();
    let st = |n: usize| p.items[n].state_id.and_then(|id| store::state_get(&core.db, id));
    assert_eq!((st(0), st(1)), (Some(blob("eTI=")), Some(blob("eDI="))), "並びの順（y, x）に、それぞれの状態");
    assert!(p.items.iter().all(|i| i.uid == 0), "プリセットには札を残さない");
}

/// 検査1回目の7：並べ替えの直後に、子が並べ替えを処理する前の `ChainChanged`（古い並び）が届いても、行の札は入れ替わらず、
/// 「読み込んでいます」にもならない
#[test]
fn an_old_chain_report_after_a_move_keeps_each_rows_badge() {
    let (mut core, _log, _db) = twin_rig("twin-badge");
    let [ux, uy] = uids(&core, "dev-a")[..] else { panic!() };
    let st = |core: &Core| core.view().slots[0].as_ref().unwrap().items.iter().map(|i| i.status).collect::<Vec<_>>();
    assert_eq!(st(&core), vec!["active", "too_late"]);
    core.move_item(0, 0, 1).unwrap();
    assert_eq!(st(&core), vec!["too_late", "active"]);
    ev(&mut core, 0, ChildEvent::ChainChanged {
        latency: 0,
        plugins: vec![report_u(A, PluginStatus::Active, 0, ux), report_u(A, PluginStatus::TooLate, 0, uy)],
    });
    assert_eq!(st(&core), vec!["too_late", "active"]);
    // 別のプラグインどうしでも「読み込んでいます」にならない
    let (mut core, log, _db) = rig("ab-badge", &[("dev-a", vec![item(A, PA), item(B, PB)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0), report(B, PluginStatus::NotFound, 0)], 0);
    let [ua, ub] = uids(&core, "dev-a")[..] else { panic!() };
    core.move_item(0, 1, 0).unwrap();
    ev(&mut core, 0, ChildEvent::ChainChanged {
        latency: 0,
        plugins: vec![report_u(A, PluginStatus::Active, 0, ua), report_u(B, PluginStatus::NotFound, 0, ub)],
    });
    assert_eq!(st(&core), vec!["not_found", "active"]);
}

/// 検査1回目の2：保存してあった並びが読めない（形が違う）と、状態の行を消さず、操作しても保存を上書きしない。見た目で知らせる
#[test]
fn an_unreadable_saved_chain_is_left_as_it_is() {
    let db = Arc::new(Db::open_memory("plugin-control-unreadable").unwrap());
    let id = store::state_put(&db, None, &blob("AQID")).unwrap();
    let raw = r#"{"version":1,"chains":{"dev-a":[{"cid":42}]},"noticeSeen":false}"#;
    db.writer().execute("INSERT INTO settings (key, value) VALUES ('plugins', ?1)", [raw]).unwrap();
    let mut core = Core::new(db.clone(), Box::new(Fake(Arc::new(Mutex::new(Log::default())))));
    assert!(core.view().save_blocked);
    assert_eq!(store::state_get(&db, id), Some(blob("AQID")), "起動の掃除で消さない");
    core.set_notice_seen();
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let now: String = db.reader().query_row("SELECT value FROM settings WHERE key = 'plugins'", [], |r| r.get(0)).unwrap();
    assert_eq!(now, raw, "読めなかった保存を空から作った並びで上書きしない");
    // 読めれば、見た目の印は立たない
    let (core, _log, _db) = rig("readable", &[]);
    assert!(!core.view().save_blocked);
}

/// 検査1回目の4：出力を開いた知らせ（レート）が、出力の枠の設定（`set_outputs`）より先に届いても消えず、そのレートで子を立てる
#[test]
fn a_rate_that_arrives_before_the_outputs_is_kept() {
    let (mut core, log, _db) = rig("rate-first", &[("dev-a", vec![item(A, PA)])]);
    core.output_opened(0, 44_100);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    assert_eq!(log.lock().unwrap().spawned.last().map(|s| s.1), Some(44_100));
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    assert_eq!(log.lock().unwrap().linked.last().map(|l| l.2), Some(44_100), "設定し直さずに付ける");
}

/// 検査1回目の6：足すのが時間切れ・並べ替えが断られたときは、読ませ直すのではなく、今の状態を保存して止めてから立て直す
/// （保存の前に動かしたつまみが戻らない）
#[test]
fn a_failed_add_or_edit_saves_the_live_states_before_restarting() {
    let (mut core, log, db) = rig("add-timeout", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    let old = core.slots[0].serial;
    let ua = uids(&core, "dev-a")[0];
    core.add(0, B, PB, Instant::now()).unwrap();
    let (id, _) = last_sent(&log, 0);
    let sent = log.lock().unwrap().sent.len();
    replied(&mut core, 0, id, Err(ReqError::Timeout));
    let new = core.slots[0].serial;
    {
        let l = log.lock().unwrap();
        assert_eq!(l.sent.len(), sent, "保存した並びを読ませ直さない");
        assert_eq!(l.stopped.last(), Some(&(0, old, "dev-a".to_string(), After::Restart(new))));
    }
    assert_eq!(core.view().slots[0].as_ref().unwrap().add_error.as_ref().map(|e| e.code), Some("timeout"));
    // 止めた子が返した今の状態を書いてから立て直す（遅れて足された B の状態は、並びに無いので書かない）
    let states = vec![saved(0, A, "dGlj", ua), saved(1, B, "Qg==", 999)];
    core.on_msg(PlugMsg::Saved { slot: 0, serial: old, key: "dev-a".into(), states, then: After::Restart(new) }, Instant::now());
    assert_eq!(state_of(&core, "dev-a", 0), Some(blob("dGlj")));
    assert_eq!(core.doc.chain("dev-a").len(), 1);
    ev(&mut core, 0, ChildEvent::Ready);
    let (_, req) = last_sent(&log, 0);
    let Request::LoadChain { plugins } = req else { panic!("{req:?}") };
    assert_eq!(plugins[0].state, Some(blob("dGlj")));
    let _ = db;
    // 並べ替えが断られた
    let (mut core, log, _db) = rig("move-failed", &[("dev-a", vec![item(A, PA), item(B, PB)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0), report(B, PluginStatus::Active, 0)], 0);
    let old = core.slots[0].serial;
    core.move_item(0, 0, 1).unwrap();
    let (id, _) = last_sent(&log, 0);
    replied(&mut core, 0, id, Err(ReqError::Failed(FailReason::Invalid)));
    assert_eq!(log.lock().unwrap().stopped.last().map(|s| (s.1, s.3)), Some((old, After::Restart(core.slots[0].serial))));
    // 空の並びに足すのが時間切れ：子を閉じる（B7）
    let (mut core, log, _db) = rig("add-empty-timeout", &[]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    core.add(0, A, PA, Instant::now()).unwrap();
    ev(&mut core, 0, ChildEvent::Ready);
    let (id, req) = last_sent(&log, 0);
    assert!(matches!(req, Request::Add { .. }));
    replied(&mut core, 0, id, Err(ReqError::Timeout));
    assert_eq!(log.lock().unwrap().stopped.last().map(|s| s.3), Some(After::Nothing));
    assert_eq!(core.view().slots[0].as_ref().unwrap().state, "none");
}

/// 検査1回目の8：子を立てる役が既定のレートを鍵の外で聞くとき、レートは `PlugMsg::Rate` で `Ready` より先に届く。
/// 古い子の番号のものは捨てる
#[test]
fn a_default_rate_told_later_is_used_for_the_link() {
    let (mut core, log, _db) = rig("rate-later", &[("dev-a", vec![item(A, PA)])]);
    log.lock().unwrap().defer_rate = true;
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let serial = core.slots[0].serial;
    assert_eq!(core.slots[0].rate, 0);
    core.on_msg(PlugMsg::Rate { slot: 0, serial: serial + 100, rate: 32_000 }, Instant::now());
    assert_eq!(core.slots[0].rate, 0, "ほかの子のレートは使わない");
    core.on_msg(PlugMsg::Rate { slot: 0, serial, rate: 48_000 }, Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 480)], 480);
    assert_eq!(log.lock().unwrap().linked.last(), Some(&(0, 480, 48_000, serial)));
}

/// 検査1回目の5：差し替えの写しと子を立てるのを同じ鍵の中でする形（output_control の `update_outputs_reset_copy`）：
/// 写してから枠を決めると、新しい鍵の並びで子が立つ
#[test]
fn copying_then_setting_the_outputs_starts_the_copied_chain() {
    let (mut core, log, _db) = rig("replace-start", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    core.device_replaced("dev-a", "dev-b");
    core.set_outputs(keys(Some("dev-b"), None), Instant::now());
    assert_eq!(core.doc.chain("dev-b").len(), 1);
    assert_eq!(log.lock().unwrap().spawned.len(), 2);
    assert_eq!(core.slots[0].key.as_deref(), Some("dev-b"));
}

/// 検査2回目の2：レートの知らせは、今の子（番号が同じ）のものなら、すでにレートが入っていても受ける
/// （前はレートが 0 のときだけ受けていた）。ほかの子の番号のものは捨てる
#[test]
fn a_rate_for_the_current_child_is_taken_even_if_a_rate_is_set() {
    let (mut core, log, _db) = rig("rate-serial", &[("dev-a", vec![item(A, PA)])]);
    log.lock().unwrap().defer_rate = true;
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    let serial = core.slots[0].serial;
    core.slots[0].rate = 44_100;
    core.on_msg(PlugMsg::Rate { slot: 0, serial: serial + 1, rate: 32_000 }, Instant::now());
    assert_eq!(core.slots[0].rate, 44_100, "ほかの子のレートは使わない");
    core.on_msg(PlugMsg::Rate { slot: 0, serial, rate: 48_000 }, Instant::now());
    assert_eq!(core.slots[0].rate, 48_000, "今の子のレートの知らせは受ける");
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    assert_eq!(log.lock().unwrap().linked.last().map(|l| l.2), Some(48_000));
}

/// 検査2回目の気づき：保存して止めている途中の子の状態（`Saved`）は、その間に読み直したら書かない（読み直すは「保存しない」）。
/// 取っておいた番号で立て直しもしない。読み直していなければ、これまでどおり書く
#[test]
fn a_save_still_on_the_way_is_dropped_after_reload() {
    let (mut core, log, _db) = rig("reload-saving", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    let old = core.slots[0].serial;
    let ua = uids(&core, "dev-a")[0];
    core.add(0, B, PB, Instant::now()).unwrap();
    let (id, _) = last_sent(&log, 0);
    replied(&mut core, 0, id, Err(ReqError::Timeout));
    let reserved = core.slots[0].serial;
    assert_eq!(log.lock().unwrap().stopped.last(), Some(&(0, old, "dev-a".to_string(), After::Restart(reserved))));
    core.reload(0, Instant::now()).unwrap();
    let spawned = log.lock().unwrap().spawned.len();
    core.on_msg(PlugMsg::Saved { slot: 0, serial: old, key: "dev-a".into(), states: vec![saved(0, A, "dGlj", ua)], then: After::Restart(reserved) }, Instant::now());
    assert_eq!(state_of(&core, "dev-a", 0), None, "読み直したあとに届いた古い子の状態は書かない");
    assert_eq!(log.lock().unwrap().spawned.len(), spawned, "取っておいた番号で立て直さない");
    assert_eq!(core.stopping(), 0);
    assert!(core.saving.is_empty() && core.discard.is_empty());
    // 読み直していなければ書く（同じ流れで、読み直さずに Saved が届く）
    let (mut core, log, _db) = rig("saving-kept", &[("dev-a", vec![item(A, PA)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0)], 0);
    let old = core.slots[0].serial;
    let ua = uids(&core, "dev-a")[0];
    core.add(0, B, PB, Instant::now()).unwrap();
    let (id, _) = last_sent(&log, 0);
    replied(&mut core, 0, id, Err(ReqError::Timeout));
    let reserved = core.slots[0].serial;
    core.on_msg(PlugMsg::Saved { slot: 0, serial: old, key: "dev-a".into(), states: vec![saved(0, A, "dGlj", ua)], then: After::Restart(reserved) }, Instant::now());
    assert_eq!(state_of(&core, "dev-a", 0), Some(blob("dGlj")));
    assert!(core.saving.is_empty() && core.discard.is_empty());
}

// ---- B9：プラグインの側で切り替えたバイパス（3.8。作者の決定 2026-12-05） ----

/// 札付きの報告で、切っているか（`has` はバイパスの値を持つか）
fn rep_bypass(cid: &str, uid: u64, has: bool, bypass: bool) -> PluginReport {
    PluginReport { has_bypass: has, bypass, ..report_u(cid, PluginStatus::Active, 0, uid) }
}

/// 見た目の行ごとの「切っているか」
fn bypass_of(core: &Core) -> Vec<bool> {
    core.view().slots[0].as_ref().unwrap().items.iter().map(|i| i.bypass).collect()
}

/// 保存した並びの「切っているか」
fn saved_bypass(db: &Db) -> Vec<bool> {
    store::load_all(db).doc.chain("dev-a").iter().map(|c| c.bypass).collect()
}

/// プラグインの画面でバイパスを切り替えた（子の並びの知らせの `bypass`）：並びの印に写して保存し、見た目を送る。
/// 子へは何も送らない（往復しない）。バイパスの値を持たないプラグインの報告は写さない。並びの返事の報告も同じ
#[test]
fn a_bypass_switched_in_the_plugin_is_saved_and_shown() {
    let (mut core, log, db) = rig("plugin-bypass", &[("dev-a", vec![item(A, PA), item(B, PB)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0), report(B, PluginStatus::Active, 0)], 0);
    let [ua, ub] = uids(&core, "dev-a")[..] else { panic!() };
    let _ = core.drain();
    let sent = log.lock().unwrap().sent.len();
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ua, true, true), rep_bypass(B, ub, false, true)] });
    assert_eq!(bypass_of(&core), vec![true, false], "B has no bypass parameter, so its report is not copied");
    assert_eq!(saved_bypass(&db), vec![true, false], "saved");
    let out = core.drain();
    assert!(
        out.iter().any(|o| matches!(o, HubOut::View(v) if v.slots[0].as_ref().unwrap().items[0].bypass)),
        "the view goes to the screen"
    );
    assert_eq!(log.lock().unwrap().sent.len(), sent, "nothing goes back to the child");
    // 戻すと外れる
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ua, true, false), rep_bypass(B, ub, false, false)] });
    assert_eq!(bypass_of(&core), vec![false, false]);
    assert_eq!(saved_bypass(&db), vec![false, false]);
    // 並べ替えの返事に載った値も写す（札で引く）
    core.move_item(0, 0, 1).unwrap();
    let (id, _) = last_sent(&log, 0);
    replied(&mut core, 0, id, Ok(FromChild::Chain { id, latency: 0, plugins: vec![rep_bypass(B, ub, false, false), rep_bypass(A, ua, true, true)] }));
    assert_eq!(bypass_of(&core), vec![false, true]);
    assert_eq!(saved_bypass(&db), vec![false, true]);
    assert_eq!(log.lock().unwrap().sent.len(), sent + 1, "only the move was sent");
}

/// 並べ替え・外すの最中に届いた報告は札で引く（B50 と同じ）：古い並びの位置の値を、別の行に書かない。外したもの・札の無い
/// もの・CID の合わないものは書かない
#[test]
fn a_plugin_side_bypass_lands_on_its_own_row_across_a_move_and_remove() {
    let (mut core, _log, db) = twin_rig("twin-bypass");
    let [ux, uy] = uids(&core, "dev-a")[..] else { panic!() };
    core.move_item(0, 0, 1).unwrap();
    assert_eq!(uids(&core, "dev-a"), vec![uy, ux]);
    // 子が並べ替えを処理する前に、古い並び（x, y）で x が切られたと書いた
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ux, true, true), rep_bypass(A, uy, true, false)] });
    assert_eq!(bypass_of(&core), vec![false, true], "x の行（位置 1）に書く");
    // x を外したあとに届いた、外す前の報告（x が位置 0）
    core.remove(0, 1).unwrap();
    assert_eq!(uids(&core, "dev-a"), vec![uy]);
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ux, true, true), rep_bypass(A, uy, true, false)] });
    assert_eq!(bypass_of(&core), vec![false], "外したものの値は書かない");
    // 札の無い報告・CID の合わない報告は書かない
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, 0, true, true)] });
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(B, uy, true, true)] });
    assert_eq!(bypass_of(&core), vec![false]);
    assert_eq!(saved_bypass(&db), vec![false]);
}

/// 本体の「一時的に切る」は今までどおり：頼んで返事を待っている間に届いた報告（子が頼みを済ませる前に書いた値）では
/// 戻さない。素早く何度押しても最後に押した値に落ち着く。返事のあとの報告は子の今の値なので写す。どれも子へ送り返さない。
/// 待っているのは頼んだ札だけで、ほかの札の報告は写す
#[test]
fn the_hosts_own_bypass_is_not_undone_by_an_earlier_report_and_does_not_bounce() {
    let (mut core, log, db) = rig("bypass-order", &[("dev-a", vec![item(A, PA), item(B, PB)])]);
    core.set_outputs(keys(Some("dev-a"), None), Instant::now());
    bring_up(&mut core, &log, 0, vec![report(A, PluginStatus::Active, 0), report(B, PluginStatus::Active, 0)], 0);
    let [ua, ub] = uids(&core, "dev-a")[..] else { panic!() };
    // 素早く3回（切る・戻す・切る）
    let mut ids = vec![];
    for on in [true, false, true] {
        core.set_bypass(0, 0, on).unwrap();
        let (id, req) = last_sent(&log, 0);
        assert_eq!(req, Request::SetBypass { index: 0, on });
        ids.push(id);
    }
    let sent = log.lock().unwrap().sent.len();
    // 子が頼みを済ませる前に書いた報告（A は切っていない）。B はプラグインの側で切られた
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ua, true, false), rep_bypass(B, ub, true, true)] });
    assert_eq!(bypass_of(&core), vec![true, true], "A は本体の値のまま・B は写す");
    replied(&mut core, 0, ids[0], Ok(FromChild::Done { id: ids[0] }));
    // 2つ目と3つ目の返事の前に書かれた報告（2つ目を済ませたところ）
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ua, true, false), rep_bypass(B, ub, true, true)] });
    assert_eq!(bypass_of(&core), vec![true, true]);
    replied(&mut core, 0, ids[1], Ok(FromChild::Done { id: ids[1] }));
    replied(&mut core, 0, ids[2], Ok(FromChild::Done { id: ids[2] }));
    assert_eq!(bypass_of(&core), vec![true, true], "最後に押した値");
    assert_eq!(saved_bypass(&db), vec![true, true]);
    // 返事のあとの報告：子の今の値（同じ）。何も変わらず、送り返さない
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ua, true, true), rep_bypass(B, ub, true, true)] });
    assert_eq!(bypass_of(&core), vec![true, true]);
    // そのあとプラグインの画面で戻した
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ua, true, false), rep_bypass(B, ub, true, true)] });
    assert_eq!(bypass_of(&core), vec![false, true]);
    assert_eq!(saved_bypass(&db), vec![false, true]);
    assert_eq!(log.lock().unwrap().sent.len(), sent, "no SetBypass goes back to the child for a report");
    // 返事が時間切れでも、待つのはやめる（そのあとの報告は写す）
    core.set_bypass(0, 1, false).unwrap();
    let (id, _) = last_sent(&log, 0);
    replied(&mut core, 0, id, Err(ReqError::Timeout));
    ev(&mut core, 0, ChildEvent::ChainChanged { latency: 0, plugins: vec![rep_bypass(A, ua, true, false), rep_bypass(B, ub, true, true)] });
    assert_eq!(bypass_of(&core), vec![false, true]);
}
