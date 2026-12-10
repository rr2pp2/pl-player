//! プラグイン（VST3）を動かす別の処理（子）と、その受け渡し（プラグインの仕様 3章・8章）。
//!
//! 2段目・3段目で入れたもの（司令塔・画面・DB にはまだつながない。4段目）：
//! - `shm`：名前の無い共有メモリ（行きと帰りのブロックの輪）と合図。本体側は `audio::plugin_link::PluginPort` を実装する
//! - `wire`：制御の文（1行に JSON 1つ）の形と確かめ
//! - `supervisor`：本体の側。子を立てる・ジョブに入れる・書き役／読み役・見張り（落ちた・固まった）・ふつうに止める
//! - `host_main`：子の入口（`--pl-plugin-host`）。UI スレッド（隠し窓）・処理スレッド
//! - `chain`：子の処理の鎖（VST3 の並びを差し込む口）と、試験用の効果（`test-support` の機能のときだけ）
//! - `vst3_host`：子が VST3 を読んで動かす（読み込み・呼び順・ホストの口・処理スレッドを待たせない動かし直し。3段目）
//! - `editor`：子の、プラグイン自身の画面の窓（3段目）
//! - `limits`：決めた値（暫定を含む）の置き場所
//!
//! 4段目（本体の側。司令塔は `playback::plugin_control`）：
//! - `store`：並び・プリセット・見つかった一覧・状態の読み書き（5章）
//! - `scan`：探す（フォルダをたどる・moduleinfo.json・探す役の子に DLL を読ませる。4章）

pub mod chain;
mod editor;
pub mod host_main;
pub mod limits;
pub mod scan;
pub mod shm;
pub mod store;
pub mod supervisor;
pub(crate) mod vst3_host;
mod win;
pub mod wire;
