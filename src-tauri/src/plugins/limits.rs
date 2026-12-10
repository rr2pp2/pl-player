//! プラグインの受け渡しで決めた値（プラグインの仕様 11章「決めた値は1か所にまとめる」）。
//! 先に書く量と1ブロックの長さは `audio::sync::tuning`（`PLUGIN_AHEAD_MS`・`PLUGIN_BLOCK_MS`）、起こし役の周期も同じ所。

use std::time::Duration;

/// 行き・帰りのブロックの輪の数（B13。9章の1・3で見直す）
pub const RING_BLOCKS: usize = 64;
/// 出力のレートの上限（B13）。共有メモリの大きさはこのレートの 10ms で作り、レートが変わっても作り直さない
pub const MAX_RATE: u32 = 384_000;
/// 1ブロックの最大フレーム数（384kHz の 10ms）
pub const MAX_BLOCK_FRAMES: usize = (MAX_RATE as usize) * (crate::audio::sync::tuning::PLUGIN_BLOCK_MS as usize) / 1000;
/// 制御の1行の長さの上限（B13。状態を base64 で運ぶため）。超えたら、それ以上読まずに子を止める（3.3）
pub const LINE_MAX: usize = 64 << 20;
/// プラグインの名前の上限（字。3.14）
pub const NAME_MAX_CHARS: usize = 128;
/// 1つのプラグインの状態の上限（バイト。3.14）
pub const STATE_MAX_BYTES: usize = 16 << 20;
/// 子から来るログの1行の上限（字。案：ログは枠の番号・並びの位置・CID・何が起きたか、だけなので短い）
pub const LOG_MAX_CHARS: usize = 512;

/// 送ったいちばん古いブロックがこれだけ返らなければ、子を止める（B2。送ったブロックが無い間は数えない）
pub const HANG_AFTER: Duration = Duration::from_secs(2);
/// 制御の返事を待つ上限（B2）。超えても子は止めない（「応答していません」。3.3・3.9）
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// ふつうに止める（保存して終わる）とき、これだけ待って終わらなければ `TerminateProcess`（B2）
pub const STOP_GRACE: Duration = Duration::from_secs(3);
/// ふつうに止めたあと、読み役が子の最後の行（状態）を読み終えるのを待つ上限
pub const READ_DRAIN_WAIT: Duration = Duration::from_secs(2);

/// A37 の答え待ちの暫定：並びを読む返事の上限（1つあたり。3段目で使う）
pub const LOAD_REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// A37 の答え待ちの暫定：レートの設定の返事の上限
pub const RATE_REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// A37 の答え待ちの暫定：「動かし直しで無音」がこれだけ続いたら「応答していません」
pub const RESTART_SILENT_WARN: Duration = Duration::from_secs(1);
/// A37 の答え待ちの暫定：「動かし直しで無音」がこれだけ続いたら、落ちたときと同じ扱い（子を止めて素通り）
pub const RESTART_SILENT_STOP: Duration = Duration::from_secs(10);
/// 「動かし直しで無音」を数えるのは、帰りがこの間に届いているときだけ（ブロックが途切れたら 0 に戻す。11章）
pub const SILENT_FLOW_GAP: Duration = Duration::from_millis(200);

/// 見張りが見に行く間隔
pub const WATCH_INTERVAL_MS: u32 = 50;
/// 見張りが前に見てからこれ以上空いたら（PC のスリープ明けなど）、固まった・無音の数えを始め直す（3.9）。
/// 音声スレッドが時計を付け直す長さ（`audio::sync::tuning::STALL_RESET_MS`）と同じ考え方・同じ値
pub const WATCH_RESET: Duration = Duration::from_millis(crate::audio::sync::tuning::STALL_RESET_MS);

/// 子から来るログの行の頻度の上限（1 秒あたり）。超えた分は数えて捨て、次の 1 秒の始めにまとめて1行で知らせる。
/// 形の違う行を捨てた知らせも同じ数えに入れる（子が本体のログを埋めないため）
pub const LOG_LINES_PER_SEC: u32 = 50;
/// 制御の行を読む入れ物は、長い行を読んだあとこの大きさまで戻す（64MiB の行を1回読んだあとも持ち続けないため）
pub const READ_BUF_KEEP: usize = 64 * 1024;

/// 1つの出力の並びに入れられる数（要件）
pub const CHAIN_MAX: usize = 8;

// ---- 4段目（司令塔・探す・保存。プラグインの仕様 2章・4章・5章）----

/// 探す役の子の枠の番号（出力の枠 0〜2 の次。子のログの「output 3」は探す役）
pub const SCAN_SLOT: usize = crate::audio::SLOTS;
/// 探す役が1つのファイルを読むのを待つ上限（B2。過ぎたら「読めなかった」として子を立て直し、続きから探す。B24）
pub const SCAN_FILE_TIMEOUT: Duration = Duration::from_secs(30);
/// 探す役の子の用意を待つ上限（過ぎたら立て直す。続けて3回だめならやめる）
pub const SCAN_READY_TIMEOUT: Duration = Duration::from_secs(30);
/// 探すフォルダの数の上限（作者が足すもの。決まった場所は数えない。A25）
pub const FOLDERS_MAX: usize = 8;
/// 探す深さ（A25）
pub const SCAN_DEPTH: usize = 8;
/// 探すときにたどるフォルダの数の上限（足したフォルダが `C:\` のように大きいとき、歩くだけで終わらなくならないように。4段目の直し）
pub const SCAN_DIRS_MAX: usize = 20_000;
/// 見つかった一覧の上限（A25）
pub const CATALOG_MAX: usize = 1000;
/// 読めなかったファイルを覚える数
pub const FAILED_MAX: usize = 1000;
/// プリセットの数と名前の上限（A25）
pub const PRESETS_MAX: usize = 50;
pub const PRESET_NAME_MAX_CHARS: usize = 64;
/// 外した出力の並びの覚え（5.2。出力の覚えと同じ 32 件）
pub const REMEMBER_CHAINS_MAX: usize = 32;
/// 子の用意（立ててから `Ready` まで）を待つ上限。過ぎたら止まったのと同じ扱い（A37 の暫定。3.12）
pub const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// 決まった探す場所（要件）
pub const DEFAULT_FOLDER: &str = r"C:\Program Files\Common Files\VST3";
/// 子が L の知らせをまとめる長さ（B19。つまみを回している間に何度も来るプラグインのため）
pub const LATENCY_NOTICE_DELAY: Duration = Duration::from_millis(100);
/// つまみの動きがこれだけ無くなったら、子が状態を本体へ送る（A10。5.3）
pub const STATE_IDLE_SAVE: Duration = Duration::from_secs(2);
/// 子の UI スレッドが、動かし直しの印・L の知らせ・状態の保存・プラグインから来た値を見直す間隔（11章「短いタイマーで
/// 印を見直す」。処理スレッドからの知らせが届かなかったときの守りも兼ねる）
pub const CHILD_TICK_MS: u32 = 50;
/// 子の UI スレッドが、処理スレッドが古い鎖を手放すのを待つ上限。過ぎたら外したプラグインを止めずに手放す
/// （処理スレッドが固まっている。本体の見張りが 2 秒で子を止める）
pub const CHAIN_SWAP_WAIT: Duration = Duration::from_secs(2);
/// プラグインの画面の窓の中身の大きさの上限（1辺。ピクセル。プラグインが言う大きさをここに収める。3.14）
pub const EDITOR_MAX_PX: i32 = 8192;
/// 状態を取る前に、回したつまみが処理スレッドへ渡るのを待つ上限（音が流れていなくても、処理スレッドが値を流す）
pub const EDIT_FLUSH_WAIT: Duration = Duration::from_millis(50);
/// つまみの変更を UI スレッドから処理スレッドへ渡す待ち行列の長さ（1つのプラグインごと）
pub const EDIT_QUEUE: usize = 1024;
/// 1ブロックで1つのプラグインへ渡す値の数（`IParameterChanges` の数）と、1つの値の点の数
pub const PARAM_SLOTS: usize = 64;
pub const PARAM_POINTS: usize = 16;

/// 並びの L の上限（出力のレートの 0.5 秒。3.6。ちょうど 0.5 秒は通る）
pub fn latency_ok(latency: u32, rate: u32) -> bool {
    latency <= rate / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_is_ten_ms_at_384k_and_latency_cap_is_half_a_second() {
        assert_eq!(MAX_BLOCK_FRAMES, 3_840);
        assert!(latency_ok(24_000, 48_000));
        assert!(!latency_ok(24_001, 48_000));
        assert!(latency_ok(0, 48_000));
        assert_eq!(WATCH_RESET, Duration::from_secs(1));
        assert!(WATCH_RESET > Duration::from_millis(WATCH_INTERVAL_MS as u64 * 4) && WATCH_RESET < HANG_AFTER);
    }
}
