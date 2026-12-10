// プラグイン（VST3。4段目。docs\プラグイン_仕様.md 2章）の写し。正しい状態は Rust 側にある。
// 並び・プリセット・探すフォルダを書くのは Rust だけ（画面は api.plugin* の細かい操作を送るだけ）。変わるたびに pl://plugins で全部が来る
import { api } from "../ipc/commands";
import { on } from "../ipc/events";
import type { PluginsView } from "../ipc/types";
import { notify } from "./notices";
import { createStore } from "./store";

export const plugins = createStore<PluginsView>({
  slots: [null, null, null],
  noticeSeen: false,
  defaultFolder: "C:\\Program Files\\Common Files\\VST3",
  folders: [],
  foldersMax: 8,
  chainMax: 8,
  presets: [],
  presetsMax: 50,
  catalogCount: 0,
  scannedAt: 0,
  failedCount: 0,
  scanLimited: [],
  scanning: null,
  saveBlocked: false,
});

/**
 * 「＋ フォルダを足す…」で Rust がフォルダを選ぶ窓を出している間（2.3）。押すたびに開くと窓が2つになり、残った窓の後ろに
 * 次の確かめの小窓（2.4 の断り）が隠れたため、開いている間は開かない（スキンの zip を選ぶ `pickSkinZip` と同じ守り）。
 * 小窓を閉じて開き直しても残るよう、部品の中ではなくここに置く。
 * 4段目のあとの直しで、選ぶ窓は本体の窓を持ち主にした（Rust の commands::file_dialog）。出ている間は本体の窓を押せないが、守りは残す
 */
export const pluginFolderPicking = createStore(false);

export async function pickPluginFolder() {
  if (pluginFolderPicking.get()) return;
  pluginFolderPicking.set(true);
  try {
    await api.pluginFolderAdd();
  } catch (e) {
    notify({ level: "error", error: e });
  } finally {
    pluginFolderPicking.set(false);
  }
}

/** 起動時：先に知らせを受け始めてから、今の全部を引く（initOutputs と同じ形） */
export async function initPlugins() {
  let pushed = false;
  await on("plugins", (v) => {
    pushed = true;
    plugins.set(v);
  });
  try {
    const v = await api.pluginsGet();
    if (!pushed) plugins.set(v);
  } catch {
    /* 起動直後は無視（知らせが来れば入る） */
  }
}
