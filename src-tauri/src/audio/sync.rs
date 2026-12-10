//! 同時再生の時計と、出力どうしのずれの直し方（v3.8.0。仕様「同時再生と配信モード」13.1）。
//!
//! ここには、音を鳴らさずに確かめられる部分だけを置く（時計・直線の当てはめ・PI 制御と不感帯・開始時刻の門・
//! 基準の選び方・つなぎ直しの間隔）。デバイスを開く部分は `output.rs`、出力ごとの流し込みは `lane.rs`、
//! 組み立ては `thread.rs`。
//!
//! 時刻はどれも Windows の共通の時計（QPC）を ns にしたもの。cpal の WASAPI の時刻も QPC を 100ns 単位にしたもの
//! （13.1 の2）なので、そのまま比べる。曲の位置は「曲の側の輪のレート」のフレーム（小数）で持つ。

use std::collections::VecDeque;

/// 仮の値（2026-11-15〜16 の実測で決めた・まだ決めきれない値）。差し替えやすいよう、ここ1か所にまとめる。
/// どれも仕様 13.1・13.3 の「暫定」。作者の実機の 30 分・1 時間の計測で決め直す
pub mod tuning {
    /// 位置の項の不感帯（ms）。開くたびに 0〜1ms の見えない差が乗る（13.3 の途中参加20回）ので、これより細かく合わせない
    pub const DEADBAND_MS: f64 = 1.0;
    /// 倍率の上限（名目に対して ±0.1%）。rubato の `Async` を作るときの上限にも使う
    pub const MAX_RATIO_REL: f64 = 1.001;
    /// 遅らせ量の上限（ms。仕様 2.3）
    pub const DELAY_MAX_MS: u32 = 1000;
    /// 曲の側の輪：遅らせ量の上限＋先読み＋余裕（13.1 の5）。
    /// 先読みは 0.5 → 1 秒（プラグインの仕様 3.6：L 0.5 秒＋先に書く量 を、遅らせ量 1000ms の出力があっても読めるように）
    pub const RING_DELAY_MS: u32 = DELAY_MAX_MS;
    pub const RING_LOOKAHEAD_MS: u32 = 1000;
    pub const RING_MARGIN_MS: u32 = 500;
    /// プラグインのある出力だけの、先に書く量の上限（ms。プラグインの仕様 3.5。暫定。30・50・100 を 9章の1で比べて決める）。
    /// 試し用のビルドだけ環境変数で変える形は、まだ入れていない（今の作りに「試し用のビルドだけ」の判定が無いため）
    pub const PLUGIN_AHEAD_MS: u64 = 50;
    /// プラグインへ送る1ブロックの上限（ms。出力のレートで。プラグインの仕様 3.3。暫定）
    pub const PLUGIN_BLOCK_MS: u32 = 10;
    /// 起こし役の高分解能のタイマーの周期（ms。プラグインの仕様 3.3。案。9章の1で、トレイと省電力でも保てるかを測る）
    pub const PLUGIN_WAKE_MS: u32 = 2;
    /// 強いリセットの門（プラグインの仕様 3.7）で子の答えを待つのを、「次のコールバックの読み始め＋その長さ＋これ」が門のフレームに
    /// 届いたらやめる（ms）。コールバックは周期で来るので、届いたのを見つけるのはふつう前のコールバックの直後（起こし役は 2ms ごと）で、
    /// 門を読むコールバックまで1周期近く残る。やめてから送った「L＋先に書く量」が返るのは 9章の2 の実測で 4ms 以内（L 500ms）。
    /// 初めに 10ms にしたら、デバイスが 52ms 先を読む出力では門を開いた時点で「次の読み始め＋10ms＋10ms」が門に届いていて
    /// （門まで 18〜21ms。9章の2 の測りの診断）、答えが 1ms で返るのに毎回待たずに送っていた。5ms なら 52ms 先を読む出力でも
    /// コールバック1回ぶん（約 10ms）待てる（作るときに決めた。2026-12-10）。62ms 先を読む出力では門まで約 8〜11ms しかなく、そのままでは待たずに送るので、
    /// 鳴り始めを遅らせる（下の `RESTART_WAIT_BUDGET_MS`）
    pub const RESTART_WAIT_MARGIN_MS: u64 = 5;
    /// 強いリセットの門（プラグインの仕様 3.7）で、子の答えを待てる長さの下限（ms）。デバイスが大きく先を読む出力では「今＋80ms」の門の
    /// 前に待てる長さが 0 近くまで減る（先読み 52ms で最悪約 3ms・62ms で負。最悪は「80 − 先読み − コールバック2回 − 待つ余白」）ので、
    /// 再生開始・シークの鳴り始め（時計の開始）をこの下限に届くまで遅らせる（作者の決定 2026-12-10「門を少し遠くする」。12章の A42）。
    /// 20ms は、9章の2 で答えが返るまでの最大（1.5ms）と起こし役の周期（2ms）に、本物のプラグインの `setActive` の重さ（測っていない）を
    /// 見た量。先読み 10ms の出力がもともと待てる長さ（最悪約 45ms）より短く、先読み 52ms で 17ms・62ms で 27ms 遅らせる（作者の目安 20〜30ms）
    pub const RESTART_WAIT_BUDGET_MS: u64 = 20;
    /// 上の遅らせる量の上限（ms）。先読み 75ms までの出力なら下限を守れる。それより先を読む出力では、遅らせるのはここまでにして、
    /// 間に合わなければ今までどおり待つのをやめて送る（鳴り始めをいくらでも遅らせないため。作るときに決めた）
    pub const RESTART_GATE_EXTRA_MAX_MS: u64 = 40;
    /// 9章の1 の数え（音の穴・帰りのブロックの異常・起こし役と音声スレッドの間隔）をログへ出す間隔（ms。開発台帳の B25）。
    /// その間にプラグインを通して鳴らしていた出力があったときだけ出す
    pub const PLUGIN_WATCH_MS: u64 = 60_000;
    /// 開いてからこの間のコールバックは当てはめに使わない（13.1 の3）
    pub const SKIP_AFTER_OPEN_MS: u64 = 200;
    /// 知らせ（cpal の playback）の「鳴る時刻」の跳び（開発台帳の B15。2026-12-07。暫定）：
    /// 位置の当てはめの直線から、これ（か揺れの4倍の大きいほう）を超えて外れた記録が、続けて `TIMING_JUMP_CONFIRM` 回、
    /// 互いに `TIMING_JUMP_AGREE_MS` の中でそろい、そのあとも同じ側へ外れたまま `TIMING_JUMP_HOLD_MS` 続いたら、時刻の線が跳んだとみなし、
    /// それまでの点を跳んだ分だけずらしてから足す。
    /// ずらさないと、3 秒と 30 秒の直線の当てはめが跳びを「速さ」として取り込み、位置が跳びの 1.3 倍ほどまで行き過ぎて入り直し、
    /// 速さの項が 30 秒ほど偏って、ずれの直しが 10ms を超えてさまよう（`thread.rs` の B15 のテスト）。
    /// `TIMING_JUMP_HOLD_MS` を待つのは、知らせだけが数回外れてすぐ戻る短い高原（負荷など）を跳びとして追わないため
    /// （3 回でずらすと、+5ms が 3 回で戻る高原でも見積もりが 5ms 外れ、20ms を超える高原なら入り直した。検査 B-1。2026-12-07）。
    /// それより短い高原は、今までどおり最小二乗がならす。
    /// 2026-12-10：跳びと決めたら、受け渡しの深さ（`TIMING_PIPE_WINDOW_MS`）と照らし合わせ、知らせだけが動いた分はずらさなくなった。
    /// これで、知らせだけが 100ms より長く外れて戻る高原も追わない（前は 20ms を超える高原で余計に2回入り直した。2026-12-07 の残る弱さ）。
    /// 100ms は、10ms おきのコールバックなら跳んだあとの深さが 10 個そろい、つっかえの直後の 1〜3 回の乱れに中央値が引かれない長さとして残す
    pub const TIMING_JUMP_MS: f64 = 3.0;
    pub const TIMING_JUMP_CONFIRM: usize = 3;
    pub const TIMING_JUMP_AGREE_MS: f64 = 1.0;
    pub const TIMING_JUMP_HOLD_MS: u64 = 100;
    /// 位置の当てはめにこれだけ点がたまってから跳びを見る（それまでは直線が定まらない）
    pub const TIMING_JUMP_MIN_POINTS: usize = 10;
    /// 知らせの跳びを、受け渡しの深さ（デバイスが輪から読んだ所と、鳴っている所の差）と照らし合わせる（開発台帳の B15。2026-12-10）。
    /// コールバックごとに「受け渡しの深さ」＝ そのコールバックが書いたフレームの長さ ＋（知らせの鳴る時刻 − コールバックの時刻）を取る。
    /// cpal 0.18.2 の WASAPI では、書く長さ ＝ 箱の大きさ − GetCurrentPadding、鳴る時刻 ＝ GetPosition の QPC ＋（書いた合計 − 位置）／レート ＋ L
    /// （`host\wasapi\stream.rs` の `get_available_frames`・`output_timestamp`）なので、深さ ＝ 箱の大きさ ＋（デバイスが輪から読んだ所 − 鳴っている所）＋ L。
    /// コールバックの遅れ・揺れは打ち消し合って入らず、変わるのは「読んだ所」と「鳴っている所」が食い違ったときだけ。
    /// 跳びと決めたときに、跳ぶ前の `TIMING_PIPE_WINDOW_MS` の深さの中央値と、預かった記録の深さの中央値を比べ、深さが動いた分は
    /// 「知らせだけが動いた」（デバイスが輪を読む流れは動いていない）とみなして当てはめをずらさず、残りだけを音の跳びとしてずらす。
    /// どちらの窓にも `TIMING_PIPE_MIN` 個そろわなければ、前と同じく全部を音の跳びとする。深さの動きが `TIMING_JUMP_MS` より小さいときは 0、
    /// 跳びとの差が `TIMING_JUMP_MS` より小さいときは跳びと同じとみなす（揺れで半端にずらさない）
    pub const TIMING_PIPE_WINDOW_MS: u64 = 1000;
    /// 3 は、跳びと決めるのに要る記録の数（`TIMING_JUMP_CONFIRM`）と同じ。コールバックの間隔が 33ms までのデバイスなら、
    /// 跳びを決めるとき（`TIMING_JUMP_HOLD_MS` の 100ms 後）に跳んだあとの深さが 3 個そろう
    pub const TIMING_PIPE_MIN: usize = 3;
    /// 守り（検査1回目の指摘 2・3。2026-12-10。暫定。実機の深さの記録〔`plugin_vst3` の `depth_record_in_silence_on_two_outputs`〕で決め直す）：
    /// - `TIMING_PIPE_SPREAD_MAX_MS`：跳ぶ前の窓か、跳んだあとの記録の、深さの揺れ（中央値からの離れの中央値 × 1.4826。ms）がこれを超えたら、
    ///   分けずに前と同じく全部を音の跳びとする。揺れ ±5ms（揺れ 約 3.7ms）では、中央値が 5ms ほど引かれて、そろった跳びまで
    ///   「知らせだけ」と分けていた（10ms おき ±5ms で最悪 -5.5ms・±10ms で -12.0ms、40ms おき ±10ms で +12.5ms）。
    ///   1ms 以下なら、中央値の引かれは跳びの決まり（`TIMING_JUMP_MS`＝3ms）の中に収まり、0 に丸まる（`sync` のテスト `noisy_depth_never_does_worse_than_before`）
    /// - `TIMING_REPORT_BIAS_MAX_MS`：知らせから引く量の上限。超えた分は音の跳びとする（積み上がって戻らなくならないように）
    /// - 知らせから引く量が `TIMING_JUMP_MS` より小さくなったら 0 に戻す（知らせが戻ったら一緒に戻る。外れと戻りの見積もりの
    ///   誤差が別々に積まれて、ゆっくり漂わないように）
    pub const TIMING_PIPE_SPREAD_MAX_MS: f64 = 1.0;
    pub const TIMING_REPORT_BIAS_MAX_MS: f64 = 50.0;
    /// 開始時刻の門：今からこれだけ先に開く（13.1 の6）
    pub const GATE_LEAD_MS: u64 = 80;
    /// 門を開いたあと音を上げる長さ（13.1 の6）
    pub const FADE_IN_MS: u32 = 10;
    /// 倍率を決め直す間隔（13.1 の4）
    pub const CONTROL_INTERVAL_MS: u64 = 100;
    /// ずれがこれを超えたら、倍率で追わずに入り直す（13.1 の4）
    pub const REENTRY_MS: f64 = 20.0;
    /// 位置の当てはめの窓（ms）。13.3 の計測道具の既定と同じ
    pub const FIT_WINDOW_MS: u64 = 3000;
    /// 速さの項に使う長い当てはめの窓（ms）と、そこへ点を足す間隔
    pub const SPEED_WINDOW_MS: u64 = 30_000;
    pub const SPEED_POINT_EVERY_MS: u64 = 100;
    /// 基準を決めるまでに見る長さ（13.1 の1「開いて約2秒」）
    pub const REFERENCE_PICK_AFTER_MS: u64 = 2000;
    /// 揺れの差がこれ未満なら、枠の番号が小さいほうを基準に（13.1 の1）
    pub const REFERENCE_TIE_MS: f64 = 0.2;
    /// 基準の揺れがこれを超え続けたら替える（13.1 の1。暫定 2ms）
    pub const REFERENCE_JITTER_MAX_MS: f64 = 2.0;
    /// 「超え続けた」とみなす長さ（ms）
    pub const REFERENCE_JITTER_HOLD_MS: u64 = 5000;
    /// cpal の `playback` から GetStreamLatency（L）を引くか（13.1 の3。暫定は「引く」。作者の実機の機器では L が 0）
    pub const SUBTRACT_STREAM_LATENCY: bool = true;
    /// 音声スレッドがこれ以上空いたら（スリープ明けなど）、時計を止めて付け直す（13.1 の1）
    pub const STALL_RESET_MS: u64 = 1000;
    /// 自前の QPC と `stream.now()` の差がこれ以上なら、同期を切って知らせる（13.1 の2）
    pub const QPC_STREAM_TOLERANCE_MS: f64 = 1.0;
    /// 遅らせ量を変えてから反映するまで（つまみを止めて約150ms。13.1 の5）
    pub const DELAY_APPLY_AFTER_MS: u64 = 150;
    /// PI 制御の係数。位置の項（不感帯を引いたずれ ms）に掛けて、倍率の相対の変化にする。
    /// 比例：5ms のずれで上限の 0.1%（時定数 約5秒）。積分：比例の 1/10 の強さ
    pub const KP_PER_MS: f64 = 2.0e-4;
    pub const KI_PER_MS_S: f64 = 2.0e-5;
    /// つなぎ直しの間隔（13.5 の12）：知らせの直後に試し、だめなら 0.5・1・2 秒あけて3回、
    /// そのあとデバイスが一覧にある間は 5 秒おき（暫定）
    pub const RETRY_STEPS_MS: [u64; 3] = [500, 1000, 2000];
    pub const RETRY_EVERY_MS: u64 = 5000;
    /// 開く役が実際に開き始めてから、これだけ待っても結果が来なければ「開けません（その他）」と出す（頼みは取り消さず、遅れて届いた結果も採る。検査の指摘から。暫定）
    pub const OPEN_TIMEOUT_MS: u64 = 10_000;
    /// デバイスの変化の知らせをまとめる間（13.5 の12）
    pub const DEVICE_NOTICE_DEBOUNCE_MS: u64 = 250;
    /// メーターを画面へ送る間隔（約 30 回／秒。2.7）
    pub const METER_INTERVAL_MS: u64 = 33;
}

const NS_PER_MS: f64 = 1_000_000.0;

/// QPC の値を ns にする。cpal（`stream.rs` の `now`）と同じく、先に 100ns 単位へ丸める
pub fn qpc_to_ns(counter: i64, freq: i64) -> u64 {
    if counter <= 0 || freq <= 0 {
        return 0;
    }
    let units_100ns = counter as u128 * 10_000_000 / freq as u128;
    (units_100ns * 100).min(u64::MAX as u128) as u64
}

/// 今の QPC（ns）
#[cfg(windows)]
pub fn qpc_now_ns() -> u64 {
    use std::sync::OnceLock;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: 書き込み先は手元の i64
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f
    });
    let mut c = 0i64;
    // SAFETY: 書き込み先は手元の i64
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
    }
    qpc_to_ns(c, freq)
}

#[cfg(not(windows))]
pub fn qpc_now_ns() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
}

pub fn ms_to_ns(ms: u64) -> u64 {
    ms.saturating_mul(1_000_000)
}

/// 直線 y = intercept + slope · x
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub slope: f64,
    pub intercept: f64,
}

impl Line {
    pub fn at(&self, x: f64) -> f64 {
        self.intercept + self.slope * x
    }
    pub fn x_for(&self, y: f64) -> f64 {
        (y - self.intercept) / self.slope
    }
}

/// 最小二乗で直線を当てる（平均を引いてから計算する）。2点未満・x が全部同じなら None
pub fn fit_line<I>(pts: I) -> Option<Line>
where
    I: Iterator<Item = (f64, f64)> + Clone,
{
    let (mut n, mut sx, mut sy) = (0f64, 0f64, 0f64);
    for (x, y) in pts.clone() {
        n += 1.0;
        sx += x;
        sy += y;
    }
    if n < 2.0 {
        return None;
    }
    let (mx, my) = (sx / n, sy / n);
    let (mut sxx, mut sxy) = (0f64, 0f64);
    for (x, y) in pts {
        let dx = x - mx;
        sxx += dx * dx;
        sxy += dx * (y - my);
    }
    if sxx <= 0.0 || !sxx.is_finite() || !sxy.is_finite() {
        return None;
    }
    let slope = sxy / sxx;
    if slope.is_nan() || slope <= 0.0 {
        return None;
    }
    Some(Line { slope, intercept: my - slope * mx })
}

/// 当てはめの残り（y − 直線）の標準偏差（y の単位）
pub fn residual_std<I>(pts: I, line: &Line) -> f64
where
    I: Iterator<Item = (f64, f64)>,
{
    let (mut n, mut s, mut ss) = (0usize, 0f64, 0f64);
    for (x, y) in pts {
        let r = y - line.at(x);
        n += 1;
        s += r;
        ss += r * r;
    }
    if n == 0 {
        return 0.0;
    }
    let mean = s / n as f64;
    (ss / n as f64 - mean * mean).max(0.0).sqrt()
}

/// 直近の点だけを持つ当てはめの窓（x：出力のフレーム、y：鳴る時刻 ns の相対、t：記録した時刻 ns）。
/// 音声スレッド（コールバックではない）で使う
#[derive(Debug, Clone)]
pub struct FitWindow {
    pts: VecDeque<(f64, f64, u64)>,
    window_ns: u64,
}

impl FitWindow {
    pub fn new(window_ms: u64) -> Self {
        Self { pts: VecDeque::new(), window_ns: ms_to_ns(window_ms) }
    }
    pub fn push(&mut self, x: f64, y: f64, t_ns: u64) {
        self.pts.push_back((x, y, t_ns));
        while let Some(&(_, _, t0)) = self.pts.front() {
            if t_ns.saturating_sub(t0) > self.window_ns && self.pts.len() > 2 {
                self.pts.pop_front();
            } else {
                break;
            }
        }
    }
    pub fn len(&self) -> usize {
        self.pts.len()
    }
    pub fn is_empty(&self) -> bool {
        self.pts.is_empty()
    }
    pub fn clear(&mut self) {
        self.pts.clear();
    }
    /// 全部の点の y を `dy` だけずらす（時刻の線が跳んだとき。傾きは変わらない）
    pub fn shift_y(&mut self, dy: f64) {
        for p in self.pts.iter_mut() {
            p.1 += dy;
        }
    }
    pub fn fit(&self) -> Option<Line> {
        fit_line(self.pts.iter().map(|&(x, y, _)| (x, y)))
    }
    /// 当てはめの残りの揺れ（ms）
    pub fn jitter_ms(&self) -> Option<f64> {
        let line = self.fit()?;
        Some(residual_std(self.pts.iter().map(|&(x, y, _)| (x, y)), &line) / NS_PER_MS)
    }
    pub fn last_t(&self) -> Option<u64> {
        self.pts.back().map(|p| p.2)
    }
}

/// 知らせの跳びを1つ扱ったときの記録（ログ用。開発台帳の B15）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JumpNote {
    /// 知らせ（cpal の playback）が跳んだ量（ms。＋は遅い側へ）
    pub told_ms: f64,
    /// そのうち、受け渡しの深さも同じだけ動いたので「知らせだけが動いた」とみなし、当てはめをずらさなかった分（ms）
    pub report_ms: f64,
    /// 比べた深さの動き（ms）。窓に記録がそろわず比べられなければ None
    pub pipe_ms: Option<f64>,
    /// 跳ぶ前の窓と跳んだあとの記録の、深さの揺れの大きいほう（ms）。`tuning::TIMING_PIPE_SPREAD_MAX_MS` を超えたら分けていない
    pub spread_ms: Option<f64>,
}

/// 跳ぶ前と後の受け渡しの深さの比べ（ns）
#[derive(Debug, Clone, Copy)]
struct PipeStep {
    /// 中央値の動き
    d: f64,
    /// 揺れ（中央値からの離れの中央値 × 1.4826）
    pre_spread: f64,
    post_spread: f64,
    /// 跳んだあとの記録のうち、`d` と同じ側へ `TIMING_JUMP_MS` を超えて外れたものの割合
    agree: f64,
    /// 跳ぶ前の窓が1つの水準にそろい、段差が跳びより先に始まっていない
    settled: bool,
}

/// 揺れ（中央値からの離れの中央値 × 1.4826。正規分布なら標準偏差と同じ大きさ）
fn spread(v: &[f64]) -> f64 {
    let m = median(v.to_vec());
    1.4826 * median(v.iter().map(|x| (x - m).abs()).collect())
}

impl JumpNote {
    /// 音の跳びとして当てはめをずらした分（ms）
    pub fn sound_ms(&self) -> f64 {
        self.told_ms - self.report_ms
    }
}

/// 出力1本の「フレーム → 鳴る時刻」の見積もり。コールバックの記録（そのコールバックの最初のフレームの番号と、
/// それが鳴る時刻）から作る。開いて `SKIP_AFTER_OPEN_MS` までと、頭打ち（cpal が前に戻さないよう止めた回）は使わない
#[derive(Debug, Clone)]
pub struct StreamTiming {
    nominal_rate: u32,
    /// 最初のコールバックの callback / playback（ns）と L
    first_cb: Option<u64>,
    origin_ns: u64,
    latency_ns: u64,
    prev_pb: Option<u64>,
    fit: FitWindow,
    speed: FitWindow,
    last_speed_point: Option<u64>,
    /// 頭打ちの回数（記録のため）
    pub stalls: u64,
    /// 跳びかもしれないので、まだ当てはめに入れていない記録（x, y, 記録した時刻, 直線からの外れ ns）
    pending: Vec<(f64, f64, u64, f64)>,
    /// 預かり始めた記録の時刻。直前の記録が頭打ちで捨てられていたら（知らせが前へ跳んだ1回目）、その時刻から数える
    /// （その記録の深さはもう跳んだあとの水準なので、跳ぶ前の窓に入れない。検査2回目の指摘 A の直しで足した）
    pending_t0: u64,
    /// ひとつ前の記録が頭打ちで捨てられたなら、その時刻（と、いま足している記録から見たそれ）
    stalled_prev: Option<u64>,
    stall_hint: Option<u64>,
    /// 時刻の線の跳びとして扱った回数と、最後の跳び（ms。＋は遅い側へ）。知らせだけが動いたとみなした分も入る
    pub jumps: u64,
    pub last_jump_ms: Option<f64>,
    /// まだログに出していない跳び
    unlogged_jump: Option<JumpNote>,
    /// ひとつ前の記録（frames_before, callback, playback）。次の記録が来たら、書いた長さが分かるので深さを出す
    prev_rec: Option<(u64, u64, u64)>,
    /// 受け渡しの深さ（`tuning::TIMING_PIPE_WINDOW_MS`。ns。`report_bias` を引いたもの）と、そのコールバックの時刻
    pipe: VecDeque<(u64, f64)>,
    /// 「知らせだけが動いた」とみなして、知らせから引いている量（ns。開いてからの合計。`reset` でも消さない）
    report_bias: f64,
    /// 知らせは跳ばないのに深さだけが動いた（デバイスが輪を読む流れだけが動いた）回数。ログに出すだけで、当てはめは変えない
    pub depth_moves: u64,
    unlogged_depth: Option<f64>,
    depth_quiet_until: u64,
    /// これより前に始まった跳びは分けない（深さの段差を見たあと。検査2回目の指摘 A）
    depth_unsettled_until: u64,
}

impl StreamTiming {
    pub fn new(nominal_rate: u32) -> Self {
        Self {
            nominal_rate: nominal_rate.max(1),
            first_cb: None,
            origin_ns: 0,
            latency_ns: 0,
            prev_pb: None,
            fit: FitWindow::new(tuning::FIT_WINDOW_MS),
            speed: FitWindow::new(tuning::SPEED_WINDOW_MS),
            last_speed_point: None,
            stalls: 0,
            pending: Vec::new(),
            pending_t0: 0,
            stalled_prev: None,
            stall_hint: None,
            jumps: 0,
            last_jump_ms: None,
            unlogged_jump: None,
            prev_rec: None,
            pipe: VecDeque::new(),
            report_bias: 0.0,
            depth_moves: 0,
            unlogged_depth: None,
            depth_quiet_until: 0,
            depth_unsettled_until: 0,
        }
    }

    /// 跳びとして扱ったが、まだログに出していないものを取り出す
    pub fn take_jump(&mut self) -> Option<JumpNote> {
        self.unlogged_jump.take()
    }

    /// 知らせは跳ばないのに、受け渡しの深さだけが動いた（ms。＋はコールバックが遅い側へ動いた）。まだログに出していないもの
    pub fn take_depth_move(&mut self) -> Option<f64> {
        self.unlogged_depth.take()
    }

    /// 「知らせだけが動いた」とみなして知らせから引いている量（ms）
    pub fn report_bias_ms(&self) -> f64 {
        self.report_bias / NS_PER_MS
    }

    /// 受け渡しの深さ（`tuning::TIMING_PIPE_WINDOW_MS` の説明）。`t0` より前の窓と、`t0` から後の記録を比べる。
    /// どちらかに `TIMING_PIPE_MIN` 個そろわなければ None
    fn pipe_step(&self, t0: u64) -> Option<PipeStep> {
        let from = t0.saturating_sub(ms_to_ns(tuning::TIMING_PIPE_WINDOW_MS));
        let pre: Vec<f64> = self.pipe.iter().filter(|p| p.0 >= from && p.0 < t0).map(|p| p.1).collect();
        let post: Vec<f64> = self.pipe.iter().filter(|p| p.0 >= t0).map(|p| p.1).collect();
        if pre.len() < tuning::TIMING_PIPE_MIN || post.len() < tuning::TIMING_PIPE_MIN {
            return None;
        }
        let (m0, m1) = (median(pre.clone()), median(post.clone()));
        let d = m1 - m0;
        let tol = tuning::TIMING_JUMP_MS * NS_PER_MS;
        let beyond = post.iter().filter(|&&v| (v - m0).abs() > tol && (v - m0).signum() == d.signum()).count();
        // 跳ぶ前の窓が1つの水準にそろっているか（検査2回目の指摘 A）：9 割が中央値から `TIMING_JUMP_MS` の中にあり、
        // 跳ぶ直前の `TIMING_JUMP_HOLD_MS` に、跳んだあとの水準の記録が1つも無い（深さの段差が跳びより先に始まっていない）
        let near = pre.iter().filter(|&&v| (v - m0).abs() < tol).count();
        let tail_from = t0.saturating_sub(ms_to_ns(tuning::TIMING_JUMP_HOLD_MS));
        let early = self.pipe.iter().any(|p| p.0 >= tail_from && p.0 < t0 && (p.1 - m1).abs() < tol && (p.1 - m0).abs() >= tol);
        let settled = near * 10 >= pre.len() * 9 && !early;
        Some(PipeStep {
            d,
            pre_spread: spread(&pre),
            post_spread: spread(&post),
            agree: beyond as f64 / post.len() as f64,
            settled,
        })
    }

    /// ひとつ前の記録の受け渡しの深さを出して覚える（この記録の `frames_before` で、前のコールバックが書いた長さが分かる）
    fn note_pipe(&mut self, frames_before: u64) {
        let Some((fb, cb, pb)) = self.prev_rec else { return };
        let n = frames_before.wrapping_sub(fb);
        // 数え直し（開き直し）・1 秒を超える一度の書き込みは、深さとして使わない
        if frames_before <= fb || n > self.nominal_rate as u64 {
            return;
        }
        let q = n as f64 * 1e9 / self.nominal_rate as f64 + (pb as f64 - cb as f64) - self.report_bias;
        self.pipe.push_back((cb, q));
        let keep = ms_to_ns(tuning::TIMING_PIPE_WINDOW_MS + 1000);
        while self.pipe.front().is_some_and(|p| cb.saturating_sub(p.0) > keep) {
            self.pipe.pop_front();
        }
        self.watch_depth(cb);
    }

    /// 知らせは跳ばないのに深さだけが動いた（デバイスが輪を読む流れだけが動いた）ら、ログに出すために覚える。当てはめは変えない。
    /// 揺れの大きいデバイスで出続けないよう、跳ぶ前の窓の揺れ（中央値からの離れの中央値 × 1.4826）の4倍を超えたときだけ、
    /// 1回出したら `TIMING_PIPE_WINDOW_MS` は黙る
    fn watch_depth(&mut self, t: u64) {
        if !self.pending.is_empty() || self.fit.len() < tuning::TIMING_JUMP_MIN_POINTS {
            return;
        }
        let from = t.saturating_sub(ms_to_ns(tuning::TIMING_JUMP_HOLD_MS));
        let Some(step) = self.pipe_step(from) else { return };
        let d = step.d;
        // 跳んだあとの記録の 8 割が同じ側へ 3ms を超えて外れていること：深さが2つの値を行き来するデバイス（揺れの中央値が 0）で、
        // 中央値の入れ替わりを何度も出さないため（検査1回目の見た目の指摘）
        if d.abs() > tuning::TIMING_JUMP_MS * NS_PER_MS && d.abs() > 4.0 * step.pre_spread && step.agree >= 0.8 {
            // 段差を見ている間と、そのあと `TIMING_PIPE_WINDOW_MS` は、跳びを分けない（跳ぶ前の窓が段差の水準だけになり、
            // 静かな窓に見えてしまうため。検査2回目の指摘 A）
            self.depth_unsettled_until = t + ms_to_ns(tuning::TIMING_PIPE_WINDOW_MS);
            if t < self.depth_quiet_until {
                return;
            }
            self.depth_moves += 1;
            // 深さが減った（d が負）＝ デバイスが輪を読む流れが遅い側へ動いた（＋で返す）
            self.unlogged_depth = Some(-d / NS_PER_MS);
            self.depth_quiet_until = t + ms_to_ns(tuning::TIMING_PIPE_WINDOW_MS);
        }
    }

    /// コールバック1回ぶんの記録を足す
    pub fn add(&mut self, frames_before: u64, callback_ns: u64, playback_ns: u64) {
        self.note_pipe(frames_before);
        self.prev_rec = Some((frames_before, callback_ns, playback_ns));
        if self.first_cb.is_none() {
            self.first_cb = Some(callback_ns);
            self.latency_ns = playback_ns.saturating_sub(callback_ns);
            self.origin_ns = playback_ns;
        }
        let stalled = matches!(self.prev_pb, Some(p) if playback_ns <= p);
        self.prev_pb = Some(playback_ns);
        let stalled_before = self.stalled_prev.take();
        if stalled {
            self.stalls += 1;
            self.stalled_prev = Some(callback_ns);
            return;
        }
        // 預かり始めるなら、直前に捨てた頭打ちの記録の時刻から数える（`pending_t0`。`hold_as_jump` が使う）
        self.stall_hint = stalled_before;
        let first = self.first_cb.unwrap_or(callback_ns);
        if callback_ns < first + ms_to_ns(tuning::SKIP_AFTER_OPEN_MS) {
            return;
        }
        let y = playback_ns as f64 - self.origin_ns as f64 - self.report_bias;
        if self.hold_as_jump(frames_before as f64, y, callback_ns) {
            return;
        }
        self.push_point(frames_before as f64, y, callback_ns);
    }

    fn push_point(&mut self, x: f64, y: f64, t_ns: u64) {
        self.fit.push(x, y, t_ns);
        let due = self.last_speed_point.map_or(true, |t| t_ns.saturating_sub(t) >= ms_to_ns(tuning::SPEED_POINT_EVERY_MS));
        if due {
            self.speed.push(x, y, t_ns);
            self.last_speed_point = Some(t_ns);
        }
    }

    /// 預かっていた記録を、そのまま当てはめに入れる
    fn release_pending(&mut self) {
        for (x, y, t, _) in std::mem::take(&mut self.pending) {
            self.push_point(x, y, t);
        }
    }

    /// 時刻の線の跳び（`tuning::TIMING_JUMP_MS` の説明）。直線から大きく外れた記録は預かり、はじめの `TIMING_JUMP_CONFIRM` 回が
    /// そろい、そのあとも同じ側へ外れたまま `TIMING_JUMP_HOLD_MS` 続いたら、それまでの点を跳んだ分（預かった外れの中央値）だけずらしてから入れる。
    /// 外れが続かない（短い高原・1回だけの外れ）・そろわない・反対側へ外れたなら、預かった記録をそのまま入れる（今までと同じ。最小二乗がならす）。
    /// 預かったら true（この記録はまだ入れない）
    fn hold_as_jump(&mut self, x: f64, y: f64, t_ns: u64) -> bool {
        if self.fit.len() < tuning::TIMING_JUMP_MIN_POINTS {
            self.release_pending();
            return false;
        }
        let Some(line) = self.fit.fit() else {
            self.release_pending();
            return false;
        };
        let r = y - line.at(x);
        let small = r.abs() <= tuning::TIMING_JUMP_MS * NS_PER_MS
            || r.abs() <= 4.0 * self.fit.jitter_ms().unwrap_or(0.0) * NS_PER_MS;
        if small {
            self.release_pending();
            return false;
        }
        // 反対側への外れは同じ跳びではない。預かっていた分は入れ、この記録から預かり直す
        if self.pending.first().is_some_and(|p| p.3.signum() != r.signum()) {
            self.release_pending();
        }
        if self.pending.is_empty() {
            self.pending_t0 = self.stall_hint.unwrap_or(t_ns).min(t_ns);
        }
        self.pending.push((x, y, t_ns, r));
        let n = tuning::TIMING_JUMP_CONFIRM;
        if self.pending.len() < n {
            return true;
        }
        let head = &self.pending[..n];
        let head_mean = head.iter().map(|p| p.3).sum::<f64>() / n as f64;
        if !head.iter().all(|p| (p.3 - head_mean).abs() <= tuning::TIMING_JUMP_AGREE_MS * NS_PER_MS) {
            self.release_pending();
            return true;
        }
        if t_ns.saturating_sub(self.pending[0].2) < ms_to_ns(tuning::TIMING_JUMP_HOLD_MS) {
            return true;
        }
        let jump = median(self.pending.iter().map(|p| p.3).collect());
        // 受け渡しの深さと照らし合わせる（`tuning::TIMING_PIPE_WINDOW_MS`。開発台帳の B15。2026-12-10）。
        // 深さが揺れるときは分けない（`tuning::TIMING_PIPE_SPREAD_MAX_MS`）
        let t0 = self.pending_t0;
        let step = self.pipe_step(t0);
        let tol = tuning::TIMING_JUMP_MS * NS_PER_MS;
        // 深さの段差の直後・跳ぶ前の窓に水準の変わり目があるときも分けない（検査2回目の指摘 A）
        let unsettled = t0 < self.depth_unsettled_until;
        let calm = |s: &PipeStep| {
            s.pre_spread.max(s.post_spread) <= tuning::TIMING_PIPE_SPREAD_MAX_MS * NS_PER_MS && s.settled && !unsettled
        };
        // 知らせが、引いている量と同じだけ逆へ跳んだ（知らせが戻った）なら、深さの揺れによらず引く量を戻す。
        // 外れたときは分けて、戻ったときは揺れで分けられない、という片側だけの扱いで引く量が残らないように（検査1回目の指摘 3）
        let undo = self.report_bias != 0.0 && (jump + self.report_bias).abs() < tol;
        let mut report = match step.as_ref().filter(|s| calm(s)).map(|s| s.d) {
            _ if undo => -self.report_bias,
            Some(d) if d.abs() < tol => 0.0,
            Some(d) if (jump - d).abs() < tol => jump,
            Some(d) => d,
            None => 0.0,
        };
        // 知らせから引く量は、`TIMING_JUMP_MS` より小さくなったら 0 に戻し、上限で止める（超えた分・戻した分は音の跳びに回す）
        let mut bias = self.report_bias + report;
        if bias.abs() < tol {
            bias = 0.0;
        }
        bias = bias.clamp(-tuning::TIMING_REPORT_BIAS_MAX_MS * NS_PER_MS, tuning::TIMING_REPORT_BIAS_MAX_MS * NS_PER_MS);
        report = bias - self.report_bias;
        let sound = jump - report;
        if sound != 0.0 {
            self.fit.shift_y(sound);
            self.speed.shift_y(sound);
        }
        if report != 0.0 {
            self.report_bias += report;
            for p in self.pending.iter_mut() {
                p.1 -= report;
            }
            for p in self.pipe.iter_mut().filter(|p| p.0 >= t0) {
                p.1 -= report;
            }
        }
        self.jumps += 1;
        self.last_jump_ms = Some(jump / NS_PER_MS);
        self.unlogged_jump =
            Some(JumpNote {
                told_ms: jump / NS_PER_MS,
                report_ms: report / NS_PER_MS,
                pipe_ms: step.as_ref().map(|s| s.d / NS_PER_MS),
                spread_ms: step.as_ref().map(|s| s.pre_spread.max(s.post_spread) / NS_PER_MS),
            });
        self.release_pending();
        true
    }

    /// 門を開けるだけの記録があるか（開いて約200ms＋数回）
    pub fn ready(&self) -> bool {
        self.fit.len() >= 4 && self.fit.fit().is_some()
    }

    /// 当てはめの記録が続いている長さ（ms）
    pub fn observed_ms(&self) -> u64 {
        match (self.first_cb, self.fit.last_t()) {
            (Some(a), Some(b)) => b.saturating_sub(a) / 1_000_000,
            _ => 0,
        }
    }

    pub fn jitter_ms(&self) -> Option<f64> {
        self.fit.jitter_ms()
    }

    /// L を引くかどうかを入れた「鳴る時刻」の補正（ns）
    fn latency_offset(&self) -> f64 {
        if tuning::SUBTRACT_STREAM_LATENCY {
            self.latency_ns as f64
        } else {
            0.0
        }
    }

    /// フレーム `k` が鳴る時刻（QPC ns）
    pub fn time_of_frame(&self, k: f64) -> Option<f64> {
        let line = self.fit.fit()?;
        Some(line.at(k) + self.origin_ns as f64 - self.latency_offset())
    }

    /// 時刻 `t_ns` に鳴るフレーム（小数）
    pub fn frame_at(&self, t_ns: f64) -> Option<f64> {
        let line = self.fit.fit()?;
        Some(line.x_for(t_ns - self.origin_ns as f64 + self.latency_offset()))
    }

    /// 位置の当てはめの傾き（1フレームの ns）。遅れを測る機能の記録用（v3.8.0。名目との差で、狙いの見積もりの確かさを見る）
    pub fn fit_slope(&self) -> Option<f64> {
        self.fit.fit().map(|l| l.slope)
    }

    /// 1フレームが鳴るのにかかる ns。長い当てはめがあればそれ、無ければ位置の当てはめ、それも無ければ名目
    pub fn ns_per_frame(&self) -> f64 {
        let nominal = 1e9 / self.nominal_rate as f64;
        let pick = |l: Option<Line>| l.map(|l| l.slope).filter(|s| (*s / nominal - 1.0).abs() < 0.01);
        if self.speed.len() >= 10 {
            if let Some(s) = pick(self.speed.fit()) {
                return s;
            }
        }
        pick(self.fit.fit()).unwrap_or(nominal)
    }

    /// いちばん新しい記録の「鳴る時刻」が、長い当てはめ（約30秒）の直線からどれだけ外れているか（ms。＋は直線より遅い）。
    /// 知らせ（cpal の `playback`）が跳んだのに、跳びとして扱えなかった（`hold_as_jump` の条件にそろわなかった）とき、
    /// その分がここに出る（長い当てはめは数秒では動かないため）。入り直しのログに出す（開発台帳の B15 の診断）
    pub fn drift_ms(&self) -> Option<f64> {
        let line = self.speed.fit()?;
        let &(x, y, _) = self.fit.pts.back()?;
        Some((y - line.at(x)) / NS_PER_MS)
    }

    /// 時刻の飛び（スリープ明けなど）のあとに、当てはめをやり直す。
    /// 「知らせだけが動いた」分（`report_bias`）も消す（検査1回目の指摘 4。2026-12-10）：やり直しのあとは深さの記録も消えるので、
    /// 知らせのずれがまだ残っているかを確かめられない。残すと、知らせが戻っていたときに引く量の分だけずれたまま門を開ける。
    /// 消せば前（2026-12-07 の作り）と同じ扱いになり、前より悪くはならない（知らせのずれが残っていれば、前と同じくその分ずれる）
    pub fn reset(&mut self) {
        self.report_bias = 0.0;
        self.first_cb = None;
        self.prev_pb = None;
        self.fit.clear();
        self.speed.clear();
        self.last_speed_point = None;
        self.pending.clear();
        self.prev_rec = None;
        self.pipe.clear();
        self.depth_quiet_until = 0;
        self.depth_unsettled_until = 0;
        self.stalled_prev = None;
        self.stall_hint = None;
    }
}

/// テストだけ（機能 `test-support`。配る版には入らない）：音声スレッドが取り込んだコールバックの時刻の記録を、そのまま外へ写す口
/// （開発台帳の B15。`plugin_vst3` の `depth_record_in_silence_on_two_outputs` が、実機の受け渡しの深さを記録するのに使う）。
/// `install` するまでは何もしない。写すのは音声スレッド（`Lane::poll`）で、コールバックの中ではない
#[cfg(feature = "test-support")]
pub mod tap {
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::Mutex;

    /// コールバック1回ぶんの記録と、どの出力のものか
    #[derive(Debug, Clone)]
    pub struct TapRecord {
        /// 出力のストリームの通し番号（開き直したら変わる）と、デバイスの名前・レート
        pub serial: u64,
        pub name: String,
        pub rate: u32,
        pub frames_before: u64,
        pub callback_ns: u64,
        pub playback_ns: u64,
    }

    static TAP: Mutex<Option<Sender<TapRecord>>> = Mutex::new(None);

    /// 写し始める（前の口は捨てる）
    pub fn install() -> Receiver<TapRecord> {
        let (tx, rx) = channel();
        if let Ok(mut g) = TAP.lock() {
            *g = Some(tx);
        }
        rx
    }

    /// 写すのをやめる
    pub fn remove() {
        if let Ok(mut g) = TAP.lock() {
            *g = None;
        }
    }

    pub(crate) fn sender() -> Option<Sender<TapRecord>> {
        TAP.lock().ok().and_then(|g| g.clone())
    }
}

/// 中央値（空なら 0。偶数個なら真ん中の上の側）
fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// 仮想の再生時計（13.1 の1）。出力が無くても進む。位置は曲の側の輪のフレーム（小数）。
/// 止めている間・開始時刻より前は、その位置のまま
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    anchor_ns: u64,
    anchor_pos: f64,
    /// 曲のフレーム / ns
    speed: f64,
    running: bool,
}

impl Clock {
    pub fn new(rate: u32, pos: f64) -> Self {
        Self { anchor_ns: 0, anchor_pos: pos, speed: Self::nominal_speed(rate), running: false }
    }
    pub fn nominal_speed(rate: u32) -> f64 {
        rate.max(1) as f64 / 1e9
    }
    pub fn running(&self) -> bool {
        self.running
    }
    /// 走っていれば、開始時刻（開始を過ぎたあとは、最後に位置を寄せた時刻。どちらも門の時刻を決めるときだけ使う）
    pub fn start_ns(&self) -> Option<u64> {
        self.running.then_some(self.anchor_ns)
    }
    /// 走っていて、開始時刻を過ぎた
    pub fn started(&self, now_ns: u64) -> bool {
        self.running && now_ns >= self.anchor_ns
    }
    pub fn speed(&self) -> f64 {
        self.speed
    }
    /// 時刻 `t_ns` の位置
    pub fn pos_at(&self, t_ns: f64) -> f64 {
        if !self.running || t_ns <= self.anchor_ns as f64 {
            self.anchor_pos
        } else {
            self.anchor_pos + (t_ns - self.anchor_ns as f64) * self.speed
        }
    }
    /// `t_ns` から `pos` で進め始める（それより前は `pos` のまま）
    pub fn start_at(&mut self, t_ns: u64, pos: f64) {
        self.anchor_ns = t_ns;
        self.anchor_pos = pos;
        self.running = true;
    }
    /// 止める（位置は `now` のまま）
    pub fn stop(&mut self, now_ns: u64) {
        self.anchor_pos = self.pos_at(now_ns as f64);
        self.anchor_ns = now_ns;
        self.running = false;
    }
    /// 止めたまま位置を変える（シーク・曲を開く）
    pub fn set_stopped(&mut self, pos: f64) {
        self.anchor_pos = pos;
        self.running = false;
    }
    /// 速さを替えて、今の位置から続ける（位置は跳ばない）
    pub fn set_speed(&mut self, now_ns: u64, speed: f64) {
        if speed.is_nan() || speed <= 0.0 || !speed.is_finite() {
            return;
        }
        if self.running && now_ns as f64 >= self.anchor_ns as f64 {
            self.anchor_pos = self.pos_at(now_ns as f64);
            self.anchor_ns = now_ns;
        }
        self.speed = speed;
    }
    /// 基準の出力に合わせる：`now` の位置を `pos`、速さを `speed` にする（走っている間・開始時刻を過ぎたときだけ）
    pub fn follow(&mut self, now_ns: u64, pos: f64, speed: f64) {
        if !self.running || now_ns < self.anchor_ns || !pos.is_finite() || speed.is_nan() || speed <= 0.0 {
            return;
        }
        self.anchor_ns = now_ns;
        self.anchor_pos = pos;
        self.speed = speed;
    }
}

/// 不感帯：|e| が帯の中なら 0、外なら帯の分を引いた値
pub fn deadband(e: f64, band: f64) -> f64 {
    if !e.is_finite() || e.abs() <= band {
        0.0
    } else {
        e - band * e.signum()
    }
}

/// 位置の項の PI 制御（13.1 の4）。戻り値は倍率（出力 / 入力）に掛ける相対の補正。
/// 正のずれ（先へ行きすぎ）なら正の補正（出力を増やして曲の進みを遅くする）
#[derive(Debug, Clone, Default)]
pub struct Pi {
    integral: f64,
}

impl Pi {
    pub fn reset(&mut self) {
        self.integral = 0.0;
    }
    pub fn update(&mut self, error_ms: f64, dt_s: f64) -> f64 {
        let cap = tuning::MAX_RATIO_REL - 1.0;
        let e = deadband(error_ms, tuning::DEADBAND_MS);
        if e != 0.0 && dt_s.is_finite() && dt_s > 0.0 {
            self.integral += e * dt_s.min(1.0);
            // 積分だけで上限を超えないように抑える（巻き上がり防止）
            let lim = cap / tuning::KI_PER_MS_S;
            self.integral = self.integral.clamp(-lim, lim);
        }
        (tuning::KP_PER_MS * e + tuning::KI_PER_MS_S * self.integral).clamp(-cap, cap)
    }
}

/// 倍率（出力フレーム / 入力フレーム）を、名目に対して上限の中へ収める
pub fn clamp_ratio(ratio: f64, nominal: f64) -> f64 {
    if !ratio.is_finite() || ratio <= 0.0 {
        return nominal;
    }
    ratio.clamp(nominal / tuning::MAX_RATIO_REL, nominal * tuning::MAX_RATIO_REL)
}

/// 追う側の出力の倍率を決める。
/// - 速さの項：時計の速さ（曲のフレーム / ns）× その出力の 1フレームの ns ＝ 1出力フレームで進むべき曲のフレーム
/// - 位置の項：`adj`（PI 制御の出力）
pub fn follower_ratio(clock_speed: f64, out_ns_per_frame: f64, adj: f64, nominal: f64) -> f64 {
    let in_per_out = clock_speed * out_ns_per_frame;
    let ff = if in_per_out > 0.0 && in_per_out.is_finite() { 1.0 / in_per_out } else { nominal };
    clamp_ratio(ff * (1.0 + adj), nominal)
}

/// 開始時刻の門（13.1 の6）。出力のフレーム `k_start` から、曲の位置 `song_start` を鳴らす
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gate {
    pub k_start: u64,
    pub t_start_ns: f64,
    pub song_start: f64,
}

/// `now` から `GATE_LEAD_MS` 先に門を開く。時計の開始がそれより後なら（強いリセットの門で鳴り始めを遅らせた。プラグインの仕様 3.7）、
/// 時計の開始に開く（どの出力も同じ時刻から鳴る）。フレームは切り上げ（狙った時刻より前には鳴らさない）。
/// `delay_frames` はその出力の遅らせ量（曲のフレーム）
pub fn plan_gate(timing: &StreamTiming, clock: &Clock, now_ns: u64, delay_frames: f64) -> Option<Gate> {
    let t_target = (now_ns + ms_to_ns(tuning::GATE_LEAD_MS)).max(clock.start_ns().unwrap_or(0)) as f64;
    let k = timing.frame_at(t_target)?.ceil();
    if !k.is_finite() || k < 0.0 {
        return None;
    }
    let t_k = timing.time_of_frame(k)?;
    Some(Gate { k_start: k as u64, t_start_ns: t_k, song_start: clock.pos_at(t_k) - delay_frames })
}

/// 強いリセットの門（プラグインの仕様 3.7）で、再生開始・シークの鳴り始めを「今＋`GATE_LEAD_MS`」より遅らせる量（ms）。
/// `reach_ms` は、その出力で「次のコールバックが読み始めるフレーム＋その長さ」が、今鳴っているフレームより最大で何 ms 先か
/// （デバイスの先読み＋コールバック2回ぶん。`Lane::note_reach` が測る）。門を開けてから待つのをやめるまでの最悪の長さ
/// `GATE_LEAD_MS − reach − RESTART_WAIT_MARGIN_MS` が `RESTART_WAIT_BUDGET_MS` に届くだけ遅らせる。上限は `RESTART_GATE_EXTRA_MAX_MS`
pub fn restart_gate_extra_ms(reach_ms: f64) -> u64 {
    if !reach_ms.is_finite() || reach_ms <= 0.0 {
        return 0;
    }
    let need = (tuning::RESTART_WAIT_BUDGET_MS + tuning::RESTART_WAIT_MARGIN_MS) as f64 + reach_ms - tuning::GATE_LEAD_MS as f64;
    if need <= 0.0 {
        0
    } else {
        (need.ceil() as u64).min(tuning::RESTART_GATE_EXTRA_MAX_MS)
    }
}

/// 基準の選び方（13.1 の1）：揺れがいちばん小さいもの。差が `REFERENCE_TIE_MS` 未満なら枠の番号が小さいほう。
/// `cands` は（枠の番号, 揺れ ms）
pub fn pick_reference(cands: &[(usize, f64)]) -> Option<usize> {
    let min = cands.iter().map(|c| c.1).filter(|j| j.is_finite()).fold(f64::INFINITY, f64::min);
    if !min.is_finite() {
        return cands.iter().map(|c| c.0).min();
    }
    cands
        .iter()
        .filter(|c| c.1.is_finite() && c.1 - min < tuning::REFERENCE_TIE_MS)
        .map(|c| c.0)
        .min()
}

/// つなぎ直しの次の試しまでの間（ms）。`attempt` は失敗した回数（0 から）。
/// デバイスが一覧に無い間は試さない（知らせを待つ）
pub fn retry_delay_ms(attempt: u32, in_list: bool) -> Option<u64> {
    if !in_list {
        return None;
    }
    Some(tuning::RETRY_STEPS_MS.get(attempt as usize).copied().unwrap_or(tuning::RETRY_EVERY_MS))
}

/// 曲の終わり（13.1 の1・13.2）：デコードを読み切り、時計が「曲の長さ＋オンの出力の遅らせ量の最大」に届いた
pub fn track_ended(eof: bool, end_frame: i64, clock_pos: f64, max_delay_frames: f64) -> bool {
    eof && clock_pos >= end_frame as f64 + max_delay_frames.max(0.0)
}

/// 遅らせ量（ms）を曲のフレームに
pub fn delay_frames(delay_ms: u32, song_rate: u32) -> f64 {
    delay_ms.min(tuning::DELAY_MAX_MS) as f64 * song_rate as f64 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// 名目より ppm だけ速い（＋）・遅い（−）出力の記録を作る。1回のコールバックは 480 フレーム
    fn feed(t: &mut StreamTiming, start_ns: u64, ppm: f64, count: u64, jitter: impl Fn(u64) -> i64) {
        let ns_per_frame = 1e9 / (RATE as f64 * (1.0 + ppm * 1e-6));
        for i in 0..count {
            let frames = i * 480;
            let pb = start_ns as f64 + frames as f64 * ns_per_frame + jitter(i) as f64;
            t.add(frames, pb as u64, pb as u64);
        }
    }

    /// 時計の当てはめ：開いて 200ms は捨て、残りの直線から「フレーム → 時刻」と「時刻 → フレーム」が往復で一致する。
    /// 速さ（1フレームの ns）は名目に対する ppm の差を表す
    #[test]
    fn timing_fit_round_trips_and_skips_the_first_200ms() {
        let mut t = StreamTiming::new(RATE);
        assert!(!t.ready());
        // 最初の 200ms（20 回）は当てはめに入らない
        feed(&mut t, 1_000_000_000, 0.0, 20, |_| 0);
        assert!(!t.ready());
        let mut t = StreamTiming::new(RATE);
        feed(&mut t, 1_000_000_000, 20.0, 400, |_| 0);
        assert!(t.ready());
        let k = 100_000.0;
        let at = t.time_of_frame(k).unwrap();
        assert!((t.frame_at(at).unwrap() - k).abs() < 1e-3);
        let ns = t.ns_per_frame();
        let ppm = (1e9 / (ns * RATE as f64) - 1.0) * 1e6;
        assert!((ppm - 20.0).abs() < 0.5, "ppm {ppm}");
        assert!(t.observed_ms() >= 3000);
    }

    /// 頭打ち（playback が前の回より進んでいない）は当てはめから外し、数える
    #[test]
    fn timing_ignores_stalled_callbacks() {
        let mut t = StreamTiming::new(RATE);
        feed(&mut t, 0, 0.0, 100, |_| 0);
        let before = t.fit.len();
        // 同じ playback をもう一度（頭打ち）
        t.add(100 * 480, 990_000_000, 990_000_000);
        assert_eq!(t.stalls, 1);
        assert_eq!(t.fit.len(), before);
    }

    /// 揺れ（当てはめの残りの標準偏差）を ms で出す
    #[test]
    fn timing_jitter_is_reported_in_ms() {
        let mut t = StreamTiming::new(RATE);
        // ±0.5ms を交互に
        feed(&mut t, 0, 0.0, 300, |i| if i % 2 == 0 { 500_000 } else { -500_000 });
        let j = t.jitter_ms().unwrap();
        assert!((j - 0.5).abs() < 0.05, "jitter {j}");
    }

    /// 知らせの跳び（開発台帳の B15）：同じだけ外れた記録が `TIMING_JUMP_HOLD_MS` 続いたら、それまでの点を跳んだ分ずらして入れる。
    /// 跳んだと決めたあとは新しい線で答え、速さ（30 秒の当てはめの傾き）は変わらない。遅い側（＋8ms）も早い側（−13ms。
    /// 頭打ちで1回は捨てる）も同じ。前は、跳んだあとの 3 秒は線が行き過ぎ、30 秒は傾きが偏っていた
    #[test]
    fn a_consistent_timing_jump_shifts_the_fit_instead_of_bending_it() {
        for jump_ms in [8.0, -13.0] {
            let mut t = StreamTiming::new(RATE);
            feed(&mut t, 1_000_000_000, 0.0, 1000, |_| 0);
            let ns_before = t.ns_per_frame();
            let jump = (jump_ms * 1e6) as i64;
            // 続きのコールバック（フレーム 1000×480 から。10ms おき）を、跳んだ時刻で
            for i in 1000..1015u64 {
                let pb = (1_000_000_000.0 + (i * 480) as f64 * 1e9 / RATE as f64) as i64 + jump;
                t.add(i * 480, pb as u64, pb as u64);
            }
            assert_eq!(t.jumps, 1, "{jump_ms}");
            assert!((t.last_jump_ms.unwrap() - jump_ms).abs() < 0.01, "{jump_ms}: {:?}", t.last_jump_ms);
            assert!(t.take_jump().is_some() && t.take_jump().is_none());
            // フレーム 1015×480 は、跳んだ線の上で鳴る
            let k = 1015.0 * 480.0;
            let want = 1_000_000_000.0 + k * 1e9 / RATE as f64 + jump_ms * 1e6;
            assert!((t.time_of_frame(k).unwrap() - want).abs() < 1_000.0, "{jump_ms}: {} ns off", t.time_of_frame(k).unwrap() - want);
            assert!((t.ns_per_frame() / ns_before - 1.0).abs() < 1e-6, "{jump_ms}: the speed was bent");
            assert!(t.drift_ms().unwrap().abs() < 0.01, "{jump_ms}");
        }
    }

    /// 1回だけの外れ（揺れ）・そろわない外れは跳びとして扱わない（今までどおり当てはめに入れる）。
    /// 揺れの大きい出力では、揺れの4倍までは外れとみなさない
    #[test]
    fn spikes_and_scattered_outliers_are_not_jumps() {
        // 1回だけ 6ms。そのあと 6ms・-6ms・6ms（同じ向きにそろわない）
        let mut t = StreamTiming::new(RATE);
        feed(&mut t, 0, 0.0, 600, |i| match i {
            250 => 6_000_000,
            400 => 6_000_000,
            401 => -6_000_000,
            402 => 6_000_000,
            _ => 0,
        });
        assert_eq!(t.jumps, 0);
        // 3ms・7ms・5ms（同じ向きだが 1ms の中にそろわない）
        let mut t = StreamTiming::new(RATE);
        feed(&mut t, 0, 0.0, 600, |i| match i {
            400 => 3_500_000,
            401 => 7_000_000,
            402 => 5_000_000,
            _ => 0,
        });
        assert_eq!(t.jumps, 0);
        // 揺れ ±1.5ms の出力：4ms の外れが3回続いても、揺れの4倍（6ms）の中なので跳びではない
        let mut t = StreamTiming::new(RATE);
        feed(&mut t, 0, 0.0, 600, |i| if (400..403).contains(&i) { 4_000_000 } else if i % 2 == 0 { 1_500_000 } else { -1_500_000 });
        assert_eq!(t.jumps, 0);
        assert!(t.fit.len() > 250, "the outliers must still be fitted");
    }

    /// 知らせだけが同じだけ外れてすぐ戻る短い高原（検査 B-1）は跳びではない：`TIMING_JUMP_HOLD_MS`（100ms）より短ければ、
    /// そろっていてもずらさず、今までどおり最小二乗がならす（戻った直後の線の外れは高原の 2 割まで。+5ms が 8 回で約 0.5ms）。
    /// 3 回でずらしていたときは、+5ms が 3 回で戻る高原で線を 5ms ずらし、戻ってからさらに 3 回、5ms 外れたままだった
    /// （戻った直後の外れが高原と同じ大きさ。25ms の高原なら入り直しの 20ms を超える）
    #[test]
    fn a_short_plateau_of_timing_reports_is_not_a_jump() {
        for (ms, n) in [(5.0f64, 3u64), (5.0, 5), (5.0, 8), (3.5, 8), (-5.0, 8), (25.0, 5)] {
            let mut t = StreamTiming::new(RATE);
            let bump = (ms * 1e6) as i64;
            // 戻った1回目まで入れて、すぐ次のフレームを見る（ならした外れがいちばん残っているところ）
            feed(&mut t, 1_000_000_000, 0.0, 601 + n, |i| if (600..600 + n).contains(&i) { bump } else { 0 });
            assert_eq!(t.jumps, 0, "{ms} ms x{n}");
            let k = (601 + n) as f64 * 480.0;
            let want = 1_000_000_000.0 + k * 1e9 / RATE as f64;
            let off = (t.time_of_frame(k).unwrap() - want) / 1e6;
            assert!(off.abs() < 0.2 * ms.abs(), "{ms} ms x{n}: {off:+.2} ms off");
        }
        // 長く続けば（150ms）跳びとして扱い、戻ったらもう一度（逆向きに）扱う
        let mut t = StreamTiming::new(RATE);
        feed(&mut t, 1_000_000_000, 0.0, 1000, |i| if (600..615).contains(&i) { 5_000_000 } else { 0 });
        assert_eq!(t.jumps, 2);
        assert!((t.last_jump_ms.unwrap() + 5.0).abs() < 0.01, "{:?}", t.last_jump_ms);
    }

    /// 作り物のデバイス（開発台帳の B15。2026-12-10）：フレーム d は `real(d)`＝ 1 秒 ＋ d／レート ＋ `sound(i)` に鳴り、
    /// コールバックはその 20ms 前（＋ `late(i)` の揺れ）に来る。知らせは `real(d)` ＋ `told(i)`。書く長さは 480 ＋ `extra(i)` フレーム
    fn feed_device(
        t: &mut StreamTiming,
        count: u64,
        sound: impl Fn(u64) -> f64,
        told: impl Fn(u64) -> f64,
        late: impl Fn(u64) -> f64,
        extra: impl Fn(u64) -> i64,
    ) -> u64 {
        let mut d = 0u64;
        for i in 0..count {
            let real = 1e9 + d as f64 * 1e9 / RATE as f64 + sound(i);
            let cb = real - 20e6 + late(i);
            t.add(d, cb as u64, (real + told(i)) as u64);
            d += (480 + extra(i)) as u64;
        }
        d
    }

    /// 知らせだけが跳び、デバイスが輪を読む流れは動かない（開発台帳の B15。2026-12-10）：受け渡しの深さが跳びと同じだけ動くので、
    /// 「知らせだけが動いた」とみなし、当てはめをずらさない（知らせから引く量に入れる）。フレームの鳴る時刻は本当の音のまま。
    /// 知らせが -5ms・本当の音が +8ms（深さは -13ms）なら、音の跳びは +8ms とみなしてずらす
    #[test]
    fn a_jump_of_the_report_alone_does_not_move_the_fit() {
        for (told_ms, sound_ms) in [(21.0f64, 0.0f64), (-21.0, 0.0), (-5.0, 8.0), (8.0, 17.6), (8.0, 8.0)] {
            let mut t = StreamTiming::new(RATE);
            let step = |v: f64| move |i: u64| if i >= 600 { v * 1e6 } else { 0.0 };
            let d = feed_device(&mut t, 700, step(sound_ms), step(told_ms - sound_ms), |_| 0.0, |_| 0);
            let what = format!("told {told_ms:+} sound {sound_ms:+}");
            assert_eq!(t.jumps, 1, "{what}");
            let j = t.take_jump().unwrap();
            assert!((j.told_ms - told_ms).abs() < 0.01, "{what}: {j:?}");
            assert!((j.sound_ms() - sound_ms).abs() < 0.01, "{what}: {j:?}");
            assert!((t.report_bias_ms() - (told_ms - sound_ms)).abs() < 0.01, "{what}");
            // 次に書くフレームは、本当の音の線の上で鳴る
            let want = 1e9 + d as f64 * 1e9 / RATE as f64 + sound_ms * 1e6;
            let got = t.time_of_frame(d as f64).unwrap() + t.latency_offset();
            assert!((got - want).abs() < 50_000.0, "{what}: {:+.3} ms off", (got - want) / 1e6);
            assert_eq!(t.depth_moves, 0, "{what}");
        }
    }

    /// 揺れのあるデバイス：コールバックが 0〜2ms 遅れて来て、遅れた分だけ多く書く（WASAPI の空きの分）。知らせと音が同じだけ跳ぶつっかえは、
    /// 深さの揺れに惑わされず、全部を音の跳びとしてずらす（前と同じ）。深さの揺れだけでは「深さだけが動いた」とも出さない
    #[test]
    fn a_jump_with_noisy_callbacks_is_still_a_sound_jump() {
        let mut t = StreamTiming::new(RATE);
        let late = |i: u64| ((i * 7919) % 2000) as f64 * 1_000.0;
        // 遅れた分（48 フレーム／ms）だけ、この回は多く書き、前の回が遅れた分は少なく書く
        let extra = move |i: u64| if i == 0 { 0 } else { ((late(i) - late(i - 1)) * 48.0 / 1e6).round() as i64 };
        let step = |i: u64| if i >= 600 { 12e6 } else { 0.0 };
        feed_device(&mut t, 800, step, |_| 0.0, late, extra);
        assert_eq!(t.jumps, 1);
        assert_eq!(t.report_bias_ms(), 0.0);
        assert_eq!(t.depth_moves, 0);
    }

    /// 知らせは跳ばないのに、本当の音とデバイスが輪を読む流れが 17.6ms 遅れた（深さが -17.6ms）：ログに出すために1回だけ数え、
    /// 当てはめは変えない（開発台帳の B15 の残り）
    #[test]
    fn callbacks_that_move_alone_are_noted_but_not_followed() {
        let mut t = StreamTiming::new(RATE);
        let d = feed_device(&mut t, 800, |i| if i >= 600 { 17.6e6 } else { 0.0 }, |i| if i >= 600 { -17.6e6 } else { 0.0 }, |_| 0.0, |_| 0);
        assert_eq!(t.jumps, 0);
        assert_eq!(t.depth_moves, 1);
        assert!((t.take_depth_move().unwrap() - 17.6).abs() < 0.1);
        assert!(t.take_depth_move().is_none());
        let want = 1e9 + d as f64 * 1e9 / RATE as f64;
        assert!((t.time_of_frame(d as f64).unwrap() + t.latency_offset() - want).abs() < 50_000.0);
    }

    /// 検査1回目（2026-12-10）の形の作り物：`period` フレームおきのコールバック。i 回目の最初のフレーム d が本当に鳴る時刻は
    /// 1 秒 ＋ d／レート ＋ `sound(i)`、知らせはそれ ＋ `told_extra(i)`。コールバックの時刻（cpal では位置を読んだときの QPC）は
    /// 1 秒 ＋ d／レート − 20ms ＋（`cb_follows` なら `sound(i)`）＋ 揺れ（±`jitter_ms` の一様。`seed` の擬似乱数）。
    /// 揺れはコールバックの時刻だけに入るので、受け渡しの深さが揺れる（知らせは揺れない）。
    /// 終わりに、次に書くフレームの「当てはめの見積もり − 本当に鳴る時刻」（ms）を返す（＋は見積もりが遅い）
    #[allow(clippy::too_many_arguments)]
    fn run_shape(
        t: &mut StreamTiming,
        period: u64,
        range: std::ops::Range<u64>,
        jitter_ms: f64,
        seed: u64,
        cb_follows: bool,
        sound: impl Fn(u64) -> f64,
        told_extra: impl Fn(u64) -> f64,
    ) -> f64 {
        run_shape_depth(t, period, range, jitter_ms, seed, cb_follows, sound, told_extra, |_| 0.0)
    }

    /// `run_shape` に、深さだけの動き（ms。コールバックの時刻をその分だけ早める。音と知らせは動かない）を足した形
    #[allow(clippy::too_many_arguments)]
    fn run_shape_depth(
        t: &mut StreamTiming,
        period: u64,
        range: std::ops::Range<u64>,
        jitter_ms: f64,
        seed: u64,
        cb_follows: bool,
        sound: impl Fn(u64) -> f64,
        told_extra: impl Fn(u64) -> f64,
        depth: impl Fn(u64) -> f64,
    ) -> f64 {
        let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut rnd = move || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        };
        let base = |d: u64| 1e9 + d as f64 * 1e9 / RATE as f64;
        let end = range.end;
        for i in range {
            let d = i * period;
            let real = base(d) + sound(i) * 1e6;
            let cb = base(d) - 20e6 + if cb_follows { sound(i) * 1e6 } else { 0.0 } - depth(i) * 1e6 + jitter_ms * 1e6 * rnd();
            t.add(d, cb as u64, (real + told_extra(i) * 1e6) as u64);
        }
        let d = end * period;
        (t.time_of_frame(d as f64).unwrap() + t.latency_offset() - (base(d) + sound(end) * 1e6)) / 1e6
    }

    /// 検査1回目の指摘 2（2026-12-10）：深さの揺れが大きいデバイスでも、前（2026-12-07 の作り。どの形も誤差 0）より悪くならない。
    /// 音も知らせも +12ms のそろった跳び（前は誤差 0）を、コールバックの間隔 10・40ms、揺れ ±0〜±10ms、擬似乱数 40 通りで流し、
    /// 終わりの見積もりの誤差の最悪が 0.5ms の中。知らせだけの +12ms は、揺れが小さければ（±0.5ms まで）直り（誤差 0.5ms の中）、
    /// 揺れが大きければ分けずに前と同じ（誤差は前と同じ +12ms まで）。数は `--nocapture` で出る（仕様 12章の B15 の段に写した）
    #[test]
    fn noisy_depth_never_does_worse_than_before() {
        for period in [480u64, 1920] {
            let n = if period == 480 { 800 } else { 200 };
            let jump_at = |v: f64| move |i: u64| if i * period >= 600 * 480 { v } else { 0.0 };
            for jitter in [0.0, 0.5, 1.0, 2.0, 5.0, 10.0] {
                let (mut worst_sound, mut worst_report, mut split) = (0.0f64, 0.0f64, 0);
                for seed in 0..40u64 {
                    let mut t = StreamTiming::new(RATE);
                    let e = run_shape(&mut t, period, 0..n, jitter, seed, true, jump_at(12.0), |_| 0.0);
                    worst_sound = worst_sound.max(e.abs());
                    let mut t = StreamTiming::new(RATE);
                    let e = run_shape(&mut t, period, 0..n, jitter, seed, true, |_| 0.0, jump_at(12.0));
                    worst_report = worst_report.max(e.abs());
                    if t.report_bias_ms().abs() > 0.5 {
                        split += 1;
                    }
                }
                eprintln!(
                    "period {} ms, jitter +-{jitter} ms: sound jump worst {worst_sound:.2} ms, report-only worst {worst_report:.2} ms (split {split}/40)",
                    period / 48
                );
                assert!(worst_sound <= 0.5, "period {period} jitter {jitter}: a sound jump left {worst_sound:.2} ms");
                assert!(worst_report <= 12.5, "period {period} jitter {jitter}: worse than before ({worst_report:.2} ms)");
                if jitter <= 0.5 {
                    assert!(worst_report <= 0.5, "period {period} jitter {jitter}: a report-only jump left {worst_report:.2} ms");
                }
            }
        }
    }

    /// 検査1回目の指摘 3：知らせだけの +25ms・300ms の高原を 3 秒おきに 18 回。揺れ ±0・±1・±5ms のどれでも、
    /// 知らせから引く量が積み上がらず（終わりに 0）、終わりの誤差は 0.5ms の中（前も 0）
    #[test]
    fn the_report_bias_does_not_wander() {
        for jitter in [0.0, 1.0, 5.0] {
            for seed in 0..10u64 {
                let mut t = StreamTiming::new(RATE);
                let plateau = |i: u64| if i >= 300 && (i - 300) % 300 < 30 && (i - 300) / 300 < 18 { 25.0 } else { 0.0 };
                let e = run_shape(&mut t, 480, 0..300 + 18 * 300 + 200, jitter, seed, true, |_| 0.0, plateau);
                assert!(e.abs() <= 0.5, "jitter {jitter} seed {seed}: {e:+.2} ms");
                assert_eq!(t.report_bias_ms(), 0.0, "jitter {jitter} seed {seed}");
            }
        }
        // 上限：知らせだけが +30ms ずつ3回跳んでも、引く量は 50ms で止まり、超えた分は音の跳びとして扱う
        let mut t = StreamTiming::new(RATE);
        let stairs = |i: u64| if i >= 300 { 30.0 * ((i - 300) / 300 + 1).min(3) as f64 } else { 0.0 };
        run_shape(&mut t, 480, 0..1300, 0.0, 0, true, |_| 0.0, stairs);
        assert_eq!(t.report_bias_ms(), tuning::TIMING_REPORT_BIAS_MAX_MS);
    }

    /// 検査1回目の指摘 4：やり直し（`reset`。スリープ明けなど）では、知らせから引く量も消す。知らせだけ +25ms の高原の途中でやり直し、
    /// そのあと知らせが戻れば誤差 0（前も 0。消さなかったときは -25ms）。戻らなければ +25ms（前と同じ）
    #[test]
    fn reset_drops_the_report_bias() {
        for back in [true, false] {
            let mut t = StreamTiming::new(RATE);
            let told = move |i: u64| if back && i >= 700 { 0.0 } else if i >= 600 { 25.0 } else { 0.0 };
            run_shape(&mut t, 480, 0..700, 0.0, 0, true, |_| 0.0, told);
            assert!((t.report_bias_ms() - 25.0).abs() < 0.01);
            t.reset();
            assert_eq!(t.report_bias_ms(), 0.0);
            // やり直しのあとの記録（フレームの番号と時刻は続き）。知らせはここで戻る（back）か、+25ms のまま
            let e = run_shape(&mut t, 480, 700..1400, 0.0, 0, true, |_| 0.0, told);
            let want = if back { 0.0 } else { 25.0 };
            assert!((e - want).abs() < 0.5, "back {back}: {e:+.2} ms");
        }
    }

    /// 検査2回目の指摘 A（2026-12-10）：深さの段差の直後に来た跳びは分けない。実機の記録（既定の再生デバイスと仮想ケーブルを無音で 5 分）では、
    /// 深さは揺れ 0.03ms ほどの水準にとどまり、5 分に 2 回、8ms 刻みで段差になった（両方の出力で同時に -8ms。戻らない）。
    /// 揺れ ±0.05ms・10ms おきの作り物で、次の2つの形のあと、`g` ms おいて跳びが来る：
    /// - 検査の再現その1：深さだけが +8ms になって 1 秒続き、戻る（直す前は `g` が 0〜200ms で誤差 -8.00ms）
    /// - 実機の形（再現その2 を作り物にしたもの）：深さだけが -8ms 落ちて、そのまま（直す前は段差の付近で +8ms ほど）
    /// 音も知らせも +12ms のそろった跳びは、どの `g` でも誤差 0.5ms の中（前も 0）。知らせだけの +21ms は、段差の直後は分けずに
    /// 前と同じ（+21ms まで）で、1.5 秒あけば直る（0.5ms の中）。
    /// 残り：段差と跳びが同じコールバックで始まる（`g` が 0。落ちたまま形）と、そろった跳びで +8ms（段差の大きさ）が残る。
    /// 跳ぶ前の記録に段差が1つも無く、「知らせは +12ms・深さは -8ms」と見分けがつかないため
    #[test]
    fn a_jump_right_after_a_depth_step_is_not_split() {
        for (shape, gaps) in [("up 1 s and back", &[0u64, 10, 50, 100, 200, 300, 500, 800, 1500, 2000, 2500][..]), ("down and stays", &[10, 50, 100, 200, 300, 500, 800, 1500, 2000, 2500][..])] {
            for &g in gaps {
                let back = shape == "up 1 s and back";
                let depth = move |i: u64| if back { if (600..700).contains(&i) { 8.0 } else { 0.0 } } else if i >= 600 { -8.0 } else { 0.0 };
                let at = if back { 700 } else { 600 } + g / 10;
                let jump = move |v: f64| move |i: u64| if i >= at { v } else { 0.0 };
                let mut t = StreamTiming::new(RATE);
                let e = run_shape_depth(&mut t, 480, 0..at + 250, 0.05, g, true, jump(12.0), |_| 0.0, depth);
                let mut t2 = StreamTiming::new(RATE);
                let r = run_shape_depth(&mut t2, 480, 0..at + 250, 0.05, g, true, |_| 0.0, jump(21.0), depth);
                eprintln!("{shape}, jump {g} ms later: sound jump {e:+.2} ms, report-only {r:+.2} ms");
                assert!(e.abs() <= 0.5, "{shape}, {g} ms: sound jump {e:+.2} ms");
                assert!(r.abs() <= 21.5, "{shape}, {g} ms: report-only {r:+.2} ms");
                if g >= 2500 {
                    assert!(r.abs() <= 0.5, "{shape}, {g} ms: report-only {r:+.2} ms");
                }
            }
        }
        // 残り：段差と跳びが同じコールバックで始まる
        let mut t = StreamTiming::new(RATE);
        let e = run_shape_depth(&mut t, 480, 0..850, 0.05, 0, true, |i| if i >= 600 { 12.0 } else { 0.0 }, |_| 0.0, |i| if i >= 600 { -8.0 } else { 0.0 });
        eprintln!("down and stays, jump in the same callback: {e:+.2} ms");
        assert!((e - 8.0).abs() <= 0.5, "{e:+.2} ms");
    }

    /// 検査1回目の指摘 1（**いまは落ちる**。手で走らせる。作者が実機の記録を見てから決める）：音の処理より後ろで音だけが遅れ、
    /// 位置がそれを正しく知らせた形（コールバックの時刻は動かず、音と知らせが同じだけ跳ぶ。深さも同じだけ動く）。
    /// 「知らせだけが動いた」とみなしてずらさないので、+8ms なら -8ms・+17.6ms なら -17.6ms の誤差が残る（前は 0）
    #[test]
    #[ignore]
    fn b15_sound_and_report_jump_together_behind_the_engine() {
        let errs: Vec<(f64, f64)> = [8.0, 17.6]
            .iter()
            .map(|&ms| {
                let mut t = StreamTiming::new(RATE);
                (ms, run_shape(&mut t, 480, 0..800, 0.0, 0, false, |i| if i >= 600 { ms } else { 0.0 }, |_| 0.0))
            })
            .collect();
        eprintln!("{errs:?}");
        assert!(errs.iter().all(|e| e.1.abs() <= 1.0), "{errs:?}");
    }

    /// 時計：止めている間・開始時刻より前は動かず、走らせると名目の速さで進む。止めると位置が残る。
    /// 速さを替えても、位置は跳ばない
    #[test]
    fn clock_runs_stops_and_keeps_position() {
        let mut c = Clock::new(RATE, 4800.0);
        assert_eq!(c.pos_at(5e9), 4800.0);
        c.start_at(1_000_000_000, 4800.0);
        assert_eq!(c.pos_at(0.5e9), 4800.0);
        assert!((c.pos_at(2e9) - (4800.0 + 48_000.0)).abs() < 1e-6);
        c.set_speed(2_000_000_000, Clock::nominal_speed(RATE) * 1.001);
        assert!((c.pos_at(2e9) - 52_800.0).abs() < 1e-6);
        assert!((c.pos_at(3e9) - (52_800.0 + 48_048.0)).abs() < 1e-3);
        c.stop(3_000_000_000);
        assert!(!c.running());
        assert!((c.pos_at(9e9) - 100_848.0).abs() < 1e-3);
        // 止めたまま位置を変える（シーク）
        c.set_stopped(96_000.0);
        assert_eq!(c.pos_at(1e12), 96_000.0);
        // 開始時刻より前の follow は効かない
        c.start_at(10_000_000_000, 96_000.0);
        c.follow(9_000_000_000, 1.0, 1.0);
        assert_eq!(c.pos_at(10e9), 96_000.0);
    }

    /// 不感帯：±1ms の中は 0。外は帯の分を引く（帯の端で跳ばない）。数でない値は 0
    #[test]
    fn deadband_is_one_ms_and_continuous() {
        assert_eq!(tuning::DEADBAND_MS, 1.0);
        assert_eq!(deadband(0.9, 1.0), 0.0);
        assert_eq!(deadband(-1.0, 1.0), 0.0);
        assert!((deadband(1.5, 1.0) - 0.5).abs() < 1e-12);
        assert!((deadband(-3.0, 1.0) + 2.0).abs() < 1e-12);
        assert_eq!(deadband(f64::NAN, 1.0), 0.0);
    }

    /// PI 制御：不感帯の中なら補正 0（積分も貯めない）。先へ行きすぎ（正のずれ）なら正の補正。
    /// 補正は上限（±0.1%）で頭打ち、積分も上限を超えて貯まらない
    #[test]
    fn pi_respects_deadband_sign_and_limits() {
        let mut pi = Pi::default();
        for _ in 0..100 {
            assert_eq!(pi.update(0.8, 0.1), 0.0);
        }
        assert_eq!(pi.integral, 0.0);
        let a = pi.update(3.0, 0.1);
        assert!(a > 0.0);
        let b = Pi::default().update(-3.0, 0.1);
        assert!(b < 0.0);
        let cap = tuning::MAX_RATIO_REL - 1.0;
        let mut pi = Pi::default();
        for _ in 0..10_000 {
            let v = pi.update(50.0, 0.1);
            assert!(v <= cap + 1e-15);
        }
        assert!((pi.update(50.0, 0.1) - cap).abs() < 1e-12);
        // 積分は上限の分しか貯まらないので、ずれが戻ればすぐ抜ける
        let mut steps = 0;
        while pi.update(-50.0, 0.1) > 0.0 {
            steps += 1;
            assert!(steps < 200, "integral wound up");
        }
    }

    /// 閉じた輪で確かめる：12ppm 遅い出力が、基準（名目）の時計を PI で追う。
    /// 5ms ずれた所から始めても、不感帯（±1ms）の中へ入り、そこに留まる。倍率は上限の中
    #[test]
    fn pi_loop_pulls_a_slow_device_into_the_deadband() {
        let nominal = 1.0; // 同じレート
        let clock_speed = Clock::nominal_speed(RATE);
        let out_ns_per_frame = 1e9 / (RATE as f64 * (1.0 - 12e-6));
        let mut pi = Pi::default();
        let mut err_ms = 5.0f64;
        let dt = 0.1;
        let mut max_late = 0.0f64;
        for step in 0..3000 {
            let adj = pi.update(err_ms, dt);
            let ratio = follower_ratio(clock_speed, out_ns_per_frame, adj, nominal);
            assert!(ratio >= nominal / tuning::MAX_RATIO_REL && ratio <= nominal * tuning::MAX_RATIO_REL);
            // 0.1 秒で、出力は out_frames だけ鳴らし、曲は out_frames / ratio 進む。時計は名目で進む
            let out_frames = dt * 1e9 / out_ns_per_frame;
            let song_adv = out_frames / ratio;
            let clock_adv = dt * 1e9 * clock_speed;
            err_ms += (song_adv - clock_adv) / RATE as f64 * 1000.0;
            if step > 1500 {
                max_late = max_late.max(err_ms.abs());
            }
        }
        assert!(max_late <= tuning::DEADBAND_MS + 0.05, "settled error {max_late} ms");
    }

    /// 速さの項：出力が名目より 12ppm 遅ければ、倍率は名目より少し小さく（曲を少し速く進める）。上限の外は切る
    #[test]
    fn follower_ratio_feed_forward_and_clamp() {
        let speed = Clock::nominal_speed(RATE);
        let slow = 1e9 / (RATE as f64 * (1.0 - 12e-6));
        let r = follower_ratio(speed, slow, 0.0, 1.0);
        assert!(r < 1.0 && r > 1.0 - 20e-6, "{r}");
        // 違うレート（44.1k の曲 → 48k の出力）の名目は 48000/44100
        let nominal = 48_000.0 / 44_100.0;
        let r = follower_ratio(Clock::nominal_speed(44_100), 1e9 / 48_000.0, 0.0, nominal);
        assert!((r / nominal - 1.0).abs() < 1e-9);
        // 上限の外
        assert!((follower_ratio(speed, 1e9 / RATE as f64, 0.5, 1.0) - tuning::MAX_RATIO_REL).abs() < 1e-12);
        assert!((follower_ratio(speed, 1e9 / RATE as f64, -0.5, 1.0) - 1.0 / tuning::MAX_RATIO_REL).abs() < 1e-12);
        assert_eq!(follower_ratio(0.0, 0.0, 0.0, 1.25), 1.25);
    }

    /// 開始時刻の門：今から 80ms 先の時刻で、その時刻以降の最初のフレームから鳴らす。
    /// 曲の位置は「時計 − 遅らせ量」。止めている時計なら位置は止めた所
    #[test]
    fn gate_opens_80ms_ahead_at_clock_minus_delay() {
        let mut t = StreamTiming::new(RATE);
        feed(&mut t, 1_000_000_000, 0.0, 100, |_| 0);
        let now = 1_500_000_000u64;
        let mut clock = Clock::new(RATE, 0.0);
        clock.start_at(now, 96_000.0);
        let g = plan_gate(&t, &clock, now, 0.0).unwrap();
        let lead = ms_to_ns(tuning::GATE_LEAD_MS) as f64;
        assert!(g.t_start_ns >= now as f64 + lead - 1.0);
        assert!(g.t_start_ns < now as f64 + lead + 1e9 / RATE as f64 + 1.0);
        // そのフレームは、開いた時刻から数えて 0.58 秒ぶん
        assert_eq!(g.k_start, ((0.5 + 0.08) * RATE as f64).ceil() as u64);
        let expect = 96_000.0 + (g.t_start_ns - now as f64) * Clock::nominal_speed(RATE);
        assert!((g.song_start - expect).abs() < 1e-6);
        // 遅らせ量 250ms
        let g2 = plan_gate(&t, &clock, now, delay_frames(250, RATE)).unwrap();
        assert!((g2.song_start - (expect - 12_000.0)).abs() < 1e-6);
        // 止めている時計
        let stopped = Clock::new(RATE, 1234.0);
        assert_eq!(plan_gate(&t, &stopped, now, 0.0).unwrap().song_start, 1234.0);
        // 記録が無ければ開けない
        assert!(plan_gate(&StreamTiming::new(RATE), &clock, now, 0.0).is_none());
        // 時計の開始が「今＋80ms」より後（強いリセットの門で鳴り始めを遅らせた。プラグインの仕様 3.7）：門は時計の開始に開き、
        // 曲の位置は開始の位置（どの出力も同じ時刻・同じ位置から鳴る）
        let mut late = Clock::new(RATE, 0.0);
        late.start_at(now + ms_to_ns(tuning::GATE_LEAD_MS + 27), 96_000.0);
        let g3 = plan_gate(&t, &late, now, 0.0).unwrap();
        assert!(g3.t_start_ns >= (now + ms_to_ns(107)) as f64 - 1.0 && g3.t_start_ns < (now + ms_to_ns(107)) as f64 + 1e9 / RATE as f64 + 1.0);
        assert!((g3.song_start - 96_000.0).abs() < 1.0);
        // 開始を過ぎた時計（途中から加わる出力）は今までどおり「今＋80ms」
        assert_eq!(plan_gate(&t, &late, now + ms_to_ns(200), 0.0).unwrap().k_start, plan_gate(&t, &clock, now + ms_to_ns(200), 0.0).unwrap().k_start);
    }

    /// 強いリセットの門で鳴り始めを遅らせる量（プラグインの仕様 3.7）：先読みが小さい出力では 0（今までどおり）、
    /// 先読み 52ms で 17ms・62ms で 27ms（どれも待てる長さが `RESTART_WAIT_BUDGET_MS` に届く）、上限で止まる
    #[test]
    fn restart_gate_extra_keeps_the_wait_budget() {
        let reach = |lead: f64| lead + 2.0 * tuning::PLUGIN_BLOCK_MS as f64;
        assert_eq!(restart_gate_extra_ms(reach(10.0)), 0);
        assert_eq!(restart_gate_extra_ms(reach(35.0)), 0);
        assert_eq!(restart_gate_extra_ms(reach(52.0)), 17);
        assert_eq!(restart_gate_extra_ms(reach(61.0)), 26);
        assert_eq!(restart_gate_extra_ms(reach(62.0)), 27);
        assert_eq!(restart_gate_extra_ms(reach(200.0)), tuning::RESTART_GATE_EXTRA_MAX_MS);
        assert_eq!(restart_gate_extra_ms(f64::NAN), 0);
        for lead in [36.0, 52.0, 62.0, 75.0] {
            let wait = (tuning::GATE_LEAD_MS + restart_gate_extra_ms(reach(lead))) as f64 - reach(lead) - tuning::RESTART_WAIT_MARGIN_MS as f64;
            assert!(wait >= tuning::RESTART_WAIT_BUDGET_MS as f64, "lead {lead}: only {wait} ms to wait");
        }
    }

    /// 基準の選び方：揺れがいちばん小さいもの。差が 0.2ms 未満なら枠の番号が小さいほう
    #[test]
    fn reference_is_least_jitter_with_slot_tie_break() {
        assert_eq!(pick_reference(&[]), None);
        assert_eq!(pick_reference(&[(2, 0.03)]), Some(2));
        assert_eq!(pick_reference(&[(0, 0.50), (1, 0.03), (2, 0.27)]), Some(1));
        // 0.15ms の差は同じとみなす → 番号の小さい 0
        assert_eq!(pick_reference(&[(0, 0.18), (1, 0.03)]), Some(0));
        assert_eq!(pick_reference(&[(2, 0.10), (1, 0.35)]), Some(2));
        assert_eq!(pick_reference(&[(2, f64::NAN), (1, f64::NAN)]), Some(1));
    }

    /// つなぎ直しの間隔：0.5・1・2 秒、そのあと 5 秒おき。一覧に無い間は試さない
    #[test]
    fn retry_intervals() {
        assert_eq!(retry_delay_ms(0, true), Some(500));
        assert_eq!(retry_delay_ms(1, true), Some(1000));
        assert_eq!(retry_delay_ms(2, true), Some(2000));
        assert_eq!(retry_delay_ms(3, true), Some(5000));
        assert_eq!(retry_delay_ms(40, true), Some(5000));
        assert_eq!(retry_delay_ms(0, false), None);
        assert_eq!(retry_delay_ms(5, false), None);
    }

    /// 曲の終わり：読み切って、時計が「長さ＋遅らせ量の最大」に届いたとき
    #[test]
    fn track_end_waits_for_the_largest_delay() {
        assert!(!track_ended(false, 48_000, 1e9, 0.0));
        assert!(!track_ended(true, 48_000, 47_999.0, 0.0));
        assert!(track_ended(true, 48_000, 48_000.0, 0.0));
        let d = delay_frames(500, RATE);
        assert!(!track_ended(true, 48_000, 48_000.0, d));
        assert!(track_ended(true, 48_000, 72_000.0, d));
        // 遅らせ量は 1000ms で切る
        assert_eq!(delay_frames(5000, RATE), 48_000.0);
    }

    #[test]
    fn qpc_to_ns_rounds_to_100ns() {
        assert_eq!(qpc_to_ns(10_000_000, 10_000_000), 1_000_000_000);
        assert_eq!(qpc_to_ns(3, 10_000_000), 300);
        assert_eq!(qpc_to_ns(0, 10), 0);
        assert!(qpc_now_ns() > 0);
    }
}
