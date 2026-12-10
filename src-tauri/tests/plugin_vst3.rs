//! プラグイン（VST3）の3段目の結合テスト（docs\プラグイン_仕様.md 10.2）。
//!
//! リポジトリの中の試験用のプラグイン（`test-plugins\`）を組んで束（.vst3）にし、本物の子（`--pl-plugin-host`）に
//! 読ませる。**デバイスは開かない・音は鳴らさない**（出力の代わりに `audio::plugin_testkit` が出力の輪を読む）。
//! （例外：`plays_through_the_chain_to_a_named_device` だけは、環境変数 `PL_B13_DEVICE`・`PL_B13_WAV` を入れたときに限り、
//! 名前の合うデバイスを1つ開いて鳴らす。入れなければ何もしない。開発台帳の B13 の確かめ。
//! `two_outputs_stay_in_step_through_plugin_latency` も、`PL_SYNC8_DEVICES` を入れたときに限り、出力を2つ開いて小さなクリックを鳴らし、
//! そのループバックを録る。仕様 10.3 の8 を画面を使わずに確かめるもの）
//! 子は Tauri・DB・ログのファイルを通らないので、データのフォルダと動いている PL Player には触らない。
//! プラグインの画面とダイアログのテストは、この PC の画面に窓を短く出す（テストが閉じる）。
//!
//! # 走らせ方（`src-tauri` のフォルダで）
//!
//! ```text
//! cargo test --offline --features test-support --test plugin_vst3 -- --ignored --test-threads=1
//! ```
//!
//! 最初のテストが `test-plugins` を `cargo build --offline --locked --release` で組み、
//! `test-plugins\target\bundles\PL Test Fx.vst3\Contents\x86_64-win\` に本体（`PL Test Fx.vst3`）と相方の DLL
//! （`pl_test_companion.dll`）を並べる。どれも `#[ignore]`。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use pl_player_lib::audio::plugin_link::{BlockHead, PluginLink, PluginPort, WakeSource};
use pl_player_lib::audio::plugin_testkit::{LaneRig, ThreadRig, GATE, SONG_FRAMES};
use pl_player_lib::plugins::supervisor::{Child, ChildEvent, ReqError, StopReason, Supervisor};
use pl_player_lib::plugins::wire::{b64_decode, b64_encode, FailReason, FromChild, PluginReport, PluginSpec, PluginStatus, Request, StateBlob};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LoadLibraryW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, FindWindowExW, GetClientRect, GetDlgCtrlID, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    PostMessageW,
    ShowWindow, SW_MINIMIZE, SW_RESTORE, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WS_OVERLAPPEDWINDOW,
};

const RATE: u32 = 48_000;
const A: &[u8; 16] = b"PLTestFxA_Proc01";
const B: &[u8; 16] = b"PLTestFxB_Single";
const MONO: &[u8; 16] = b"PLTestMono_Only1";
const NOBODY: &[u8; 16] = b"PLTestFxZ_Nobody";
const HUGE: &[u8; 16] = b"PLTestHugeL_0001";
const PICKY: &[u8; 16] = b"PLTestPicky_0001";
const BIG: &[u8; 16] = b"PLTestBigState01";
const SLOW: &[u8; 16] = b"PLTestSlowLoad01";

// 試験用のプラグインの値（test-plugins\fx\src\lib.rs の頭の表）
const P_GAIN: u32 = 0;
const P_LATENCY: u32 = 1;
const P_ECHO_GAIN: u32 = 2;
const P_CRASH: u32 = 4;
const P_HANG: u32 = 5;
const P_BLOCK_UI: u32 = 6;
const P_SPAM: u32 = 7;

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pl-player"))
}

/// 試験用のプラグインを組んで束にする（テストの処理で1回）
fn bundle() -> PathBuf {
    static B: OnceLock<PathBuf> = OnceLock::new();
    B.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("test-plugins");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let st = Command::new(cargo)
            .args(["build", "--offline", "--locked", "--release"])
            .current_dir(&root)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .status()
            .expect("run cargo for the test plugin");
        assert!(st.success(), "building the test plugin failed");
        let rel = root.join("target").join("release");
        let b = root.join("target").join("bundles").join("PL Test Fx.vst3");
        let dir = b.join("Contents").join("x86_64-win");
        std::fs::create_dir_all(&dir).unwrap();
        // 中身が同じなら写さない（試し用の exe が束を読み込んでいる間は、上書きできない。中身が違えばそのまま落とす）
        let put = |from: PathBuf, to: PathBuf| {
            if std::fs::read(&to).ok() != Some(std::fs::read(&from).unwrap()) {
                std::fs::copy(&from, &to).unwrap();
            }
        };
        put(rel.join("pl_test_fx.dll"), dir.join("PL Test Fx.vst3"));
        put(rel.join("pl_test_companion.dll"), dir.join("pl_test_companion.dll"));
        b
    })
    .clone()
}

fn hex(c: &[u8; 16]) -> String {
    c.iter().map(|b| format!("{b:02X}")).collect()
}

/// コンポーネントの状態（gain は倍率・L と響きの間隔は ms）
fn fx_state(gain: f64, latency_ms: f64, echo_gain: f64, echo_ms: f64, bypass: bool) -> StateBlob {
    let mut b = b"PLTF".to_vec();
    for v in [gain / 2.0, latency_ms / 600.0, echo_gain, echo_ms / 1000.0, bypass as u8 as f64] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    StateBlob { component: b64_encode(&b), controller: None }
}

fn spec(c: &[u8; 16], state: Option<StateBlob>) -> PluginSpec {
    PluginSpec { path: bundle().to_string_lossy().into_owned(), cid: hex(c), bypass: false, strong_reset: false, state, uid: 0 }
}

fn frames_of(ms: f64) -> u32 {
    (ms * RATE as f64 / 1000.0).round() as u32
}

fn start(sup: &Supervisor) -> Child {
    let c = sup.spawn(0, RATE).expect("spawn the plugin host");
    assert!(c.wait_ready(Duration::from_secs(30)), "the plugin host did not get ready");
    c
}

fn ask(c: &Child, r: Request) -> Result<FromChild, ReqError> {
    c.request(r).recv_timeout(Duration::from_secs(60)).expect("no reply at all")
}

fn done(c: &Child, r: Request) {
    let what = format!("{r:?}");
    match ask(c, r) {
        Ok(FromChild::Done { .. }) => {}
        other => panic!("{what}: {other:?}"),
    }
}

fn set(c: &Child, index: u32, param: u32, value: f64) {
    done(c, Request::TestSetParam { index, param, value });
}

/// 並びを読む。L と報告を返す
fn load(c: &Child, plugins: Vec<PluginSpec>) -> (u32, Vec<PluginReport>) {
    match ask(c, Request::LoadChain { plugins }) {
        Ok(FromChild::Chain { latency, plugins, .. }) => (latency, plugins),
        other => panic!("load chain: {other:?}"),
    }
}

fn wait_event(ev: &Receiver<ChildEvent>, within: Duration, mut want: impl FnMut(&ChildEvent) -> bool) -> ChildEvent {
    let end = Instant::now() + within;
    while Instant::now() < end {
        if let Ok(e) = ev.recv_timeout(Duration::from_millis(50)) {
            if want(&e) {
                return e;
            }
        }
    }
    panic!("the event did not come");
}

fn wait_stopped(ev: &Receiver<ChildEvent>, within: Duration) -> StopReason {
    match wait_event(ev, within, |e| matches!(e, ChildEvent::Stopped { .. })) {
        ChildEvent::Stopped { reason, .. } => reason,
        _ => unreachable!(),
    }
}

/// 曲のフレーム i（門から）の左の値
fn song(i: usize) -> f64 {
    10_000.0 + i as f64
}

/// `from` から先が、曲の `scale` 倍（右は符号が逆）
fn assert_song(out: &[f32], from: usize, scale: f64, what: &str) {
    for i in from..out.len() / 2 {
        let (l, r) = (out[2 * i] as f64, out[2 * i + 1] as f64);
        let want = song(i) * scale;
        assert!((l - want).abs() < 1e-2 && (r + want).abs() < 1e-2, "{what}: frame {i}: {l} {r} (want {want})");
    }
}

fn lane(c: &Child, latency: u32, serial: u64, frames: usize) -> Vec<f32> {
    lane_with(c.link(latency, serial).expect("ready"), frames)
}

fn lane_with(link: PluginLink, frames: usize) -> Vec<f32> {
    let mut rig = LaneRig::new(Some(link), 10_000.0);
    assert!(rig.plugin_on());
    let out = rig.collect(frames, Duration::from_secs(30));
    assert!(out.len() >= frames * 2, "only {} frames came back", out.len() / 2);
    assert_eq!(rig.first_frame(), Some(GATE));
    out
}

/// 強いリセットの門（仕様 3.7）の見張り：問い合わせを送った時刻・答えが返った時刻・「動かし直しで無音」の帰りの数
#[derive(Default, Debug)]
struct Asks {
    asked: Option<Instant>,
    answered: Option<Instant>,
    silent: u64,
}

/// 受け渡しの口を包み、強いリセットの門の問い合わせと答えを記録する（本物の口へそのまま渡す）
struct Watched {
    inner: Box<dyn PluginPort>,
    seen: Arc<Mutex<Asks>>,
}

impl PluginPort for Watched {
    fn send(&mut self, head: BlockHead, samples: &[f32]) -> bool {
        let ok = self.inner.send(head, samples);
        if ok && head.probe {
            self.seen.lock().unwrap().asked.get_or_insert_with(Instant::now);
        }
        ok
    }
    fn recv(&mut self, out: &mut Vec<f32>) -> Option<BlockHead> {
        let h = self.inner.recv(out)?;
        let mut s = self.seen.lock().unwrap();
        if h.probe {
            s.answered.get_or_insert_with(Instant::now);
        }
        s.silent += h.silent as u64;
        Some(h)
    }
    fn alive(&self) -> bool {
        self.inner.alive()
    }
    fn wake_handle(&self) -> Option<WakeSource> {
        self.inner.wake_handle()
    }
    fn strong_reset(&self) -> bool {
        self.inner.strong_reset()
    }
}

fn watched(c: &Child, latency: u32, serial: u64) -> (PluginLink, Arc<Mutex<Asks>>) {
    let PluginLink { port, latency, rate, serial, generation } = c.link(latency, serial).expect("ready");
    let seen = Arc::new(Mutex::new(Asks::default()));
    (PluginLink { port: Box::new(Watched { inner: port, seen: seen.clone() }), latency, rate, serial, generation }, seen)
}

fn sound_through_the_child(rig: &mut ThreadRig, what: &str) {
    let mut got = 0;
    for _ in 0..400 {
        got += rig.step().len();
        if got > 0 && rig.running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(got > 0 && rig.plugin_attached(), "{what}: nothing came back through the child");
}

fn keeps_sounding(rig: &mut ThreadRig) -> bool {
    let mut loud = 0;
    for _ in 0..100 {
        loud += rig.step().iter().filter(|v| v.abs() > 1e-4).count();
        if loud > 0 && rig.running() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// `rig` を回しながら待つ
fn pump_for(rig: &mut ThreadRig, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end {
        rig.step();
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------- 窓（子の画面） ----------------

fn top_windows(pid: u32, class: PCWSTR) -> Vec<HWND> {
    titled_windows(pid, class, PCWSTR::null())
}

fn titled_windows(pid: u32, class: PCWSTR, title: PCWSTR) -> Vec<HWND> {
    let mut out = Vec::new();
    let mut after: Option<HWND> = None;
    while let Ok(h) = unsafe { FindWindowExW(None, after, class, title) } {
        if h.is_invalid() {
            break;
        }
        let mut p = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut p)) };
        if p == pid {
            out.push(h);
        }
        after = Some(h);
    }
    out
}

fn child_window(parent: HWND, class: PCWSTR, title: PCWSTR) -> HWND {
    unsafe { FindWindowExW(Some(parent), None, class, title) }.expect("child window")
}

/// 開いたプラグインの画面の、試験用のプラグインの中身の窓とボタン
fn editor_parts(pid: u32, button: PCWSTR) -> (HWND, HWND, HWND) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(&top) = top_windows(pid, w!("PLPlayerPluginEditor")).first() {
            let view = child_window(top, w!("PLTestFxView"), PCWSTR::null());
            let b = child_window(view, w!("BUTTON"), button);
            return (top, view, b);
        }
        assert!(Instant::now() < end, "the editor window did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn click(view: HWND, id: usize, button: HWND) {
    unsafe { PostMessageW(Some(view), WM_COMMAND, WPARAM(id), LPARAM(button.0 as isize)) }.expect("post a click");
}

/// 開いた画面の、文字が `label` のボタンを押す（ボタンの番号は窓から読む。押したのと同じ `WM_COMMAND`）
fn press(pid: u32, label: PCWSTR) {
    let (_, view, b) = editor_parts(pid, label);
    let id = unsafe { GetDlgCtrlID(b) };
    assert!(id > 0, "the button has no id");
    click(view, id as usize, b);
}

/// 画面の中に、文字が `text` の窓（値の文字）が出ている
fn shows(pid: u32, text: PCWSTR) -> bool {
    let (_, view, _) = editor_parts(pid, w!("Dialog"));
    unsafe { FindWindowExW(Some(view), None, w!("STATIC"), text) }.is_ok_and(|h| !h.is_invalid())
}

/// 画面の値の文字が `text` になるまで待つ（押したボタンを、画面が受け取った）
fn wait_shows(pid: u32, text: PCWSTR) {
    let end = Instant::now() + Duration::from_secs(5);
    while !shows(pid, text) {
        assert!(Instant::now() < end, "the editor did not show {}", unsafe { text.to_string() }.unwrap_or_default());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// コンポーネントの状態の値（gain・latency・echo gain・echo time・bypass。どれも 0〜1）
fn fx_values(st: &StateBlob) -> [f64; 5] {
    let b = b64_decode(&st.component).expect("base64");
    assert_eq!((&b[..4], b.len()), (&b"PLTF"[..], 44), "not a test plugin state");
    std::array::from_fn(|i| f64::from_le_bytes(b[4 + 8 * i..12 + 8 * i].try_into().unwrap()))
}

/// 状態を取り、値が `want` になるまで取り直す（5 秒まで）
fn wait_values(c: &Child, index: u32, want: impl Fn(&[f64; 5]) -> bool) -> [f64; 5] {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let v = match ask(c, Request::GetState { index }) {
            Ok(FromChild::States { states, .. }) => fx_values(&states[0].state),
            other => panic!("get state: {other:?}"),
        };
        if want(&v) {
            return v;
        }
        assert!(Instant::now() < end, "the state did not change: {v:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---------------- テスト ----------------

/// 読み込み：束の相方の DLL は LoadLibraryExW で読め、素の LoadLibraryW では読めない（B22）。
/// クラスごとの報告（名前・作り手・版・バイパスの値の有無）・左右にできない・無いクラス・無いファイル
#[test]
#[ignore]
fn loads_the_bundle_and_reports_each_class() {
    let dll = bundle().join("Contents").join("x86_64-win").join("PL Test Fx.vst3");
    let wide: Vec<u16> = dll.as_os_str().encode_wide_z();
    assert!(unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) }.is_err(), "plain LoadLibraryW must not find the companion DLL");
    let h = unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) }
        .expect("LoadLibraryExW with the DLL's folder");
    unsafe {
        let _ = FreeLibrary(h);
    }

    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let mut missing = spec(A, None);
    missing.path = bundle().with_file_name("Nothing Here.vst3").to_string_lossy().into_owned();
    let (latency, r) = load(&c, vec![spec(A, None), spec(B, None), spec(MONO, None), spec(NOBODY, None), missing]);
    assert_eq!(latency, 0);
    let st: Vec<PluginStatus> = r.iter().map(|p| p.status).collect();
    assert_eq!(st, [PluginStatus::Active, PluginStatus::Active, PluginStatus::NotStereo, PluginStatus::NotFound, PluginStatus::NotFound]);
    assert_eq!((r[0].name.as_str(), r[0].vendor.as_str(), r[0].version.as_str()), ("PL Test Fx A", "PL Player test", "0.1.0"));
    assert_eq!(r[0].cid, hex(A));
    assert!(r[0].has_bypass && !r[1].has_bypass);
    assert_eq!(r[2].name, "PL Test Mono");
    assert!(matches!(ask(&c, Request::Status), Ok(FromChild::Status { chain: 5, .. })));
    assert_eq!(ask(&c, Request::OpenEditor { index: 3, title: "x".into(), near: 0 }), Err(ReqError::Failed(FailReason::NotLoaded)));
    assert_eq!(ask(&c, Request::GetState { index: 9 }), Err(ReqError::Failed(FailReason::Invalid)));
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)));
    let idx: Vec<u32> = out.states.iter().map(|s| s.index).collect();
    assert_eq!(idx, [0, 1], "states of the loaded plugins come back on stop");
}

/// 処理：`song_start` の音が門のフレームで鳴る（L 0・10ms・0.5 秒。2つのクラス）。音量。
/// バイパス：値のある A はプラグインが、値の無い B は子が L だけ遅らせて素通りにする
#[test]
#[ignore]
fn sound_passes_at_the_gate_frame_through_vst3() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let mut serial = 0;
    for (cls, ms) in [(A, 0.0), (A, 10.0), (B, 10.0), (A, 500.0), (B, 500.0)] {
        let (latency, r) = load(&c, vec![spec(cls, Some(fx_state(1.0, ms, 0.0, 0.0, false)))]);
        assert_eq!(latency, frames_of(ms), "{ms} ms");
        assert_eq!(r[0].latency, latency);
        serial += 1;
        let out = lane(&c, latency, serial, 2_400);
        assert_song(&out, 0, 1.0, &format!("{} L {ms}", r[0].name));
    }
    for cls in [A, B] {
        for bypass in [false, true] {
            let mut s = spec(cls, Some(fx_state(0.5, 10.0, 0.0, 0.0, false)));
            s.bypass = bypass;
            let (latency, r) = load(&c, vec![s]);
            assert_eq!(r[0].bypass, bypass);
            serial += 1;
            let out = lane(&c, latency, serial, 2_400);
            assert_song(&out, 0, if bypass { 1.0 } else { 0.5 }, &format!("{} bypass {bypass}", r[0].name));
        }
        // 読んだあとに切り替える
        done(&c, Request::SetBypass { index: 0, on: false });
        serial += 1;
        let out = lane(&c, frames_of(10.0), serial, 2_400);
        assert_song(&out, 0, 0.5, "bypass switched off");
    }
    drop(c);
}

/// L の上限（3.6）：前から数えて 0.5 秒を超えた所から後ろは素通りで L に数えない。足すと超えるものは断る。8 つまで
#[test]
#[ignore]
fn latency_cap_passes_the_overflow_through() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let s = |cls, ms| spec(cls, Some(fx_state(1.0, ms, 0.0, 0.0, false)));
    let (latency, r) = load(&c, vec![s(A, 400.0), s(B, 200.0), s(A, 50.0)]);
    assert_eq!(latency, frames_of(400.0));
    let st: Vec<PluginStatus> = r.iter().map(|p| p.status).collect();
    assert_eq!(st, [PluginStatus::Active, PluginStatus::TooLate, PluginStatus::TooLate]);
    match ask(&c, Request::Add { plugin: s(B, 10.0) }) {
        Ok(FromChild::Rejected { plugin, .. }) => assert_eq!(plugin.status, PluginStatus::TooLate),
        other => panic!("add: {other:?}"),
    }
    match ask(&c, Request::Remove { index: 1 }) {
        Ok(FromChild::Chain { latency, plugins, .. }) => {
            assert_eq!(latency, frames_of(450.0));
            assert!(plugins.iter().all(|p| p.status == PluginStatus::Active));
        }
        other => panic!("remove: {other:?}"),
    }
    match ask(&c, Request::Move { from: 1, to: 0 }) {
        Ok(FromChild::Chain { latency, plugins, .. }) => {
            assert_eq!(latency, frames_of(450.0));
            assert_eq!(plugins[0].latency, frames_of(50.0));
        }
        other => panic!("move: {other:?}"),
    }
    match ask(&c, Request::Add { plugin: s(B, 600.0) }) {
        Ok(FromChild::Rejected { plugin, .. }) => assert_eq!(plugin.status, PluginStatus::TooLate),
        other => panic!("add 600 ms: {other:?}"),
    }
    match ask(&c, Request::Add { plugin: s(B, 20.0) }) {
        Ok(FromChild::Chain { latency, plugins, .. }) => {
            assert_eq!(latency, frames_of(470.0));
            assert_eq!(plugins.len(), 3);
        }
        other => panic!("add 20 ms: {other:?}"),
    }
    assert_eq!(ask(&c, Request::LoadChain { plugins: vec![s(B, 0.0); 9] }), Err(ReqError::Failed(FailReason::Full)));
    drop(c);
}

/// 切る（3.7）：新しい門で響きが残らない。強いリセット（作者の決定 2026-12-10 の②）：門で子が動かし直しを終えるまで頭を送らずに
/// 待つので、頭は欠けない（L 0・10・500ms）。子は動かし直しが済んでから答える（UI スレッドを 0.5 秒塞ぐと、答えもそれだけ遅れ、
/// それでも頭は欠けない。この組み立てにはコールバックが無いので、待つのをやめる時は来ない）。強いリセットの無い並びは問わない
#[test]
#[ignore]
fn cut_clears_the_echo_and_strong_reset_keeps_the_head() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let (latency, _) = load(&c, vec![spec(A, Some(fx_state(1.0, 0.0, 0.5, 100.0, false)))]);
    assert_eq!(latency, 0);
    // 繰り返しは z[i] = x[i] + 0.5 z[i − 4800]。2回目の門でも同じ（1回目の響きが残っていれば、頭の 4800 が違う）
    for serial in 1..=2 {
        let out = lane(&c, 0, serial, 9_600);
        let mut z = vec![0f64; 9_600];
        for i in 0..9_600 {
            z[i] = song(i) + if i >= 4_800 { 0.5 * z[i - 4_800] } else { 0.0 };
            let l = out[2 * i] as f64;
            assert!((l - z[i]).abs() < 1e-1, "run {serial}: frame {i}: {l} (want {})", z[i]);
        }
    }
    // 強いリセットの無い並びは問わない
    let (link, seen) = watched(&c, 0, 3);
    lane_with(link, 2_400);
    assert!(seen.lock().unwrap().asked.is_none(), "a chain without a strong reset must not ask");
    // 強いリセット：答えを待ってから頭を送るので、頭から曲が鳴る（前は 20〜130ms ほど無音で始まった。9章の2）
    set(&c, 0, P_ECHO_GAIN, 0.0);
    done(&c, Request::SetStrongReset { index: 0, on: true });
    let mut serial = 4;
    for ms in [0.0, 10.0, 500.0] {
        let mut s = spec(A, Some(fx_state(1.0, ms, 0.0, 0.0, false)));
        s.strong_reset = true;
        let (latency, _) = load(&c, vec![s]);
        serial += 1;
        let (link, seen) = watched(&c, latency, serial);
        let out = lane_with(link, 9_600);
        assert_song(&out, 0, 1.0, &format!("the head after a strong reset (L {ms} ms)"));
        let s = seen.lock().unwrap();
        assert!(s.asked.is_some() && s.answered.is_some(), "L {ms} ms: {s:?}");
        assert_eq!(s.silent, 0, "L {ms} ms: no silent returns once the head waits for the restart");
    }
    // UI スレッドを 0.5 秒塞ぐ：子は動かし直しが済むまで答えず、そのあいだ頭を送らない
    set(&c, 0, P_BLOCK_UI, 0.005);
    std::thread::sleep(Duration::from_millis(100));
    serial += 1;
    let (link, seen) = watched(&c, frames_of(500.0), serial);
    let out = lane_with(link, 9_600);
    assert_song(&out, 0, 1.0, "the head after a strong reset with the UI thread blocked");
    let s = seen.lock().unwrap();
    let waited = s.answered.expect("answered").duration_since(s.asked.expect("asked"));
    assert!(waited >= Duration::from_millis(200), "the answer must wait for the UI thread ({waited:?})");
    assert_eq!(s.silent, 0);
    drop(s);
    assert!(!ev.try_iter().any(|e| matches!(e, ChildEvent::NotResponding(true))));
    drop(c);
}

/// 「強いリセットがある」（3.7・3.13）は、L の上限（3.6）でそのプラグインが外れた・戻ったときも、音を送っていない間に書き直される
/// （検査1回目の指摘2。外れた・戻ったのを処理スレッドが知るのは、起こされたときだけだった）
#[test]
#[ignore]
fn strong_reset_hint_follows_the_latency_cap_while_silent() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let mut strong = spec(A, Some(fx_state(1.0, 50.0, 0.0, 0.0, false)));
    strong.strong_reset = true;
    let (latency, _) = load(&c, vec![spec(A, Some(fx_state(1.0, 400.0, 0.0, 0.0, false))), strong]);
    assert_eq!(latency, frames_of(450.0));
    let link = c.link(latency, 1).expect("ready");
    let hint = |want: bool, what: &str| {
        let end = Instant::now() + Duration::from_secs(2);
        while link.port.strong_reset() != want {
            assert!(Instant::now() < end, "{what}: the hint stayed {}", !want);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    hint(true, "loaded");
    // 前のプラグインの L を 480ms に：合わせて 530ms で上限（500ms）を超え、強いリセットのプラグインが外れる
    let _ = ev.try_iter().count();
    set(&c, 0, P_LATENCY, 480.0 / 600.0);
    match wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. })) {
        ChildEvent::ChainChanged { latency, .. } => assert_eq!(latency, frames_of(480.0)),
        _ => unreachable!(),
    }
    hint(false, "dropped by the latency cap");
    // 戻すと、また入る
    set(&c, 0, P_LATENCY, 400.0 / 600.0);
    match wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. })) {
        ChildEvent::ChainChanged { latency, .. } => assert_eq!(latency, frames_of(450.0)),
        _ => unreachable!(),
    }
    hint(true, "back under the latency cap");
    drop(link);
    drop(c);
}

/// L を途中で変える（3.10）：知らせ（100ms まとめる）が新しい L で届く。レートを変える（3.11）：動かし直して新しい L
#[test]
#[ignore]
fn latency_change_is_announced_and_rate_change_restarts() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    for cls in [A, B] {
        load(&c, vec![spec(cls, None)]);
        set(&c, 0, P_LATENCY, 10.0 / 600.0);
        match wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. })) {
            ChildEvent::ChainChanged { latency, plugins } => {
                assert_eq!(latency, 480);
                assert_eq!(plugins[0].latency, 480);
            }
            _ => unreachable!(),
        }
        assert!(matches!(ask(&c, Request::Latency), Ok(FromChild::Latency { latency: 480, .. })));
    }
    match ask(&c, Request::SetRate { rate: 44_100 }) {
        Ok(FromChild::Latency { latency, .. }) => assert_eq!(latency, 441),
        other => panic!("set rate: {other:?}"),
    }
    assert!(matches!(ask(&c, Request::Status), Ok(FromChild::Status { rate: 44_100, .. })));
    drop(c);
}

/// 状態の出し入れ（5.3）：取る・戻す（音量が戻る）・窓を閉じたら届く・止めるときに届く
#[test]
#[ignore]
fn state_goes_out_and_comes_back() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    load(&c, vec![spec(A, None)]);
    set(&c, 0, P_GAIN, 0.25);
    let st = match ask(&c, Request::GetState { index: 0 }) {
        Ok(FromChild::States { mut states, .. }) => states.remove(0),
        other => panic!("get state: {other:?}"),
    };
    assert_eq!((st.index, st.cid.as_str()), (0, hex(A).as_str()));
    let comp = b64_decode(&st.state.component).unwrap();
    assert_eq!(&comp[..4], b"PLTF");
    assert_eq!(f64::from_le_bytes(comp[4..12].try_into().unwrap()), 0.25);
    assert_eq!(b64_decode(st.state.controller.as_deref().unwrap()).unwrap(), b"PLTC\0\0\0\0");

    // 戻す：音量 0.5 倍で鳴る
    let (latency, _) = load(&c, vec![spec(A, Some(st.state.clone()))]);
    let out = lane(&c, latency, 1, 2_400);
    assert_song(&out, 0, 0.5, "restored state");
    match ask(&c, Request::GetState { index: 0 }) {
        Ok(FromChild::States { states, .. }) => assert_eq!(states[0].state.component, st.state.component),
        other => panic!("get state again: {other:?}"),
    }

    // 窓を開いて × で閉じる：閉じた知らせと状態（開いた回数 1）が届く
    done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
    let (top, _, _) = editor_parts(c.pid(), w!("Dialog"));
    unsafe { PostMessageW(Some(top), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
    wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::EditorClosed(0)));
    match wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::States(_))) {
        ChildEvent::States(s) => assert_eq!(b64_decode(s[0].state.controller.as_deref().unwrap()).unwrap(), b"PLTC\x01\0\0\0"),
        _ => unreachable!(),
    }
    assert!(top_windows(c.pid(), w!("PLPlayerPluginEditor")).is_empty(), "the editor window must be gone");

    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!(out.reason, StopReason::Exited);
    assert_eq!(out.states.len(), 1);
    assert_eq!(out.states[0].state.component, st.state.component);
}

/// 試験用のプラグインの画面のボタン（10.2）：押した値が VST3 の作法（`beginEdit`／`performEdit`／`endEdit`）で
/// ホストへ届き、処理側に効く（処理側の値は、ホストが `inputParameterChanges` で運んだものだけが効く作り）。
/// 2 秒動かなければ状態が本体へ届き、取った状態にも載り、音も変わる。L のボタンは `restartComponent` で新しい L が
/// 知らされる。バイパスの値（A だけ）でプラグインが素通りにする。UI スレッドを塞ぐボタンで返事が遅れる。
/// A（プロセッサとコントローラが別）と B（1つのオブジェクト）。止めると最後の値の状態が返る
#[test]
#[ignore]
fn editor_buttons_reach_the_processor_through_the_host() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let pid = c.pid();
    let mut serial = 0;
    for cls in [A, B] {
        let (latency, _) = load(&c, vec![spec(cls, None)]);
        assert_eq!(latency, 0);
        done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
        wait_shows(pid, w!("x1.00"));
        let _ = ev.try_iter().count();

        // 音量：押して 2 秒動かなければ、子が状態を本体へ送る（5.3）。処理側の値が変わっている
        press(pid, w!("x0.5"));
        wait_shows(pid, w!("x0.50"));
        match wait_event(&ev, Duration::from_secs(6), |e| matches!(e, ChildEvent::States(_))) {
            ChildEvent::States(s) => assert_eq!(fx_values(&s[0].state)[0], 0.25),
            _ => unreachable!(),
        }

        // L：コントローラが restartComponent(kLatencyChanged) を呼び、子が動かし直して新しい L を知らせる
        press(pid, w!("100 ms"));
        let latency = match wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. })) {
            ChildEvent::ChainChanged { latency, .. } => latency,
            _ => unreachable!(),
        };
        assert_eq!(latency, frames_of(100.0));
        wait_shows(pid, w!("100 ms"));

        // 響き：2つの値（間隔・戻り）が処理側に届く
        press(pid, w!("Echo on"));
        wait_shows(pid, w!("0.60, every 300 ms"));
        let v = wait_values(&c, 0, |v| v[2] > 0.0 && v[3] > 0.0);
        assert_eq!(v[..4], [0.25, 100.0 / 600.0, 0.6, 0.3]);

        // 音：響きを切ると、0.5 倍・L 100ms で門のフレームから鳴る
        press(pid, w!("Echo off"));
        wait_values(&c, 0, |v| v[2] == 0.0);
        serial += 1;
        let out = lane(&c, latency, serial, 2_400);
        assert_song(&out, 0, 0.5, "gain x0.5 from the editor");

        if cls == A {
            // バイパスの値：プラグインが L だけ遅らせて素通りにする（音量は効かない）
            press(pid, w!("Bypass on"));
            wait_values(&c, 0, |v| v[4] == 1.0);
            serial += 1;
            let out = lane(&c, latency, serial, 2_400);
            assert_song(&out, 0, 1.0, "bypass from the editor");
            press(pid, w!("Bypass off"));
            wait_values(&c, 0, |v| v[4] == 0.0);
        } else {
            let (_, view, _) = editor_parts(pid, w!("Dialog"));
            let found = unsafe { FindWindowExW(Some(view), None, w!("BUTTON"), w!("Bypass on")) };
            assert!(found.map_or(true, |h| h.is_invalid()), "B has no bypass parameter, so no bypass button");
            assert!(shows(pid, w!("(no bypass parameter)")));
        }

        // UI スレッドを 3 秒塞ぐ：その間の頼みは返事が遅れ、明けたら返る（音が止まらないことは別のテスト）
        press(pid, w!("Block 3 s"));
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        let rx = c.request(Request::Status);
        assert!(rx.recv_timeout(Duration::from_millis(1_000)).is_err(), "the UI thread was not blocked");
        assert!(matches!(rx.recv_timeout(Duration::from_secs(10)), Ok(Ok(FromChild::Status { .. }))));
        assert!(t.elapsed() >= Duration::from_millis(2_000), "the block was too short: {:?}", t.elapsed());
        assert!(!c.is_stopped());
        done(&c, Request::CloseEditor { index: 0 });
    }
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)));
    assert_eq!(out.states.len(), 1);
    assert_eq!(fx_values(&out.states[0].state), [0.25, 100.0 / 600.0, 0.0, 0.3, 0.0]);
}

/// 画面の「Bypass」の行の値の文字（コントローラの今の値。on / off）。行の名前と同じ高さの、もう1つの文字の窓
fn bypass_shown(pid: u32) -> String {
    let (_, view, _) = editor_parts(pid, w!("Dialog"));
    let label = unsafe { FindWindowExW(Some(view), None, w!("STATIC"), w!("Bypass")) }.expect("the Bypass row");
    let top = window_rect(label).top;
    let mut after: Option<HWND> = None;
    while let Ok(h) = unsafe { FindWindowExW(Some(view), after, w!("STATIC"), PCWSTR::null()) } {
        if h.is_invalid() {
            break;
        }
        after = Some(h);
        if h != label && window_rect(h).top == top {
            let mut buf = [0u16; 64];
            let n = unsafe { GetWindowTextW(h, &mut buf) };
            return String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        }
    }
    panic!("the Bypass row has no value");
}

fn wait_bypass_shown(pid: u32, want: &str) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let now = bypass_shown(pid);
        if now == want {
            return;
        }
        assert!(Instant::now() < end, "the editor shows bypass {now} (want {want})");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 並びの知らせ（`ChainChanged`）を待って、報告を返す
fn chain_notice(ev: &Receiver<ChildEvent>) -> Vec<PluginReport> {
    match wait_event(ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. })) {
        ChildEvent::ChainChanged { plugins, .. } => plugins,
        _ => unreachable!(),
    }
}

/// B9（3.8。作者の決定 2026-12-05「プラグインの側を正にする」）：
/// - 読み込み：保存してある「切っているか」（切っていない）が、戻した状態のバイパスの値（切っている）より後に効く
/// - プラグインの画面の「Bypass on」（`performEdit`）で、子が並びの知らせで今の値を札付きで送る。音も切れる
/// - 本体の「一時的に切る」（`SetBypass`）は画面の値も変え、知らせは返ってこない（往復しない）
/// - 素早く何度押しても、最後に届く知らせは最後に押した値
/// - プラグインが自分のプリセットを読んだ形（コントローラの値だけ変えて `restartComponent(kParamValuesChanged)`）も、
///   子がコントローラの値を読み直して知らせる
#[test]
#[ignore]
fn bypass_switched_in_the_plugin_is_reported_to_the_host() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let pid = c.pid();
    let mut a = spec(A, Some(fx_state(0.5, 0.0, 0.0, 0.0, true)));
    a.uid = 7;
    let mut b = spec(B, None);
    b.uid = 8;
    let (latency, r) = load(&c, vec![a, b]);
    assert_eq!(latency, 0);
    assert_eq!((r[0].uid, r[0].has_bypass, r[0].bypass, r[1].uid, r[1].bypass), (7, true, false, 8, false));
    // A が 0.5 倍・B が 1 倍（A を切っていれば 1 倍になる）
    let out = lane(&c, 0, 1, 2_400);
    assert_song(&out, 0, 0.5, "the saved mark (not bypassed) wins over the restored state (bypassed)");
    done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
    wait_bypass_shown(pid, "off");
    let _ = ev.try_iter().count();

    // プラグインの画面で切る
    press(pid, w!("Bypass on"));
    let p = chain_notice(&ev);
    assert_eq!((p[0].uid, p[0].bypass, p[1].uid, p[1].bypass), (7, true, 8, false));
    let out = lane(&c, 0, 2, 2_400);
    assert_song(&out, 0, 1.0, "bypassed from the editor");

    // 本体の「一時的に切る」で戻す：画面の値も戻り、知らせは返ってこない
    done(&c, Request::SetBypass { index: 0, on: false });
    wait_bypass_shown(pid, "off");
    std::thread::sleep(Duration::from_millis(600));
    assert!(!ev.try_iter().any(|e| matches!(e, ChildEvent::ChainChanged { .. })), "the host's own switch must not come back");
    let out = lane(&c, 0, 3, 2_400);
    assert_song(&out, 0, 0.5, "switched back by the host");

    // 素早く何度も：最後に届く知らせは最後に押した値（切る）
    for label in [w!("Bypass on"), w!("Bypass off"), w!("Bypass on"), w!("Bypass off"), w!("Bypass on")] {
        press(pid, label);
    }
    // 知らせを 2 秒集める（100ms でまとめるので、1つにまとまることも、いくつかに分かれることもある）
    let mut last = None;
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        if let Ok(ChildEvent::ChainChanged { plugins, .. }) = ev.recv_timeout(Duration::from_millis(50)) {
            last = Some((plugins[0].uid, plugins[0].bypass));
        }
    }
    assert_eq!(last, Some((7, true)), "the last notice must carry the last value");
    wait_bypass_shown(pid, "on");

    // プラグインが自分のプリセットを読んだ形：performEdit なしで restartComponent(kParamValuesChanged)
    press(pid, w!("Preset bypass"));
    wait_bypass_shown(pid, "off");
    let p = chain_notice(&ev);
    assert_eq!((p[0].uid, p[0].bypass), (7, false), "the host re-reads the controller");
    press(pid, w!("Preset bypass"));
    let p = chain_notice(&ev);
    assert_eq!((p[0].uid, p[0].bypass), (7, true));

    // 報告（並びの返事）にも今の値が載る
    match ask(&c, Request::Move { from: 0, to: 1 }) {
        Ok(FromChild::Chain { plugins, .. }) => assert_eq!((plugins[1].uid, plugins[1].bypass, plugins[0].bypass), (7, true, false)),
        other => panic!("move: {other:?}"),
    }
    done(&c, Request::CloseEditor { index: 1 });
    drop(c);
}

/// プラグインの画面のボタンでモーダルのダイアログを出している間も、制御の文が届き、音が続く。
/// プラグインを壊す頼み（外す）は、ダイアログが閉じるまで待つ。
/// 穴（開発台帳の B14）：どこにも許さない（ダイアログは子の UI スレッドを止めるだけで、音の処理は止めない。
/// 外す頼みが待っている間も音は続く。外し終えたあとは回さない）
#[test]
#[ignore]
fn editor_dialog_keeps_control_and_sound_alive() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let (latency, _) = load(&c, vec![spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false)))]);
    let mut rig = ThreadRig::new(Some(c.link(latency, 1).expect("ready")));
    sound_through_the_child(&mut rig, "dialog");
    done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
    // 2回目は前に出すだけ
    done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
    assert_eq!(top_windows(c.pid(), w!("PLPlayerPluginEditor")).len(), 1);
    let (_, view, button) = editor_parts(c.pid(), w!("Dialog"));
    click(view, 1, button);
    let end = Instant::now() + Duration::from_secs(5);
    let dialog = loop {
        if let Some(&d) = titled_windows(c.pid(), w!("#32770"), w!("PL Test Fx")).first() {
            break d;
        }
        assert!(Instant::now() < end, "the dialog did not appear");
        rig.step();
        std::thread::sleep(Duration::from_millis(10));
    };
    let t = Instant::now();
    assert!(matches!(ask(&c, Request::Status), Ok(FromChild::Status { chain: 1, .. })));
    set(&c, 0, P_GAIN, 0.5);
    assert!(t.elapsed() < Duration::from_secs(2), "control was slow while the dialog was up");
    assert!(keeps_sounding(&mut rig) && rig.plugin_attached());
    // 外す頼みは、ダイアログの間は待つ
    let rx = c.request(Request::Remove { index: 0 });
    pump_for(&mut rig, Duration::from_millis(500));
    assert!(rx.try_recv().is_err(), "a plugin was removed while its dialog was up");
    unsafe { PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
    match rx.recv_timeout(Duration::from_secs(10)).expect("remove reply") {
        Ok(FromChild::Chain { latency: 0, plugins, .. }) => assert!(plugins.is_empty()),
        other => panic!("remove: {other:?}"),
    }
    assert!(top_windows(c.pid(), w!("PLPlayerPluginEditor")).is_empty(), "removing a plugin closes its window");
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)));
}

fn window_rect(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.expect("window rect");
    r
}

/// 4段目のあとの直し：本体の窓のハンドルを付けて画面を開くと、子はその窓のある画面の、その窓の真ん中に窓を置く（作業領域からはみ出さない）。
/// 本体の窓の代わりに、このテストの処理が作った見えない窓を渡す（座標はどちらの処理も同じ物差しで読む）。
/// 渡した窓が無くなっていても開ける（Windows の既定の位置）。複数の画面の場合は画面で確かめる（10.3 の3）
#[test]
#[ignore]
fn editor_opens_over_the_main_window() {
    let main = unsafe {
        CreateWindowExW(WINDOW_EX_STYLE::default(), w!("STATIC"), w!("PL Test main"), WS_OVERLAPPEDWINDOW, 240, 160, 900, 600, None, None, None, None)
    }
    .expect("a stand-in for the main window");
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    load(&c, vec![spec(A, None), spec(B, None)]);
    done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: main.0 as usize as u64 });
    let (top, _, _) = editor_parts(c.pid(), w!("Dialog"));
    let ed = window_rect(top);
    let m = window_rect(main);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    assert!(unsafe { GetMonitorInfoW(MonitorFromWindow(main, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool());
    let work = mi.rcWork;
    let (w, h) = (ed.right - ed.left, ed.bottom - ed.top);
    let fit = |c: i32, size: i32, lo: i32, hi: i32| (c - size / 2).min(hi - size).max(lo);
    let want = (fit((m.left + m.right) / 2, w, work.left, work.right), fit((m.top + m.bottom) / 2, h, work.top, work.bottom));
    assert_eq!((ed.left, ed.top), want, "the editor sits over the main window {m:?} (work area {work:?})");
    // 2回目（出ている窓を前に出す）は動かさない
    done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: main.0 as usize as u64 });
    assert_eq!(window_rect(top), ed);
    // 渡した窓が無くなっていても開ける
    unsafe { DestroyWindow(main) }.expect("destroy the stand-in");
    done(&c, Request::OpenEditor { index: 1, title: "PL Test B".into(), near: main.0 as usize as u64 });
    let end = Instant::now() + Duration::from_secs(5);
    while top_windows(c.pid(), w!("PLPlayerPluginEditor")).len() < 2 {
        assert!(Instant::now() < end, "the second editor did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!(out.reason, StopReason::Exited);
}

/// プラグインが落ちる（処理の中・画面のボタン）・処理で固まる（2 秒）と、素通りに戻って鳴り続ける。
/// 処理の中で落ちる・固まるは、ホストの頼み（`TestSetParam`）と、画面のボタン（ホストの `performEdit` を通る）の両方。
/// 穴（開発台帳の B14）：落とす前のプラグインを通した鳴りと、素通りに戻ったあとの鳴りには出てはいけない。
/// 出てよいのは、落とす・固める操作から受け渡しが外れるまでだけ（子が帰りを返さないので、出力の輪が空になる。
/// 固まったときは 2 秒待ってから外す。外れたら輪を空にして門を開け直すので、穴は出ない）
#[test]
#[ignore]
fn plugin_crash_and_hang_fall_back_to_passthrough() {
    for case in ["process crash", "ui crash", "hang", "process crash from the editor", "hang from the editor"] {
        let sup = Supervisor::with_exe(exe()).unwrap();
        let c = start(&sup);
        let ev = c.events();
        let (latency, _) = load(&c, vec![spec(B, Some(fx_state(1.0, 10.0, 0.0, 0.0, false)))]);
        let mut rig = ThreadRig::new(Some(c.link(latency, 1).expect("ready")));
        sound_through_the_child(&mut rig, case);
        pump_for(&mut rig, Duration::from_millis(200));
        // ここから外れるまでは穴を許す（画面を開く間は回さないので、許す区間に入るのは落とす・固める操作のあとの分だけ）
        rig.allow_holes(case);
        let t0 = Instant::now();
        match case {
            "process crash" => set(&c, 0, P_CRASH, 1.0),
            "hang" => set(&c, 0, P_HANG, 1.0),
            "ui crash" => {
                done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
                let (_, view, button) = editor_parts(c.pid(), w!("Crash"));
                click(view, 2, button);
            }
            _ => {
                done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
                press(c.pid(), if case.starts_with("hang") { w!("Hang in process") } else { w!("Crash in process") });
            }
        }
        while rig.plugin_attached() {
            assert!(t0.elapsed() < Duration::from_secs(8), "{case}: still attached");
            rig.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        // 外れた：ここから先は穴を許さない
        rig.forbid_holes();
        let took = t0.elapsed();
        let reason = wait_stopped(&ev, Duration::from_secs(5));
        if case.starts_with("hang") {
            assert_eq!(reason, StopReason::Hung, "{case}");
            assert!(took >= Duration::from_millis(1_900), "stopped too early: {took:?}");
            // 2 秒返さなければ輪は空になる（穴を数える仕組みが生きていることの確かめ）
            assert!(rig.allowed_holes() > 0, "{case}: a hung plugin must leave holes before it is dropped");
        } else {
            assert_eq!(reason, StopReason::Crashed, "{case}");
        }
        assert!(keeps_sounding(&mut rig) && !rig.plugin_attached(), "{case}: playback did not continue");
        // 入り直したあとの鳴りにも穴が無い
        pump_for(&mut rig, Duration::from_millis(300));
    }
}

/// UI スレッドが塞がっても音は止まらない（3.9）。ずっと塞がった所へ強いリセットが来ると、1 秒で「応答していません」、
/// 10 秒で子を止めて素通りになる。
/// 穴（開発台帳の B14）：3 秒塞ぐほうは、どこにも許さない（UI スレッドを塞いでも音の処理は止まらない）。
/// ずっと塞ぐほうも、強いリセットで無音が続く間は許さない（子の音の処理は無音の帰りを返し続ける。穴ではない）。
/// 出てよいのは、子を止める期限が近づいてから（下のテストが止まったのを認める 9 秒から）受け渡しが外れるまでだけ
/// （止められた子は帰りを返さないので、外れるまで出力の輪が空になりうる）。外れたあとは許さない
#[test]
#[ignore]
fn blocked_ui_thread_does_not_stop_sound() {
    {
        let sup = Supervisor::with_exe(exe()).unwrap();
        let c = start(&sup);
        let (latency, _) = load(&c, vec![spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false)))]);
        let mut rig = ThreadRig::new(Some(c.link(latency, 1).expect("ready")));
        sound_through_the_child(&mut rig, "blocked ui");
        set(&c, 0, P_BLOCK_UI, 0.03);
        let t = Instant::now();
        // 塞ぐのはタイマー（WM_TIMER は後回しのメッセージ）なので、始まるまで少し待つ
        pump_for(&mut rig, Duration::from_millis(200));
        let rx = c.request(Request::Status);
        pump_for(&mut rig, Duration::from_millis(300));
        assert!(rx.try_recv().is_err(), "the UI thread was not blocked");
        // 実時間に合わせて回す（`keeps_sounding` を続けて呼ぶと、テストの時刻が子より先へ進みすぎる）
        // テストの音源は 3 秒なので、塞いでいる間の初めの 1.2 秒を見る
        for _ in 0..6 {
            pump_for(&mut rig, Duration::from_millis(200));
            assert!(keeps_sounding(&mut rig) && rig.plugin_attached(), "sound stopped while the UI thread was blocked");
        }
        let mut reply = None;
        while reply.is_none() {
            assert!(t.elapsed() < Duration::from_secs(10), "no reply after the block");
            rig.step();
            reply = rx.recv_timeout(Duration::from_millis(10)).ok();
        }
        assert!(matches!(reply, Some(Ok(FromChild::Status { .. }))));
        assert!(t.elapsed() >= Duration::from_secs(2));
        assert!(!c.is_stopped() && rig.plugin_attached());
    }
    {
        let sup = Supervisor::with_exe(exe()).unwrap();
        let c = start(&sup);
        let ev = c.events();
        let mut s = spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false)));
        s.strong_reset = true;
        let (latency, _) = load(&c, vec![s]);
        let mut rig = ThreadRig::new(Some(c.link(latency, 1).expect("ready")));
        sound_through_the_child(&mut rig, "blocked forever");
        set(&c, 0, P_BLOCK_UI, 1.0);
        std::thread::sleep(Duration::from_millis(200));
        // 新しい門（切る）で強いリセット：UI スレッドが済ませないので答えが来ない。Lane はコールバックが門に近づいたら待つのをやめて
        // 送り（3.7）、頭から無音の帰りが続く（穴にはならない。9 秒までは穴を許さない）。1 秒・10 秒は今までどおり
        drop(rig);
        let mut rig = ThreadRig::new(Some(c.link(latency, 2).expect("ready")));
        let t0 = Instant::now();
        let mut warned = None;
        let mut stopped = None;
        while stopped.is_none() {
            assert!(t0.elapsed() < Duration::from_secs(20), "the child was not stopped");
            if t0.elapsed() >= Duration::from_secs(9) {
                rig.allow_holes("the stalled child is about to be stopped");
            }
            rig.step();
            for e in ev.try_iter() {
                match e {
                    ChildEvent::NotResponding(true) if warned.is_none() => warned = Some(t0.elapsed()),
                    ChildEvent::Stopped { reason, .. } => stopped = Some((reason, t0.elapsed())),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let warned = warned.expect("no \"not responding\" before the stop");
        let (reason, at) = stopped.unwrap();
        assert!(warned >= Duration::from_millis(900) && warned < Duration::from_secs(4), "not responding at {warned:?}");
        assert_eq!(reason, StopReason::Stalled);
        assert!(at >= Duration::from_secs(9), "stopped at {at:?}");
        let end = Instant::now() + Duration::from_secs(3);
        while rig.plugin_attached() {
            assert!(Instant::now() < end, "still attached after the stop");
            rig.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        // 外れた：ここから先は穴を許さない
        rig.forbid_holes();
        // 再生は続く（テストの音源は 3 秒なので、ここでは鳴り終わっている。出力の輪へ書き続けていることを見る）
        let mut frames = 0;
        for _ in 0..50 {
            frames += rig.step().len() / 2;
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rig.running() && !rig.plugin_attached() && frames > 0, "playback did not continue");
    }
}

/// 強いリセットの門で子が間に合わない（UI スレッドを 0.5 秒塞ぐ。3.7）：Lane はコールバックが門のフレームを読む前に待つのをやめて
/// 送るので、頭は「動かし直しで無音」の帰りで埋まり、音の穴は出ない（`ThreadRig` は穴を許さない）。塞ぎが明けて動かし直しが済んだら
/// 鳴り始める。1 秒に届かないので「応答していません」は出ない。遅れて届いた答えは捨てる
#[test]
#[ignore]
fn strong_reset_that_misses_the_gate_fills_the_head_with_silence() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let mut s = spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false)));
    s.strong_reset = true;
    let (latency, _) = load(&c, vec![s]);
    set(&c, 0, P_BLOCK_UI, 0.005);
    // 塞ぐのはタイマー（WM_TIMER は後回しのメッセージ）なので、始まるまで少し待つ
    std::thread::sleep(Duration::from_millis(100));
    let (link, seen) = watched(&c, latency, 1);
    let mut rig = ThreadRig::new(Some(link));
    let t0 = Instant::now();
    let mut loud_at = None;
    while loud_at.is_none() {
        assert!(t0.elapsed() < Duration::from_secs(5), "it never resumed after the UI thread was free");
        if rig.step().iter().any(|v| v.abs() > 1e-4) {
            loud_at = Some(t0.elapsed());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let loud_at = loud_at.unwrap();
    assert!(loud_at >= Duration::from_millis(200), "the sound came back before the UI thread was free ({loud_at:?})");
    // 鳴り始めたあとも穴は出ない
    for _ in 0..30 {
        rig.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let s = seen.lock().unwrap();
    assert!(s.asked.is_some(), "the gate must ask");
    assert!(s.silent > 0, "the head must be filled with silent returns while the child restarts");
    assert!(rig.plugin_attached() && rig.running());
    assert!(!ev.try_iter().any(|e| matches!(e, ChildEvent::NotResponding(true))));
    drop(s);
    drop(rig);
    drop(c);
}

/// プラグインが標準出力・標準エラーに書き続けても、制御と音は壊れない。
/// 穴（開発台帳の B14）：どこにも許さない（書き続けても音の処理は止まらない）
#[test]
#[ignore]
fn stdout_spam_does_not_disturb_control() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let (latency, _) = load(&c, vec![spec(B, None)]);
    let mut rig = ThreadRig::new(Some(c.link(latency, 1).expect("ready")));
    sound_through_the_child(&mut rig, "spam");
    set(&c, 0, P_SPAM, 1.0);
    for _ in 0..20 {
        let t = Instant::now();
        assert!(matches!(ask(&c, Request::Status), Ok(FromChild::Status { .. })));
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(keeps_sounding(&mut rig) && rig.plugin_attached());
        pump_for(&mut rig, Duration::from_millis(50));
    }
    set(&c, 0, P_SPAM, 0.0);
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)));
}

/// 曲の終わりの押し出し（3.6）：L 0.5 秒のプラグインを通しても、曲の最後のフレームが欠けずに鳴り、押し出し済みになる
#[test]
#[ignore]
fn song_end_is_pushed_out_through_vst3() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let (latency, _) = load(&c, vec![spec(A, Some(fx_state(1.0, 500.0, 0.0, 0.0, false)))]);
    assert_eq!(latency, 24_000);
    let tail = 4_800usize;
    let start_at = (SONG_FRAMES as usize - tail) as f64;
    let mut rig = LaneRig::ending(Some(c.link(latency, 1).expect("ready")), start_at);
    let mut out = rig.collect(tail + 2_400, Duration::from_secs(30));
    assert!(out.len() >= (tail + 2_400) * 2);
    assert_eq!(rig.first_frame(), Some(GATE));
    for i in 0..tail {
        assert_eq!(out[2 * i], (start_at as usize + i) as f32, "frame {i}");
    }
    assert_eq!(&out[2 * tail..2 * tail + 2], &[0.0, 0.0]);
    // 押し出し済みになるまで回す（曲の終わり＋L まで返る）
    let end = Instant::now() + Duration::from_secs(20);
    while rig.push_out_missing() {
        assert!(Instant::now() < end, "never pushed out");
        out.extend(rig.collect(480, Duration::from_secs(5)));
    }
    drop(c);
}

/// 開発台帳の B13 の確かめ（手で走らせる。**`PL_B13_DEVICE`（再生デバイスの名前の一部）と `PL_B13_WAV`（鳴らす曲）の両方を入れたときだけ動く**。どちらかが無ければ何もせずに通る）。
/// 本物の音声スレッド（`AudioEngine`。起こし役も本物）に本物のデバイスを1つだけ開かせ、試験用のプラグインの並び
/// （B → A（L 10ms・強いリセット）→ Big。作者が穴を見つけたときと同じ）を通して、`PL_B13_WAV` の曲を最後まで鳴らす。
/// 既定のデバイスは開かない（名前の合うものが無ければ何も開かずに失敗する）。仮想ケーブルの入口に流し、
/// 出口を別に録って（ffmpeg など）、穴を数える。耳に届かない出力（仮想ケーブルなど）に流す。
///
/// ```text
/// $env:PL_B13_DEVICE = "CABLE Input"; $env:PL_B13_WAV = "C:/temp/tone.wav"
/// cargo test --offline --features test-support --test plugin_vst3 -- --ignored --exact plays_through_the_chain_to_a_named_device --nocapture
/// ```
#[test]
#[ignore]
fn plays_through_the_chain_to_a_named_device() {
    use pl_player_lib::audio::devices::list_output_devices;
    use pl_player_lib::audio::{AudioEngine, Command as Cmd, Event, OutputSpec};
    let (Ok(want), Ok(wav)) = (std::env::var("PL_B13_DEVICE"), std::env::var("PL_B13_WAV")) else {
        eprintln!("skipped: set PL_B13_DEVICE and PL_B13_WAV to run");
        return;
    };
    let dev = list_output_devices().into_iter().find(|d| d.name.contains(&want)).unwrap_or_else(|| panic!("no output named like {want:?}"));
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let mut a = spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false)));
    a.strong_reset = true;
    let (latency, _) = load(&c, vec![spec(B, None), a, spec(BIG, None)]);
    assert_eq!(latency, frames_of(10.0));
    let eng = AudioEngine::start([Some(OutputSpec { device_id: Some(dev.id.clone()), on: true, delay_ms: 0 }), None, None], [1.0, 0.0, 0.0]);
    let ev = eng.events();
    eng.send(Cmd::SetPlugin { slot: 0, link: Some(c.link(latency, 1).expect("ready")) });
    eng.send(Cmd::Load { path: PathBuf::from(wav), start_ms: 0, play: true, token: 1 });
    let end = Instant::now() + Duration::from_secs(600);
    let mut rate = None;
    loop {
        assert!(Instant::now() < end, "the song did not end");
        match ev.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::OutputOpened { slot: 0, rate: r }) => rate = Some(r),
            Ok(Event::Ended { .. }) => break,
            Ok(Event::Error { error, .. }) => panic!("{error:?}"),
            _ => {}
        }
    }
    println!("played to {:?} at {rate:?} Hz through L {latency}", dev.name);
    assert_eq!(rate, Some(RATE), "the child runs at {RATE} Hz; another rate would bypass the plugins");
    drop(eng);
    drop(c);
}

/// プラグインの仕様 10.3 の8（ずれ）を、画面を使わずに確かめる（手で走らせる。**`PL_SYNC8_DEVICES` を入れたときだけ動く**。
/// 入れなければ何もせずに通る。ほかのテストと一緒に `--ignored` で走っても、デバイスは開かない）。
///
/// 本来は試し用の exe の画面で、2つの出力の片方に試験用のプラグインを入れて行う項目。画面を使えない日に、代わりにこの形にした：
/// 本物の音声スレッド（`AudioEngine`。起こし役も本物）に本物の出力を2つ開かせ、2つ目の出力にだけ本物の子と試験用のプラグイン A
/// （L 10・100・500ms）を付け外しする。L を差し引くのは音声スレッドの Lane（`audio\lane.rs` の `push_returned` が頭の L を捨てる所）なので、
/// 画面と司令塔（`playback::plugin_control`）を通さなくても L の扱いは本物と同じ。付け外しの順も司令塔と同じ
/// （付ける：`SetPluginWait` → `SetPlugin`。外す：`SetPlugin(None)` → `SetPluginWait(None)`）。
/// 画面・司令塔・設定の保存・仮想ケーブルを開いたままにする役（`audio::cable_hold`）は通らない。
///
/// **出力を開いたまま1曲を止めずに鳴らし、その途中で付け外しする**（2026-12-07。前は L ごとに出力を開き直していた）。
/// 曲はクリック（1kHz・5ms・-30 dBFS）を 2 秒おきに並べたもの（テストが記録のフォルダに作り、終わったら消す）。
/// 区間（`PL_SYNC8_RUNS` の1つ）ごとにクリック 10 個。区間の頭のクリックの 1 秒前に付け外しし（付け外しで入り直すのは付ける出力だけ。
/// 付けない出力は鳴り続ける）、頭の1個は落ち着くまでとして捨てて、残りの 9 個を測る（付け外しから最初に測るクリックまで約 3 秒）。
/// プラグインには音量 x0.5 も入れる（付けた出力のクリックが半分の大きさになることで、音が本当にプラグインを通ったと分かる。
/// レートが合わずに素通りになったのを「ずれが無い」と取り違えないため）。
///
/// 合否の読み方（要件「2つの差がプラグインの無いときと同じ ±1ms の中」を、こう読んだ。作者が決め直せるように理由を残す）：
/// - **比べる相手は、同じ流れの直前と直後のプラグインなしの区間**。2026-12-06 の2回目は L ごとに出力を開き直す作りで、
///   プラグインなしの回どうしが 2.3ms 動いた（開くたびに乗る 0〜1ms の見えない差と、ずれの直しの不感帯 1ms。
///   `audio::sync::tuning::DEADBAND_MS`）。開き直しの揺れはプラグインと関係ないので、開いたまま付け外しして、プラグインで動いた分だけを見る
/// - 通る：プラグインありの区間の差の中央値が、直前と直後のプラグインなしの区間の中央値の**平均**から ±1ms の中。
///   1回ずつでなく中央値にしたのは、付けない側（既定の再生デバイス）にほかの音が混ざり、1回ずつの立ち上がりが少し揺れるため。
///   前後の平均にしたのは（2026-12-07 の直し2回目。前は「直前と直後のどちらとも ±1ms」）、プラグインなしでも区間の中央値が
///   ゆっくり動くため：プラグインを一度も付けない2回（`run-1796576673`・`run-1796576817`。各 140 秒）で、中央値は -0.2〜-2.2ms を
///   動き、20 秒となりの区間どうしで最大 1.05ms 動いた。前の読み方だと、プラグインなしの区間を真ん中に置いただけで 1.046ms 外れて落ちる。
///   前後の平均（真ん中の時刻での直線の当てはめと同じ）と比べると、同じ2回で真ん中の区間は最大 0.62ms しか外れない
/// - 落ちた：中央値が ±1ms の外・付けた側で見つかったクリックが測る 9 個のうち 8 個より少ない・付けた出力が 48000 Hz で開かない・
///   付けた側のクリックの大きさが、前後のプラグインなしの区間の 0.4〜0.6 倍でない
/// - **判定できない（これも落とす。黙って通さない）**：プラグインありの区間と、その直前・直後のプラグインなしの区間のどれかが乱れた・
///   直前と直後のプラグインなしの区間の中央値が 3ms を超えて離れている（中央値が飛んだ。前後の平均を基準にできない）・
///   組にできたクリックが 3 個より少ない区間がある（付けない側はほかの音で断られることがあるので、数の下限は付けた側で数える）・
///   大きさの比が出せない。**比べに使わない区間（プラグインなしが続くときの間の区間）の乱れは、要約に出すだけ**にする
///   （直し2回目。前は全部の区間の乱れで「判定できない」にしていた）。
///   乱れ＝測るクリックの範囲（最初の 1 秒前から）で、
///   ①区間の中の差のどれかが、その区間の中央値から 2ms を超えて離れた、
///   ②続けて測った2つのクリックの間で、差が 2ms を超えて跳んだ（片方の出力だけが延びた・縮んだ）、
///   ③音声スレッドがログを出した（入り直し・基準の替え・出力が止まったなど。ふつうに鳴っている間は何も出さない。
///   「知らせの鳴る時刻が跳んだ」〔`timing report jumped`。B15 の直し〕だけは参考）・
///   子の見張りが警告を出した・出力が開き直された、
///   ④片方の録る流れだけが 2ms 以上延びた、または両方が延びたが延び方が 1ms を超えて食い違った（どちらも 100ms の中で組にする）・
///   録る流れでフレームが抜けた・Xrun 以外のエラー。
///   乱れにしないもの（要約の「参考」に出す）：録る流れの 2ms より小さい時刻の飛び・両方の録る流れが同じだけ延びたもの・Xrun
///   （Xrun は録る流れのつながりが切れた印で、時刻が延びたかは④の飛びで見る）・片方の出力のクリックの間隔が 2 秒の整数倍から 1ms を超えて外れたもの
///   （両方が同じだけ外れたなら差は動かない。差が動いたかは②で見る）。
///   値は 2026-12-07 の3回の記録の数で決めた（`sync8_judge_reads_the_records_of_2026_12_07` に数を写して確かめている）：
///   - 録る流れの飛び：ふだんは ±1.00〜1.31ms（時刻の刻みの揺れ。前は 1ms を超えたら途切れとし、プラグインなしの区間を乱れにしていた）。
///     本当につっかえたときは、両方が同じだけ（+7.97・+8.08ms。差 0.11）と、食い違い（+8.02・+17.59ms。差 9.57。このあと入り直しが2回）
///   - ①：つっかえの無い 19 区間（3回の 21 区間から、B15 のつっかえの区間とそのあとの区間を除いたもの。L 10・100ms の区間も入る）で最大 1.08ms。前の「幅（最大−最小）1ms」は、9 個の幅が
///     ふつうに 1.94ms まで届き（不感帯 1ms と揺れ 0.3ms ほどで、幅 2ms の上限でも余りが 0.06ms しかない）、外れ値を1個除いた幅では
///     B15 のつっかえのあとの区間（1.92ms）を見落とすので、中央値からの離れにした。B15 のあとの区間は 2.61ms・15.2ms
///   - ②：同じ 19 区間で最大 1.01ms。B15 のつっかえの区間は 15.2ms。両方が同じだけ延びた区間は 0.72ms
///   - 前後の中央値の離れ：プラグインなしだけの2回で、40 秒離れた区間どうしが最大 1.96ms（プラグインを付けた回の L 10・100ms の前後は 0.12・0.77ms）。
///     B15 では 21.4ms
///
/// 録り方は `sync_probe.rs` の `loopback_click_probe` と同じ：鳴らしている2つの出力を WASAPI ループバックで録り、クリックの立ち上がりの
/// QPC 時刻（cpal の入力の `capture`）を出す。立ち上がりの探し方は `sync_probe.rs` から写した（下の `click_onset`）。
/// 付けた側（静かな出力）は録った音を全部探し、曲の位置の知らせから出した曲の頭の QPC 時刻で、2 秒の格子に当ててクリックの番号を決める。
/// 付けない側は、付けた側の各クリックの前後 100ms だけを探す（探したクリックは全部、見つけたか、断った理由かのどちらかで数える）。
/// 音声スレッドと子の見張りのログ（`tracing`）は、このテストの中だけで受け取り（`s8_log`）、記録のフォルダの `engine.log` に書く。
///
/// - `PL_SYNC8_DEVICES`：`付けない出力|付ける出力`。それぞれ `default`（Windows の既定）か名前の一部（1つに決まるとき）
/// - `PL_SYNC8_RUNS`：区間の順（L の ms を `,` で。0 はプラグインなし。既定 `0,10,0,100,0,500,0`）。頭と終わりは 0、
///   プラグインありの区間の前後は 0（比べる相手）。区間は 7 つまで（1区間 20 秒。曲は 160 秒まで）
/// - `PL_SYNC8_OUT`：記録（要約・組の表・ログ）を置く親のフォルダ。既定は一時フォルダの `pl-player-sync8`。この下に `run-<秒>` を作る。
///   デバイスの名前が入るので、リポジトリの中は断る（あるところまでたどって実体の名前にしてから比べる。リンク・短い名前もたどる）
///
/// 環境変数は、何かを作る・開く前に全部確かめる。
///
/// ```text
/// $env:PL_SYNC8_DEVICES = "default|CABLE Input"
/// cargo test --offline --features test-support --test plugin_vst3 -- --ignored --exact two_outputs_stay_in_step_through_plugin_latency --nocapture
/// ```
#[test]
#[ignore]
fn two_outputs_stay_in_step_through_plugin_latency() {
    use click_onset::*;
    use pl_player_lib::audio::devices::{list_output_devices, DeviceInfo};
    use pl_player_lib::audio::sync::qpc_now_ns;
    use pl_player_lib::audio::{AudioEngine, Command as Cmd, Event, OutputSpec, OutputStatus};
    let Ok(want) = std::env::var("PL_SYNC8_DEVICES") else {
        eprintln!("skipped: set PL_SYNC8_DEVICES to run");
        return;
    };
    // 何かを作る・開く前に、環境変数を全部確かめる
    let order = s8_order(std::env::var("PL_SYNC8_RUNS").ok().as_deref());
    let base = sync8_base();
    let list = list_output_devices();
    let pick = |s: &str| -> DeviceInfo {
        let s = s.trim();
        let hits: Vec<&DeviceInfo> = if s.eq_ignore_ascii_case("default") {
            list.iter().filter(|d| d.is_default).collect()
        } else {
            list.iter().filter(|d| d.name.contains(s)).collect()
        };
        match hits.as_slice() {
            [d] => (*d).clone(),
            _ => panic!("{s:?} に合う出力が1つに決まらない（{} 個）。出力：{:?}", hits.len(), list.iter().map(|d| &d.name).collect::<Vec<_>>()),
        }
    };
    let parts: Vec<&str> = want.split('|').collect();
    assert_eq!(parts.len(), 2, "PL_SYNC8_DEVICES は「付けない出力|付ける出力」");
    let (plain, plugged) = (pick(parts[0]), pick(parts[1]));
    assert_ne!(plain.id, plugged.id, "2つの出力が同じデバイス");
    let n_clicks = order.len() * S8_PER_SECTION;
    let song_ms = s8_song_s(n_clicks) * 1000.0;

    let dir = make_run_dir(&base);
    let wav = dir.join("clicks.wav");
    write_click_wav(&wav, n_clicks);

    // 子は鳴らす前に L ごとに立てておく（鳴らしている間にプロセスを立てて、測る区間を乱さない）。付けるまでは何も送らない
    let sup = Supervisor::with_exe(exe()).unwrap();
    let mut kids: Vec<(f64, Child, u32, u64)> = vec![];
    for &l in order.iter().flatten() {
        if kids.iter().any(|k| k.0 == l) {
            continue;
        }
        let c = start(&sup);
        let (latency, _) = load(&c, vec![spec(A, Some(fx_state(0.5, l, 0.0, 0.0, false)))]);
        assert_eq!(latency, frames_of(l), "L {l}ms");
        let serial = kids.len() as u64 + 1;
        kids.push((l, c, latency, serial));
    }
    let logs = s8_log::install();
    let _ = logs.take();

    // 鳴らす：曲の位置の知らせ（約 250ms おき）を見て、区間の頭のクリックの 1 秒前に付け外しする
    let out = |d: &DeviceInfo| Some(OutputSpec { device_id: Some(d.id.clone()), on: true, delay_ms: 0 });
    let eng = AudioEngine::start([out(&plain), out(&plugged), None], [1.0, 1.0, 0.0]);
    let ev = eng.events();
    eng.send(Cmd::Load { path: wav.clone(), start_ms: 0, play: true, token: 1 });
    let mut opened: [Vec<u32>; 2] = [vec![], vec![]];
    let mut caps: Vec<Loopback> = vec![];
    let mut song0s: Vec<f64> = vec![];
    // 乱れの印（QPC ns, 中身）と、付け外しの記録
    let mut marks: Vec<(u64, String)> = vec![];
    let mut switches: Vec<(u64, String)> = vec![];
    let mut next = 1;
    let end = Instant::now() + Duration::from_secs_f64(song_ms / 1000.0 + 60.0);
    let mut ended_at: Option<Instant> = None;
    loop {
        assert!(Instant::now() < end, "the song did not end");
        match ev.recv_timeout(Duration::from_millis(20)) {
            Ok(Event::OutputOpened { slot, rate }) if slot < 2 => {
                if !opened[slot].is_empty() {
                    marks.push((qpc_now_ns(), format!("{}の出力が開き直された（{rate} Hz）", S8_SIDE[slot])));
                }
                opened[slot].push(rate);
            }
            Ok(Event::Output { slot, status, .. }) if slot < 2 && status != OutputStatus::Ok => {
                marks.push((qpc_now_ns(), format!("{}の出力が {status:?} になった", S8_SIDE[slot])));
            }
            Ok(Event::SyncUnavailable) => marks.push((qpc_now_ns(), "出力どうしのずれの直しが切れた".into())),
            Ok(Event::OutputsAllLost) => marks.push((qpc_now_ns(), "全部の出力が鳴らせなくなった".into())),
            Ok(Event::Position { position_ms, .. }) => {
                let now = qpc_now_ns();
                let p = position_ms as f64;
                // 曲の頭の QPC 時刻（始まる前の 0 と、終わりで止まった位置は使わない）
                if p >= 500.0 && p < song_ms - 500.0 {
                    song0s.push(now as f64 - p * 1e6);
                }
                while next < order.len() && p >= s8_switch_ms(next) {
                    if order[next] != order[next - 1] {
                        match order[next] {
                            None => {
                                eng.send(Cmd::SetPlugin { slot: 1, link: None });
                                eng.send(Cmd::SetPluginWait { slot: 1, serial: None });
                            }
                            Some(l) => {
                                let (_, c, latency, serial) = kids.iter().find(|k| k.0 == l).expect("the child for this L");
                                eng.send(Cmd::SetPluginWait { slot: 1, serial: Some(*serial) });
                                eng.send(Cmd::SetPlugin { slot: 1, link: Some(c.link(*latency, *serial).expect("ready")) });
                            }
                        }
                    }
                    switches.push((qpc_now_ns(), format!("区間 {} へ（{}）", next + 1, s8_label(order[next]))));
                    next += 1;
                }
            }
            Ok(Event::Ended { .. }) => ended_at = ended_at.or(Some(Instant::now())),
            Ok(Event::Error { error, .. }) => panic!("{error:?}"),
            _ => {}
        }
        // 両方の出力が開いたら録り始める（loopback_click_probe と同じく、鳴らす流れが先）
        if caps.is_empty() && opened.iter().all(|o| !o.is_empty()) {
            for d in [&plain, &plugged] {
                caps.push(Loopback::open(d).unwrap_or_else(|e| panic!("loopback: {e}")));
            }
        }
        for c in caps.iter_mut() {
            c.drain();
        }
        // 曲の終わりのあとも少し録る（ループバックの遅れのぶん）
        if ended_at.is_some_and(|t| t.elapsed() > Duration::from_millis(1000)) {
            break;
        }
    }
    for c in caps.iter_mut() {
        c.stop();
        c.drain();
    }
    assert_eq!(caps.len(), 2, "the outputs did not open");
    drop(eng);
    drop(kids);
    let _ = std::fs::remove_file(&wav);
    let log_lines = logs.take();

    // 調べる
    let song0 = median_f64(&song0s).expect("曲の位置の知らせが届かない");
    let at_s = |ns: f64| (ns - song0) / 1e9;
    let mut raw = S8Raw { others: marks.iter().map(|(ns, m)| (*ns as f64, m.clone())).collect(), ..Default::default() };
    for l in log_lines.iter().filter(|l| l.disturbs()) {
        raw.others.push((l.ns as f64, format!("ログ（{}）：{}", l.level, l.msg)));
    }
    for l in log_lines.iter().filter(|l| l.is_note()) {
        raw.notes.push((l.ns as f64, format!("ログ（{}）：{}", l.level, l.msg)));
    }
    for (side, c) in caps.iter().enumerate() {
        raw.breaks[side] = c.breaks().into_iter().map(|(ns, ms, joined)| (ns as f64, ms, joined)).collect();
        raw.errors[side] = c.errors().into_iter().map(|(ns, e)| (ns as f64, e)).collect();
    }
    let events = s8_classify(&raw);

    // 付けた側：全部探して、2 秒の格子に当てて番号を決める
    let scan = scan_clicks(&caps[1]);
    let mut plugged_at: Vec<Option<Found>> = vec![None; n_clicks];
    let (mut off_grid, mut twice) = (0usize, 0usize);
    for f in &scan.found {
        let t = at_s(f.ns) - S8_LEAD_S;
        let k = (t / S8_EVERY_S).round();
        if k < 0.0 || k >= n_clicks as f64 || (t - k * S8_EVERY_S).abs() > 0.25 {
            off_grid += 1;
            continue;
        }
        let cell = &mut plugged_at[k as usize];
        if cell.is_some() {
            twice += 1;
        } else {
            *cell = Some(*f);
        }
    }
    // 付けない側：付けた側の各クリックの前後だけ探す
    let plain_at: Vec<Option<Result<Found, &'static str>>> =
        plugged_at.iter().map(|p| p.map(|f| click_near(&caps[0], f.ns, S8_SEARCH_MS))).collect();

    let mut secs: Vec<S8Section> = vec![];
    let mut csv = String::from("section,label,click,plain_ns,plugged_ns,diff_ms,plain_peak_dbfs,plugged_peak_dbfs,plain_miss\n");
    for (s, l_ms) in order.iter().enumerate() {
        let ks: Vec<usize> = (s * S8_PER_SECTION + S8_SETTLE_CLICKS..(s + 1) * S8_PER_SECTION).collect();
        let mut sec = S8Section { label: s8_label(*l_ms), l_ms: *l_ms, ..Default::default() };
        for &k in &ks {
            let Some(y) = plugged_at[k] else { continue };
            sec.plugged.push((k, y));
            let db = |v: f32| 20.0 * (v as f64).log10();
            match plain_at[k] {
                Some(Ok(x)) => {
                    sec.plain.push((k, x));
                    let d = (y.ns - x.ns) / 1e6;
                    sec.diffs.push(d);
                    csv.push_str(&format!("{},{},{},{:.0},{:.0},{d:.4},{:.1},{:.1},\n", s + 1, sec.label, k + 1, x.ns, y.ns, db(x.peak), db(y.peak)));
                }
                Some(Err(why)) => {
                    *sec.plain_miss.entry(why).or_default() += 1;
                    csv.push_str(&format!("{},{},{},,{:.0},,,{:.1},{why}\n", s + 1, sec.label, k + 1, y.ns, db(y.peak)));
                }
                None => {}
            }
        }
        sec.finish(s8_window(&ks, song0), &events, song0);
        secs.push(sec);
    }

    // 合否
    let any_plugin = order.iter().any(Option::is_some);
    let S8Verdict { mut fails, unsure, cmp_text, plain_check } = s8_judge(&secs);
    if any_plugin && opened[1].iter().any(|r| *r != RATE) {
        fails.insert(0, format!("付けた出力が {:?} Hz で開いた（子は {RATE} Hz。プラグインを通らない）", opened[1]));
    }
    let plain_meds: Vec<(usize, f64)> = secs.iter().enumerate().filter(|(_, s)| s.l_ms.is_none()).filter_map(|(i, s)| s.median.map(|m| (i, m))).collect();
    let plain_text = plain_meds.windows(2).map(|w| format!("区間 {}→{} {:+.3} ms", w[0].0 + 1, w[1].0 + 1, w[1].1 - w[0].1)).collect::<Vec<_>>().join("・");

    let mut text = format!(
        "プラグインの仕様 10.3 の8（ずれ）：画面を使わずに、本物の音声スレッドと本物のデバイス2つで。出力は開いたまま、1曲の途中で付け外しする\n\
         付けない出力：{}\n付ける出力：{}\n\
         曲：クリック {S8_CLICK_HZ} Hz・{S8_CLICK_MS} ms・{S8_CLICK_DB} dBFS を {S8_EVERY_S} 秒おきに {n_clicks} 回（{:.1} 秒）。\
         区間ごとに {S8_PER_SECTION} 個（頭の {S8_SETTLE_CLICKS} 個は落ち着くまでとして捨てる）。付け外しは区間の頭のクリックの {S8_SWITCH_BEFORE_S} 秒前\n\
         区間：{}\n\
         差＝付けた出力の立ち上がり − 付けない出力の立ち上がり（ms。＋は付けた出力が遅い。WASAPI ループバックの QPC 時刻）\n\
         開いたレート（開くたび）：付けない {:?}／付ける {:?}\n\
         録った流れ：付けない {}／付ける {}\n\
         付けた側で見つけたクリック {} 個（格子に当たらない {off_grid} 個・同じ番号に2つ {twice} 個・断った {:?}）\n\n",
        plain.name,
        plugged.name,
        song_ms / 1000.0,
        order.iter().map(|l| s8_label(*l)).collect::<Vec<_>>().join(" → "),
        opened[0],
        opened[1],
        caps[0].describe(),
        caps[1].describe(),
        scan.found.len(),
        scan.misses,
    );
    for (s, sec) in secs.iter().enumerate() {
        text.push_str(&format!(
            "== 区間 {}：{}\n  見つけたクリック：付ける {} 個（測る {} 個のうち）・付けない {} 個（断った {:?}）・組にできた {} 個\n  {}\n  \
             中央値（{S8_MIN_PAIRS} 個以上のとき）：{}・付けた側の大きさの中央値：{}\n  回ごとの差：{}\n  乱れ：{}\n  参考（乱れにしない）：{}\n\n",
            s + 1,
            sec.label,
            sec.plugged.len(),
            S8_PER_SECTION - S8_SETTLE_CLICKS,
            sec.plain.len(),
            sec.plain_miss,
            sec.diffs.len(),
            stats_text(&sec.diffs),
            sec.median.map(|m| format!("{m:+.3} ms")).unwrap_or_else(|| "-".into()),
            sec.peak.map(|p| format!("{:.1} dBFS", 20.0 * p.log10())).unwrap_or_else(|| "-".into()),
            sec.diffs.iter().map(|d| format!("{d:.3}")).collect::<Vec<_>>().join("・"),
            if sec.unsettled.is_empty() { "なし".to_string() } else { sec.unsettled.join("／") },
            if sec.notes.is_empty() { "なし".to_string() } else { sec.notes.join("／") },
        ));
    }
    text.push_str(&format!("比べ（プラグインありの区間 − 直前と直後のプラグインなしの区間の平均。±{S8_TOL_MS} ms）：\n{cmp_text}"));
    text.push_str(&format!("  参考：プラグインなしの区間どうしの中央値の動き：{}\n", if plain_text.is_empty() { "-" } else { plain_text.as_str() }));
    let plain_check_text = plain_check.iter().map(|(s, d)| format!("区間 {} {d:+.3} ms", s + 1)).collect::<Vec<_>>().join("・");
    text.push_str(&format!(
        "  参考：前後もプラグインなしの区間を、同じ読み方（前後の平均との差）で見たら：{}\n\n",
        if plain_check_text.is_empty() { "-" } else { plain_check_text.as_str() }
    ));
    text.push_str("記録（曲の頭からの秒。録る流れの 2ms より小さい時刻の飛びは数だけ上に出す）：\n");
    let mut timeline: Vec<(f64, String)> = switches.iter().map(|(ns, m)| (*ns as f64, m.clone())).collect();
    timeline.extend(events.disturb.iter().map(|(ns, m)| (*ns, format!("乱れ：{m}"))));
    timeline.extend(events.notes.iter().map(|(ns, m)| (*ns, format!("参考：{m}"))));
    timeline.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (ns, m) in &timeline {
        text.push_str(&format!("  {:.2} 秒：{m}\n", at_s(*ns)));
    }
    let verdict = if !fails.is_empty() {
        "落ちた"
    } else if !unsure.is_empty() {
        "判定できない"
    } else if !any_plugin {
        "比べる区間なし（プラグインなしだけの参考の計測。合否は出さない）"
    } else {
        "通った"
    };
    text.push_str(&format!("\n結果：{verdict}\n"));
    for f in &fails {
        text.push_str(&format!("落ちた：{f}\n"));
    }
    for u in &unsure {
        text.push_str(&format!("判定できない：{u}\n"));
    }
    let mut log_text = String::new();
    for l in &log_lines {
        log_text.push_str(&format!("{:.3} 秒 {} {}：{}\n", at_s(l.ns as f64), l.level, l.target, l.msg));
    }
    std::fs::write(dir.join("summary.txt"), &text).unwrap();
    std::fs::write(dir.join("clicks.csv"), &csv).unwrap();
    std::fs::write(dir.join("engine.log"), &log_text).unwrap();
    println!("{text}\n記録：{}", dir.display());
    assert!(fails.is_empty() && unsure.is_empty(), "結果：{verdict}\n{}", fails.iter().chain(unsure.iter()).cloned().collect::<Vec<_>>().join("\n"));
}

/// 10.3 の8 の曲と合否の決まり
const S8_CLICK_HZ: f64 = 1000.0;
const S8_CLICK_MS: f64 = 5.0;
const S8_CLICK_DB: f64 = -30.0;
/// 曲の頭から最初のクリックまで（出力を開いて録り始めるまでの余り）
const S8_LEAD_S: f64 = 1.5;
const S8_EVERY_S: f64 = 2.0;
/// 区間ごとのクリックの数と、そのうち頭で捨てる数（付け外しのあと落ち着くまで）
const S8_PER_SECTION: usize = 10;
const S8_SETTLE_CLICKS: usize = 1;
/// 付け外しをする所：区間の頭のクリックのこれだけ前（前の区間の最後のクリックとの真ん中）
const S8_SWITCH_BEFORE_S: f64 = 1.0;
/// 最後のクリックのあとの無音（L 500ms でも曲の中に収まる）
const S8_TAIL_S: f64 = 1.0;
/// 曲の長さの上限（作者の了解の範囲。2026-12-07）
const S8_MAX_SONG_S: f64 = 160.0;
const S8_DEFAULT_RUNS: &str = "0,10,0,100,0,500,0";
const S8_TOL_MS: f64 = 1.0;
/// 付けた側で、測るクリック（9 個）のうちこれだけは見つかる
const S8_MIN_FOUND: usize = 8;
/// 組にできたクリックがこれより少ない区間は、中央値を出さない（判定できない）
const S8_MIN_PAIRS: usize = 3;
/// 区間の中の差のどれかが、その区間の中央値からこれを超えて離れたら乱れ（ms）。
/// 理由と数はテストの説明（つっかえの無い 19 区間で最大 1.08ms・B15 のつっかえのあとの区間で 2.61ms）。
/// 不感帯 1ms（`audio::sync::tuning::DEADBAND_MS`）の中で差がさまよい、そこに1回ずつの揺れ（0.3ms ほど。その3倍で約 1ms）が乗る分
const S8_DEV_MS: f64 = 2.0;
/// 続けて測った2つのクリックの間で、差がこれを超えて跳んだら乱れ（片方の出力だけが延びた・縮んだ。ms）。
/// つっかえの無い 19 区間で最大 1.01ms、B15 のつっかえの区間で 15.2ms
const S8_JUMP_MS: f64 = 2.0;
/// 同じ出力のクリックの間隔が、2 秒の整数倍からこれを超えて外れたら、参考として要約に出す（乱れにはしない。
/// 両方が同じだけ外れたなら差は動かず、差が動いたかは `S8_JUMP_MS` で見る）。
/// ずれの直しの倍率は ±0.1%（2 秒で最大 2ms）だが、ずれが数 ms のうちは 2 秒で 1ms も動かさない
const S8_STEP_NOTE_MS: f64 = 1.0;
/// 録る流れの時刻の飛びのうち、これ以上（か、フレームが抜けたもの）を途切れとして調べる（ms）。
/// 2026-12-07 の3回では、ふだんの飛びは ±1.00〜1.31ms（時刻の刻みの揺れ）、本当につっかえたときは +7.97〜+17.59ms
const S8_BREAK_MS: f64 = 2.0;
/// 2つの録る流れの途切れを、同じつっかえとして組にする時刻の近さ（ms）。記録では同じつっかえの途切れが 0〜10ms の間に出た
/// （録る流れは 10ms ずつのパケットで、別々のスレッドが受け取る）。組にした2つの延び方の差が `S8_TOL_MS` 以下なら「同じだけ延びた」
const S8_PAIR_WINDOW_MS: f64 = 100.0;
/// 直前と直後のプラグインなしの区間の中央値がこれを超えて離れていたら、前後の平均を基準にできない（判定できない。ms）。
/// プラグインなしだけの2回で、40 秒離れた区間どうしが最大 1.96ms・B15 で 21.4ms
const S8_NEIGHBOR_GAP_MS: f64 = 3.0;
/// 付けない側で、付けた側のクリックの前後これだけを探す
const S8_SEARCH_MS: f64 = 100.0;
const S8_SIDE: [&str; 2] = ["付けない側", "付けた側"];

/// 1区間ぶん（測るクリックだけ）
#[derive(Default)]
struct S8Section {
    label: String,
    l_ms: Option<f64>,
    /// （クリックの番号, 見つけたもの）
    plugged: Vec<(usize, click_onset::Found)>,
    plain: Vec<(usize, click_onset::Found)>,
    /// 付けない側で断った理由と数（付けた側で見つかったクリックだけを探す）
    plain_miss: std::collections::BTreeMap<&'static str, usize>,
    diffs: Vec<f64>,
    median: Option<f64>,
    /// 付けた側の大きさ（振幅）の中央値
    peak: Option<f64>,
    /// 乱れの理由
    unsettled: Vec<String>,
    /// 参考（乱れにしないもの）
    notes: Vec<String>,
}

impl S8Section {
    /// 中央値・大きさ・乱れを埋める。`window` は測るクリックの範囲（QPC ns）。`events` はそこに入る出来事を見る
    fn finish(&mut self, window: (f64, f64), events: &S8Events, song0: f64) {
        use click_onset::median_f64;
        self.median = if self.diffs.len() >= S8_MIN_PAIRS { median_f64(&self.diffs) } else { None };
        self.peak = median_f64(&self.plugged.iter().map(|(_, f)| f.peak as f64).collect::<Vec<_>>());
        if let Some(m) = median_f64(&self.diffs) {
            let far = self.diffs.iter().map(|d| (d - m).abs()).fold(0.0, f64::max);
            if far > S8_DEV_MS {
                self.unsettled.push(format!("区間の中の差が中央値から最大 {far:.3} ms 離れた（{S8_DEV_MS} ms を超えた）"));
            }
        }
        for w in self.diffs.windows(2) {
            let j = w[1] - w[0];
            if j.abs() > S8_JUMP_MS {
                self.unsettled.push(format!("続けて測ったクリックの間で差が {j:+.3} ms 跳んだ（片方の出力だけが動いた。{S8_JUMP_MS} ms を超えた）"));
            }
        }
        self.notes.extend(s8_steps(S8_SIDE[0], &self.plain));
        self.notes.extend(s8_steps(S8_SIDE[1], &self.plugged));
        let inside = |ns: f64| ns >= window.0 && ns <= window.1;
        let at_s = |ns: f64| (ns - song0) / 1e9;
        for (ns, m) in events.disturb.iter().filter(|(ns, _)| inside(*ns)) {
            self.unsettled.push(format!("{:.2} 秒：{m}", at_s(*ns)));
        }
        for (ns, m) in events.notes.iter().filter(|(ns, _)| inside(*ns)) {
            self.notes.push(format!("{:.2} 秒：{m}", at_s(*ns)));
        }
    }
}

/// 測るクリック（番号 `ks`）の範囲：最初のクリックの 1 秒前から、最後のクリックの 0.2 秒後まで（QPC ns）
fn s8_window(ks: &[usize], song0: f64) -> (f64, f64) {
    let click_ns = |k: usize| song0 + (S8_LEAD_S + S8_EVERY_S * k as f64) * 1e9;
    (click_ns(ks[0]) - 1e9, click_ns(*ks.last().unwrap()) + 0.2e9)
}

/// 乱れの元（QPC ns と中身）。録る流れは出力ごと（0：付けない側・1：付けた側）
#[derive(Default)]
struct S8Raw {
    /// 出力の開き直し・出力の様子・ずれの直しが切れた・ログ（どれも乱れ）
    others: Vec<(f64, String)>,
    /// 参考に出すだけのログ（知らせの鳴る時刻の跳び）
    notes: Vec<(f64, String)>,
    /// 録る流れの時刻の飛び（ns, 飛んだ ms, フレームがつながっているか）。1ms を超えたものだけ
    breaks: [Vec<(f64, f64, bool)>; 2],
    /// 録る流れのエラー（ns, 中身）
    errors: [Vec<(f64, String)>; 2],
}

/// 乱れ（判定できないにする）と、参考（要約に出すだけ）に分けたもの（QPC ns と中身）
#[derive(Default)]
struct S8Events {
    disturb: Vec<(f64, String)>,
    notes: Vec<(f64, String)>,
}

/// 乱れの元を、乱れと参考に分ける。
/// - 録る流れの `S8_BREAK_MS` より小さい飛び：数えない（時刻の刻みの揺れ）。数は要約の「録った流れ」に出る
/// - 2つの録る流れが `S8_PAIR_WINDOW_MS` の中で、差 `S8_TOL_MS` 以下で同じだけ延びた：参考（両方の出力が同じだけ延びたので差は動かない）
/// - 片方だけ延びた・延び方が食い違った・フレームが抜けた：乱れ
/// - Xrun：参考（録る流れのつながりが切れた印。時刻が延びたかは飛びで見る）。ほかのエラー：乱れ
fn s8_classify(raw: &S8Raw) -> S8Events {
    let mut ev = S8Events::default();
    ev.disturb.extend(raw.others.iter().cloned());
    ev.notes.extend(raw.notes.iter().cloned());
    for side in 0..2 {
        for (ns, e) in &raw.errors[side] {
            if e.starts_with("Xrun") {
                ev.notes.push((*ns, format!("{}の録る流れ：{e}", S8_SIDE[side])));
            } else {
                ev.disturb.push((*ns, format!("{}の録る流れ：{e}", S8_SIDE[side])));
            }
        }
    }
    let big = |side: usize| -> Vec<(f64, f64, bool)> { raw.breaks[side].iter().copied().filter(|b| !b.2 || b.1.abs() >= S8_BREAK_MS).collect() };
    let b = [big(0), big(1)];
    let near = |a: &(f64, f64, bool), c: &(f64, f64, bool)| (c.0 - a.0).abs() <= S8_PAIR_WINDOW_MS * 1e6;
    // 付けない側の飛びごとに、付けた側の近い飛びで、同じだけ延びたものを組にする
    let mut paired = [vec![false; b[0].len()], vec![false; b[1].len()]];
    for (i, a) in b[0].iter().enumerate() {
        if !a.2 {
            continue;
        }
        let hit = (0..b[1].len()).find(|&j| !paired[1][j] && b[1][j].2 && near(a, &b[1][j]) && (b[1][j].1 - a.1).abs() <= S8_TOL_MS);
        if let Some(j) = hit {
            paired[0][i] = true;
            paired[1][j] = true;
            ev.notes.push((a.0.min(b[1][j].0), format!("両方の録る流れが同じだけ延びた（付けない側 {:+.2}・付けた側 {:+.2} ms）", a.1, b[1][j].1)));
        }
    }
    for side in 0..2 {
        let other = 1 - side;
        for (i, a) in b[side].iter().enumerate() {
            if paired[side][i] {
                continue;
            }
            let what = if a.2 {
                format!("{}の録る流れが {:+.2} ms 延びた", S8_SIDE[side], a.1)
            } else {
                format!("{}の録る流れでフレームが抜けた（{:+.2} ms）", S8_SIDE[side], a.1)
            };
            let there: Vec<String> = b[other].iter().filter(|c| near(a, c)).map(|c| format!("{:+.2}", c.1)).collect();
            let why = if there.is_empty() {
                format!("{}は同じころ延びていない", S8_SIDE[other])
            } else {
                format!("{}は {} ms で、延び方が {S8_TOL_MS} ms を超えて食い違う", S8_SIDE[other], there.join("・"))
            };
            ev.disturb.push((a.0, format!("{what}（{why}）")));
        }
    }
    ev.disturb.sort_by(|a, b| a.0.total_cmp(&b.0));
    ev.notes.sort_by(|a, b| a.0.total_cmp(&b.0));
    ev
}

/// 合否の材料（付けた出力のレートは呼ぶ側で見る）
struct S8Verdict {
    fails: Vec<String>,
    unsure: Vec<String>,
    /// 要約の「比べ」
    cmp_text: String,
    /// 参考：前後もプラグインなしの区間を、同じ読み方（前後の平均との差 ms）で見たもの（区間の番号, 差）
    plain_check: Vec<(usize, f64)>,
}

/// 合否を決める（テストの説明の「合否の読み方」）。`secs` は `finish` を済ませたもの。
/// 区間の順は `s8_order` で確かめてある（頭と終わりはプラグインなし・プラグインありの前後はプラグインなし）
fn s8_judge(secs: &[S8Section]) -> S8Verdict {
    use click_onset::median_f64;
    let mut v = S8Verdict { fails: vec![], unsure: vec![], cmp_text: String::new(), plain_check: vec![] };
    let name = |s: usize| format!("{}（区間 {}）", secs[s].label, s + 1);
    // 乱れた区間は、比べに使うものだけ1回ずつ出す（プラグインなしの区間は、前後のプラグインありの区間の両方で使われうる）
    let mut told = vec![false; secs.len()];
    for (s, sec) in secs.iter().enumerate() {
        if sec.l_ms.is_none() {
            continue;
        }
        for t in [s - 1, s, s + 1] {
            if told[t] {
                continue;
            }
            told[t] = true;
            if !secs[t].unsettled.is_empty() {
                v.unsure.push(format!("{}：乱れた（{}）", name(t), secs[t].unsettled.join("／")));
            }
            if secs[t].l_ms.is_none() && secs[t].plugged.len() < S8_MIN_FOUND {
                v.unsure.push(format!(
                    "{}：付けた側で見つかったクリックが {} 個（{S8_MIN_FOUND} 個より少ない。プラグインなしの区間なので、プラグインとは別の乱れ）",
                    name(t),
                    secs[t].plugged.len()
                ));
            }
        }
        if sec.plugged.len() < S8_MIN_FOUND {
            v.fails.push(format!("{}：付けた側で見つかったクリックが {} 個（測る {} 個のうち {S8_MIN_FOUND} 個より少ない）", name(s), sec.plugged.len(), S8_PER_SECTION - S8_SETTLE_CLICKS));
        }
        let (prev, next) = (&secs[s - 1], &secs[s + 1]);
        let around: Vec<f64> = prev.plugged.iter().chain(next.plugged.iter()).map(|(_, f)| f.peak as f64).collect();
        match (sec.peak, median_f64(&around)) {
            (Some(a), Some(b)) => {
                let rel = a / b;
                v.cmp_text.push_str(&format!("  {}：付けた側の大きさ 前後のプラグインなしの {rel:.3} 倍\n", name(s)));
                if !(0.4..=0.6).contains(&rel) {
                    v.fails.push(format!("{}：付けた側の大きさが前後のプラグインなしの {rel:.3} 倍（x0.5 のはず。プラグインを通っていない疑い）", name(s)));
                }
            }
            _ => v.unsure.push(format!("{}：付けた側のクリックが無い区間があり、大きさの比が出せない", name(s))),
        }
        match (sec.median, prev.median, next.median) {
            (Some(m), Some(a), Some(b)) => {
                let base = (a + b) / 2.0;
                let d = m - base;
                v.cmp_text.push_str(&format!(
                    "  {}：中央値 {m:+.3} ms − 前後の平均 {base:+.3} ms = {d:+.3} ms（直前と {:+.3}・直後と {:+.3}。直前と直後の離れ {:+.3} ms）\n",
                    name(s),
                    m - a,
                    m - b,
                    b - a
                ));
                let gap_ok = (b - a).abs() <= S8_NEIGHBOR_GAP_MS;
                if !gap_ok {
                    v.unsure.push(format!(
                        "{}：直前と直後のプラグインなしの区間の中央値が {:+.3} ms 離れている（{S8_NEIGHBOR_GAP_MS} ms を超えた。中央値が飛んだので、前後の平均を基準にできない）",
                        name(s),
                        b - a
                    ));
                }
                let calm = gap_ok && sec.unsettled.is_empty() && prev.unsettled.is_empty() && next.unsettled.is_empty();
                if d.abs() > S8_TOL_MS {
                    if calm {
                        v.fails.push(format!("{}：差の中央値が、前後のプラグインなしの区間の平均から {d:+.3} ms（±{S8_TOL_MS} ms の外）", name(s)));
                    } else {
                        v.unsure.push(format!("{}：差の中央値が前後の平均から {d:+.3} ms（±{S8_TOL_MS} ms の外）だが、比べる区間が乱れている", name(s)));
                    }
                }
            }
            _ => v.unsure.push(format!(
                "{}：組にできたクリックが {S8_MIN_PAIRS} 個より少ない区間があり、比べられない（この区間 {}・直前 {}・直後 {} 個）",
                name(s),
                sec.diffs.len(),
                prev.diffs.len(),
                next.diffs.len()
            )),
        }
    }
    for s in 1..secs.len().saturating_sub(1) {
        if secs[s - 1..=s + 1].iter().all(|x| x.l_ms.is_none()) {
            if let (Some(m), Some(a), Some(b)) = (secs[s].median, secs[s - 1].median, secs[s + 1].median) {
                v.plain_check.push((s, m - (a + b) / 2.0));
            }
        }
    }
    v
}

fn s8_label(l: Option<f64>) -> String {
    match l {
        None => "プラグインなし".to_string(),
        Some(ms) => format!("L {ms}ms"),
    }
}

fn s8_song_s(n_clicks: usize) -> f64 {
    S8_LEAD_S + S8_EVERY_S * (n_clicks.max(1) - 1) as f64 + S8_TAIL_S
}

/// 区間 `section` へ付け外しする曲の位置（ms）
fn s8_switch_ms(section: usize) -> f64 {
    (S8_LEAD_S + S8_EVERY_S * (section * S8_PER_SECTION) as f64 - S8_SWITCH_BEFORE_S) * 1000.0
}

/// `PL_SYNC8_RUNS` を読む（何も作る前に確かめる）
fn s8_order(v: Option<&str>) -> Vec<Option<f64>> {
    let order: Vec<Option<f64>> = v
        .unwrap_or(S8_DEFAULT_RUNS)
        .split(',')
        .map(|s| {
            let v: f64 = s.trim().parse().unwrap_or_else(|_| panic!("PL_SYNC8_RUNS の {s:?} が数でない"));
            assert!((0.0..=500.0).contains(&v), "PL_SYNC8_RUNS の L は 0〜500ms（{s:?}）");
            (v > 0.0).then_some(v)
        })
        .collect();
    assert!(order.first() == Some(&None) && order.last() == Some(&None), "PL_SYNC8_RUNS の頭と終わりは 0（プラグインなし）");
    assert!(order.windows(2).all(|w| w[0].is_none() || w[1].is_none()), "PL_SYNC8_RUNS でプラグインありの区間の前後は 0（比べる相手）");
    let song = s8_song_s(order.len() * S8_PER_SECTION);
    assert!(song <= S8_MAX_SONG_S, "PL_SYNC8_RUNS の区間が多い（{} 区間で曲が {song:.1} 秒。{S8_MAX_SONG_S} 秒まで）", order.len());
    order
}

/// 同じ出力のクリックの間隔が、2 秒の整数倍から外れた所（参考）
fn s8_steps(side: &str, found: &[(usize, click_onset::Found)]) -> Vec<String> {
    found
        .windows(2)
        .filter_map(|w| {
            let ((k1, a), (k2, b)) = (w[0], w[1]);
            let dev = (b.ns - a.ns) / 1e6 - (k2 - k1) as f64 * S8_EVERY_S * 1000.0;
            (dev.abs() > S8_STEP_NOTE_MS)
                .then(|| format!("{side}のクリック {}→{} の間隔が {} 秒から {dev:+.2} ms 外れた", k1 + 1, k2 + 1, (k2 - k1) as f64 * S8_EVERY_S))
        })
        .collect()
}

/// 記録の親のフォルダ（作らずに確かめるだけ。リポジトリの外。デバイスの名前が入る）
fn sync8_base() -> PathBuf {
    let base = match std::env::var_os("PL_SYNC8_OUT") {
        Some(v) => {
            assert!(!v.is_empty(), "PL_SYNC8_OUT が空");
            PathBuf::from(v)
        }
        None => std::env::temp_dir().join("pl-player-sync8"),
    };
    let (b, r) = (real_parts(&base), real_parts(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()));
    assert!(!(b.len() >= r.len() && b[..r.len()] == r[..]), "記録のフォルダがリポジトリの中（デバイスの名前が入る）：{}", base.display());
    base
}

/// 比べるための形：絶対の形にして、あるところまでたどって実体の名前にし（リンク・短い名前・大文字小文字をそろえる）、
/// まだ無い残りを足して、小文字の部品に分ける
fn real_parts(p: &Path) -> Vec<String> {
    let abs = std::path::absolute(p).unwrap_or_else(|e| panic!("{}：絶対の形にできない（{e}）", p.display()));
    let mut head = abs.as_path();
    let mut rest = vec![];
    let real = loop {
        if let Ok(r) = std::fs::canonicalize(head) {
            break r;
        }
        match (head.parent(), head.file_name()) {
            (Some(up), Some(name)) => {
                rest.push(name.to_os_string());
                head = up;
            }
            _ => break head.to_path_buf(),
        }
    };
    let mut full = real;
    for n in rest.iter().rev() {
        full.push(n);
    }
    full.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
}

/// 1回ぶんの記録のフォルダを作る
fn make_run_dir(base: &Path) -> PathBuf {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let d = base.join(format!("run-{secs}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// クリックを並べた曲（48000 Hz・2ch・16 ビット）
fn write_click_wav(path: &Path, n_clicks: usize) {
    let total = (s8_song_s(n_clicks) * RATE as f64).round() as usize;
    let mut mono = vec![0f32; total];
    let burst = click_onset::click_burst(S8_CLICK_HZ, RATE, S8_CLICK_MS, click_onset::CLICK_FADE_MS, 10f64.powf(S8_CLICK_DB / 20.0) as f32);
    for k in 0..n_clicks {
        let at = ((S8_LEAD_S + S8_EVERY_S * k as f64) * RATE as f64).round() as usize;
        mono[at..at + burst.len()].copy_from_slice(&burst);
    }
    let data_len = (total * 4) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for v in mono {
        let s = (v as f64 * 32767.0).round() as i16;
        b.extend_from_slice(&s.to_le_bytes());
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

/// 10.3 の8 の探し方を、作った音で確かめる（デバイスは開かない・音は鳴らさない。手で走らせる）。
/// 付けない側の壊れ方（検査の指摘）：クリックより 10dB 大きいほかの 1kHz の音が混ざる・断られる雑音のすぐあと（1 秒以内）にクリックがある。
/// どちらでも、付けた側は全部見つけ、付けない側は付けた側の時刻の前後だけ探して、クリックごとに「見つけた」か「断った理由」が出る
#[test]
#[ignore]
fn sync8_click_search_does_not_drop_clicks() {
    use click_onset::*;
    let n = 12;
    let total = (s8_song_s(n) * RATE as f64) as usize;
    let burst = click_burst(S8_CLICK_HZ, RATE, S8_CLICK_MS, CLICK_FADE_MS, 10f64.powf(-36.0 / 20.0) as f32);
    let at = |k: usize| ((S8_LEAD_S + S8_EVERY_S * k as f64) * RATE as f64).round() as usize;
    let mut quiet = vec![0f32; total];
    let mut noisy = vec![0f32; total];
    // 付けない側は 3ms 早い
    let early = (0.003 * RATE as f64) as usize;
    for k in 0..n {
        quiet[at(k)..at(k) + burst.len()].copy_from_slice(&burst);
        noisy[at(k) - early..at(k) - early + burst.len()].copy_from_slice(&burst);
    }
    // ほかの音：クリックより 10dB 大きい 1kHz を 0.3 秒（クリック 4 の 0.6 秒前まで）。クリック 7 の 0.4 秒前に、断られる 20ms の音
    let tone = |x: &mut [f32], from: usize, len: usize, amp: f32| {
        for i in 0..len {
            x[from + i] += amp * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / RATE as f32).sin();
        }
    };
    let loud = 10f32.powf(-26.0 / 20.0);
    tone(&mut noisy, at(4) - (0.9 * RATE as f64) as usize, (0.3 * RATE as f64) as usize, loud);
    tone(&mut noisy, at(7) - (0.4 * RATE as f64) as usize, (0.02 * RATE as f64) as usize, loud);
    let t0 = 5_000_000_000u64;
    let (q, p) = (Loopback::from_samples(RATE, quiet, t0), Loopback::from_samples(RATE, noisy, t0));
    let scan = scan_clicks(&q);
    assert_eq!(scan.found.len(), n, "quiet side: {:?}", scan.misses);
    for (k, f) in scan.found.iter().enumerate() {
        let want = t0 as f64 + at(k) as f64 * 1e9 / RATE as f64;
        assert!((f.ns - want).abs() < 0.2e6, "click {k}: {} ns off", f.ns - want);
        match click_near(&p, f.ns, S8_SEARCH_MS) {
            Ok(g) => assert!(((f.ns - g.ns) / 1e6 - 3.0).abs() < 0.2, "click {k}: diff {} ms", (f.ns - g.ns) / 1e6),
            Err(why) => panic!("click {k} on the noisy side: {why}"),
        }
    }
    // 雑音の多い側を全部探すと、大きい音が候補になり断られる。それでも、そのすぐあとのクリックを飛ばさない
    let all = scan_clicks(&p);
    assert!(all.misses.values().sum::<usize>() >= 1, "{:?}", all.misses);
    assert_eq!(all.found.len(), n, "noisy side: {:?}", all.misses);
}

/// 10.3 の8 の合否の読み方（`s8_classify`・`S8Section::finish`・`s8_judge`）を、2026-12-07 の3回の記録の数で確かめる
/// （デバイスは開かない・音は鳴らさない。手で走らせる）。数は記録の要約（summary.txt）の「回ごとの差」と「記録」から写した
/// （デバイスの名前は写していない。時刻は曲の頭からの秒）。
/// - プラグインを一度も付けない2回（`run-1796576673`・`run-1796576817`）：どの区間も乱れにならない
///   （前の読み方では、時刻の刻みの ±1ms の揺れと、差の幅 1.04・1.94ms で、2回とも「判定できない」になった）。
///   真ん中の区間を前後の平均と比べると ±1ms の中（前の「直前と直後のどちらとも」なら `run-1796576673` の区間 2 が 1.046ms で落ちる）
/// - L 10・100・500ms の回（`run-1796576241`）：区間 1〜5 は乱れず、L 10・100ms は通る。38.47 秒の、両方の録る流れが
///   同じだけ延びたつっかえ（+7.97・+8.08ms）は乱れにしない。110 秒の食い違ったつっかえ（+8.02・+17.59ms）とそのあとの入り直し
///   （B15）で区間 6・7 が乱れ、L 500ms だけが「判定できない」になる
#[test]
#[ignore]
fn sync8_judge_reads_the_records_of_2026_12_07() {
    use click_onset::Found;
    struct Rec {
        name: &'static str,
        order: Vec<Option<f64>>,
        /// 区間ごとの差（ms。クリックの順）と、付けた側で見つかったクリックの数
        diffs: [&'static [f64]; 7],
        found: [usize; 7],
        /// 録る流れの 1ms を超えた飛び（出力, 秒, ms）
        breaks: &'static [(usize, f64, f64)],
        /// 録る流れの Xrun（出力, 秒）
        xruns: &'static [(usize, f64)],
        /// 音声スレッドのログ（秒, 中身）
        logs: &'static [(f64, &'static str)],
    }
    let none7 = vec![None; 7];
    let recs = [
        Rec {
            name: "run-1796576241",
            order: s8_order(Some("0,10,0,100,0,500,0")),
            diffs: [
                &[-1.039, -0.729, -1.050, -1.212, -1.629, -0.694, -1.439, -1.057, -1.435],
                &[-0.804, -1.090, -0.827, -1.006, -0.592, -0.809, -0.874, -0.410, -1.129],
                &[-0.819, -1.352, -1.276, -0.376, -1.387, -1.153, -1.219, -1.063, -1.175],
                &[-0.602, -0.416, -1.088, -0.617, -1.174, -0.719, -1.220, -1.025, -0.706],
                &[-1.228, -0.700, -1.388, -0.423, 0.062, -0.230, -0.392, -0.369],
                &[-0.482, -0.565, -1.259, -1.615, -10.120, -25.284, -24.828, -24.359, -23.945],
                &[-19.194, -20.717, -21.148, -21.972, -21.955, -22.633, -22.302, -21.659],
            ],
            found: [9; 7],
            breaks: &[
                (1, 11.11, -1.01),
                (1, 11.26, -1.03),
                (1, 11.44, -1.01),
                (1, 12.87, 1.00),
                (1, 14.42, -1.00),
                (1, 21.31, -1.02),
                (0, 38.47, 7.97),
                (1, 38.47, 8.08),
                (1, 108.69, -1.01),
                (0, 110.08, 8.02),
                (1, 110.09, 17.59),
            ],
            xruns: &[(0, -0.30), (1, -0.30), (0, 38.45), (1, 38.45), (0, 110.07), (1, 110.07), (1, 110.07)],
            logs: &[(110.69, "output 1: off by -22.2 ms; re-entering"), (111.61, "output 1: off by -20.5 ms; re-entering")],
        },
        Rec {
            name: "run-1796576673",
            order: none7.clone(),
            diffs: [
                &[0.256, 0.335, 0.152, -0.223, -0.090, -0.351, -0.568, -0.434, -0.703],
                &[-0.700, -0.974, -1.269, -0.708, -1.437, -0.925, -1.407, -1.373, -1.340],
                &[-0.769, -0.456, -1.415, -1.395, -1.660, -2.285, -2.347, -2.397],
                &[-2.610, -2.249, -2.348, -2.575, -2.442, -2.240, -1.640, -2.159, -2.140],
                &[-2.222, -2.081, -1.874, -1.830, -1.889, -1.793, -1.810, -1.359, -1.927],
                &[-1.333, -1.607, -1.525, -1.761, -1.711, -1.674, -1.289, -1.285, -1.243],
                &[-1.254, -1.018, -1.344, -1.540, -0.768, -1.389, -1.205, -1.194, -1.025],
            ],
            found: [9, 9, 8, 9, 9, 9, 9],
            breaks: &[(1, 0.86, -1.00), (1, 53.53, -1.00), (1, 65.89, 1.09), (1, 65.90, -1.31), (1, 66.80, -1.13), (1, 115.36, -1.03)],
            xruns: &[(0, -0.31), (1, -0.30)],
            logs: &[],
        },
        Rec {
            name: "run-1796576817",
            order: none7.clone(),
            diffs: [
                &[-0.379, -0.415, -0.587, -0.568, -0.380, -0.375, -0.519, -0.357, -0.678],
                &[-0.609, -0.642, -0.056, -0.168, 0.354, 0.331, -0.078, -0.231, -0.287],
                &[-0.766, -1.015, -0.952, -1.159, -0.832, -1.686, -1.723, -1.528, -1.762],
                &[-1.563, -1.941, -2.364, -2.315, -2.457, -2.127, -2.043, -2.212, -1.548],
                &[-2.328, -2.101, -2.336, -1.477, -2.084, -1.955, -2.215, -1.731, -1.969],
                &[-2.059, -1.988, -2.260, -2.387, -1.984, -2.405, -2.103, -2.360, -2.129],
                &[-1.972, -1.978, -1.843, -2.239, -2.190, -2.256, -1.634, -2.182, -1.875],
            ],
            found: [9; 7],
            breaks: &[(1, 1.53, 1.04), (1, 1.53, -1.20), (1, 22.63, 1.16), (1, 114.75, -1.01), (1, 131.72, 1.01)],
            xruns: &[(0, -0.31), (1, -0.31)],
            logs: &[],
        },
    ];
    let mut out = vec![];
    for r in &recs {
        // 曲の頭を QPC の 0 に置く（ns ＝ 秒 × 1e9）
        let ns = |s: f64| s * 1e9;
        let mut raw = S8Raw::default();
        for &(side, s, ms) in r.breaks {
            raw.breaks[side].push((ns(s), ms, true));
        }
        for &(side, s) in r.xruns {
            raw.errors[side].push((ns(s), "Xrun: A buffer underrun or overrun occurred.".into()));
        }
        for &(s, m) in r.logs {
            raw.others.push((ns(s), format!("ログ（INFO）：{m}")));
        }
        let events = s8_classify(&raw);
        let mut secs = vec![];
        for (s, l_ms) in r.order.iter().enumerate() {
            let ks: Vec<usize> = (s * S8_PER_SECTION + S8_SETTLE_CLICKS..(s + 1) * S8_PER_SECTION).collect();
            // 付けた側は格子どおり、大きさはプラグインありの区間だけ x0.5。付けない側は差から戻す
            let amp = (if l_ms.is_some() { 0.5f32 } else { 1.0 }) * 10f32.powf(S8_CLICK_DB as f32 / 20.0);
            let at = |k: usize| ns(S8_LEAD_S + S8_EVERY_S * k as f64);
            let mut sec = S8Section { label: s8_label(*l_ms), l_ms: *l_ms, ..Default::default() };
            sec.plugged = ks.iter().take(r.found[s]).map(|&k| (k, Found { ns: at(k), peak: amp })).collect();
            sec.diffs = r.diffs[s].to_vec();
            sec.plain = ks.iter().zip(r.diffs[s].iter()).map(|(&k, d)| (k, Found { ns: at(k) - d * 1e6, peak: amp })).collect();
            sec.finish(s8_window(&ks, 0.0), &events, 0.0);
            secs.push(sec);
        }
        let v = s8_judge(&secs);
        out.push((r.name, secs, v, events));
    }

    // プラグインを一度も付けない2回：どの区間も乱れない。真ん中の区間は前後の平均から ±1ms の中
    for (name, secs, v, _) in &out[1..] {
        for (s, sec) in secs.iter().enumerate() {
            assert!(sec.unsettled.is_empty(), "{name} 区間 {}：{:?}", s + 1, sec.unsettled);
        }
        assert!(v.fails.is_empty() && v.unsure.is_empty(), "{name}：{:?} {:?}", v.fails, v.unsure);
        assert_eq!(v.plain_check.len(), 5, "{name}");
        for (s, d) in &v.plain_check {
            assert!(d.abs() <= S8_TOL_MS, "{name} 区間 {}：前後の平均から {d:+.3} ms", s + 1);
        }
    }
    // 前の読み方（直前と直後のどちらとも ±1ms）なら、run-1796576673 の区間 2 は落ちていた
    let m: Vec<f64> = out[1].1.iter().map(|s| s.median.unwrap()).collect();
    assert!((m[1] - m[0]).abs() > S8_TOL_MS, "{:+.3}", m[1] - m[0]);

    // L 10・100・500ms の回
    let (name, secs, v, events) = &out[0];
    for (s, sec) in secs.iter().enumerate().take(5) {
        assert!(sec.unsettled.is_empty(), "{name} 区間 {}：{:?}", s + 1, sec.unsettled);
    }
    assert!(secs[1].notes.iter().any(|n| n.contains("両方の録る流れが同じだけ延びた")), "{:?}", secs[1].notes);
    assert!(!secs[5].unsettled.is_empty() && !secs[6].unsettled.is_empty());
    // 110 秒：付けない側 +8.02・付けた側 +17.59 は、どちらも乱れ（組にならない）。入り直しのログも乱れ
    let at110: Vec<&String> = events.disturb.iter().filter(|(ns, _)| (110.0e9..112.0e9).contains(ns)).map(|(_, m)| m).collect();
    assert_eq!(at110.len(), 4, "{at110:?}");
    assert!(events.notes.iter().all(|(_, m)| !m.contains("17.59")));
    assert!(v.fails.is_empty(), "{:?}", v.fails);
    assert!(!v.unsure.is_empty());
    for u in &v.unsure {
        assert!(u.starts_with("L 500ms（区間 6）") || u.starts_with("プラグインなし（区間 7）"), "{u}");
    }
    assert!(v.unsure.iter().any(|u| u.contains("前後の平均を基準にできない")), "{:?}", v.unsure);
    assert!(v.cmp_text.contains("L 10ms（区間 2）：中央値 -0.827 ms − 前後の平均 -1.116 ms = +0.289 ms"), "{}", v.cmp_text);
    assert!(v.cmp_text.contains("L 100ms（区間 4）：中央値 -0.719 ms − 前後の平均 -0.791 ms = +0.072 ms"), "{}", v.cmp_text);
}

/// 上限（0.5 秒）を大きく超える L の申告（2^31 フレーム。2つ並ぶと u32 で 2^32）：外して素通りにし、確保も
/// 塗りつぶしもしない（切っても固まらない）。足すなら断る。画面の大きさの申告が巨大でも窓は上限に収まる。
/// 穴（開発台帳の B14）：どこにも許さない（門を開け直すたびに新しい `ThreadRig` で始めるので、入り直しの途中の穴も無い）
#[test]
#[ignore]
fn huge_latency_is_passed_through_without_harm() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let (latency, r) = load(&c, vec![spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false))), spec(HUGE, None), spec(HUGE, None)]);
    assert_eq!(latency, 480);
    let st: Vec<PluginStatus> = r.iter().map(|p| p.status).collect();
    assert_eq!(st, [PluginStatus::Active, PluginStatus::TooLate, PluginStatus::TooLate]);
    assert_eq!(r[1].latency, 0x8000_0000);
    assert!(matches!(ask(&c, Request::Latency), Ok(FromChild::Latency { latency: 480, .. })));
    match ask(&c, Request::Add { plugin: spec(HUGE, None) }) {
        Ok(FromChild::Rejected { plugin, .. }) => assert_eq!(plugin.status, PluginStatus::TooLate),
        other => panic!("add: {other:?}"),
    }
    // 門を開け直す（切る）たびに、外したプラグインに何もしない（固まらない）
    for serial in 1..=3 {
        let mut rig = ThreadRig::new(Some(c.link(latency, serial).expect("ready")));
        sound_through_the_child(&mut rig, "huge latency");
        pump_for(&mut rig, Duration::from_millis(300));
        assert!(rig.plugin_attached() && !c.is_stopped(), "the child was stopped after a cut");
    }
    // 巨大な画面の申告
    done(&c, Request::OpenEditor { index: 1, title: "PL Test".into(), near: 0 });
    let end = Instant::now() + Duration::from_secs(5);
    let top = loop {
        if let Some(&t) = top_windows(c.pid(), w!("PLPlayerPluginEditor")).first() {
            break t;
        }
        assert!(Instant::now() < end, "no editor window");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut cr = RECT::default();
    unsafe { GetClientRect(top, &mut cr) }.unwrap();
    assert!(cr.right <= 8_192 && cr.bottom <= 8_192, "the editor is {}x{}", cr.right, cr.bottom);
    assert!(!ev.try_iter().any(|e| matches!(e, ChildEvent::Stopped { .. } | ChildEvent::NotResponding(true))));
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)));
}

/// 状態を出さないプラグイン：空の状態を成功として返さない（取れたものだけ返る）。新しいレートを断ったら「断った」で
/// 素通りになり、受けるレートに戻すと戻る
#[test]
#[ignore]
fn a_plugin_that_refuses_state_and_rate() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    load(&c, vec![spec(A, None), spec(PICKY, None)]);
    match ask(&c, Request::GetState { index: 1 }) {
        Ok(FromChild::States { states, .. }) => assert!(states.is_empty(), "an empty state was returned as if it were saved"),
        other => panic!("get state: {other:?}"),
    }
    match ask(&c, Request::SetRate { rate: 44_100 }) {
        Ok(FromChild::Latency { latency: 0, .. }) => {}
        other => panic!("set rate: {other:?}"),
    }
    let changed = |want: PluginStatus| match wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. })) {
        ChildEvent::ChainChanged { plugins, .. } => {
            assert_eq!(plugins[0].status, PluginStatus::Active);
            assert_eq!(plugins[1].status, want);
        }
        _ => unreachable!(),
    };
    changed(PluginStatus::Init);
    assert!(matches!(ask(&c, Request::SetRate { rate: 48_000 }), Ok(FromChild::Latency { .. })));
    changed(PluginStatus::Active);
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!(out.reason, StopReason::Exited);
    let idx: Vec<u32> = out.states.iter().map(|s| s.index).collect();
    assert_eq!(idx, [0], "only the state that could be taken comes back");
}

/// レートを断ったあと、レートの頼みでない動かし直し（L の変更）が来ても「断った」のまま（古いレートの設定で
/// 動かさない）。受けるレートに戻すと戻る
#[test]
#[ignore]
fn a_refused_rate_stays_refused_through_other_restarts() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let (latency, _) = load(&c, vec![spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false))), spec(PICKY, None)]);
    assert_eq!(latency, 480);
    let status = |e: &ChildEvent| match e {
        ChildEvent::ChainChanged { latency, plugins, .. } => Some((*latency, plugins[1].status)),
        _ => None,
    };
    assert!(matches!(ask(&c, Request::SetRate { rate: 44_100 }), Ok(FromChild::Latency { .. })));
    let e = wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. }));
    assert_eq!(status(&e).map(|s| s.1), Some(PluginStatus::Init));
    // 断ったプラグインの L を変える（プラグインが kLatencyChanged で動かし直しを頼む。レートの頼みではない）
    done(&c, Request::TestSetParam { index: 1, param: P_LATENCY, value: 10.0 / 600.0 });
    std::thread::sleep(Duration::from_millis(1_000));
    for e in ev.try_iter() {
        assert_ne!(status(&e).map(|s| s.1), Some(PluginStatus::Active), "the refusal was lifted without the rate being accepted");
    }
    match ask(&c, Request::Move { from: 1, to: 1 }) {
        Ok(FromChild::Chain { latency, plugins, .. }) => {
            assert_eq!(plugins[1].status, PluginStatus::Init, "the refusal was lifted without the rate being accepted");
            assert_eq!(latency, 441, "only A counts (10ms at 44.1kHz)");
        }
        other => panic!("chain: {other:?}"),
    }
    // 受けるレートに戻すと、新しい L で戻る
    assert!(matches!(ask(&c, Request::SetRate { rate: 48_000 }), Ok(FromChild::Latency { latency: 960, .. })));
    let e = wait_event(&ev, Duration::from_secs(5), |e| matches!(e, ChildEvent::ChainChanged { .. }));
    assert_eq!(status(&e), Some((960, PluginStatus::Active)));
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!(out.reason, StopReason::Exited);
}

/// 大きい状態（12MiB × 3）：取れて、止めるときに全部返る（読み役が最後の行を読み終えてから取る）
#[test]
#[ignore]
fn big_states_all_come_back_on_stop() {
    for _ in 0..3 {
        let sup = Supervisor::with_exe(exe()).unwrap();
        let c = start(&sup);
        load(&c, vec![spec(BIG, None), spec(BIG, None), spec(BIG, None)]);
        match ask(&c, Request::GetState { index: 2 }) {
            Ok(FromChild::States { states, .. }) => assert_eq!(b64_decode(&states[0].state.component).unwrap().len(), 44 + (12 << 20)),
            other => panic!("get state: {other:?}"),
        }
        let out = c.stop().recv_timeout(Duration::from_secs(30)).expect("stop");
        assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)));
        let idx: Vec<u32> = out.states.iter().map(|s| s.index).collect();
        assert_eq!(idx, [0, 1, 2], "a state was lost on stop");
        for s in &out.states {
            assert_eq!(b64_decode(&s.state.component).unwrap().len(), 44 + (12 << 20));
        }
    }
}

/// ダイアログを出したまま止める：保存して終わる（3 秒で止められない）。外す頼みが後回しになっていても同じ
#[test]
#[ignore]
fn stop_while_a_dialog_is_up() {
    for remove_first in [false, true] {
        let sup = Supervisor::with_exe(exe()).unwrap();
        let c = start(&sup);
        load(&c, vec![spec(A, None)]);
        done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
        let (_, view, button) = editor_parts(c.pid(), w!("Dialog"));
        click(view, 1, button);
        let end = Instant::now() + Duration::from_secs(5);
        while titled_windows(c.pid(), w!("#32770"), w!("PL Test Fx")).is_empty() {
            assert!(Instant::now() < end, "the dialog did not appear");
            std::thread::sleep(Duration::from_millis(10));
        }
        let removed = remove_first.then(|| c.request(Request::Remove { index: 0 }));
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
        assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)), "remove first {remove_first}");
        assert!(t.elapsed() < Duration::from_secs(3), "stop waited for the grace period");
        if let Some(rx) = removed {
            assert!(matches!(rx.recv_timeout(Duration::from_secs(1)), Ok(Ok(FromChild::Chain { .. }))));
            assert!(out.states.is_empty());
        } else {
            assert_eq!(out.states.len(), 1);
        }
    }
}

/// 大きさを変えられる画面の窓を最小化しても、0×0 をプラグインへ渡さない（B は 0×0 で落ちる）
#[test]
#[ignore]
fn minimizing_a_resizable_editor_does_not_pass_zero_size() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    load(&c, vec![spec(B, None)]);
    done(&c, Request::OpenEditor { index: 0, title: "PL Test".into(), near: 0 });
    let (top, _, _) = editor_parts(c.pid(), w!("Dialog"));
    unsafe {
        let _ = ShowWindow(top, SW_MINIMIZE);
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(matches!(ask(&c, Request::Status), Ok(FromChild::Status { .. })));
    unsafe {
        let _ = ShowWindow(top, SW_RESTORE);
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(!c.is_stopped() && !ev.try_iter().any(|e| matches!(e, ChildEvent::Stopped { .. })), "the plugin got a zero size");
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!(out.reason, StopReason::Exited);
}

/// 読み込み（11 秒かかるプラグインを足す）の間に、ほかのプラグインの L が変わっても、無音で待たせて子を止めない。
/// 読み終わったら動かし直して新しい L を知らせる。
/// 穴（開発台帳の B14）：どこにも許さない（待たせる間も子は無音の帰りを返す。穴ではない）
#[test]
#[ignore]
fn a_slow_load_does_not_stall_a_latency_change() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let (latency, _) = load(&c, vec![spec(A, Some(fx_state(1.0, 10.0, 0.0, 0.0, false)))]);
    let mut rig = ThreadRig::new(Some(c.link(latency, 1).expect("ready")));
    sound_through_the_child(&mut rig, "slow load");
    // 続けて送る（子の UI スレッドが2つを同じ回で扱う）
    let set = c.request(Request::TestSetParam { index: 0, param: P_LATENCY, value: 20.0 / 600.0 });
    let add = c.request(Request::Add { plugin: spec(SLOW, None) });
    let t0 = Instant::now();
    let mut added = None;
    let mut new_latency = None;
    while added.is_none() || new_latency.is_none() {
        assert!(t0.elapsed() < Duration::from_secs(25), "the add or the latency notice never came");
        rig.step();
        for e in ev.try_iter() {
            match e {
                ChildEvent::NotResponding(true) => panic!("not responding at {:?}", t0.elapsed()),
                ChildEvent::Stopped { reason, .. } => panic!("stopped ({reason:?}) at {:?}", t0.elapsed()),
                ChildEvent::ChainChanged { latency, .. } => new_latency = Some(latency),
                _ => {}
            }
        }
        if let Ok(r) = add.try_recv() {
            added = Some(r);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(t0.elapsed() >= Duration::from_secs(10), "the slow plugin was not slow");
    assert!(matches!(set.try_recv(), Ok(Ok(FromChild::Done { .. }))));
    assert!(matches!(added, Some(Ok(FromChild::Chain { .. }))), "{added:?}");
    assert_eq!(new_latency, Some(960));
    drop(c);
}

// ---------------- 探す（4章。4段目のあとの直し） ----------------

/// 試験用のプラグインのうち、種類が Audio Module Class のもの（`test-plugins\fx\src\lib.rs` の工場の表。コントローラは入らない）
const AUDIO_CLASSES: [(&[u8; 16], &str); 7] = [
    (A, "PL Test Fx A"),
    (B, "PL Test Fx B"),
    (MONO, "PL Test Mono"),
    (HUGE, "PL Test Huge"),
    (PICKY, "PL Test Picky"),
    (BIG, "PL Test Big"),
    (SLOW, "PL Test Slow"),
];

/// 探す役の子に1つ読ませる
fn scan(c: &Child, path: &Path) -> Result<FromChild, ReqError> {
    ask(c, Request::Scan { path: path.to_string_lossy().into_owned() })
}

/// 探す役（`Request::Scan`）：本物の子が束を読んでクラスを返し、落ちない。同じ子で何回読んでも、
/// 古い1ファイルの形（束の中の DLL を直に）でも、工場の無い DLL（相方の DLL）でも落ちない。
/// 前は工場から取った `IPluginFactory2` を DLL を外したあとに手放し、1つ読むたびに子が落ちていた（0xC0000005）
#[test]
#[ignore]
fn the_scan_host_reads_the_bundle_and_stays_up() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = sup.spawn(pl_player_lib::plugins::limits::SCAN_SLOT, RATE).expect("spawn the scan host");
    assert!(c.wait_ready(Duration::from_secs(30)), "the scan host did not get ready");
    let ev = c.events();
    let b = bundle();
    let inner = b.join("Contents").join("x86_64-win").join("PL Test Fx.vst3");
    for (round, path) in [&b, &b, &inner].into_iter().enumerate() {
        match scan(&c, path) {
            Ok(FromChild::Classes { status: None, classes, .. }) => {
                let got: Vec<(String, &str)> = classes.iter().map(|k| (k.cid.clone(), k.name.as_str())).collect();
                let want: Vec<(String, &str)> = AUDIO_CLASSES.iter().map(|(cid, n)| (hex(cid), *n)).collect();
                assert_eq!(got, want, "round {round}");
                for k in &classes {
                    assert_eq!((k.vendor.as_str(), k.version.as_str()), ("PL Player test", "0.1.0"), "round {round}");
                    assert_eq!(k.sub_categories, vec!["Fx".to_string()], "round {round}");
                }
            }
            other => panic!("round {round} ({}): {other:?}", path.display()),
        }
        assert!(!c.is_stopped(), "the scan host stopped after round {round}");
    }
    // 工場の無い DLL（相方）は「断った」・無いファイルは「見つかりません」で返り、子は落ちない
    let companion = b.join("Contents").join("x86_64-win").join("pl_test_companion.dll");
    assert!(matches!(scan(&c, &companion), Ok(FromChild::Classes { status: Some(PluginStatus::Init), .. })), "the companion DLL");
    let nothing = b.with_file_name("Nothing Here.vst3");
    assert!(matches!(scan(&c, &nothing), Ok(FromChild::Classes { status: Some(PluginStatus::NotFound), .. })));
    // 読み終えても子は生きていて、ほかの頼みにも返事をする
    assert!(matches!(ask(&c, Request::Status), Ok(FromChild::Status { .. })));
    assert!(!ev.try_iter().any(|e| matches!(e, ChildEvent::Stopped { .. })), "the scan host must not stop");
    let out = c.stop().recv_timeout(Duration::from_secs(15)).expect("stop");
    assert_eq!((out.reason, out.exit_code), (StopReason::Exited, Some(0)));
}

/// 本体の側の道筋（`plugins::scan::run` と本物の探す役 `ChildLoader`）：束のあるフォルダを探すと、Fx のクラスが全部
/// 一覧に入り、読めなかったものは無い。保存して読み戻しても同じ（司令塔の `scan_done` と同じ `sanitize`・`save_catalog`）
#[test]
#[ignore]
fn scanning_a_folder_puts_the_test_plugins_in_the_catalog() {
    use pl_player_lib::db::Db;
    use pl_player_lib::plugins::scan::{run, ChildLoader, Progress};
    use pl_player_lib::plugins::store::{load_catalog, save_catalog};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    let b = bundle();
    let root = b.parent().unwrap().to_path_buf();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut loader = ChildLoader::new(Supervisor::with_exe(exe()).unwrap(), cancel.clone());
    let mut last = Progress::default();
    let doc = run(&[root], &mut loader, &mut |p| last = p, &|| false, 1).expect("not cancelled");
    drop(loader);
    assert!(doc.failed.is_empty(), "nothing should fail: {:?}", doc.failed);
    assert_eq!((last.done, last.total, last.failed), (1, 1, 0));
    let path = b.to_string_lossy().into_owned();
    let mut got: Vec<(String, String)> = doc.entries.iter().map(|e| (e.cid.clone(), e.name.clone())).collect();
    got.sort();
    let mut want: Vec<(String, String)> = AUDIO_CLASSES.iter().map(|(cid, n)| (hex(cid), n.to_string())).collect();
    want.sort();
    assert_eq!(got, want);
    assert!(doc.entries.iter().all(|e| e.path == path && e.vendor == "PL Player test" && e.version == "0.1.0" && e.kind.is_empty()), "{:?}", doc.entries);

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("test-tmp").join(format!("plp-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let db = Db::open(&dir.join("library.db"), dir.join("thumbs")).unwrap();
        let doc = doc.sanitize();
        assert_eq!(doc.entries.len(), AUDIO_CLASSES.len());
        save_catalog(&db, &doc).unwrap();
        let back = load_catalog(&db);
        assert_eq!(back, doc);
        assert!(back.find(&hex(A), &path).is_some(), "足すときに一覧で引ける");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

trait WideZ {
    fn encode_wide_z(&self) -> Vec<u16>;
}

impl WideZ for std::ffi::OsStr {
    fn encode_wide_z(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(std::iter::once(0)).collect()
    }
}

/// 10.3 の8（`two_outputs_stay_in_step_through_plugin_latency`）で使う、録る流れとクリックの立ち上がりの探し方。
/// **`tests\sync_probe.rs`（`loopback_click_probe`）から写した**（テストの間で共有できないため）。写したのは
/// `click_burst`・`tone_window_len`・`tone_envelope`・`median_f32`・`above_run`・`half_crossings`・`click_shape`・`find_click_onset`
/// （と定数・`Onset`・`HitMiss`）・`CapPacket`・`packet_end_ns`・`packet_jump_ns`・`packets_connect`・`CaptureFeed`・`build_capture`・`instant_ns`。
/// 中身は変えていない（`CapPacket` から使わない `callback_ns`・`qpc_ns` を外し、`CaptureFeed`・`build_capture` から QPC の読み出しを外した。
/// `build_capture` のエラーの受け口は、エラーに QPC の時刻を添える（乱れた区間を見分けるため。2026-12-07）。
/// 向こうを直したら、こちらも合わせる。`Loopback` から下はここで足した（向こうの `CaptureTrack`・`Capturing` の代わりに、録ったものを全部手元に置く）
mod click_onset {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use cpal::traits::{DeviceTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample};
    use pl_player_lib::audio::devices::{self, DeviceInfo};

    /// クリックの前後を弱める長さ（ms）。`click_burst` に渡す値
    pub const CLICK_FADE_MS: f64 = 0.5;
    /// 高さを見分ける窓の長さ（ms。ハン窓）
    const TONE_WINDOW_MS: f64 = 2.0;
    /// 見つけたとみなす大きさの下限（振幅。-80 dBFS）
    const ONSET_MIN_PEAK: f32 = 1e-4;
    /// 窓の中の中央値（雑音の目安）に対して、これだけ大きくないと「小さい」で断る（dB）
    const ONSET_MIN_SNR_DB: f64 = 20.0;
    /// 同じ高さで、見つけたものの半分以上の山がほかにもあれば「紛らわしい」で断る
    const ONSET_MAX_RIVAL: f32 = 0.5;
    /// クリックの所で「隣の高さ（＋1kHz）」がふだんより上がった分が、きれいなクリックより山のこの割合以上大きければ断る
    const ONSET_MAX_OFF_EXTRA: f32 = 0.3;
    /// パケットの時刻のつながりを許す幅。これより飛んだら、そこで途切れたとみなす
    const CAPTURE_GAP_TOL_NS: u64 = 1_000_000;

    /// クリック1回の波形（モノラル）。正弦波を `dur_ms` だけ、前後 `fade_ms` を半分の余弦で弱める。
    pub fn click_burst(freq_hz: f64, rate: u32, dur_ms: f64, fade_ms: f64, amp: f32) -> Vec<f32> {
        let n = ((dur_ms / 1000.0) * rate as f64).round().max(1.0) as usize;
        let fade = (((fade_ms / 1000.0) * rate as f64).round() as usize).min(n / 2);
        (0..n)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let edge = i.min(n - 1 - i);
                let g = if fade > 0 && edge < fade {
                    0.5 - 0.5 * (std::f64::consts::PI * (edge as f64 + 0.5) / fade as f64).cos()
                } else {
                    1.0
                };
                (amp as f64 * g * (2.0 * std::f64::consts::PI * freq_hz * t).sin()) as f32
            })
            .collect()
    }

    fn tone_window_len(rate: u32) -> usize {
        ((rate as f64 * TONE_WINDOW_MS / 1000.0).round() as usize).max(4)
    }

    /// 高さ `freq_hz` の成分の大きさ（振幅）を、`m` 標本のハン窓をずらしながら出す。戻り値の i 番目は標本 i〜i+m−1 の窓
    fn tone_envelope(x: &[f32], rate: u32, freq_hz: f64, m: usize) -> Vec<f32> {
        if m == 0 || x.len() < m {
            return vec![];
        }
        let w = 2.0 * std::f64::consts::PI * freq_hz / rate as f64;
        let big = 2.0 * std::f64::consts::PI / m as f64;
        let ws = [w, w - big, w + big];
        let pre: Vec<Vec<(f64, f64)>> = ws
            .iter()
            .map(|&wj| {
                let mut v = Vec::with_capacity(x.len() + 1);
                let (mut re, mut im) = (0f64, 0f64);
                v.push((re, im));
                for (k, &xv) in x.iter().enumerate() {
                    let ph = wj * k as f64;
                    re += xv as f64 * ph.cos();
                    im -= xv as f64 * ph.sin();
                    v.push((re, im));
                }
                v
            })
            .collect();
        let norm = m as f64 / 2.0;
        (0..=x.len() - m)
            .map(|i| {
                let sum = |j: usize| (pre[j][i + m].0 - pre[j][i].0, pre[j][i + m].1 - pre[j][i].1);
                let (a, b, c) = (sum(0), sum(1), sum(2));
                let th = big * (i as f64 - 0.5);
                let (ct, st) = (th.cos(), th.sin());
                let eb = (ct * b.0 + st * b.1, ct * b.1 - st * b.0);
                let ec = (ct * c.0 - st * c.1, ct * c.1 + st * c.0);
                let re = 0.5 * a.0 - 0.25 * (eb.0 + ec.0);
                let im = 0.5 * a.1 - 0.25 * (eb.1 + ec.1);
                (2.0 * (re * re + im * im).sqrt() / norm) as f32
            })
            .collect()
    }

    fn median_f32(v: &[f32]) -> f32 {
        if v.is_empty() {
            return 0.0;
        }
        let mut w = v.to_vec();
        w.sort_unstable_by(|a, b| a.total_cmp(b));
        w[w.len() / 2]
    }

    fn above_run(env: &[f32], p: usize, half: f32) -> (usize, usize) {
        let (mut a, mut b) = (p, p);
        while a > 0 && env[a - 1] >= half {
            a -= 1;
        }
        while b + 1 < env.len() && env[b + 1] >= half {
            b += 1;
        }
        (a, b)
    }

    fn half_crossings(env: &[f32], a: usize, b: usize, half: f32) -> (f64, f64) {
        let xl = {
            let (lo, hi) = (env[a - 1] as f64, env[a] as f64);
            (a - 1) as f64 + if hi > lo { (half as f64 - lo) / (hi - lo) } else { 0.5 }
        };
        let xr = {
            let (hi, lo) = (env[b] as f64, env[b + 1] as f64);
            b as f64 + if hi > lo { (hi - half as f64) / (hi - lo) } else { 0.5 }
        };
        (xl, xr)
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct ClickShape {
        width: f64,
        mid_offset: f64,
        off_ratio: f32,
    }

    fn click_shape(rate: u32, freq_hz: f64, burst_ms: f64, m: usize) -> Option<ClickShape> {
        let pad = m + 8;
        let burst = click_burst(freq_hz, rate, burst_ms, CLICK_FADE_MS, 1.0);
        let mut x = vec![0f32; pad];
        x.extend_from_slice(&burst);
        x.resize(x.len() + pad, 0.0);
        let env = tone_envelope(&x, rate, freq_hz, m);
        let (p, peak) = env.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
        let half = peak / 2.0;
        let (a, b) = above_run(&env, p, half);
        if a == 0 || b + 1 >= env.len() {
            return None;
        }
        let (xl, xr) = half_crossings(&env, a, b, half);
        let mid_env = (xl + xr) / 2.0;
        let off = tone_envelope(&x, rate, freq_hz + 1000.0, m).get(mid_env.round() as usize).copied().unwrap_or(0.0);
        Some(ClickShape { width: xr - xl, mid_offset: mid_env + (m as f64 - 1.0) / 2.0 - pad as f64, off_ratio: off / peak })
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Onset {
        pos: f64,
        peak: f32,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum HitMiss {
        NotCaptured,
        Gap,
        NoSignal,
        Weak,
        Truncated,
        WrongShape,
        NotTone,
        Ambiguous,
    }

    impl HitMiss {
        fn code(self) -> &'static str {
            match self {
                HitMiss::NotCaptured => "not_captured",
                HitMiss::Gap => "gap",
                HitMiss::NoSignal => "no_signal",
                HitMiss::Weak => "weak",
                HitMiss::Truncated => "truncated",
                HitMiss::WrongShape => "wrong_shape",
                HitMiss::NotTone => "not_tone",
                HitMiss::Ambiguous => "ambiguous",
            }
        }
    }

    fn find_click_onset(x: &[f32], rate: u32, freq_hz: f64, burst_ms: f64) -> Result<Onset, HitMiss> {
        let m = tone_window_len(rate);
        let shape = click_shape(rate, freq_hz, burst_ms, m).ok_or(HitMiss::NoSignal)?;
        let env = tone_envelope(x, rate, freq_hz, m);
        if env.len() < 3 {
            return Err(HitMiss::NotCaptured);
        }
        let (p, peak) = env.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).ok_or(HitMiss::NoSignal)?;
        if !(peak >= ONSET_MIN_PEAK) {
            return Err(HitMiss::NoSignal);
        }
        let noise = median_f32(&env);
        let snr_db = 20.0 * (peak as f64 / (noise as f64).max(1e-12)).log10();
        if snr_db < ONSET_MIN_SNR_DB {
            return Err(HitMiss::Weak);
        }
        let half = peak / 2.0;
        let (a, b) = above_run(&env, p, half);
        if a == 0 || b + 1 >= env.len() {
            return Err(HitMiss::Truncated);
        }
        let (xl, xr) = half_crossings(&env, a, b, half);
        let width = xr - xl;
        let tol = (0.5e-3 * rate as f64).max(0.25 * shape.width);
        if (width - shape.width).abs() > tol {
            return Err(HitMiss::WrongShape);
        }
        let mid_env = (xl + xr) / 2.0;
        let off_env = tone_envelope(x, rate, freq_hz + 1000.0, m);
        let off_rise = off_env.get(mid_env.round() as usize).copied().unwrap_or(0.0) - median_f32(&off_env);
        if off_rise / peak > shape.off_ratio + ONSET_MAX_OFF_EXTRA {
            return Err(HitMiss::NotTone);
        }
        let burst_len = (burst_ms / 1000.0 * rate as f64).round() as usize;
        let guard = m + burst_len;
        let (lo, hi) = (a.saturating_sub(guard), (b + guard).min(env.len() - 1));
        let rival = env.iter().enumerate().filter(|(i, _)| *i < lo || *i > hi).map(|(_, v)| *v).fold(0f32, f32::max);
        if rival >= ONSET_MAX_RIVAL * peak {
            return Err(HitMiss::Ambiguous);
        }
        Ok(Onset { pos: mid_env + (m as f64 - 1.0) / 2.0 - shape.mid_offset, peak })
    }

    /// 録った流れの1パケット（コールバック1回）
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    struct CapPacket {
        /// この流れのフレームの通し番号。取りこぼしたパケットのぶんも進める
        pos: u64,
        /// このパケットより前に、実際に手元へ渡したフレームの数
        stored_before: u64,
        frames: u32,
        /// cpal の入力の `capture`（WASAPI の GetBuffer が返す QPC。パケットの最初のフレームの時刻）
        capture_ns: u64,
    }

    fn packet_end_ns(p: &CapPacket, rate: u32) -> f64 {
        p.capture_ns as f64 + p.frames as f64 * 1e9 / rate as f64
    }

    fn packet_jump_ns(prev: &CapPacket, next: &CapPacket, rate: u32) -> f64 {
        next.capture_ns as f64 - packet_end_ns(prev, rate)
    }

    fn packets_connect(prev: &CapPacket, next: &CapPacket, rate: u32, tol_ns: u64) -> bool {
        next.pos == prev.pos + prev.frames as u64 && packet_jump_ns(prev, next, rate).abs() <= tol_ns as f64
    }

    /// コールバックの中で、録った音をモノラルにして輪へ渡す役。輪に空きが無ければ、そのパケットを丸ごと捨てて数える
    struct CaptureFeed {
        samples: rtrb::Producer<f32>,
        packets: rtrb::Producer<CapPacket>,
        pos: u64,
        stored: u64,
        dropped: Arc<AtomicU64>,
    }

    impl CaptureFeed {
        fn push(&mut self, frames: usize, mono: impl Iterator<Item = f32>, capture_ns: u64) {
            if frames == 0 {
                return;
            }
            if self.samples.slots() >= frames && self.packets.slots() >= 1 {
                let rec = CapPacket { pos: self.pos, stored_before: self.stored, frames: frames as u32, capture_ns };
                for v in mono.take(frames) {
                    let _ = self.samples.push(v);
                }
                // 標本を先に書き、パケットの記録はあと（取り出す側はパケット → 標本の順に読む）
                let _ = self.packets.push(rec);
                self.stored += frames as u64;
            } else {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            self.pos += frames as u64;
        }
    }

    fn instant_ns(i: cpal::StreamInstant) -> u64 {
        i.as_nanos().min(u64::MAX as u128) as u64
    }

    fn build_capture<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        channels: usize,
        mut feed: CaptureFeed,
        errors: Arc<Mutex<Vec<(u64, String)>>>,
    ) -> Result<cpal::Stream, String>
    where
        T: SizedSample + Send + 'static,
        f32: FromSample<T>,
    {
        let ch = channels.max(1);
        let data_cb = move |data: &[T], info: &cpal::InputCallbackInfo| {
            let ts = info.timestamp();
            let frames = data.len() / ch;
            let mono = data.chunks_exact(ch).map(|f| f.iter().map(|&v| <f32 as FromSample<T>>::from_sample_(v)).sum::<f32>() / ch as f32);
            feed.push(frames, mono, instant_ns(ts.capture));
        };
        let err_cb = move |e: cpal::Error| {
            if let Ok(mut v) = errors.lock() {
                if v.len() < 100 {
                    v.push((pl_player_lib::audio::sync::qpc_now_ns(), format!("{:?}: {e}", e.kind())));
                }
            }
        };
        device.build_input_stream::<T, _, _>(*config, data_cb, err_cb, None).map_err(|e| format!("build_input_stream: {e}"))
    }

    // ---- ここから下は、このテストで足した

    /// 出力1つのループバック。録ったものは全部手元に置く（1回ぶんは 160 秒まで。モノラルの f32 で約 30MB）
    pub struct Loopback {
        stream: Option<cpal::Stream>,
        rate: u32,
        channels: usize,
        samples: rtrb::Consumer<f32>,
        packets: rtrb::Consumer<CapPacket>,
        dropped: Arc<AtomicU64>,
        /// （QPC ns, 中身）
        errors: Arc<Mutex<Vec<(u64, String)>>>,
        all: Vec<f32>,
        pk: Vec<CapPacket>,
    }

    impl Loopback {
        /// 出力デバイスに入力の流れを開く（cpal が AUDCLNT_STREAMFLAGS_LOOPBACK を付ける。`Capturing::open` と同じ）
        pub fn open(info: &DeviceInfo) -> Result<Self, String> {
            let device = devices::find_output(Some(&info.id)).ok_or("開けない")?;
            let cfg = device.default_output_config().map_err(|e| format!("default_output_config: {e}"))?;
            let (rate, channels) = (cfg.sample_rate(), cfg.channels() as usize);
            let (sp, sc) = rtrb::RingBuffer::<f32>::new((rate as usize * 4).max(1 << 16));
            let (pp, pc) = rtrb::RingBuffer::<CapPacket>::new(4096);
            let dropped = Arc::new(AtomicU64::new(0));
            let errors = Arc::new(Mutex::new(vec![]));
            let feed = CaptureFeed { samples: sp, packets: pp, pos: 0, stored: 0, dropped: dropped.clone() };
            let config = cpal::StreamConfig { channels: channels as u16, sample_rate: rate, buffer_size: cpal::BufferSize::Default };
            let stream = match cfg.sample_format() {
                SampleFormat::F32 => build_capture::<f32>(&device, &config, channels, feed, errors.clone()),
                SampleFormat::I16 => build_capture::<i16>(&device, &config, channels, feed, errors.clone()),
                SampleFormat::I32 => build_capture::<i32>(&device, &config, channels, feed, errors.clone()),
                SampleFormat::U16 => build_capture::<u16>(&device, &config, channels, feed, errors.clone()),
                SampleFormat::F64 => build_capture::<f64>(&device, &config, channels, feed, errors.clone()),
                other => Err(format!("扱っていない形式：{other:?}")),
            }?;
            stream.play().map_err(|e| format!("play: {e}"))?;
            Ok(Self { stream: Some(stream), rate, channels, samples: sc, packets: pc, dropped, errors, all: vec![], pk: vec![] })
        }

        /// 輪から取り出す（パケット → 標本 の順。取り出したパケットの標本は必ずそろっている）
        pub fn drain(&mut self) {
            while let Ok(p) = self.packets.pop() {
                self.pk.push(p);
            }
            let n = self.samples.slots();
            if n > 0 {
                if let Ok(chunk) = self.samples.read_chunk(n) {
                    let (a, b) = chunk.as_slices();
                    self.all.extend_from_slice(a);
                    self.all.extend_from_slice(b);
                    chunk.commit_all();
                }
            }
        }

        pub fn stop(&mut self) {
            drop(self.stream.take());
        }

        /// 要約の1行（形式・パケットの数・時刻の揺れ・途切れ・取りこぼし・エラー）
        pub fn describe(&self) -> String {
            let errors = self.errors();
            let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
            for (_, e) in &errors {
                *kinds.entry(e.as_str()).or_default() += 1;
            }
            let breaks = self.breaks();
            let small = breaks.iter().filter(|b| b.2 && b.1.abs() < super::S8_BREAK_MS).count();
            format!(
                "{} Hz・{} ch・{:.1} 秒・パケット {} 個・時刻の揺れ（{}〜{} ms）{} 回・途切れ（{} ms 以上かフレームが抜けた）{} 回・取りこぼし {} 個・エラー {:?}",
                self.rate,
                self.channels,
                self.all.len() as f64 / self.rate as f64,
                self.pk.len(),
                CAPTURE_GAP_TOL_NS as f64 / 1e6,
                super::S8_BREAK_MS,
                small,
                super::S8_BREAK_MS,
                breaks.len() - small,
                self.dropped.load(Ordering::Relaxed),
                kinds
            )
        }

        /// 録る流れのつながらない所（次のパケットの QPC 時刻・飛んだ ms・フレームの番号はつながっているか）。
        /// 時刻が `CAPTURE_GAP_TOL_NS`（1ms）を超えて飛んだものと、フレームが抜けたもの。2ms より小さい飛びを乱れにするかは呼ぶ側が決める
        pub fn breaks(&self) -> Vec<(u64, f64, bool)> {
            self.pk
                .windows(2)
                .filter(|w| !packets_connect(&w[0], &w[1], self.rate, CAPTURE_GAP_TOL_NS))
                .map(|w| (w[1].capture_ns, packet_jump_ns(&w[0], &w[1], self.rate) / 1e6, w[1].pos == w[0].pos + w[0].frames as u64))
                .collect()
        }

        /// 録る流れのエラー（Xrun など。受け取った QPC 時刻と中身）
        pub fn errors(&self) -> Vec<(u64, String)> {
            self.errors.lock().map(|v| v.clone()).unwrap_or_default()
        }

        /// 作った音から（探し方の確かめ。デバイスは開かない）。10ms ずつのパケットが `t0_ns` からつながって届いたことにする
        pub fn from_samples(rate: u32, all: Vec<f32>, t0_ns: u64) -> Self {
            let (_, samples) = rtrb::RingBuffer::<f32>::new(1);
            let (_, packets) = rtrb::RingBuffer::<CapPacket>::new(1);
            let step = (rate / 100) as u64;
            let pk = (0..all.len() as u64)
                .step_by(step as usize)
                .map(|s| CapPacket {
                    pos: s,
                    stored_before: s,
                    frames: step.min(all.len() as u64 - s) as u32,
                    capture_ns: t0_ns + s * 1_000_000_000 / rate as u64,
                })
                .collect();
            Self {
                stream: None,
                rate,
                channels: 1,
                samples,
                packets,
                dropped: Arc::new(AtomicU64::new(0)),
                errors: Arc::new(Mutex::new(vec![])),
                all,
                pk,
            }
        }
    }

    /// 見つけたクリック（立ち上がりの QPC 時刻 ns と、大きさ）
    #[derive(Clone, Copy, Debug)]
    pub struct Found {
        pub ns: f64,
        pub peak: f32,
    }

    pub struct Scan {
        pub found: Vec<Found>,
        /// 断った理由（`HitMiss` の code）と数
        pub misses: BTreeMap<&'static str, usize>,
    }

    /// `tone_envelope` を区切って出す（160 秒ぶんを一度に出すと、途中の和で 300MB を超えるため）。
    /// 窓ごとの大きさは、区切りの頭からの位相の取り方によらないので、続けて出したものと同じ
    fn envelope_chunked(x: &[f32], rate: u32, freq_hz: f64, m: usize) -> Vec<f32> {
        const STEP: usize = 1 << 18;
        if m == 0 || x.len() < m {
            return vec![];
        }
        let total = x.len() - m + 1;
        let mut env = Vec::with_capacity(total);
        let mut s = 0;
        while s < total {
            let n = STEP.min(total - s);
            env.extend(tone_envelope(&x[s..s + n + m - 1], rate, freq_hz, m));
            s += n;
        }
        env
    }

    /// 録った音を全部探す（ほかの音が混ざらない、付けた出力の側で使う）。1kHz の大きさが、録った音全体の中央値より 20dB 上
    /// （かつ -80 dBFS 以上）の所を候補にし、そこから 50ms の中のいちばん大きい所を真ん中に、前後 50ms を `find_click_onset` に掛ける。
    /// 見つけたら次は 1 秒あとから（クリックは 2 秒おき）。断ったら、その窓のすぐあとから（断った雑音のすぐあとのクリックを飛ばさない）。
    /// 前の作り（2026-12-06）は、候補の下限が「いちばん大きい所の 3 割」で、クリックより大きいほかの音があるとクリックが候補にならず、
    /// 断ったあとも 1 秒飛ばしていた（検査の指摘）
    pub fn scan_clicks(c: &Loopback) -> Scan {
        let rate = c.rate;
        let mut out = Scan { found: vec![], misses: BTreeMap::new() };
        let m = tone_window_len(rate);
        let env = envelope_chunked(&c.all, rate, super::S8_CLICK_HZ, m);
        if env.is_empty() {
            return out;
        }
        let noise = median_f32(&env.iter().step_by(16).copied().collect::<Vec<_>>());
        let thr = ONSET_MIN_PEAK.max(noise * 10f32.powf(ONSET_MIN_SNR_DB as f32 / 20.0));
        let half_win = (0.05 * rate as f64) as usize;
        let skip = rate as usize;
        let mut i = 0;
        while i < env.len() {
            if env[i] < thr {
                i += 1;
                continue;
            }
            let stop = (i + half_win).min(env.len());
            let p = (i..stop).max_by(|a, b| env[*a].total_cmp(&env[*b])).unwrap_or(i);
            let center = p + m / 2;
            let lo = center.saturating_sub(half_win);
            let hi = (center + half_win).min(c.all.len());
            match find_click_onset(&c.all[lo..hi], rate, super::S8_CLICK_HZ, super::S8_CLICK_MS) {
                Ok(o) => match stored_to_ns(&c.pk, rate, lo as u64, hi as u64, lo as f64 + o.pos) {
                    Some(ns) => {
                        out.found.push(Found { ns, peak: o.peak });
                        i = center + skip;
                        continue;
                    }
                    None => *out.misses.entry(HitMiss::Gap.code()).or_default() += 1,
                },
                Err(e) => *out.misses.entry(e.code()).or_default() += 1,
            }
            i = center + half_win;
        }
        out
    }

    /// QPC 時刻 `ns` の前後 `half_ms` だけを探す（ほかの音が混ざる、付けない出力の側で使う）。見つからなければ断った理由
    pub fn click_near(c: &Loopback, ns: f64, half_ms: f64) -> Result<Found, &'static str> {
        let rate = c.rate;
        let at = ns_to_stored(&c.pk, rate, ns).ok_or(HitMiss::NotCaptured.code())?;
        let half = half_ms / 1000.0 * rate as f64;
        let lo = (at - half).max(0.0) as usize;
        let hi = ((at + half).max(0.0) as usize).min(c.all.len());
        if hi <= lo {
            return Err(HitMiss::NotCaptured.code());
        }
        let o = find_click_onset(&c.all[lo..hi], rate, super::S8_CLICK_HZ, super::S8_CLICK_MS).map_err(HitMiss::code)?;
        stored_to_ns(&c.pk, rate, lo as u64, hi as u64, lo as f64 + o.pos).map(|ns| Found { ns, peak: o.peak }).ok_or(HitMiss::Gap.code())
    }

    /// QPC の ns → 手元の標本の番号（小数）。パケットの間の途切れに落ちたら None
    fn ns_to_stored(pk: &[CapPacket], rate: u32, ns: f64) -> Option<f64> {
        let i = pk.partition_point(|p| (p.capture_ns as f64) <= ns);
        let p = pk.get(i.checked_sub(1)?)?;
        let off = (ns - p.capture_ns as f64) * rate as f64 / 1e9;
        (off <= p.frames as f64).then(|| p.stored_before as f64 + off)
    }

    /// 手元の標本の番号（小数）→ QPC の ns。窓 [lo, hi) を覆うパケットがつながっていなければ None
    fn stored_to_ns(pk: &[CapPacket], rate: u32, lo: u64, hi: u64, at: f64) -> Option<f64> {
        let first = pk.iter().position(|p| p.stored_before + p.frames as u64 > lo)?;
        let mut i = first;
        while pk[i].stored_before + (pk[i].frames as u64) < hi {
            let next = pk.get(i + 1)?;
            if !packets_connect(&pk[i], next, rate, CAPTURE_GAP_TOL_NS) {
                return None;
            }
            i += 1;
        }
        let p = pk[first..=i].iter().rev().find(|p| p.stored_before as f64 <= at)?;
        Some(p.capture_ns as f64 + (at - p.stored_before as f64) * 1e9 / rate as f64)
    }

    pub fn median_f64(v: &[f64]) -> Option<f64> {
        if v.is_empty() {
            return None;
        }
        let mut w = v.to_vec();
        w.sort_unstable_by(|a, b| a.total_cmp(b));
        let n = w.len();
        Some(if n % 2 == 1 { w[n / 2] } else { (w[n / 2 - 1] + w[n / 2]) / 2.0 })
    }

    pub fn stats_text(v: &[f64]) -> String {
        let Some(med) = median_f64(v) else { return "差：-".into() };
        let min = v.iter().copied().fold(f64::INFINITY, f64::min);
        let max = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        format!(
            "差：回数 {}・中央値 {med:.3}・平均 {mean:.3}・最小 {min:.3}・最大 {max:.3}・幅（最大−最小）{:.3} ms",
            v.len(),
            max - min
        )
    }
}

/// 10.3 の8：音声スレッドと子の見張りのログ（`tracing`）を、このテストの中だけで受け取る。
/// 依存を足さずに、`tracing` の受け口（`Subscriber`）を自前で持つ。`PL_SYNC8_DEVICES` を入れて走らせたときだけ立てる
mod s8_log {
    use std::sync::{Arc, Mutex, OnceLock};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    pub struct Line {
        /// 受け取った QPC 時刻
        pub ns: u64,
        pub level: Level,
        pub target: String,
        pub msg: String,
    }

    impl Line {
        /// 乱れの印として数えるもの：音声スレッド（`pl_player_lib::audio`）のログは全部（入り直し・基準の替え・出力が止まった・
        /// 時計がそろわない・子が止まった・開けない。ふつうに鳴っている間は何も出さない）。子の見張り（`pl_player_lib::plugins`）は警告から。
        /// ただし「知らせの鳴る時刻が跳んだ」（`is_note`）は除く
        pub fn disturbs(&self) -> bool {
            !self.is_note()
                && (self.target.starts_with("pl_player_lib::audio") || (self.target.starts_with("pl_player_lib::plugins") && self.level <= Level::WARN))
        }

        /// 参考として要約に出すだけのもの：音声スレッドが、出力の知らせの「鳴る時刻」の跳びを当てはめに入れ直した
        /// （`audio::sync::StreamTiming` の跳び。開発台帳の B15）。両方の出力が同じだけ跳んだなら差は動かず、片方だけなら
        /// 入り直しのログ・録った音の差（乱れの①②）・録る流れの食い違い（④）に出るので、これだけでは乱れにしない
        pub fn is_note(&self) -> bool {
            self.target.starts_with("pl_player_lib::audio") && self.msg.contains("timing report jumped")
        }
    }

    #[derive(Clone, Default)]
    pub struct Catch(Arc<Mutex<Vec<Line>>>);

    impl Catch {
        /// 溜まった分を取り出す
        pub fn take(&self) -> Vec<Line> {
            self.0.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
        }
    }

    /// 受け口を立てる（処理で1回。ほかの受け口が先にあって立てられなくても、空の受け口を返す）
    pub fn install() -> Catch {
        static C: OnceLock<Catch> = OnceLock::new();
        C.get_or_init(|| {
            let c = Catch::default();
            if tracing::subscriber::set_global_default(c.clone()).is_err() {
                eprintln!("another tracing subscriber is set; engine.log stays empty");
            }
            c
        })
        .clone()
    }

    struct Msg(String);

    impl Visit for Msg {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0.push_str(&format!("{value:?}"));
            } else {
                self.0.push_str(&format!(" {}={value:?}", field.name()));
            }
        }
    }

    impl Subscriber for Catch {
        fn enabled(&self, m: &Metadata<'_>) -> bool {
            m.target().starts_with("pl_player_lib") && *m.level() <= Level::INFO
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, e: &Event<'_>) {
            let mut m = Msg(String::new());
            e.record(&mut m);
            let meta = e.metadata();
            let line = Line { ns: pl_player_lib::audio::sync::qpc_now_ns(), level: *meta.level(), target: meta.target().to_string(), msg: m.0 };
            if let Ok(mut v) = self.0.lock() {
                if v.len() < 10_000 {
                    v.push(line);
                }
            }
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
}

/// 開発台帳の B15 の実機の記録（2026-12-10。検査1回目の指摘 1〜3 を決めるため。**手で走らせる。環境変数を入れたときだけ動き、
/// 入れなければ何もせずに通る**）。本物の音声スレッド（`AudioEngine`）に出力を2つ開かせ、**0 だけの曲（無音の WAV）を音量 0 で**
/// 流す（音は出ない。プラグインは使わない）。そのあいだ、音声スレッドが取り込んだコールバックの時刻の記録を出力ごとにそのまま写し
/// （`audio::sync::tap`）、受け渡しの深さ（`audio::sync::tuning::TIMING_PIPE_WINDOW_MS` の説明：書いた長さ ＋ playback − callback）・
/// コールバックの間隔・書いた長さを記録する。音声スレッドのログ（知らせの跳びと、その分け方・深さだけの動き・入り直しとその理由）は
/// `engine.log` に書く。要約（`summary.txt`）には、出力ごとに、深さの揺れ（中央値・揺れ＝中央値からの離れの中央値×1.4826・
/// 99%・最大）、1 秒の窓の揺れの分布（`TIMING_PIPE_SPREAD_MAX_MS` と比べる）、跳びが無いのに 100ms の深さの中央値が前の 1 秒から
/// 動いた大きさ（`TIMING_JUMP_MS` と比べる）、コールバックの間隔と書いた長さの分布、ログの数え（跳び・深さだけの動き・入り直し）を出す。
/// cpal 0.18.2 の WASAPI の出力は Xrun を知らせない（`host\wasapi\stream.rs` で Xrun を出すのは入力だけ）ので、出力の途切れは
/// コールバックの間隔の外れで見る。
///
/// - `PL_DEPTH_DEVICES`：`出力1|出力2`。それぞれ `default`（Windows の既定）か名前の一部（1つに決まるとき）
/// - `PL_DEPTH_SECONDS`：記録する長さ（秒。既定 300。10〜3600）
/// - `PL_DEPTH_OUT`：記録を置く親のフォルダ。既定は一時フォルダの `pl-player-depth`。この下に `run-<秒>` を作る。
///   デバイスの名前が入るので、リポジトリの中は断る
///
/// ```text
/// $env:PL_DEPTH_DEVICES = "default|CABLE Input"
/// cargo test --offline --features test-support --test plugin_vst3 -- --ignored --exact depth_record_in_silence_on_two_outputs --nocapture
/// ```
#[test]
#[ignore]
fn depth_record_in_silence_on_two_outputs() {
    use pl_player_lib::audio::devices::{list_output_devices, DeviceInfo};
    use pl_player_lib::audio::sync::{qpc_now_ns, tap};
    use pl_player_lib::audio::{AudioEngine, Command as Cmd, Event, OutputSpec};
    use std::fmt::Write as _;
    let Ok(want) = std::env::var("PL_DEPTH_DEVICES") else {
        eprintln!("skipped: set PL_DEPTH_DEVICES to run");
        return;
    };
    // 何かを作る・開く前に、環境変数を全部確かめる
    let secs: u64 = match std::env::var("PL_DEPTH_SECONDS") {
        Ok(v) => v.trim().parse().unwrap_or_else(|_| panic!("PL_DEPTH_SECONDS は秒の整数：{v:?}")),
        Err(_) => 300,
    };
    assert!((10..=3600).contains(&secs), "PL_DEPTH_SECONDS は 10〜3600：{secs}");
    let base = match std::env::var_os("PL_DEPTH_OUT") {
        Some(v) => {
            assert!(!v.is_empty(), "PL_DEPTH_OUT が空");
            PathBuf::from(v)
        }
        None => std::env::temp_dir().join("pl-player-depth"),
    };
    let (b, r) = (real_parts(&base), real_parts(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()));
    assert!(!(b.len() >= r.len() && b[..r.len()] == r[..]), "記録のフォルダがリポジトリの中（デバイスの名前が入る）：{}", base.display());
    let list = list_output_devices();
    let pick = |s: &str| -> DeviceInfo {
        let s = s.trim();
        let hits: Vec<&DeviceInfo> = if s.eq_ignore_ascii_case("default") {
            list.iter().filter(|d| d.is_default).collect()
        } else {
            list.iter().filter(|d| d.name.contains(s)).collect()
        };
        match hits.as_slice() {
            [d] => (*d).clone(),
            _ => panic!("{s:?} に合う出力が1つに決まらない（{} 個）。出力：{:?}", hits.len(), list.iter().map(|d| &d.name).collect::<Vec<_>>()),
        }
    };
    let parts: Vec<&str> = want.split('|').collect();
    assert_eq!(parts.len(), 2, "PL_DEPTH_DEVICES は「出力1|出力2」");
    let devs = [pick(parts[0]), pick(parts[1])];
    assert_ne!(devs[0].id, devs[1].id, "2つの出力が同じデバイス");

    let dir = make_run_dir(&base);
    // 0 だけの曲（モノラル 16bit・48kHz。記録の長さ ＋ 30 秒）
    let wav = dir.join("silence.wav");
    {
        let frames = (secs + 30) as usize * RATE as usize;
        let data_len = (frames * 2) as u32;
        let mut h = Vec::with_capacity(44);
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&(36 + data_len).to_le_bytes());
        h.extend_from_slice(b"WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&RATE.to_le_bytes());
        h.extend_from_slice(&(RATE * 2).to_le_bytes());
        h.extend_from_slice(&2u16.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&data_len.to_le_bytes());
        let mut f = std::io::BufWriter::new(std::fs::File::create(&wav).unwrap());
        std::io::Write::write_all(&mut f, &h).unwrap();
        let zeros = vec![0u8; 1 << 16];
        let mut left = data_len as usize;
        while left > 0 {
            let n = left.min(zeros.len());
            std::io::Write::write_all(&mut f, &zeros[..n]).unwrap();
            left -= n;
        }
    }
    let logs = s8_log::install();
    let _ = logs.take();
    let rx = tap::install();

    let out = |d: &DeviceInfo| Some(OutputSpec { device_id: Some(d.id.clone()), on: true, delay_ms: 0 });
    // 音量 0（曲も 0 だけ）
    let eng = AudioEngine::start([out(&devs[0]), out(&devs[1]), None], [0.0, 0.0, 0.0]);
    let ev = eng.events();
    eng.send(Cmd::Load { path: wav.clone(), start_ms: 0, play: true, token: 1 });
    // 出力ごとの記録（serial, frames_before, callback, playback）と、名前の分からない記録の数
    let mut recs: [Vec<(u64, u64, u64, u64)>; 2] = [vec![], vec![]];
    let mut rates = [0u32; 2];
    let mut other = 0u64;
    let mut marks: Vec<(u64, String)> = vec![];
    let t_start = qpc_now_ns();
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        match ev.recv_timeout(Duration::from_millis(20)) {
            Ok(Event::OutputOpened { slot, rate }) => marks.push((qpc_now_ns(), format!("output {slot} opened ({rate} Hz)"))),
            Ok(Event::Output { slot, status, .. }) => marks.push((qpc_now_ns(), format!("output {slot} status {status:?}"))),
            Ok(Event::SyncUnavailable) => marks.push((qpc_now_ns(), "sync unavailable".into())),
            Ok(Event::OutputsAllLost) => marks.push((qpc_now_ns(), "all outputs lost".into())),
            Ok(Event::Ended { .. }) => marks.push((qpc_now_ns(), "song ended".into())),
            Ok(Event::Error { error, .. }) => marks.push((qpc_now_ns(), format!("error {error:?}"))),
            _ => {}
        }
        while let Ok(t) = rx.try_recv() {
            match devs.iter().position(|d| d.name == t.name) {
                Some(k) => {
                    rates[k] = t.rate;
                    recs[k].push((t.serial, t.frames_before, t.callback_ns, t.playback_ns));
                }
                None => other += 1,
            }
        }
    }
    eng.send(Cmd::Stop);
    std::thread::sleep(Duration::from_millis(300));
    drop(eng);
    std::thread::sleep(Duration::from_millis(300));
    tap::remove();
    let lines = logs.take();
    let _ = std::fs::remove_file(&wav);

    // 記録を書く
    let mut log = String::new();
    for l in &lines {
        let _ = writeln!(log, "{:.3}\t{}\t{}\t{}", (l.ns as f64 - t_start as f64) / 1e9, l.level, l.target, l.msg);
    }
    for (ns, m) in &marks {
        let _ = writeln!(log, "{:.3}\tEVENT\t-\t{m}", (*ns as f64 - t_start as f64) / 1e9);
    }
    std::fs::write(dir.join("engine.log"), log).unwrap();
    let mut sum = String::new();
    let _ = writeln!(sum, "記録 {secs} 秒・名前の分からない記録 {other} 件");
    let names = [devs[0].name.clone(), devs[1].name.clone()];
    let (text, tsvs) = depth_summary(&recs, rates, &names, &lines, t_start);
    sum.push_str(&text);
    for (k, tsv) in tsvs.iter().enumerate() {
        std::fs::write(dir.join(format!("timing-{k}.tsv")), tsv).unwrap();
    }
    let _ = writeln!(sum, "\nほかのログ・出来事は engine.log");
    std::fs::write(dir.join("summary.txt"), &sum).unwrap();
    println!("{sum}\n記録：{}", dir.display());
    assert!(recs.iter().all(|v| v.len() > 100), "記録がほとんど取れていない（出力が開かなかった？）：{}", dir.display());
}

/// `depth_record_in_silence_on_two_outputs` の要約と、出力ごとの記録の表（TSV）を作る（デバイスは開かない）。
/// `recs[k]` は出力 k の記録（serial, frames_before, callback ns, playback ns）を届いた順に、`lines` は音声スレッドのログ
fn depth_summary(
    recs: &[Vec<(u64, u64, u64, u64)>; 2],
    rates: [u32; 2],
    names: &[String; 2],
    lines: &[s8_log::Line],
    t_start: u64,
) -> (String, Vec<String>) {
    use pl_player_lib::audio::sync::tuning;
    use std::fmt::Write as _;
    let pick_q = |v: &[f64], q: f64| if v.is_empty() { f64::NAN } else { v[((v.len() - 1) as f64 * q).round() as usize] };
    let med = |v: &[f64]| {
        let mut s = v.to_vec();
        s.sort_by(f64::total_cmp);
        pick_q(&s, 0.5)
    };
    let spread = |v: &[f64]| {
        let m = med(v);
        1.4826 * med(&v.iter().map(|x| (x - m).abs()).collect::<Vec<_>>())
    };
    let mut sum = String::new();
    let mut tsvs = vec![];
    let _ = writeln!(
        sum,
        "比べる値：TIMING_PIPE_SPREAD_MAX_MS {}・TIMING_JUMP_MS {}・TIMING_JUMP_HOLD_MS {}・TIMING_PIPE_WINDOW_MS {}・TIMING_PIPE_MIN {}",
        tuning::TIMING_PIPE_SPREAD_MAX_MS,
        tuning::TIMING_JUMP_MS,
        tuning::TIMING_JUMP_HOLD_MS,
        tuning::TIMING_PIPE_WINDOW_MS,
        tuning::TIMING_PIPE_MIN
    );
    for k in 0..2 {
        let rate = rates[k].max(1) as f64;
        let v = &recs[k];
        // 深さ（ms）・間隔（ms）・書いた長さ（フレーム）：次の記録が同じストリームのものだけ
        let mut rows: Vec<(f64, f64, f64, u64)> = vec![]; // (callback の秒, 深さ ms, 間隔 ms, 書いた長さ)
        let mut tsv = String::from("i\tserial\tframes_before\tcallback_ns\tplayback_ns\tframes\tinterval_ms\tdepth_ms\n");
        for (i, w) in v.windows(2).enumerate() {
            let (a, b) = (w[0], w[1]);
            if a.0 != b.0 || b.1 <= a.1 {
                continue;
            }
            let n = b.1 - a.1;
            let depth = n as f64 * 1000.0 / rate + (a.3 as f64 - a.2 as f64) / 1e6;
            let gap = (b.2 as f64 - a.2 as f64) / 1e6;
            let _ = writeln!(tsv, "{i}\t{}\t{}\t{}\t{}\t{n}\t{gap:.4}\t{depth:.4}", a.0, a.1, a.2, a.3);
            rows.push(((a.2 as f64 - t_start as f64) / 1e9, depth, gap, n));
        }
        tsvs.push(tsv);
        let _ = writeln!(sum, "\n== 出力 {k}：{}（{} Hz）。記録 {} 回・ストリーム {} 本", names[k], rates[k], v.len(), {
            let mut s: Vec<u64> = v.iter().map(|r| r.0).collect();
            s.dedup();
            s.len()
        });
        if rows.len() < 20 {
            let _ = writeln!(sum, "記録が少なすぎる");
            continue;
        }
        let mut d: Vec<f64> = rows.iter().map(|r| r.1).collect();
        let m = med(&d);
        let mut dev: Vec<f64> = d.iter().map(|x| (x - m).abs()).collect();
        dev.sort_by(f64::total_cmp);
        d.sort_by(f64::total_cmp);
        let _ = writeln!(
            sum,
            "深さ（ms）：中央値 {m:.3}・揺れ {:.3}・中央値からの離れ 99% {:.3}・最大 {:.3}・最小の深さ {:.3}・最大の深さ {:.3}",
            spread(&rows.iter().map(|r| r.1).collect::<Vec<_>>()),
            pick_q(&dev, 0.99),
            dev[dev.len() - 1],
            d[0],
            d[d.len() - 1]
        );
        // 1 秒の窓（100ms ずつずらす）の揺れと、その直後 100ms の深さの中央値の動き（跳びが無くても出る動き）
        let (mut spreads, mut moves) = (vec![], vec![]);
        let t_end = rows[rows.len() - 1].0;
        let mut t0 = rows[0].0 + 1.0;
        while t0 + 0.1 <= t_end {
            let at = |t: f64| rows.partition_point(|r| r.0 < t);
            let pre: Vec<f64> = rows[at(t0 - 1.0)..at(t0)].iter().map(|r| r.1).collect();
            let post: Vec<f64> = rows[at(t0)..at(t0 + 0.1)].iter().map(|r| r.1).collect();
            if pre.len() >= tuning::TIMING_PIPE_MIN && post.len() >= tuning::TIMING_PIPE_MIN {
                spreads.push(spread(&pre).max(spread(&post)));
                moves.push((med(&post) - med(&pre)).abs());
            }
            t0 += 0.1;
        }
        spreads.sort_by(f64::total_cmp);
        moves.sort_by(f64::total_cmp);
        let over = spreads.iter().filter(|&&s| s > tuning::TIMING_PIPE_SPREAD_MAX_MS).count();
        let big = moves.iter().filter(|&&s| s >= tuning::TIMING_JUMP_MS).count();
        let _ = writeln!(
            sum,
            "1 秒の窓の揺れ（ms。前と後の大きいほう）：中央値 {:.3}・99% {:.3}・最大 {:.3}・SPREAD_MAX を超えた窓 {over}/{}",
            pick_q(&spreads, 0.5),
            pick_q(&spreads, 0.99),
            spreads.last().copied().unwrap_or(f64::NAN),
            spreads.len()
        );
        let _ = writeln!(
            sum,
            "100ms の深さの中央値の、前の 1 秒からの動き（ms）：中央値 {:.3}・99% {:.3}・最大 {:.3}・JUMP_MS 以上 {big}/{}",
            pick_q(&moves, 0.5),
            pick_q(&moves, 0.99),
            moves.last().copied().unwrap_or(f64::NAN),
            moves.len()
        );
        let mut gaps: Vec<f64> = rows.iter().map(|r| r.2).collect();
        gaps.sort_by(f64::total_cmp);
        let gm = pick_q(&gaps, 0.5);
        let _ = writeln!(
            sum,
            "コールバックの間隔（ms）：最小 {:.3}・1% {:.3}・中央値 {gm:.3}・99% {:.3}・最大 {:.3}・中央値の 1.5 倍を超えた回 {}",
            gaps[0],
            pick_q(&gaps, 0.01),
            pick_q(&gaps, 0.99),
            gaps[gaps.len() - 1],
            gaps.iter().filter(|&&g| g > 1.5 * gm).count()
        );
        let mut ns: Vec<f64> = rows.iter().map(|r| r.3 as f64).collect();
        ns.sort_by(f64::total_cmp);
        let _ = writeln!(sum, "書いた長さ（フレーム）：最小 {}・中央値 {}・最大 {}", ns[0], pick_q(&ns, 0.5), ns[ns.len() - 1]);
        let mine: Vec<&s8_log::Line> = lines.iter().filter(|l| l.msg.starts_with(&format!("output {k}:"))).collect();
        let count = |p: &str| mine.iter().filter(|l| l.msg.contains(p)).count();
        let _ = writeln!(
            sum,
            "ログ：知らせの跳び {}・深さだけの動き {}・入り直し {}（理由はログの括弧の中）",
            count("timing report jumped"),
            count("buffer depth moved by"),
            count("re-entering")
        );
        for l in mine.iter().filter(|l| l.msg.contains("timing report jumped") || l.msg.contains("buffer depth moved by")) {
            let _ = writeln!(sum, "  {:.3} s  {}", (l.ns as f64 - t_start as f64) / 1e9, l.msg);
        }
    }
    (sum, tsvs)
}

/// `depth_summary` の確かめ（作った記録。デバイスは開かない）：10ms おきの記録で、深さが 20.5ms のまま揺れが ±0.4ms・
/// 間隔が 1 回だけ 30ms に延び、途中で開き直した（serial が替わり、フレームの番号が 0 に戻る）。要約が落ちずに出て、
/// 中央値・揺れ・間隔の外れ・ストリームの本数・ログの数えが合う
#[test]
#[ignore]
fn depth_summary_reads_made_up_records() {
    let mut v = vec![];
    let mut t = 1_000_000_000u64;
    let mut serial = 1;
    let mut fb = 0u64;
    for i in 0..6000u64 {
        if i == 3000 {
            serial = 2;
            fb = 0;
        }
        let wobble = [0.0, 400_000.0, -400_000.0, 200_000.0][(i % 4) as usize];
        let cb = t;
        let pb = (t as f64 + 10.5e6 + wobble) as u64;
        v.push((serial, fb, cb, pb));
        fb += 480;
        t += if i == 1500 { 30_000_000 } else { 10_000_000 };
    }
    let recs = [v.clone(), v];
    let line = |msg: &str| s8_log::Line { ns: 2_000_000_000, level: tracing::Level::INFO, target: "pl_player_lib::audio::thread".into(), msg: msg.into() };
    let lines = vec![line("output 1: timing report jumped by +8.0 ms; shifted the fit by +8.0 ms (buffer depth moved +0.1 ms, depth spread 0.30 ms, report only +0.0 ms)"), line("output 1: off by 22.0 ms; re-entering (x)")];
    let (text, tsvs) = depth_summary(&recs, [48_000, 48_000], &["a".into(), "b".into()], &lines, 1_000_000_000);
    println!("{text}");
    assert_eq!(tsvs.len(), 2);
    assert!(text.contains("深さ（ms）：中央値 20.5"), "{text}");
    assert!(text.contains("ストリーム 2 本"), "{text}");
    assert!(text.contains("中央値の 1.5 倍を超えた回 1"), "{text}");
    assert!(text.contains("知らせの跳び 1・深さだけの動き 0・入り直し 1"), "{text}");
}
