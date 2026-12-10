// プラグイン（VST®3。4段目。docs\プラグイン_仕様.md 2.2〜2.5）：出力ごとの並びの小窓。
// - 足す・外す・並べ替え・一時的に切るは押したらすぐ送る（「適用」は置かない）。子が止まっている間も、外す・並べ替え・一時的に切るはできる
// - 「＋ プラグインを足す」・「探すフォルダ…」・「並びを呼び出す…」は小窓の中で表示を切り替える（小窓を重ねない）
// - 初めて足す・初めて探す・プリセットで初めてプラグインが入るときは、断り（2.4）を出す。印は1つ
// - 下の端は「閉じる」だけ。商標の1行・「保証の外」・第三者の表記は、設定の「ヘルプ」のタブへ移した（作者の決定 2026-12-10。SettingsHelp.tsx）。
//   初めて足すときの断り（2.4）は変えない（「約束の外」の文と商標の1行）。ロゴは置かない（素材を使ってよいと確かめられていない。6章）
// - 小窓は App の直下（PluginHost）に置く。ミキサーの行の中に置くと、.panel の backdrop-filter の枠の中に閉じ込められ、
//   ミキサーが低いと小窓が出力の欄の高さに押し込められた（4段目のあとの直し。遅れを測るの LatencyHost と同じ置き方）
// - 行に「…」のメニューを置かない（作者の決定 2026-12-10。前は「…」の Popover に上へ・下へ・強いリセット・外すを入れていたが、
//   開くのが分かりにくく、小窓が重なりすぎた）。上へ・下へは矢印のボタン（↑ ↓）、外すは「削除」のボタンで行に出し、
//   「曲が変わるとき止めて動かし直す」のチェックは名前の下の段（札と同じ段）に出しっぱなしにする
// - 行の状態の札とチェックは名前の下の段に置き、名前の欄は最低幅（base.css の .plugin-name。名前の 96px とチェックの1行の広いほう）を持つ。
//   入らなければボタンの組が次の段へ回る（4段目のあとの直し）
// - 行の key は位置を入れず、前の並びから引き継ぐ（pluginRows.ts の reconcileRowKeys）。↑ ↓ で並びが変わっても行が作り直されず、
//   押したボタンにフォーカスが残る。↑ ↓・削除・ドラッグは押す守り（createRowOpGuard）を通し、結果が届くまでと、マウスなら
//   ダブルクリックの間は次を受けない（位置で頼むので、詰まった・入れ替わった後の2回目が別の行に当たるため）。
//   押せない ↑ ↓ は disabled ではなく aria-disabled にする（押したボタンが一番上・一番下に着いて押せなくなっても、フォーカスを落とさない）
//   （作者の決定 2026-12-10 の検査1回目の直し）
// - 守りを解くのは、頼んだ出力の並びの形が変わったとき（知らせが来ただけでは解かない）。守りが効いている間は、↑ ↓・削除を
//   aria-disabled で薄くし、取っ手は引っぱれなくする（黙って捨てない）。ほかのボタンは薄くしない（検査2回目の N1・N2）
import { useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import {
  closestCenter,
  DndContext,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { api } from "../ipc/commands";
import type { PluginCatalogEntry, PluginItemView, SlotPluginsView } from "../ipc/types";
import {
  pluginAddErrorText,
  pluginBadge,
  pluginDialogStatus,
  pluginScannedAtText,
  pluginScanningText,
  pluginText,
  VST_TRADEMARK,
} from "../messages/ja";
import { notify } from "../stores/notices";
import { outputs } from "../stores/outputs";
import { pickPluginFolder, pluginFolderPicking, plugins } from "../stores/plugins";
import { createStore, useStore } from "../stores/store";
import { confirmDialog, Modal, promptText } from "../components/Modal";
import { slotName } from "./outputs";
import { createRowOpGuard, emptyRowKeys, reconcileRowKeys, rowSignature, type RowOp } from "./pluginRows";

const fail = (e: unknown) => notify({ level: "error", error: e });

/** 初めてのときだけ断りを出す（2.4）。「足す」で見た印を保存する。やめたら false */
export async function pluginNoticeOk(): Promise<boolean> {
  if (plugins.get().noticeSeen) return true;
  const ok = await confirmDialog(pluginText.noticeTitle, `${pluginText.noticeBody}\n\n${VST_TRADEMARK}`, "足す");
  if (ok) await api.pluginNoticeSeen().catch(fail);
  return ok;
}

/** 位置で頼む行の操作（↑ ↓・削除）。e はクリック（マウスか・ダブルクリックの2回目か） */
type RowAction = (op: RowOp, e: MouseEvent) => void;

function ItemRow(props: { slot: number; index: number; id: string; it: PluginItemView; count: number; running: boolean; act: RowAction; busy: boolean }) {
  const { slot, index, it, busy } = props;
  const top = index === 0;
  const bottom = index >= props.count - 1;
  // 守りが効いている間（busy）は取っ手を引っぱれない（落とし先を黙って捨てて、行が元へ戻るのを見せない）
  const s = useSortable({ id: props.id, disabled: { draggable: busy } });
  const badge = pluginBadge(it);
  const label = it.name || it.cid;
  const canOpen = props.running && it.status === "active";
  const up = pluginText.moveUp(label);
  const down = pluginText.moveDown(label);
  return (
    <li
      ref={s.setNodeRef}
      className={"plugin-row" + (s.isDragging ? " dragging" : "")}
      style={{ transform: s.transform ? `translate3d(0, ${Math.round(s.transform.y)}px, 0)` : undefined, transition: s.transition ?? undefined }}
    >
      <span className="plugin-handle" {...s.attributes} {...s.listeners} aria-label={`${label}を並べ替える`} title="ドラッグで並べ替え">
        ⋮⋮
      </span>
      <span className="plugin-name">
        <span className="plugin-name-line" title={`${label}${it.vendor ? ` / ${it.vendor}` : ""}\n${it.path}`}>
          <span className="plugin-title">{label}</span>
          {it.vendor ? <span className="plugin-vendor">{it.vendor}</span> : null}
        </span>
        <span className="plugin-sub">
          {badge ? (
            <span className={"plugin-badge" + (badge.danger ? " danger" : "")} title={badge.tip}>
              {badge.text}
            </span>
          ) : null}
          <label className="plugin-strong">
            <input
              type="checkbox"
              checked={it.strongReset}
              aria-label={`${label}：${pluginText.strongReset}`}
              onChange={(e) => api.pluginSetStrongReset(slot, index, e.target.checked).catch(fail)}
            />
            <span>{pluginText.strongReset}</span>
          </label>
        </span>
      </span>
      <span className="plugin-row-buttons">
        {it.elsewhere ? (
          <button className="btn small-btn" title={it.elsewhere} onClick={() => api.pluginRelocate(slot, index).catch(fail)}>
            新しい場所から読む
          </button>
        ) : null}
        <button
          className="btn small-btn plugin-move"
          aria-disabled={top || busy}
          title={up}
          aria-label={up}
          onClick={(e) => {
            if (!top) props.act({ kind: "move", from: index, to: index - 1 }, e);
          }}
        >
          <span aria-hidden="true">↑</span>
        </button>
        <button
          className="btn small-btn plugin-move"
          aria-disabled={bottom || busy}
          title={down}
          aria-label={down}
          onClick={(e) => {
            if (!bottom) props.act({ kind: "move", from: index, to: index + 1 }, e);
          }}
        >
          <span aria-hidden="true">↓</span>
        </button>
        <button className={"btn small-btn" + (it.bypass ? " on" : "")} aria-pressed={it.bypass} onClick={() => api.pluginSetBypass(slot, index, !it.bypass).catch(fail)}>
          一時的に切る
        </button>
        <button className="btn small-btn" disabled={!canOpen} onClick={() => api.pluginOpenEditor(slot, index).catch(fail)}>
          画面を開く
        </button>
        <button
          className="btn small-btn danger"
          aria-disabled={busy}
          aria-label={pluginText.removeLabel(label)}
          title={pluginText.removeTip}
          onClick={(e) => props.act({ kind: "remove", index }, e)}
        >
          {pluginText.remove}
        </button>
      </span>
    </li>
  );
}

function Chain(props: { sp: SlotPluginsView }) {
  const { sp } = props;
  // 行の key（位置を入れない。前の並びから引き継ぐ。pluginRows.ts）
  const rows = useRef(emptyRowKeys());
  const ids = useMemo(() => {
    rows.current = reconcileRowKeys(rows.current, sp.items);
    return rows.current.keys;
  }, [sp.items]);
  // 押す守り（結果が届くまで・マウスならダブルクリックの間は、次の ↑ ↓・削除・ドラッグを受けない）。
  // 結果が届いたかは、この出力の並びの形で見る（ほかの知らせでは解かない）
  const slot = sp.slot;
  const guard = useMemo(() => createRowOpGuard(plugins.subscribe, () => rowSignature(plugins.get().slots[slot]?.items)), [slot]);
  useEffect(() => () => guard.dispose(), [guard]);
  const busy = useStore(guard.busy);
  const send = (op: RowOp, mouse: boolean, repeat: boolean) =>
    guard.run(
      () => {
        rows.current = { ...rows.current, op };
        const p = op.kind === "move" ? api.pluginMove(sp.slot, op.from, op.to) : api.pluginRemove(sp.slot, op.index);
        return p.catch((e) => {
          fail(e);
          throw e;
        });
      },
      { mouse, repeat },
    );
  // e.detail：マウスで押した回数（キーボードで押したときは 0）。2 以上はダブルクリックの2回目
  const act: RowAction = (op, e) => void send(op, e.detail > 0, e.detail > 1);
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 6 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );
  const onDragEnd = (e: DragEndEvent) => {
    if (!e.over || e.active.id === e.over.id) return;
    const from = ids.indexOf(String(e.active.id));
    const to = ids.indexOf(String(e.over.id));
    if (from >= 0 && to >= 0) send({ kind: "move", from, to }, false, false);
  };
  if (sp.items.length === 0) return <p className="plugin-empty">{pluginText.empty}</p>;
  return (
    <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd}>
      <SortableContext items={ids} strategy={verticalListSortingStrategy}>
        <ul className="plugin-list" aria-label="プラグインの並び（上から順に通ります）" aria-busy={busy}>
          {sp.items.map((it, i) => (
            <ItemRow key={ids[i]} id={ids[i]} slot={sp.slot} index={i} it={it} count={sp.items.length} running={sp.state === "running"} act={act} busy={busy} />
          ))}
        </ul>
      </SortableContext>
    </DndContext>
  );
}

function ScanLine() {
  const v = useStore(plugins);
  // フォルダを選ぶ窓が出ている間は探し直さない（初めての断りの小窓が、その窓の後ろに隠れるため）
  const picking = useStore(pluginFolderPicking);
  const start = async () => {
    if (pluginFolderPicking.get()) return;
    if (!(await pluginNoticeOk())) return;
    api.pluginScanStart().catch(fail);
  };
  return (
    <div className="plugin-scan">
      {v.scanning ? (
        <>
          <span role="status">{pluginScanningText(v.scanning)}</span>
          <button className="btn small-btn" onClick={() => api.pluginScanCancel().catch(fail)}>
            やめる
          </button>
        </>
      ) : (
        <>
          <span className="hint-text">{pluginScannedAtText(v.scannedAt)}</span>
          <button className="btn small-btn" disabled={picking} onClick={start}>
            探し直す
          </button>
          {v.scanLimited.length > 0 ? <p className="plugin-note danger plugin-scan-limited">{pluginText.scanLimited(v.scanLimited)}</p> : null}
        </>
      )}
    </div>
  );
}

function AddList(props: { slot: number; onDone: () => void }) {
  const v = useStore(plugins);
  const [entries, setEntries] = useState<PluginCatalogEntry[]>([]);
  const [filter, setFilter] = useState("");
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    api.pluginCatalog().then((c) => setEntries(c.entries), fail);
  }, [v.scannedAt]);
  useEffect(() => input.current?.focus(), []);
  const shown = useMemo(() => {
    const f = filter.trim().toLowerCase();
    return f ? entries.filter((e) => e.name.toLowerCase().includes(f) || e.vendor.toLowerCase().includes(f)) : entries;
  }, [entries, filter]);
  const pick = async (e: PluginCatalogEntry) => {
    if (!(await pluginNoticeOk())) return;
    props.onDone();
    api.pluginAdd(props.slot, e.cid, e.path).catch(fail);
  };
  return (
    <div className="plugin-add">
      <ScanLine />
      <input ref={input} className="input" placeholder="名前と作り手で探す" value={filter} onChange={(e) => setFilter(e.target.value)} aria-label="名前と作り手で探す" />
      {entries.length === 0 ? (
        <p className="plugin-empty">{pluginText.catalogEmpty}</p>
      ) : (
        <ul className="plugin-catalog" aria-label="見つかったプラグイン">
          {shown.map((e) => (
            <li key={`${e.cid}|${e.path}`}>
              <button className="plugin-pick" title={e.path} onClick={() => pick(e)}>
                <span className="plugin-title">{e.name || e.cid}</span>
                <span className="plugin-vendor">{e.vendor}</span>
                <span className="plugin-kind">{e.kind}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function Folders() {
  const v = useStore(plugins);
  const picking = useStore(pluginFolderPicking);
  return (
    <div className="plugin-folders">
      <p className="hint-text">足しても外しても、探すのは「探し直す」を押したときです。</p>
      <ul className="plugin-folder-list">
        <li>
          <span className="plugin-path" title={v.defaultFolder}>
            {v.defaultFolder}
          </span>
          <span className="hint-text">決まった場所</span>
        </li>
        {v.folders.map((f) => (
          <li key={f}>
            <span className="plugin-path" title={f}>
              {f}
            </span>
            <button className="btn small-btn" onClick={() => api.pluginFolderRemove(f).catch(fail)}>
              外す
            </button>
          </li>
        ))}
      </ul>
      <button
        className="btn"
        disabled={picking || v.folders.length >= v.foldersMax}
        aria-busy={picking}
        title={`${v.foldersMax} 個まで`}
        onClick={() => void pickPluginFolder()}
      >
        ＋ フォルダを足す…
      </button>
    </div>
  );
}

function Presets(props: { sp: SlotPluginsView; onDone: () => void }) {
  const v = useStore(plugins);
  const load = async (name: string, count: number) => {
    if (props.sp.items.length > 0 && !(await confirmDialog("並びを呼び出す", "今の並びは置き換わります。", "呼び出す"))) return;
    if (count > 0 && !(await pluginNoticeOk())) return;
    props.onDone();
    api.pluginPresetLoad(props.sp.slot, name).catch(fail);
  };
  const remove = async (name: string) => {
    if (!(await confirmDialog("プリセットを消す", `「${name}」を消します。`, "消す", true))) return;
    api.pluginPresetDelete(name).catch(fail);
  };
  if (v.presets.length === 0) return <p className="plugin-empty">保存したプリセットはありません。</p>;
  return (
    <ul className="plugin-presets" aria-label="プリセット">
      {v.presets.map((p) => (
        <li key={p.name}>
          <span className="plugin-title" title={p.name}>
            {p.name}
          </span>
          <span className="hint-text">
            {p.count}つ・{new Date(p.savedAt).toLocaleString("ja-JP")}
          </span>
          <button className="btn small-btn" onClick={() => load(p.name, p.count)}>
            呼び出す
          </button>
          <button className="btn small-btn danger" onClick={() => remove(p.name)}>
            消す
          </button>
        </li>
      ))}
    </ul>
  );
}

/**
 * 開いている並びの小窓（null は閉じている）。小窓は App の直下に置く（4段目のあとの直し）。
 * 開いたときの出力（枠の番号とデバイス）と名前を覚える。枠の番号だけだと、開いている間にその出力が外され、同じ番号に
 * 別の出力が入ると、別の出力の並びを映すため（デバイスが違えば「もうありません」にする）
 */
const dialogTarget = createStore<{ slot: number; deviceId: string | null; name: string } | null>(null);

/** ミキサーの行の「…」の「プラグイン（VST®3）…」から開く */
export function openPluginDialog(slot: number) {
  const s = outputs.get().slots[slot];
  if (!s) return;
  dialogTarget.set({ slot, deviceId: s.deviceId, name: slotName(s) });
}

/** 小窓の置き場所（App の直下。遅れを測るの LatencyHost と同じ。ミキサーの .panel の中に置かない。4段目のあとの直し） */
export function PluginHost() {
  const t = useStore(dialogTarget);
  const o = useStore(outputs);
  if (t === null) return null;
  const s = o.slots[t.slot];
  const same = !!s && s.deviceId === t.deviceId;
  return <PluginDialog slot={t.slot} gone={!same} name={s && same ? slotName(s) : t.name} onClose={() => dialogTarget.set(null)} />;
}

export function PluginDialog(props: { slot: number; gone?: boolean; name: string; onClose: () => void }) {
  const v = useStore(plugins);
  const sp = props.gone ? null : v.slots[props.slot];
  const [view, setView] = useState<"chain" | "add" | "folders" | "presets">("chain");
  const title = `${props.name}のプラグイン`;
  const save = async () => {
    if (!sp) return;
    const name = await promptText("並びを保存", "プリセットの名前（1〜64 字）", "", "保存");
    if (!name) return;
    const exists = v.presets.some((p) => p.name.toLowerCase() === name.toLowerCase());
    if (exists && !(await confirmDialog("並びを保存", `「${name}」は、もうあります。上書きしますか。`, "上書きする", true))) return;
    if (!exists && v.presets.length >= v.presetsMax) {
      notify({ level: "error", error: { code: "plugin_preset_limit", detail: "" } });
      return;
    }
    api.pluginPresetSave(sp.slot, name, exists).catch(fail);
  };
  if (!sp) {
    return (
      <Modal title={title} onClose={props.onClose}>
        <p className="plugin-empty">この出力先はもうありません。</p>
      </Modal>
    );
  }
  const full = sp.items.length >= v.chainMax;
  const stopped = sp.state === "stopped" && sp.items.length > 0;
  const addErr = pluginAddErrorText(sp.addError);
  const back = (
    <button className="btn" onClick={() => setView("chain")}>
      並びに戻る
    </button>
  );
  return (
    <Modal
      title={title}
      onClose={props.onClose}
      footer={
        <button className="btn" onClick={props.onClose}>
          閉じる
        </button>
      }
    >
      <div className="plugin-dialog">
        <div className={"plugin-status" + (stopped || sp.notResponding ? " danger" : "")} role="status">
          <span>{pluginDialogStatus(sp)}</span>
          {stopped || sp.notResponding ? (
            <button className="btn small-btn" onClick={() => api.pluginReload(sp.slot).catch(fail)}>
              {pluginText.reload}
            </button>
          ) : null}
        </div>
        {v.saveBlocked ? <p className="plugin-note danger">{pluginText.saveBlocked}</p> : null}
        {view === "chain" ? (
          <>
            <Chain sp={sp} />
            {sp.adding ? <p className="plugin-note">{pluginText.loading}</p> : null}
            {addErr ? <p className="plugin-note danger">{addErr}</p> : null}
            <div className="plugin-buttons">
              <span title={full ? pluginText.chainFull : undefined}>
                <button className="btn primary" disabled={full || sp.adding || stopped} onClick={() => setView("add")}>
                  ＋ プラグインを足す
                </button>
              </span>
              <button className="btn" disabled={sp.items.length === 0} onClick={save}>
                並びを保存…
              </button>
              <button className="btn" onClick={() => setView("presets")}>
                並びを呼び出す…
              </button>
              <button className="btn" onClick={() => setView("folders")}>
                探すフォルダ…
              </button>
            </div>
          </>
        ) : view === "add" ? (
          <>
            <AddList slot={sp.slot} onDone={() => setView("chain")} />
            <div className="plugin-buttons">
              {back}
              <button className="btn" onClick={() => setView("folders")}>
                探すフォルダ…
              </button>
            </div>
          </>
        ) : view === "folders" ? (
          <>
            <Folders />
            <div className="plugin-buttons">{back}</div>
          </>
        ) : (
          <>
            <Presets sp={sp} onDone={() => setView("chain")} />
            <div className="plugin-buttons">{back}</div>
          </>
        )}
      </div>
    </Modal>
  );
}
