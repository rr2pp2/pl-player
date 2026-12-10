//! プラグイン（VST3）の仕様 9章の2・3 を測る（手で走らせる。**`PL_MEASURE9` を入れたときだけ動く**。入れなければ何もせずに通る）。
//!
//! **デバイスは開かない・音は鳴らさない・画面を使わない。**音声スレッドの中身は本物で、実時間で回す
//! （`audio::plugin_testkit::RealtimeRig`。起こし役も本物）。デバイスの代わりに、別のスレッドが 10ms ごと（実時間）に
//! 本物のコールバックの中身（`Renderer`）で 480 フレームを読む。そのスレッドは「書いたフレームは `lead` ms 後に鳴る」と
//! 知らせる（デバイスが今鳴っているフレームより先を読む量。10ms と、仮想ケーブルの入口の実測 52ms（仕様 3.5）の2通り）。
//! 知らせの遅れ（playback − callback）は 0 にしてある。遅れの知らせは鳴る時刻から引かれるので、そこに `lead` を入れると
//! 打ち消されて先を読まない形になる（2026-12-10 の1回目と検査の直しの1回目はこの形で、先を読む量が実質 0 だった）
//! 子は本物（`--pl-plugin-host`）で、試験用のプラグイン（`test-plugins\`）を読ませる。曲はテストが一時フォルダに作る
//! 正弦波（48kHz・2ch・440Hz・-12 dBFS・20 秒。終わったら消す）。
//!
//! 受け渡しの口（`PluginPort`）をテストの包み（`TimedPort`）で包み、ブロックを送った時刻と受け取った時刻（どちらも音声スレッドの中。
//! QPC）を記録する。だから往復の時間は「音声スレッドが送ってから、起こされて受け取るまで」（起こし役の遅れも入る）。
//!
//! - `measure9_2_head_and_tail`：9章の2。L 0・10・100・500ms（試験用のプラグイン A。強いリセットなし・あり）で、
//!   再生開始（`Load`）とシークを `PL_MEASURE9_RUNS` 回ずつ（既定 20）。曲の終わり（3.6 の押し出し）も同じ L で同じ回数
//! - `measure9_3_child_start`：9章の3 の子の起動。試験用のプラグイン1つ・8つの並びで、子を立ててから並びを読み終えるまでを 10 回
//! - `measure9_3_round_trip`：9章の3 の往復。並び B → A（L 10ms）→ Big で `PL_MEASURE9_RT_SECS` 秒（既定 600）。
//!   そのあと (a) UI スレッドを塞ぐ（画面の窓をつかんで動かす代わり。下）・(b) 鳴っている並びにもう1つ足す（読み込みに 11 秒の
//!   Slow と、すぐ読める B）・(c) 強いリセットのある並びで曲を開き直し続ける（「次へ」を続けて押す代わり）。
//!   区間ごとに、曲を変える境目の直前に送ったブロックを除いた往復・5ms を超えた往復の1つずつ・デバイスの代わりの遅れも出す
//!
//! (a) の代わり：画面の窓をつかんで動かすと、子の UI スレッドは Windows の動かす回し（モーダルのループ）に入る。回しの中でも
//! メッセージは配られるので、UI スレッドは「塞がる」より軽い。ここでは試験用のプラグインの Block UI（UI スレッドを 3 秒止める）を
//! 8 回続けて代わりにした（重い側の代わり）。測れるのは「UI スレッドが止まっていても、処理スレッドの往復が延びないか」。
//! 測れないのは、窓を動かすときの描き直し・DWM の負荷が処理スレッドの CPU を奪う分（画面が要る）
//!
//! # 走らせ方（`src-tauri` のフォルダで。既定で合わせて約 25 分）
//!
//! ```text
//! $env:PL_MEASURE9 = "1"
//! cargo test --offline --features test-support --test plugin_measure -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! - `PL_MEASURE9_LEADS`：デバイスが先を読む量（ms を `,` で。既定 `10,52`）。9章の2 だけが使う
//! - `PL_MEASURE9_RUNS`：9章の2 の1通りあたりの回数（既定 20）
//! - `PL_MEASURE9_RT_SECS`：9章の3 のふだんの往復を測る長さ（秒。既定 600）
//! - `PL_MEASURE9_LS`・`PL_MEASURE9_STRONG`：9章の2 の L（ms を `,` で。既定 `0,10,100,500`）と強いリセット（`0,1`）
//! - `PL_MEASURE9_CHILD_EXE`：子に使う exe（既定はこのテストの組み方の debug の `pl-player.exe`）。配る版と同じ最適化の子で
//!   測るときに、`cargo build --offline --release --bin pl-player` で組んだ `target\release\pl-player.exe` を渡す
//!   （9章の2 と子の起動だけが使う。9章の3 の往復は試験用の頼み（`TestSetParam`。機能 `test-support`）を使うので debug の子のまま）
//!
//! デバイスの代わりのスレッドは、コールバックごとに予定の時刻と実際に読み始めた時刻を記録する。表の「デバイスの代わりの遅れの最大」と、
//! 外れ（命令から門まで 50ms 超え・途中の穴・ログ）の1回ずつの行で、外れが測る側の遅れかを切り分ける
//!
//! 結果は標準出力に表で出す（ファイルには書かない。曲だけ一時フォルダに作って消す）。最初のテストが試験用のプラグインを
//! `cargo build --offline --locked --release` で組む（`plugin_vst3.rs` と同じ）

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use pl_player_lib::audio::plugin_link::{BlockHead, PluginLink, PluginPort, WakeSource};
use pl_player_lib::audio::plugin_testkit::{Callback, LaneProbe, RealtimeRig, Tick};
use pl_player_lib::audio::sync::{qpc_now_ns, tuning};
use pl_player_lib::audio::{Command as Cmd, Event};
use pl_player_lib::plugins::supervisor::{Child, ChildEvent, Supervisor};
use pl_player_lib::plugins::wire::{b64_encode, FromChild, PluginSpec, Request, StateBlob};

const RATE: u32 = 48_000;
const A: &[u8; 16] = b"PLTestFxA_Proc01";
const B: &[u8; 16] = b"PLTestFxB_Single";
const BIG: &[u8; 16] = b"PLTestBigState01";
const SLOW: &[u8; 16] = b"PLTestSlowLoad01";
/// 試験用のプラグインの値（test-plugins\fx\src\lib.rs の頭の表）
const P_BLOCK_UI: u32 = 6;
/// 曲の長さ（秒）
const SONG_S: u32 = 20;
const SONG_FRAMES: u64 = RATE as u64 * SONG_S as u64;

fn enabled() -> bool {
    if std::env::var_os("PL_MEASURE9").is_some() {
        return true;
    }
    eprintln!("skipped: set PL_MEASURE9 to run (about 30 minutes in all)");
    false
}

fn env_num(name: &str, default: f64) -> f64 {
    std::env::var(name).ok().map(|v| v.trim().parse::<f64>().unwrap_or_else(|_| panic!("{name}: {v:?} is not a number"))).unwrap_or(default)
}

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pl-player"))
}

/// 子に使う exe。`PL_MEASURE9_CHILD_EXE` があればそれ（配る版と同じ最適化で組んだ `pl-player.exe` など。検査1回目の指摘1）、
/// 無ければテストの組み方（debug）の exe。本体の側（音声スレッド）はどちらでもこのテストの組み方のまま
fn child_exe() -> (PathBuf, String) {
    match std::env::var_os("PL_MEASURE9_CHILD_EXE") {
        Some(p) => {
            let p = PathBuf::from(p);
            assert!(p.is_file(), "PL_MEASURE9_CHILD_EXE is not a file");
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (p, format!("PL_MEASURE9_CHILD_EXE の {name}"))
        }
        None => (exe(), "テストの組み方（debug）の pl-player.exe".into()),
    }
}

/// `,` 区切りの数の並び（環境変数。無ければ `default`）
fn env_list(name: &str, default: &str) -> Vec<f64> {
    std::env::var(name)
        .unwrap_or_else(|_| default.into())
        .split(',')
        .map(|s| s.trim().parse().unwrap_or_else(|_| panic!("{name}: numbers separated by ,")))
        .collect()
}

/// 試験用のプラグインを組んで束にする（`plugin_vst3.rs` の `bundle` と同じ）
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
fn fx_state(gain: f64, latency_ms: f64) -> StateBlob {
    let mut b = b"PLTF".to_vec();
    for v in [gain / 2.0, latency_ms / 600.0, 0.0, 0.0, 0.0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    StateBlob { component: b64_encode(&b), controller: None }
}

fn spec(c: &[u8; 16], state: Option<StateBlob>, strong_reset: bool) -> PluginSpec {
    PluginSpec { path: bundle().to_string_lossy().into_owned(), cid: hex(c), bypass: false, strong_reset, state, uid: 0 }
}

fn frames_of(ms: f64) -> u32 {
    (ms * RATE as f64 / 1000.0).round() as u32
}

fn ms_of(frames: f64) -> f64 {
    frames * 1000.0 / RATE as f64
}

fn start(sup: &Supervisor) -> Child {
    let c = sup.spawn(0, RATE).expect("spawn the plugin host");
    assert!(c.wait_ready(Duration::from_secs(30)), "the plugin host did not get ready");
    c
}

/// 並びを読む（テストのスレッドで待つ。鳴らしていない間だけ使う）。L を返す
fn load(c: &Child, plugins: Vec<PluginSpec>) -> u32 {
    match c.request(Request::LoadChain { plugins }).recv_timeout(Duration::from_secs(120)) {
        Ok(Ok(FromChild::Chain { latency, .. })) => latency,
        other => panic!("load chain: {other:?}"),
    }
}

// ---------------- 受け渡しの口の包み（送った・受け取った時刻を記録する） ----------------

#[derive(Debug, Clone, Copy)]
struct Sent {
    at: u64,
    gen: u64,
    seq: u64,
    /// 門を開いてから送った所（プラグインの入口のフレーム）
    pos: u64,
    frames: u32,
    discard: bool,
}

#[derive(Debug, Clone, Copy)]
struct Got {
    at: u64,
    gen: u64,
    seq: u64,
    frames: u32,
    silent: bool,
}

#[derive(Default)]
struct Log {
    sends: Vec<Sent>,
    recvs: Vec<Got>,
    /// 強いリセットの門の問い合わせを送った・答えを受け取った（時刻, 世代）。仕様 3.7。ブロックの数えには入れない
    asks: Vec<(u64, u64)>,
    answers: Vec<(u64, u64)>,
    cur_gen: u64,
    next_pos: u64,
}

type Shared = Arc<Mutex<Log>>;

fn take_log(l: &Shared) -> (Vec<Sent>, Vec<Got>) {
    let mut g = l.lock().unwrap();
    g.asks.clear();
    g.answers.clear();
    (std::mem::take(&mut g.sends), std::mem::take(&mut g.recvs))
}

/// 強いリセットの門の問い合わせと答え（`take_log` の前に読む）
fn take_asks(l: &Shared) -> (Vec<(u64, u64)>, Vec<(u64, u64)>) {
    let mut g = l.lock().unwrap();
    (std::mem::take(&mut g.asks), std::mem::take(&mut g.answers))
}

struct TimedPort {
    inner: Box<dyn PluginPort>,
    log: Shared,
}

impl PluginPort for TimedPort {
    fn send(&mut self, head: BlockHead, samples: &[f32]) -> bool {
        let ok = self.inner.send(head, samples);
        if ok && head.probe {
            self.log.lock().unwrap().asks.push((qpc_now_ns(), head.generation));
        } else if ok {
            let at = qpc_now_ns();
            let mut l = self.log.lock().unwrap();
            if head.generation != l.cur_gen || head.seq == 0 {
                l.cur_gen = head.generation;
                l.next_pos = 0;
            }
            let pos = l.next_pos;
            l.next_pos += head.frames as u64;
            l.sends.push(Sent { at, gen: head.generation, seq: head.seq, pos, frames: head.frames, discard: head.discard });
        }
        ok
    }

    fn recv(&mut self, out: &mut Vec<f32>) -> Option<BlockHead> {
        let h = self.inner.recv(out)?;
        let at = qpc_now_ns();
        if h.probe {
            self.log.lock().unwrap().answers.push((at, h.generation));
        } else {
            self.log.lock().unwrap().recvs.push(Got { at, gen: h.generation, seq: h.seq, frames: h.frames, silent: h.silent });
        }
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

fn timed(link: PluginLink, log: &Shared) -> PluginLink {
    let PluginLink { port, latency, rate, serial, generation } = link;
    PluginLink { port: Box::new(TimedPort { inner: port, log: log.clone() }), latency, rate, serial, generation }
}

/// 往復の時間（ms）：送って返ってきたブロックごと（「捨てる」で送ったものは返らないので入らない）
fn round_trips(sends: &[Sent], recvs: &[Got]) -> Vec<f64> {
    let by: HashMap<(u64, u64), &Sent> = sends.iter().map(|s| ((s.gen, s.seq), s)).collect();
    recvs
        .iter()
        .filter_map(|r| by.get(&(r.gen, r.seq)).filter(|s| !s.discard).map(|s| (r.at.saturating_sub(s.at)) as f64 / 1e6))
        .collect()
}

/// 「動かし直しで無音」の印の付いた帰りのフレームを、世代ごとに数える。**頭の L に丸ごと入るブロックは「捨てる」で送って返らないので、
/// その分の印は見えない**（L が 10ms なら最初の 10ms ぶん。L 100・500ms の頭の無音はほぼ見えない。聞こえる欠けは録った音で見る）
fn silent_by_gen(recvs: &[Got]) -> HashMap<u64, u64> {
    let mut out = HashMap::new();
    for r in recvs.iter().filter(|r| r.silent) {
        *out.entry(r.gen).or_insert(0) += r.frames as u64;
    }
    out
}

// ---------------- 曲・数え・ログ ----------------

/// 正弦波の曲（48kHz・2ch・16bit・440Hz・振幅 0.25）。値がちょうど 0 になるのは 600 フレームおきの1点だけ
fn write_song(path: &Path) {
    let n = SONG_FRAMES as u32;
    let mut b = Vec::with_capacity(44 + n as usize * 4);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + n * 4).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(n * 4).to_le_bytes());
    for i in 0..n {
        let v = (0.25 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / RATE as f64).sin() * 32767.0).round() as i16;
        b.extend_from_slice(&v.to_le_bytes());
        b.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

struct Song {
    dir: PathBuf,
    path: PathBuf,
}

impl Song {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("pl-player-measure9-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sine.wav");
        write_song(&path);
        Self { dir, path }
    }
}

impl Drop for Song {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// 中央値・99%・最大（近い順位で取る）
fn stats(v: &[f64]) -> String {
    if v.is_empty() {
        return "-".into();
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let at = |p: f64| s[((p * s.len() as f64).ceil() as usize).clamp(1, s.len()) - 1];
    format!("{:.2} / {:.2} / {:.2}", at(0.5), at(0.99), s[s.len() - 1])
}

fn min_max(v: &[f64]) -> String {
    if v.is_empty() {
        return "-".into();
    }
    let lo = v.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    format!("{lo:.1}〜{hi:.1}")
}

/// 音声スレッドと子の見張りのログを受け取る（`plugin_vst3.rs` の `s8_log` を小さくしたもの。依存は足していない）
mod logs {
    use std::sync::{Arc, Mutex, OnceLock};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    #[derive(Clone, Default)]
    pub struct Catch(Arc<Mutex<Vec<String>>>);

    impl Catch {
        pub fn take(&self) -> Vec<String> {
            self.0.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
        }
    }

    pub fn install() -> Catch {
        static C: OnceLock<Catch> = OnceLock::new();
        C.get_or_init(|| {
            let c = Catch::default();
            if tracing::subscriber::set_global_default(c.clone()).is_err() {
                eprintln!("another tracing subscriber is set; the log lines are not caught");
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
            if let Ok(mut v) = self.0.lock() {
                if v.len() < 100_000 {
                    v.push(format!("{} {}: {}", e.metadata().level(), e.metadata().target(), m.0));
                }
            }
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
}

/// 録ったコールバックの左の音を、フレームの番号で引けるようにする（`from` 以降、`to` より前）
fn frames_between(cbs: &[Callback], from: u64, to: u64) -> Vec<(u64, f32)> {
    let mut out = Vec::new();
    for c in cbs {
        for (i, v) in c.left.iter().enumerate() {
            let f = c.first + i as u64;
            if f >= from && f < to {
                out.push((f, *v));
            }
        }
    }
    out
}

/// 値がちょうど 0 のフレームが3つ以上続く所（音の穴・無音の帰り）の数とフレーム数。曲の正弦波は 0 が1点だけなので数えない
fn zero_runs(fr: &[(u64, f32)]) -> (u64, u64) {
    let (mut runs, mut frames, mut cur) = (0u64, 0u64, 0u64);
    for &(_, v) in fr {
        if v == 0.0 {
            cur += 1;
        } else {
            if cur >= 3 {
                runs += 1;
                frames += cur;
            }
            cur = 0;
        }
    }
    if cur >= 3 {
        runs += 1;
        frames += cur;
    }
    (runs, frames)
}

fn wait_warm(rig: &mut RealtimeRig) {
    // Lane は約 200ms で温まる（温まったかは外から見えないので、少し長めに回す）
    rig.pump(Instant::now() + Duration::from_millis(500), |_| true);
}

// ---------------- 9章の2 ----------------

#[derive(Debug, Default)]
struct Head {
    /// 命令から門を開くまで（ms）
    cmd_to_arm: f64,
    /// 門を開いてから門の時刻まで（ms。ふつう約 80）
    arm_to_gate: f64,
    /// 門を開いてから、頭の L を越えた最初の帰り（鳴らす最初の音）が返るまで（ms）
    first_back: Option<f64>,
    /// 門を開いてから「L＋先に書く量」を通し終える（出口の L＋50ms までが返る）まで（ms）
    full_back: Option<f64>,
    /// コールバックが門のフレームを読む時刻（門の時刻 − 先を読む量）より、最初の音が何 ms 前に返ったか（負なら遅れた）
    margin: Option<f64>,
    /// コールバックが数えた鳴り始めの欠け（フレーム）と、そのあとの穴（フレーム）
    start_gap: u64,
    gaps: u64,
    /// 「動かし直しで無音」の印の付いた帰りのフレーム（頭の L に丸ごと入るブロックの分は見えない）
    silent: u64,
    /// 録った音で、門のフレームから最初に音が出るまで（フレーム。欠けた長さ）
    lost: Option<u64>,
    /// 最初の音のあと、0 が続いた所（数・フレーム）
    runs_after: (u64, u64),
    /// コールバックが門のフレームを実際に読み始めた時刻（予定ではなく）より、最初の音が何 ms 前に返ったか（指摘3）
    margin_called: Option<f64>,
    /// この回の間に、デバイスの代わりのスレッドが予定より遅れて読んだ最大（ms。指摘3）
    late_max: f64,
    /// この回の間に音声スレッドと子の見張りが出したログ
    logs: Vec<String>,
    /// 強いリセットの門（3.7）：問い合わせを送ったか・門を開いてから答えが返るまで（ms）・待ちきれずに送り始めたか
    asked: bool,
    answered: Option<f64>,
    late: bool,
}

/// 外れとして出すログか（1 分ごとの見張りのまとめ `plugin watch` と、曲の終わりの知らせ `plugin tail` は除く）
fn notable(logs: &[String]) -> bool {
    logs.iter().any(|l| !l.contains("plugin watch") && !l.contains("plugin tail"))
}

/// 録ったコールバックのうち、予定より遅れて読んだ最大（ms）
fn late_max(cbs: &[Callback]) -> f64 {
    cbs.iter().map(|c| c.called_ns.saturating_sub(c.at_ns) as f64 / 1e6).fold(0.0, f64::max)
}

/// フレーム `k` を読んだコールバックが、実際に読み始めた時刻
fn called_at(cbs: &[Callback], k: u64) -> Option<u64> {
    cbs.iter().find(|c| k >= c.first && k < c.first + c.left.len() as u64).map(|c| c.called_ns)
}

/// 1回ぶん：命令（`Load` かシーク）を渡し、新しい門を開いて L＋0.4 秒鳴るまで回して測る
fn one_head(rig: &mut RealtimeRig, log: &Shared, cmd: Cmd, lead_ms: f64, caught: &logs::Catch) -> Head {
    let g0 = rig.lane().generation;
    let _ = caught.take();
    rig.take_counts();
    let _ = take_log(log);
    let _ = rig.take_callbacks();
    rig.record(true);
    let t_cmd = qpc_now_ns();
    rig.command(cmd);
    let mut arm: Option<(u64, LaneProbe)> = None;
    let end = Instant::now() + Duration::from_secs(5);
    rig.pump(end, |t: &Tick| {
        if t.lane.running && t.lane.generation > g0 {
            let (_, p) = *arm.get_or_insert((t.at_ns, t.lane));
            let hold = (ms_of(p.latency as f64) + 400.0) * 1e6;
            return (t.at_ns as f64) < p.gate_t_ns + hold;
        }
        true
    });
    rig.record(false);
    let counts = rig.take_counts();
    let cbs = rig.take_callbacks();
    let (asks, answers) = take_asks(log);
    let (sends, recvs) = take_log(log);
    let (t_tick, p) = arm.expect("the gate did not open in 5 s");
    // 門を開いた時刻：門を開いた `tick` の中で最初のブロック（強いリセットの門では問い合わせ）を送った時刻（同じ `drive_lanes` の中。
    // 送っていなければ `tick` の終わり）
    let ask_at = asks.iter().filter(|a| a.1 == p.generation).map(|a| a.0).min();
    let t_arm = sends.iter().filter(|s| s.gen == p.generation).map(|s| s.at).chain(ask_at).min().unwrap_or(t_tick).min(t_tick);
    let answer_at = answers.iter().filter(|a| a.1 == p.generation).map(|a| a.0).min();
    let logs = caught.take();
    let latency = p.latency as u64;
    let by: HashMap<(u64, u64), &Sent> = sends.iter().map(|s| ((s.gen, s.seq), s)).collect();
    let back = |need: u64| {
        recvs
            .iter()
            .filter(|r| r.gen == p.generation)
            .find(|r| by.get(&(r.gen, r.seq)).is_some_and(|s| s.pos + s.frames as u64 >= need))
            .map(|r| r.at)
    };
    let first = back(latency + 1);
    let full = back(latency + RATE as u64 * tuning::PLUGIN_AHEAD_MS / 1000);
    let rel = |t: u64| (t as f64 - t_arm as f64) / 1e6;
    let fr = frames_between(&cbs, p.k_start, u64::MAX);
    let first_sound = fr.iter().find(|(_, v)| *v != 0.0).map(|(f, _)| *f);
    let after: Vec<(u64, f32)> = match first_sound {
        Some(f0) => fr.iter().copied().filter(|(f, _)| *f >= f0).collect(),
        None => vec![],
    };
    Head {
        cmd_to_arm: (t_arm as f64 - t_cmd as f64) / 1e6,
        arm_to_gate: (p.gate_t_ns - t_arm as f64) / 1e6,
        first_back: first.map(rel),
        full_back: full.map(rel),
        margin: first.map(|t| (p.gate_t_ns - lead_ms * 1e6 - t as f64) / 1e6),
        start_gap: counts.start_gap_frames,
        gaps: counts.gap_frames,
        silent: silent_by_gen(&recvs).get(&p.generation).copied().unwrap_or(0),
        lost: first_sound.map(|f| f - p.k_start),
        runs_after: zero_runs(&after),
        margin_called: first.zip(called_at(&cbs, p.k_start)).map(|(t, c)| (c as f64 - t as f64) / 1e6),
        late_max: late_max(&cbs),
        late: logs.iter().any(|l| l.contains("was not done before the gate")),
        logs,
        asked: ask_at.is_some(),
        answered: answer_at.map(|t| (t as f64 - t_arm as f64) / 1e6),
    }
}

#[derive(Debug, Default)]
struct Tail {
    /// 時計の終わり（`Ended`）より前に押し出し済みの印が立った
    pushed_before_end: bool,
    /// 押し出し済みの印が立ってから、時計の終わりまで（ms）
    margin: Option<f64>,
    /// 押し出し済みの印が立ってから、コールバックが曲の最後のフレームを実際に読んだ時刻まで（ms。先を読む量の分だけ上より短い）
    margin_read: Option<f64>,
    /// 音声スレッドが「押し出しが返っていない」とログに出した
    warned: bool,
    /// コールバックが数えた途中の穴（フレーム）
    gaps: u64,
    /// 曲の最後のフレームが鳴る出力のフレームより前に、音が切れたフレーム数（0 なら最後まで鳴った）
    tail_lost: i64,
    /// 最初の音から曲の終わりまでに、0 が続いた所（数・フレーム）
    runs: (u64, u64),
    /// デバイスの代わりのスレッドが予定より遅れて読んだ最大（ms。指摘3）と、この回のログ
    late_max: f64,
    logs: Vec<String>,
}

/// 1回ぶん：曲の終わりの 1 秒前から鳴らし、時計の終わりまで回して測る
fn one_tail(rig: &mut RealtimeRig, log: &Shared, path: &Path, token: u64, caught: &logs::Catch) -> Tail {
    let g0 = rig.lane().generation;
    rig.take_counts();
    let _ = take_log(log);
    let _ = rig.take_callbacks();
    let _ = caught.take();
    rig.record(true);
    rig.command(Cmd::Load { path: path.to_path_buf(), start_ms: SONG_S as u64 * 1000 - 1000, play: true, token });
    let mut arm: Option<LaneProbe> = None;
    let mut pushed_at: Option<u64> = None;
    let mut ended_at: Option<u64> = None;
    rig.pump(Instant::now() + Duration::from_secs(8), |t: &Tick| {
        if t.lane.running && t.lane.generation > g0 {
            arm.get_or_insert(t.lane);
            if t.lane.pushed_out && pushed_at.is_none() {
                pushed_at = Some(t.at_ns);
            }
        }
        if t.events.iter().any(|e| matches!(e, Event::Ended { .. })) {
            ended_at = Some(t.at_ns);
            return false;
        }
        true
    });
    // 時計の終わりのあとも少し回す（コールバックの記録を取り切る）
    rig.pump(Instant::now() + Duration::from_millis(100), |_| true);
    rig.record(false);
    let counts = rig.take_counts();
    let cbs = rig.take_callbacks();
    let lines = caught.take();
    let warned = lines.iter().any(|l| l.contains("plugin tail had not come back"));
    let p = arm.expect("the gate did not open");
    let ended = ended_at.expect("the track did not end in 8 s");
    // 曲の最後のフレーム（SONG_FRAMES − 1）が鳴る出力のフレーム
    let last_frame = p.k_start + (SONG_FRAMES as f64 - 1.0 - p.song_start).round() as u64;
    let fr = frames_between(&cbs, p.k_start, last_frame + 1);
    let first_sound = fr.iter().find(|(_, v)| *v != 0.0).map(|(f, _)| *f).unwrap_or(last_frame);
    let heard: Vec<(u64, f32)> = fr.iter().copied().filter(|(f, _)| *f >= first_sound).collect();
    let last_sound = heard.iter().rev().find(|(_, v)| *v != 0.0).map(|(f, _)| *f);
    Tail {
        pushed_before_end: pushed_at.is_some_and(|t| t <= ended),
        margin: pushed_at.map(|t| (ended as f64 - t as f64) / 1e6),
        margin_read: pushed_at.zip(called_at(&cbs, last_frame)).map(|(t, c)| (c as f64 - t as f64) / 1e6),
        warned,
        gaps: counts.gap_frames,
        tail_lost: last_sound.map_or(i64::MAX, |f| last_frame as i64 - f as i64),
        runs: zero_runs(&heard),
        late_max: late_max(&cbs),
        logs: lines,
    }
}

fn head_rows(label: &str, hs: &[Head]) {
    let f = |g: &dyn Fn(&Head) -> Option<f64>| -> Vec<f64> { hs.iter().filter_map(g).collect() };
    let lost: Vec<f64> = f(&|h| h.lost.map(|x| ms_of(x as f64)));
    let lost_n = hs.iter().filter(|h| h.lost.is_some_and(|x| x > 1)).count();
    let missing = hs.iter().filter(|h| h.lost.is_none()).count();
    let asked = hs.iter().filter(|h| h.asked).count();
    let wait = if asked == 0 {
        "-".to_string()
    } else {
        format!("{}（問い合わせ {asked} 回・待ちきれず {} 回）", stats(&f(&|h| h.answered)), hs.iter().filter(|h| h.late).count())
    };
    println!(
        "| {label} | {} | {wait} | {} | {} | {} | {} | {} | {} | {}（{} 回） | {} | {} | {} | {} |{}",
        hs.len(),
        stats(&f(&|h| Some(h.cmd_to_arm))),
        stats(&f(&|h| Some(h.arm_to_gate))),
        stats(&f(&|h| h.first_back)),
        stats(&f(&|h| h.full_back)),
        min_max(&f(&|h| h.margin)),
        min_max(&f(&|h| h.margin_called)),
        stats(&lost),
        lost_n,
        stats(&f(&|h| Some(ms_of(h.start_gap as f64)))),
        stats(&f(&|h| Some(ms_of(h.silent as f64)))),
        hs.iter().map(|h| h.runs_after.0 + (h.gaps > 0) as u64).sum::<u64>(),
        stats(&f(&|h| Some(h.late_max))),
        if missing > 0 { format!(" 音が出なかった回 {missing}") } else { String::new() },
    );
    // 外れ（命令から門まで 50ms 超え・途中の穴・ログ）は1回ずつ出す（指摘3。原因を切り分ける材料）
    for (i, h) in hs.iter().enumerate() {
        if h.cmd_to_arm > 50.0 || h.gaps > 0 || h.runs_after.0 > 0 || notable(&h.logs) {
            println!(
                "  外れ {label} の {} 回目：命令→門 {:.1} ms・途中の穴 {:.1} ms（0 の続き {} 回）・デバイスの代わりの最大の遅れ {:.1} ms・ログ {:?}",
                i + 1,
                h.cmd_to_arm,
                ms_of(h.gaps as f64),
                h.runs_after.0,
                h.late_max,
                h.logs
            );
        }
    }
}

/// 9章の2：鳴り始めの約 0.08 秒の間に L の分を通し切れるか・曲の終わりの押し出し
#[test]
#[ignore]
fn measure9_2_head_and_tail() {
    if !enabled() {
        return;
    }
    let leads: Vec<f64> = std::env::var("PL_MEASURE9_LEADS")
        .unwrap_or_else(|_| "10,52".into())
        .split(',')
        .map(|s| s.trim().parse().expect("PL_MEASURE9_LEADS: ms separated by ,"))
        .collect();
    let runs = env_num("PL_MEASURE9_RUNS", 20.0) as usize;
    let ls = env_list("PL_MEASURE9_LS", "0,10,100,500");
    let strongs: Vec<bool> = env_list("PL_MEASURE9_STRONG", "0,1").into_iter().map(|v| v != 0.0).collect();
    let caught = logs::install();
    let song = Song::new();
    let (child, child_name) = child_exe();
    println!("\n子：{child_name}");
    let sup = Supervisor::with_exe(child).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let mut token = 0u64;
    let mut serial = 0u64;
    let t_all = Instant::now();
    println!("\n9章の2 鳴り始め（各 {runs} 回。時間は ms で 中央値 / 99% / 最大。欠けは録った音で門のフレームから最初の音まで）");
    println!("| 先を読む量・L・強いリセット・場面 | 回数 | 門を開く→強いリセットの答え（3.7） | 命令→門を開く | 門を開く→門の時刻 | 門を開く→最初の音が返る | 門を開く→L＋50ms が返る | 余裕（予定の時刻から。最小〜最大） | 余裕（実際に読み始めた時刻から） | 欠け（欠けた回） | 鳴り始めの穴 | 動かし直しで無音 | 途中の穴 | デバイスの代わりの遅れの最大 |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    let mut tails: Vec<(String, Vec<Tail>)> = vec![];
    for &lead in &leads {
        for &l_ms in &ls {
            for &strong in &strongs {
                let latency = load(&c, vec![spec(A, Some(fx_state(1.0, l_ms)), strong)]);
                assert_eq!(latency, frames_of(l_ms));
                serial += 1;
                let log: Shared = Default::default();
                let mut rig = RealtimeRig::new(Some(timed(c.link(latency, serial).expect("ready"), &log)), lead);
                wait_warm(&mut rig);
                let mut starts = vec![];
                for i in 0..runs {
                    token += 1;
                    let start_ms = 1_000 + (i as u64 * 731) % 15_000;
                    starts.push(one_head(&mut rig, &log, Cmd::Load { path: song.path.clone(), start_ms, play: true, token }, lead, &caught));
                }
                let mut seeks = vec![];
                for i in 0..runs {
                    let ms = 1_000 + (i as u64 * 977 + 500) % 15_000;
                    seeks.push(one_head(&mut rig, &log, Cmd::Seek(ms), lead, &caught));
                }
                let tag = format!("{lead}ms・L {l_ms}ms・{}", if strong { "あり" } else { "なし" });
                head_rows(&format!("{tag}・再生開始"), &starts);
                head_rows(&format!("{tag}・シーク"), &seeks);
                if !strong {
                    let mut ts = vec![];
                    for _ in 0..runs {
                        token += 1;
                        ts.push(one_tail(&mut rig, &log, &song.path, token, &caught));
                    }
                    tails.push((format!("{lead}ms・L {l_ms}ms"), ts));
                }
                drop(rig);
            }
        }
    }
    println!("\n9章の2 曲の終わり（各 {runs} 回。曲の終わりの 1 秒前から鳴らす）");
    println!("| 先を読む量・L | 回数 | 時計の終わりより前に押し出し済み | 押し出し済み→時計の終わり（ms。中央値 / 99% / 最大） | 同じ（最小） | 押し出し済み→最後のフレームを実際に読んだ時刻（最小〜最大） | ログ「返っていない」 | 曲の最後が欠けた回（最大の欠け ms） | 途中の穴の回 | デバイスの代わりの遅れの最大 |");
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for (tag, ts) in &tails {
        let margins: Vec<f64> = ts.iter().filter_map(|t| t.margin).collect();
        let lost: Vec<&Tail> = ts.iter().filter(|t| t.tail_lost > 1).collect();
        println!(
            "| {tag} | {} | {} | {} | {} | {} | {} | {}（{}） | {} | {} |",
            ts.len(),
            ts.iter().filter(|t| t.pushed_before_end).count(),
            stats(&margins),
            if margins.is_empty() { "-".to_string() } else { format!("{:.1}", margins.iter().cloned().fold(f64::INFINITY, f64::min)) },
            min_max(&ts.iter().filter_map(|t| t.margin_read).collect::<Vec<_>>()),
            ts.iter().filter(|t| t.warned).count(),
            lost.len(),
            lost.iter().map(|t| ms_of(t.tail_lost.min(RATE as i64 * 10) as f64)).fold(0.0, f64::max),
            ts.iter().filter(|t| t.gaps > 0 || t.runs.0 > 0).count(),
            stats(&ts.iter().map(|t| t.late_max).collect::<Vec<_>>()),
        );
        for (i, t) in ts.iter().enumerate() {
            let odd = t.margin.is_some_and(|m| m > 150.0) || t.gaps > 0 || t.runs.0 > 0 || notable(&t.logs);
            if odd || !t.pushed_before_end {
                println!(
                    "  外れ {tag} の {} 回目：押し出し済み→終わり {:?} ms・途中の穴 {:.1} ms（0 の続き {} 回）・デバイスの代わりの最大の遅れ {:.1} ms・ログ {:?}",
                    i + 1,
                    t.margin.map(|m| (m * 10.0).round() / 10.0),
                    ms_of(t.gaps as f64),
                    t.runs.0,
                    t.late_max,
                    t.logs
                );
            }
        }
    }
    let notes: Vec<String> = ev.try_iter().filter(|e| !matches!(e, ChildEvent::States(_))).map(|e| format!("{e:?}")).collect();
    let logs: Vec<String> = caught.take();
    println!("\n子の知らせ：{notes:?}");
    println!("ログ（最後の分）：{} 行 {:?}", logs.len(), logs.iter().rev().take(5).collect::<Vec<_>>());
    println!("かかった時間：{:.0} 秒", t_all.elapsed().as_secs_f64());
    drop(c);
}

// ---------------- 9章の3 ----------------

/// 9章の3：子を立ててから並びを読み終えるまで（試験用のプラグイン1つ・8つ）を 10 回
#[test]
#[ignore]
fn measure9_3_child_start() {
    if !enabled() {
        return;
    }
    let (child, child_name) = child_exe();
    println!("\n子：{child_name}");
    let sup = Supervisor::with_exe(child).unwrap();
    // 組むのと、DLL を一度読んでおく（1回目だけファイルの読み込みが遅いのを分けるため、測らない1回）
    {
        let c = start(&sup);
        load(&c, vec![spec(A, None, false)]);
    }
    println!("\n9章の3 子の起動（各 10 回。ms で 中央値 / 99% / 最大）");
    println!("| 並び | 立てる→用意（Ready） | 用意→並びを読み終える | 合わせて |");
    println!("|---|---|---|---|");
    for n in [1usize, 8] {
        let (mut ready, mut chain, mut total) = (vec![], vec![], vec![]);
        for _ in 0..10 {
            let t0 = Instant::now();
            let c = sup.spawn(0, RATE).expect("spawn");
            assert!(c.wait_ready(Duration::from_secs(30)), "not ready");
            let t1 = Instant::now();
            let plugins = (0..n).map(|i| spec(if i % 2 == 0 { A } else { B }, None, false)).collect();
            load(&c, plugins);
            let t2 = Instant::now();
            ready.push((t1 - t0).as_secs_f64() * 1000.0);
            chain.push((t2 - t1).as_secs_f64() * 1000.0);
            total.push((t2 - t0).as_secs_f64() * 1000.0);
            drop(c);
        }
        println!("| {} | {} | {} | {} |", if n == 1 { "A の1つ" } else { "A・B を交互に8つ" }, stats(&ready), stats(&chain), stats(&total));
    }
}

/// 往復を測る区間の結果
struct Window {
    rtt: Vec<f64>,
    /// 往復が `SLOW_RTT_MS` を超えたブロック：（往復 ms・その世代の最初の送りから送るまで ms・世代の中の順番）。
    /// 遅い往復が門を開いた直後（曲を開いた・シーク）に寄るかを見る（検査2回目の指摘 N1）
    slow: Vec<(f64, f64, u64)>,
    /// 区間の中で送った世代の数（門を開いた回数）
    gens: usize,
    /// 曲を変える境目の `EDGE_MS` より前に送ったブロックだけの往復（ms）
    steady: Vec<f64>,
    /// デバイスの代わりのスレッドが予定より 5ms を超えて遅れて読んだ回数と、遅れの最大（ms。穴が測る側の遅れかを見る）
    late_over: usize,
    late_max: f64,
    blocks_sent: usize,
    /// 世代ごとの「動かし直しで無音」（ms。0 の世代は入れない）
    silent: Vec<f64>,
    /// 区間の穴（コールバックの数え）
    start_gaps: u64,
    gaps: u64,
    gap_frames: u64,
    notes: Vec<String>,
}

/// 遅い往復として1つずつ見る下限（ms）
const SLOW_RTT_MS: f64 = 5.0;

fn slow_trips(sends: &[Sent], recvs: &[Got]) -> Vec<(f64, f64, u64)> {
    let by: HashMap<(u64, u64), &Sent> = sends.iter().map(|s| ((s.gen, s.seq), s)).collect();
    let mut first: HashMap<u64, u64> = HashMap::new();
    for s in sends {
        let e = first.entry(s.gen).or_insert(s.at);
        *e = (*e).min(s.at);
    }
    recvs
        .iter()
        .filter_map(|r| {
            let s = by.get(&(r.gen, r.seq)).filter(|s| !s.discard)?;
            let rtt = r.at.saturating_sub(s.at) as f64 / 1e6;
            (rtt > SLOW_RTT_MS).then(|| (rtt, s.at.saturating_sub(first[&s.gen]) as f64 / 1e6, s.seq))
        })
        .collect()
}

/// 曲を変える境目（次の世代の最初の送り）の `EDGE_MS` より前に送ったブロックだけの往復（ms）。
/// 境目で送りかけていたブロックの返りは、次の門の準備のあとで受け取るので長く出る（検査2回目の指摘 N1 で分かった）
const EDGE_MS: f64 = 30.0;

fn steady_trips(sends: &[Sent], recvs: &[Got]) -> Vec<f64> {
    let mut first: Vec<(u64, u64)> = vec![];
    for s in sends {
        match first.iter_mut().find(|f| f.0 == s.gen) {
            Some(f) => f.1 = f.1.min(s.at),
            None => first.push((s.gen, s.at)),
        }
    }
    let next_after = |s: &Sent| first.iter().filter(|f| f.1 > s.at && f.0 != s.gen).map(|f| f.1).min();
    let by: HashMap<(u64, u64), &Sent> = sends.iter().map(|s| ((s.gen, s.seq), s)).collect();
    recvs
        .iter()
        .filter_map(|r| {
            let s = by.get(&(r.gen, r.seq)).filter(|s| !s.discard)?;
            let near_edge = next_after(s).is_some_and(|t| (t.saturating_sub(s.at) as f64) / 1e6 < EDGE_MS);
            (!near_edge).then(|| r.at.saturating_sub(s.at) as f64 / 1e6)
        })
        .collect()
}

fn window(rig: &RealtimeRig, log: &Shared, ev: &crossbeam_channel::Receiver<ChildEvent>) -> Window {
    let (sends, recvs) = take_log(log);
    let slow = slow_trips(&sends, &recvs);
    let steady = steady_trips(&sends, &recvs);
    let cbs = rig.take_callbacks();
    let late: Vec<f64> = cbs.iter().map(|c| c.called_ns.saturating_sub(c.at_ns) as f64 / 1e6).collect();
    let counts = rig.take_counts();
    let mut silent: Vec<f64> = silent_by_gen(&recvs).values().map(|&f| ms_of(f as f64)).collect();
    silent.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Window {
        rtt: round_trips(&sends, &recvs),
        slow,
        steady,
        late_over: late.iter().filter(|&&x| x > 5.0).count(),
        late_max: late.iter().cloned().fold(0.0, f64::max),
        gens: sends.iter().map(|s| s.gen).collect::<std::collections::HashSet<_>>().len(),
        blocks_sent: sends.len(),
        silent,
        start_gaps: counts.start_gaps,
        gaps: counts.gaps,
        gap_frames: counts.gap_frames,
        notes: ev
            .try_iter()
            .filter(|e| matches!(e, ChildEvent::NotResponding(_) | ChildEvent::Stopped { .. }))
            .map(|e| format!("{e:?}"))
            .collect(),
    }
}

fn window_row(name: &str, secs: f64, w: &Window) {
    let over = w.rtt.iter().filter(|&&x| x >= 2000.0).count();
    println!(
        "| {name} | {secs:.0} | {} | {} | {} | {} | {}（{} 世代） | {} / {}（{:.1} ms） | {} |",
        w.blocks_sent,
        w.rtt.len(),
        stats(&w.rtt),
        over,
        if w.silent.is_empty() { "-".to_string() } else { stats(&w.silent) },
        w.silent.len(),
        w.start_gaps,
        w.gaps,
        ms_of(w.gap_frames as f64),
        if w.notes.is_empty() { "なし".to_string() } else { w.notes.join(" ") },
    );
    // 遅い往復が、門を開いた直後（その世代の最初の送りから 100ms 以内）に寄るか・曲を変える境目の直前に寄るか
    let near = w.slow.iter().filter(|x| x.1 <= 100.0).count();
    println!("  境目の {EDGE_MS}ms より前に送ったブロックだけの往復：{}（{} ブロック）", stats(&w.steady), w.steady.len());
    println!("  デバイスの代わりの遅れ：5ms 超え {} 回・最大 {:.1} ms", w.late_over, w.late_max);
    let mut ex: Vec<&(f64, f64, u64)> = w.slow.iter().collect();
    ex.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    println!(
        "  往復 {SLOW_RTT_MS}ms 超え：{} 回（うち世代の最初の送りから 100ms 以内 {near} 回・世代の数 {}）。遅い順に（往復 ms・最初の送りから ms・順番）：{:?}",
        w.slow.len(),
        w.gens,
        ex.iter().take(6).map(|x| ((x.0 * 100.0).round() / 100.0, (x.1 * 10.0).round() / 10.0, x.2)).collect::<Vec<_>>()
    );
}

/// 曲が終わったら開き直して、`until` まで鳴らし続ける。`each` は `tick` ごと（false でやめる）
fn keep_playing(rig: &mut RealtimeRig, song: &Path, token: &mut u64, until: Instant, mut each: impl FnMut(&Tick) -> bool) {
    while Instant::now() < until {
        let mut ended = false;
        let mut stop = false;
        rig.pump(until, |t| {
            if !each(t) {
                stop = true;
                return false;
            }
            ended = t.events.iter().any(|e| matches!(e, Event::Ended { .. }));
            !ended
        });
        if stop {
            return;
        }
        if ended {
            *token += 1;
            rig.command(Cmd::Load { path: song.to_path_buf(), start_ms: 0, play: true, token: *token });
        }
    }
}

/// 9章の3：受け渡しの往復の時間（ふだん・UI スレッドが塞がる・並びに足して読み込む・強いリセットで開き直し続ける）
#[test]
#[ignore]
fn measure9_3_round_trip() {
    if !enabled() {
        return;
    }
    let rt_secs = env_num("PL_MEASURE9_RT_SECS", 600.0);
    let caught = logs::install();
    let song = Song::new();
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let ev = c.events();
    let chain = |strong: bool| vec![spec(B, None, false), spec(A, Some(fx_state(1.0, 10.0)), strong), spec(BIG, None, false)];
    let latency = load(&c, chain(false));
    assert_eq!(latency, frames_of(10.0));
    let log: Shared = Default::default();
    let mut rig = RealtimeRig::new(Some(timed(c.link(latency, 1).expect("ready"), &log)), 10.0);
    wait_warm(&mut rig);
    let mut token = 1u64;
    rig.command(Cmd::Load { path: song.path.clone(), start_ms: 0, play: true, token });
    rig.pump(Instant::now() + Duration::from_millis(500), |_| true);
    let _ = take_log(&log);
    rig.take_counts();
    let _ = caught.take();
    rig.record(true);
    println!("\n9章の3 往復（音声スレッドが送ってから受け取るまで。ms で 中央値 / 99% / 最大）");
    println!("| 区間 | 秒 | 送ったブロック | 返ったブロック | 往復 | 2 秒以上 | 動かし直しで無音（ms。中央値 / 99% / 最大） | 鳴り始めの穴 / 途中の穴（回。途中の穴の長さ） | 子の知らせ |");
    println!("|---|---|---|---|---|---|---|---|---|");

    // ふだん
    let t = Instant::now();
    keep_playing(&mut rig, &song.path, &mut token, t + Duration::from_secs_f64(rt_secs), |_| true);
    window_row("ふだん（B → A（L 10ms）→ Big）", t.elapsed().as_secs_f64(), &window(&rig, &log, &ev));

    // (a) UI スレッドを 3 秒塞ぐ ×8（窓をつかんで動かし続ける代わり）。塞いでいる間に1回シーク（ふつうの切る作法）
    let t = Instant::now();
    for _ in 0..8 {
        let rx = c.request(Request::TestSetParam { index: 1, param: P_BLOCK_UI, value: 0.03 });
        keep_playing(&mut rig, &song.path, &mut token, Instant::now() + Duration::from_millis(1500), |_| true);
        rig.command(Cmd::Seek(5_000));
        keep_playing(&mut rig, &song.path, &mut token, Instant::now() + Duration::from_millis(2300), |_| true);
        assert!(matches!(rx.try_recv(), Ok(Ok(FromChild::Done { .. }))), "the block request was not answered");
    }
    window_row("(a) UI スレッドを 3 秒塞ぐ ×8（間にシーク）", t.elapsed().as_secs_f64(), &window(&rig, &log, &ev));

    // (b) 鳴っている並びにもう1つ足す：読み込みに 11 秒かかる Slow ×2・すぐ読める B ×5（足したら外す）。間に 1.5 秒ごとにシーク
    let t = Instant::now();
    let mut adds = vec![];
    for (cls, n) in [(SLOW, 2), (B, 5)] {
        for _ in 0..n {
            for req in [Request::Add { plugin: spec(cls, None, false) }, Request::Remove { index: 3 }] {
                let t_req = Instant::now();
                let rx = c.request(req);
                let mut reply = None;
                let mut next_seek = Instant::now() + Duration::from_millis(1500);
                while reply.is_none() {
                    assert!(t_req.elapsed() < Duration::from_secs(60), "no reply to add/remove");
                    keep_playing(&mut rig, &song.path, &mut token, Instant::now() + Duration::from_millis(20), |_| true);
                    if Instant::now() >= next_seek {
                        rig.command(Cmd::Seek(3_000));
                        next_seek += Duration::from_millis(1500);
                    }
                    reply = rx.try_recv().ok();
                }
                match reply {
                    Some(Ok(FromChild::Chain { latency: l, .. })) => assert_eq!(l, latency, "the chain latency changed"),
                    other => panic!("add/remove: {other:?}"),
                }
                adds.push(t_req.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    window_row("(b) 並びに足す（Slow ×2・B ×5。足しては外す。間にシーク）", t.elapsed().as_secs_f64(), &window(&rig, &log, &ev));
    println!("  足す・外すの返事まで（ms）：{:?}", adds.iter().map(|x| x.round()).collect::<Vec<_>>());

    // (c) 強いリセットのある並び（A に「曲が変わるとき止めて動かし直す」）で、曲を開き直し続ける（「次へ」を続けて押す代わり）
    let rx = c.request(Request::LoadChain { plugins: chain(true) });
    let mut reply = None;
    while reply.is_none() {
        keep_playing(&mut rig, &song.path, &mut token, Instant::now() + Duration::from_millis(20), |_| true);
        reply = rx.try_recv().ok();
    }
    assert!(matches!(reply, Some(Ok(FromChild::Chain { latency: l, .. })) if l == latency), "{reply:?}");
    rig.command(Cmd::SetPlugin { slot: 0, link: Some(timed(c.link(latency, 2).expect("ready"), &log)) });
    keep_playing(&mut rig, &song.path, &mut token, Instant::now() + Duration::from_millis(1000), |_| true);
    let _ = window(&rig, &log, &ev);
    for (every_ms, n) in [(300u64, 100usize), (1000, 30)] {
        let t = Instant::now();
        for i in 0..n {
            token += 1;
            rig.command(Cmd::Load { path: song.path.clone(), start_ms: (i as u64 * 1_013) % 15_000, play: true, token });
            keep_playing(&mut rig, &song.path, &mut token, Instant::now() + Duration::from_millis(every_ms), |_| true);
        }
        window_row(&format!("(c) 強いリセットの並びで {every_ms}ms ごとに曲を開く ×{n}"), t.elapsed().as_secs_f64(), &window(&rig, &log, &ev));
    }
    let lines = caught.take();
    let warn: Vec<&String> = lines.iter().filter(|l| l.starts_with("WARN") || l.starts_with("ERROR") || l.contains("re-entering")).collect();
    println!("\n音声スレッドと子の見張りの警告・入り直し：{} 行 {:?}", warn.len(), warn.iter().take(10).collect::<Vec<_>>());
    drop(rig);
    drop(c);
}
