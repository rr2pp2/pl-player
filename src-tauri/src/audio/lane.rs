//! 出力1本ぶんの流し込み（v3.8.0。仕様 13.1 の4〜6）。音声スレッドの中だけで使う。
//!
//! 曲の側の輪から「時計 − 遅らせ量」の位置を読み、倍率を動かせる変換器（`StretchConverter`）を通して、
//! 出力の輪へ書く。書くフレームが鳴る時刻（`StreamTiming` の当てはめ）と、そこで鳴るべき曲の位置（時計）を比べ、
//! 約100ms ごとに倍率を決め直す（速さの項＋位置の項の PI 制御。不感帯 ±1ms）。ずれが 20ms を超えたら入り直す。
//!
//! プラグイン（VST3）の1段目（プラグインの仕様 3.4〜3.7）：プラグインとの受け渡し（`PluginLink`）が付いていて、
//! そのレートが出力のレートと同じときだけ、変換器の出口のあと・左右の振り分けの前で、10ms までのブロックに区切って送り、
//! 帰りを受け取って出力の輪へ書く。付いていない出力は、今までと同じ道（先に書く量も今どおり出力の輪の 0.5 秒）。
//! - 門を開けるとき、曲の位置（`song_start`）から送り、帰りの頭の L を捨てる。丸ごと L に入るブロックは「捨てる」印で送って
//!   返させず、境目のブロックは本体が頭を捨てる。だから `song_start` の音が門のフレーム `k_start` で鳴る
//! - 先に書く量 ＝ `(k_start + 送った量 − L) − コールバックが次に読むフレーム` を `tuning::PLUGIN_AHEAD_MS` で止める。
//!   コールバックが次に読むフレームは `k_start + 出力の輪へ書いた量 − 輪に残っている量`（開発台帳の B13。「今鳴っているフレーム」から
//!   数えると、デバイスが先に読む量（仮想ケーブルの実測で約 52ms）が上限を超えたとき、コールバックが輪を空で見つけて穴が入った）
//! - ずれの直し（`control`・`song_pos_at`）は「送った所」（`k_start + 送った量`）で数える
//! - 世代：入り直す（flush）たびに上げる。違う世代の帰りは捨てる
//! - 響きを切る：flush に「切るか」を渡し、印を OR で足す。門を開けたあと最初に送るブロックに「切る」を付けて印を下ろす
//! - 曲の終わり：`eof` のあとも無音を送り続け、曲の終わり＋L まで返ってきて出力の輪へ移したら「押し出し済み」
//! - 帰りのブロックの異常を数える（プラグインの仕様 9章の1。開発台帳の B25）：抜けて無音で埋めた・形が合わず無音にした・
//!   「動かし直しで無音」の印・返るはずの無いもの。違う世代を捨てたもの（入り直すたびに出る）は数えない

use std::collections::VecDeque;

use super::output::OutputStream;
use super::plugin_link::{BlockHead, PluginLink};
use super::resample::{spread_stereo, StretchConverter};
use super::song_ring::{SongRing, RING_CHANNELS};
use super::sync::{follower_ratio, ms_to_ns, tuning, Clock, Gate, Pi, StreamTiming};
use super::watch::ReturnTally;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 開いて無音を流しながら、時刻を測っている（約200ms）
    Warming,
    /// 開いていて、門を開ける（鳴らすものが無い・一時停止中）
    Idle,
    /// 輪を空にしてもらっている
    Flushing,
    /// 門を開いて鳴らしている
    Running,
}

/// 倍率の決め直しの結果
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Control {
    /// まだ（間隔の前・記録が足りない）
    Skip,
    /// 倍率を決めた（ずれ ms）
    Adjusted(f64),
    /// ずれが大きいので入り直す（ずれ ms）
    Reenter(f64),
}

/// プラグインのある出力の、受け渡しの途中の様子（プラグインの仕様 3.4〜3.6）
struct PluginPath {
    /// 受け渡し。世代は `link.generation`（Lane をまたいで増やし続ける。付けたとき・入り直すたびに上げる）
    link: PluginLink,
    /// 次に送るブロックの通し番号（門を開けるたびに 0 から）
    seq: u64,
    /// 門を開いてから送ったフレーム（3.4 の `s`）
    sent: u64,
    /// 変換器が出して、まだ送っていない音（左右を交互に）と、それを出したときの倍率
    pending: Vec<f32>,
    pending_ratio: f64,
    /// 送って、返ってくるはずのブロック（通し番号, 送った所, フレーム数）。「捨てる」で送ったものは入れない
    inflight: VecDeque<(u64, u64, usize)>,
    /// 返ってきて出力の輪へ移した所（プラグインの出口のフレーム。送った量と同じ数え方）
    returned: u64,
    /// 曲の終わりのフレームを送った所（送った量で数える。曲の終わりが分かってから）
    end_sent: Option<u64>,
    /// 曲の終わり＋L まで返ってきて、出力の輪へ移した（3.6 の押し出し済み）
    pushed_out: bool,
    /// 頭の L のうち、境目のブロックで本体が捨てたフレーム
    head_dropped: u64,
    /// 門を開いてから出力の輪へ書いたフレーム（抜けた帰りの無音も含む。輪に残っている量と合わせて、コールバックが読んだ所を出す）
    pushed: u64,
    /// 受け取ったが、出力の輪の空きが足りずにまだ書き終えていない帰り（中身は `backbuf`）
    held: Option<BlockHead>,
    backbuf: Vec<f32>,
}

impl PluginPath {
    /// 付けるとき世代を1つ上げる（前の Lane が同じ受け渡しで送った分の帰りを、今の世代と取り違えない）
    fn new(mut link: PluginLink) -> Self {
        link.generation += 1;
        Self {
            link,
            seq: 0,
            sent: 0,
            pending: Vec::new(),
            pending_ratio: 1.0,
            inflight: VecDeque::new(),
            returned: 0,
            end_sent: None,
            pushed_out: false,
            head_dropped: 0,
            pushed: 0,
            held: None,
            backbuf: Vec::new(),
        }
    }

    fn generation(&self) -> u64 {
        self.link.generation
    }

    /// 門を開けるとき：数え直す（押し出し済みの印も下ろす）
    fn restart(&mut self) {
        self.seq = 0;
        self.sent = 0;
        self.pending.clear();
        self.inflight.clear();
        self.returned = 0;
        self.end_sent = None;
        self.pushed_out = false;
        self.head_dropped = 0;
        self.pushed = 0;
        self.held = None;
    }

    /// 入り直す：世代を上げる（前の世代の帰りは捨てる）
    fn new_generation(&mut self) {
        self.link.generation += 1;
        self.restart();
    }

    fn update_pushed_out(&mut self) {
        if let Some(e) = self.end_sent {
            if self.returned >= e + self.link.latency as u64 {
                self.pushed_out = true;
            }
        }
    }
}

pub struct Lane {
    pub stream: OutputStream,
    pub timing: StreamTiming,
    pub phase: Phase,
    conv: Option<StretchConverter>,
    song_rate: u32,
    /// 次に変換器へ入れる曲のフレーム
    feed_pos: i64,
    /// 次に出力の輪へ書くフレーム（出力のフレーム番号）
    w_abs: u64,
    /// `w_abs` のフレームで鳴る曲の位置
    next_out_pos: f64,
    skip_out: usize,
    pi: Pi,
    last_control_ns: u64,
    /// 門を開いたときの遅らせ量（曲のフレーム）
    delay_frames: f64,
    /// 門を開いた時刻（QPC ns）。これより前は、まだ鳴っていない
    gate_t_ns: f64,
    inbuf: Vec<f32>,
    outbuf: Vec<f32>,
    pushbuf: Vec<f32>,
    /// プラグインとの受け渡し（付いていなければ None）
    plugin: Option<PluginPath>,
    /// 次に門を開けたとき、最初に送るブロックで響きを切る（3.7。flush のたびに OR で足す）
    cut_next: bool,
    /// 門のフレーム
    k_start: u64,
    /// プラグインへ送る1ブロックの上限（出力のフレーム）
    block_max: usize,
    /// 帰りのブロックの異常の数え（9章の1。音声スレッドが1分ごとに `take_returns` で読む）
    returns: ReturnTally,
}

impl Lane {
    /// 作り直した Lane は、最初の門で響きを切る（3.7 の表「Lane を作り直す」）
    pub fn new(stream: OutputStream, link: Option<PluginLink>) -> Self {
        let rate = stream.rate;
        let block_max = (rate as u64 * tuning::PLUGIN_BLOCK_MS as u64 / 1000).max(1) as usize;
        Self {
            stream,
            timing: StreamTiming::new(rate),
            phase: Phase::Warming,
            conv: None,
            song_rate: 0,
            feed_pos: 0,
            w_abs: 0,
            next_out_pos: 0.0,
            skip_out: 0,
            pi: Pi::default(),
            last_control_ns: 0,
            delay_frames: 0.0,
            gate_t_ns: 0.0,
            inbuf: Vec::new(),
            outbuf: Vec::new(),
            pushbuf: Vec::new(),
            plugin: link.map(PluginPath::new),
            cut_next: true,
            k_start: 0,
            block_max,
            returns: ReturnTally::default(),
        }
    }

    /// 帰りのブロックの異常の数え（9章の1）を読んで 0 に戻す
    pub fn take_returns(&mut self) -> ReturnTally {
        std::mem::take(&mut self.returns)
    }

    /// プラグインを通すか（受け渡しが付いていて、そのレートが出力のレートと同じ）
    pub fn plugin_on(&self) -> bool {
        self.plugin.as_ref().is_some_and(|p| p.link.rate == self.stream.rate)
    }

    /// 受け渡しを付け替える（外すなら None）。入り直し、次の門で響きを切る
    pub fn set_link(&mut self, link: Option<PluginLink>) {
        self.plugin = link.map(PluginPath::new);
        self.flush(true);
    }

    /// 受け渡しを手放す（Lane を閉じるとき。枠が預かり、次の Lane に付け直す）
    pub fn take_link(&mut self) -> Option<PluginLink> {
        self.plugin.take().map(|p| p.link)
    }

    /// 付いている受け渡し（起こし役の合図を集めるため）
    pub fn link(&self) -> Option<&PluginLink> {
        self.plugin.as_ref().map(|p| &p.link)
    }

    /// 受け渡しが付いていて、その子が止まった（音声スレッドが外して素通りで入り直す。3.9）
    pub fn link_dead(&self) -> bool {
        self.plugin.as_ref().is_some_and(|p| !p.link.port.alive())
    }

    /// 次に門を開けたとき響きを切る印が立っている
    #[cfg(test)]
    pub fn cut_pending(&self) -> bool {
        self.cut_next
    }

    /// Running でプラグインを通していて、まだ押し出し済みでない（3.6。曲の終わりのログに使う。待ちはしない）
    pub fn push_out_missing(&self) -> bool {
        self.phase == Phase::Running && self.plugin_on() && !self.plugin.as_ref().is_some_and(|p| p.pushed_out)
    }

    /// コールバックの時刻の記録を取り込み、温まったら Idle へ。輪を空にし終えたら Idle へ
    pub fn poll(&mut self) {
        let t = &mut self.timing;
        self.stream.drain_timing(|r| t.add(r.frames_before, r.callback_ns, r.playback_ns));
        match self.phase {
            // 温まる途中で空にする要求を出していたら、それが済むまで待つ（済む前に書くと、書いた分まで空にされる）
            Phase::Warming if self.timing.ready() && self.stream.flush_done() => self.phase = Phase::Idle,
            Phase::Flushing if self.stream.flush_done() => {
                self.phase = if self.timing.ready() { Phase::Idle } else { Phase::Warming }
            }
            _ => {}
        }
    }

    /// 鳴らすのをやめ、輪を空にしてもらう（一時停止・シーク・曲の切り替え・入り直し）。
    /// `cut`：次に門を開けたとき響きを切るか（3.7 の表）。前の印に OR で足す（一時停止中にシークしたら、再開で切る）
    pub fn flush(&mut self, cut: bool) {
        self.cut_next |= cut;
        if let Some(p) = self.plugin.as_mut() {
            p.new_generation();
        }
        if matches!(self.phase, Phase::Running | Phase::Idle) {
            self.stream.request_flush();
            self.phase = Phase::Flushing;
        } else if self.phase == Phase::Warming {
            // 温まる途中でも、前の世代の予定は消す
            self.stream.request_flush();
        }
    }

    /// 時刻が飛んだ（スリープ明けなど）：測り直す。響きは切る（3.7）
    pub fn rewarm(&mut self) {
        self.flush(true);
        self.timing.reset();
        if self.phase != Phase::Flushing {
            self.phase = Phase::Warming;
        }
    }

    /// 門を開く（13.1 の6）。`gate.k_start` のフレームから、曲の `gate.song_start` を鳴らす
    pub fn arm(&mut self, gate: Gate, song_rate: u32, delay_frames: f64, now_ns: u64) -> bool {
        if self.phase != Phase::Idle {
            return false;
        }
        let out_rate = self.stream.rate;
        let reuse = self.conv.as_ref().is_some_and(|c| c.matches(song_rate, out_rate));
        if reuse {
            if let Some(c) = self.conv.as_mut() {
                c.reset();
            }
        } else {
            self.conv = StretchConverter::new(song_rate, out_rate);
        }
        let Some(conv) = self.conv.as_ref() else {
            return false;
        };
        self.song_rate = song_rate;
        self.skip_out = conv.output_delay();
        self.feed_pos = gate.song_start.round() as i64;
        self.next_out_pos = self.feed_pos as f64;
        self.w_abs = gate.k_start;
        self.delay_frames = delay_frames;
        self.gate_t_ns = gate.t_start_ns;
        self.pi.reset();
        self.last_control_ns = now_ns;
        self.stream.set_base(gate.k_start);
        self.k_start = gate.k_start;
        if let Some(p) = self.plugin.as_mut() {
            p.restart();
        }
        if !self.plugin_on() {
            // プラグインを通さない門では、切る相手がいない
            self.cut_next = false;
        }
        self.phase = Phase::Running;
        true
    }

    pub fn ratio(&self) -> f64 {
        self.conv.as_ref().map(|c| c.ratio()).unwrap_or(1.0)
    }

    /// 次に読む曲のフレーム（これより前は、この出力はもう読まない）
    pub fn feed_pos(&self) -> Option<i64> {
        (self.phase == Phase::Running).then_some(self.feed_pos)
    }

    /// 曲の側の輪から読んで、出力の輪へ書けるだけ書く。プラグインを通す出力は、送る・受け取る
    pub fn fill(&mut self, ring: &SongRing) {
        if self.phase != Phase::Running || ring.rate() != self.song_rate {
            return;
        }
        if self.plugin_on() {
            self.fill_plugin(ring);
            return;
        }
        let ch = self.stream.channels.max(1);
        let Some(conv) = self.conv.as_mut() else { return };
        // 1回の呼び出しで書きすぎない（命令への反応を遅らせないため）
        for _ in 0..16 {
            if self.stream.free_frames() < conv.output_frames_max() + 1 {
                return;
            }
            let need = conv.input_frames_next();
            if !ring.available(self.feed_pos, need) {
                return;
            }
            ring.read(self.feed_pos, need, &mut self.inbuf);
            self.outbuf.clear();
            let ratio = conv.ratio();
            let (used, produced) = conv.process(&self.inbuf, &mut self.outbuf);
            if used == 0 {
                return;
            }
            self.feed_pos += used as i64;
            let skip = self.skip_out.min(produced);
            self.skip_out -= skip;
            let frames = produced - skip;
            if frames == 0 {
                continue;
            }
            self.pushbuf.clear();
            spread_stereo(&self.outbuf[skip * RING_CHANNELS..produced * RING_CHANNELS], ch, &mut self.pushbuf);
            let pushed = self.stream.push(&self.pushbuf) / ch;
            self.w_abs += pushed as u64;
            self.next_out_pos += pushed as f64 / ratio;
        }
    }

    /// プラグインを通す出力：帰りを出力の輪へ移し、先に書く量の上限まで送る
    fn fill_plugin(&mut self, ring: &SongRing) {
        self.pull_back();
        let limit = (self.stream.rate as u64 * tuning::PLUGIN_AHEAD_MS / 1000) as i64;
        let end = ring.end_frame();
        // 1回の呼び出しで送りすぎない（命令への反応を遅らせないため）
        for _ in 0..16 {
            let Some(p) = self.plugin.as_mut() else { return };
            if p.pending.is_empty() {
                // 先に書く量 ＝ (k_start + 送った量 − L) − コールバックが次に読むフレーム
                //            ＝ 送った量 − L − 出力の輪へ書いた量 ＋ 輪に残っている量
                // （返ってきてまだ読まれていない量と、子の中の量の合計。頭の L を通している間は負）。
                // コールバックが次に読むフレーム ＝ k_start ＋ 書いた量 − 残っている量。門の前はコールバックが読まないので k_start。
                // 「今鳴っているフレーム」（timing.frame_at）から数えない：コールバックはそれよりデバイスの受け渡しの箱の分だけ
                // 先を読む（仮想ケーブルの実測で 51〜61ms）。上限がそれより小さいと、上限まで送っても輪が空になる（開発台帳の B13）
                let queued = self.stream.capacity_frames().saturating_sub(self.stream.free_frames()) as i64;
                let ahead = p.sent as i64 - p.link.latency as i64 - p.pushed as i64 + queued;
                if ahead >= limit {
                    break;
                }
                let Some(conv) = self.conv.as_mut() else { return };
                let need = conv.input_frames_next();
                // 曲の輪は、読み切ったあと終わりより後を無音として読める：eof のあとも送り続ける（押し出し。3.6）
                if !ring.available(self.feed_pos, need) {
                    break;
                }
                ring.read(self.feed_pos, need, &mut self.inbuf);
                let ratio = conv.ratio();
                let (used, produced) = conv.process(&self.inbuf, &mut p.pending);
                if used == 0 {
                    break;
                }
                self.feed_pos += used as i64;
                let skip = self.skip_out.min(produced);
                self.skip_out -= skip;
                p.pending.drain(..skip * RING_CHANNELS);
                p.pending_ratio = ratio;
                if p.pending.is_empty() {
                    continue;
                }
            }
            if !self.send_pending(end) {
                break;
            }
        }
        self.pull_back();
        if let Some(p) = self.plugin.as_mut() {
            p.update_pushed_out();
        }
    }

    /// 変換器の出した分を、10ms までのブロックに区切って送る。全部送れたら true（行きがいっぱいなら残して false）
    fn send_pending(&mut self, end: Option<i64>) -> bool {
        let block_max = self.block_max;
        let Some(p) = self.plugin.as_mut() else { return false };
        let latency = p.link.latency as u64;
        let total = p.pending.len() / RING_CHANNELS;
        let mut off = 0usize;
        let mut all = true;
        while off < total {
            let f = (total - off).min(block_max);
            // 丸ごと頭の L に入るブロックは、処理だけさせて返させない
            let discard = p.sent + f as u64 <= latency;
            let head = BlockHead { seq: p.seq, generation: p.generation(), frames: f as u32, cut: self.cut_next, discard, silent: false };
            if !p.link.port.send(head, &p.pending[off * RING_CHANNELS..(off + f) * RING_CHANNELS]) {
                all = false;
                break;
            }
            self.cut_next = false;
            if !discard {
                p.inflight.push_back((p.seq, p.sent, f));
            }
            let pos0 = self.next_out_pos;
            let pos1 = pos0 + f as f64 / p.pending_ratio;
            // 曲の終わりのフレームを送った所（押し出しの終わりは、ここ＋L）
            if let (None, Some(e)) = (p.end_sent, end) {
                let e = e as f64;
                if pos0 >= e {
                    p.end_sent = Some(p.sent);
                } else if pos1 >= e {
                    let into = ((e - pos0) * p.pending_ratio).ceil().clamp(0.0, f as f64) as u64;
                    p.end_sent = Some(p.sent + into);
                }
            }
            p.seq += 1;
            p.sent += f as u64;
            self.next_out_pos = pos1;
            self.w_abs = self.k_start + p.sent;
            off += f;
        }
        p.pending.drain(..off * RING_CHANNELS);
        all
    }

    /// 帰りを受け取り、頭の L を捨てて、左右の振り分けをして出力の輪へ書く。
    /// 違う世代は捨てる。抜けたブロックは無音で埋め（鳴る位置をずらさない）、形の合わないものは無音にする。
    /// **書く前に出力の輪の空きを見る**（無音で埋める分も）。足りなければ、受け取った帰りを `held` に残して次の呼び出しに回す。
    /// だから `returned`・送った所の数え方と、出力の輪に書いた中身はずれない
    fn pull_back(&mut self) {
        let block_max = self.block_max;
        let Some(p) = self.plugin.as_mut() else { return };
        let latency = p.link.latency as u64;
        for _ in 0..256 {
            let head = match p.held {
                Some(h) => h,
                None => {
                    if self.stream.free_frames() < block_max + 1 {
                        break;
                    }
                    let Some(h) = p.link.port.recv(&mut p.backbuf) else { break };
                    if h.generation != p.link.generation {
                        continue;
                    }
                    p.held = Some(h);
                    h
                }
            };
            let Some(&(seq, pos, f)) = p.inflight.front() else {
                p.held = None; // 返るはずの無いもの（捨てる）
                self.returns.unexpected += 1;
                continue;
            };
            if seq > head.seq {
                p.held = None; // 返るはずの無いもの（捨てる）
                self.returns.unexpected += 1;
                continue;
            }
            // 頭の L より前は書かない。書く分だけの空きが要る
            let write = f - latency.saturating_sub(pos).min(f as u64) as usize;
            if self.stream.free_frames() < write {
                break; // 次の呼び出しで続ける（held と inflight はそのまま）
            }
            p.inflight.pop_front();
            let ok = seq == head.seq && head.frames as usize == f && p.backbuf.len() == f * RING_CHANNELS;
            let data = if ok { Some(&p.backbuf[..]) } else { None };
            let (skipped, wrote) = push_returned(&mut self.stream, &mut self.pushbuf, &mut self.outbuf, data, pos, f, latency);
            // 9章の1：抜けた（後ろのブロックが先に来た）・形が合わない、で無音にしたもの。「動かし直しで無音」の印
            if seq != head.seq {
                self.returns.missing += 1;
            } else if !ok {
                self.returns.malformed += 1;
            } else if head.silent {
                self.returns.restarting += 1;
            }
            if !ok {
                self.returns.silenced_frames += wrote;
            }
            p.head_dropped += skipped;
            p.pushed += wrote;
            p.returned = pos + f as u64;
            if seq == head.seq {
                p.held = None;
            }
        }
    }

    /// 門を開いた時刻を過ぎて、鳴っている
    pub fn started(&self, now_ns: u64) -> bool {
        self.phase == Phase::Running && now_ns as f64 >= self.gate_t_ns
    }

    /// 時刻 `t_ns` にこの出力で鳴っている曲の位置（基準の出力が時計を決めるときに使う）。門より前は None
    pub fn song_pos_at(&self, t_ns: f64) -> Option<f64> {
        if self.phase != Phase::Running || t_ns < self.gate_t_ns {
            return None;
        }
        let k = self.timing.frame_at(t_ns)?;
        Some(self.next_out_pos - (self.w_abs as f64 - k) / self.ratio())
    }

    /// 基準の出力の時計の速さ（曲のフレーム / ns）
    pub fn song_speed(&self) -> f64 {
        1.0 / (self.ratio() * self.timing.ns_per_frame())
    }

    /// 基準になった：伸び縮みをやめる（名目の倍率）
    pub fn become_reference(&mut self) {
        if let Some(c) = self.conv.as_mut() {
            let n = c.nominal();
            c.set_ratio(n);
        }
        self.pi.reset();
    }

    /// 追う側：約100ms ごとに倍率を決め直す（13.1 の4）
    pub fn control(&mut self, now_ns: u64, clock: &Clock) -> Control {
        if self.phase != Phase::Running || !clock.running() {
            return Control::Skip;
        }
        let dt_ns = now_ns.saturating_sub(self.last_control_ns);
        if dt_ns < ms_to_ns(tuning::CONTROL_INTERVAL_MS) {
            return Control::Skip;
        }
        self.last_control_ns = now_ns;
        let Some(t_w) = self.timing.time_of_frame(self.w_abs as f64) else {
            return Control::Skip;
        };
        let target = clock.pos_at(t_w) - self.delay_frames;
        let err_ms = (self.next_out_pos - target) * 1000.0 / self.song_rate.max(1) as f64;
        if err_ms.abs() > tuning::REENTRY_MS {
            return Control::Reenter(err_ms);
        }
        let adj = self.pi.update(err_ms, dt_ns as f64 / 1e9);
        let ns_per_frame = self.timing.ns_per_frame();
        if let Some(c) = self.conv.as_mut() {
            let r = follower_ratio(clock.speed(), ns_per_frame, adj, c.nominal());
            c.set_ratio(r);
        }
        Control::Adjusted(err_ms)
    }
}

/// 返ってきたブロック1つ（`data` が None なら無音）を出力の輪へ書く。プラグインの出口のフレーム `pos` から `f` フレームのうち、
/// 頭の L（`latency`）より前は捨てる。（捨てたフレーム数, 輪へ書いたフレーム数）を返す
fn push_returned(
    stream: &mut OutputStream,
    pushbuf: &mut Vec<f32>,
    silence: &mut Vec<f32>,
    data: Option<&[f32]>,
    pos: u64,
    f: usize,
    latency: u64,
) -> (u64, u64) {
    let skip = latency.saturating_sub(pos).min(f as u64) as usize;
    let mut wrote = 0;
    if skip < f {
        let src: &[f32] = match data {
            Some(d) => &d[skip * RING_CHANNELS..f * RING_CHANNELS],
            None => {
                silence.clear();
                silence.resize((f - skip) * RING_CHANNELS, 0.0);
                &silence[..]
            }
        };
        pushbuf.clear();
        let ch = stream.channels.max(1);
        spread_stereo(src, ch, pushbuf);
        wrote = (stream.push(pushbuf) / ch) as u64;
    }
    (skip as u64, wrote)
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の `audio::lane`。デバイスは開かない（`OutputStream::test_pair`）。
    //! 子の代わりに、同じ処理の中で L だけ遅らせ、減衰する繰り返しを足す偽物（`plugin_link::fake`）を使う。
    //! 曲の輪のフレーム n の値は、左 n・右 −n（曲と出力のレートが同じなので、変換器はそのまま通す）
    use super::*;
    use crate::audio::output::TestSink;
    use crate::audio::plugin_link::fake;
    use std::sync::{Arc, Mutex};

    const RATE: u32 = 48_000;
    /// 出力のフレーム 0 が鳴る時刻
    const T0: u64 = 1_000_000_000;
    /// 今（出力のフレーム 48,000）
    const NOW: u64 = 2_000_000_000;
    /// 門のフレーム（今から 80ms 先）
    const K: u64 = 48_000 + 3_840;
    const LIMIT: u64 = RATE as u64 * tuning::PLUGIN_AHEAD_MS / 1000;

    fn ns_of(frame: u64) -> u64 {
        T0 + frame * 1_000_000_000 / RATE as u64
    }

    /// 温まって、門を開ける Lane
    fn ready_lane(link: Option<PluginLink>) -> (Lane, TestSink) {
        let (stream, mut sink) = OutputStream::test_pair(RATE, 2);
        sink.feed_timing(T0, 100);
        let mut lane = Lane::new(stream, link);
        lane.poll();
        assert_eq!(lane.phase, Phase::Idle);
        (lane, sink)
    }

    fn plugin_lane(latency: usize, echo_gain: f32) -> (Lane, TestSink, Arc<Mutex<fake::FakeState>>) {
        let (link, st) = fake::link(RATE, latency, 4_800, echo_gain);
        let (lane, sink) = ready_lane(Some(link));
        (lane, sink, st)
    }

    /// 曲の頭から `len` フレームの曲（`eof` なら読み切った印つき）
    fn song(len: i64, eof: bool) -> SongRing {
        let mut r = SongRing::new(RATE, 0);
        let v: Vec<f32> = (0..len).flat_map(|n| [n as f32, -(n as f32)]).collect();
        assert_eq!(r.push(&v), len as usize);
        if eof {
            r.set_eof();
        }
        r
    }

    fn gate(k: u64, song_start: f64) -> Gate {
        Gate { k_start: k, t_start_ns: ns_of(k) as f64, song_start }
    }

    fn arm(lane: &mut Lane, song_start: f64) {
        assert!(lane.arm(gate(K, song_start), RATE, 0.0, NOW));
    }

    fn pump(lane: &mut Lane, ring: &SongRing, times: usize) {
        for _ in 0..times {
            lane.fill(ring);
        }
    }

    fn sent(lane: &Lane) -> u64 {
        lane.plugin.as_ref().unwrap().sent
    }

    /// 偽物が「捨てる」で受け取ったフレームの合計
    fn discarded(st: &Arc<Mutex<fake::FakeState>>) -> u64 {
        st.lock().unwrap().sent.iter().filter(|h| h.discard).map(|h| h.frames as u64).sum()
    }

    /// `song_start` の音が門のフレームで鳴る（L が 0・1・480・1000・0.5 秒ぶん。プラグインの無い出力も同じ）。
    /// 頭の L を「捨てる」で返させない分と、境目のブロックで本体が捨てる分の合計が L
    #[test]
    fn song_start_sounds_at_the_gate_frame() {
        let ring = song(100_000, false);
        let (mut plain, mut psink) = ready_lane(None);
        arm(&mut plain, 10_000.0);
        pump(&mut plain, &ring, 4);
        assert_eq!(psink.base(), Some(K));
        let out = psink.drain();
        assert_eq!(&out[..4], &[10_000.0, -10_000.0, 10_001.0, -10_001.0]);
        for latency in [0usize, 1, 480, 1_000, 24_000] {
            let (mut lane, mut sink, st) = plugin_lane(latency, 0.0);
            arm(&mut lane, 10_000.0);
            pump(&mut lane, &ring, 8);
            assert_eq!(sink.base(), Some(K));
            let out = sink.drain();
            assert!(out.len() >= 2 * LIMIT as usize, "L {latency}: only {} frames came back", out.len() / 2);
            for (i, fr) in out.chunks(2).enumerate() {
                assert_eq!(fr, &[10_000.0 + i as f32, -(10_000.0 + i as f32)], "L {latency}: frame {i}");
            }
            let dropped = lane.plugin.as_ref().unwrap().head_dropped;
            assert_eq!(discarded(&st) + dropped, latency as u64, "L {latency}");
            // ブロックは 10ms まで
            assert!(st.lock().unwrap().sent.iter().all(|h| h.frames as usize <= 480 && h.frames > 0));
        }
    }

    /// 先に書く量：プラグインのある出力は上限（50ms）で止まる。数えるのはコールバックが次に読む所から（開発台帳の B13）。
    /// 門の前はコールバックが読まないので k_start から。コールバックが読めば、そのぶんだけ先へ送る。
    /// プラグインの無い出力は今どおり出力の輪（0.5 秒）まで書く
    #[test]
    fn ahead_is_capped_and_counted_from_the_gate() {
        let ring = song(100_000, false);
        let chunk = 2 * STRETCH_MAX;
        let (mut lane, mut sink, _st) = plugin_lane(480, 0.0);
        arm(&mut lane, 0.0);
        // 門より前：k_start から数える
        pump(&mut lane, &ring, 50);
        let ahead = sent(&lane) - 480;
        assert!(ahead >= LIMIT && ahead < LIMIT + chunk, "ahead {ahead}");
        // 何回呼んでも増えない
        let before = sent(&lane);
        pump(&mut lane, &ring, 50);
        assert_eq!(sent(&lane), before);
        // コールバックが門から 20ms ぶん読んだ：そのぶん先へ
        assert_eq!(sink.read(960).len(), 960 * 2);
        pump(&mut lane, &ring, 50);
        let ahead = sent(&lane) as i64 - 480 - 960;
        assert!(ahead >= LIMIT as i64 && ahead < (LIMIT + chunk) as i64, "ahead {ahead}");
        // 頭の L を通している間（送った量 < L）は止まらない
        let (mut big, _s2, _st2) = plugin_lane(24_000, 0.0);
        arm(&mut big, 0.0);
        pump(&mut big, &ring, 50);
        assert!(sent(&big) >= 24_000 + LIMIT, "sent {}", sent(&big));
        // プラグインの無い出力：今どおり
        let (mut plain, psink) = ready_lane(None);
        arm(&mut plain, 0.0);
        pump(&mut plain, &ring, 50);
        assert!(psink.frames() > 22_000, "plain wrote {}", psink.frames());
    }

    /// 変換器が1回に出す量の上限（同じレートなので約 1024 フレーム）
    const STRETCH_MAX: u64 = 1_100;

    /// 「送った所」で出したずれと鳴っている位置が、偽物の有無で同じ
    #[test]
    fn drift_from_the_sent_position_matches_the_plain_output() {
        let ring = song(100_000, false);
        let (mut plain, _ps) = ready_lane(None);
        let (mut lane, _s, _st) = plugin_lane(480, 0.3);
        arm(&mut plain, 10_000.0);
        arm(&mut lane, 10_000.0);
        pump(&mut plain, &ring, 8);
        pump(&mut lane, &ring, 8);
        // 送った所（k_start + s）で数えている：書いた所（返ってきた所）ではない
        assert_eq!(lane.w_abs, K + sent(&lane));
        let mut clock = Clock::new(RATE, 0.0);
        clock.start_at(ns_of(K), 10_000.0);
        let t = ns_of(K + 100) as f64;
        let (a, b) = (plain.song_pos_at(t).unwrap(), lane.song_pos_at(t).unwrap());
        assert!((a - b).abs() < 1e-6 && (a - 10_100.0).abs() < 0.01, "{a} {b}");
        let now = NOW + ms_to_ns(tuning::CONTROL_INTERVAL_MS);
        let (Control::Adjusted(ea), Control::Adjusted(eb)) = (plain.control(now, &clock), lane.control(now, &clock)) else {
            panic!("no control");
        };
        assert!((ea - eb).abs() < 1e-3 && ea.abs() < 0.05, "{ea} {eb}");
        // 時計が 30ms ずれていれば、どちらも同じだけずれを出して入り直す
        let mut off = clock;
        off.start_at(ns_of(K), 10_000.0 + 1_440.0);
        let now = now + ms_to_ns(tuning::CONTROL_INTERVAL_MS);
        let (Control::Reenter(ea), Control::Reenter(eb)) = (plain.control(now, &off), lane.control(now, &off)) else {
            panic!("no re-entry");
        };
        assert!((ea - eb).abs() < 0.1, "{ea} {eb}");
    }

    /// 曲の終わり：eof のあとも無音を送り続け、曲の終わり＋L まで返ってきたら押し出し済み。
    /// 曲の最後のフレームがプラグインの無い出力と同じフレームで鳴り、欠けない（L が 0・480・0.5 秒ぶん）。
    /// ふだんは、曲の最後のフレームが鳴る時刻より前に押し出し済みになる
    #[test]
    fn end_is_pushed_out_and_the_last_frame_is_not_lost() {
        let ring = song(20_000, true);
        let last = 9_999usize; // 曲の最後のフレーム（19,999）の、門からの位置
        let run = |link: Option<PluginLink>| -> (Vec<f32>, Option<u64>, Lane) {
            let (mut lane, mut sink) = ready_lane(link);
            arm(&mut lane, 10_000.0);
            let mut out = vec![];
            let mut done_at = None;
            for step in 0..200u64 {
                let frame = K - 3_840 + step * 480;
                // コールバックは門から 10ms（480 フレーム）ずつ読む（先に書く量はコールバックが読んだ所から数える。開発台帳の B13）
                if frame >= K {
                    out.extend(sink.read(480));
                }
                lane.fill(&ring);
                if done_at.is_none() && lane.plugin.as_ref().is_some_and(|p| p.pushed_out) {
                    done_at = Some(frame);
                }
            }
            (out, done_at, lane)
        };
        let (plain, _, _) = run(None);
        assert_eq!(&plain[last * 2..last * 2 + 4], &[19_999.0, -19_999.0, 0.0, 0.0]);
        for latency in [0usize, 480, 24_000] {
            let (link, _st) = fake::link(RATE, latency, 4_800, 0.0);
            let (out, done_at, lane) = run(Some(link));
            let done_at = done_at.unwrap_or_else(|| panic!("L {latency}: never pushed out"));
            assert!(done_at <= K + last as u64, "L {latency}: pushed out at {done_at}, after the last frame was due");
            assert!(out.len() / 2 > last + 1, "L {latency}: only {} frames", out.len() / 2);
            for (i, fr) in out[..(last + 1) * 2].chunks(2).enumerate() {
                assert_eq!(fr[0], 10_000.0 + i as f32, "L {latency}: frame {i}");
            }
            assert_eq!(&out[(last + 1) * 2..(last + 2) * 2], &[0.0, 0.0], "L {latency}");
            let p = lane.plugin.as_ref().unwrap();
            assert_eq!(p.end_sent, Some(10_000));
            assert!(p.sent >= 10_000 + latency as u64, "L {latency}: sent {}", p.sent);
            assert!(!lane.push_out_missing());
        }
    }

    /// 押し出し済みの印は、flush と門を開けるたびに下りる（前の曲・前の位置の印が残らない）
    #[test]
    fn push_out_mark_is_cleared_by_flush_and_gate() {
        let ring = song(2_000, true);
        let (mut lane, mut sink, _st) = plugin_lane(480, 0.0);
        arm(&mut lane, 0.0);
        for _ in 0..40 {
            lane.fill(&ring);
            sink.drain();
        }
        assert!(lane.plugin.as_ref().unwrap().pushed_out);
        lane.flush(false);
        assert!(!lane.plugin.as_ref().unwrap().pushed_out);
        sink.ack_flush();
        lane.poll();
        // 門を開けたときも下ろす（flush の後でも、印を数え直す）
        lane.plugin.as_mut().unwrap().pushed_out = true;
        arm(&mut lane, 0.0);
        assert!(!lane.plugin.as_ref().unwrap().pushed_out);
        assert!(lane.push_out_missing());
    }

    /// 「切る」印：作り直した Lane は最初の門で切る。門を開けたあと最初に送るブロックにだけ付き、印は下りる。
    /// flush のたびに OR で足す（切らない flush で消えない）。プラグインの無い門では下ろす
    #[test]
    fn cut_goes_on_the_first_block_after_the_gate() {
        let ring = song(100_000, false);
        let (mut lane, mut sink, st) = plugin_lane(0, 0.0);
        assert!(lane.cut_pending());
        let first_of = |st: &Arc<Mutex<fake::FakeState>>, gen: u64| -> Vec<bool> {
            st.lock().unwrap().sent.iter().filter(|h| h.generation == gen).map(|h| h.cut).collect()
        };
        arm(&mut lane, 0.0);
        pump(&mut lane, &ring, 2);
        let gen = lane.plugin.as_ref().unwrap().generation();
        let cuts = first_of(&st, gen);
        assert!(cuts.len() > 2 && cuts[0] && !cuts[1..].iter().any(|c| *c), "{cuts:?}");
        assert!(!lane.cut_pending());
        // 切らない flush（一時停止・入り直し）
        lane.flush(false);
        assert!(!lane.cut_pending());
        sink.ack_flush();
        lane.poll();
        arm(&mut lane, 0.0);
        pump(&mut lane, &ring, 1);
        let gen = lane.plugin.as_ref().unwrap().generation();
        assert!(!first_of(&st, gen)[0]);
        // 切る flush のあとに切らない flush（一時停止中のシーク → …）：OR で残る
        lane.flush(true);
        sink.ack_flush();
        lane.poll();
        lane.flush(false);
        assert!(lane.cut_pending());
        sink.ack_flush();
        lane.poll();
        arm(&mut lane, 0.0);
        pump(&mut lane, &ring, 1);
        let gen = lane.plugin.as_ref().unwrap().generation();
        assert!(first_of(&st, gen)[0]);
        assert_eq!(st.lock().unwrap().cuts, 2);
        // スリープ明けの付け直しは切る
        lane.rewarm();
        assert!(lane.cut_pending());
        // プラグインの無い門では下ろす
        let (mut plain, _ps) = ready_lane(None);
        assert!(plain.cut_pending());
        arm(&mut plain, 0.0);
        assert!(!plain.cut_pending());
    }

    /// 世代：入り直す前に送ったブロックが遅れて返ってきても捨てる（新しい門の頭に前の音が混ざらない）
    #[test]
    fn blocks_from_an_old_generation_are_dropped() {
        let ring = song(100_000, false);
        let (mut lane, mut sink, st) = plugin_lane(480, 0.0);
        st.lock().unwrap().hold = true;
        arm(&mut lane, 50_000.0);
        pump(&mut lane, &ring, 4);
        assert!(st.lock().unwrap().queued() > 0);
        lane.flush(true);
        sink.ack_flush();
        lane.poll();
        {
            let mut s = st.lock().unwrap();
            s.hold = false;
            s.process_all();
        }
        arm(&mut lane, 10_000.0);
        pump(&mut lane, &ring, 4);
        let out = sink.drain();
        assert!(out.len() > 2 * 1_000);
        assert_eq!(&out[..2], &[10_000.0, -10_000.0]);
        for (i, fr) in out.chunks(2).enumerate() {
            assert_eq!(fr[0], 10_000.0 + i as f32, "frame {i}");
        }
    }

    /// 偽物の繰り返し（響き）は、切ると消える。切らないと前の音の繰り返しが残る
    #[test]
    fn echo_survives_without_cut_and_is_cleared_by_cut() {
        let ring = song(100_000, false);
        let echo_of = |cut: bool| -> f32 {
            let (mut lane, mut sink, _st) = plugin_lane(0, 0.5);
            arm(&mut lane, 10_000.0);
            for _ in 0..20 {
                lane.fill(&ring);
                sink.drain();
            }
            lane.flush(cut);
            sink.ack_flush();
            lane.poll();
            arm(&mut lane, 90_000.0);
            let mut out = vec![];
            for _ in 0..20 {
                lane.fill(&ring);
                out.extend(sink.drain());
            }
            // 繰り返しの間隔（4,800 フレーム）のあとの1フレームから、新しい音を引いた残り
            out[4_800 * 2] - (90_000.0 + 4_800.0) - 0.5 * 90_000.0
        };
        assert_eq!(echo_of(true), 0.0);
        assert!(echo_of(false) > 1.0);
    }

    /// 受け渡しのレートが出力のレートと違えば使わない（今と同じ道）。行きがいっぱいなら止まり、空けば続ける
    #[test]
    fn mismatched_rate_is_ignored_and_a_full_port_waits() {
        let ring = song(100_000, false);
        let (link, _st) = fake::link(44_100, 480, 4_800, 0.0);
        let (mut lane, sink) = ready_lane(Some(link));
        assert!(!lane.plugin_on());
        arm(&mut lane, 0.0);
        pump(&mut lane, &ring, 50);
        assert!(sink.frames() > 22_000);
        assert!(!lane.push_out_missing());
        let (mut lane, mut sink, st) = plugin_lane(0, 0.0);
        {
            let mut s = st.lock().unwrap();
            s.hold = true;
            s.capacity = 3;
        }
        arm(&mut lane, 0.0);
        pump(&mut lane, &ring, 10);
        assert_eq!(st.lock().unwrap().sent.len(), 3);
        {
            let mut s = st.lock().unwrap();
            s.hold = false;
            s.process_all();
        }
        pump(&mut lane, &ring, 10);
        let out = sink.drain();
        for (i, fr) in out.chunks(2).enumerate() {
            assert_eq!(fr[0], i as f32, "frame {i}");
        }
        assert!(out.len() / 2 >= LIMIT as usize);
    }

    /// 世代は Lane をまたいで増やし続ける：前の Lane が送って子の中に残っていた分が、作り直した Lane に遅れて返っても捨てる
    /// （前の Lane が一度も入り直さずに閉じた場合も）
    #[test]
    fn generation_survives_a_new_lane() {
        let ring = song(100_000, false);
        let (mut old, _osink, st) = plugin_lane(480, 0.0);
        st.lock().unwrap().hold_back = true;
        arm(&mut old, 50_000.0);
        pump(&mut old, &ring, 4);
        let old_gen = old.plugin.as_ref().unwrap().generation();
        assert!(!st.lock().unwrap().back.is_empty(), "nothing waiting to come back");
        // 閉じる（flush しない）→ 同じ受け渡しを新しい Lane に付ける
        let link = old.take_link().unwrap();
        let (mut lane, mut sink) = ready_lane(Some(link));
        assert!(lane.plugin.as_ref().unwrap().generation() > old_gen);
        arm(&mut lane, 10_000.0);
        pump(&mut lane, &ring, 4);
        st.lock().unwrap().hold_back = false;
        pump(&mut lane, &ring, 4);
        let out = sink.drain();
        assert!(out.len() > 2 * 1_000);
        for (i, fr) in out.chunks(2).enumerate() {
            assert_eq!(fr[0], 10_000.0 + i as f32, "frame {i}");
        }
    }

    /// 帰りが複数ブロック抜け、出力の輪の空きが1ブロックぶんしかない：書けるだけ書いて残りは次の呼び出しへ回す。
    /// 輪の中身・返ってきた所・送った所の数え方がずれない（抜けた所は無音、ほかは曲のその位置の音）
    #[test]
    fn missing_returns_wait_for_room_in_the_output_ring() {
        let ring = song(100_000, false);
        let (mut lane, mut sink, st) = plugin_lane(0, 0.0);
        {
            let mut s = st.lock().unwrap();
            s.hold_back = true;
            s.drop_seqs = vec![0, 1, 2];
        }
        arm(&mut lane, 10_000.0);
        pump(&mut lane, &ring, 4);
        let sizes: Vec<usize> = st.lock().unwrap().sent.iter().map(|h| h.frames as usize).collect();
        assert!(sizes.len() > 4, "{sizes:?}");
        // 出力の輪を、空きが 1 ブロック＋1 フレームになるまで埋める（コールバックが止まっている）
        let free = lane.stream.free_frames();
        let junk = free - (lane.block_max + 1);
        lane.stream.push(&vec![-1.0f32; junk * 2]);
        st.lock().unwrap().hold_back = false;
        lane.fill(&ring);
        let p = lane.plugin.as_ref().unwrap();
        // 抜けた seq 0 の無音だけ書けた。seq 1 の無音は入らないので、受け取った seq 3 は持ったまま
        assert_eq!(p.returned, sizes[0] as u64);
        assert!(p.held.is_some());
        assert_eq!(sink.frames(), junk + sizes[0]);
        // コールバックが進んだ：続きを書く
        let mut out = sink.drain();
        out.drain(..junk * 2);
        for _ in 0..8 {
            lane.fill(&ring);
            out.extend(sink.drain());
        }
        let p = lane.plugin.as_ref().unwrap();
        assert!(p.held.is_none());
        assert_eq!(out.len() / 2, p.returned as usize, "the ring and the count disagree");
        let gap: usize = sizes[..3].iter().sum();
        for (i, fr) in out.chunks(2).enumerate() {
            let want = if i < gap { 0.0 } else { 10_000.0 + i as f32 };
            assert_eq!(fr[0], want, "frame {i}");
        }
    }

    /// 9章の1（開発台帳の B25）：帰りのブロックの異常を数える。抜けた（後ろが先に来た）・形が合わない・「動かし直しで無音」の印・
    /// 返るはずの無いもの（もう過ぎた通し番号）。違う世代の帰り（入り直すたびに出る）は数えない。読むと 0 に戻る
    #[test]
    fn return_anomalies_are_counted() {
        let ring = song(100_000, false);
        let (mut lane, _sink, st) = plugin_lane(0, 0.0);
        {
            let mut s = st.lock().unwrap();
            s.hold_back = true;
            s.drop_seqs = vec![1];
        }
        arm(&mut lane, 10_000.0);
        pump(&mut lane, &ring, 4);
        let sizes: Vec<u64> = st.lock().unwrap().sent.iter().map(|h| h.frames as u64).collect();
        assert!(sizes.len() > 4, "{sizes:?}");
        {
            let mut s = st.lock().unwrap();
            for (h, _) in s.back.iter_mut() {
                // seq 2：子が動かし直し中で無音にした印。seq 3：フレーム数を1つ少なく申告した（形が合わない）
                if h.seq == 2 {
                    h.silent = true;
                }
                if h.seq == 3 {
                    h.frames -= 1;
                }
            }
            let first = s.back.front().cloned().unwrap();
            assert_eq!(first.0.seq, 0);
            // 前の世代の帰り（数えない）と、もう過ぎた seq 0 がもう一度（返るはずの無いもの）
            let mut stale = first.clone();
            stale.0.generation = 0;
            s.back.push_front(stale);
            s.back.push_back(first);
            s.hold_back = false;
        }
        assert_eq!(lane.take_returns(), ReturnTally::default());
        lane.fill(&ring);
        assert_eq!(
            lane.take_returns(),
            ReturnTally { missing: 1, malformed: 1, silenced_frames: sizes[1] + sizes[3], restarting: 1, unexpected: 1 }
        );
        assert_eq!(lane.take_returns(), ReturnTally::default());
    }

    /// 開発台帳の B13：デバイスのコールバックは、今鳴っているフレームより先を読む（WASAPI の受け渡しの箱の分。仮想ケーブルの実測で
    /// 51〜61ms・中央値 52ms。下の `measure_callback_lead_on_a_device`）。コールバックの中身は本物（`Renderer`）で、
    /// 10ms（480 フレーム）ごとに「鳴っているフレーム＋lead」までを書く。音声スレッドは 2ms ごとに起きる（起こし役の周期）。
    /// 子の代わりの偽物はすぐ返す（子が遅いのではない）。どれだけ先を読むデバイスでも、門のあとに輪が空にならない（穴が 0）
    #[test]
    fn the_output_ring_never_runs_dry_however_far_the_device_reads_ahead() {
        let ring = song(100_000, false);
        let step = RATE as u64 * tuning::PLUGIN_WAKE_MS as u64 / 1000;
        for lead_ms in [10u64, 30, 52, 62] {
            let lead = RATE as u64 * lead_ms / 1000;
            let (mut lane, mut sink, _st) = plugin_lane(480, 0.0);
            arm(&mut lane, 10_000.0);
            let start = K - 3_840;
            let mut cb_end = (start + lead) / 480 * 480 + 480;
            sink.start_device(cb_end - 480);
            let (mut holes, mut callbacks, mut played) = (vec![], 0usize, 0u64);
            // 1.5 秒ぶん
            for s in 0..750u64 {
                let heard = start + s * step;
                while cb_end <= heard + lead {
                    let m = sink.render(480, &mut vec![]);
                    if m > 0 {
                        // 穴の位置（門からの ms）と長さ（フレーム）
                        holes.push(((cb_end - 480).saturating_sub(K) / 48, m));
                    }
                    if cb_end > K {
                        played += (480 - m) as u64;
                        callbacks += 1;
                    }
                    cb_end += 480;
                }
                lane.fill(&ring);
            }
            assert!(callbacks > 100 && played > 0, "lead {lead_ms} ms: nothing played");
            assert!(holes.is_empty(), "lead {lead_ms} ms: the output ring ran dry in {} of {callbacks} callbacks: {holes:?}", holes.len());
        }
    }

    /// 開発台帳の B13 の計測（`#[ignore]`。手で走らせる）：本物のデバイスで、コールバックが「今鳴っているフレーム」（`timing.frame_at(今)`）
    /// よりどれだけ先まで出力の輪を読むかを測る。**名前に `PL_B13_DEVICE`（既定 `CABLE Input`）を含む出力だけを開く**
    /// （見つからなければ何も開かずに失敗する。既定のデバイスへは落とさない）。輪には何も書かず、門も開けない
    /// （コールバックは無音だけを出す）。5 秒。
    /// `cargo test --lib -- --ignored --exact audio::lane::tests::measure_callback_lead_on_a_device --nocapture`
    #[test]
    #[ignore]
    fn measure_callback_lead_on_a_device() {
        use crate::audio::devices;
        use crate::audio::output::OutputBank;
        use crate::audio::sync::{qpc_now_ns, StreamTiming};
        let want = std::env::var("PL_B13_DEVICE").unwrap_or_else(|_| "CABLE Input".to_string());
        let list = devices::list_output_devices();
        let dev = list.iter().find(|d| d.name.contains(&want)).unwrap_or_else(|| panic!("no output named like {want:?}"));
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut stream = OutputStream::open(Some(&dev.id), 0, 1, Arc::new(OutputBank::new()), tx).expect("open");
        let rate = stream.rate as f64;
        let mut timing = StreamTiming::new(stream.rate);
        let mut recs = vec![];
        let end = qpc_now_ns() + 5_000_000_000;
        while qpc_now_ns() < end {
            stream.drain_timing(|r| recs.push(r));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        stream.pause_stream();
        // コールバック i が読む終わり（= 次のコールバックの frames_before）が、その時刻に鳴っているフレームより何 ms 先か
        let mut leads = vec![];
        let mut sizes = vec![];
        for w in recs.windows(2) {
            timing.add(w[0].frames_before, w[0].callback_ns, w[0].playback_ns);
            let n = w[1].frames_before - w[0].frames_before;
            sizes.push(n);
            if let Some(heard) = timing.frame_at(w[0].callback_ns as f64) {
                leads.push((w[1].frames_before as f64 - heard) * 1000.0 / rate);
            }
        }
        leads.sort_by(|a, b| a.partial_cmp(b).unwrap());
        sizes.sort();
        let pick = |v: &[f64], q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        println!(
            "device {:?} rate {} callbacks {} frames/callback min {} median {} max {}",
            dev.name,
            stream.rate,
            recs.len(),
            sizes[0],
            sizes[sizes.len() / 2],
            sizes[sizes.len() - 1]
        );
        println!(
            "lead past the heard frame (ms): min {:.1} median {:.1} p90 {:.1} max {:.1} (n {}); PLUGIN_AHEAD_MS {}",
            leads[0],
            pick(&leads, 0.5),
            pick(&leads, 0.9),
            leads[leads.len() - 1],
            leads.len(),
            tuning::PLUGIN_AHEAD_MS
        );
    }

    /// 曲の残りが L より短い・押し出しの終わり（曲の終わり＋L）がブロックの境目にちょうど来る、のどちらでも押し出し済みになる
    #[test]
    fn push_out_completes_for_short_tails_and_block_edges() {
        // 変換器は 1024 フレームずつ出し、480・480・64 に区切って送る：境目は 480・960・1024・1504…
        for (latency, left) in [(480usize, 100i64), (24_000, 100), (480, 544), (480, 1), (0, 1_024), (4_800, 0)] {
            let ring = song(10_000 + left, true);
            let (mut lane, mut sink, _st) = plugin_lane(latency, 0.0);
            arm(&mut lane, 10_000.0);
            let mut out = vec![];
            for _ in 0..200 {
                lane.fill(&ring);
                out.extend(sink.drain());
                if !lane.push_out_missing() {
                    break;
                }
            }
            let p = lane.plugin.as_ref().unwrap();
            assert!(p.pushed_out, "L {latency} left {left}: end_sent {:?} returned {}", p.end_sent, p.returned);
            assert_eq!(p.end_sent, Some(left as u64), "L {latency} left {left}");
            assert!(out.len() / 2 >= left as usize);
            for (i, fr) in out[..left as usize * 2].chunks(2).enumerate() {
                assert_eq!(fr[0], 10_000.0 + i as f32, "L {latency} left {left}: frame {i}");
            }
        }
    }
}
