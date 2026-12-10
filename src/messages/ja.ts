// エラー種別 → 日本語の文。言い回しはここ1か所で直す（Rust 側では日本語の文を作らない）。
import type {
  AppError,
  BackupReport,
  ErrorCode,
  InboxReport,
  LegacyRereadProgress,
  LyricsFetchOne,
  LyricsFetchProgress,
  Notice,
  PluginAddError,
  PluginItemView,
  PluginScanProgress,
  SkinNotice,
  SlotPluginsView,
  SkinParts,
} from "../ipc/types";

export const errorText: Record<ErrorCode, string> = {
  file_not_found: "ファイルが見つかりません。移動・削除されたか、ドライブが外れている可能性があります。",
  access_denied: "ファイルを開く権限がありません。読み取り専用か、ほかのアプリが使用中の可能性があります。",
  unsupported_format: "この形式には対応していません。",
  tag_read_failed: "タグ（曲名などの情報）を読み込めませんでした。ファイル名で表示しています。",
  tag_write_failed: "タグを保存できませんでした。元のファイルは変更していません。",
  device_disconnected: "再生デバイスが切断されました。",
  playback_failed: "この曲を再生できませんでした。",
  database: "ライブラリのデータベースでエラーが起きました。",
  lyrics_format_invalid: "歌詞の内容を読み取れませんでした。内容を確認してください。",
  lyrics_encoding_unsupported: "歌詞ファイルの文字コードを読めませんでした。UTF-8 で保存し直してください。",
  lyrics_online_disabled: "「歌詞をネットから取る」がオフなので、通信しませんでした。設定の「歌詞をネットから取る」でオンにしてください。",
  lyrics_online_busy: "歌詞をネットから取っている途中です。終わってから、もう一度お試しください。",
  network_path_unsupported: "ネットワーク上の場所（\\\\ で始まる場所・ネットワークドライブ）は使えません。この PC のドライブにある場所を選んでください。",
  // 着せ替え（v3.2.0）。取り込みで断ったときは、何も入れていない
  skin_zip_invalid: "スキンの zip が壊れているか、読めない形です（分割・zip64・知らない圧縮方式・中身の破損など）。作り直した zip でお試しください。",
  skin_zip_encrypted: "パスワード付き（暗号化）の zip は取り込めません。",
  skin_too_large: "スキンが大きすぎます（zip 25MB・展開後 80MB・ファイル 128 個・画像1つ 15MB まで）。",
  skin_path_unsafe: "スキンの zip に、使えない名前のファイルがあります（フォルダの外を指す名前・リンク・大文字小文字だけ違う名前・英数字と . _ - 以外の文字など）。",
  skin_file_not_allowed: "スキンの zip に、入れられないファイルがあります（入れられるのは skin.json・preview と、icons・app・character の中の画像だけ。skin.json が使っていない画像も入れられません）。skin.json は zip のいちばん上か、zip の中のただ1つのフォルダの中に置いてください。",
  skin_executable: "スキンの zip に、実行ファイルかスクリプトが入っています。取り込めません。",
  skin_svg_not_allowed: "SVG の画像はこの版では使えません（PNG・WebP・GIF を使ってください）。",
  skin_css_not_allowed: "CSS のファイルはこの版では使えません。色と文字は skin.json の決まった項目で指定してください。",
  skin_font_not_allowed: "フォントのファイルはこの版では入れられません。PC にあるフォントの名前だけを skin.json に書けます。",
  skin_manifest_invalid: "skin.json を読めません（JSON の誤り・必須の項目が無い・値の形が違う・同じ項目が2つある・名前に見えない書式の文字がある など）。",
  skin_schema_unsupported: "この版のアプリでは読めないスキンの形式です（format・schemaVersion）。",
  skin_placement_unsupported: "この版で使える立ち絵の置き方は right-rail（右側に専用の幅を取る）だけです。",
  skin_asset_missing: "skin.json が指している画像が見つかりません（名前の大文字小文字も同じにしてください）。",
  skin_image_invalid: "画像を最後まで読めませんでした（壊れている・拡張子と中身が違う・アプリのアイコンが動く画像 など）。",
  skin_image_limit: "画像が大きすぎます（縦横 4096px・コマ数 120・長さ 90 秒まで）。",
  skin_id_exists: "同じ id のスキンが入っています。上書きはしません。入っているほうを消してから取り込み直してください。",
  skin_not_found: "そのスキンは入っていません。",
  skin_builtin_readonly: "既定のスキンは消したり書き出したりできません。",
  skin_apply_failed: "スキンを読めなかったので、既定の見た目に戻しました。",
  skin_import_expired: "取り込みの確認が古くなりました。もう一度 zip を選んでください。",
  // 手で選ぶ色（v3.10.0）。断ったときは何も変えていない
  skin_color_invalid: "その色は使えません（色の欄の 15 個だけ、#rrggbb などの決まった形だけを受けます）。何も変えていません。",
  // 立ち絵（v3.9.0。画像から追加する立ち絵）。画像の中身で断るときは、スキンの取り込みと同じ skin_image_invalid・skin_image_limit の文
  avatar_image_format: "立ち絵に使える画像は PNG・WebP・GIF（動く画像も）だけです。",
  avatar_too_large: "画像のファイルが大きすぎます（1つ 15MB まで）。",
  avatar_name_invalid: "その名前は使えません（1〜40 文字。見えない書式の文字・制御文字・空白だけの名前は使えません）。",
  avatar_limit: "登録できる立ち絵は 30 体までです。使わない立ち絵を削除してから作ってください。",
  avatar_not_found: "その立ち絵はありません（削除したか、取り込んだスキンに立ち絵がありません）。",
  avatar_broken: "立ち絵のファイルを読めません（消えた・壊れた など）。削除して作り直してください。",
  avatar_pick_expired: "選んだ画像の確認が古くなりました。もう一度画像を選んでください。",
  // 手で入れるアイコン（v3.11.0）。画像の中身で断るときは、スキンの取り込みと同じ skin_image_invalid・skin_image_limit の文。大きすぎるときは avatar_too_large の文
  icon_slot_invalid: "そのアイコンの枠はありません。何も変えていません。",
  icon_image_format: "アイコンに使える画像は PNG・WebP・GIF（動く画像も。アプリのアイコンは動かない画像だけ）です。",
  icon_drop_invalid: "アイコンの枠に落とせるのは、画像のファイル1つだけです（複数・フォルダ・ファイルでないものは受けません）。",
  icon_broken: "手で入れたアイコンの画像を読めません（消えた・壊れた など）。入れ直してください。",
  icon_safe_mode: "既定の見た目で動いている間（セーフモード）は、アイコンを入れられません。",
  // 曲をごみ箱へ移す（v3.3.0）。断ったときは、その曲のファイルもライブラリも変えていない
  track_not_in_library: "その曲はライブラリにありません（もう外したか、一覧が古い可能性があります）。何も移していません。",
  trash_not_allowed: "ライブラリの曲ファイルとして確かめられなかったので、ごみ箱へ移しませんでした（音声ファイルでない・フォルダ・リンク）。",
  trash_unavailable: "ごみ箱の無い場所（USB メモリ・CD など、またはごみ箱を使わない設定のドライブ）にある曲です。ごみ箱へ移すと完全に消えてしまうので、移していません。",
  file_in_use: "ほかのアプリがこの曲のファイルを使っているので、ごみ箱へ移せませんでした。そのアプリを閉じてから、もう一度お試しください。",
  trash_too_many: "一度にごみ箱へ移せるのは 1,000 曲までです。選ぶ曲を減らしてから、もう一度お試しください。何も移していません。",
  // 古い文字コードのタグの読み直し（v3.5.0）。断ったときは何も変えていない
  legacy_reread_busy: "古い文字コードのタグを読み直している途中です。終わってから、もう一度お試しください。",
  library_import_busy: "曲の取り込み・再走査の途中なので、古い文字コードのタグの読み直しを始めませんでした。終わってから、もう一度お試しください。",
  // タグの編集画面の保存（v3.6.0）
  track_removed_before_save: "この曲はライブラリから外されたので、保存しませんでした（曲ファイルは変えていません）。",
  // 同時再生（v3.8.0）。断ったときは何も変えていない
  output_invalid: "出力先を変えられませんでした（出力先は3つまで・同じデバイスは1つの出力先にだけ入れられます）。",
  // 設定のバックアップ（v3.14.0）
  settings_avatars_invalid: "zip の立ち絵に使えないものがあったので、何も読み込みませんでした（30 体まで。画像と名前は「＋ 立ち絵を追加…」と同じ決まり）。この PC の設定と立ち絵はそのままです。",
  settings_avatars_folder: "この PC の立ち絵のフォルダを入れ替えられなかったので、何も読み込みませんでした（ほかのアプリが立ち絵の画像を開いている・フォルダがリンク など）。zip は読めます。立ち絵の画像を開いているアプリを閉じてから、もう一度お試しください。この PC の設定と立ち絵はそのままです。",
  settings_too_large: "設定の zip が大きすぎるので、書き出しませんでした（読み込めるのは 96MB まで）。大きなスキン・立ち絵・アイコン・背景の画像を減らしてから、もう一度お試しください。",
  // 設定のバックアップ（v3.15.0）：スキン・手で入れたアイコン・歌詞
  settings_skins_invalid: "zip のスキンに使えないものがあったので、何も読み込みませんでした（30 個まで。スキンは「＋ zip を取り込む…」と同じ決まり）。この PC の設定とスキンはそのままです。",
  settings_too_many_skins: "この PC のスキンが 30 個を超えているので、設定を書き出しませんでした（設定のバックアップに入れられるスキンは 30 個まで）。「設定」→「着せ替え」で使わないスキンを削除して 30 個以下にしてから、もう一度お試しください。",
  settings_rollback_failed: "設定を読み込めませんでした。途中まで入れ替えたもの（スキン・手で入れたアイコン・立ち絵）のうち、元に戻せなかったものがあります。そのぶんは zip のものに替わったままです。見た目を確かめ、気になるときは前に書き出した設定を読み込み直してください。",
  settings_skins_folder: "この PC のスキンのフォルダを入れ替えられなかったので、何も読み込みませんでした（ほかのアプリがスキンの画像を開いている・フォルダがリンク など）。zip は読めます。スキンの画像を開いているアプリを閉じてから、もう一度お試しください。この PC の設定とスキンはそのままです。",
  settings_icons_invalid: "zip の手で入れたアイコンに使えないものがあったので、何も読み込みませんでした（画像は「アイコン」の欄に入れるときと同じ決まり）。この PC の設定とアイコンはそのままです。",
  settings_icons_folder: "この PC の手で入れたアイコンのフォルダを入れ替えられなかったので、何も読み込みませんでした（ほかのアプリがアイコンの画像を開いている・フォルダがリンク など）。zip は読めます。アイコンの画像を開いているアプリを閉じてから、もう一度お試しください。この PC の設定とアイコンはそのままです。",
  settings_lyrics_invalid: "zip の歌詞に使えないものがあったので、何も読み込みませんでした（1曲 1MB まで・中身の無い歌詞・時刻の補正が ±10 分を超える など）。この PC の設定と歌詞はそのままです。",
  // 取り違え（v3.15.0）。何も入れていない・何も変えていない
  skin_zip_is_settings: "これは設定のバックアップの zip です。「設定」→「アプリ」の「読み込む…」から開いてください。",
  settings_zip_is_skin: "これはスキンの zip です。「設定」→「着せ替え」の「＋ zip を取り込む…」から開いてください。",
  // スキンの数（v3.15.1）。何も入れていない
  skin_limit: "取り込めるスキンは 30 個までです（設定のバックアップに入れられる数と同じ）。使わないスキンを削除してから、もう一度取り込んでください。",
  // プラグイン（VST3。4段目。docs\プラグイン_仕様.md 2.8）。何も変えていない
  plugin_invalid: "プラグインの操作ができませんでした（並びが変わったか、見つかったプラグインの一覧に無いものです）。小窓を開き直してください。",
  plugin_limit: "1つの出力に 8 つまでです。",
  plugin_host_stopped: "プラグインが止まっているので足せません。「読み直す」を押してから足してください。",
  plugin_busy: "ほかのプラグインを足している途中です。終わってから、もう一度お試しください。",
  plugin_folder_limit: "探すフォルダは 8 個までです。使わないフォルダを外してから足してください。",
  plugin_scan_busy: "もうプラグインを探しています。",
  plugin_preset_exists: "同じ名前のプリセットがあります。",
  plugin_preset_limit: "プリセットは 50 個までです。使わないものを消してから保存してください。",
  other: "処理を完了できませんでした。",
};

export function errorMessage(e: unknown): { text: string; detail: string } {
  const err = e as Partial<AppError> | string | undefined;
  if (err && typeof err === "object" && err.code && err.code in errorText) {
    return { text: errorText[err.code as ErrorCode], detail: err.detail ?? "" };
  }
  return { text: errorText.other, detail: typeof err === "string" ? err : JSON.stringify(err ?? "") };
}

export function noticeText(n: Notice): { text: string; detail: string } {
  if (n.level === "error") {
    return { text: errorText[n.code as ErrorCode] ?? errorText.other, detail: n.detail };
  }
  switch (n.code) {
    // v3.8.0：3.7.0 までの「切断されたので既定のデバイスで続けます」（device_fallback）は無くした。
    // 切断された出力先は「切断中」になり、戻ったら output_returned で知らせる（既定のデバイスへは移らない。仕様 2.5）
    // 同時再生（v3.8.0）
    case "output_returned":
      return { text: `${n.from || "出力先"}が戻りました。`, detail: "" };
    case "outputs_all_lost":
      return { text: "オンの出力先が全部使えなくなったので、一時停止しました。戻っても自動では再生しません。", detail: "" };
    case "sync_unavailable":
      return { text: "この PC では出力どうしの時刻をそろえられないので、ずれの自動の直しを止めました（音は出ます）。", detail: "" };
    case "outputs_imported":
      return { text: "出力先の設定を読み込みました。一時停止して、出力先は全部オフにしています。", detail: "" };
    case "import_busy":
      return { text: "取り込みの途中です。終わってから、もう一度お試しください。", detail: "" };
    case "import_refused_legacy_reread":
      return { text: "古い文字コードのタグを読み直している途中なので、取り込み・再走査をしませんでした。終わってから、もう一度お試しください。", detail: "" };
    // プラグイン（VST3。4段目。2.8）
    case "plugin_host_stopped":
      return { text: pluginText.hostStoppedNotice(n.from ?? ""), detail: "" };
    case "plugin_scan_done":
      return { text: pluginText.scanResult(Number(n.from ?? 0), Number(n.to ?? 0)), detail: "" };
    case "plugin_editor_failed":
      return { text: "プラグインの画面を開けませんでした。", detail: "" };
    default:
      return { text: n.code, detail: n.detail };
  }
}

/** 商標の1行（英語のまま。docs\プラグイン_仕様.md 6章。設定の「ヘルプ」のタブ・初めて足すときの断り・README・配る README。
 *  前は並びの小窓の下の端にも置いていた。作者の決定 2026-12-10 で「ヘルプ」のタブへ移した） */
export const VST_TRADEMARK = "VST is a registered trademark of Steinberg Media Technologies GmbH.";

/**
 * 設定の「ヘルプ」のタブ（作者の決定 2026-12-10。src\views\SettingsHelp.tsx）。節ごとに1つの組。
 * プラグイン（VST®3）の節は、並びの小窓の下の端にあった3つ（保証の外の文・商標の1行・第三者の表記）を移したもの
 */
export const helpText = {
  plugins: {
    title: "プラグイン（VST®3）",
    commLabel: "通信",
    commHint: "プラグインは、それぞれの作り手のプログラムです。PL Player 自身は通信しませんが、プラグインが外へ通信するかどうかは PL Player からは見えません。",
    trademarkLabel: "商標",
    noticesLabel: "第三者の表記",
    noticesOpen: "全文を見る",
    noticesClose: "全文を閉じる",
    noticesLoading: "読んでいます…",
    noticesFailed: "第三者の表記を読めませんでした。「全文を閉じる」を押してから「全文を見る」を押すと、もう一度読みます。",
    noticesHint: "プラグインの受け口に使っている部品（VST 3 SDK・vst3・com-scrape-types）の著作権表記とライセンスの全文です。配る zip の THIRD-PARTY-NOTICES.txt と同じ中身です。",
  },
};

/**
 * プラグイン（VST®3。4段目。docs\プラグイン_仕様.md 2.7・2.8）の文。
 * 「断った」（init）は、読み込みのときだけでなく、読んだあとの動かし直し・出力のレートの設定を断ったときも同じ状態になる（3.11）。
 * 4段目で見直し、どちらにも合うように「動かすのを断りました」にした
 */
export const pluginText = {
  /** 読み込めない理由（2.8） */
  reason: {
    not_x64: "64bit の VST3 ではありません",
    not_stereo: "左右（ステレオ）で使えないプラグインです",
    file: "プラグインのファイルを開けませんでした",
    crashed: "読み込む途中でプラグインが止まりました",
    timeout: "時間内に読み込めませんでした",
    init: "プラグインが動かすのを断りました（読み込み・処理の設定・出力のレートの設定のどれか）",
    stopped: "プラグインが止まりました",
    full: "1つの出力に 8 つまでです",
    other: "読み込めませんでした",
  } as Record<string, string>,
  rowStopped: "プラグインが止まりました",
  rowNotResponding: "プラグインが応答していません",
  rowPreparing: "プラグインを用意しています",
  notRespondingDetail: "プラグインの画面の処理が応答していません",
  reload: "読み直す",
  hostStoppedNotice: (n: string) => `出力${n}のプラグインが止まりました。詳細のミキサーから読み直せます`,
  scanResult: (found: number, failed: number) => `${found} 個見つかりました（読めなかったファイル ${failed}）`,
  scanning: (done: number, total: number) => `探しています…（${done} / ${total} 個目）`,
  walking: (walked: number) => `フォルダを見ています…（${walked} 個）`,
  scanLimited: (paths: string[]) =>
    `フォルダが多すぎて、途中までしか探せなかった場所があります（${paths.join("、")}）。探す場所に、プラグインの入っているもっと奥のフォルダを足すと、そこは全部探せます`,
  loading: "読み込んでいます…",
  bypassed: "切っています",
  notFound: "見つかりません",
  notFoundTip: "この PC で見つかりません。この1つは素通りしています。入れ直して『探し直す』を押すと戻ります",
  tooLate: "遅れが大きくて使えません",
  tooLateTip: (ms: string) => `並びの遅れの合計が 500 ms を超えるため、この1つは素通りしています（このプラグインの遅れ ${ms}）`,
  cannotLoad: "読み込めません",
  stopped: "止まっています",
  passthrough: "素通りしています",
  none: "プラグインはありません",
  empty: "プラグインはありません。『＋ プラグインを足す』で足せます。",
  catalogEmpty: "プラグインが見つかっていません。『探し直す』を押してください。",
  tooLateAdd: (ms: string) => `遅れが大きくて使えません（このプラグインの遅れ ${ms}。並びの合計は 500 ms まで）`,
  cannotAdd: "このプラグインを読み込めませんでした",
  chainFull: "1つの出力に 8 つまで",
  noticeTitle: "プラグインを使う前に",
  noticeBody:
    "プラグイン（VST®3）は、それぞれの作り手のプログラムです。プラグインが外へ通信するかどうかは PL Player からは見えず、PL Player の『外へ通信しない』の約束の外になります。プラグインは PL Player とは別の処理で動かすので、落ちても再生は止まりません。",
  outsideWarranty: "プラグインがする通信は PL Player の保証の外です",
  /** 並びの小窓の行（作者の決定 2026-12-10：「…」のメニューを無くし、行に出す） */
  moveUp: (name: string) => `${name}を上へ`,
  moveDown: (name: string) => `${name}を下へ`,
  remove: "削除",
  removeLabel: (name: string) => `${name}を削除`,
  removeTip: "並びから外します。確認はなく、このプラグインの設定も消えます",
  strongReset: "曲が変わるとき止めて動かし直す",
  saveBlocked: "保存してあったプラグインの並びかプリセットを読めませんでした。消さずに残しています。この起動の間に変えたものは保存しません（ログに理由があります）",
};

// ---- プラグインの見せ方の決まり（2.1・2.7。scripts\ui-plugins.test.mts で確かめる） ----

/** 遅れの表示（「12.3 ms」。0.05 ms 未満は「0 ms」） */
export function fmtMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return "—";
  if (ms < 0.05) return "0 ms";
  return `${ms < 10 ? ms.toFixed(1) : Math.round(ms)} ms`;
}

const PLUGIN_PROBLEM = new Set(["too_late", "not_found", "not_x64", "not_stereo", "file", "init"]);

/** 1つのプラグインの札（2.7）。動いているものは札を出さない（遅れが 0 でなければ「遅れ ◯ ms」） */
export function pluginBadge(it: PluginItemView): { text: string; danger: boolean; tip: string } | null {
  switch (it.status) {
    case "active":
      if (it.bypass) return { text: pluginText.bypassed, danger: false, tip: pluginText.bypassed };
      return it.latencyMs ? { text: `遅れ ${fmtMs(it.latencyMs)}`, danger: false, tip: `このプラグインの遅れ ${fmtMs(it.latencyMs)}` } : null;
    case "loading":
      return { text: pluginText.loading, danger: false, tip: pluginText.loading };
    case "stopped":
      return { text: pluginText.stopped, danger: false, tip: pluginText.rowStopped };
    case "not_found":
      return { text: pluginText.notFound, danger: true, tip: pluginText.notFoundTip };
    case "too_late":
      return { text: pluginText.tooLate, danger: true, tip: pluginText.tooLateTip(fmtMs(it.latencyMs)) };
    default:
      return { text: pluginText.cannotLoad, danger: true, tip: pluginText.reason[it.status] ?? pluginText.reason.other };
  }
}

/** 行に「!」と危険の色の縁を出すか（2.1：使えないものが1つでもある・子が止まった・応答していない） */
export function pluginSlotAlert(sp: SlotPluginsView | null | undefined): boolean {
  if (!sp || sp.items.length === 0) return false;
  return sp.state === "stopped" || sp.notResponding || sp.items.some((i) => PLUGIN_PROBLEM.has(i.status));
}

/**
 * ミキサーの行のプラグインの状態（2.1・2.7・3.12）：止まった・応答していないは危険の色と「読み直す」。
 * 用意を待っているあいだは「用意しています」。何も無ければ null
 */
export function pluginRowStatus(sp: SlotPluginsView | null | undefined): { text: string; tip: string; danger: boolean; reload: boolean } | null {
  if (!sp || sp.items.length === 0) return null;
  if (sp.state === "stopped") return { text: pluginText.rowStopped, tip: pluginText.rowStopped, danger: true, reload: true };
  if (sp.notResponding) return { text: pluginText.rowNotResponding, tip: pluginText.notRespondingDetail, danger: true, reload: true };
  if (sp.state === "preparing") return { text: pluginText.rowPreparing, tip: pluginText.rowPreparing, danger: false, reload: false };
  return null;
}

/** プラグインの入れ口の吹き出し（例「プラグイン 3つ・遅れ 12 ms」「プラグインはありません」「素通りしています」） */
export function pluginSummary(sp: SlotPluginsView | null | undefined): string {
  if (!sp || sp.items.length === 0) return pluginText.none;
  const n = `プラグイン ${sp.items.length}つ`;
  if (sp.state === "preparing") return `${n}・${pluginText.rowPreparing}`;
  const through = sp.state !== "running" || sp.items.every((i) => i.status !== "active" || i.bypass);
  if (through) return `${n}・${pluginText.passthrough}`;
  return `${n}・遅れ ${fmtMs(sp.latencyMs)}`;
}

/** 小窓の状態の行（2.2 の1） */
export function pluginDialogStatus(sp: SlotPluginsView | null | undefined): string {
  if (!sp) return "";
  if (sp.state === "stopped" && sp.items.length > 0) return pluginText.rowStopped;
  if (sp.notResponding) return pluginText.notRespondingDetail;
  if (sp.state === "preparing") return pluginText.loading;
  return `遅れ ${sp.state === "running" ? fmtMs(sp.latencyMs) : "—"}（並びの合計は 500 ms まで）`;
}

/** 足せなかった理由（2.3） */
export function pluginAddErrorText(e: PluginAddError | null | undefined): string | null {
  if (!e) return null;
  if (e.code === "too_late") return pluginText.tooLateAdd(fmtMs(e.latencyMs));
  if (e.code === "full") return pluginText.chainFull;
  return `${pluginText.cannotAdd}（${pluginText.reason[e.code] ?? pluginText.reason.other}）`;
}

/** 最後に探した日時（2.3。0 ならまだ） */
/** 探している間の1行：`.vst3` を集めている間（total が 0）は、たどったフォルダの数を出す */
export function pluginScanningText(p: PluginScanProgress): string {
  return p.total === 0 ? pluginText.walking(p.walked) : pluginText.scanning(p.done, p.total);
}

export function pluginScannedAtText(ms: number): string {
  if (!ms) return "まだ探していません";
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `最後に探した日時 ${d.getFullYear()}/${p(d.getMonth() + 1)}/${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

export const actionLabel: Record<string, string> = {
  playPause: "再生 / 一時停止",
  next: "次の曲",
  previous: "前の曲",
  seekForward: "早送り（5秒）",
  seekBackward: "巻き戻し（5秒）",
  volumeUp: "音量を上げる",
  volumeDown: "音量を下げる",
  mute: "ミュート",
  shuffle: "シャッフル",
  repeat: "リピート",
  toggleLyrics: "歌詞を開く／閉じる",
  toggleLyricsRow: "流れる歌詞の列を出す／隠す",
  toggleDetail: "詳細表示の切替",
  toggleOutput1: "出力1 のオン／オフ",
  toggleOutput2: "出力2 のオン／オフ",
  toggleOutput3: "出力3 のオン／オフ",
};

export const hotkeyErrorText = (err: string | null): string => {
  if (!err) return "";
  if (err.startsWith("duplicate:")) {
    const other = err.slice("duplicate:".length);
    return `「${actionLabel[other] ?? other}」と同じキーです。`;
  }
  return "このキーは他のアプリが使っています。別のキーを選んでください。";
};

// ---- 歌詞（v3） ----

/** 歌詞の警告コード（Rust 側 lyrics/lrc.rs の warn・lyrics/resolver.rs）→ 文 */
export const lyricsWarningText: Record<string, string> = {
  timestamp_invalid: "一部の時刻を読み取れませんでした。原文はそのまま残しています。",
  timestamps_reordered: "時刻の順に並べ替えて表示しています。",
  offset_clamped: "時刻の補正（offset）で 0 秒より前になる行は、0 秒として扱います。",
  untimed_lines: "時刻の無い行は、末尾にまとめて表示しています。",
  timestamps_truncated: "1行の時刻が多すぎるため、一部の時刻を使っていません。原文はそのまま残しています。",
  embedded_tag_unreadable: "曲ファイルの歌詞タグを読み込めませんでした。",
  lyrics_too_large: "歌詞が大きすぎる（1MiB を超える）ため、表示していません。",
  lines_truncated: "歌詞の行が多すぎる（5,000行を超える）ため、先頭の 5,000行だけを表示しています。",
};

export const lyricsWarning = (code: string): string => lyricsWarningText[code] ?? code;

export const lyricsSourceLabel: Record<string, string> = {
  manual: "手動",
  external: "外部",
  embedded_tag: "曲のタグ",
};

/** 外部歌詞の取り込み結果を1行の文にする */
export function inboxReportText(r: InboxReport): { text: string; problems: string } {
  const parts: string[] = [];
  if (r.imported) parts.push(`${r.imported}件を取り込み`);
  if (r.manualKept) parts.push(`${r.manualKept}件は手動の歌詞が優先のため表示は変わりません`);
  const text = parts.length ? `外部歌詞：${parts.join("・")}` : "外部歌詞：取り込めるファイルはありませんでした";
  const bad: string[] = [];
  if (r.unknownTrack) bad.push(`曲 ID なし ${r.unknownTrack}件`);
  if (r.duplicate) bad.push(`.lrc と .txt の重複 ${r.duplicate}件`);
  if (r.encoding) bad.push(`文字コード ${r.encoding}件`);
  if (r.emptyOrTooLarge) bad.push(`空・大きすぎ ${r.emptyOrTooLarge}件`);
  if (r.keptInInbox) bad.push(`保存できず受け渡しフォルダに残したもの ${r.keptInInbox}件`);
  if (r.ignored) bad.push(`名前が取り決めに合わない・ファイルでないため読まなかったもの ${r.ignored}件`);
  if (r.linesTruncated) bad.push(`行が多すぎて先頭の 5,000行だけを表示するもの ${r.linesTruncated}件`);
  return { text, problems: bad.join("・") };
}

/** 流れる歌詞の列（v3.0.2）の状態の印 → 文（stores/lyricsTime.ts の RowStatus） */
export const lyricsRowText: Record<string, string> = {
  opening: "まもなく歌詞が始まります",
  interlude: "♪ 間奏",
  ended: "♪ 後奏",
  untimed: "時刻同期なし",
  none: "この曲には歌詞がありません",
  empty: "表示できる歌詞の行がありません",
  error: "歌詞を読み込めませんでした",
};

/** 時刻なしの歌詞のとき、列に出す案内。key は歌詞画面を開くショートカット（未設定なら「歌詞」ボタン） */
export const lyricsRowHint = (key: string): string => (key ? `全文歌詞は ${key} で表示できます` : "全文歌詞は「歌詞」ボタンで表示できます");

// ---- 歌詞をネットから取る（v3.1.0）。出すのは件数と状態だけ（歌詞の本文・LRCLIB 側の曲名は出さない） ----

/** 打ち切りの理由（Rust 側 lyrics/online.rs の aborted） */
export const lyricsFetchAbortText: Record<string, string> = {
  cancelled: "途中でやめました",
  disabled: "「歌詞をネットから取る」がオフになったので止めました",
  rate_limited_long_wait: "LRCLIB から長く待つよう求められたので止めました。しばらくしてからやり直してください",
  rate_limited_repeatedly: "LRCLIB から何度も待つよう求められたので止めました。しばらくしてからやり直してください",
  // too_many_errors は原因ごとに分ける（lyricsFetchAbortMessage）。これは原因が分からないときの文
  too_many_errors: "エラーが続いたので止めました",
  database: "ライブラリのデータベースを読めませんでした",
  network_init_failed: "通信の準備ができませんでした",
  internal_error: "途中で問題が起きたので止めました。もう一度お試しください",
};

/** 「エラーが続いたので止めました」の後ろに付ける、原因ごとの案内（最後のエラーの記号から） */
function errorAdvice(code: string | null): string {
  if (!code) return "";
  if (code === "timeout" || code === "network_error") return "ネットにつながっているか確かめてください";
  if (code === "tls_error") return "安全な接続を確かめられませんでした。PC の日付と時刻が合っているか確かめてください";
  if (code === "write_failed") return "ライブラリのデータベースに保存できませんでした";
  if (code === "bad_response" || code === "bad_lyrics_text" || code === "response_too_large") return "LRCLIB の応答を読めませんでした。しばらくしてからやり直してください";
  if (/^http_5\d\d$/.test(code)) return "LRCLIB が混み合っているか止まっています。しばらくしてからやり直してください";
  if (/^http_\d+$/.test(code)) return "LRCLIB が要求を受け付けませんでした。しばらくしてからやり直してください";
  return "";
}

/** 打ち切りの文。too_many_errors は最後のエラーの記号で原因を分ける */
export function lyricsFetchAbortMessage(aborted: string, lastError: string | null): string {
  if (aborted !== "too_many_errors") return lyricsFetchAbortText[aborted] ?? aborted;
  const cause = lastError ? `（最後は「${lyricsFetchErrorText(lastError)}」）` : "";
  const advice = errorAdvice(lastError);
  return `エラーが続いたので止めました${cause}${advice ? "。" + advice : ""}`;
}

/** 1曲ぶんのエラーの記号 → 文 */
export function lyricsFetchErrorText(code: string | null): string {
  if (!code) return "";
  const fixed: Record<string, string> = {
    timeout: "応答がありませんでした",
    network_error: "ネットにつながりませんでした",
    tls_error: "安全な接続を確かめられませんでした",
    bad_response: "応答を読めませんでした",
    bad_lyrics_text: "応答の歌詞を読めませんでした",
    response_too_large: "応答が大きすぎました",
    not_allowed: "送り先が許可されていません",
    network_init_failed: "通信の準備ができませんでした",
  };
  if (fixed[code]) return fixed[code];
  if (lyricsFetchAbortText[code]) return lyricsFetchAbortText[code];
  if (/^http_\d+$/.test(code)) return `サーバーが ${code.slice(5)} を返しました`;
  return code;
}

/** 進み具合の1行（何曲中何曲・取れた・見つからない） */
export function lyricsFetchProgressText(p: LyricsFetchProgress): string {
  // 送る曲を選んでいる途中（曲名がファイル名と同じ曲は、曲のタグを読んで確かめるので時間がかかることがある）
  if (p.preparing) return `準備中 ${p.prepareTotal}曲中 ${p.prepareDone}曲`;
  const got = p.synced + p.plain;
  const parts = [`${p.total}曲中 ${p.done}曲`, `取れた ${got}`, `見つからない ${p.notFound}`];
  if (p.instrumental) parts.push(`歌の無い曲 ${p.instrumental}`);
  if (p.errors) parts.push(`エラー ${p.errors}`);
  return parts.join("・");
}

/** 終わったときの知らせ */
export function lyricsFetchDoneText(p: LyricsFetchProgress): { text: string; detail: string } {
  const got = p.synced + p.plain;
  const head = p.aborted ? "歌詞の取得を止めました" : "歌詞の取得が終わりました";
  const text = `${head}（${p.done}曲中 取れた ${got}曲・見つからない ${p.notFound}曲）`;
  const more: string[] = [];
  if (got) more.push(`時刻つき ${p.synced}・時刻なし ${p.plain}`);
  if (p.instrumental) more.push(`歌の無い曲（instrumental）${p.instrumental}`);
  if (p.tooLarge) more.push(`大きすぎて保存しなかった ${p.tooLarge}`);
  if (p.errors) more.push(`エラー ${p.errors}`);
  if (p.kept) more.push(`取り直せず今の歌詞を残した ${p.kept}`);
  if (p.hasTag) more.push(`曲のタグに歌詞があるので送らなかった ${p.hasTag}`);
  if (p.noMetadata) more.push(`曲名（タグ）かアーティスト名が空で送らなかった ${p.noMetadata}`);
  if (p.skippedKnown) more.push(`前に見つからなかったので聞き直さなかった ${p.skippedKnown}`);
  if (p.changedDuringRun) more.push(`途中でライブラリから外された・手動の歌詞が付いたので送らなかった ${p.changedDuringRun}`);
  if (p.aborted) more.push(lyricsFetchAbortMessage(p.aborted, p.lastError));
  return { text, detail: more.join("・") };
}

/** 1曲だけ取ったときの知らせ */
export function lyricsFetchOneText(r: LyricsFetchOne): { level: "info" | "error"; text: string } {
  switch (r.status) {
    case "synced":
      return { level: "info", text: "歌詞が見つかりました（時刻つき）" };
    case "plain":
      return { level: "info", text: "歌詞が見つかりました（時刻なし）" };
    case "instrumental":
      return { level: "info", text: "LRCLIB では歌の無い曲（instrumental）として登録されています" };
    case "not_found":
      return { level: "info", text: "LRCLIB に、この曲の歌詞は見つかりませんでした" };
    case "too_large":
      return { level: "info", text: "見つかった歌詞が大きすぎる（1MiB を超える）ため、保存しませんでした" };
    case "kept":
      return { level: "info", text: "新しい歌詞は見つからなかったので、今の歌詞を残しました" };
    case "no_metadata":
      return { level: "info", text: "曲のタグに曲名かアーティスト名が無いので探せません（ファイル名は送りません）。曲の情報を編集してください" };
    case "manual":
      return { level: "info", text: "手動の歌詞があるので探しませんでした" };
    case "stopped":
      return { level: "info", text: lyricsFetchAbortText[r.error ?? ""] ?? "止めました" };
    default:
      return { level: "error", text: `歌詞を取れませんでした（${lyricsFetchErrorText(r.error)}）` };
  }
}

// ---- 古い文字コードのタグの読み直し（v3.5.0）。出すのは件数だけ（曲名は出さない） ----

/** 押したときの確認の小窓 */
export const legacyRereadConfirm = {
  title: "古い文字コードのタグを読み直す",
  body:
    "ライブラリの全曲の曲名・アーティスト・アルバムなどを見直し、古い文字コード（Shift_JIS など）で化けたまま残っている名前を、今の決まりで直します。" +
    "直すのはこのアプリのライブラリの表示だけで、曲ファイルには書き込みません。編集画面で手で直した名前は書き換えません。" +
    "途中でやめられます（それまでに直した曲はそのままです）。",
  ok: "読み直す",
};

/** 進み具合の1行 */
export function legacyRereadProgressText(p: LegacyRereadProgress): string {
  return `${p.total}曲中 ${p.done}曲・直した ${p.fixed}曲`;
}

/** 終わったときの知らせ（設定画面の状態の行にも同じ文を出す） */
export function legacyRereadDoneText(p: LegacyRereadProgress): { level: "info" | "error"; text: string; detail: string } {
  const more: string[] = [];
  if (p.skippedManual) more.push(`編集画面で手で直した項目がある ${p.skippedManual}曲は、その項目を変えていません`);
  if (p.changedDuringRun) more.push(`読み直しの途中で名前が変わった・ライブラリから外された ${p.changedDuringRun}曲は、変えていません`);
  if (p.error) {
    more.unshift(errorText[p.error] ?? errorText.other);
    return {
      level: "error",
      text: `古い文字コードのタグの読み直しを、途中で止めました（${p.done}曲を見て、${p.fixed}曲を直しました。直した曲はそのままです）`,
      detail: more.join("・"),
    };
  }
  if (p.cancelled) {
    return { level: "info", text: `古い文字コードのタグの読み直しをやめました（${p.done}曲を見て、${p.fixed}曲を直しました）`, detail: more.join("・") };
  }
  const text = p.fixed
    ? `古い文字コードのタグを読み直しました。${p.fixed}曲の名前を直しました（${p.done}曲を見ました）`
    : `古い文字コードのタグを読み直しました。直せる名前はありませんでした（${p.done}曲を見ました）`;
  return { level: "info", text, detail: more.join("・") };
}

// ---- 着せ替え（v3.2.0） ----

/** 取り込みの警告（Rust 側 skins/manifest.rs の Warning.code）→ 文 */
export const skinWarningText: Record<string, string> = {
  unknown_field: "知らない項目は使いません",
  layout_token_ignored: "レイアウトの寸法と背景の設定は、スキンからは変えられません（使いません）",
  unknown_token_ignored: "知らない変数は使いません",
  min_app_version_newer: "このスキンは、もっと新しい版のアプリ向けです。一部が使われないことがあります",
  extensions_ignored: "あとの版のための項目（自作 CSS・フォント・音など）は、この版では読みません",
  hide_on_lyrics_forced: "立ち絵は歌詞画面では常に隠します",
  tray_playing_ignored: "再生中のトレイのアイコンは、この版では使いません",
};

export const skinWarning = (code: string): string => skinWarningText[code] ?? code;

/** 起動・2つ目の起動・壊れたスキンの知らせ */
export function skinNoticeText(n: SkinNotice): { level: "info" | "error"; text: string; detail: string } {
  switch (n.code) {
    case "broken_fallback":
      return {
        level: "error",
        text: `前に選んでいたスキン「${n.id ?? ""}」を読めなかったので、既定の見た目で起動しました。`,
        detail: n.error ? errorText[n.error] ?? "" : "",
      };
    case "safe_mode":
      return { level: "info", text: "既定の見た目で起動しました（セーフモード）。保存しているスキンには、設定の「着せ替え」から戻せます。", detail: "" };
    case "safe_mode_second":
      return { level: "info", text: "既定の見た目に切り替えました（--safe-mode）。保存しているスキンには、設定の「着せ替え」から戻せます。", detail: "" };
    case "avatar_fallback":
      return {
        level: "error",
        text: "使う立ち絵に選んでいた絵が見つからないか読めなかったので、「スキンの立ち絵」に戻しました。",
        detail: n.error ? errorText[n.error] ?? "" : "",
      };
    case "icon_fallback":
      return {
        level: "error",
        text: `手で入れたアイコンのうち ${n.count ?? 0} 個は、画像が見つからないか読めなかったので外しました（スキンのアイコンか、元のアイコンに戻ります）。`,
        detail: "画像のファイルが消えたか、壊れています。3.14.0 までに書き出した設定のバックアップ（zip）には画像が入らないので、別の PC で書き出したその zip を読み込んだときもこうなります。「設定 → 着せ替え」の「アイコン」の欄で入れ直してください。",
      };
    default:
      return { level: "info", text: n.code, detail: "" };
  }
}

/** スキンの部品の札（一覧・確認画面） */
export function skinPartLabels(p: SkinParts): string[] {
  const out: string[] = [];
  if (p.appearance) out.push("色・文字");
  if (p.icons > 0) out.push(`アイコン ${p.icons}`);
  if (p.application) out.push("アプリのアイコン");
  if (p.character) out.push("立ち絵");
  if (p.animated) out.push("動く画像");
  return out;
}

// ---- タグの編集画面の保存（v3.6.0） ----

/** 保存できたときの知らせ。曲ファイルには書いたが、その間に曲がライブラリから外された（Rust が null を返した）ときは、戻していないことを言う */
export function metadataSavedText(inLibrary: boolean): string {
  return inLibrary
    ? "タグを保存しました"
    : "タグを曲ファイルに保存しました。保存の途中でこの曲がライブラリから外されたので、ライブラリには戻していません。";
}

// ---- 年間まとめ（v3.6.0） ----

/** 数え始めた版（記録が無い・少ないときの知らせに出す） */
export const YEARLY_SINCE_VERSION = "3.6.0";

/** 時刻（ミリ秒）を、この PC の時刻の日付に（「2026年11月14日」） */
export function yearlyDate(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日`;
}

/** 数えた期間（「2025年11月14日〜2026年11月14日」。365 日さかのぼったところから、画面を開いた時点まで） */
export function yearlyPeriodText(t: { since: number; until: number }): string {
  return `${yearlyDate(t.since)}〜${yearlyDate(t.until)}`;
}

/** 記録がまだ無いとき（期間の中に1回も無い）の一覧の文 */
export const yearlyEmptyText = `まだ再生の記録がありません。${YEARLY_SINCE_VERSION} から、再生した回数を数え始めました（それより前の再生は数えていません）。`;

/**
 * 記録が1年に満たないときの知らせ（数え始めたのが期間の始まりより後）。それ以外は null。
 * 記録が無いときは一覧の文（yearlyEmptyText）が同じことを言うので、ここでは出さない
 */
export function yearlyStartNote(t: { since: number; startedAt: number | null; ranked: number }): string | null {
  if (t.ranked === 0 || t.startedAt === null || t.startedAt <= t.since) return null;
  return `${YEARLY_SINCE_VERSION} から数え始めたので、${yearlyDate(t.startedAt)}より前の再生は入っていません。`;
}

// ---------------- 設定のバックアップ（zip）。v3.14.0 で SettingsView.tsx から移した（立ち絵と手で直した印を足した）。v3.15.0 でスキン・アイコンの画像・歌詞を足した ----------------

/** 「読み込む…」を押したとき、ファイルを選ぶ前に出す確認（危険な確認：最初のフォーカスは「キャンセル」） */
export const settingsImportConfirm = {
  title: "設定を読み込む",
  body:
    "テーマ・背景・UI 設定・ショートカットは読み込んだ内容で置き換わります。プレイリストは追加し、お気に入りと手で直したタグの印は足します。" +
    "zip に立ち絵が入っているとき（3.14.0 から書き出した zip）は、この PC の立ち絵を全部消して、zip の立ち絵に置き換えます（元に戻せません。前の版で書き出した zip では、立ち絵は今のままです）。" +
    "3.15.0 から書き出した zip では、スキンと手で入れたアイコンも同じく、この PC のものを全部消して zip のものに置き換え、書き出したときに使っていたスキンに切り替えます（元に戻せません）。" +
    "歌詞は、この PC のライブラリにある同じ場所の曲に入れます。zip に歌詞がある曲は、その曲の歌詞（手で入れた歌詞・ネットから取った歌詞・時刻の補正）が丸ごと zip のものに置き換わり、手で入れた歌詞が消えることもあります（元に戻せません）。" +
    "「歌詞をネットから取る」と「ごみ箱へ移す」ボタンは、読み込んだ内容にかかわらずオフになります（使うときは、この画面でオンにしてください）。",
  ok: "読み込むファイルを選ぶ",
};

/** 設定の欄の説明（対象と、人に渡すときの注意） */
export const settingsBackupHint =
  "対象：テーマ・背景・UI 設定・ショートカット・プレイリスト・お気に入り・ライブラリ設定・出力先・取り込んだスキンと使っているスキン・手で入れたアイコン（画像も）・追加した立ち絵（画像も）・手で直したタグの印・歌詞（1つの zip）。" +
  "再生デバイスの名前と、スキン・アイコン・立ち絵の画像、歌詞がそのまま入るので、人に渡すときは気をつけてください。「歌詞をネットから取る」と「ごみ箱へ移す」ボタンは、読み込むと常にオフになります。隠した項目と設定のタブの並びは入ります。";

/** 書き出し・読み込みのあとの知らせ（出す順） */
export function backupReportTexts(r: BackupReport, kind: "export" | "import"): { level: "info" | "error"; text: string }[] {
  const out: { level: "info" | "error"; text: string }[] = [];
  if (kind === "export") {
    out.push({
      level: "info",
      text:
        `設定を書き出しました（プレイリスト${r.playlists}件・お気に入り${r.favorites}曲・フォルダ${r.folders}件・スキン${r.skins}個・` +
        `手で入れたアイコン${r.icons}個・立ち絵${r.avatars}体・手で直したタグの印${r.tagEdits}曲・歌詞${r.lyrics}曲）`,
    });
    // v3.15.1：スキンのフォルダの中でリンク（ショートカットではなく、シンボリックリンク・ジャンクション）になっているスキンも、ここに数える
    if (r.skinsSkipped > 0) out.push({ level: "error", text: `読めないスキン・リンクになっているスキン・大きすぎるスキン（1つ 25MB まで）${r.skinsSkipped} 個は、zip に入れませんでした。` });
    if (r.iconsSkipped > 0) out.push({ level: "error", text: `画像が見つからないか読めない手のアイコン ${r.iconsSkipped} 個は、zip に入れませんでした。` });
    if (r.avatarsSkipped > 0) out.push({ level: "error", text: `読めない立ち絵 ${r.avatarsSkipped} 体は、zip に入れませんでした。` });
    if (r.lyricsSkipped > 0) out.push({ level: "error", text: `決まりに合わない歌詞（1曲 1MB まで・中身の無い歌詞）が ${r.lyricsSkipped} 曲にあったので、その歌詞は zip に入れませんでした。` });
    // 検査 1 回目 N2：置き場所を読めなかった欄は入れていない（この zip を読み込んでも、その欄は読み込む PC のまま）
    const unread = [r.skinsUnreadable && "スキン", r.iconsUnreadable && "手で入れたアイコン", r.avatarsUnreadable && "立ち絵"].filter(Boolean);
    if (unread.length > 0) {
      out.push({
        level: "error",
        text: `${unread.join("・")}のフォルダを読めなかった（リンクになっている など）ので、${unread.join("・")}は zip に入れませんでした。この zip を読み込んでも、${unread.join("・")}は読み込む PC のままです。`,
      });
    }
    return out;
  }
  // v3.15.0：スキン・アイコンは置き換えたときだけ（0 個でも「置き換え」と出す。立ち絵と同じ）。歌詞は入れた曲があるときだけ（手で直した印と同じ）
  const skins = r.skinsReplaced ? `・スキン${r.skins}個（この PC のスキンと置き換え）` : "";
  const icons = r.iconsReplaced ? `・手で入れたアイコン${r.icons}個（この PC の手のアイコンと置き換え）` : "";
  const avatars = r.avatarsReplaced ? `・立ち絵${r.avatars}体（この PC の立ち絵と置き換え）` : "";
  const marks = r.tagEdits > 0 ? `・手で直したタグの印${r.tagEdits}曲` : "";
  const lyrics = r.lyrics > 0 ? `・歌詞${r.lyrics}曲` : "";
  out.push({ level: "info", text: `設定を読み込みました（プレイリスト${r.playlists}件・フォルダ${r.folders}件${skins}${icons}${avatars}${marks}${lyrics}）` });
  if (r.skinActiveMissing) out.push({ level: "error", text: "zip を書き出したときに使っていたスキンが zip に入っていなかったので、既定の見た目にしました。" });
  if (r.foldersRejected > 0) out.push({ level: "error", text: `ネットワーク上の場所なので、ライブラリのフォルダ ${r.foldersRejected} 件を入れませんでした。` });
  if (r.backgroundRejected) out.push({ level: "error", text: "背景画像は画像として読めなかったので、読み込みませんでした。" });
  const miss = r.playlistTracksMissing + r.favoritesMissing + r.tagEditsMissing + r.lyricsMissing;
  if (miss > 0) {
    const parts = [`プレイリスト ${r.playlistTracksMissing}`, `お気に入り ${r.favoritesMissing}`];
    if (r.tagEditsMissing > 0) parts.push(`手で直したタグの印 ${r.tagEditsMissing}`);
    if (r.lyricsMissing > 0) parts.push(`歌詞 ${r.lyricsMissing}`);
    out.push({
      level: "error",
      text: `この PC のライブラリに見つからない曲が ${miss} 件ありました（${parts.join("・")}）。曲の場所が違う可能性があります。`,
    });
  }
  return out;
}
