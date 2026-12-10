// プラグイン（VST®3。4段目。docs\プラグイン_仕様.md 2章・10.1 の「画面」）の画面の決まり。
// 行の幅（ボタン3つで名前の最低幅が入るか）・状態ごとの文と札・断りの印が1回で立つ・商標の1行が断りと設定の「ヘルプ」にある。
// 作者の決定 2026-12-10：並びの小窓の行に「…」のメニューを置かず（↑ ↓・削除・チェックを行に出す）、小窓の下の端の3つを「ヘルプ」のタブへ移した
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DETAIL, MIXER } from "../src/layout/detailLayout.ts";
import {
  errorText,
  fmtMs,
  helpText,
  noticeText,
  pluginAddErrorText,
  pluginBadge,
  pluginDialogStatus,
  pluginRowStatus,
  pluginSlotAlert,
  pluginSummary,
  pluginScanningText,
  pluginText,
  VST_TRADEMARK,
} from "../src/messages/ja.ts";
import type { PluginItemView, SlotPluginsView } from "../src/ipc/types.ts";
import { DEFAULT_TAB_ORDER, mergeTabOrder, SETTINGS_TABS } from "../src/layout/visibility.ts";
import { applyRowOp, createRowOpGuard, DOUBLE_CLICK_MS, emptyRowKeys, reconcileRowKeys, rowSignature, SETTLE_WAIT_MS } from "../src/layout/pluginRows.ts";

const read = (rel: string) => readFileSync(new URL(`../${rel}`, import.meta.url), "utf8");

function item(o: Partial<PluginItemView> = {}): PluginItemView {
  return { cid: "A".repeat(32), path: "C:\\VST3\\A.vst3", name: "Alpha", vendor: "v", version: "1", bypass: false, strongReset: false, status: "active", latencyMs: null, hasBypass: true, elsewhere: null, ...o };
}

function slot(o: Partial<SlotPluginsView> = {}): SlotPluginsView {
  return { slot: 0, state: "running", notResponding: false, latencyMs: 12.3, items: [item()], adding: false, addError: null, ...o };
}

test("2.1 の行の幅：ボタンを3つにすると、ミキサーの最低幅で名前に 48px が残らない。だから入れ口は「…」の中に置き、行のボタンは2つのまま", () => {
  const fs = 12 + 2; // --fs-small ＋ スキンの上限 2px（ui-detail.test.mts と同じ見積もり）
  const badge = 2 * fs + 6 * 2 + 2;
  const status = 5 * fs;
  const used = MIXER.icon + badge + status + MIXER.dbW + MIXER.topGap * 4;
  const top = (buttons: number) => DETAIL.mixerMin - MIXER.border - MIXER.padX * 2 - MIXER.rowPadX * 2 - buttons - MIXER.colGap;
  const three = 28 * 3 + 2 * 2;
  assert.ok(top(three) - used < MIXER.nameMin, "ボタン3つでも入るなら、仕様どおり行にボタンを置く");
  assert.equal(MIXER.buttons, 28 * 2 + 2, "行のボタンは2つのまま");
  assert.ok(top(MIXER.buttons) - used >= MIXER.nameMin);
  const mixer = read("src/layout/Mixer.tsx");
  assert.match(mixer, /プラグイン（VST®3）…/);
  // 「!」と縁は「…」のボタンに重ねる（幅を変えない）。読み上げの名前でも伝える
  assert.match(mixer, /plugin-alert-mark/);
  assert.match(mixer, /プラグインに問題があります/);
  const css = read("src/theme/base.css");
  assert.match(css, /\.mixer-row \.icon-btn\.plugin-alert \{\n  position: relative;\n  box-shadow: inset 0 0 0 1px var\(--c-danger\);/);
  assert.match(css, /\.plugin-alert-mark \{\n  position: absolute;/);
});

test("2.7 の状態ごとの文と札（どれも文字で出す。色だけで伝えない）", () => {
  assert.equal(pluginBadge(item()), null, "動いていて遅れが 0 なら札は出さない");
  assert.equal(pluginBadge(item({ latencyMs: 12.3 }))?.text, "遅れ 12 ms");
  assert.equal(pluginBadge(item({ latencyMs: 2.5 }))?.text, "遅れ 2.5 ms");
  assert.equal(pluginBadge(item({ bypass: true }))?.text, "切っています");
  assert.deepEqual(pluginBadge(item({ status: "not_found" })), { text: "見つかりません", danger: true, tip: pluginText.notFoundTip });
  const late = pluginBadge(item({ status: "too_late", latencyMs: 625 }))!;
  assert.equal(late.text, "遅れが大きくて使えません");
  assert.ok(late.danger && late.tip.includes("625 ms") && late.tip.includes("500 ms"));
  for (const st of ["not_x64", "not_stereo", "file", "init"] as const) {
    const b = pluginBadge(item({ status: st }))!;
    assert.equal(b.text, "読み込めません", st);
    assert.equal(b.tip, pluginText.reason[st], st);
  }
  assert.equal(pluginBadge(item({ status: "loading" }))?.text, "読み込んでいます…");
  // 行：止まった・応答していないは危険の色と「読み直す」。用意しているは「読み直す」無し
  assert.deepEqual(pluginRowStatus(slot({ state: "stopped" })), { text: "プラグインが止まりました", tip: "プラグインが止まりました", danger: true, reload: true });
  const nr = pluginRowStatus(slot({ notResponding: true }))!;
  assert.equal(nr.text, "プラグインが応答していません");
  assert.equal(nr.tip, "プラグインの画面の処理が応答していません");
  assert.ok(nr.danger && nr.reload);
  assert.deepEqual(pluginRowStatus(slot({ state: "preparing" })), { text: "プラグインを用意しています", tip: "プラグインを用意しています", danger: false, reload: false });
  assert.equal(pluginRowStatus(slot()), null);
  assert.equal(pluginRowStatus(slot({ state: "stopped", items: [] })), null, "並びが空なら出さない");
  // 「!」
  assert.ok(!pluginSlotAlert(slot()));
  assert.ok(pluginSlotAlert(slot({ items: [item(), item({ status: "not_found" })] })));
  assert.ok(pluginSlotAlert(slot({ state: "stopped" })));
  assert.ok(pluginSlotAlert(slot({ notResponding: true })));
  assert.ok(!pluginSlotAlert(slot({ state: "preparing" })));
  // 吹き出し
  assert.equal(pluginSummary(null), "プラグインはありません");
  assert.equal(pluginSummary(slot({ items: [item(), item(), item()] })), "プラグイン 3つ・遅れ 12 ms");
  assert.equal(pluginSummary(slot({ items: [item({ bypass: true })] })), "プラグイン 1つ・素通りしています");
  assert.equal(pluginSummary(slot({ state: "stopped" })), "プラグイン 1つ・素通りしています");
  // 小窓の状態の行
  assert.equal(pluginDialogStatus(slot()), "遅れ 12 ms（並びの合計は 500 ms まで）");
  assert.equal(pluginDialogStatus(slot({ state: "preparing" })), "読み込んでいます…");
  assert.equal(pluginDialogStatus(slot({ state: "none", items: [] })), "遅れ —（並びの合計は 500 ms まで）");
  assert.equal(fmtMs(0), "0 ms");
});

test("2.3・2.8 の文：足せなかった理由・探した結果・止まった知らせ。エラーの種類ごとの文がある", () => {
  assert.equal(pluginAddErrorText({ code: "too_late", name: "x", latencyMs: 625 }), "遅れが大きくて使えません（このプラグインの遅れ 625 ms。並びの合計は 500 ms まで）");
  assert.equal(pluginAddErrorText({ code: "not_x64", name: "x", latencyMs: null }), "このプラグインを読み込めませんでした（64bit の VST3 ではありません）");
  assert.equal(pluginAddErrorText({ code: "timeout", name: "x", latencyMs: null }), "このプラグインを読み込めませんでした（時間内に読み込めませんでした）");
  assert.equal(pluginAddErrorText(null), null);
  const n = (code: string, from: string | null = null, to: string | null = null) => noticeText({ level: "info", code, detail: "", from, to }).text;
  assert.equal(n("plugin_host_stopped", "1"), "出力1のプラグインが止まりました。詳細のミキサーから読み直せます");
  assert.equal(n("plugin_scan_done", "12", "3"), "12 個見つかりました（読めなかったファイル 3）");
  for (const code of ["plugin_invalid", "plugin_limit", "plugin_host_stopped", "plugin_busy", "plugin_folder_limit", "plugin_scan_busy", "plugin_preset_exists", "plugin_preset_limit"] as const) {
    assert.ok(errorText[code], code);
  }
  assert.equal(errorText.plugin_limit, "1つの出力に 8 つまでです。");
  // 「断った」は読み込みのときだけでなく、読んだあとの動かし直し・レートの設定を断ったときも同じ状態（3.11）。どちらにも合う文
  assert.ok(pluginText.reason.init.includes("断りました") && pluginText.reason.init.includes("レート"));
});

test("2.4 の断り：初めて足す・初めて探す・プリセットで初めて入るときに出し、「足す」で印を1つ保存する（印が立っていれば出さない）", () => {
  const dlg = read("src/layout/PluginDialog.tsx");
  assert.match(dlg, /export async function pluginNoticeOk\(\): Promise<boolean> \{\n  if \(plugins\.get\(\)\.noticeSeen\) return true;/);
  assert.match(dlg, /if \(ok\) await api\.pluginNoticeSeen\(\)/);
  // 使う所は3つ（足す・探し直す・プリセットの呼び出し）
  assert.equal(dlg.match(/await pluginNoticeOk\(\)/g)?.length, 3);
  assert.equal(pluginText.noticeTitle, "プラグインを使う前に");
  assert.ok(pluginText.noticeBody.startsWith("プラグイン（VST®3）は、それぞれの作り手のプログラムです。"));
  // 印は Rust が持ち、zip には入れない（settings::backup のテスト）
  const rs = read("src-tauri/src/playback/plugin_control.rs");
  assert.match(rs, /pub fn set_notice_seen\(&mut self\) \{\n        if !self\.doc\.notice_seen \{/);
});

test("6章の商標の1行：英語のまま、断りと設定の「ヘルプ」にある（並びの小窓の下の端には置かない。作者の決定 2026-12-10）。ロゴは置かない（素材を使ってよいと確かめられていない）", () => {
  assert.equal(VST_TRADEMARK, "VST is a registered trademark of Steinberg Media Technologies GmbH.");
  const dlg = read("src/layout/PluginDialog.tsx");
  // 断り（2.4）は変えない：断りの文のあとに商標の1行
  assert.match(dlg, /\$\{pluginText\.noticeBody\}\\n\\n\$\{VST_TRADEMARK\}/);
  assert.equal(dlg.match(/VST_TRADEMARK/g)?.length, 2, "読み込みと断りの2か所だけ（小窓の下の端に出さない）");
  assert.ok(pluginText.noticeBody.includes("『外へ通信しない』の約束の外"), "断りの文は前のまま");
  const help = read("src/views/SettingsHelp.tsx");
  assert.match(help, /<span lang="en">\{VST_TRADEMARK\}<\/span>/);
  assert.match(help, /<span>\{pluginText\.outsideWarranty\}<\/span>/);
  for (const [f, src] of [["PluginDialog.tsx", dlg], ["SettingsHelp.tsx", help]]) assert.ok(!/<img|logo/i.test(src), f);
  for (const f of ["README.md", "scripts/release-README.md"]) assert.ok(read(f).includes(VST_TRADEMARK), f);
});

test("作者の決定 2026-12-10：並びの小窓の下の端（商標の1行・保証の外・「第三者の表記…」）を無くし、設定の最後のタブ「ヘルプ」の節「プラグイン（VST®3）」へ移す", () => {
  // 小窓には残さない。下の端は「閉じる」だけ
  const dlg = read("src/layout/PluginDialog.tsx");
  for (const gone of ["plugin-foot", "outsideWarranty", "第三者の表記…", "pluginNotices", '"notices"', "<Notices"]) assert.ok(!dlg.includes(gone), gone);
  assert.match(dlg, /footer=\{\n        <button className="btn" onClick=\{props\.onClose\}>\n          閉じる\n        <\/button>\n      \}/);
  assert.ok(!pluginCss.includes(".plugin-foot {"));
  // タブ：「アプリ」の後ろ（最後）に「ヘルプ」。前の版で保存した並びでも「アプリ」のすぐ後ろに入る
  assert.deepEqual(SETTINGS_TABS[SETTINGS_TABS.length - 1], { id: "help", label: "ヘルプ" });
  assert.equal(DEFAULT_TAB_ORDER.indexOf("help"), DEFAULT_TAB_ORDER.indexOf("app") + 1);
  const old = ["app", "keys", "display", "skin", "device", "library", "lyrics"];
  const merged = mergeTabOrder(old);
  assert.equal(merged.indexOf("help"), merged.indexOf("app") + 1);
  // Rust はタブの名前を形だけ確かめる（知らない名前も残す）ので、"help" はそのまま保存される
  assert.match(read("src-tauri/src/settings/store.rs"), /fn tab_name_ok\(s: &str\) -> bool \{\n    !s\.is_empty\(\) && s\.len\(\) <= TAB_NAME_MAX && s\.starts_with\(\|c: char\| c\.is_ascii_lowercase\(\)\)/);
  const view = read("src/views/SettingsView.tsx");
  assert.match(view, /\{tab === "help" \? <HelpTab \/> : null\}/);
  // 節「プラグイン（VST®3）」に3つ：保証の外の文・商標の1行・第三者の表記（開いたり閉じたりできる）
  assert.equal(helpText.plugins.title, "プラグイン（VST®3）");
  const help = read("src/views/SettingsHelp.tsx");
  const sec = help.slice(help.indexOf("function PluginsHelp()"), help.indexOf("export function HelpTab()"));
  for (const need of ["{t.title}", "{pluginText.outsideWarranty}", "{VST_TRADEMARK}", "<PluginNotices />"]) assert.ok(sec.includes(need), need);
  assert.equal(pluginText.outsideWarranty, "プラグインがする通信は PL Player の保証の外です");
  // 第三者の表記：exe に埋め込んだ全文（plugin_notices）を、開いたときに読む。閉じれば隠れる
  const notices = help.slice(help.indexOf("function PluginNotices()"), help.indexOf("function PluginsHelp()"));
  assert.match(notices, /aria-expanded=\{open\} aria-controls="help-plugin-notices"/);
  assert.match(notices, /if \(next && text === null && load !== "loading"\) \{\n      setLoad\("loading"\);\n      api\.pluginNotices\(\)/);
  assert.match(notices, /\{open \? \(\n          <pre\n            id="help-plugin-notices"/);
  // 読んでいる間と読めなかったときは、枠の中に文で出す（空の枠を出さない。検査1回目の4）
  assert.match(notices, /\{text \?\? \(load === "failed" \? t\.noticesFailed : t\.noticesLoading\)\}/);
  assert.match(notices, /\(e\) => \{\n          setLoad\("failed"\);/);
  assert.match(notices, /aria-busy=\{load === "loading"\}/);
  assert.ok(helpText.plugins.noticesFailed.includes("読めませんでした") && helpText.plugins.noticesLoading.length > 0);
  assert.match(pluginCss, /\.plugin-badge\.danger,\n\.plugin-notices\.danger \{\n  color: var\(--c-danger\);/);
  assert.ok(helpText.plugins.noticesOpen !== helpText.plugins.noticesClose);
  // あとで節を足せる作り：タブの中身は節を並べる部品
  assert.match(help, /export function HelpTab\(\) \{\n  return \(\n    <>\n      <PluginsHelp \/>/);
});

test("6章の配る物：THIRD-PARTY-NOTICES.md を zip に THIRD-PARTY-NOTICES.txt として入れ、5/5 の zip の確かめ（entries）に含める。exe にも埋め込む", async () => {
  const { NOTICES_NAME, readNotices } = await import("./release.mts");
  assert.equal(NOTICES_NAME, "THIRD-PARTY-NOTICES.txt");
  const project = new URL("../", import.meta.url);
  const text = readNotices(decodeURIComponent(project.pathname.replace(/^\/([A-Za-z]:)/, "$1")));
  for (const need of ["Copyright (c) 2025, Steinberg Media Technologies GmbH", "## 2. vst3 0.3.0", "## 3. com-scrape-types 0.1.1", VST_TRADEMARK]) assert.ok(text.includes(need), need);
  assert.equal(text.match(/Permission is hereby granted/g)?.length, 3, "MIT の全文が3つ");
  const rel = read("scripts/release.mts");
  assert.match(rel, /\[setupName, PORTABLE_NAME, "README\.md", NOTICES_NAME\]\.map/);
  assert.match(rel, /for \(const e of entries\) \{/);
  assert.match(read("src-tauri/src/commands/plugins.rs"), /include_str!\("\.\.\/\.\.\/\.\.\/THIRD-PARTY-NOTICES\.md"\)/);
  assert.match(read("README.md"), /`THIRD-PARTY-NOTICES\.md`/);
  assert.match(read("scripts/release-README.md"), /`THIRD-PARTY-NOTICES\.txt`/);
});

test("4段目の直し：保存してあった並びかプリセットを読めなかったら、小窓に文字で出す（書き戻さないことを伝える）", () => {
  assert.ok(pluginText.saveBlocked.includes("読めませんでした") && pluginText.saveBlocked.includes("保存しません"));
  const dlg = read("src/layout/PluginDialog.tsx");
  assert.match(dlg, /\{v\.saveBlocked \? <p className="plugin-note danger">\{pluginText\.saveBlocked\}<\/p> : null\}/);
  assert.match(read("src-tauri/src/playback/plugin_control.rs"), /save_blocked: !\(self\.doc_ok && self\.presets_ok\),/);
});

test("4段目の直し2回目：フォルダを集めている間はたどった数を出し、上限に当たった探す場所は探し終えたあとに文字で出す", () => {
  assert.equal(pluginScanningText({ done: 0, total: 0, found: 0, failed: 0, walked: 150 }), "フォルダを見ています…（150 個）");
  assert.equal(pluginScanningText({ done: 3, total: 9, found: 2, failed: 1, walked: 0 }), "探しています…（3 / 9 個目）");
  const t = pluginText.scanLimited(["D:\\Big", "E:\\More"]);
  assert.ok(t.includes("D:\\Big、E:\\More") && t.includes("途中までしか探せなかった"));
  const dlg = read("src/layout/PluginDialog.tsx");
  assert.match(dlg, /<span role="status">\{pluginScanningText\(v\.scanning\)\}<\/span>/);
  assert.match(dlg, /\{v\.scanLimited\.length > 0 \? <p className="plugin-note danger plugin-scan-limited">\{pluginText\.scanLimited\(v\.scanLimited\)\}<\/p> : null\}/);
  const hub = read("src-tauri/src/playback/plugin_control.rs");
  assert.match(hub, /scan_limited: self\.catalog\.limited\.clone\(\),/);
  assert.match(read("src/stores/plugins.ts"), /scanLimited: \[\],/);
});

test("4段目のあとの直し：「＋ フォルダを足す…」はフォルダを選ぶ窓が出ている間は押せず、二重に開かない。その間は「探し直す」も押せない", () => {
  const store = read("src/stores/plugins.ts");
  // 守りは部品の外（小窓を閉じて開き直しても残る）。スキンの zip を選ぶ pickSkinZip と同じ形
  assert.match(store, /export const pluginFolderPicking = createStore\(false\);/);
  assert.match(
    store,
    /export async function pickPluginFolder\(\) \{\n  if \(pluginFolderPicking\.get\(\)\) return;\n  pluginFolderPicking\.set\(true\);\n  try \{\n    await api\.pluginFolderAdd\(\);\n  \} catch \(e\) \{\n    notify\(\{ level: "error", error: e \}\);\n  \} finally \{\n    pluginFolderPicking\.set\(false\);\n  \}\n\}/,
  );
  assert.match(read("src/stores/skin.ts"), /export async function pickSkinZip\(\) \{\n  if \(skinPicking\.get\(\)\) return;\n  skinPicking\.set\(true\);/);
  const dlg = read("src/layout/PluginDialog.tsx");
  // 窓を開くのは pickPluginFolder だけ（直に api.pluginFolderAdd を呼ばない）
  assert.ok(!dlg.includes("api.pluginFolderAdd"));
  assert.match(dlg, /disabled=\{picking \|\| v\.folders\.length >= v\.foldersMax\}\n        aria-busy=\{picking\}/);
  assert.match(dlg, /onClick=\{\(\) => void pickPluginFolder\(\)\}/);
  assert.match(dlg, /if \(pluginFolderPicking\.get\(\)\) return;\n    if \(!\(await pluginNoticeOk\(\)\)\) return;/);
  assert.match(dlg, /<button className="btn small-btn" disabled=\{picking\} onClick=\{start\}>\n            探し直す/);
});

const pluginCss = read("src/theme/base.css");
const cssRule = (sel: string) => {
  const at = pluginCss.indexOf("\n" + sel + " {");
  assert.ok(at >= 0, sel);
  return pluginCss.slice(at, pluginCss.indexOf("}", at));
};

test("4段目のあとの直し（小窓の置き場所）：並びの小窓は App の直下に置く（ミキサーの .panel の backdrop-filter の枠に閉じ込めない）。最小の窓でも窓いっぱいの高さを使える", () => {
  // 閉じ込めの元：.panel の backdrop-filter は、中の position: fixed の基準を .panel にする
  assert.match(cssRule(".panel"), /backdrop-filter:/);
  const mixer = read("src/layout/Mixer.tsx");
  assert.ok(!mixer.includes("<PluginDialog"), "ミキサーの行の中に小窓を置かない");
  assert.match(mixer, /closeMenu\(false\);\n              openPluginDialog\(s\.slot\);/);
  const dlg = read("src/layout/PluginDialog.tsx");
  assert.match(dlg, /export function PluginHost\(\) \{\n  const t = useStore\(dialogTarget\);/);
  // 確かめの小窓（DialogHost）が上に重なるよう、それより前。遅れを測るの小窓と同じ置き方
  assert.match(read("src/App.tsx"), /<PluginHost \/>\n      \{\/\* v3\.8\.0：遅れを測る小窓[^\n]*\*\/\}\n      <LatencyHost \/>\n      <DialogHost \/>/);
  // 小窓は窓いっぱい（余白 16px）まで高くなり、中身は小窓の中で送る。最小の窓（中身 480×480）で 448px
  assert.match(cssRule(".modal-backdrop"), /position: fixed;\n  inset: 0;/);
  assert.match(cssRule(".modal-backdrop"), /padding: 16px;/);
  assert.match(cssRule(".modal"), /max-height: 100%;/);
  assert.match(cssRule(".modal-body"), /overflow-y: auto;/);
  assert.equal(480 - 16 * 2, 448);
});

test("作者の決定 2026-12-10（行のメニュー）：並びの小窓の行に「…」のメニューを置かない。上へ・下へは ↑ ↓、外すは「削除」、強いリセットのチェックは名前の下の段に出しっぱなし", () => {
  const dlg = read("src/layout/PluginDialog.tsx");
  const row = dlg.slice(dlg.indexOf("function ItemRow("), dlg.indexOf("function Chain("));
  // メニューは無い（Popover・「…」のアイコン・開け閉めの状態）
  for (const gone of ["<Popover", 'from "../components/Popover"', "IconMore", "のその他", "setMenu", "aria-haspopup"]) assert.ok(!dlg.includes(gone), gone);
  assert.ok(!pluginCss.includes(".plugin-menu"), "メニューの CSS も残さない");
  // 引っぱって並べ替える取っ手は残す
  assert.match(row, /<span className="plugin-handle" \{\.\.\.s\.attributes\} \{\.\.\.s\.listeners\}[^>]*>\n        ⋮⋮/);
  // ↑ ↓：名前入りの title と aria-label。一番上の ↑・一番下の ↓ は押せない
  assert.equal(pluginText.moveUp("Alpha"), "Alphaを上へ");
  assert.equal(pluginText.moveDown("Alpha"), "Alphaを下へ");
  // 押せない ↑ ↓ は aria-disabled（disabled にすると、押したボタンが端に着いたときにフォーカスが落ちる。検査1回目の1）
  assert.match(row, /const top = index === 0;\n  const bottom = index >= props\.count - 1;/);
  assert.match(row, /aria-disabled=\{top \|\| busy\}\n          title=\{up\}\n          aria-label=\{up\}\n          onClick=\{\(e\) => \{\n            if \(!top\) props\.act\(\{ kind: "move", from: index, to: index - 1 \}, e\);/);
  assert.match(row, /aria-disabled=\{bottom \|\| busy\}\n          title=\{down\}\n          aria-label=\{down\}\n          onClick=\{\(e\) => \{\n            if \(!bottom\) props\.act\(\{ kind: "move", from: index, to: index \+ 1 \}, e\);/);
  assert.ok(!/plugin-move"\n?\s*disabled=/.test(row), "↑ ↓ に disabled を使わない");
  // 守りが効いている間（busy）は ↑ ↓・削除を薄くし、取っ手は引っぱれない（黙って捨てない。検査2回目の N2）。ほかのボタンは薄くしない
  assert.match(row, /const s = useSortable\(\{ id: props\.id, disabled: \{ draggable: busy \} \}\);/);
  assert.match(row, /className="btn small-btn danger"\n          aria-disabled=\{busy\}/);
  assert.equal(row.match(/busy\}/g)?.length, 3, "↑・↓・削除の3つだけ");
  assert.match(dlg, /act=\{act\} busy=\{busy\} \/>/);
  assert.match(cssRule('.btn[aria-disabled="true"]'), /opacity: 0\.45;/);
  assert.match(row, /<span aria-hidden="true">↑<\/span>/);
  assert.match(row, /<span aria-hidden="true">↓<\/span>/);
  // 削除：危ない操作の見た目。押したらすぐ外す（確かめない）
  assert.equal(pluginText.remove, "削除");
  assert.match(row, /<button\n          className="btn small-btn danger"\n          aria-disabled=\{busy\}\n          aria-label=\{pluginText\.removeLabel\(label\)\}\n          title=\{pluginText\.removeTip\}\n          onClick=\{\(e\) => props\.act\(\{ kind: "remove", index \}, e\)\}\n        >\n          \{pluginText\.remove\}/);
  assert.ok(!/confirmDialog/.test(row), "行の操作は確かめない");
  // 強いリセットのチェック：名前の欄の中、札と同じ段（.plugin-sub）
  assert.equal(pluginText.strongReset, "曲が変わるとき止めて動かし直す");
  const name = row.slice(row.indexOf('<span className="plugin-name">'), row.indexOf('<span className="plugin-row-buttons">'));
  const sub = name.slice(name.indexOf('<span className="plugin-sub">'));
  assert.ok(sub.indexOf("plugin-badge") >= 0 && sub.indexOf("plugin-badge") < sub.indexOf('<label className="plugin-strong">'), "札のあとにチェック");
  assert.match(sub, /checked=\{it\.strongReset\}\n              aria-label=\{`\$\{label\}：\$\{pluginText\.strongReset\}`\}\n              onChange=\{\(e\) => api\.pluginSetStrongReset\(slot, index, e\.target\.checked\)/);
  // ボタンの組：今の「一時的に切る」「画面を開く」はそのまま、並びは ↑ ↓ → 一時的に切る → 画面を開く → 削除
  const buttons = row.slice(row.indexOf('<span className="plugin-row-buttons">'));
  const at = (t: string) => buttons.indexOf(t);
  for (const t of ["新しい場所から読む", "↑", "↓", "一時的に切る", "画面を開く", "{pluginText.remove}"]) assert.ok(at(t) >= 0, t);
  assert.ok(at("↑") < at("↓") && at("↓") < at("一時的に切る") && at("一時的に切る") < at("画面を開く") && at("画面を開く") < at("{pluginText.remove}"));
  // ミキサーの行の「…」（入れ口。B38）は変えない
  assert.match(read("src/layout/Mixer.tsx"), /プラグイン（VST®3）…/);
});

test("4段目のあとの直し（行の札と名前の幅）・作者の決定 2026-12-10：行の札とチェックは名前の下の段に置き、名前は最低幅 96px を守る（チェックが1行で入る幅も）。入らなければボタンの組が次の段へ回り、札とチェックは重ならない", () => {
  const dlg = read("src/layout/PluginDialog.tsx");
  // 札とチェックは名前の欄（.plugin-name）の中。ボタンは組（.plugin-row-buttons）にまとめる
  const name = dlg.slice(dlg.indexOf('<span className="plugin-name">'), dlg.indexOf('<span className="plugin-row-buttons">'));
  assert.match(name, /<span className=\{"plugin-badge" \+ \(badge\.danger \? " danger" : ""\)\} title=\{badge\.tip\}>/);
  assert.match(name, /<label className="plugin-strong">/);
  assert.equal(dlg.match(/plugin-badge/g)?.length, 1, "札を名前の欄の外に置かない");
  assert.equal(dlg.match(/plugin-strong/g)?.length, 1, "チェックを名前の欄の外に置かない");
  const buttons = dlg.slice(dlg.indexOf('<span className="plugin-row-buttons">'), dlg.indexOf("function Chain("));
  for (const t of ["新しい場所から読む", "↑", "↓", "一時的に切る", "画面を開く", "{pluginText.remove}"]) assert.ok(buttons.includes(t), t);
  assert.match(cssRule(".plugin-row"), /flex-wrap: wrap;/);
  // 名前の欄の最低幅：名前の 96px と、チェック（文 15 字＋チェックと間）が1行で入る幅の広いほう
  assert.match(cssRule(".plugin-name"), /min-width: max\(96px, calc\(var\(--fs-small\) \* 15 \+ 24px\)\);/);
  assert.equal(pluginText.strongReset.length, 15, "文の字数を変えたら、.plugin-name の最低幅の 15 も合わせる");
  assert.match(cssRule(".plugin-name"), /flex: 1 1 0;/);
  assert.match(cssRule(".plugin-name-line,\n.plugin-name .plugin-badge"), /min-width: 0;\n  overflow: hidden;\n  text-overflow: ellipsis;\n  white-space: nowrap;/);
  // ボタンの組：1行の幅で行の折り返しを決め、次の段へ回っても入らなければ組の中で折り返す
  assert.match(cssRule(".plugin-row-buttons"), /flex: 0 1 auto;\n  max-width: 100%;\n  display: flex;\n  flex-wrap: wrap;/);
  // 下の段は折り返す（札とチェックを重ねない）。チェックの文も、万一入らなければはみ出さずに折り返す
  assert.match(cssRule(".plugin-sub"), /flex-wrap: wrap;/);
  assert.match(cssRule(".plugin-strong > span"), /overflow-wrap: anywhere;/);
  // 小窓の中に絶対位置で重ねるものを置かない
  for (const sel of [".plugin-row", ".plugin-name", ".plugin-sub", ".plugin-strong", ".plugin-row-buttons", ".plugin-move"]) assert.ok(!/position: absolute/.test(cssRule(sel)), sel);
  // 寸法は tokens.css の --fs-small（12px）にスキンの上限 +2px
  assert.match(read("src/theme/tokens.css"), /--fs-small: 12px;/);

  // 札の種類ごとに、いちばん狭い小窓（中身 480px の窓。小窓は窓いっぱいに出す）と、いちばん広い小窓（720px）で数える。
  // 数え方は上で読んだ作り（札とチェックが名前の欄の中か・行が折り返すか・名前の最低幅）から組む。
  // 1字はスキンの上限 +2px の大きさ（本文 14+2・小さい字 12+2）で見積もる。並びの小窓は App の直下に出すので、ミキサーの幅には関係しない
  const small = 12 + 2;
  const nameMin = Math.max(96, small * 15 + 24);
  const btn = (s: string) => s.length * small + 8 * 2 + 2;
  const arrow = Math.max(28, small + 6 * 2 + 2); // .plugin-move
  const handle = 2 * (14 + 2) + 4 * 2;
  const rowPad = 4 * 2;
  const gap = 6;
  const NEED = 96; // 名前に残したい幅（仕様 2.2）
  const check = 13 + 4 + pluginText.strongReset.length * small; // チェック・間・文
  assert.ok(check <= nameMin, `チェックが名前の欄の最低幅で1行に入る（${check}px / ${nameMin}px）`);
  const kinds: [string, Partial<PluginItemView>][] = [
    ["動いている（札なし）", {}],
    ["遅れ", { latencyMs: 10 }],
    ["切っています", { bypass: true, latencyMs: 10 }],
    ["見つかりません", { status: "not_found" }],
    ["見つかりません（新しい場所から読む）", { status: "not_found", elsewhere: "D:\\VST3\\A.vst3" }],
    ["遅れが大きくて使えません", { status: "too_late", latencyMs: 625 }],
    ["読み込めません", { status: "init" }],
    ["読み込んでいます", { status: "loading" }],
    ["止まっています", { status: "stopped" }],
  ];
  for (const win of [480, 720 + 16 * 2]) {
    const scrollbar = 15; // 小窓の中を縦に送るときの帯
    const W = Math.min(win - 16 * 2, 720) - 2 - 20 * 2 - scrollbar; // 小窓（窓 − 余白。720px まで） − 小窓の枠 − 小窓の中の左右の余白 − 送りの帯
    for (const [what, o] of kinds) {
      const it = item(o);
      const badge = pluginBadge(it);
      assert.equal(badge !== null, what !== "動いている（札なし）", `${what}: ${badge?.text}`);
      const group = [it.elsewhere ? btn("新しい場所から読む") : 0, arrow, arrow, btn("一時的に切る"), btn("画面を開く"), btn("削除")].filter((x) => x > 0);
      const groupW = group.reduce((a, b) => a + b, 0) + gap * (group.length - 1);
      const withGroup = W - rowPad - handle - gap - gap - groupW;
      // 名前が最低幅で入れば1段。入らなければボタンの組が次の段へ回る（行が折り返す）
      const nameW = withGroup >= nameMin ? withGroup : W - rowPad - handle - gap;
      assert.ok(nameW >= NEED, `${win}px ${what}: 名前 ${nameW}px`);
      assert.ok(nameW >= check, `${win}px ${what}: チェックが1行で入る（名前の欄 ${nameW}px）`);
      // 回ったボタンの組は、行の幅に入らなければ組の中で折り返す。どのボタンも1つなら行の幅に入る（はみ出さない）
      if (withGroup < nameMin) {
        const rows = groupW <= W - rowPad ? 1 : 2;
        assert.ok(Math.max(...group) <= W - rowPad, `${win}px ${what}: ボタン ${Math.max(...group)}px`);
        if (rows === 2) {
          // 2段に分けたとき、どちらの段も入る（前から詰めて、入らなくなったところで切る）
          let used = 0;
          let lines = 1;
          for (const b of group) {
            if (used > 0 && used + gap + b > W - rowPad) {
              lines++;
              used = b;
            } else used += (used > 0 ? gap : 0) + b;
          }
          assert.equal(lines, 2, `${win}px ${what}: ボタンの組は2段まで`);
        }
      }
      // 札とチェックが並んで入らなければ、チェックが次の行へ回る（.plugin-sub の折り返し。重ならない）。
      // 名前の欄が狭いほうの小窓では、長い札（「遅れが大きくて使えません」など）のときに2行になることを確かめておく（折り返しが要る場面がある）
      if (badge) {
        const together = badge.text.length * small + 10 + check <= nameW;
        if (win === 480 && badge.text === pluginText.tooLate) assert.ok(!together, `${what}: 札とチェックは2行に分かれる`);
      }
    }
  }
});

test("4段目のあとの直し（検査1回目の1）：小窓の上に確かめ・名前の入力を重ねたとき、Escape は一番上の小窓だけを閉じる（下の並びの小窓は閉じない）", () => {
  const modal = read("src/components/Modal.tsx");
  // 開いた順に重なりへ積み、閉じたら外す
  assert.match(modal, /const openModals: object\[\] = \[\];/);
  assert.match(modal, /openModals\.push\(me\);\n    return \(\) => \{\n      const i = openModals\.lastIndexOf\(me\);\n      if \(i >= 0\) openModals\.splice\(i, 1\);/);
  // 一番上でなければ受けない。受けたら preventDefault して、聞き手の順に頼らない（受け済みの Escape は誰も受けない）
  assert.match(
    modal,
    /if \(e\.key !== "Escape" \|\| e\.defaultPrevented\) return;\n      if \(openModals\[openModals\.length - 1\] !== me\) return;\n      e\.preventDefault\(\);\n      props\.onClose\(\);/,
  );
  assert.ok(!modal.includes('if (e.key === "Escape") props.onClose();'), "前の、どの小窓も閉じる形を残さない");
  // 確かめ・名前の入力（DialogHost）は並びの小窓より後に置く（あとに開く＝上）
  const app = read("src/App.tsx");
  assert.ok(app.indexOf("<PluginHost />") < app.indexOf("<DialogHost />"));
  // 並びの小窓から確かめ・名前の入力を出す所（保存・上書き・呼び出し・消す・断り）
  const dlg = read("src/layout/PluginDialog.tsx");
  assert.ok((dlg.match(/await (confirmDialog|promptText)\(/g)?.length ?? 0) >= 4);
});

test("4段目のあとの直し（検査1回目の5）：並びの小窓は開いたときの出力（枠とデバイス）を覚え、その出力が外されて同じ枠に別の出力が入っても、別の並びを映さない", () => {
  const dlg = read("src/layout/PluginDialog.tsx");
  assert.match(dlg, /const dialogTarget = createStore<\{ slot: number; deviceId: string \| null; name: string \} \| null>\(null\);/);
  assert.match(dlg, /dialogTarget\.set\(\{ slot, deviceId: s\.deviceId, name: slotName\(s\) \}\);/);
  assert.match(dlg, /const same = !!s && s\.deviceId === t\.deviceId;\n  return <PluginDialog slot=\{t\.slot\} gone=\{!same\}/);
  // 違う出力なら並びを読まず「この出力先はもうありません。」
  assert.match(dlg, /const sp = props\.gone \? null : v\.slots\[props\.slot\];/);
  assert.match(dlg, /if \(!sp\) \{\n    return \(\n      <Modal title=\{title\} onClose=\{props\.onClose\}>\n        <p className="plugin-empty">この出力先はもうありません。<\/p>/);
});

test("検査1回目の1：行の key は位置を入れず、前の並びから引き継ぐ（↑ ↓ で並びが変わっても行が作り直されず、押したボタンにフォーカスが残る）", () => {
  const dlg = read("src/layout/PluginDialog.tsx");
  const chain = dlg.slice(dlg.indexOf("function Chain("), dlg.indexOf("function ScanLine("));
  assert.ok(!/`\$\{i\}:/.test(dlg), "位置を key に入れない");
  assert.match(chain, /rows\.current = reconcileRowKeys\(rows\.current, sp\.items\);\n    return rows\.current\.keys;\n  \}, \[sp\.items\]\);/);
  assert.match(chain, /<ItemRow key=\{ids\[i\]\} id=\{ids\[i\]\}/);
  // 送るときに変え方を覚える（同じプラグインが2つあっても、その通りに key を動かす）
  assert.match(chain, /rows\.current = \{ \.\.\.rows\.current, op \};\n        const p = op\.kind === "move" \? api\.pluginMove\(sp\.slot, op\.from, op\.to\) : api\.pluginRemove\(sp\.slot, op\.index\);/);

  const it = (cid: string, path = `C:\\VST3\\${cid}.vst3`) => ({ cid, path });
  const A = it("A"), B = it("B"), C = it("C");
  let r = reconcileRowKeys(emptyRowKeys(), [A, B, C]);
  const [ka, kb, kc] = r.keys;
  assert.equal(new Set(r.keys).size, 3);
  // ほかの知らせ（並びは同じ）：key はそのまま
  assert.deepEqual(reconcileRowKeys(r, [A, B, C]).keys, [ka, kb, kc]);
  // 2行目を ↑（送った変え方あり）：key も一緒に動く
  r = reconcileRowKeys({ ...r, op: { kind: "move", from: 1, to: 0 } }, [B, A, C]);
  assert.deepEqual(r.keys, [kb, ka, kc]);
  assert.equal(r.op, null, "済んだ変え方は消す");
  // 変え方を送ったが、先に別の知らせ（並びは同じ）が来た：変え方は残して待つ
  let w = reconcileRowKeys({ ...r, op: { kind: "move", from: 2, to: 1 } }, [B, A, C]);
  assert.deepEqual(w.keys, [kb, ka, kc]);
  assert.deepEqual(w.op, { kind: "move", from: 2, to: 1 });
  w = reconcileRowKeys(w, [B, C, A]);
  assert.deepEqual(w.keys, [kb, kc, ka]);
  // 送った変え方が分からない変わり方（ドラッグを別の所から・プリセット）：同じプラグインを当てる
  assert.deepEqual(reconcileRowKeys(r, [C, B, A]).keys, [kc, kb, ka]);
  // 削除：残った行の key はそのまま
  assert.deepEqual(reconcileRowKeys({ ...r, op: { kind: "remove", index: 0 } }, [A, C]).keys, [ka, kc]);
  // 足す：新しい行にだけ新しい key
  const added = reconcileRowKeys(r, [B, A, C, it("D")]);
  assert.deepEqual(added.keys.slice(0, 3), [kb, ka, kc]);
  assert.ok(![ka, kb, kc].includes(added.keys[3]));
  // 同じプラグインが2つ（同じ CID とパス）：送った変え方どおりに、その行の key が動く
  let d = reconcileRowKeys(emptyRowKeys(), [A, A, B]);
  const [a1, a2, b1] = d.keys;
  // 入れ替えた後の並びは前と同じに見えるので、次の知らせで1回だけ動かす（React は行を並べ替えるだけで、作り直さない）
  d = reconcileRowKeys({ ...d, op: { kind: "move", from: 1, to: 0 } }, [A, A, B]);
  assert.deepEqual(d.keys, [a2, a1, b1]);
  assert.deepEqual(reconcileRowKeys(d, [A, A, B]).keys, [a2, a1, b1], "2回は動かさない");
  d = reconcileRowKeys({ ...d, op: { kind: "remove", index: 0 } }, [A, B]);
  assert.deepEqual(d.keys, [a1, b1], "外した行（1行目）の key だけが消える");
  // applyRowOp は dnd-kit の arrayMove と同じ動き。範囲の外は null
  assert.deepEqual(applyRowOp([1, 2, 3, 4], { kind: "move", from: 0, to: 2 }), [2, 3, 1, 4]);
  assert.equal(applyRowOp([1, 2], { kind: "move", from: 0, to: 5 }), null);
  assert.equal(applyRowOp([1, 2], { kind: "remove", index: 2 }), null);
});

test("検査1回目の2・3：↑ ↓・削除は、結果が届くまでと、マウスならダブルクリックの間（500ms）は次を受けない（詰まった・入れ替わった後の2回目が別の行に当たらない）", async () => {
  const dlg = read("src/layout/PluginDialog.tsx");
  const chain = dlg.slice(dlg.indexOf("function Chain("), dlg.indexOf("function ScanLine("));
  // 解く合図は、頼んだ出力の並びの形（rowSignature）が変わったとき（検査2回目の N1）
  assert.match(chain, /const guard = useMemo\(\(\) => createRowOpGuard\(plugins\.subscribe, \(\) => rowSignature\(plugins\.get\(\)\.slots\[slot\]\?\.items\)\), \[slot\]\);\n  useEffect\(\(\) => \(\) => guard\.dispose\(\), \[guard\]\);/);
  const A = { cid: "AA", path: "C:\\A.vst3" };
  const B = { cid: "BB", path: "C:\\B.vst3" };
  assert.equal(rowSignature([A, B]), rowSignature([{ ...A, cid: "aa" }, B]), "CID の大小は見ない");
  assert.notEqual(rowSignature([A, B]), rowSignature([B, A]));
  assert.equal(rowSignature(null), "");
  assert.match(chain, /const act: RowAction = \(op, e\) => void send\(op, e\.detail > 0, e\.detail > 1\);/);
  // ドラッグも同じ守りを通す
  assert.match(chain, /if \(from >= 0 && to >= 0\) send\(\{ kind: "move", from, to \}, false, false\);/);
  // 失敗は知らせてから守りへ返す（守りはすぐ解く）
  assert.match(chain, /return p\.catch\(\(e\) => \{\n          fail\(e\);\n          throw e;\n        \}\);/);
  assert.equal(DOUBLE_CLICK_MS, 500);

  // 守りの動き（時計と知らせを差し替えて数える）
  const subs = new Set<() => void>();
  const changes = (cb: () => void) => {
    subs.add(cb);
    return () => subs.delete(cb);
  };
  const emit = () => [...subs].forEach((f) => f());
  // 頼んだ出力の並びの形。change は並びが変わった知らせ、noise は関係ない知らせ（探す進み具合・ほかの出力・子の状態）
  let sig = "A\nB";
  let n = 0;
  const change = () => {
    sig = `shape${++n}`;
    emit();
  };
  const noise = () => emit();
  let timers: { at: number; f: () => void; dead: boolean }[] = [];
  let now = 0;
  const clock = {
    set: (f: () => void, ms: number) => {
      const t = { at: now + ms, f, dead: false };
      timers.push(t);
      return t;
    },
    clear: (t: unknown) => {
      (t as { dead: boolean }).dead = true;
    },
  };
  const advance = (ms: number) => {
    now += ms;
    for (const t of timers.filter((t) => !t.dead && t.at <= now)) {
      t.dead = true;
      t.f();
    }
    timers = timers.filter((t) => !t.dead);
  };
  const tick = () => new Promise((r) => setImmediate(r));
  const g = createRowOpGuard(changes, () => sig, clock);
  let sent = 0;
  const ok = () => {
    sent++;
    return Promise.resolve();
  };

  // マウスでダブルクリック：2回目（detail 2）は受けない
  assert.equal(g.run(ok, { mouse: true, repeat: false }), true);
  assert.equal(g.run(ok, { mouse: true, repeat: true }), false);
  assert.equal(sent, 1);
  // 返事と並びの知らせが届いても、500ms までは次のクリック（detail 1 でも）を受けない
  await tick();
  change();
  assert.equal(g.busy.get(), true);
  assert.equal(g.run(ok, { mouse: true, repeat: false }), false);
  advance(499);
  assert.equal(g.busy.get(), true);
  advance(1);
  assert.equal(g.busy.get(), false);
  assert.equal(g.run(ok, { mouse: true, repeat: false }), true);
  assert.equal(sent, 2);
  advance(500);
  await tick();
  change();
  assert.equal(g.busy.get(), false);

  // キーボード（detail 0）：結果が届けばすぐ次を受ける（Enter で続けて上へ動かせる）。届くまでは受けない
  assert.equal(g.run(ok, { mouse: false, repeat: false }), true);
  assert.equal(g.run(ok, { mouse: false, repeat: false }), false, "返事の前");
  await tick();
  assert.equal(g.busy.get(), true, "返事は来たが、並びの知らせがまだ");
  change();
  assert.equal(g.busy.get(), false);
  // 並びの知らせが返事より先に来ても同じ
  let resolve!: () => void;
  assert.equal(g.run(() => new Promise<void>((r) => (resolve = r)), { mouse: false, repeat: false }), true);
  change();
  assert.equal(g.busy.get(), true);
  resolve();
  await tick();
  assert.equal(g.busy.get(), false);
  // 失敗：すぐ解く
  assert.equal(g.run(() => Promise.reject(new Error("x")), { mouse: false, repeat: false }), true);
  await tick();
  assert.equal(g.busy.get(), false);
  // 検査2回目の N1：返事のあとに関係ない知らせが来ても解かない（並びがまだ古いので、古い位置の2回目が別の行を動かす）
  assert.equal(g.run(ok, { mouse: false, repeat: false }), true);
  await tick();
  noise();
  noise();
  assert.equal(g.busy.get(), true, "関係ない知らせでは解かない");
  assert.equal(g.run(ok, { mouse: false, repeat: false }), false, "古い位置の2回目を受けない");
  change();
  assert.equal(g.busy.get(), false, "頼んだ出力の並びが変わったら解く");
  // 返事の前に関係ない知らせが来て、返事のあとに並びが変わる、でも同じ
  let resolve2!: () => void;
  assert.equal(g.run(() => new Promise<void>((r) => (resolve2 = r)), { mouse: false, repeat: false }), true);
  noise();
  resolve2();
  await tick();
  assert.equal(g.busy.get(), true);
  change();
  assert.equal(g.busy.get(), false);
  // 返事のあと並びの知らせが来ない（並びが変わらない頼み）：SETTLE_WAIT_MS で解く
  assert.equal(g.run(ok, { mouse: false, repeat: false }), true);
  await tick();
  advance(SETTLE_WAIT_MS - 1);
  assert.equal(g.busy.get(), true);
  advance(1);
  assert.equal(g.busy.get(), false);
  // 閉じたら（dispose）解き、知らせの受け口も外す
  assert.equal(g.run(() => new Promise<void>(() => {}), { mouse: true, repeat: false }), true);
  g.dispose();
  assert.equal(g.busy.get(), false);
  assert.equal(subs.size, 0);
});
