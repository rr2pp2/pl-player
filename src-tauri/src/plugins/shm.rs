//! 共有メモリの形と待ち行列（プラグインの仕様 3.3・3.14）。本体と子の両方で使う。
//!
//! - 名前を付けない。本体が作り、継いだハンドルでだけ子が開ける
//! - 頭：印（固定の 8 バイト）・形の版・チャンネル数（2）・1ブロックの最大フレーム数・輪の数・出力のレート
//! - 行き（本体 → 子）と帰り（子 → 本体）の、ブロックの輪（64 個）。書く側と読む側の位置は原子変数（1人が書き、1人が読む）
//! - 1ブロック：通し番号・世代・フレーム数・印（行きは「切る」「捨てる」。帰りは「動かし直しで無音」。行き・帰りとも「問い合わせ」）・
//!   左と右の音（f32 の列）
//! - 子が書く知らせ：並びに強いリセットのプラグインがある（3.7。本体は「待つか」にだけ使う）
//! - 大きさはレートの最大（384kHz）の 10ms で作り、レートが変わっても作り直さない
//!
//! **相手の書いた値は信じない**（3.14）。自分の位置は自分の手元（共有メモリの外）に持ち、共有メモリへは書くだけにする
//! （子が本体の位置を書き換えても、本体の数え方は変わらない）。相手の位置が自分の位置と合わない（先へ行きすぎ・戻った）ときは、
//! 輪を「壊れた」とみなす（本体は見張りが子を止める）。ブロックの数は本体が自分で持つ最大で確かめ、子の書いた値で広げない。
//! 相手が書いている最中の音を読むことはない（位置を進める前に書き終え、進めたあとに読む）が、相手が約束を破っても、
//! 読むのは f32 の値だけなので、本体が落ちることはない（数でない値はコールバックが 0 にする。`output.rs`）

use std::mem::size_of;
use std::ptr::{addr_of, addr_of_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, VirtualQuery, FILE_MAP_ALL_ACCESS, MEMORY_BASIC_INFORMATION,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};

use super::limits::{MAX_BLOCK_FRAMES, RING_BLOCKS, SILENT_FLOW_GAP};
use super::win::Owned;
use crate::audio::plugin_link::{BlockHead, PluginPort, WakeSource};
use crate::audio::sync::qpc_now_ns;

/// 頭の印（人が手で `--pl-plugin-host` を付けて起動したとき、ここが合わなければ何もせず終わる。3.2）
pub const MAGIC: [u8; 8] = *b"PLPLUGSM";
/// 形の版（形を変えたら上げる。本体と子は同じ exe なので、合わないのは手で起動したときだけ）。
/// 2：強いリセットの門の問い合わせの印と、子が書く「強いリセットがある」を足した（2026-12-10）
pub const VERSION: u32 = 2;
const CHANNELS: u32 = 2;
const BLOCKS: usize = RING_BLOCKS;
const MAX_FRAMES: usize = MAX_BLOCK_FRAMES;

const FLAG_CUT: u32 = 1;
const FLAG_DISCARD: u32 = 2;
const FLAG_SILENT: u32 = 4;
/// 強いリセットの門の問い合わせ（行き）とその答え（帰り）。3.7
const FLAG_PROBE: u32 = 8;

#[repr(C, align(64))]
struct Header {
    magic: [u8; 8],
    version: u32,
    channels: u32,
    max_frames: u32,
    blocks: u32,
    /// 出力のレート（本体が書く）
    rate: AtomicU32,
}

/// 位置1つ（キャッシュの行を分ける）
#[repr(C, align(64))]
struct Pos(AtomicU64);

#[repr(C)]
struct Top {
    head: Header,
    /// 行き：本体が書いた数・子が読んだ数
    fwd_w: Pos,
    fwd_r: Pos,
    /// 帰り：子が書いた数・本体が読んだ数
    back_w: Pos,
    back_r: Pos,
    /// 子が書く：並びに強いリセットのプラグインがある（0／1。3.7）
    strong: Pos,
}

#[repr(C, align(64))]
struct Slot {
    seq: u64,
    generation: u64,
    frames: u32,
    flags: u32,
    left: [f32; MAX_FRAMES],
    right: [f32; MAX_FRAMES],
}

/// 共有メモリ全体の大きさ（約 3.9MB）
pub const fn total_len() -> usize {
    size_of::<Top>() + 2 * BLOCKS * size_of::<Slot>()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ring {
    Fwd,
    Back,
}

/// ブロックの頭（共有メモリの中の形と同じ数）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Meta {
    seq: u64,
    generation: u64,
    frames: u32,
    flags: u32,
}

/// 共有メモリの見え方（view）。落とすと外す
pub(crate) struct Region {
    /// 本体：作ったハンドル（持ち主）。子：引数で受け取ったハンドルは閉じない
    map: Option<Owned>,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// 中身への読み書きは原子変数の位置で順番を決める（1人が書き、1人が読む）
unsafe impl Send for Region {}
unsafe impl Sync for Region {}

impl Region {
    /// 本体：名前の無い共有メモリを作り、頭を書く（継がせる印は立てない。立てるのは子を立てる間だけ）
    fn create(rate: u32) -> windows::core::Result<Self> {
        let len = total_len();
        let h = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (len >> 32) as u32, len as u32, PCWSTR::null()) }?;
        let map = Owned::new(h).ok_or_else(windows::core::Error::from_thread)?;
        let view = unsafe { MapViewOfFile(map.raw(), FILE_MAP_ALL_ACCESS, 0, 0, len) };
        if view.Value.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        // ページファイルの上の共有メモリは 0 で始まる。頭だけ書く（子へ渡す前なので、ふつうの書き込みでよい）
        let top = view.Value as *mut Top;
        unsafe {
            addr_of_mut!((*top).head.magic).write(MAGIC);
            addr_of_mut!((*top).head.version).write(VERSION);
            addr_of_mut!((*top).head.channels).write(CHANNELS);
            addr_of_mut!((*top).head.max_frames).write(MAX_FRAMES as u32);
            addr_of_mut!((*top).head.blocks).write(BLOCKS as u32);
        }
        let r = Self { map: Some(map), view };
        r.top().head.rate.store(rate, Ordering::Release);
        Ok(r)
    }

    /// 子：受け取ったハンドルを開いて確かめる（大きさ・印・版・形の数）。合わなければ None
    fn open(h: HANDLE) -> Option<Self> {
        let view = unsafe { MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, 0) };
        if view.Value.is_null() {
            return None;
        }
        let r = Self { map: None, view };
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let n = unsafe { VirtualQuery(Some(view.Value), &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if n == 0 || mbi.RegionSize < total_len() {
            return None;
        }
        let top = view.Value as *const Top;
        let ok = unsafe {
            addr_of!((*top).head.magic).read_volatile() == MAGIC
                && addr_of!((*top).head.version).read_volatile() == VERSION
                && addr_of!((*top).head.channels).read_volatile() == CHANNELS
                && addr_of!((*top).head.max_frames).read_volatile() == MAX_FRAMES as u32
                && addr_of!((*top).head.blocks).read_volatile() == BLOCKS as u32
        };
        ok.then_some(r)
    }

    fn top(&self) -> &Top {
        unsafe { &*(self.view.Value as *const Top) }
    }

    fn slot(&self, ring: Ring, pos: u64) -> *mut Slot {
        let i = (pos % BLOCKS as u64) as usize + if ring == Ring::Back { BLOCKS } else { 0 };
        unsafe { (self.view.Value as *mut u8).add(size_of::<Top>() + i * size_of::<Slot>()) as *mut Slot }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
        }
    }
}

/// ブロックの頭を書く
unsafe fn put_meta(p: *mut Slot, m: Meta) {
    addr_of_mut!((*p).seq).write_volatile(m.seq);
    addr_of_mut!((*p).generation).write_volatile(m.generation);
    addr_of_mut!((*p).frames).write_volatile(m.frames);
    addr_of_mut!((*p).flags).write_volatile(m.flags);
}

/// ブロックの頭を読む（相手が書いた値。使う前に確かめる）
unsafe fn get_meta(p: *const Slot) -> Meta {
    Meta {
        seq: addr_of!((*p).seq).read_volatile(),
        generation: addr_of!((*p).generation).read_volatile(),
        frames: addr_of!((*p).frames).read_volatile(),
        flags: addr_of!((*p).flags).read_volatile(),
    }
}

fn left_ptr(p: *mut Slot) -> *mut f32 {
    unsafe { addr_of_mut!((*p).left) as *mut f32 }
}

fn right_ptr(p: *mut Slot) -> *mut f32 {
    unsafe { addr_of_mut!((*p).right) as *mut f32 }
}

/// 子の書いた位置が合わない（輪が壊れた。見張りが子を止める）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrokenRing;

/// 相手が書いた位置が、自分の位置と合うか（相手が先へ行きすぎていない・戻っていない）。合えば差（0〜輪の数）
fn span(ahead: u64, behind: u64) -> Option<u64> {
    let d = ahead.checked_sub(behind)?;
    (d <= BLOCKS as u64).then_some(d)
}

// ---------------- 本体の側 ----------------

/// 本体の側の、子1つぶんの共有メモリと合図。見張り（supervisor）と音声スレッド（`HostPort`）が一緒に持つ
pub struct HostShared {
    /// 子（共有メモリ）ごとの通し番号（起こし役がハンドルの値と組で見比べる。値は使い回されうるので）
    id: u64,
    region: Region,
    /// 行きの合図（本体が鳴らし、子の処理スレッドが待つ）・帰りの合図（子が鳴らし、本体の起こし役が待つ）
    fwd_event: Owned,
    back_event: Owned,
    /// 自分（本体）の位置。共有メモリの値は読まない（子が書き換えても数え方が変わらないように）。
    /// 受け渡し（`PluginLink`）を作り直しても続きから数える
    fwd_w: AtomicU64,
    back_r: AtomicU64,
    /// 行きの輪の場所ごとの、送った時刻（QPC ns）。固まったかの見張りに使う（3.9）
    sent_at: [AtomicU64; BLOCKS],
    /// 送ったブロックの世代のいちばん大きいもの。受け渡しを作り直すときは、ここから続ける（0 から始めると、前の帰りを
    /// 今の世代と取り違える）
    last_generation: AtomicU64,
    /// 「動かし直しで無音」の印のついた帰りが続いている始まり（0 は続いていない）と、最後に帰りを受け取った時刻
    silent_since: AtomicU64,
    last_recv_ns: AtomicU64,
    /// 子が止まった（見張りが立てる）。立ったら音声スレッドが受け渡しを外す
    dead: AtomicBool,
    /// 子の書いた位置が合わなかった（見張りが子を止める）
    broken: AtomicBool,
    /// 形の合わない帰りを捨てた数
    rejected: AtomicU64,
}

impl HostShared {
    /// 共有メモリと合図を作る（どれも継がせない形で作る）
    pub fn create(rate: u32) -> windows::core::Result<Arc<Self>> {
        let region = Region::create(rate)?;
        let event = || -> windows::core::Result<Owned> {
            let h = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }?;
            Owned::new(h).ok_or_else(windows::core::Error::from_thread)
        };
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Ok(Arc::new(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            region,
            fwd_event: event()?,
            back_event: event()?,
            fwd_w: AtomicU64::new(0),
            back_r: AtomicU64::new(0),
            sent_at: std::array::from_fn(|_| AtomicU64::new(0)),
            last_generation: AtomicU64::new(0),
            silent_since: AtomicU64::new(0),
            last_recv_ns: AtomicU64::new(0),
            dead: AtomicBool::new(false),
            broken: AtomicBool::new(false),
            rejected: AtomicU64::new(0),
        }))
    }

    /// 子へ継がせるハンドル（共有メモリ・行きの合図・帰りの合図）
    pub(crate) fn child_handles(&self) -> [&Owned; 3] {
        [self.region.map.as_ref().expect("host side owns the mapping"), &self.fwd_event, &self.back_event]
    }

    /// 音声スレッドの口を作る（1度に使うのは1つだけ。付け替えたら前のものは落とす）
    pub fn port(self: &Arc<Self>) -> HostPort {
        HostPort { shared: self.clone(), last_sent_gen: 0 }
    }

    /// 受け渡しを作り直すときに引き継ぐ世代
    pub fn last_generation(&self) -> u64 {
        self.last_generation.load(Ordering::Acquire)
    }

    pub fn rate(&self) -> u32 {
        self.region.top().head.rate.load(Ordering::Acquire)
    }

    pub fn set_rate(&self, rate: u32) {
        self.region.top().head.rate.store(rate, Ordering::Release);
    }

    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::Acquire)
    }

    pub(crate) fn mark_dead(&self) {
        self.dead.store(true, Ordering::Release);
    }

    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Acquire)
    }

    pub fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }

    /// 子がまだ処理していない行きのうち、いちばん古いものを送った時刻（QPC ns）。無ければ None（送ったブロックが無い間は
    /// 数えない。3.9）。子の書いた位置が合わなければ、壊れた印を立てて Err
    ///
    /// 子は、処理して帰りに書いてから（「捨てる」なら処理だけして）読んだ位置を進める。だからこれは「返ってこない
    /// いちばん古いブロック」と同じで、「捨てる」のブロックも子の処理スレッドが進んでいるかの見張りに使える
    pub fn oldest_unprocessed_ns(&self) -> Result<Option<u64>, BrokenRing> {
        let w = self.fwd_w.load(Ordering::Acquire);
        let r = self.region.top().fwd_r.0.load(Ordering::Acquire);
        match span(w, r) {
            None => {
                self.broken.store(true, Ordering::Release);
                Err(BrokenRing)
            }
            Some(0) => Ok(None),
            Some(_) => Ok(Some(self.sent_at[(r % BLOCKS as u64) as usize].load(Ordering::Acquire))),
        }
    }

    /// 「動かし直しで無音」の帰りが続いている長さ（ns）。帰りが `SILENT_FLOW_GAP` より長く途切れたら 0 に戻す（11章）
    pub fn silent_run_ns(&self, now: u64) -> u64 {
        let since = self.silent_since.load(Ordering::Acquire);
        if since == 0 {
            return 0;
        }
        let last = self.last_recv_ns.load(Ordering::Acquire);
        if now.saturating_sub(last) > SILENT_FLOW_GAP.as_nanos() as u64 {
            let _ = self.silent_since.compare_exchange(since, 0, Ordering::AcqRel, Ordering::Acquire);
            return 0;
        }
        now.saturating_sub(since)
    }

    /// 帰りの合図（起こし役が複製して待つ）。通し番号と組
    pub fn wake_source(&self) -> WakeSource {
        WakeSource { id: self.id, handle: self.back_event.raw().0 as isize }
    }
}

/// 本体の音声スレッドの口（`PluginPort`）。どれも待たない
pub struct HostPort {
    shared: Arc<HostShared>,
    /// 最後に送った世代（変わったら「動かし直しで無音」の数えを 0 に戻す。入り直した＝flush）
    last_sent_gen: u64,
}

impl PluginPort for HostPort {
    fn send(&mut self, head: BlockHead, samples: &[f32]) -> bool {
        let s = &*self.shared;
        if s.is_dead() || s.is_broken() {
            return false;
        }
        let frames = head.frames as usize;
        if frames == 0 || frames > MAX_FRAMES || samples.len() < frames * 2 {
            return false;
        }
        let w = s.fwd_w.load(Ordering::Relaxed);
        let r = s.region.top().fwd_r.0.load(Ordering::Acquire);
        match span(w, r) {
            None => {
                s.broken.store(true, Ordering::Release);
                return false;
            }
            Some(d) if d >= BLOCKS as u64 => return false,
            Some(_) => {}
        }
        let p = s.region.slot(Ring::Fwd, w);
        let flags = if head.cut { FLAG_CUT } else { 0 }
            | if head.discard { FLAG_DISCARD } else { 0 }
            | if head.probe { FLAG_PROBE } else { 0 };
        unsafe {
            put_meta(p, Meta { seq: head.seq, generation: head.generation, frames: head.frames, flags });
            let (l, rr) = (left_ptr(p), right_ptr(p));
            for (i, fr) in samples[..frames * 2].chunks_exact(2).enumerate() {
                l.add(i).write(fr[0]);
                rr.add(i).write(fr[1]);
            }
        }
        s.sent_at[(w % BLOCKS as u64) as usize].store(qpc_now_ns(), Ordering::Release);
        s.fwd_w.store(w + 1, Ordering::Release);
        s.region.top().fwd_w.0.store(w + 1, Ordering::Release);
        s.last_generation.fetch_max(head.generation, Ordering::AcqRel);
        if head.generation != self.last_sent_gen {
            self.last_sent_gen = head.generation;
            s.silent_since.store(0, Ordering::Release);
        }
        unsafe {
            let _ = SetEvent(s.fwd_event.raw());
        }
        true
    }

    fn recv(&mut self, out: &mut Vec<f32>) -> Option<BlockHead> {
        let s = &*self.shared;
        if s.is_broken() {
            return None;
        }
        loop {
            let r = s.back_r.load(Ordering::Relaxed);
            let w = s.region.top().back_w.0.load(Ordering::Acquire);
            match span(w, r) {
                None => {
                    s.broken.store(true, Ordering::Release);
                    return None;
                }
                Some(0) => return None,
                Some(_) => {}
            }
            let p = s.region.slot(Ring::Back, r);
            let m = unsafe { get_meta(p) };
            // 読む範囲は本体が自分で持つ最大で決める（子の書いた数で広げない。3.14）
            let ok = m.frames > 0 && m.frames as usize <= MAX_FRAMES;
            if ok {
                let f = m.frames as usize;
                out.clear();
                out.reserve(f * 2);
                unsafe {
                    let (l, rr) = (left_ptr(p), right_ptr(p));
                    for i in 0..f {
                        out.push(l.add(i).read());
                        out.push(rr.add(i).read());
                    }
                }
            }
            s.back_r.store(r + 1, Ordering::Release);
            s.region.top().back_r.0.store(r + 1, Ordering::Release);
            if !ok {
                s.rejected.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let now = qpc_now_ns();
            s.last_recv_ns.store(now, Ordering::Release);
            let silent = m.flags & FLAG_SILENT != 0;
            if silent {
                let _ = s.silent_since.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire);
            } else {
                s.silent_since.store(0, Ordering::Release);
            }
            return Some(BlockHead {
                seq: m.seq,
                generation: m.generation,
                frames: m.frames,
                cut: false,
                discard: false,
                silent,
                probe: m.flags & FLAG_PROBE != 0,
            });
        }
    }

    /// 子が止まった・共有メモリが壊れた（見張りが子を止めるのを待たずに外す）
    fn alive(&self) -> bool {
        !self.shared.is_dead() && !self.shared.is_broken()
    }

    fn wake_handle(&self) -> Option<WakeSource> {
        Some(self.shared.wake_source())
    }

    /// 子が書いた「強いリセットがある」（3.7）。0 でなければ真（子の書いた値なので「待つか」にだけ使う。3.14）
    fn strong_reset(&self) -> bool {
        self.shared.region.top().strong.0.load(Ordering::Acquire) != 0
    }
}

// ---------------- 子の側 ----------------

/// 子が受け取った行きのブロックの頭
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FwdBlock {
    pub seq: u64,
    pub generation: u64,
    pub frames: usize,
    pub cut: bool,
    pub discard: bool,
    /// 強いリセットの門の問い合わせ（3.7。音は処理せず、動かし直しが済んだら `answer` で答える）
    pub probe: bool,
}

/// 子の処理スレッドの口。メモリを確保しない・ロックしない・待たない
pub struct ChildRings {
    region: Region,
    /// 自分（子）の位置
    fwd_r: u64,
    back_w: u64,
    /// 形の合わない行きを飛ばした数
    pub skipped: u64,
}

impl ChildRings {
    /// 受け取ったハンドルで開いて確かめる。合わなければ None
    pub(crate) fn open(h: HANDLE) -> Option<Self> {
        let region = Region::open(h)?;
        let fwd_r = region.top().fwd_r.0.load(Ordering::Acquire);
        let back_w = region.top().back_w.0.load(Ordering::Acquire);
        Some(Self { region, fwd_r, back_w, skipped: 0 })
    }

    pub fn rate(&self) -> u32 {
        self.region.top().head.rate.load(Ordering::Acquire)
    }

    /// 次の行きのブロックを `l`・`r`（どちらも最大フレーム数ぶんの長さ）へ写す。位置は進めない（処理して帰りに書いてから
    /// `consume`）。空なら None。形の合わないブロックは飛ばす
    pub fn peek(&mut self, l: &mut [f32], r: &mut [f32]) -> Option<FwdBlock> {
        loop {
            let w = self.region.top().fwd_w.0.load(Ordering::Acquire);
            match span(w, self.fwd_r) {
                None | Some(0) => return None,
                Some(_) => {}
            }
            let p = self.region.slot(Ring::Fwd, self.fwd_r);
            let m = unsafe { get_meta(p) };
            let f = m.frames as usize;
            if f == 0 || f > MAX_FRAMES || f > l.len() || f > r.len() {
                self.skipped += 1;
                self.consume();
                continue;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(left_ptr(p), l.as_mut_ptr(), f);
                std::ptr::copy_nonoverlapping(right_ptr(p), r.as_mut_ptr(), f);
            }
            return Some(FwdBlock {
                seq: m.seq,
                generation: m.generation,
                frames: f,
                cut: m.flags & FLAG_CUT != 0,
                discard: m.flags & FLAG_DISCARD != 0,
                probe: m.flags & FLAG_PROBE != 0,
            });
        }
    }

    /// 行きのブロックを1つ読み終えた
    pub fn consume(&mut self) {
        self.fwd_r += 1;
        self.region.top().fwd_r.0.store(self.fwd_r, Ordering::Release);
    }

    /// 帰りに1ブロック書く。いっぱいなら書かずに false（本体はその分を無音で埋める）
    pub fn push_back(&mut self, b: &FwdBlock, silent: bool, l: &[f32], r: &[f32]) -> bool {
        let read = self.region.top().back_r.0.load(Ordering::Acquire);
        match span(self.back_w, read) {
            None => return false,
            Some(d) if d >= BLOCKS as u64 => return false,
            Some(_) => {}
        }
        let f = b.frames.min(l.len()).min(r.len()).min(MAX_FRAMES);
        let p = self.region.slot(Ring::Back, self.back_w);
        unsafe {
            put_meta(
                p,
                Meta { seq: b.seq, generation: b.generation, frames: f as u32, flags: if silent { FLAG_SILENT } else { 0 } },
            );
            std::ptr::copy_nonoverlapping(l.as_ptr(), left_ptr(p), f);
            std::ptr::copy_nonoverlapping(r.as_ptr(), right_ptr(p), f);
        }
        self.back_w += 1;
        self.region.top().back_w.0.store(self.back_w, Ordering::Release);
        true
    }

    /// 問い合わせに答える（3.7。同じ頭で 1 フレームの無音を、問い合わせの印つきで帰りに書く）。いっぱいなら書かずに false
    pub fn answer(&mut self, b: &FwdBlock) -> bool {
        let read = self.region.top().back_r.0.load(Ordering::Acquire);
        match span(self.back_w, read) {
            None => return false,
            Some(d) if d >= BLOCKS as u64 => return false,
            Some(_) => {}
        }
        let p = self.region.slot(Ring::Back, self.back_w);
        unsafe {
            put_meta(p, Meta { seq: b.seq, generation: b.generation, frames: 1, flags: FLAG_PROBE });
            left_ptr(p).write(0.0);
            right_ptr(p).write(0.0);
        }
        self.back_w += 1;
        self.region.top().back_w.0.store(self.back_w, Ordering::Release);
        true
    }

    /// 並びに強いリセットのプラグインがあるかを書く（3.7。処理スレッドが鎖を見て、変わったときに書く）
    pub fn set_strong(&self, on: bool) {
        self.region.top().strong.0.store(on as u64, Ordering::Release);
    }

    /// テストだけ：形の合わない帰りを書く（本体が範囲外を読まずに捨てるかを見る）
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn push_back_raw(&mut self, seq: u64, generation: u64, frames: u32) {
        let p = self.region.slot(Ring::Back, self.back_w);
        unsafe { put_meta(p, Meta { seq, generation, frames, flags: 0 }) };
        self.back_w += 1;
        self.region.top().back_w.0.store(self.back_w, Ordering::Release);
    }

    /// テストだけ：帰りの書いた位置を輪の数より先へ飛ばして書く（本体が壊れたとみなして子を止めるかを見る）
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn jump_back_position(&mut self) {
        self.back_w += 10 * BLOCKS as u64;
        self.region.top().back_w.0.store(self.back_w, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の `plugins::shm`。子の側も同じ処理の中で、同じ共有メモリをもう1つ開いて使う
    use super::*;

    fn pair() -> (Arc<HostShared>, HostPort, ChildRings) {
        let shared = HostShared::create(48_000).expect("create shm");
        let port = shared.port();
        let child = ChildRings::open(shared.child_handles()[0].raw()).expect("open as child");
        (shared, port, child)
    }

    fn head(seq: u64, generation: u64, frames: u32) -> BlockHead {
        BlockHead { seq, generation, frames, cut: false, discard: false, silent: false, probe: false }
    }

    fn block(frames: usize, base: f32) -> Vec<f32> {
        (0..frames).flat_map(|i| [base + i as f32, -(base + i as f32)]).collect()
    }

    /// 子の代わり：行きを全部受け取り、そのまま帰りに書く
    fn echo_all(child: &mut ChildRings) -> Vec<FwdBlock> {
        let (mut l, mut r) = (vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]);
        let mut got = Vec::new();
        while let Some(b) = child.peek(&mut l, &mut r) {
            if !b.discard {
                assert!(child.push_back(&b, false, &l[..b.frames], &r[..b.frames]));
            }
            child.consume();
            got.push(b);
        }
        got
    }

    #[test]
    fn header_is_checked_and_the_size_is_fixed() {
        let (shared, _port, child) = pair();
        assert_eq!(child.rate(), 48_000);
        shared.set_rate(96_000);
        assert_eq!(child.rate(), 96_000);
        assert!(total_len() < 4_000_000, "{}", total_len());
        // 印が違えば開かない
        unsafe {
            let top = shared.region.view.Value as *mut Top;
            addr_of_mut!((*top).head.magic).write(*b"NOTPLUGS");
        }
        assert!(ChildRings::open(shared.child_handles()[0].raw()).is_none());
        // 共有メモリでないハンドル（合図）も開かない
        assert!(ChildRings::open(shared.child_handles()[1].raw()).is_none());
    }

    /// 行き・帰りの輪：入る分だけ・順番・いっぱい・空。左右の並べ替え
    #[test]
    fn rings_keep_order_and_refuse_when_full() {
        let (_shared, mut port, mut child) = pair();
        let mut out = Vec::new();
        assert!(port.recv(&mut out).is_none(), "empty");
        for i in 0..BLOCKS as u64 {
            assert!(port.send(head(i, 1, 480), &block(480, i as f32 * 1000.0)), "block {i}");
        }
        assert!(!port.send(head(99, 1, 480), &block(480, 0.0)), "full");
        let got = echo_all(&mut child);
        assert_eq!(got.len(), BLOCKS);
        assert!(got.iter().enumerate().all(|(i, b)| b.seq == i as u64 && b.frames == 480));
        for i in 0..BLOCKS as u64 {
            let h = port.recv(&mut out).expect("back");
            assert_eq!(h.seq, i);
            assert_eq!(out, block(480, i as f32 * 1000.0));
        }
        assert!(port.recv(&mut out).is_none());
        // 輪を何周しても続く
        for i in 0..(3 * BLOCKS as u64) {
            assert!(port.send(head(i, 2, 7), &block(7, 0.5)));
            echo_all(&mut child);
            assert_eq!(port.recv(&mut out).map(|h| (h.seq, h.frames)), Some((i, 7)));
        }
    }

    /// 印：「切る」「捨てる」は子へ、「動かし直しで無音」は本体へ届く。世代はそのまま運ぶ（捨てるのは Lane）
    #[test]
    fn flags_and_generation_travel() {
        let (shared, mut port, mut child) = pair();
        let mut h = head(0, 5, 10);
        h.cut = true;
        assert!(port.send(h, &block(10, 0.0)));
        let mut h = head(1, 5, 10);
        h.discard = true;
        assert!(port.send(h, &block(10, 0.0)));
        let (mut l, mut r) = (vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]);
        let a = child.peek(&mut l, &mut r).unwrap();
        assert!(a.cut && !a.discard && a.generation == 5);
        assert!(child.push_back(&a, true, &l[..10], &r[..10]));
        child.consume();
        let b = child.peek(&mut l, &mut r).unwrap();
        assert!(!b.cut && b.discard);
        child.consume();
        let mut out = Vec::new();
        let back = port.recv(&mut out).unwrap();
        assert!(back.silent && back.generation == 5);
        assert!(port.recv(&mut out).is_none());
        assert_eq!(shared.last_generation(), 5);
        // 無音の印が続いている長さ：帰りが来ている間は数え、途切れたら 0
        let now = qpc_now_ns();
        assert!(shared.silent_run_ns(now) < 1_000_000_000);
        assert_eq!(shared.silent_run_ns(now + 1_000_000_000), 0);
        assert_eq!(shared.silent_run_ns(now), 0, "reset after the gap");
    }

    /// 強いリセットの門（3.7）：問い合わせの印は子へ届き、答えは同じ頭で本体へ返る。子の書く「強いリセットがある」が本体に見える
    #[test]
    fn probe_and_strong_hint_travel() {
        let (_shared, mut port, mut child) = pair();
        assert!(!port.strong_reset());
        child.set_strong(true);
        assert!(port.strong_reset());
        let mut h = head(0, 7, 1);
        h.cut = true;
        h.probe = true;
        assert!(port.send(h, &block(1, 0.0)));
        assert!(port.send(head(0, 7, 480), &block(480, 1.0)));
        let (mut l, mut r) = (vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]);
        let a = child.peek(&mut l, &mut r).unwrap();
        assert!(a.probe && a.cut && !a.discard && a.frames == 1);
        child.consume();
        let b = child.peek(&mut l, &mut r).unwrap();
        assert!(!b.probe && !b.cut);
        assert!(child.push_back(&b, false, &l[..480], &r[..480]));
        child.consume();
        assert!(child.answer(&a));
        let mut out = Vec::new();
        let back = port.recv(&mut out).unwrap();
        assert!(!back.probe && back.frames == 480);
        let ans = port.recv(&mut out).unwrap();
        assert!(ans.probe && !ans.silent && ans.generation == 7 && ans.frames == 1);
        assert_eq!(out, vec![0.0, 0.0]);
        child.set_strong(false);
        assert!(!port.strong_reset());
    }

    /// 子の書いた数が最大を超えたら捨てる（3.14）。位置がおかしければ壊れた印
    #[test]
    fn bad_returns_are_dropped_and_bad_positions_break_the_ring() {
        let (shared, mut port, mut child) = pair();
        child.push_back_raw(0, 1, (MAX_FRAMES + 1) as u32);
        child.push_back_raw(1, 1, 0);
        child.push_back_raw(2, 1, 3);
        let mut out = Vec::new();
        let h = port.recv(&mut out).expect("the good one");
        assert_eq!((h.seq, h.frames, out.len()), (2, 3, 6));
        assert_eq!(shared.rejected(), 2);
        // 子が帰りの位置を先へ飛ばした
        shared.region.top().back_w.0.store(10_000, Ordering::Release);
        assert!(port.recv(&mut out).is_none());
        assert!(shared.is_broken());
        assert!(!port.send(head(0, 1, 1), &block(1, 0.0)), "a broken ring takes nothing");
    }

    /// 固まったかの見張り：送ったブロックが無い間は数えない。子が読んだら次の古いものへ。子が読んだ位置を戻したら壊れた印
    #[test]
    fn oldest_unprocessed_is_tracked() {
        let (shared, mut port, mut child) = pair();
        assert_eq!(shared.oldest_unprocessed_ns(), Ok(None));
        let t0 = qpc_now_ns();
        assert!(port.send(head(0, 1, 4), &block(4, 0.0)));
        assert!(port.send(head(1, 1, 4), &block(4, 0.0)));
        let t = shared.oldest_unprocessed_ns().unwrap().expect("pending");
        assert!(t >= t0);
        echo_all(&mut child);
        assert_eq!(shared.oldest_unprocessed_ns(), Ok(None));
        shared.region.top().fwd_r.0.store(100, Ordering::Release);
        assert!(shared.oldest_unprocessed_ns().is_err());
        assert!(shared.is_broken());
    }

    /// 子の側：形の合わない行きは飛ばす。帰りがいっぱいなら書かない
    #[test]
    fn child_skips_bad_blocks_and_respects_a_full_back_ring() {
        let (shared, mut port, mut child) = pair();
        // 本体の側から、形の合わない行きを書く（本体はふつう書かない）
        let p = shared.region.slot(Ring::Fwd, 0);
        unsafe { put_meta(p, Meta { seq: 0, generation: 1, frames: (MAX_FRAMES + 5) as u32, flags: 0 }) };
        shared.fwd_w.store(1, Ordering::Release);
        shared.region.top().fwd_w.0.store(1, Ordering::Release);
        assert!(port.send(head(1, 1, 2), &block(2, 0.0)));
        let (mut l, mut r) = (vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]);
        let b = child.peek(&mut l, &mut r).unwrap();
        assert_eq!((b.seq, child.skipped), (1, 1));
        for _ in 0..BLOCKS {
            assert!(child.push_back(&b, false, &l[..2], &r[..2]));
        }
        assert!(!child.push_back(&b, false, &l[..2], &r[..2]), "back ring full");
    }
}
