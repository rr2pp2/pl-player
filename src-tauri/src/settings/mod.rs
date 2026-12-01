//! 設定の保存（store）と、書き出し・読み込み（backup）。

pub mod backup;
/// v3.15.1：設定の読み込みの、フォルダの入れ替えと DB の書き込みを一続きにする控え（DB を確定させる前に落ちたら、次の起動で入れ替えを戻す）
pub(crate) mod journal;
pub mod store;
/// v3.15.0：設定の読み込みで、立ち絵・スキン・手で入れたアイコンのフォルダを丸ごと入れ替える部品（3つで共有）
pub(crate) mod swap;
pub(crate) mod zip;

/// テスト用：zip と同じ CRC-32（PNG の CRC もこれ）
#[cfg(test)]
pub(crate) fn test_crc32(data: &[u8]) -> u32 {
    zip::crc32(data)
}
