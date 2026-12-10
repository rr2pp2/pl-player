//! 試験用プラグインの相方の DLL（B22）。本体が読み込み時に名前で引く

/// 本体が「相方が読めた」ことを確かめる値
#[no_mangle]
pub extern "C" fn pl_test_companion_value() -> u32 {
    0x504C
}
