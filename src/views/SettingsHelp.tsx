// 設定の「ヘルプ」のタブ（作者の決定 2026-12-10）。説明を節ごとに並べる。説明を足すときは、節の部品を1つ作って HelpTab に並べる。
// - プラグイン（VST®3）の節：前は並びの小窓の下の端にあった3つ（保証の外の文・商標の1行・「第三者の表記…」）を移した
//   （docs\プラグイン_仕様.md 2.2・6章。小窓が重なりすぎて分かりにくかったため）。
//   第三者の表記は MIT のため配る物に要る（インストーラーで入れた人の手元には、この表示しか無い）。中身は exe に埋め込んだ全文
//   （Rust の commands\plugins.rs の include_str!。窓口 plugin_notices）を、開いたときに読んで出す
// - 初めて足すときの断り（2.4。PluginDialog.tsx の pluginNoticeOk）は変えない（「約束の外」の文と商標の1行が残る）
import { useState } from "react";
import { api } from "../ipc/commands";
import { helpText, pluginText, VST_TRADEMARK } from "../messages/ja";
import { notify } from "../stores/notices";

/**
 * 第三者の表記（開いたり閉じたりできる。開いたときに exe に埋め込んだ全文を読む）。
 * 読んでいる間と読めなかったときは、枠の中に文で出す（空の枠を出さない。検査1回目の直し）。読めなかったら、閉じて開き直すともう一度読む
 */
function PluginNotices() {
  const t = helpText.plugins;
  const [open, setOpen] = useState(false);
  const [text, setText] = useState<string | null>(null);
  const [load, setLoad] = useState<"idle" | "loading" | "failed">("idle");
  const toggle = () => {
    const next = !open;
    setOpen(next);
    if (next && text === null && load !== "loading") {
      setLoad("loading");
      api.pluginNotices().then(
        (v) => {
          setText(v);
          setLoad("idle");
        },
        (e) => {
          setLoad("failed");
          notify({ level: "error", error: e });
        },
      );
    }
  };
  return (
    <div className="field field-top">
      <span className="flabel">{t.noticesLabel}</span>
      <div>
        <button className="btn" aria-expanded={open} aria-controls="help-plugin-notices" onClick={toggle}>
          {open ? t.noticesClose : t.noticesOpen}
        </button>
        {open ? (
          <pre
            id="help-plugin-notices"
            className={"plugin-notices help-notices" + (text === null && load === "failed" ? " danger" : "")}
            tabIndex={0}
            aria-label={t.noticesLabel}
            aria-busy={load === "loading"}
          >
            {text ?? (load === "failed" ? t.noticesFailed : t.noticesLoading)}
          </pre>
        ) : null}
      </div>
      <span className="hint">{t.noticesHint}</span>
    </div>
  );
}

/** プラグイン（VST®3）の節 */
function PluginsHelp() {
  const t = helpText.plugins;
  return (
    <section>
      <h3>{t.title}</h3>
      <div className="field field-top">
        <span className="flabel">{t.commLabel}</span>
        <span>{pluginText.outsideWarranty}</span>
        <span className="hint">{t.commHint}</span>
      </div>
      <div className="field">
        <span className="flabel">{t.trademarkLabel}</span>
        <span lang="en">{VST_TRADEMARK}</span>
      </div>
      <PluginNotices />
    </section>
  );
}

/** 「ヘルプ」のタブの中身（節を上から並べる） */
export function HelpTab() {
  return (
    <>
      <PluginsHelp />
    </>
  );
}
