-- プラグイン（VST3）の状態（4段目。プラグインの仕様 5.1・5.5）。
-- 1行に1つのプラグインの状態（コンポーネントとコントローラの2つ。どちらも子が getState で書いた中身そのまま）。
-- 並び（settings のキー `plugins`）かプリセット（キー `plugin_presets`）の1つだけが、この1行を番号（stateId）で指す
-- （同じ行を2か所から指さない。呼び出し・保存のたびに写す）。どこからも指されていない行は、起動のときに消す。
-- 表を足すだけで、今のデータは変えない。3.16.1 に戻すと、3.16.1 はこの表と新しいキーを読まずに残す（db\mod.rs の移行の回し方）。
-- updated_at は書いた時刻（1970-01-01 UTC からのミリ秒を10進の文字で。db::now_ms）。
CREATE TABLE IF NOT EXISTS plugin_states (
    id          INTEGER PRIMARY KEY,
    component   BLOB NOT NULL,
    controller  BLOB,
    updated_at  TEXT NOT NULL
);
