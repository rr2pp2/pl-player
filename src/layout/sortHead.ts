// v3.8.0：曲一覧の見出しの並べ替えの印（矢印）を、どの見出しに出すか。
// ほかに依存しない純粋な関数だけを置く（scripts\ui-density.test.mts から Node だけで確かめるため）。
//
// 並べ替えの鍵の見出しが無くなることがある。3.7.0 までは、並びはその順のままなのに、どこにも矢印が出なかった。
// - アーティスト（v3.8.0）：コンパクト表示から通常の表示に戻ったとき・コンパクト表示でアーティストの列を切ったとき
// - アルバム・ジャンル・時間（v3.13.1）：設定の「曲一覧の列」で切ったとき。アルバム・ジャンルは、曲一覧の側が狭いときにも自動で隠れる
// そのときは並びを変えず（勝手に並べ替えを戻さない）、タイトルの見出し（通常の表示では「タイトル / アーティスト」。いつも出ている）に
// 矢印を出し、吹き出しと読み上げで「◯◯で並べ替え中」と伝える。押したときの動きは今までどおり（タイトルの並べ替え）。
// 年間まとめ（fixedOrder。並びの決まっている一覧）は、今までどおりどこにも矢印を出さない。

export interface SortStateLike {
  by: string | null;
  desc: boolean;
}

/** 見出しが無いときに代わりに矢印を出す見出し（並べ替えの鍵 → 代わりの見出しの鍵）。どれもタイトル（いつも出ている見出し） */
export const SORT_STAND_IN: Readonly<Record<string, string>> = { artist: "title", album: "title", genre: "title", duration: "title" };

/** 代わりに矢印を出すことがある見出しの鍵（TrackTable は、この見出しだけをいつも吹き出しで包む） */
export const SORT_STAND_IN_HEADS: readonly string[] = [...new Set(Object.values(SORT_STAND_IN))];

/** 吹き出しで伝える、並べ替えの鍵の名前（見出しの文字と同じ） */
export const SORT_KEY_LABEL: Readonly<Record<string, string>> = { artist: "アーティスト", album: "アルバム", genre: "ジャンル", duration: "時間" };

/** 今の曲一覧に出ている見出し（TrackTable の cols。タイトルはいつも出ている） */
export interface SortHeads {
  /** アーティストの見出し（コンパクト表示で、アーティストの列を出しているとき） */
  artistColumn: boolean;
  /** v3.13.1：アルバム・ジャンル・時間の見出し。書いていなければ出ているとみなす（3.13.0 までの呼び方と同じ結果） */
  albumColumn?: boolean;
  genreColumn?: boolean;
  durationColumn?: boolean;
}

export interface SortHead {
  /** 矢印を出す見出しの鍵（押したときの並べ替えの鍵）。どこにも出さないときは null */
  at: string | null;
  /** 逆順か（↓）。at が null のときは false */
  desc: boolean;
  /** 代わりの見出しに出しているときの、吹き出しと読み上げの文。そうでなければ null */
  hint: string | null;
}

/** 代わりの見出しに出すときの文。鍵を書かなければアーティスト（v3.8.0 と同じ文） */
export function sortStandInHint(desc: boolean, by = "artist"): string {
  return `${SORT_KEY_LABEL[by] ?? SORT_KEY_LABEL.artist}で並べ替え中${desc ? "（逆順）" : ""}。押すとタイトルで並べ替えます。`;
}

/** その鍵の見出しが、今の曲一覧に出ているか */
function headShown(by: string, o: SortHeads): boolean {
  switch (by) {
    case "artist":
      return o.artistColumn;
    case "album":
      return o.albumColumn !== false;
    case "genre":
      return o.genreColumn !== false;
    case "duration":
      return o.durationColumn !== false;
    default:
      return true;
  }
}

/**
 * 並べ替えの状態と、今の見出しの形から、矢印を出す見出しを決める。
 * 見出しがあるか：アーティストは TrackTable の cols.artist（コンパクト表示で列を出しているとき）、アルバム・ジャンル・時間は cols.album・cols.genre・cols.duration
 */
export function sortHead(s: SortStateLike | null | undefined, o: SortHeads & { fixedOrder?: boolean }): SortHead {
  if (o.fixedOrder || !s || typeof s.by !== "string" || s.by === "") return { at: null, desc: false, hint: null };
  const desc = s.desc === true;
  const standIn = Object.prototype.hasOwnProperty.call(SORT_STAND_IN, s.by) ? SORT_STAND_IN[s.by] : undefined;
  if (standIn && !headShown(s.by, o)) return { at: standIn, desc, hint: sortStandInHint(desc, s.by) };
  return { at: s.by, desc, hint: null };
}
