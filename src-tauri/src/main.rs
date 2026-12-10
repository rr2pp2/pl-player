// リリース版でコンソール窓を出さない
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // プラグインを動かす子（`--pl-plugin-host`）はここで分かれる（プラグインの仕様 3.2）
    if let Some(code) = pl_player_lib::plugin_host_main() {
        std::process::exit(code);
    }
    pl_player_lib::run()
}
