//! 音声エンジン（専用スレッドで動く）。
//! デコード（Symphonia＋libopus）→ 曲の側の輪（2ch）→ 出力ごとの変換（rubato）→ 受け渡しの輪（rtrb）→ 出力（cpal / WASAPI）。
//! v3.8.0：出力は最大3つ。仮想の再生時計に合わせて、どの出力も同じ時刻に同じ所を鳴らす（仕様「同時再生と配信モード」13章）
//! v3.16.0：オンの仮想ケーブルは、入口と出口を別のスレッドで開いたままにする（cable_hold.rs。遅れを変えないため）
//! プラグイン（VST3）の1段目：出力ごとのプラグインとの受け渡しの口（plugin_link.rs）と、Lane の流し込み・響きを切る印・曲の終わりの押し出し
//! 2段目：起こし役（waker.rs）・子が止まったら受け渡しを外して素通りに戻す（thread.rs）。子との受け渡しそのものは `crate::plugins`
//! 9章の1 の数え（watch.rs。開発台帳の B25）：音の穴・帰りのブロックの異常・起こし役と音声スレッドの間隔を、1分ごとにログへ

pub mod cable_hold;
pub mod decoder;
pub mod devices;
pub mod engine;
mod lane;
pub mod latency;
pub mod output;
pub mod plugin_link;
#[cfg(any(test, feature = "test-support"))]
pub mod plugin_testkit;
pub mod resample;
pub mod song_ring;
pub mod sync;
mod thread;
mod waker;
mod watch;

pub use engine::{AudioEngine, Command, Event, OutputSpec, OutputSpecs, OutputStatus, UnavailableReason};
pub use output::{OutputBank, SLOTS};
