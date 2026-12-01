// 立ち絵（v3.9.0）：設定の「立ち絵」の欄に並べる行と、使う立ち絵の値。
// 並びは、頭に「スキンの立ち絵」「出さない」、続けて取り込んだスキンの立ち絵、登録した立ち絵。
// 値の形は Rust の skins::avatars::Choice と同じ（"skin"・"none"・"avatar:<id>"・"skin:<id>"）。正は Rust（形の確かめも Rust がする）。
// ほかに依存しない純粋な関数だけを置く（scripts\skins.test.mts から Node だけで確かめるため）。
import type { AvatarList, ErrorCode } from "../ipc/types";

export const CHOICE_SKIN = "skin";
export const CHOICE_NONE = "none";
export const avatarChoice = (id: string): string => `avatar:${id}`;
export const skinCharacterChoice = (skinId: string): string => `skin:${skinId}`;

/** 名前の長さ（Rust の skins::avatars::NAME_MAX と同じ。文字の決まりは Rust が確かめる） */
export const AVATAR_NAME_MAX = 40;

export type AvatarRowKind = "skin" | "none" | "skinCharacter" | "avatar";

export interface AvatarRow {
  /** 「使う」で送る値 */
  choice: string;
  kind: AvatarRowKind;
  /** 画面に出す名前（「スキンの立ち絵」「出さない」は決まった文） */
  name: string;
  /** 小さな見本（静止画のパス。Rust が確かめた場所だけ）。無ければ null */
  preview: string | null;
  /** v3.15.1：見本の画像の版（取り込んだスキンの立ち絵だけ。URL に付ける）。ほかは null */
  previewRev: string | null;
  /** 補足（どのスキンの絵か・停止中の絵が無い など） */
  note: string;
  /**
   * v3.12.0：カードに付ける小さな印（文字）。取り込んだスキンの立ち絵だけ「スキン」（削除のボタンが無く、スキンを削除すると消える。
   * 登録した立ち絵と見分ける）。ほかは null
   */
  badge: string | null;
  /** 登録した立ち絵の id（名前を変える・削除に使う） */
  avatarId: string | null;
  /** 読めない立ち絵（使えない。消すことだけできる） */
  broken: ErrorCode | null;
}

/** v3.12.0：取り込んだスキンの立ち絵のカードの印 */
export const SKIN_CHARACTER_BADGE = "スキン";

/**
 * 取り込んだスキンの立ち絵のカードの説明（どのスキンの絵か）。v3.12.1 から、どのカードでも同じ文はカードに書かない
 * （消すときはスキンを削除する → 欄の頭の `AVATAR_LEAD`。スキンを替えても選んだまま → 「立ち絵を足す」の説明）
 */
export function skinCharacterNote(skinName: string): string {
  return `スキン「${skinName}」の立ち絵`;
}

/**
 * v3.12.1：「立ち絵」の欄の頭の説明（2文。480px で3行まで。ふつうは2行）。「スキン」の印のカードが何か・消し方だけを書く。
 * 「スキンを替えても、選んだ立ち絵はそのままです。」は「立ち絵を足す」の説明にあるので、ここには書かない（同じ文を画面に2回出さない）
 */
export const AVATAR_LEAD = "「スキン」の印のカードは、取り込んだスキンに入っている立ち絵です。消すときは、上のスキンの一覧からそのスキンを削除してください。";

/**
 * カードの絵の枠に、絵が無いときに出す文字（v3.12.0）。「出さない」と、立ち絵の無いスキンを当てているときの「スキンの立ち絵」は「なし」
 * （出す絵が無いことを同じ見え方で示す）。ほかは空（絵が読めないときも文字を出さない）
 */
export function avatarPreviewText(kind: AvatarRowKind): string {
  return kind === "none" || kind === "skin" ? "なし" : "";
}

/** カードの読み上げの名前（v3.12.0：取り込んだスキンの立ち絵は、スキンそのものと取り違えないよう「スキン『◯◯』の立ち絵」と読む） */
export function avatarCardLabel(row: Pick<AvatarRow, "kind" | "name" | "broken">, active: boolean): string {
  if (row.broken) return "読めない立ち絵";
  const name = row.kind === "skinCharacter" ? `スキン「${row.name}」の立ち絵` : row.name;
  return `${name}${active ? "（使用中）" : "を使う"}`;
}

/**
 * 一覧の行を作る。`skinName` は当てているスキンの名前（既定のスキンなら null）、`skinHasCharacter` はそのスキンに立ち絵があるか。
 * 取り込んだスキンの立ち絵は、当てているスキンのものも並べる（「skin:<id>」を選ぶと、スキンを替えてもその絵のまま）
 */
export function avatarRows(list: AvatarList | null, skinName: string | null, skinHasCharacter: boolean): AvatarRow[] {
  const rows: AvatarRow[] = [
    {
      choice: CHOICE_SKIN,
      kind: "skin",
      name: "スキンの立ち絵",
      preview: null,
      previewRev: null,
      note: skinHasCharacter ? `いまは「${skinName ?? "既定のスキン"}」の立ち絵` : "当てているスキンに立ち絵があれば出します（いまは無し）",
      badge: null,
      avatarId: null,
      broken: null,
    },
    { choice: CHOICE_NONE, kind: "none", name: "出さない", preview: null, previewRev: null, note: "立ち絵を出しません", badge: null, avatarId: null, broken: null },
  ];
  for (const s of list?.skins ?? []) {
    rows.push({
      choice: skinCharacterChoice(s.skinId),
      kind: "skinCharacter",
      name: s.name,
      preview: s.preview,
      previewRev: s.rev ?? null,
      note: skinCharacterNote(s.name),
      badge: SKIN_CHARACTER_BADGE,
      avatarId: null,
      broken: null,
    });
  }
  for (const a of list?.avatars ?? []) {
    rows.push({
      choice: avatarChoice(a.id),
      kind: "avatar",
      name: a.broken ? "（読めない立ち絵）" : a.name,
      preview: a.broken ? null : a.preview,
      previewRev: null,
      note: a.broken ? "" : a.hasStopped ? "登録した立ち絵" : "登録した立ち絵（停止中も同じ絵）",
      badge: null,
      avatarId: a.id,
      broken: a.broken,
    });
  }
  return rows;
}

/** 「＋ 立ち絵を追加…」を押せるか（30 体まで。読めない立ち絵も数える） */
export function canCreateAvatar(list: AvatarList | null): boolean {
  if (!list) return false;
  return list.avatars.length < list.max;
}

/** 選んだ立ち絵がスキンを替えても残ること（「立ち絵を足す」の説明の終わり。画面に1回だけ出す） */
export const AVATAR_KEEPS_ON_SKIN_CHANGE = "スキンを替えても、選んだ立ち絵はそのままです。";

/**
 * 「立ち絵を足す」の説明（v3.13.1 で関数にした）。追加できるときは追加のしかた、30 体いっぱいのときはその知らせ。
 * どちらのときも、終わりに `AVATAR_KEEPS_ON_SKIN_CHANGE` を付ける（3.13.0 までは、いっぱいのときにこの文が消えていた。
 * 選んだ立ち絵の扱いは追加できるかどうかに関係しないため）
 */
export function avatarAddHint(list: AvatarList | null): string {
  const head =
    canCreateAvatar(list) || !list
      ? "画像を選ぶだけで追加できます（zip は要りません）。追加しただけでは出しません（一覧のカードか「使う」で出します）。"
      : `登録できるのは ${list.max} 体までです。使わない立ち絵を削除してから追加してください。`;
  return head + AVATAR_KEEPS_ON_SKIN_CHANGE;
}

/**
 * v3.13.1：カードの名前と説明に使える行の数。カードの高さ（絵の枠 96px ＋ 内側と縁の 116px）に、ボタンの行と一緒に収まる数。
 * 名前は2行まで、名前と説明を合わせて3行まで（名前が2行なら説明は1行、名前が1行なら説明は2行）。入らない分は「…」で切り、
 * カードに指を乗せる（キーボードで移る）と吹き出しで全部を出す（`avatarCardTip`）。
 * 決まった文の説明（「当てているスキンに立ち絵があれば出します（いまは無し）」など）は、名前が1行なら2行に収まるので切れない
 * （格子の幅が 250px 以上のとき。名前が2行のカードでは説明は1行になり、入らなければ切れる。吹き出しで全部を出す）。
 * 116px に収まるのも格子の幅が 244px 以上のとき（それより狭いと「使用中」「変更」「削除」のボタンが2段になる。170px 未満の右の列では
 * ボタンの間と内側を詰めて1段に収める。base.css）。設定画面の格子は、いちばん狭くても約 314px（詳細の表示の曲一覧の側 360px から
 * 設定の左右の内側 36px とスクロールバー 10px を引いた幅）なので、ふだんはどちらにも当たらない。どれも既定の文字の大きさでの値
 */
export const AVATAR_NAME_LINES = 2;
export const AVATAR_TEXT_LINES = 3;

/** 名前が `nameLines` 行のとき、説明に使える行の数（1 か 2） */
export function avatarNoteLines(nameLines: number): number {
  const n = Math.min(Math.max(1, Math.round(nameLines) || 1), AVATAR_NAME_LINES);
  return AVATAR_TEXT_LINES - n;
}

/**
 * v3.13.1：カードの吹き出しの文。名前が切れていれば名前の全部、説明だけが切れていれば説明の全部（説明に入っているスキンの名前を読むため）。
 * どちらも切れていなければ null（吹き出しを出さない。見えている文と同じ文を重ねて出さない）。読めない立ち絵は出さない
 */
export function avatarCardTip(row: Pick<AvatarRow, "name" | "note" | "broken">, nameCut: boolean, noteCut: boolean): string | null {
  if (row.broken) return null;
  if (nameCut) return row.name;
  if (noteCut && row.note) return row.note;
  return null;
}

/** 名前の入力の手前の確かめ（前後の空白を外して 1〜40 文字。文字の決まりは Rust が確かめて、断るときは理由を返す） */
export function avatarNameReady(name: string): boolean {
  const n = [...name.trim()].length;
  return n >= 1 && n <= AVATAR_NAME_MAX;
}

/**
 * 「追加」「保存」を押せる名前か（v3.9.0）。空のままでもよい（追加では再生中の絵のファイル名から作った名前、
 * 変更では今の名前を Rust が使う）。入れたなら 1〜40 文字
 */
export function avatarNameOk(name: string): boolean {
  return name.trim() === "" || avatarNameReady(name);
}

/**
 * カードを押したときに、その立ち絵へ切り替えるか（v3.9.0）。カードの中のボタン（使う・変更・削除）から来たクリックは
 * ボタン自身が処理するので切り替えない（二重に走らせない）。読めない立ち絵・使っている立ち絵では何もしない
 */
export function cardClickSwitches(row: Pick<AvatarRow, "broken">, active: boolean, fromButton: boolean): boolean {
  return !fromButton && !row.broken && !active;
}

/** キーボードで選ぶ（Enter・Space）。カード自身にフォーカスがあるときだけ（中のボタンでの Enter・Space はボタンが処理する） */
export function cardKeySwitches(key: string, row: Pick<AvatarRow, "broken">, active: boolean, fromCardItself: boolean): boolean {
  return (key === "Enter" || key === " ") && fromCardItself && !row.broken && !active;
}
