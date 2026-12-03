// v3.8.0：遅れを測る（仕様「同時再生と配信モード」2.3 ）の画面の側を確かめる。
//   - 入口のボタンを押せるか（流している間・鳴らせる出力先が2つ未満は押せず、理由を出す）
//   - 結果の1行に出すもの（届くまでの遅れ・入れる値・測れませんでした：理由）、「この値を入れる」で送るもの
//   - 録る所の選び方（自動の印・選び直しだけを送る）
//   - 理由の文が Rust の種類と1対1（足し忘れが無い）・画面の組み立て（ボタン2か所・小窓・閉じたらやめる）
//   - v3.16.0：仮想ケーブルを開いたままにする流れを開き直したあとの、測り直しの促し（remeasureNotice・入口のボタン）
//   - v3.16.1：入れても促しが残るときの添え書き（測り終えてから開き直された B1・開き終える前に測った B2）と、Rust の組み立て。
//     検査1回目の直し：測り終えた直後にも役を待つ（測る前と合わせて上限まで）・入れる前に待ちきれなければ印を付けない・入れています…
// 走らせ方（プロジェクトのフォルダで。依存は要らない。Node 24 の型の取り外しで .ts をそのまま読む）：
//   node --test scripts/ui-latency.test.mts
// 例の名前は架空。実在の曲名・アーティスト名・機器の製品名・ユーザー名は入れない。
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  ABORT_TEXT,
  anyCableHeld,
  appliedText,
  applyItems,
  captureChoices,
  captureFromKey,
  captureKey,
  captureName,
  captureOptions,
  FAIL_TEXT,
  LATENCY_NOT_ENOUGH,
  LATENCY_HOLD_CHANGED,
  LATENCY_HOLD_CHANGED_AFTER,
  LATENCY_HOLD_NOT_READY,
  LATENCY_HOLD_UNCHECKED,
  LATENCY_PLAYING,
  LATENCY_REMEASURE,
  LATENCY_TEXT,
  latencyBlocked,
  latencyRowModel,
  LOOPBACK_LABEL,
  msText,
  remeasureNotice,
  reportNotes,
  selectedCapture,
  skipText,
} from "../src/layout/latency.ts";
import type { LatencyReport, LatencyRow, OutputSlotView, OutputStatus } from "../src/ipc/types.ts";

const read = (rel: string) => readFileSync(new URL(`../${rel}`, import.meta.url), "utf8");

function slot(n: number, o: Partial<OutputSlotView> = {}): OutputSlotView {
  return {
    slot: n,
    deviceId: `dev-${n}`,
    savedName: `出力${n}の機器`,
    deviceName: `出力${n}の機器`,
    on: true,
    delayMs: 0,
    icon: null,
    autoIcon: "speaker",
    volume: 1,
    volumes: { normal: 1, detail: 1 },
    followMaster: true,
    status: "ok",
    reason: null,
    cableHeld: false,
    cableStale: false,
    ...o,
  };
}

function row(o: Partial<LatencyRow> = {}): LatencyRow {
  return {
    slot: 0,
    deviceId: "dev-0",
    name: "架空のヘッドホン",
    status: "ok",
    measured: true,
    capture: { kind: "loopback" },
    arrivalMs: 0.4,
    spreadMs: 0.3,
    hits: 6,
    fillMs: 33,
    delayMs: 0,
    fail: null,
    holdEpoch: null,
    holdChanged: false,
    ...o,
  };
}

test("入口を押せるか：流している間は押せない。鳴らせるオンの出力先が2つ未満でも押せない（オフ・切断中などは数えない）", () => {
  const two = { slots: [slot(0), slot(1), null] };
  assert.equal(latencyBlocked(two, false), null);
  assert.equal(latencyBlocked(two, true), LATENCY_PLAYING);
  assert.match(LATENCY_PLAYING, /流している間は測れません/);
  assert.equal(latencyBlocked({ slots: [slot(0), null, null] }, false), LATENCY_NOT_ENOUGH);
  for (const st of ["off", "disconnected", "unavailable", "duplicate"] as OutputStatus[]) {
    const v = { slots: [slot(0), slot(1, { status: st, on: st !== "off" }), null] };
    assert.equal(latencyBlocked(v, false), LATENCY_NOT_ENOUGH, st);
  }
  assert.equal(latencyBlocked({ slots: [null, null, null] }, false), LATENCY_NOT_ENOUGH);
  // 流しているときは、出力先の数より先に「流している」を出す
  assert.equal(latencyBlocked({ slots: [null, null, null] }, true), LATENCY_PLAYING);
});

test("結果の1行：届くまでの遅れ（小数1桁）と入れる値（今の値も）。今と同じなら「今と同じ」。ばらつきが 0.05ms 未満なら出さない", () => {
  const m = latencyRowModel(row({ arrivalMs: 0.42, spreadMs: 0.31, fillMs: 33, delayMs: 12 }));
  assert.equal(m.arrival, "0.4 ミリ秒（ばらつき 0.3 ミリ秒）");
  assert.equal(m.fill, "33 ミリ秒（今は 12 ミリ秒）");
  assert.equal(m.note, null);
  assert.equal(m.failed, false);
  assert.equal(latencyRowModel(row({ fillMs: 0, delayMs: 0, spreadMs: 0.01 })).fill, "0 ミリ秒（今と同じ）");
  assert.equal(latencyRowModel(row({ spreadMs: 0.01 })).arrival, "0.4 ミリ秒");
  assert.equal(msText(-0.04), "0.0 ミリ秒");
  assert.equal(msText(33.45), "33.5 ミリ秒");
});

test("測れなかった出力：「測れませんでした：理由」（色だけで伝えない）。値は出さない。測らない出力（オフなど）は理由の文だけ", () => {
  const f = latencyRowModel(row({ fail: "no_signal", arrivalMs: null, fillMs: null }));
  assert.equal(f.failed, true);
  assert.equal(f.fill, null);
  assert.equal(f.arrival, null);
  assert.equal(f.note, `測れませんでした：${FAIL_TEXT.no_signal}`);
  const cap = latencyRowModel(row({ fail: "capture_missing", arrivalMs: null, fillMs: null }));
  assert.match(cap.note!, /^測れませんでした：録る所のデバイスが見つかりません/);
  const off = latencyRowModel(row({ measured: false, status: "off", arrivalMs: null, fillMs: null, capture: null }));
  assert.deepEqual([off.note, off.failed, off.fill], [skipText("off"), false, null]);
  assert.equal(skipText("disconnected"), "切断中なので測れません");
  // 測れたが揃える相手がいない（もう片方が測れなかった）
  const alone = latencyRowModel(row({ fillMs: null }));
  assert.equal(alone.fill, null);
  assert.match(alone.note!, /揃える相手が測れなかった/);
});

test("「この値を入れる」で送るのは、値のある出力だけ（測ったときのデバイスの設定つき）。やめた結果では送らない。添える文", () => {
  const rep: LatencyReport = {
    abort: null,
    rows: [
      row({ slot: 0, deviceId: "dev-0", fillMs: 33 }),
      row({ slot: 1, deviceId: null, fillMs: 0, holdEpoch: 7 }),
      row({ slot: 2, deviceId: "dev-2", fail: "weak", arrivalMs: null, fillMs: null, holdEpoch: 9 }),
    ],
    holdUnsettled: false,
  };
  // v3.16.0：開いたままの流れの番号も送り返す（無ければ null）
  assert.deepEqual(applyItems(rep), [
    { slot: 0, deviceId: "dev-0", delayMs: 33, holdEpoch: null },
    { slot: 1, deviceId: null, delayMs: 0, holdEpoch: 7 },
  ]);
  assert.deepEqual(reportNotes(rep), ["測れなかった出力先は揃える相手に入っていません。その出力先の遅らせ量は変えません。"]);
  assert.deepEqual(applyItems({ ...rep, abort: "playing" }), []);
  assert.deepEqual(reportNotes({ ...rep, abort: "playing" }), []);
  const none: LatencyReport = {
    abort: null,
    rows: [row({ fillMs: null }), row({ slot: 1, fail: "gap", arrivalMs: null, fillMs: null })],
    holdUnsettled: false,
  };
  assert.deepEqual(applyItems(none), []);
  assert.match(reportNotes(none).join(""), /入れる値はありません/);
});

test("録る所：名前から選んだものに「（自動）」。先頭はループバック。自動の録音デバイスが一覧に無ければ足す。選び直しだけを送る", () => {
  const inputs = [
    { id: "in-1", name: "架空のマイク" },
    { id: "in-2", name: "CABLE Output (仮想ケーブル)" },
  ];
  const opts = captureOptions({ kind: "input", id: "in-2" }, inputs);
  assert.deepEqual(
    opts.map((o) => o.label),
    [LOOPBACK_LABEL, "録音：架空のマイク", "録音：CABLE Output (仮想ケーブル)（自動）"],
  );
  assert.equal(captureOptions({ kind: "loopback" }, inputs)[0].label, `${LOOPBACK_LABEL}（自動）`);
  const gone = captureOptions({ kind: "input", id: "in-x" }, inputs);
  assert.equal(gone.length, 4);
  assert.match(gone[3].label, /見つかりません.*（自動）/);
  for (const c of [{ kind: "loopback" as const }, { kind: "input" as const, id: "in:with:colons" }]) assert.deepEqual(captureFromKey(captureKey(c)), c);
  assert.equal(captureName(null, inputs), LOOPBACK_LABEL);
  assert.equal(captureName({ kind: "input", id: "in-1" }, inputs), "架空のマイク");
  const rows = [
    { slot: 0, name: "架空のヘッドホン", status: "ok" as OutputStatus, measurable: true, autoCapture: { kind: "loopback" as const }, delayMs: 0 },
    { slot: 2, name: "CABLE Input (仮想ケーブル)", status: "ok" as OutputStatus, measurable: true, autoCapture: { kind: "input" as const, id: "in-2" }, delayMs: 0 },
    { slot: 1, name: "架空のスピーカー", status: "off" as OutputStatus, measurable: false, autoCapture: { kind: "loopback" as const }, delayMs: 0 },
  ];
  assert.deepEqual(captureChoices(rows, {}, inputs), []);
  assert.deepEqual(captureChoices(rows, { "架空のヘッドホン": "loopback", "CABLE Input (仮想ケーブル)": "loopback", "架空のスピーカー": "input:in-1" }, inputs), [
    { slot: 2, capture: { kind: "loopback" } },
  ]);
});

test("選び直した録音デバイスが今の一覧に無い（抜いた）なら、選び直しを捨てて自動に戻す。見た目と送る値が食い違わない", () => {
  const inputs = [{ id: "in-1", name: "架空のマイク" }];
  const auto = { kind: "loopback" as const };
  assert.equal(selectedCapture(auto, inputs, undefined), "loopback");
  assert.equal(selectedCapture(auto, inputs, "input:in-1"), "input:in-1");
  assert.equal(selectedCapture(auto, inputs, "input:gone"), "loopback");
  // 自動が録音デバイスなら、抜いた選び直しは自動（その録音デバイス）に戻る
  assert.equal(selectedCapture({ kind: "input", id: "in-1" }, inputs, "input:gone"), "input:in-1");
  const rows = [{ slot: 0, name: "架空のヘッドホン", status: "ok" as OutputStatus, measurable: true, autoCapture: auto, delayMs: 0 }];
  assert.deepEqual(captureChoices(rows, { "架空のヘッドホン": "input:gone" }, inputs), []);
  assert.deepEqual(captureChoices(rows, { "架空のヘッドホン": "input:in-1" }, inputs), [{ slot: 0, capture: { kind: "input", id: "in-1" } }]);
  // 小窓：一覧を引いたら、一覧に無い選び直しを覚えからも消す。select の値と送る値は同じ決まり（selectedCapture）
  const dlg = read("src/layout/LatencyDialog.tsx");
  assert.match(dlg, /selectedCapture\(r\.autoCapture, s\.inputs, k\) !== k\) delete picked\[r\.name\]/);
  assert.match(dlg, /value=\{selectedCapture\(r\.autoCapture, setup\.inputs, choice\[r\.name\]\)\}/);
  assert.match(dlg, /captureChoices\(setup\.rows, choice, setup\.inputs\)/);
});

test("録る所を開けないときは、Windows のマイクへのアクセスも確かめるよう添える。Windows が断ったとき（capture_denied）は専用の文", () => {
  assert.match(FAIL_TEXT.capture_open, /マイクへのアクセス/);
  assert.match(FAIL_TEXT.capture_denied, /マイクへのアクセス/);
  assert.match(read("src-tauri/src/audio/latency/run.rs"), /cpal::ErrorKind::PermissionDenied => FailCode::CaptureDenied/);
});

test("理由の文は Rust の種類（FailCode・AbortCode）と1対1。型（types.ts）とも同じ", () => {
  const snake = (s: string) => s.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase();
  const variants = (src: string, name: string) => {
    const at = src.indexOf(`pub enum ${name} {`);
    assert.ok(at >= 0, name);
    const body = src.slice(at, src.indexOf("\n}", at));
    return [...body.matchAll(/^\s{4}([A-Z][A-Za-z]+),?$/gm)].map((m) => snake(m[1])).sort();
  };
  const fail = variants(read("src-tauri/src/audio/latency/mod.rs"), "FailCode");
  assert.ok(fail.length >= 15);
  assert.deepEqual(Object.keys(FAIL_TEXT).sort(), fail);
  const abort = variants(read("src-tauri/src/commands/latency.rs"), "AbortCode");
  assert.deepEqual(Object.keys(ABORT_TEXT).sort(), abort);
  const types = read("src/ipc/types.ts");
  for (const k of fail) assert.ok(types.includes(`| "${k}"`), k);
  // 種類の名前（snake_case）をそのまま画面に出していない
  for (const t of Object.values(FAIL_TEXT)) assert.ok(t.length > 0 && !/[a-z]+_[a-z]+/.test(t), t);
});

test("文言：測る前の断り・測れる範囲・仮想ケーブルの注意・ボタンの名前", () => {
  assert.equal(LATENCY_TEXT.caution, "クリック音が配信・録画に乗るので、止めてから測ってください。");
  assert.match(LATENCY_TEXT.scope, /Windows がデバイスへ渡すところまで/);
  assert.match(LATENCY_TEXT.scope, /USB の先・HDMI の先・Bluetooth/);
  // v3.16.0（2026-12-02 の実機の確かめ）：起動し直し／オンにし直しで「変わることがある」（組み合わせで変わるので言い切らない。検査1回目の1）。
  // 開いたままにしている文（OBS などを開き直しても変わらない・マイクの表示に出る・トレイにいる間も）は cableHeld に分け、
  // 開いたままの仮想ケーブルがあるときだけ出す。「OBS を開いたままで測る」「数ミリ秒ずれる」は書かない（もう当たらない）
  assert.match(LATENCY_TEXT.cable, /PL Player を起動し直したり、出力先をオンにし直したりすると変わることがあります。そのときは測り直してください。/);
  assert.ok(!/開いたまま|マイク/.test(LATENCY_TEXT.cable), LATENCY_TEXT.cable);
  assert.match(LATENCY_TEXT.cableHeld, /入口と出口を開いたままにしています/);
  assert.match(LATENCY_TEXT.cableHeld, /OBS などを開き直しても仮想ケーブルの遅れは変わりません/);
  assert.match(LATENCY_TEXT.cableHeld, /「マイクを使っています」の表示に PL Player が出ます（窓を閉じてタスクトレイにいる間も出ます）/);
  for (const t of [LATENCY_TEXT.cable, LATENCY_TEXT.cableHeld, LATENCY_REMEASURE])
    assert.ok(!/OBS を開いたままで測る|数ミリ秒ずれる|だいたいの値|すると変わります/.test(t), t);
  assert.equal(LATENCY_TEXT.apply, "この値を入れる");
  assert.match(LATENCY_TEXT.how, /いちばん遅く届く出力先に揃える/);
  assert.match(LATENCY_TEXT.how, /今の遅らせ量は、測るときには使いません/);
  // 時間は「通常は」。いちばん長いときの目安も書く
  assert.match(LATENCY_TEXT.how, /通常は約 6 秒/);
  assert.match(LATENCY_TEXT.how, /長くて 20 秒ほど/); // v3.16.1：開いたままにする役を待つ上限（5 秒）を足した
  assert.match(LATENCY_TEXT.measuring, /通常は約 6 秒/);
  assert.ok(!/（約 [0-9] 秒/.test(LATENCY_TEXT.how + LATENCY_TEXT.measuring));
});

test("画面の組み立て：入口はプルダウンとミキサーの2か所。小窓は App の直下。閉じたら測るのをやめる。流している間は「測る」も押せない", () => {
  const ob = read("src/layout/OutputButton.tsx");
  assert.match(ob, /<div className="output-pop-foot">\s*<LatencyButton showReason onOpen=\{props\.onLatency\}/);
  // プルダウンは開いたまま小窓を重ねない（押したら閉じる）。「詳細を開く」などの下の段は置かない（決まりのまま）
  assert.match(ob, /<OutputPopup onLatency=\{\(\) => close\(false\)\} \/>/);
  assert.ok(!/詳細を開く|配信モードを開く|設定を開く/.test(ob));
  const mx = read("src/layout/Mixer.tsx");
  assert.match(mx, /<h2 className="mixer-title">出力<\/h2>[\s\S]*?<LatencyButton \/>\s*<AddButton \/>/);
  const app = read("src/App.tsx");
  assert.match(app, /<LatencyHost \/>\s*<DialogHost \/>/);
  const dlg = read("src/layout/LatencyDialog.tsx");
  // 押せないボタンは aria-disabled（フォーカスでき、吹き出しで理由が出る）。押しても何もしない
  assert.match(dlg, /aria-disabled=\{blocked \? true : undefined\}/);
  assert.match(dlg, /if \(blocked\) return;\s*props\.onOpen\?\.\(\);\s*dialogOpen\.set\(true\);/);
  // 「やめる」は測定の番号で指す（閉じたとき・「やめる」のどちらも）
  assert.match(dlg, /if \(measuring\.current\) void api\.latencyCancel\(run\.current\)/);
  assert.match(dlg, /const my = nextRun\(\);\s*run\.current = my;/);
  assert.match(dlg, /\.latencyMeasure\(my,/);
  assert.match(dlg, /if \(blocked \|\| !setup\) return;/);
  // 閉じたあと・測り直したあとに届いた古い結果は使わない
  assert.match(dlg, /if \(!alive\.current \|\| my !== run\.current\) return;/);
});

test("Rust：流している間は始めない・測る間に流し始めたらやめる・同時に1つだけ・測るのは別スレッド。4つのコマンドを登録している", () => {
  const rs = read("src-tauri/src/commands/latency.rs");
  assert.match(rs, /if controller\.is_playing\(\) \{\s*return Ok\(aborted\(&slots, AbortCode::Playing\)\);/);
  assert.match(rs, /\} else if controller\.is_playing\(\) \{\s*Some\(Abort::Playing\)/);
  assert.match(rs, /let Some\(running\) = state\.latency\.begin\(\) else \{\s*return Ok\(aborted\(&slots, AbortCode::Busy\)\);/);
  assert.match(rs, /tauri::async_runtime::spawn_blocking\(move \|\| \{/);
  assert.match(rs, /catch_unwind\(AssertUnwindSafe\(\|\| latency::measure_with\(&targets, &stop, Options::default\(\)\)\)\)/);
  // 手元のログに残す回ごとの記録には、機器の名前を入れない（枠の番号と録る所の種類だけ）
  assert.match(rs, /tracing::info!\("latency slot\{slot\} \{kind\} \{:\.0\}Hz: \{\}", t\.freq_hz, diag_line\(d\)\);/);
  const lib = read("src-tauri/src/lib.rs");
  for (const c of ["latency_setup", "latency_measure", "latency_cancel", "latency_apply"]) assert.ok(lib.includes(`commands::latency::${c},`), c);
  const cmds = read("src/ipc/commands.ts");
  for (const c of ["latency_setup", "latency_measure", "latency_cancel", "latency_apply"]) assert.ok(cmds.includes(`"${c}"`), c);
});

test("見た目：測れませんでした・押せない理由は危険の色の太字（文でも伝える）。小窓の中は切らずに折り返す。色の変数は足さない", () => {
  const css = read("src/theme/base.css");
  const at = css.indexOf("v3.8.0：遅れを測る");
  assert.ok(at >= 0);
  const part = css.slice(at);
  assert.match(part, /\.latency-blocked,\n\.latency-fail \{\n  font-weight: 700;\n  color: var\(--c-danger\);/);
  assert.match(part, /\.latency-body \{[^}]*overflow-wrap: anywhere;/);
  assert.match(part, /\.latency-reason \{\s*overflow-wrap: anywhere;/);
  assert.ok(!/text-overflow: ellipsis/.test(part), "小窓の中は「…」で切らない");
  // 使う色は既存の変数だけ
  for (const m of part.matchAll(/var\((--c-[a-z-]+)\)/g)) assert.ok(["--c-danger", "--c-secondary", "--c-border"].includes(m[1]), m[1]);
  const contrast = read("scripts/theme-contrast.mts");
  for (const v of ["--c-primary", "--c-secondary", "--c-danger"]) assert.ok(contrast.includes(`"${v}／小窓（0.97）"`), v);
});

test("公開リポジトリ：遅れを測る部分に、作者の機器の製品名・利用者のパスを書いていない", () => {
  const files = [
    "src/layout/latency.ts",
    "src/layout/LatencyDialog.tsx",
    "src-tauri/src/audio/latency/mod.rs",
    "src-tauri/src/audio/latency/run.rs",
    "src-tauri/src/audio/latency/detect.rs",
    "src-tauri/src/commands/latency.rs",
    "src-tauri/src/audio/cable_hold.rs",
    "scripts/ui-latency.test.mts",
  ];
  // 利用者のホームのパスを書いていないか（この検査の文そのものに当たらないよう、つないで作る）。
  // 機器の製品名などの手元だけの言葉は、公開するこのファイルには書かない。探したいときは手元で
  // 環境変数 PL_PRIVATE_WORDS に「|」区切りで渡す（例：PowerShell で $env:PL_PRIVATE_WORDS = "語1|語2"）
  const banned = ["C:" + "\\Users\\", "C:" + "/Users/", ...(process.env.PL_PRIVATE_WORDS ?? "").split("|").filter((w) => w !== "")];
  for (const f of files) {
    const src = read(f);
    for (const b of banned) assert.ok(!src.includes(b), `${f}: ${b}`);
  }
});

test("プルダウンで押せない理由を文字でも出すときは、その見える文を aria-describedby で指し、吹き出しの読み上げ用の文は付けない（2回読ませない）", () => {
  const dlg = read("src/layout/LatencyDialog.tsx");
  assert.match(dlg, /const visibleReason = props\.showReason === true && blocked !== null;/);
  // v3.16.0：測り直しの文も同じ扱い（プルダウンでは見える文を指し、ミキサーでは吹き出しの読み上げ用の文で伝える）
  assert.match(dlg, /const visibleAgain = props\.showReason === true && again !== null;/);
  assert.match(dlg, /<Tip text=\{tip\} delay=\{300\} className="inline" describe=\{tip !== null && props\.showReason !== true\}>/);
  assert.match(dlg, /const describedBy = \[visibleAgain \? againId : null, visibleReason \? reasonId : null\]/);
  assert.match(dlg, /aria-describedby=\{describedBy\}/);
  assert.match(dlg, /<span id=\{reasonId\} className="hint-text latency-reason">/);
  assert.match(dlg, /<span id=\{againId\} className="latency-again">/);
  assert.ok(!/latency-reason" aria-hidden/.test(dlg));
});

test("v3.16.0：測り直しの促し。鳴らせるオンの出力先が2つ以上あり、どれかが「開き直してから測って入れていない仮想ケーブル」のときだけ", () => {
  const cable = (o: Partial<OutputSlotView> = {}) => slot(1, { cableHeld: true, cableStale: true, ...o });
  assert.equal(remeasureNotice({ slots: [slot(0), cable(), null] }), LATENCY_REMEASURE);
  // 今の流れで測って入れた
  assert.equal(remeasureNotice({ slots: [slot(0), cable({ cableStale: false }), null] }), null);
  // 仮想ケーブルでない出力だけ
  assert.equal(remeasureNotice({ slots: [slot(0), slot(1), slot(2)] }), null);
  // 鳴らせる出力先が1つだけ（揃える相手がいない）・ほかが鳴らせない・仮想ケーブルがオフ
  assert.equal(remeasureNotice({ slots: [null, cable(), null] }), null);
  for (const st of ["disconnected", "unavailable", "duplicate"] as OutputStatus[]) {
    assert.equal(remeasureNotice({ slots: [slot(0, { status: st }), cable(), null] }), null, st);
  }
  assert.equal(remeasureNotice({ slots: [slot(0), cable({ on: false, status: "off" }), slot(2)] }), null);
  // 仮想ケーブルが2つで、片方だけ測り直しが要る
  assert.equal(remeasureNotice({ slots: [slot(0), cable({ cableStale: false }), slot(2, { cableHeld: true, cableStale: true })] }), LATENCY_REMEASURE);
  // 文：起動し直す・オンにし直すと変わる・測り直す
  assert.match(LATENCY_REMEASURE, /PL Player を起動し直したり出力先をオンにし直したりすると変わることがあります/);
  assert.match(LATENCY_REMEASURE, /測り直してください。$/);
  assert.equal(LATENCY_TEXT.buttonAgain, "遅れを測り直す…");
});

test("v3.16.0（検査1回目の1）：小窓の「開いたままにしています」の文は、オンで両端を開いたままにしている仮想ケーブルがあるときだけ出す", () => {
  assert.equal(anyCableHeld({ slots: [slot(0), slot(1, { cableHeld: true }), null] }), true);
  assert.equal(anyCableHeld({ slots: [slot(0), slot(1), null] }), false, "仮想ケーブルが無い・出口を開けなかった");
  assert.equal(anyCableHeld({ slots: [slot(0), slot(1, { cableHeld: true, on: false, status: "off" }), null] }), false, "オフ");
  assert.equal(anyCableHeld({ slots: [null, null, null] }), false);
  const dlg = read("src/layout/LatencyDialog.tsx");
  assert.match(dlg, /\{anyCableHeld\(v\) \? <p className="hint-text latency-p">\{LATENCY_TEXT\.cableHeld\}<\/p> : null\}/);
  assert.match(dlg, /<p className="hint-text latency-p">\{LATENCY_TEXT\.cable\}<\/p>/);
});

test("v3.16.0（検査1回目の2）：入れたあとの文。測っている間に仮想ケーブルが開き直された枠に入れたときは、促しが消えないことと測り直しを添える", () => {
  const rep: LatencyReport = {
    abort: null,
    rows: [row({ slot: 0, fillMs: 10 }), row({ slot: 1, deviceId: "dev-1", fillMs: 0, holdChanged: true }), row({ slot: 2, measured: false, fillMs: null, holdChanged: false })],
    holdUnsettled: false,
  };
  assert.equal(appliedText(rep, [0, 1]), `遅らせ量を入れました（2 個の出力先）。${LATENCY_HOLD_CHANGED}`);
  // 開き直された枠には入らなかった（デバイスが変わった）：添えない
  assert.equal(appliedText(rep, [0]), "遅らせ量を入れました（1 個の出力先）。デバイスが変わった 1 個には入れていません。");
  assert.equal(appliedText({ ...rep, rows: rep.rows.map((r) => ({ ...r, holdChanged: false })) }, [0, 1]), "遅らせ量を入れました（2 個の出力先）。");
  assert.equal(appliedText(rep, []), "測ってから出力先のデバイスが変わったので、入れませんでした。測り直してください。");
  assert.match(LATENCY_HOLD_CHANGED, /測っている間に仮想ケーブルが開き直された/);
  assert.match(LATENCY_HOLD_CHANGED, /もう一度測ってください。$/);
  assert.match(read("src/layout/LatencyDialog.tsx"), /setApplied\(appliedText\(report, done\.applied, done\.stale, done\.holdUnsettled\)\);/);
  // Rust の結果の行に、開き直された印がある
  assert.match(read("src-tauri/src/commands/latency.rs"), /hold_changed: idx\.is_some\(\) && changed\.contains\(&s\.slot\),/);
});

test("v3.16.0：入口のボタン：促すときは名前を「遅れを測り直す…」に変え（色だけで伝えない）、押せるときは主のボタンの形。プルダウンでは文をボタンの上に出す", () => {
  const dlg = read("src/layout/LatencyDialog.tsx");
  assert.match(dlg, /const again = remeasureNotice\(v\);/);
  assert.match(dlg, /\{again !== null \? LATENCY_TEXT\.buttonAgain : LATENCY_TEXT\.button\}/);
  assert.match(dlg, /className=\{"btn " \+ \(again !== null && blocked === null \? "primary " : ""\) \+ \(props\.className \?\? ""\)\}/);
  // プルダウン：文（ボタンの上）→ ボタン → 押せない理由（ボタンの下）
  assert.ok(dlg.indexOf('className="latency-again"') < dlg.indexOf("<Tip text={tip}"));
  assert.ok(dlg.indexOf("<Tip text={tip}") < dlg.indexOf('className="hint-text latency-reason"'));
  // 検査1回目の5：プルダウンでは促しの文を見える文字で出すので、吹き出しには入れない（同じ文を2か所に出さない）
  assert.match(dlg, /const tip = \[visibleAgain \? null : again, blocked\]/);
  // 押せないときは何もしない（今までどおり）
  assert.match(dlg, /if \(blocked\) return;\s*props\.onOpen\?\.\(\);\s*dialogOpen\.set\(true\);/);
  const css = read("src/theme/base.css");
  const at = css.indexOf(".latency-again {");
  assert.ok(at >= 0);
  const rule = css.slice(at, css.indexOf("}", at));
  assert.match(rule, /font-weight: 700;/);
  assert.match(rule, /overflow-wrap: anywhere;/);
  assert.ok(!/--c-danger/.test(rule), "鳴らせないわけではないので注意の色にしない");
});

test("v3.16.0：Rust の組み立て：司令塔が開いたままにする役を持ち、枠の設定とデバイスの知らせを送る。測る前後で流れの番号を比べ、「この値を入れる」で確かめた印を付ける", () => {
  const ctl = read("src-tauri/src/playback/controller.rs");
  assert.match(ctl, /let cables = CableHold::start\(out_doc\.specs\(\), move \|s\| \{/);
  assert.match(ctl, /self\.engine\.notify_devices_changed\(\);\s*self\.cables\.devices_changed\(\);/);
  const oc = read("src-tauri/src/playback/output_control.rs");
  assert.match(oc, /self\.engine\.send\(Command::SetOutputs\(i\.outputs\.specs\(\)\)\);[\s\S]{0,200}self\.cables\.set_outputs\(i\.outputs\.specs\(\)\);/);
  const rs = read("src-tauri/src/commands/latency.rs");
  assert.match(rs, /let after = controller\.measure_slots\(\);\s*let epochs = steady_epochs\(&slots, &after\);\s*let changed = changed_holds\(&slots, &after\);/);
  assert.match(rs, /let applied = state\.controller\.output_set_delays\(&v\)\?;\s*let confirm = confirm_items\(&items, &applied\);/);
  // v3.16.1（検査1回目の2）：入れる前に役を待ち、待ちきれなければ印の候補を空にする
  assert.match(rs, /let settled = controller\.settle_cable_holds\(hold_settle_limit\(\), &\|\| false\);\s*\(settled, controller\.confirm_cable_measured\(&confirm_if_settled\(settled, confirm\), &done\)\)/);
  // 開いたままにする役：曲を開いていなくても開く（音声スレッドの ever_loaded に依らない）。ログに機器の名前を入れない
  const hold = read("src-tauri/src/audio/cable_hold.rs");
  assert.ok(!/ever_loaded/.test(hold));
  for (const m of hold.matchAll(/tracing::\w+!\(([^;]*)\);/g)) assert.ok(!/name|pair\.(output|input)/.test(m[1]), m[1]);
});

test("実機の試し（2026-11-18）と診断（11-19）の直し：開いて 3 秒待ち（仮想ケーブルの出口の遅れが 1.3〜2.0 秒ごろに跳ぶことがある）、回ごとの狙いはその回の 200ms 前に決める。文は「通常は約 6 秒」", () => {
  const mod = read("src-tauri/src/audio/latency/mod.rs");
  assert.match(mod, /pub const WARMUP_MS: u64 = 3000;/);
  assert.match(mod, /pub const WARMUP_MAX_MS: u64 = 5000;/);
  assert.match(mod, /約 10ms 跳ぶ/);
  assert.match(read("README.md"), /開いてから 3 秒待ってからクリックを鳴らす/);
  // いちばん長い場合（v3.16.1 の仮想ケーブルを開いたままにする役を待つ上限＋開く 5 秒＋落ち着く待ちの上限＋クリック 6 回＋
  // 録り切れない待ち）が、画面の文の「長くて 20 秒ほど」に収まる。役を待つのは測る前と測り終えた直後の2回だが、
  // 上限は2回合わせて HOLD_SETTLE_MS（commands\latency.rs の after_settle_limit。下の v3.16.1 の組み立てのテストで確かめる）なので1回分を足す
  const n = (name: string) => Number(mod.match(new RegExp(`pub const ${name}: (?:u64|usize) = (\\d+);`))![1]);
  const worst =
    n("HOLD_SETTLE_MS") +
    n("OPEN_TIMEOUT_MS") +
    Math.max(n("WARMUP_MS") + 2000, n("WARMUP_MAX_MS")) +
    n("FIRST_CLICK_LEAD_MS") +
    (n("CLICK_COUNT") - 1) * n("CLICK_INTERVAL_MS") +
    n("LOOK_AFTER_MS") +
    n("CAPTURE_TAIL_MS") +
    10;
  assert.ok(worst <= 20_000, `${worst}ms`);
  assert.match(read("src-tauri/src/audio/latency/run.rs"), /Duration::from_millis\(\(opts\.warmup_ms \+ 2000\)\.max\(tuning::WARMUP_MAX_MS\)\)/);
  assert.match(mod, /pub const PLAN_AHEAD_MS: u64 = 200;/);
  const run = read("src-tauri/src/audio/latency/run.rs");
  assert.match(run, /l\.plan_due\(&targets_ns, now, plan_ahead\);/);
  assert.ok(!/fn plan\(&mut self, targets_ns/.test(run), "全部の回を始めに決める作りは残さない（診断では PLAN_AHEAD_MS を大きくして再現する）");
  assert.match(LATENCY_TEXT.how, /通常は約 6 秒/);
});

test("v3.16.1（B1・B2）：入れても促しが残る仮想ケーブルがあれば、理由を1つだけ添える。開き終える前に測った＞測っている間＞測り終えてから", () => {
  const rep: LatencyReport = {
    abort: null,
    rows: [row({ slot: 0, fillMs: 10 }), row({ slot: 1, deviceId: "dev-1", fillMs: 0, holdEpoch: 4 }), row({ slot: 2, measured: false, fillMs: null })],
    holdUnsettled: false,
  };
  const base = "遅らせ量を入れました（2 個の出力先）。";
  // B1：測り終えてから入れるまでの間に枠1が開き直された（Rust が入れたあとも促すと返した）
  assert.equal(appliedText(rep, [0, 1], [1]), base + LATENCY_HOLD_CHANGED_AFTER);
  // 促しが残らなければ添えない（今までどおり）
  assert.equal(appliedText(rep, [0, 1], []), base);
  assert.equal(appliedText(rep, [0, 1]), base);
  // 入れなかった枠・範囲の外は数えない
  assert.equal(appliedText(rep, [0], [1, 2]), "遅らせ量を入れました（1 個の出力先）。デバイスが変わった 1 個には入れていません。");
  // 測っている間に開き直された行があれば、そちらだけ（同じ枠を二重に言わない）
  const during = { ...rep, rows: rep.rows.map((r) => (r.slot === 1 ? { ...r, holdChanged: true } : r)) };
  assert.equal(appliedText(during, [0, 1], [1]), base + LATENCY_HOLD_CHANGED);
  // B2：開き終える前に測った（待ちきれなかった）。促しが残ったときだけ、その理由を添える
  const early = { ...rep, holdUnsettled: true };
  assert.equal(appliedText(early, [0, 1], [1]), base + LATENCY_HOLD_NOT_READY);
  assert.equal(appliedText({ ...during, holdUnsettled: true }, [0, 1], [1]), base + LATENCY_HOLD_NOT_READY);
  assert.equal(appliedText(early, [0, 1], []), base, "待ちきれなかったが、促しは残らなかった");
  // 文：「測っている間に」ではない言い方。既存の添え書きと同じ結び
  assert.ok(!LATENCY_HOLD_CHANGED_AFTER.includes("測っている間に"));
  assert.match(LATENCY_HOLD_CHANGED_AFTER, /^測り終えてから入れるまでの間に仮想ケーブルが開き直されたので、測り直しのお知らせは消えません。もう一度測ってください。$/);
  assert.match(LATENCY_HOLD_NOT_READY, /開き終える前に測った/);
  for (const t of [LATENCY_HOLD_CHANGED, LATENCY_HOLD_CHANGED_AFTER, LATENCY_HOLD_NOT_READY, LATENCY_HOLD_UNCHECKED])
    assert.match(t, /測り直しのお知らせは消えません。もう一度測ってください。$/);
});

test("v3.16.1（検査1回目の2）：入れる前に役を待ちきれなかった（印を付けていない）ときは「確かめきれなかった」を添える。開き終える前に測った・測っている間に開き直された、のほうが先", () => {
  const rep: LatencyReport = {
    abort: null,
    rows: [row({ slot: 0, fillMs: 10 }), row({ slot: 1, deviceId: "dev-1", fillMs: 0, holdEpoch: 4 })],
    holdUnsettled: false,
  };
  const base = "遅らせ量を入れました（2 個の出力先）。";
  // 測り終えてから開き直されたとは限らないので、B1 の文ではなく「確かめきれなかった」
  assert.equal(appliedText(rep, [0, 1], [1], true), base + LATENCY_HOLD_UNCHECKED);
  // 促しが残らなければ（もう印の付いた流れ・仮想ケーブルでない）添えない
  assert.equal(appliedText(rep, [0, 1], [], true), base);
  // 理由のはっきりしているほうが先
  assert.equal(appliedText({ ...rep, holdUnsettled: true }, [0, 1], [1], true), base + LATENCY_HOLD_NOT_READY);
  const during = { ...rep, rows: rep.rows.map((r) => (r.slot === 1 ? { ...r, holdChanged: true } : r)) };
  assert.equal(appliedText(during, [0, 1], [1], true), base + LATENCY_HOLD_CHANGED);
  // 文：開き直されたとは言わない
  assert.ok(!LATENCY_HOLD_UNCHECKED.includes("開き直され"), LATENCY_HOLD_UNCHECKED);
  assert.match(LATENCY_HOLD_UNCHECKED, /^入れるときに PL Player が仮想ケーブルの様子を確かめきれなかったので、/);
  // Rust：待ちきれなければ印の候補を空にしてから confirm_cable_measured へ（促しの残る枠は返す）。待ちきれなかった印を返す
  const rs = read("src-tauri/src/commands/latency.rs");
  const at = rs.indexOf("let settled = controller.settle_cable_holds(hold_settle_limit(), &|| false);");
  assert.ok(at >= 0);
  assert.ok(rs.indexOf("controller.confirm_cable_measured(&confirm_if_settled(settled, confirm), &done)", at) > at);
  assert.match(rs, /Ok\(ApplyResult \{ applied, stale, hold_unsettled: !settled \}\)/);
});

test("v3.16.1（検査1回目の1）：測り終えた直後にも役を待ってから様子を取り直す。上限は測る前の待ちと合わせて HOLD_SETTLE_MS", () => {
  const rs = read("src-tauri/src/commands/latency.rs");
  const before = rs.indexOf("let settle_spent = settle_from.elapsed();");
  assert.ok(before > rs.indexOf("let settled = controller.settle_cable_holds(hold_settle_limit(), &|| stop().is_some());"));
  const after = rs.indexOf("controller.settle_cable_holds(after_settle_limit(settle_spent), &|| stop().is_some());");
  assert.ok(after > rs.indexOf("latency::measure_with("), "測り終えてから");
  assert.ok(rs.indexOf("let after = controller.measure_slots();") > after, "待ってから取り直す");
  assert.match(rs, /hold_settle_limit\(\)\.saturating_sub\(spent\)/);
});

test("v3.16.1（検査1回目の3）：「この値を入れる」が長くかかったら（役を待つ間）「入れています…」を出す。すぐ終わるときは出さない", () => {
  assert.equal(LATENCY_TEXT.applying, "遅らせ量を入れています…");
  const dlg = read("src/layout/LatencyDialog.tsx");
  assert.match(dlg, /const APPLY_SLOW_MS = 400;/);
  assert.match(dlg, /const slow = setTimeout\(\(\) => alive\.current && setSlowApply\(true\), APPLY_SLOW_MS\);/);
  assert.match(dlg, /clearTimeout\(slow\);/);
  // 入れた文が出たら、そちらだけ（読み上げは role="status"）
  assert.match(dlg, /\) : slowApply \? \(\s*<p className="latency-p" role="status" aria-live="polite">\s*\{LATENCY_TEXT\.applying\}/);
});

test("v3.16.1（B2）：Rust の組み立て：測る前に開いたままにする役を上限つきで待ち、待ったあとで測る前の様子を取り直す。待ちきれなかった印を結果に載せる", () => {
  const rs = read("src-tauri/src/commands/latency.rs");
  const at = rs.indexOf("let settled = controller.settle_cable_holds(hold_settle_limit(), &|| stop().is_some());");
  assert.ok(at >= 0);
  // 測る前の様子（番号を比べる元）は、待ったあとで取り直す
  assert.ok(rs.indexOf("let slots = controller.measure_slots();", at) > at);
  assert.ok(rs.indexOf("latency::measure_with(", at) > rs.indexOf("let slots = controller.measure_slots();", at));
  assert.match(rs, /hold_unsettled: !settled,/);
  assert.match(rs, /Duration::from_millis\(latency::tuning::HOLD_SETTLE_MS\)/);
  // 役の知らせは番号つきで、司令塔は古い知らせを捨てる
  const oc = read("src-tauri/src/playback/output_control.rs");
  assert.match(oc, /accept_report\(&mut i\.cables_seq, &mut i\.cables, &mut i\.cable_measured, r\)/);
  const hold = read("src-tauri/src/audio/cable_hold.rs");
  assert.match(hold, /Some\(Msg::Settle\(tx\)\) => \(dirty_at\.take\(\)\.map\(\|_\| Step::Devices\), Some\(tx\)\),/);
  const ipc = read("src/ipc/commands.ts");
  assert.match(ipc, /invoke<LatencyApplyResult>\("latency_apply", \{ items \}\)/);
});
