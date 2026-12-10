//! 制御の文（プラグインの仕様 3.3・3.14）：1行に JSON を1つ（UTF-8）。本体と子の両方で使う。
//!
//! - 本体 → 子：`{"id":<通し番号>,"t":"<種類>", ...}`。子の返事は同じ番号で返す
//! - 子 → 本体：返事（`id` は頼みと同じ番号）と、子から言い出す知らせ（`ready`・`log`。`id` は子の通し番号）
//! - 行の長さは `limits::LINE_MAX`（64MiB）まで。超えたら、それ以上読まない（読む側が子を止める）
//! - 形の違う行（JSON として読めない・知らない種類）は捨ててログに1行。数の確かめ（L・名前・状態の大きさ）もここに置く
//!
//! 3段目で、並びの読み書き（読む・足す・外す・並べ替え・一時的に切る・強いリセット・画面・状態の出し入れ）と、
//! 子から言い出す知らせ（L が変わった・状態が変わった・窓を閉じた）を足した。知らない種類は捨てるので、版の違う子と
//! 混ざっても壊れない。
//!
//! 状態は1行に1つのプラグインぶんだけ載せる（`GetState` の返事・`StateChanged` の知らせ）。1つで 16MiB（base64 で
//! 約 21.4MiB）までなので、8つ分をまとめると行の上限 64MiB を超えうるため

use std::io::{self, BufRead, Read};

use serde::{Deserialize, Serialize};

use super::limits::{CHAIN_MAX, LINE_MAX, LOG_MAX_CHARS, NAME_MAX_CHARS, STATE_MAX_BYTES};

/// 本体 → 子の頼み
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Request {
    /// 出力のレートを設定する（3.11）。返事は `Latency`
    SetRate { rate: u32 },
    /// 並びの L を返す。返事は `Latency`
    Latency,
    /// 状態を返す。返事は `Status`
    Status,
    /// 保存して終わる（3.2）。子は各プラグインの状態を `StateChanged` の知らせで1つずつ送り、返事 `Saved` を返して終わる
    SaveAndQuit,
    /// 並びを丸ごと読む（読み直し・起動。前の並びは止める）。返事は `Chain`
    LoadChain { plugins: Vec<PluginSpec> },
    /// 並びの最後に足す。返事は `Chain`（足した）か `Rejected`（読めない・合計の L が上限を超える。足さない）
    Add { plugin: PluginSpec },
    /// 外す・並べ替える。返事は `Chain`
    Remove { index: u32 },
    Move { from: u32, to: u32 },
    /// 一時的に切る（3.8）・強いリセットの選択（3.7）。返事は `Done`
    SetBypass { index: u32, on: bool },
    SetStrongReset { index: u32, on: bool },
    /// プラグインの画面を開く（出ていれば前に出す。2.6）・閉じる。返事は `Done`。
    /// `near` は本体の窓のハンドル（HWND の値。0 は無し）。子は新しく開く窓を、その窓のある画面の、その窓の真ん中に置く（4段目のあとの直し）。
    /// 子はこの窓を親にも持ち主にもしない（2.6 の要件）。位置と画面を聞くだけ。古い本体の行（`near` が無い）は 0 として読む
    OpenEditor {
        index: u32,
        title: String,
        #[serde(default)]
        near: u64,
    },
    CloseEditor { index: u32 },
    /// 1つのプラグインの状態を返す（5.3）。返事は `States`（1つ）
    GetState { index: u32 },
    /// 4段目：探す役（4章）。`.vst3` を1つ読んで、クラスの一覧を返す（読んだらすぐ外す）。返事は `Classes`
    Scan { path: String },
    /// テストだけ：並びを試験用の効果1つにする（L だけ遅らせ、減衰する繰り返しを足す）。返事は `Latency`
    #[cfg(any(test, feature = "test-support"))]
    TestEffect { latency: u32, echo_frames: u32, echo_gain: f32 },
    /// テストだけ：処理スレッドを固める（行きを読まなくなる）。返事は `Done`
    #[cfg(any(test, feature = "test-support"))]
    TestHang,
    /// テストだけ：子が落ちる（自分で処理を終える）。返事は無い
    #[cfg(any(test, feature = "test-support"))]
    TestCrash,
    /// テストだけ：処理スレッドが次のブロックで共有メモリの帰りを壊して書く（3.14 の確かめ）。返事は `Done`
    #[cfg(any(test, feature = "test-support"))]
    TestCorrupt { what: Corrupt },
    /// テストだけ：並びの `index` のプラグインの値 `param` を変える（画面でつまみを回したのと同じ道：
    /// `setParamNormalized` と、次のブロックの `inputParameterChanges`）。試験用のプラグインを動かすのに使う。返事は `Done`
    #[cfg(any(test, feature = "test-support"))]
    TestSetParam { index: u32, param: u32, value: f64 },
}

/// 並びの1つ（本体 → 子。5.1 の `plugins` の1つから、子に要る分だけ）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSpec {
    /// `.vst3` の場所（バンドルのフォルダか、古い1ファイルの形のファイル。絶対パス）
    pub path: String,
    /// クラスの CID（16進 32 字。`TUID` の 16 バイトを並んだ順に）
    pub cid: String,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub strong_reset: bool,
    /// 戻す状態（無ければプラグインの既定）
    #[serde(default)]
    pub state: Option<StateBlob>,
    /// 本体が並びの1つに付けた札（4段目の直し）。子は報告と状態にそのまま付けて返す。並べ替え・外すと知らせが行き違っても、
    /// 本体は位置ではなくこの札で並びの1つを引く（同じプラグインが2つ並んでも取り違えない）。0 は札なし
    #[serde(default)]
    pub uid: u64,
}

/// 1つのプラグインの状態（5.3。コンポーネントとコントローラの2つ。どちらも base64）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateBlob {
    pub component: String,
    #[serde(default)]
    pub controller: Option<String>,
}

/// 並びの1つの様子（子 → 本体）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginStatus {
    /// 動いている（一時的に切っているものも含む）
    Active,
    /// 並びの合計の L が 0.5 秒を超えるので、素通りにしている（3.6。L に数えない）
    TooLate,
    /// DLL が無い・その CID のクラスが無い（5.4）
    NotFound,
    /// 64bit の DLL でない（2.8）
    NotX64,
    /// 左右（ステレオ）で使えない（2.8）
    NotStereo,
    /// DLL を開けない（2.8）
    File,
    /// 作る・初期化する・処理の設定のどこかで、プラグインが断った（2.8 に足した案）
    Init,
}

/// 並びの1つの報告
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginReport {
    pub cid: String,
    pub status: PluginStatus,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    /// このプラグインの L（出力のレートのフレーム。読めたときだけ）
    #[serde(default)]
    pub latency: u32,
    /// バイパスの値（`kIsBypass`）を持つ（3.8）
    #[serde(default)]
    pub has_bypass: bool,
    /// 一時的に切っている（3.8）。バイパスの値のあるプラグインは、プラグインの側で変わった値も入る（B9）
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub strong_reset: bool,
    /// 並びの1つの札（`PluginSpec::uid` をそのまま返す。4段目の直し）
    #[serde(default)]
    pub uid: u64,
}

/// 探す役が返すクラス1つ（4章。種類が「Audio Module Class」のものだけ。サブカテゴリは `|` で分けた列）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassReport {
    pub cid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub sub_categories: Vec<String>,
}

/// 1つの `.vst3` から返すクラスの数の上限（確かめの上限。これを超える行は形が違うとして捨てる）
pub const SCAN_CLASSES_MAX: usize = 256;

/// テストだけ：壊し方
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corrupt {
    /// 帰りのブロックのフレーム数を、最大を超える値にする（本体はそのブロックを読まずに捨て、子は止めない）
    BackFrames,
    /// 帰りの書いた位置を輪の数より先へ飛ばす（本体は壊れたとみなして子を止める）
    BackPosition,
}

/// 本体 → 子の1行
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToChild {
    pub id: u64,
    #[serde(flatten)]
    pub req: Request,
}

/// ログの重さ
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// 子が送る1つのプラグインの状態（5.3）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState {
    /// 並びの位置
    pub index: u32,
    /// プラグインの CID（16進 32 字）
    pub cid: String,
    pub state: StateBlob,
    /// 並びの1つの札（`PluginSpec::uid` をそのまま返す。4段目の直し）
    #[serde(default)]
    pub uid: u64,
}

/// 失敗の理由
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailReason {
    /// 値が範囲の外（並びの位置が無い など）
    Invalid,
    /// 今はできない（処理スレッドが受け取らない など）
    Busy,
    /// 並びがいっぱい（8 つ）
    Full,
    /// プラグインが画面を持たない・開けない
    NoEditor,
    /// そのプラグインは読めていない（見つからない・読み込めない）
    NotLoaded,
}

/// 子 → 本体の1行
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromChild {
    /// 知らせ：用意ができた（`version` は共有メモリの形の版）
    Ready { id: u64, version: u32 },
    /// 返事：並びの L（出力のレートのフレーム）
    Latency { id: u64, latency: u32 },
    /// 返事：状態
    Status { id: u64, rate: u32, chain: u32, processed: u64, returned: u64, dropped: u64 },
    /// 返事：保存して終わる（状態は先に `StateChanged` で送った。このあと子は終わる）
    Saved { id: u64, states: Vec<SavedState> },
    /// 返事：並び全体（読む・足す・外す・並べ替え）。`latency` は動いているプラグインの L の合計
    Chain { id: u64, latency: u32, plugins: Vec<PluginReport> },
    /// 返事：足さなかった（`plugin` に理由。合計の L が上限を超えるときは `TooLate` と、そのプラグインの L）
    Rejected { id: u64, plugin: PluginReport },
    /// 返事：状態（`GetState`。1つ）
    States { id: u64, states: Vec<SavedState> },
    /// 知らせ：L が変わった・レートの設定で上限に掛かった・プラグインの側でバイパスが変わった（B9）など、並びの様子が
    /// 変わった（3.8・3.10。100ms まとめてから）
    ChainChanged { id: u64, latency: u32, plugins: Vec<PluginReport> },
    /// 知らせ：状態が変わった（つまみを止めて 2 秒・窓を閉じた・保存して終わる。1行に1つ）
    StateChanged { id: u64, states: Vec<SavedState> },
    /// 知らせ：プラグインの窓が閉じた（×）
    EditorClosed { id: u64, index: u32 },
    /// 返事：済んだ
    Done { id: u64 },
    /// 返事：できなかった
    Failed { id: u64, reason: FailReason },
    /// 知らせ：ログの1行（本体が自分のログに書く）
    Log { id: u64, level: LogLevel, msg: String },
    /// 返事：探す役が読んだクラスの一覧（`Scan`）。読めなかったら `status` に理由（クラスは空）
    Classes { id: u64, #[serde(default)] status: Option<PluginStatus>, #[serde(default)] classes: Vec<ClassReport> },
}

impl FromChild {
    pub fn id(&self) -> u64 {
        match self {
            Self::Ready { id, .. }
            | Self::Latency { id, .. }
            | Self::Status { id, .. }
            | Self::Saved { id, .. }
            | Self::Chain { id, .. }
            | Self::Rejected { id, .. }
            | Self::States { id, .. }
            | Self::ChainChanged { id, .. }
            | Self::StateChanged { id, .. }
            | Self::EditorClosed { id, .. }
            | Self::Done { id }
            | Self::Failed { id, .. }
            | Self::Classes { id, .. }
            | Self::Log { id, .. } => *id,
        }
    }

    /// 頼みへの返事か（そうでなければ子から言い出した知らせ）
    pub fn is_reply(&self) -> bool {
        !matches!(
            self,
            Self::Ready { .. } | Self::Log { .. } | Self::ChainChanged { .. } | Self::StateChanged { .. } | Self::EditorClosed { .. }
        )
    }
}

/// 1行を作る（末尾に改行。JSON の文字列の中の改行はエスケープされるので、1行に収まる）
pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut v = serde_json::to_vec(msg).unwrap_or_default();
    v.push(b'\n');
    v
}

/// 読んだ1行の結果
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// 1行（改行は除いた）。`buf` に入っている
    Line,
    /// 相手が閉じた
    Eof,
    /// 行の長さが上限を超えた（それ以上読まない）
    TooLong,
}

/// 1行を読む。`max` バイトを超える行は、そこで読むのをやめて `TooLong`（際限なくメモリを使わないため）
pub fn read_line<R: BufRead>(r: &mut R, buf: &mut Vec<u8>, max: usize) -> io::Result<Line> {
    buf.clear();
    let n = r.by_ref().take(max as u64 + 1).read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(Line::Eof);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        return Ok(Line::Line);
    }
    if buf.len() > max {
        return Ok(Line::TooLong);
    }
    // 最後の行に改行が無い（相手がそのまま閉じた）
    Ok(Line::Line)
}

/// 本体の側：子の1行を読み解いて確かめる。形の違う行は Err（捨ててログ。子は止めない）
pub fn parse_from_child(line: &[u8]) -> Result<FromChild, Reject> {
    let mut m: FromChild = serde_json::from_slice(line).map_err(|_| Reject::Malformed)?;
    match &mut m {
        FromChild::Log { msg, .. } => *msg = clean_text(msg, LOG_MAX_CHARS),
        FromChild::Saved { states, .. } | FromChild::States { states, .. } | FromChild::StateChanged { states, .. } => {
            // 1行に載せる状態は1つまで（Saved は空）
            if states.len() > 1 || !states.iter().all(state_ok) {
                return Err(Reject::BadState);
            }
        }
        FromChild::Chain { plugins, .. } | FromChild::ChainChanged { plugins, .. } => {
            if plugins.len() > CHAIN_MAX {
                return Err(Reject::Malformed);
            }
            for p in plugins.iter_mut() {
                clean_report(p)?;
            }
        }
        FromChild::Rejected { plugin, .. } => clean_report(plugin)?,
        FromChild::Classes { classes, .. } => {
            if classes.len() > SCAN_CLASSES_MAX {
                return Err(Reject::Malformed);
            }
            for c in classes.iter_mut() {
                if !cid_ok(&c.cid) || c.sub_categories.len() > 16 {
                    return Err(Reject::Malformed);
                }
                c.cid = c.cid.to_ascii_uppercase();
                c.name = clean_name(&c.name);
                c.vendor = clean_name(&c.vendor);
                c.version = clean_name(&c.version);
                for sc in c.sub_categories.iter_mut() {
                    *sc = clean_text(sc, 32);
                }
            }
        }
        _ => {}
    }
    Ok(m)
}

/// 報告を確かめる（3.14）：CID の形・名前の文字
fn clean_report(p: &mut PluginReport) -> Result<(), Reject> {
    if !cid_ok(&p.cid) {
        return Err(Reject::Malformed);
    }
    p.name = clean_name(&p.name);
    p.vendor = clean_name(&p.vendor);
    p.version = clean_name(&p.version);
    Ok(())
}

/// 子の側：本体の1行を読み解く
pub fn parse_to_child(line: &[u8]) -> Result<ToChild, Reject> {
    serde_json::from_slice(line).map_err(|_| Reject::Malformed)
}

/// 捨てた理由（ログに出す。行の中身はログに写さない）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// JSON として読めない・知らない種類・欄が足りない
    Malformed,
    /// 状態の形が違う・大きすぎる
    BadState,
}

/// 名前を確かめる（3.14）：制御文字と向きを変える文字を外し、128 字までにする
pub fn clean_name(s: &str) -> String {
    clean_text(s, NAME_MAX_CHARS)
}

fn clean_text(s: &str, max_chars: usize) -> String {
    s.chars().filter(|&c| !c.is_control() && !is_bidi_control(c)).take(max_chars).collect()
}

/// 向きを変える文字（表示の順を入れ替えて、名前や拡張子を偽れるもの）
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// CID の形（16進 32 字）
pub fn cid_ok(cid: &str) -> bool {
    cid.len() == 32 && cid.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 状態を確かめる（3.14）：CID は16進 32 字、中身は base64 で、コンポーネントとコントローラの元の大きさの合計が 16MiB まで
pub fn state_ok(s: &SavedState) -> bool {
    cid_ok(&s.cid) && blob_ok(&s.state)
}

/// 状態の中身の形と大きさ
pub fn blob_ok(b: &StateBlob) -> bool {
    let parts = [Some(&b.component), b.controller.as_ref()];
    let mut total = 0usize;
    for p in parts.into_iter().flatten() {
        if p.len() % 4 != 0 || !p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/' || c == b'=') {
            return false;
        }
        total = total.saturating_add(p.len() / 4 * 3);
    }
    // パディングの分（最大で 2 バイトずつ）を見込んで、元の大きさの上限と比べる
    total <= STATE_MAX_BYTES + 4
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// base64 にする（標準の文字・パディングあり）
pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// base64 を戻す。形が違えば None
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.len() % 4 != 0 {
        return None;
    }
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (i, q) in b.chunks(4).enumerate() {
        let last = i + 1 == b.len() / 4;
        let pad = q.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n = 0u32;
        for &c in &q[..4 - pad] {
            n = n << 6 | val(c)?;
        }
        n <<= 6 * pad as u32;
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// 行の長さの上限（読み役が使う）
pub const fn line_max() -> usize {
    LINE_MAX
}

#[cfg(test)]
mod tests {
    //! プラグインの仕様 10.1 の `plugins::wire`
    use super::*;
    use std::io::{BufReader, Cursor};

    #[test]
    fn requests_round_trip_on_one_line() {
        let m = ToChild { id: 7, req: Request::SetRate { rate: 48_000 } };
        let line = encode(&m);
        assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
        assert_eq!(String::from_utf8(line.clone()).unwrap(), "{\"id\":7,\"t\":\"set_rate\",\"rate\":48000}\n");
        assert_eq!(parse_to_child(&line[..line.len() - 1]), Ok(m));
        let m = ToChild { id: 8, req: Request::SaveAndQuit };
        let line = encode(&m);
        assert_eq!(parse_to_child(&line[..line.len() - 1]), Ok(m));
        // 4段目のあとの直し：画面を開く頼みは本体の窓のハンドルを運ぶ。無い行（前の版の本体）は 0
        let m = ToChild { id: 9, req: Request::OpenEditor { index: 1, title: "x".into(), near: 0x1234_5678 } };
        let line = encode(&m);
        assert_eq!(parse_to_child(&line[..line.len() - 1]), Ok(m));
        assert_eq!(
            parse_to_child(b"{\"id\":9,\"t\":\"open_editor\",\"index\":1,\"title\":\"x\"}"),
            Ok(ToChild { id: 9, req: Request::OpenEditor { index: 1, title: "x".into(), near: 0 } })
        );
        // 子からの返事は同じ番号
        let r = FromChild::Latency { id: 7, latency: 480 };
        let line = encode(&r);
        let back = parse_from_child(&line[..line.len() - 1]).unwrap();
        assert_eq!((back.id(), back.is_reply()), (7, true));
        assert!(!FromChild::Ready { id: 1, version: 1 }.is_reply());
        // ログの中に改行があっても1行
        let line = encode(&FromChild::Log { id: 2, level: LogLevel::Info, msg: "a\nb".into() });
        assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
    }

    /// 壊れた JSON・知らない種類・欄の足りない行は捨てる
    #[test]
    fn malformed_and_unknown_lines_are_rejected() {
        for bad in [&b"{"[..], b"not json", b"{\"id\":1,\"t\":\"self_destruct\"}", b"{\"t\":\"latency\",\"latency\":1}", b"\xff\xfe", b""] {
            assert_eq!(parse_from_child(bad), Err(Reject::Malformed), "{:?}", String::from_utf8_lossy(bad));
        }
        assert_eq!(parse_to_child(b"{\"id\":1,\"t\":\"load_everything\"}"), Err(Reject::Malformed));
    }

    /// 長すぎる行は、上限を超えた所で読むのをやめる。ちょうど上限の行は読める
    #[test]
    fn long_lines_stop_at_the_limit() {
        let max = 16;
        let mut data = vec![b'a'; max];
        data.push(b'\n');
        data.extend(vec![b'b'; max + 5]);
        data.extend(b"\nrest\n");
        let mut r = BufReader::new(Cursor::new(data));
        let mut buf = Vec::new();
        assert_eq!(read_line(&mut r, &mut buf, max).unwrap(), Line::Line);
        assert_eq!(buf.len(), max);
        assert_eq!(read_line(&mut r, &mut buf, max).unwrap(), Line::TooLong);
        assert!(buf.len() <= max + 1);
        let mut r = BufReader::new(Cursor::new(b"last".to_vec()));
        assert_eq!(read_line(&mut r, &mut buf, max).unwrap(), Line::Line);
        assert_eq!(buf, b"last");
        assert_eq!(read_line(&mut r, &mut buf, max).unwrap(), Line::Eof);
        assert_eq!(line_max(), 64 << 20);
    }

    /// 名前：128 字まで・制御文字と向きを変える文字は外す。ログの行も同じ（512 字まで）
    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("Reverb\u{202E}3tsv.exe\u{0007}"), "Reverb3tsv.exe");
        assert_eq!(clean_name("\u{2066}EQ\u{2069}\t1"), "EQ1");
        assert_eq!(clean_name(&"あ".repeat(200)).chars().count(), 128);
        let line = encode(&FromChild::Log { id: 1, level: LogLevel::Warn, msg: format!("x\u{202E}{}", "y".repeat(1000)) });
        match parse_from_child(&line[..line.len() - 1]).unwrap() {
            FromChild::Log { msg, .. } => {
                assert_eq!(msg.chars().count(), LOG_MAX_CHARS);
                assert!(!msg.contains('\u{202E}'));
            }
            other => panic!("{other:?}"),
        }
    }

    fn blob(component: String, controller: Option<String>) -> StateBlob {
        StateBlob { component, controller }
    }

    /// 状態：CID の形・base64 の形・コンポーネントとコントローラの合計で 16MiB まで・1行に1つまで
    #[test]
    fn states_are_checked() {
        let ok = SavedState { index: 0, cid: "0123456789ABCDEF0123456789abcdef".into(), state: blob("AAAA".into(), None), uid: 7 };
        assert!(state_ok(&ok));
        assert!(!state_ok(&SavedState { cid: "xyz".into(), ..ok.clone() }));
        assert!(!state_ok(&SavedState { state: blob("AA!A".into(), None), ..ok.clone() }));
        assert!(!state_ok(&SavedState { state: blob("AAAA".into(), Some("AAA".into())), ..ok.clone() }));
        let max_b64 = STATE_MAX_BYTES.div_ceil(3) * 4;
        assert!(state_ok(&SavedState { state: blob("A".repeat(max_b64), None), ..ok.clone() }));
        assert!(!state_ok(&SavedState { state: blob("A".repeat(max_b64 + 4), None), ..ok.clone() }));
        // 2つに分けても合計で見る
        let half = "A".repeat(max_b64 / 2 + 8);
        assert!(!state_ok(&SavedState { state: blob(half.clone(), Some(half)), ..ok.clone() }));
        let line = encode(&FromChild::Saved { id: 3, states: vec![SavedState { cid: "bad".into(), ..ok.clone() }] });
        assert_eq!(parse_from_child(&line[..line.len() - 1]), Err(Reject::BadState));
        let line = encode(&FromChild::StateChanged { id: 4, states: vec![ok.clone(), ok] });
        assert_eq!(parse_from_child(&line[..line.len() - 1]), Err(Reject::BadState));
    }

    /// base64 の行き来（長さ 0〜5・全部のバイト）。形の違うものは戻さない
    #[test]
    fn base64_round_trips() {
        for n in 0..6 {
            let v: Vec<u8> = (0..n as u8).map(|i| i.wrapping_mul(97)).collect();
            assert_eq!(b64_decode(&b64_encode(&v)), Some(v));
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(b64_decode(&b64_encode(&all)), Some(all));
        assert_eq!(b64_encode(b"Man"), "TWFu");
        assert_eq!(b64_encode(b"Ma"), "TWE=");
        for bad in ["A", "AA=A", "A===", "AA==AAAA", "AA*A"] {
            assert_eq!(b64_decode(bad), None, "{bad}");
        }
    }

    /// 並びの報告：名前の文字を確かめ、CID の形が違えば捨てる。9つ以上も捨てる
    #[test]
    fn chain_reports_are_checked() {
        let rep = PluginReport {
            cid: "0123456789ABCDEF0123456789ABCDEF".into(),
            status: PluginStatus::Active,
            name: "Re\u{202E}verb\u{7}".into(),
            vendor: "V".into(),
            version: "1".into(),
            latency: 480,
            has_bypass: true,
            bypass: false,
            strong_reset: false,
            uid: 3,
        };
        let line = encode(&FromChild::Chain { id: 1, latency: 480, plugins: vec![rep.clone()] });
        match parse_from_child(&line[..line.len() - 1]).unwrap() {
            FromChild::Chain { plugins, .. } => assert_eq!(plugins[0].name, "Reverb"),
            other => panic!("{other:?}"),
        }
        let line = encode(&FromChild::Chain { id: 1, latency: 0, plugins: vec![PluginReport { cid: "zz".into(), ..rep.clone() }] });
        assert_eq!(parse_from_child(&line[..line.len() - 1]), Err(Reject::Malformed));
        let line = encode(&FromChild::ChainChanged { id: 1, latency: 0, plugins: vec![rep.clone(); CHAIN_MAX + 1] });
        assert_eq!(parse_from_child(&line[..line.len() - 1]), Err(Reject::Malformed));
        let line = encode(&FromChild::Rejected { id: 2, plugin: PluginReport { status: PluginStatus::TooLate, ..rep } });
        let m = parse_from_child(&line[..line.len() - 1]).unwrap();
        assert!(m.is_reply());
        assert!(!FromChild::EditorClosed { id: 1, index: 0 }.is_reply());
        // 並びの頼みは1行で行き来する
        let spec = PluginSpec { path: "C:\\x.vst3".into(), cid: "00".repeat(16), bypass: true, strong_reset: false, state: Some(blob("AAAA".into(), None)), uid: 9 };
        let m = ToChild { id: 9, req: Request::LoadChain { plugins: vec![spec] } };
        let line = encode(&m);
        assert_eq!(parse_to_child(&line[..line.len() - 1]), Ok(m));
    }
}
