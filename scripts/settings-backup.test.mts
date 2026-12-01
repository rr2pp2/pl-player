// 設定のバックアップ（zip）の画面側（v3.14.0）：読み込む前の確認の文・書き出しと読み込みのあとの知らせ（立ち絵の数・手で直したタグの印）・
// 読み込みのあとに立ち絵の一覧を読み直すこと・報告の形が Rust（settings::backup::BackupReport）と同じこと。
// v3.15.0：スキン・手で入れたアイコンの画像・歌詞を足した（確認の文・知らせ・取り違えたときの文・読み込みのあとに読み直すもの）。
// 走らせ方（プロジェクトのフォルダで。依存は要らない。Node 24 の型の取り外しで .ts をそのまま読む）：
//   node --test scripts/settings-backup.test.mts
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { backupReportTexts, errorText, settingsBackupHint, settingsImportConfirm, skinNoticeText } from "../src/messages/ja.ts";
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
  skins: 0,
  skinsReplaced: false,
  skinsSkipped: 0,
  skinActiveMissing: false,
  icons: 0,
  iconsReplaced: false,
  iconsSkipped: 0,
  lyrics: 0,
  lyricsMissing: 0,
  lyricsSkipped: 0,
  skinsUnreadable: false,
  iconsUnreadable: false,
  avatarsUnreadable: false,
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
  assert.ok(view.includes('<span className="hint">{settingsBackupHint}</span>'));
});

test("v3.15.0：読み込む前の確認に、スキンと手で入れたアイコンが置き換わること・使うスキンが切り替わること・歌詞が上書きされることを書く", () => {
  const b = settingsImportConfirm.body;
  assert.match(b, /スキンと手で入れたアイコンも同じく、この PC のものを全部消して zip のものに置き換え、書き出したときに使っていたスキンに切り替えます（元に戻せません）/);
  // 検査 1 回目 P1（作者の決定）：歌詞は曲ごと丸ごと置き換わり、手で入れた歌詞が消えることもある、と書く
  assert.match(b, /歌詞は、この PC のライブラリにある同じ場所の曲に入れます。zip に歌詞がある曲は、その曲の歌詞（手で入れた歌詞・ネットから取った歌詞・時刻の補正）が丸ごと zip のものに置き換わり、手で入れた歌詞が消えることもあります（元に戻せません）/);
  // 置き換えの文は立ち絵の文のあと・オフになるものの文の前（読む順）
  assert.ok(b.indexOf("立ち絵を全部消して") < b.indexOf("スキンと手で入れたアイコンも") && b.indexOf("歌詞は、") < b.indexOf("「歌詞をネットから取る」"));
  // 欄の説明：入るもの全部と、人に渡すときの注意（スキン・アイコン・立ち絵の画像と歌詞）。「スキンは入りません」の文は消した
  assert.match(settingsBackupHint, /取り込んだスキンと使っているスキン・手で入れたアイコン（画像も）・追加した立ち絵（画像も）・手で直したタグの印・歌詞（1つの zip）/);
  assert.match(settingsBackupHint, /スキン・アイコン・立ち絵の画像、歌詞がそのまま入るので、人に渡すときは気をつけてください/);
  assert.ok(!settingsBackupHint.includes("入りません"));
  // 手で入れたアイコンの欄の説明も「画像は入りません」ではなくなった
  const icons = read("../src/views/SettingsIcons.tsx");
  assert.ok(!icons.includes("画像は入りません") && icons.includes("設定のバックアップ（zip）には、画像も入ります（3.15.0 から"));
  // 画像の無い枠を外した知らせの説明も、3.14.0 までの zip のことに直した
  const n = skinNoticeText({ code: "icon_fallback", id: null, error: "icon_broken", count: 1 });
  assert.match(n.detail, /3\.14\.0 までに書き出した設定のバックアップ（zip）には画像が入らない/);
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

test("v3.15.0：読み込んだあとの知らせに、スキン・アイコン（置き換えたときだけ。0 個でも）と歌詞の曲数（入れたときだけ）。見つからない曲に歌詞の分も数える", () => {
  for (const n of [0, 2]) {
    const t = backupReportTexts({ ...base, skinsReplaced: true, skins: n, iconsReplaced: true, icons: n }, "import");
    assert.equal(t[0].text, `設定を読み込みました（プレイリスト1件・フォルダ1件・スキン${n}個（この PC のスキンと置き換え）・手で入れたアイコン${n}個（この PC の手のアイコンと置き換え））`);
  }
  const t = backupReportTexts(
    { ...base, skinsReplaced: true, skins: 2, iconsReplaced: true, icons: 3, avatarsReplaced: true, avatars: 1, tagEdits: 4, lyrics: 5, lyricsMissing: 2, tagEditsMissing: 1 },
    "import",
  );
  assert.equal(
    t[0].text,
    "設定を読み込みました（プレイリスト1件・フォルダ1件・スキン2個（この PC のスキンと置き換え）・手で入れたアイコン3個（この PC の手のアイコンと置き換え）・立ち絵1体（この PC の立ち絵と置き換え）・手で直したタグの印4曲・歌詞5曲）",
  );
  assert.deepEqual(t[1], {
    level: "error",
    text: "この PC のライブラリに見つからない曲が 3 件ありました（プレイリスト 0・お気に入り 0・手で直したタグの印 1・歌詞 2）。曲の場所が違う可能性があります。",
  });
  // 歌詞だけが見つからない
  assert.equal(
    backupReportTexts({ ...base, lyricsMissing: 1 }, "import")[1].text,
    "この PC のライブラリに見つからない曲が 1 件ありました（プレイリスト 0・お気に入り 0・歌詞 1）。曲の場所が違う可能性があります。",
  );
  // 書き出したときのスキンが zip に無かった
  const m = backupReportTexts({ ...base, skinsReplaced: true, skinActiveMissing: true }, "import");
  assert.deepEqual(m[1], { level: "error", text: "zip を書き出したときに使っていたスキンが zip に入っていなかったので、既定の見た目にしました。" });
});

test("v3.14.0：書き出したあとの知らせに立ち絵の数と手で直した印の数。読めない立ち絵を入れなかったら知らせる", () => {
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

test("v3.15.0：書き出したあとの知らせに、スキン・アイコン・歌詞の数（0 でも出す。3.14.0 の立ち絵・印と同じ）。入れなかったものは知らせる", () => {
  assert.deepEqual(backupReportTexts(base, "export"), [
    { level: "info", text: "設定を書き出しました（プレイリスト1件・お気に入り3曲・フォルダ1件・スキン0個・手で入れたアイコン0個・立ち絵0体・手で直したタグの印0曲・歌詞0曲）" },
  ]);
  const t = backupReportTexts({ ...base, skins: 2, icons: 3, avatars: 2, tagEdits: 5, lyrics: 7, skinsSkipped: 1, iconsSkipped: 2, lyricsSkipped: 1 }, "export");
  assert.deepEqual(t, [
    { level: "info", text: "設定を書き出しました（プレイリスト1件・お気に入り3曲・フォルダ1件・スキン2個・手で入れたアイコン3個・立ち絵2体・手で直したタグの印5曲・歌詞7曲）" },
    // v3.15.1：リンクになっているスキンも、ここに数える（3.15.0 の検査3。Rust の skins_backup::export_entries）
    { level: "error", text: "読めないスキン・リンクになっているスキン・大きすぎるスキン（1つ 25MB まで）1 個は、zip に入れませんでした。" },
    { level: "error", text: "画像が見つからないか読めない手のアイコン 2 個は、zip に入れませんでした。" },
    { level: "error", text: "決まりに合わない歌詞（1曲 1MB まで・中身の無い歌詞）が 1 曲にあったので、その歌詞は zip に入れませんでした。" },
  ]);
  // 断る文（Rust の ErrorKind と同じ名前）。どれも「何も読み込みませんでした」。置き場所の理由は zip の不備とは別の文
  const rs = read("../src-tauri/src/error.rs");
  for (const [code, kind] of [
    ["settings_skins_invalid", "SettingsSkinsInvalid"],
    ["settings_skins_folder", "SettingsSkinsFolder"],
    ["settings_icons_invalid", "SettingsIconsInvalid"],
    ["settings_icons_folder", "SettingsIconsFolder"],
    ["settings_lyrics_invalid", "SettingsLyricsInvalid"],
  ] as const) {
    assert.match(errorText[code], /何も読み込みませんでした/, code);
    assert.ok(rs.includes(`    ${kind},`), kind);
  }
  assert.match(errorText.settings_skins_folder, /zip は読めます/);
  assert.match(errorText.settings_icons_folder, /zip は読めます/);
  assert.match(errorText.settings_too_large, /大きなスキン・立ち絵・アイコン・背景の画像を減らして/);
});

test("v3.15.0：取り違え（設定の zip をスキンの取り込みで・スキンの zip を設定の読み込みで開いた）は、開く場所を書いた専用の文", () => {
  assert.equal(errorText.skin_zip_is_settings, "これは設定のバックアップの zip です。「設定」→「アプリ」の「読み込む…」から開いてください。");
  assert.equal(errorText.settings_zip_is_skin, "これはスキンの zip です。「設定」→「着せ替え」の「＋ zip を取り込む…」から開いてください。");
  const rs = read("../src-tauri/src/error.rs");
  assert.ok(rs.includes("    SkinZipIsSettings,") && rs.includes("    SettingsZipIsSkin,"));
  // ボタンの名前は画面と同じ
  assert.ok(read("../src/views/SettingsSkins.tsx").includes('"＋ zip を取り込む…"'));
  assert.ok(read("../src/views/SettingsView.tsx").includes("読み込む…"));
});

test("v3.14.0・v3.15.0：立ち絵かスキンを置き換えたら着せ替えの一覧を読み直し、歌詞を入れたら出している歌詞を読み直す", () => {
  const view = read("../src/views/SettingsView.tsx");
  assert.ok(view.includes('import { bumpSkinList } from "../stores/skin";'));
  assert.ok(view.includes('if (kind === "import" && (r.avatarsReplaced || r.skinsReplaced)) bumpSkinList();'));
  assert.ok(view.includes('if (kind === "import" && r.lyrics > 0) void reloadLyrics();'));
  // 一覧の欄は、この数が変わると読み直す
  const avatars = read("../src/views/SettingsAvatars.tsx");
  assert.ok(avatars.includes("const ver = useStore(skinListVersion);"));
  assert.ok(/useEffect\(\(\) => \{\s*void loadAvatars\(\);\s*\}, \[ver, st\?\.effectiveId\]\);/.test(avatars));
  assert.ok(read("../src/views/SettingsSkins.tsx").includes("const ver = useStore(skinListVersion);"));
});

test("v3.15.0 の直し（検査 1 回目）：スキンは 30 個まで・読めなかったフォルダの欄は入れない・入れ替えを戻せなかったときの文", () => {
  // N1：書き出しで 30 個を超えたときの文は、どうすればよいか（使わないスキンを削除して 30 個以下に）が分かる
  assert.match(errorText.settings_too_many_skins, /30 個を超えているので、設定を書き出しませんでした/);
  assert.match(errorText.settings_too_many_skins, /使わないスキンを削除して 30 個以下にしてから/);
  assert.match(errorText.settings_skins_invalid, /30 個まで/);
  // N2：読めなかった欄の知らせ（読み込んでもその欄はそのまま）
  const t = backupReportTexts({ ...base, skinsUnreadable: true, avatarsUnreadable: true }, "export");
  assert.deepEqual(t[1], {
    level: "error",
    text: "スキン・立ち絵のフォルダを読めなかった（リンクになっている など）ので、スキン・立ち絵は zip に入れませんでした。この zip を読み込んでも、スキン・立ち絵は読み込む PC のままです。",
  });
  assert.equal(backupReportTexts(base, "export").length, 1);
  // N3：戻せなかったときの文
  assert.match(errorText.settings_rollback_failed, /元に戻せなかったものがあります。そのぶんは zip のものに替わったままです/);
  const rs = read("../src-tauri/src/error.rs");
  assert.ok(rs.includes("    SettingsTooManySkins,") && rs.includes("    SettingsRollbackFailed,"));
});
