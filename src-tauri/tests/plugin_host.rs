//! プラグイン（VST3）の2段目の結合テスト（docs\プラグイン_仕様.md 10.1。2段目の完了の条件）。
//!
//! 本物の子（組んだ本体の exe を `--pl-plugin-host` で）を立て、共有メモリと制御のパイプで往復する。
//! **デバイスは開かない・音は鳴らさない**（出力の代わりに `audio::plugin_testkit` が出力の輪を読む）。
//! 子は Tauri・DB・ログのファイルを通らないので、データのフォルダと動いている PL Player には触らない。
//! 本体の exe を、子（`--pl-plugin-host` 付き）以外の形では起動しない。
//!
//! # 走らせ方（`src-tauri` のフォルダで）
//!
//! ```text
//! cargo test --features test-support --test plugin_host -- --ignored --test-threads=1
//! ```
//!
//! 本体の exe（`target\debug\pl-player.exe`）は、cargo が同じ機能（`test-support`。試験用の効果が入る）で組む
//! （`CARGO_BIN_EXE_pl-player`）。どれも `#[ignore]`（子を立てるため、ふだんの `cargo test` では走らせない）。
//! `helper_host_role` は `child_dies_with_its_host` が「本体の代わり」として別の処理で走らせるもので、単独では何もしない。

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pl_player_lib::audio::plugin_testkit::{LaneRig, ThreadRig, GATE};
use pl_player_lib::plugins::supervisor::{Child, ChildEvent, ReqError, StopReason, Supervisor};
use pl_player_lib::plugins::wire::{Corrupt, FromChild, Request};

const HELPER_ENV: &str = "PL_PLUGIN_TEST_HELPER";

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pl-player"))
}

fn start(sup: &Supervisor) -> Child {
    let c = sup.spawn(0, 48_000).expect("spawn the plugin host");
    assert!(c.wait_ready(Duration::from_secs(30)), "the plugin host did not get ready");
    c
}

fn ask(c: &Child, r: Request) -> Result<FromChild, ReqError> {
    c.request(r).recv_timeout(Duration::from_secs(20)).expect("no reply at all")
}

/// 並びを試験用の効果1つにする（L だけ遅らせ、`echo` フレームごとに `gain` で繰り返す）
fn set_effect(c: &Child, latency: u32, echo: u32, gain: f32) {
    match ask(c, Request::TestEffect { latency, echo_frames: echo, echo_gain: gain }) {
        Ok(FromChild::Latency { latency: l, .. }) => assert_eq!(l, latency),
        other => panic!("test effect: {other:?}"),
    }
}

/// 止まった知らせを待つ
fn wait_stopped(c: &Child, within: Duration) -> (StopReason, Option<u32>) {
    let ev = c.events();
    let end = Instant::now() + within;
    while Instant::now() < end {
        if let Ok(ChildEvent::Stopped { reason, exit_code, .. }) = ev.recv_timeout(Duration::from_millis(100)) {
            return (reason, exit_code);
        }
    }
    panic!("the plugin host did not stop");
}

/// 制御の往復：レートの設定・L・状態・番号の合う返事・L の上限・ふつうに止める（保存して終わる）
#[test]
#[ignore]
fn control_round_trip() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    match ask(&c, Request::SetRate { rate: 48_000 }) {
        Ok(FromChild::Latency { latency: 0, .. }) => {}
        other => panic!("set_rate: {other:?}"),
    }
    // 2つを続けて頼んでも、それぞれの返事が同じ番号で届く
    let a = c.request(Request::Latency);
    let b = c.request(Request::Status);
    assert!(matches!(b.recv_timeout(Duration::from_secs(10)).unwrap(), Ok(FromChild::Status { rate: 48_000, chain: 0, .. })));
    assert!(matches!(a.recv_timeout(Duration::from_secs(10)).unwrap(), Ok(FromChild::Latency { latency: 0, .. })));
    // L が出力のレートの 0.5 秒を超える返事は「遅れが大きい」（ちょうど 0.5 秒は通る）
    assert_eq!(ask(&c, Request::TestEffect { latency: 24_001, echo_frames: 0, echo_gain: 0.0 }), Err(ReqError::LatencyTooLarge(24_001)));
    set_effect(&c, 24_000, 0, 0.0);
    assert!(!c.not_responding());
    let out = c.stop().recv_timeout(Duration::from_secs(10)).expect("stop");
    assert_eq!(out.reason, StopReason::Exited);
    assert_eq!(out.exit_code, Some(0));
    assert!(out.states.is_empty());
}

/// 素通り（並びが空）と試験用の効果で、`song_start` の音が門のフレームで鳴る（L の消し方が端から端まで合う）。
/// 同じ子・同じ共有メモリに受け渡しを作り直して付けても、前の帰りを取り違えない（世代を共有メモリの側から引き継ぐ）
#[test]
#[ignore]
fn song_start_sounds_at_the_gate_frame_through_the_child() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let cases: [(u32, f32); 5] = [(0, 0.0), (480, 0.0), (1_000, 0.0), (24_000, 0.0), (480, 0.5)];
    for (serial, (latency, gain)) in cases.into_iter().enumerate() {
        if serial > 0 {
            set_effect(&c, latency, 4_800, gain);
        }
        let mut rig = LaneRig::new(Some(c.link(latency, serial as u64 + 1).expect("ready")), 10_000.0);
        assert!(rig.plugin_on());
        let frames = if gain > 0.0 { 9_600 } else { 2_400 };
        let out = rig.collect(frames, Duration::from_secs(20));
        assert!(out.len() >= frames * 2, "L {latency}: only {} frames came back", out.len() / 2);
        assert_eq!(rig.first_frame(), Some(GATE), "L {latency}");
        // 曲のフレーム n の値は左 n・右 −n。繰り返しは z[i] = x[i] + gain * z[i − 4800]
        let mut z = vec![0f64; frames];
        for i in 0..frames {
            let x = 10_000.0 + i as f64;
            z[i] = x + if i >= 4_800 { gain as f64 * z[i - 4_800] } else { 0.0 };
            let (l, r) = (out[2 * i] as f64, out[2 * i + 1] as f64);
            assert!((l - z[i]).abs() < 1e-2 && (r + z[i]).abs() < 1e-2, "L {latency} gain {gain}: frame {i}: {l} {r} (want {})", z[i]);
        }
    }
    drop(c);
}

/// プラグインを通して鳴り始めるまで回す
fn sound_through_the_child(rig: &mut ThreadRig, what: &str) {
    let mut got = 0;
    for _ in 0..200 {
        got += rig.step().len();
        if got > 0 && rig.running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(got > 0 && rig.plugin_attached(), "{what}: nothing came back through the child");
}

/// 鳴り続けているか（素通りでもプラグインを通してでも）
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

/// 実時間に合わせて `steps` 回（1 回 10ms）回す。鳴っている区間に穴が無いことを、`ThreadRig::step` に見させる
/// （`keeps_sounding` は鳴り始めたらすぐ戻るので、それだけでは入り直したあとの鳴りをほとんど通らない）
fn pump(rig: &mut ThreadRig, steps: usize) {
    for _ in 0..steps {
        rig.step();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 子が落ちる・固まると、本体が素通りに戻り、再生が続く（固まったのは 2 秒で分かる）。
/// 穴（開発台帳の B14）：落とす前のプラグインを通した鳴りと、素通りに戻ったあとの鳴りには出てはいけない。
/// 出てよいのは、落とす・固める頼みから受け渡しが外れるまでだけ（子が帰りを返さないので、出力の輪が空になる。
/// 固まったときは 2 秒待ってから外すので、その間はずっと穴。外れたら輪を空にして門を開け直すので、穴は出ない）
#[test]
#[ignore]
fn crash_and_hang_fall_back_to_passthrough() {
    for hang in [false, true] {
        let sup = Supervisor::with_exe(exe()).unwrap();
        let c = start(&sup);
        set_effect(&c, 480, 0, 0.0);
        let mut rig = ThreadRig::new(Some(c.link(480, 1).expect("ready")));
        // プラグインを通して鳴っている（穴は許さない）
        sound_through_the_child(&mut rig, if hang { "hang" } else { "crash" });
        pump(&mut rig, 20);
        rig.allow_holes("the child crashes or hangs until the link is dropped");
        let t0 = Instant::now();
        if hang {
            assert!(matches!(ask(&c, Request::TestHang), Ok(FromChild::Done { .. })));
        } else {
            let _ = c.request(Request::TestCrash);
        }
        // 素通りに戻るまで回す（時刻は 1 回 10ms 進める。実時間は待つだけ）
        while rig.plugin_attached() {
            assert!(t0.elapsed() < Duration::from_secs(8), "hang {hang}: still attached");
            rig.step();
            std::thread::sleep(Duration::from_millis(50));
        }
        // 外れた：ここから先は穴を許さない
        rig.forbid_holes();
        let took = t0.elapsed();
        let (reason, _) = wait_stopped(&c, Duration::from_secs(5));
        if hang {
            assert_eq!(reason, StopReason::Hung);
            assert!(took >= Duration::from_millis(1_900), "stopped too early: {took:?}");
            // 2 秒返さなければ輪は空になる（穴を数える仕組みが生きていることの確かめ）
            assert!(rig.allowed_holes() > 0, "a hung child must leave holes before it is dropped");
        } else {
            assert_eq!(reason, StopReason::Crashed);
        }
        // 再生が続く：素通りで鳴る（入り直したあとも穴が無い）
        assert!(keeps_sounding(&mut rig) && !rig.plugin_attached(), "hang {hang}: playback did not continue");
        pump(&mut rig, 30);
    }
}

/// 子が共有メモリの帰りを壊して書いても、本体は範囲外を読まない（3.14）。
/// フレーム数が最大を超える帰りは読まずに捨て、子は止めずにプラグインを通したまま鳴り続ける。
/// 帰りの位置を先へ飛ばされたら、壊れたとみなして子を止め、素通りに戻って鳴り続ける。
/// 穴（開発台帳の B14）：フレーム数の壊れた帰りは、捨てたブロックの所を本体が無音で埋める（抜けた帰りの無音。`lane.rs`）
/// ので、出力の輪は空にならない。だから捨てる前後を通して穴を許さない。出てよいのは、位置の壊れた帰りを書かせてから
/// 受け渡しが外れるまでだけ（壊れたとみなした輪からは読まないので、外れるまで輪が空になりうる）
#[test]
#[ignore]
fn corrupted_returns_are_not_read_and_a_broken_ring_falls_back_to_passthrough() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    set_effect(&c, 480, 0, 0.0);
    let mut rig = ThreadRig::new(Some(c.link(480, 1).expect("ready")));
    sound_through_the_child(&mut rig, "corrupt");

    assert!(matches!(ask(&c, Request::TestCorrupt { what: Corrupt::BackFrames }), Ok(FromChild::Done { .. })));
    let t0 = Instant::now();
    while c.shared().rejected() == 0 {
        assert!(t0.elapsed() < Duration::from_secs(8), "the bad block never arrived");
        rig.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!c.is_stopped() && !c.shared().is_broken(), "a bad frame count must only drop that block");
    assert!(keeps_sounding(&mut rig) && rig.plugin_attached(), "playback through the child must continue");
    // 捨てたブロックの所（先に書く量 50ms より先）までコールバックに読ませる
    pump(&mut rig, 20);

    rig.allow_holes("a broken return ring until the link is dropped");
    assert!(matches!(ask(&c, Request::TestCorrupt { what: Corrupt::BackPosition }), Ok(FromChild::Done { .. })));
    let t0 = Instant::now();
    while rig.plugin_attached() {
        assert!(t0.elapsed() < Duration::from_secs(8), "still attached to a broken ring");
        rig.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    // 外れた：ここから先は穴を許さない
    rig.forbid_holes();
    let (reason, _) = wait_stopped(&c, Duration::from_secs(5));
    assert_eq!(reason, StopReason::Broken);
    assert!(keeps_sounding(&mut rig) && !rig.plugin_attached(), "playback did not continue without plugins");
    pump(&mut rig, 30);
}

/// `Supervisor` を先に落としても、生きている子は止まらない。`Child` も落ちたら子は消える（3.2。ジョブを一緒に持つ）
#[test]
#[ignore]
fn a_child_outlives_its_dropped_supervisor() {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, c.pid()) }.expect("the child is running");
    drop(sup);
    assert_eq!(unsafe { WaitForSingleObject(h, 500) }, WAIT_TIMEOUT, "the child died with the supervisor");
    assert!(!c.is_stopped());
    assert!(matches!(ask(&c, Request::Status), Ok(FromChild::Status { .. })));
    drop(c);
    let gone = unsafe { WaitForSingleObject(h, 10_000) } == WAIT_OBJECT_0;
    unsafe {
        let _ = CloseHandle(h);
    }
    assert!(gone, "the child outlived both its supervisor and its handle");
}

/// 制御の行きのパイプが閉じたら（本体が消えたのと同じ）、子は自分で終わる
#[test]
#[ignore]
fn child_ends_when_the_control_pipe_closes() {
    let sup = Supervisor::with_exe(exe()).unwrap();
    let mut c = start(&sup);
    c.close_control();
    let (_, code) = wait_stopped(&c, Duration::from_secs(10));
    assert_eq!(code, Some(0));
}

/// 人が手で `--pl-plugin-host` を付けて起動したとき（ハンドルが無い・合わない）は、何もせず 2 で終わる
#[test]
#[ignore]
fn manual_launch_exits_with_2() {
    for extra in [
        &[][..],
        &["--slot", "0", "--shm", "268435452", "--fwd", "268435448", "--back", "268435444", "--ctl-in", "268435440", "--ctl-out", "268435436"],
    ] {
        let status = Command::new(exe())
            .arg("--pl-plugin-host")
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run");
        assert_eq!(status.code(), Some(2), "{extra:?}");
    }
}

/// 本体（の代わりの処理）が消えたら、子も消える（ジョブ。3.2）
#[test]
#[ignore]
fn child_dies_with_its_host() {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args(["helper_host_role", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env(HELPER_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run the helper");
    let mut lines = BufReader::new(helper.stdout.take().unwrap()).lines();
    let pid: u32 = loop {
        let line = lines.next().expect("the helper ended early").unwrap();
        // libtest が同じ行の頭に「test helper_host_role ... 」を出すので、行の途中から探す
        if let Some(i) = line.find("CHILD_PID=") {
            break line[i + "CHILD_PID=".len()..].trim().parse().unwrap();
        }
    };
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.expect("the child is running");
    helper.kill().unwrap();
    let _ = helper.wait();
    let gone = unsafe { WaitForSingleObject(h, 10_000) } == WAIT_OBJECT_0;
    unsafe {
        let _ = CloseHandle(h);
    }
    assert!(gone, "the plugin host outlived its host");
}

/// `child_dies_with_its_host` の「本体の代わり」。子を立てて番号を出し、止められるまで待つ（環境変数が無ければ何もしない）
#[test]
#[ignore]
fn helper_host_role() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }
    let sup = Supervisor::with_exe(exe()).unwrap();
    let c = start(&sup);
    println!("CHILD_PID={}", c.pid());
    std::thread::sleep(Duration::from_secs(60));
    drop((c, sup));
}
