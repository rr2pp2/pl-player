//! 子の処理の鎖（プラグインの仕様 3.13）。VST3 の並び（`plugins::vst3_host::Vst3Effect` の列）をここへ差し込む。
//!
//! - 鎖は UI スレッドが作り、処理スレッドへ渡す。渡し方はロックの無い待ち行列（`rtrb`）。処理スレッドは受け取った鎖と
//!   入れ替え、古い鎖は別の待ち行列で UI スレッドへ返す（処理スレッドでメモリを解放しない）
//! - 入れ替えた回数を原子変数で数える。UI スレッドはプラグインを外すとき、処理スレッドが古い鎖を手放したのを
//!   この数で確かめてから、そのプラグインを止める（処理の途中のプラグインを止めないため）
//! - 並びが空なら素通り（入れたまま返す）
//! - 試験用の効果（`TestEcho`）は、機能 `test-support` を付けたビルドとテストのときだけ入る（配る版には無い）

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rtrb::{Consumer, Producer, PushError, RingBuffer};

/// 並びの1つ（VST3 のプラグインを包む `Vst3Effect` と、試験用の効果）。処理スレッドの中だけで呼ぶ。
/// メモリを確保しない・ロックしない・待たない
pub trait Effect: Send {
    /// 申告する遅れ（出力のレートのフレーム）。L の上限で外したもの（3.6）は 0
    fn latency(&self) -> u32;
    /// 響きを切る（3.7。VST3 では setProcessing(false) → setProcessing(true)、強いリセットなら動かし直しを頼む）
    fn cut(&mut self);
    /// 左右を1ブロック処理する（同じ長さ。上書き）。`time` は門からの出力のフレーム（`ProcessContext` に渡す）
    fn process(&mut self, left: &mut [f32], right: &mut [f32], time: i64);
    /// 動かし直し中で、出口を無音にしている（3.13。帰りに「動かし直しで無音」を付ける）
    fn restarting(&self) -> bool {
        false
    }
    /// ブロックが無いときに起こされた（動かし直しの頼みを進める。3.13）
    fn poll(&mut self) {}
    /// 切ると動かし直す（強いリセット。3.7）。使っていない（外した・断った）ものは偽
    fn strong_reset(&self) -> bool {
        false
    }
}

/// 並び全体
#[derive(Default)]
pub struct Chain {
    effects: Vec<Box<dyn Effect>>,
    /// 門からの出力のフレームと、それを数え始めた世代（世代が変わったら 0 から。入り直した＝門を開け直した）
    time: i64,
    generation: Option<u64>,
}

impl Chain {
    pub fn new(effects: Vec<Box<dyn Effect>>) -> Self {
        Self { effects, time: 0, generation: None }
    }

    /// 並びの L（合計）
    pub fn latency(&self) -> u32 {
        self.effects.iter().map(|e| e.latency()).sum()
    }

    pub fn len(&self) -> usize {
        self.effects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }

    fn cut(&mut self) {
        for e in self.effects.iter_mut() {
            e.cut();
        }
    }

    fn process(&mut self, generation: u64, left: &mut [f32], right: &mut [f32]) {
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.time = 0;
        }
        for e in self.effects.iter_mut() {
            e.process(left, right, self.time);
        }
        self.time += left.len() as i64;
    }

    fn restarting(&self) -> bool {
        self.effects.iter().any(|e| e.restarting())
    }

    fn poll(&mut self) {
        for e in self.effects.iter_mut() {
            e.poll();
        }
    }

    fn strong_reset(&self) -> bool {
        self.effects.iter().any(|e| e.strong_reset())
    }
}

/// 待ち行列の長さ。UI スレッドは渡す前に返ってきた鎖を全部片付けるので、返す側（16）があふれることはない
const FEED_LEN: usize = 4;
const RETIRE_LEN: usize = 16;

/// UI スレッドの側：鎖を渡す・返ってきた鎖を片付ける
pub struct ChainFeed {
    tx: Producer<Chain>,
    retired: Consumer<Chain>,
    /// 渡した数と、処理スレッドが入れ替えた数
    given: u64,
    swaps: Arc<AtomicU64>,
}

/// 処理スレッドの側：今の鎖を持ち、届いた鎖と入れ替える
pub struct ChainHolder {
    rx: Consumer<Chain>,
    retire: Producer<Chain>,
    current: Chain,
    swaps: Arc<AtomicU64>,
    /// 返す待ち行列があふれて手放した数（起きないはず。起きたらメモリを解放せずに手放す）
    pub leaked: u64,
}

pub fn chain_pair() -> (ChainFeed, ChainHolder) {
    let (tx, rx) = RingBuffer::new(FEED_LEN);
    let (retire, retired) = RingBuffer::new(RETIRE_LEN);
    let swaps = Arc::new(AtomicU64::new(0));
    (
        ChainFeed { tx, retired, given: 0, swaps: swaps.clone() },
        ChainHolder { rx, retire, current: Chain::default(), swaps, leaked: 0 },
    )
}

impl ChainFeed {
    /// 鎖を渡す。待ち行列がいっぱいなら返す（処理スレッドが止まっている）
    pub fn give(&mut self, c: Chain) -> Result<(), Chain> {
        self.collect();
        self.tx.push(c).map_err(|PushError::Full(c)| c)?;
        self.given += 1;
        Ok(())
    }

    /// 返ってきた古い鎖を片付ける（ここで解放する）
    pub fn collect(&mut self) {
        while let Ok(c) = self.retired.pop() {
            drop(c);
        }
    }

    /// 渡した鎖を、処理スレッドが全部受け取った（古い鎖はもう処理に使われない）
    pub fn taken(&self) -> bool {
        self.swaps.load(Ordering::Acquire) >= self.given
    }
}

impl ChainHolder {
    /// 届いた鎖と入れ替える（ブロックの前と、起こされたときに呼ぶ）
    fn update(&mut self) {
        while let Ok(next) = self.rx.pop() {
            let old = std::mem::replace(&mut self.current, next);
            if let Err(PushError::Full(old)) = self.retire.push(old) {
                std::mem::forget(old);
                self.leaked += 1;
            }
            self.swaps.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// 1ブロック：届いた鎖に入れ替え、「切る」なら切ってから、並んだ順に処理する。返り値は「動かし直しで無音」
    pub fn run(&mut self, cut: bool, generation: u64, left: &mut [f32], right: &mut [f32]) -> bool {
        self.update();
        if cut {
            self.current.cut();
        }
        self.current.process(generation, left, right);
        self.current.restarting()
    }

    /// ブロックの無いときに起こされた：届いた鎖に入れ替え、動かし直しの頼みを進める
    pub fn poll(&mut self) {
        self.update();
        self.current.poll();
    }

    /// 強いリセットの門の問い合わせ（3.7）：届いた鎖に入れ替え、`cut` なら切る（音は処理しない）。
    /// 返り値は、まだ動かし直し中か（偽ならすぐ答えてよい）
    pub fn ask(&mut self, cut: bool) -> bool {
        self.update();
        if cut {
            self.current.cut();
        }
        self.current.restarting()
    }

    /// 並びのどれかを動かし直し中で、出口を無音にしている（3.13）
    pub fn restarting(&self) -> bool {
        self.current.restarting()
    }

    /// 並びに、切ると動かし直すもの（強いリセット）がある（3.7。本体へ共有メモリで知らせる）
    pub fn strong_reset(&self) -> bool {
        self.current.strong_reset()
    }

    pub fn len(&self) -> usize {
        self.current.len()
    }

    pub fn is_empty(&self) -> bool {
        self.current.is_empty()
    }
}

/// 試験用の効果（2段目の確かめ用。仕様 10.2 の試験用プラグインの代わりではない）：L フレームだけ遅らせ、
/// `echo` フレームごとに `gain` を掛けて繰り返す（テストの偽物 `plugin_link::fake` と同じ形）。
/// メモリは作るとき（UI スレッド）にだけ確保する
#[cfg(any(test, feature = "test-support"))]
pub struct TestEcho {
    latency: usize,
    echo: usize,
    gain: f32,
    /// 遅らせの輪（左右）と位置
    dl: Vec<f32>,
    dr: Vec<f32>,
    dpos: usize,
    /// 繰り返しの輪（左右）と位置
    el: Vec<f32>,
    er: Vec<f32>,
    epos: usize,
}

#[cfg(any(test, feature = "test-support"))]
impl TestEcho {
    pub fn new(latency: u32, echo_frames: u32, gain: f32) -> Self {
        let (l, e) = (latency as usize, echo_frames as usize);
        Self {
            latency: l,
            echo: e,
            gain: if gain.is_finite() { gain } else { 0.0 },
            dl: vec![0.0; l],
            dr: vec![0.0; l],
            dpos: 0,
            el: vec![0.0; e],
            er: vec![0.0; e],
            epos: 0,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Effect for TestEcho {
    fn latency(&self) -> u32 {
        self.latency as u32
    }

    fn cut(&mut self) {
        self.dl.fill(0.0);
        self.dr.fill(0.0);
        self.el.fill(0.0);
        self.er.fill(0.0);
        self.dpos = 0;
        self.epos = 0;
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32], _time: i64) {
        for i in 0..left.len().min(right.len()) {
            let (mut x, mut y) = (left[i], right[i]);
            if self.latency > 0 {
                std::mem::swap(&mut x, &mut self.dl[self.dpos]);
                std::mem::swap(&mut y, &mut self.dr[self.dpos]);
                self.dpos = (self.dpos + 1) % self.latency;
            }
            if self.echo > 0 {
                x += self.gain * self.el[self.epos];
                y += self.gain * self.er[self.epos];
                self.el[self.epos] = x;
                self.er[self.epos] = y;
                self.epos = (self.epos + 1) % self.echo;
            }
            left[i] = x;
            right[i] = y;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 並びが空なら素通り。試験用の効果は L だけ遅らせ、繰り返しを足し、切ると消える
    #[test]
    fn empty_chain_passes_through_and_the_test_echo_delays() {
        let (mut feed, mut holder) = chain_pair();
        let mut l: Vec<f32> = (0..8).map(|i| i as f32).collect();
        let mut r: Vec<f32> = l.iter().map(|x| -x).collect();
        assert!(!holder.run(false, 1, &mut l, &mut r));
        assert_eq!(l, (0..8).map(|i| i as f32).collect::<Vec<_>>());

        assert!(feed.give(Chain::new(vec![Box::new(TestEcho::new(3, 4, 0.5))])).is_ok());
        let mut l: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut r = l.clone();
        holder.run(false, 1, &mut l, &mut r);
        assert_eq!(holder.len(), 1);
        // 3 フレーム遅れて 1、さらに 4 フレームあとに 0.5
        assert_eq!(l, vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.5]);
        // 切ると、残っていた繰り返しは消える
        let mut l = vec![0.0; 8];
        let mut r = vec![0.0; 8];
        holder.run(true, 1, &mut l, &mut r);
        assert!(l.iter().all(|&x| x == 0.0));
        // 入れ替えた古い鎖は UI スレッドが片付ける
        assert!(feed.give(Chain::default()).is_ok());
        assert!(!feed.taken());
        holder.run(false, 1, &mut l, &mut r);
        assert!(feed.taken());
        feed.collect();
        assert_eq!((holder.len(), holder.leaked), (0, 0));
    }

    /// 門からのフレーム（`time`）は世代が変わると 0 から数え直す。ブロックが無くても起こされたら鎖を入れ替える
    #[test]
    fn time_restarts_with_the_generation_and_poll_swaps() {
        struct Seen(std::sync::Arc<std::sync::Mutex<Vec<i64>>>);
        impl Effect for Seen {
            fn latency(&self) -> u32 {
                0
            }
            fn cut(&mut self) {}
            fn process(&mut self, _l: &mut [f32], _r: &mut [f32], time: i64) {
                self.0.lock().unwrap().push(time);
            }
        }
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut feed, mut holder) = chain_pair();
        assert!(feed.give(Chain::new(vec![Box::new(Seen(seen.clone()))])).is_ok());
        holder.poll();
        assert!(feed.taken());
        let (mut l, mut r) = (vec![0.0; 10], vec![0.0; 10]);
        for g in [1, 1, 1, 2, 2] {
            holder.run(false, g, &mut l, &mut r);
        }
        assert_eq!(*seen.lock().unwrap(), vec![0, 10, 20, 0, 10]);
    }

    /// 強いリセットの門の問い合わせ（3.7）：切っても音は処理しない。動かし直しが済むまで「動かし直し中」。
    /// 強いリセットの有無は、使っているものだけで見る
    #[test]
    fn ask_cuts_without_processing_and_reports_restarts() {
        use std::sync::atomic::AtomicBool;
        struct Strong {
            on: bool,
            busy: Arc<AtomicBool>,
            cuts: Arc<AtomicU64>,
            processed: Arc<AtomicU64>,
        }
        impl Effect for Strong {
            fn latency(&self) -> u32 {
                0
            }
            fn cut(&mut self) {
                self.cuts.fetch_add(1, Ordering::Relaxed);
                if self.on {
                    self.busy.store(true, Ordering::Release);
                }
            }
            fn process(&mut self, _l: &mut [f32], _r: &mut [f32], _time: i64) {
                self.processed.fetch_add(1, Ordering::Relaxed);
            }
            fn restarting(&self) -> bool {
                self.busy.load(Ordering::Acquire)
            }
            fn strong_reset(&self) -> bool {
                self.on
            }
        }
        let busy = Arc::new(AtomicBool::new(false));
        let cuts = Arc::new(AtomicU64::new(0));
        let processed = Arc::new(AtomicU64::new(0));
        let make = |on: bool| Strong { on, busy: busy.clone(), cuts: cuts.clone(), processed: processed.clone() };
        let (mut feed, mut holder) = chain_pair();
        assert!(!holder.strong_reset());
        assert!(feed.give(Chain::new(vec![Box::new(TestEcho::new(0, 0, 0.0)), Box::new(make(true))])).is_ok());
        // 鎖を受け取る前でも、問い合わせのときに入れ替える
        assert!(holder.ask(true), "a strong reset is restarting right after the cut");
        assert!(feed.taken() && holder.strong_reset() && holder.restarting());
        assert_eq!((cuts.load(Ordering::Relaxed), processed.load(Ordering::Relaxed)), (1, 0));
        // UI スレッドが済ませた
        busy.store(false, Ordering::Release);
        assert!(!holder.restarting());
        // 切らない問い合わせは何もしない
        assert!(!holder.ask(false));
        assert_eq!(cuts.load(Ordering::Relaxed), 1);
        // 強いリセットの無い並び
        assert!(feed.give(Chain::new(vec![Box::new(make(false))])).is_ok());
        assert!(!holder.ask(true));
        assert!(!holder.strong_reset());
    }

    /// 処理スレッドが受け取らない間は、待ち行列の長さまでしか渡せない
    #[test]
    fn feed_is_bounded() {
        let (mut feed, _holder) = chain_pair();
        for _ in 0..FEED_LEN {
            assert!(feed.give(Chain::default()).is_ok());
        }
        assert!(feed.give(Chain::default()).is_err());
    }
}
