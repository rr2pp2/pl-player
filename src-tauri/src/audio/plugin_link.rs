//! 出力とプラグインの受け渡しの口（プラグインの仕様 3.3〜3.6・8章の `PluginLink`）。
//!
//! 音声スレッドの `Lane` は、ここにある `PluginPort` だけを通してプラグインへ音を送り、受け取る。
//! 実装は2つ：共有メモリの待ち行列（`plugins::shm::HostPort`。2段目）と、テストの偽物
//! （`fake::FakePort`：同じ処理の中で L だけ遅らせ、減衰する繰り返しを足す）。
//!
//! 送るのも受け取るのも、出力のレート・2ch・f32 の左右を交互に並べた音。共有メモリでは左と右を別の列に置く（3.3）ので、
//! 並べ替えは実装の側で行う。

/// 1ブロックの頭（行き・帰りとも同じ形。3.3）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockHead {
    /// 通し番号（出力の中で、門を開けるたびに 0 から）
    pub seq: u64,
    /// 世代（Lane が入り直すたびに上がる。帰りの世代が今と違えば捨てる）
    pub generation: u64,
    /// フレーム数（出力のレートで 10ms が上限）
    pub frames: u32,
    /// 行き：処理する前に響きを切る（3.7。子は並びの各プラグインに setProcessing(false) → setProcessing(true)）
    pub cut: bool,
    /// 行き：処理するが返さない（頭の L のうち、丸ごと L に入るブロック。3.6）
    pub discard: bool,
    /// 帰り：並びのどれかを動かし直し中で、無音にして返した（3.3・3.9。本体はこれが続く長さを見る）
    pub silent: bool,
    /// 強いリセットの門の問い合わせ（3.7）。行き：子は音を処理せず（中身は 1 フレームの無音）、「切る」なら並びを切ってから、
    /// 動かし直しが済んだら同じ頭で答える。帰り：その答え（子が動かし直しを終えた）。Lane は答えを待ってから頭のブロックを送る。
    /// 通し番号と送った量には数えない
    pub probe: bool,
}

/// プラグインとの受け渡しの口。音声スレッドの中だけで呼ぶ。**どれも待たない**
pub trait PluginPort: Send {
    /// 行きへ1ブロック送る。待ち行列がいっぱいなら送らずに false
    fn send(&mut self, head: BlockHead, samples: &[f32]) -> bool;
    /// 帰りから1ブロック受け取る。`out` を書き換えて頭を返す。無ければ None
    fn recv(&mut self, out: &mut Vec<f32>) -> Option<BlockHead>;
    /// 相手（子）がまだ動いているか。false になった受け渡しは、音声スレッドが外して素通りで入り直す（3.9）
    fn alive(&self) -> bool {
        true
    }
    /// 帰りの合図。起こし役（`audio::waker`）が待つ。無ければ None
    fn wake_handle(&self) -> Option<WakeSource> {
        None
    }
    /// 並びに、門で動かし直すプラグイン（強いリセット。3.7）がある。真なら Lane は切る門で問い合わせを送り、答えを待ってから
    /// 頭のブロックを送る。子の書いた値なので、使うのは「待つか」だけ（待つのはコールバックが門に近づくまで。3.14）
    fn strong_reset(&self) -> bool {
        false
    }
}

/// 起こし役が待つ帰りの合図1つ。ハンドルの値は閉じると別のものに使い回されうるので、子ごとの通し番号と組で見比べる
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WakeSource {
    /// 子（共有メモリ）ごとの通し番号。本体の中で使い回さない
    pub id: u64,
    /// Windows のイベントのハンドルの値
    pub handle: isize,
}

/// 出力1つに付ける受け渡し（8章）。付け替えるとその出力は入り直す
pub struct PluginLink {
    pub port: Box<dyn PluginPort>,
    /// 並びの L（出力のレートのフレーム。動いているプラグインの `getLatencySamples` の合計）
    pub latency: u32,
    /// 子に設定したレート。出力のレートと違えば使わない（素通り。レートの見直しは 3.11 で2段目）
    pub rate: u32,
    /// 付け替えの番号
    pub serial: u64,
    /// 最後に使った世代。Lane をまたいで増やし続ける（Lane を作り直しても 0 に戻さない。前の Lane が送って子の中に残っている
    /// ブロックの帰りを、新しい Lane が今の世代と取り違えないため）。Lane が付けるたび・入り直すたびに上がる
    pub generation: u64,
}

impl std::fmt::Debug for PluginLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginLink")
            .field("latency", &self.latency)
            .field("rate", &self.rate)
            .field("serial", &self.serial)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

/// テストの偽物（プラグインの仕様 10.1）
#[cfg(test)]
pub(crate) mod fake {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use super::{BlockHead, PluginLink, PluginPort};

    /// 偽物の中身。テストが外から覗く
    #[derive(Default)]
    pub(crate) struct FakeState {
        /// 遅らせるフレーム数（申告する L と同じ）
        pub latency: usize,
        /// 繰り返しの間隔（フレーム）と、1回ごとに掛ける大きさ（0 なら繰り返さない）
        pub echo_frames: usize,
        pub echo_gain: f32,
        /// 行きの待ち行列に入るブロックの数（0 は無制限）
        pub capacity: usize,
        /// 真なら処理せずに溜める（子が遅い・固まった）
        pub hold: bool,
        /// 真なら処理はするが、帰りを渡さずに溜める（帰りが遅れて、あとでまとめて返る）
        pub hold_back: bool,
        /// この通し番号のブロックは処理するが返さない（帰りが抜ける）
        pub drop_seqs: Vec<u64>,
        /// 届いた行きのブロック（頭だけ）
        pub sent: Vec<BlockHead>,
        /// 処理を待っている行き
        queue: VecDeque<(BlockHead, Vec<f32>)>,
        /// 処理して返すもの
        pub back: VecDeque<(BlockHead, Vec<f32>)>,
        /// 遅らせの列（左右を交互に）と、繰り返しの履歴
        delay: VecDeque<f32>,
        echo: VecDeque<f32>,
        /// 響きを切った回数
        pub cuts: usize,
        /// 真なら「子が止まった」（`alive` が false）
        pub dead: bool,
        /// 並びに強いリセットのプラグインがある（`strong_reset` で本体に見せる。3.7）
        pub strong: bool,
        /// 真の間、問い合わせ（切る印つき）を受けたら動かし直し中になり、`finish_restart` まで答えず、ブロックを無音で返す
        /// （「動かし直しで無音」の印つき）。偽なら問い合わせにすぐ答える
        pub restart_slow: bool,
        /// 動かし直し中（問い合わせの答えを持っている）
        restarting: Option<BlockHead>,
        /// 届いた問い合わせ（頭だけ）
        pub probes: Vec<BlockHead>,
    }

    impl FakeState {
        fn reset_state(&mut self) {
            self.delay.clear();
            self.delay.extend(std::iter::repeat(0.0).take(self.latency * 2));
            self.echo.clear();
            self.echo.extend(std::iter::repeat(0.0).take(self.echo_frames * 2));
        }

        /// 溜めた行きを処理する（`hold` の間は何もしない）
        pub(crate) fn process_all(&mut self) {
            if self.hold {
                return;
            }
            while let Some((head, samples)) = self.queue.pop_front() {
                if head.probe {
                    // 強いリセットの門の問い合わせ（3.7）：音は処理しない
                    self.probes.push(head);
                    if head.cut {
                        self.cuts += 1;
                        self.reset_state();
                        if self.restart_slow {
                            self.restarting = Some(head);
                            continue;
                        }
                    }
                    if self.restarting.is_none() {
                        self.back.push_back((head, vec![0.0; 2]));
                    } else {
                        self.restarting = Some(head);
                    }
                    continue;
                }
                if head.cut {
                    self.cuts += 1;
                    self.reset_state();
                }
                if self.restarting.is_some() {
                    // 動かし直し中：そのプラグインは処理を呼ばず、出口を無音にして返す（3.13）
                    if !head.discard && !self.drop_seqs.contains(&head.seq) {
                        self.back.push_back((BlockHead { silent: true, ..head }, vec![0.0; samples.len()]));
                    }
                    continue;
                }
                let mut out = Vec::with_capacity(samples.len());
                for &x in &samples {
                    self.delay.push_back(x);
                    let d = self.delay.pop_front().unwrap_or(0.0);
                    let y = if self.echo_frames > 0 {
                        let past = self.echo.pop_front().unwrap_or(0.0);
                        let y = d + self.echo_gain * past;
                        self.echo.push_back(y);
                        y
                    } else {
                        d
                    };
                    out.push(y);
                }
                if !head.discard && !self.drop_seqs.contains(&head.seq) {
                    self.back.push_back((head, out));
                }
            }
        }

        /// 行きに届いて、まだ処理していないブロックの数
        pub(crate) fn queued(&self) -> usize {
            self.queue.len()
        }

        /// 動かし直しを終える（UI スレッドが済ませた）：中を空にして処理に戻し、持っていた問い合わせに答える
        pub(crate) fn finish_restart(&mut self) {
            if let Some(h) = self.restarting.take() {
                self.reset_state();
                self.back.push_back((h, vec![0.0; 2]));
            }
        }
    }

    pub(crate) struct FakePort(pub Arc<Mutex<FakeState>>);

    impl PluginPort for FakePort {
        fn send(&mut self, head: BlockHead, samples: &[f32]) -> bool {
            let mut s = self.0.lock().unwrap();
            if s.capacity > 0 && s.queue.len() >= s.capacity {
                return false;
            }
            s.sent.push(head);
            s.queue.push_back((head, samples.to_vec()));
            s.process_all();
            true
        }

        fn recv(&mut self, out: &mut Vec<f32>) -> Option<BlockHead> {
            let mut s = self.0.lock().unwrap();
            if s.hold_back {
                return None;
            }
            let (head, samples) = s.back.pop_front()?;
            out.clear();
            out.extend_from_slice(&samples);
            Some(head)
        }

        fn alive(&self) -> bool {
            !self.0.lock().unwrap().dead
        }

        fn strong_reset(&self) -> bool {
            self.0.lock().unwrap().strong
        }
    }

    /// 偽物の受け渡しを作る（L フレーム遅らせ、`echo_frames` ごとに `echo_gain` で繰り返す）
    pub(crate) fn link(rate: u32, latency: usize, echo_frames: usize, echo_gain: f32) -> (PluginLink, Arc<Mutex<FakeState>>) {
        let mut st = FakeState { latency, echo_frames, echo_gain, ..Default::default() };
        st.reset_state();
        let state = Arc::new(Mutex::new(st));
        let link = PluginLink { port: Box::new(FakePort(state.clone())), latency: latency as u32, rate, serial: 1, generation: 0 };
        (link, state)
    }
}
