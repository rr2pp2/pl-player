// プラグイン（VST®3）の並びの小窓の行（docs\プラグイン_仕様.md 2.2。作者の決定 2026-12-10 の検査1回目の直し）。
// ほかに依存しない純粋な関数と小さな入れ物だけを置く（scripts\ui-plugins.test.mts から確かめる）。
//
// - 行の key：位置を入れない。位置を入れると、↑ ↓ で並びが変わるたびに行が作り直され、押したボタンからフォーカスが落ちた。
//   Rust の並びの札（B50 の uid）は画面に出していない上、子が止まっている間は 0 のままなので使えない。
//   そこで画面の側で、前の並びと新しい並びを突き合わせて key を引き継ぐ（reconcileRowKeys）。
//   自分で送った並べ替え・外す（RowOp）が分かっていれば、その通りに key を動かす（同じプラグインが2つあっても取り違えない）。
//   分からない変わり方（プリセットの呼び出し・足す）は、同じプラグイン（CID とパス）を前から順に当てる
// - 押す守り（createRowOpGuard）：↑ ↓・削除は位置で頼むので、頼んだ結果が届いて行が詰まった・入れ替わったあとに
//   同じ所をもう1回押すと、別の行に当たる（削除のダブルクリックで隣まで外れる・↑ のダブルクリックで元に戻る）。
//   頼んでから結果が届くまでは次を受けない。マウスで押したときは、さらに Windows のダブルクリックの間（既定 500ms）まで受けない
// 実行時の import は置かない（node のテストが拡張子なしの import を読めないため。入れ物は stores\store.ts の Store と同じ形をここで作る）
import type { PluginItemView } from "../ipc/types";
import type { Store } from "../stores/store";

function flag(): Store<boolean> {
  let value = false;
  const subs = new Set<() => void>();
  return {
    get: () => value,
    set: (next) => {
      const v = typeof next === "function" ? next(value) : next;
      if (v === value) return;
      value = v;
      subs.forEach((s) => s());
    },
    subscribe: (cb) => {
      subs.add(cb);
      return () => subs.delete(cb);
    },
  };
}

/** 画面から送った並びの変え方（key を引き継ぐ手がかり） */
export type RowOp = { kind: "move"; from: number; to: number } | { kind: "remove"; index: number };

export interface RowKeys {
  /** 行ごとの key（並びと同じ長さ） */
  keys: string[];
  /** 行ごとのプラグインの見分け（CID とパス） */
  idents: string[];
  /** 次に作る key の番号 */
  next: number;
  /** 送ったがまだ並びに映っていない変え方 */
  op: RowOp | null;
}

export const emptyRowKeys = (): RowKeys => ({ keys: [], idents: [], next: 1, op: null });

export const rowIdent = (it: Pick<PluginItemView, "cid" | "path">) => `${it.cid.toLowerCase()}|${it.path}`;

/** 並びの形（行のプラグインの並び。状態や札は入れない）。押す守りが「頼んだ出力の並びが変わったか」を見るのに使う。並びが無ければ空 */
export const rowSignature = (items: readonly Pick<PluginItemView, "cid" | "path">[] | null | undefined) => (items ?? []).map(rowIdent).join("\n");

/** 配列に変え方を当てる（dnd-kit の arrayMove と同じ動き。範囲の外なら null） */
export function applyRowOp<T>(a: readonly T[], op: RowOp): T[] | null {
  if (op.kind === "remove") {
    if (op.index < 0 || op.index >= a.length) return null;
    return [...a.slice(0, op.index), ...a.slice(op.index + 1)];
  }
  if (op.from < 0 || op.from >= a.length || op.to < 0 || op.to >= a.length || op.from === op.to) return null;
  const out = [...a];
  const [x] = out.splice(op.from, 1);
  out.splice(op.to, 0, x);
  return out;
}

const same = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x, i) => x === b[i]);

/**
 * 新しい並びの key を決める（前の key を引き継ぐ）。
 * - 送った変え方を当てた並びと同じなら、key もその通りに動かす（変え方は済んだので消す）
 * - 並びが前と同じなら、key もそのまま（ほかの知らせ。送った変え方は残して待つ）
 * - それ以外は、同じプラグインを前から順に当て、当たらないものに新しい key を作る（送った変え方は消す）
 * 同じプラグインが2つ並ぶときの入れ替えは、済んだ並びが前と同じに見えるので、次に来た知らせで1回だけ key を動かす
 * （結果より先にほかの知らせが来ると一瞬早く動くが、行は並べ替わるだけで作り直されず、結果が来れば合う）
 */
export function reconcileRowKeys(prev: RowKeys, items: readonly Pick<PluginItemView, "cid" | "path">[], op: RowOp | null = prev.op): RowKeys {
  const idents = items.map(rowIdent);
  if (op) {
    const want = applyRowOp(prev.idents, op);
    if (want && same(want, idents)) return { keys: applyRowOp(prev.keys, op)!, idents, next: prev.next, op: null };
  }
  if (same(prev.idents, idents)) return { ...prev, op };
  let next = prev.next;
  const used = new Set<number>();
  const keys = idents.map((id) => {
    const at = prev.idents.findIndex((p, i) => p === id && !used.has(i));
    if (at >= 0) {
      used.add(at);
      return prev.keys[at];
    }
    return `row${next++}`;
  });
  return { keys, idents, next, op: null };
}

/** Windows のダブルクリックの間（既定）。マウスで押したときは、この間は次を受けない */
export const DOUBLE_CLICK_MS = 500;
/** 頼みの返事が来ても並びの知らせが来ないとき（並びが変わらない頼み）に、待つのをやめるまで */
export const SETTLE_WAIT_MS = 1000;

export interface RowOpGuard {
  /** 頼んでいる間（↑ ↓・削除を受けない） */
  busy: Store<boolean>;
  /** 頼む。受けなかったら false（頼んでいる間・ダブルクリックの2回目） */
  run: (call: () => Promise<unknown>, opts: { mouse: boolean; repeat: boolean }) => boolean;
  dispose: () => void;
}

/**
 * 押す守り。changes は知らせを受ける口（plugins.subscribe）、signature は頼んだ出力の今の並びの形（rowSignature）。
 * 守りを解くのは、返事が来て（失敗なら即）、かつ頼んだ出力の並びの形が押したときから変わったとき（返事から SETTLE_WAIT_MS たっても
 * 変わらなければ解く。並びが変わらない頼み・同じプラグインどうしの入れ替え）。
 * 知らせが来ただけでは解かない（検査2回目の N1。知らせは探す進み具合・ほかの出力・子の状態でも来るので、並びがまだ古いのに
 * 解けて、古い位置のままの2回目が別の行を動かした）。
 * マウスで押したときは、押してから DOUBLE_CLICK_MS たつまで解かない。ダブルクリックの2回目（repeat）は受けない
 */
export function createRowOpGuard(
  changes: (cb: () => void) => () => void,
  signature: () => string,
  timers: { set: (f: () => void, ms: number) => unknown; clear: (t: unknown) => void } = {
    set: (f, ms) => setTimeout(f, ms),
    clear: (t) => clearTimeout(t as ReturnType<typeof setTimeout>),
  },
): RowOpGuard {
  const busy = flag();
  let gen = 0;
  let cleanup: (() => void) | null = null;
  const release = () => {
    cleanup?.();
    cleanup = null;
    busy.set(false);
  };
  return {
    busy,
    run(call, opts) {
      if (busy.get() || opts.repeat) return false;
      const me = ++gen;
      const before = signature();
      busy.set(true);
      let settled = false;
      let changed = false;
      let held = !opts.mouse;
      const live: unknown[] = [];
      const check = () => {
        if (me === gen && settled && changed && held) release();
      };
      const unsub = changes(() => {
        if (signature() === before) return;
        changed = true;
        check();
      });
      cleanup = () => {
        unsub();
        live.forEach((t) => timers.clear(t));
      };
      if (!held) {
        live.push(
          timers.set(() => {
            held = true;
            check();
          }, DOUBLE_CLICK_MS),
        );
      }
      const done = (ok: boolean) => {
        if (me !== gen) return;
        settled = true;
        if (!ok) changed = true;
        else
          live.push(
            timers.set(() => {
              changed = true;
              check();
            }, SETTLE_WAIT_MS),
          );
        check();
      };
      let p: Promise<unknown>;
      try {
        p = call();
      } catch (e) {
        p = Promise.reject(e);
      }
      p.then(
        () => done(true),
        () => done(false),
      );
      return true;
    },
    dispose() {
      gen++;
      release();
    },
  };
}
