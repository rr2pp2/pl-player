// 設定のバックアップ（zip）の画面側（v3.14.0）：読み込む前の確認の文・書き出しと読み込みのあとの知らせ（立ち絵の数・手で直したタグの印）・
// 読み込みのあとに立ち絵の一覧を読み直すこと・報告の形が Rust（settings::backup::BackupReport）と同じこと。
// 走らせ方（プロジェクトのフォルダで。依存は要らない。Node 24 の型の取り外しで .ts をそのまま読む）：
//   node --test scripts/settings-backup.test.mts
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { backupReportTexts, errorText, settingsBackupHint, settingsImportConfirm } from "../src/messages/ja.ts";
import type { BackupReport } from "../src/ipc/types.ts";

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");

const base: BackupReport = {
  playlists: 1,
  playlistTracks: 2,
  playlistTracksMissing: 0,
  favorites: 3,
  favoritesMissing: 0,
  folders: 1,
  background: true,
  foldersRejected: 0,
  backgroundRejected: false,
  outputs: false,
  avatars: 0,
  avatarsReplaced: false,
  avatarsSkipped: 0,
  tagEdits: 0,
  tagEditsMissing: 0,
};

test("v3.14.0：報告の項目は Rust の BackupReport と同じ名前（camelCase）", () => {
  const rs = read("../src-tauri/src/settings/backup.rs");
  const body = rs.slice(rs.indexOf("pub struct BackupReport {"), rs.indexOf("}", rs.indexOf("pub struct BackupReport {")));
  const fields = [...body.matchAll(/pub (\w+):/g)].map((m) => m[1].replace(/_(\w)/g, (_, c: string) => c.toUpperCase()));
  assert.deepEqual(fields.sort(), Object.keys(base).sort());
});

test("v3.14.0：読み込む前の確認は、立ち絵が置き換わって戻せないことを書き、危険な確認（最初のフォーカスは「キャンセル」）で出す", () => {
  const b = settingsImportConfirm.body;
  assert.match(b, /この PC の立ち絵を全部消して、zip の立ち絵に置き換えます（元に戻せません/);
  assert.match(b, /前の版で書き出した zip では、立ち絵は今のままです/);
  assert.match(b, /お気に入りと手で直したタグの印は足します/);
  // 3.13.1 までの文（オフになるもの）は残す
  assert.match(b, /「歌詞をネットから取る」と「ごみ箱へ移す」ボタンは、読み込んだ内容にかかわらずオフになります/);
  const view = read("../src/views/SettingsView.tsx");
  assert.ok(view.includes("const ok = await confirmDialog(settingsImportConfirm.title, settingsImportConfirm.body, settingsImportConfirm.ok, true);"));
  assert.ok(view.includes("if (ok) api.settingsImport().then((r) => report(r, \"import\"))"));
  // 設定の欄の説明：立ち絵の画像も入ること・人に渡すときの注意
  assert.match(settingsBackupHint, /追加した立ち絵（画像も）・手で直したタグの印/);
  assert.match(settingsBackupHint, /再生デバイスの名前と立ち絵の画像が入るので、人に渡すときは気をつけてください/);
  assert.ok(view.includes('<span className="hint">{settingsBackupHint}</span>'));
});

test("v3.14.0：読み込んだあとの知らせに立ち絵の数（置き換えたときだけ）と手で直した印の数。無かった曲に印の分も数える", () => {
  // 立ち絵の欄の無い zip（3.13.1 まで）：3.13.1 と同じ文
  assert.deepEqual(backupReportTexts(base, "import"), [{ level: "info", text: "設定を読み込みました（プレイリスト1件・フォルダ1件）" }]);
  // 置き換えた（0 体の zip でも「置き換え」と出す。全部消えたことが分かるように）
  for (const n of [0, 2]) {
    const t = backupReportTexts({ ...base, avatarsReplaced: true, avatars: n }, "import");
    assert.equal(t[0].text, `設定を読み込みました（プレイリスト1件・フォルダ1件・立ち絵${n}体（この PC の立ち絵と置き換え））`);
  }
  const t = backupReportTexts({ ...base, avatarsReplaced: true, avatars: 2, tagEdits: 4, tagEditsMissing: 1, favoritesMissing: 2 }, "import");
  assert.equal(t[0].text, "設定を読み込みました（プレイリスト1件・フォルダ1件・立ち絵2体（この PC の立ち絵と置き換え）・手で直したタグの印4曲）");
  assert.deepEqual(t[1], {
    level: "error",
    text: "この PC のライブラリに見つからない曲が 3 件ありました（プレイリスト 0・お気に入り 2・手で直したタグの印 1）。曲の場所が違う可能性があります。",
  });
  // 印の無かった曲が無いときは、3.13.1 と同じ文
  assert.equal(
    backupReportTexts({ ...base, playlistTracksMissing: 1 }, "import")[1].text,
    "この PC のライブラリに見つからない曲が 1 件ありました（プレイリスト 1・お気に入り 0）。曲の場所が違う可能性があります。",
  );
  // ほかの知らせは 3.13.1 と同じ順・同じ文
  const all = backupReportTexts({ ...base, foldersRejected: 2, backgroundRejected: true }, "import");
  assert.deepEqual(all.map((x) => x.text).slice(1), ["ネットワーク上の場所なので、ライブラリのフォルダ 2 件を入れませんでした。", "背景画像は画像として読めなかったので、読み込みませんでした。"]);
});

test("v3.14.0：書き出したあとの知らせに立ち絵の数と手で直した印の数。読めない立ち絵を入れなかったら知らせる", () => {
  assert.deepEqual(backupReportTexts({ ...base, avatars: 2, tagEdits: 5 }, "export"), [
    { level: "info", text: "設定を書き出しました（プレイリスト1件・お気に入り3曲・フォルダ1件・立ち絵2体・手で直したタグの印5曲）" },
  ]);
  const t = backupReportTexts({ ...base, avatars: 1, avatarsSkipped: 1 }, "export");
  assert.deepEqual(t[1], { level: "error", text: "読めない立ち絵 1 体は、zip に入れませんでした。" });
  // 大きすぎて書かなかったとき・zip の立ち絵が使えなくて断ったときの文がある（Rust の ErrorKind と同じ名前）
  assert.match(errorText.settings_too_large, /書き出しませんでした（読み込めるのは 96MB まで）/);
  assert.match(errorText.settings_avatars_invalid, /何も読み込みませんでした.*この PC の設定と立ち絵はそのままです/);
  // v3.14.0 の直し：この PC の立ち絵のフォルダの側の理由（リンク・使われていて入れ替えられない）は、zip の不備とは別の文
  assert.match(errorText.settings_avatars_folder, /この PC の立ち絵のフォルダを入れ替えられなかったので、何も読み込みませんでした.*zip は読めます/);
  assert.ok(!errorText.settings_avatars_folder.includes("zip の立ち絵に使えないもの"));
  const rs = read("../src-tauri/src/error.rs");
  assert.ok(rs.includes("    SettingsAvatarsInvalid,") && rs.includes("    SettingsAvatarsFolder,") && rs.includes("    SettingsTooLarge,"));
});

test("v3.14.0：立ち絵を置き換えたら、設定の「着せ替え」の立ち絵の一覧を読み直す（置き換えなかったときは読み直さない）", () => {
  const view = read("../src/views/SettingsView.tsx");
  assert.ok(view.includes('import { bumpSkinList } from "../stores/skin";'));
  assert.ok(view.includes('if (kind === "import" && r.avatarsReplaced) bumpSkinList();'));
  // 一覧の欄は、この数が変わると読み直す
  const avatars = read("../src/views/SettingsAvatars.tsx");
  assert.ok(avatars.includes("const ver = useStore(skinListVersion);"));
  assert.ok(/useEffect\(\(\) => \{\s*void loadAvatars\(\);\s*\}, \[ver, st\?\.effectiveId\]\);/.test(avatars));
});
