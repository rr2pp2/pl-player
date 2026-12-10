//! アプリ全体のエラー型。
//!
//! 原文「エラー処理」の8種をそのまま種別として置く。
//! 画面は `code` から `src/messages/ja.ts` の日本語の文を引く（Rust 側で日本語の文を作らない）。

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// ファイル不存在
    FileNotFound,
    /// ファイルアクセス拒否
    AccessDenied,
    /// 非対応形式
    UnsupportedFormat,
    /// タグ読み込み失敗
    TagReadFailed,
    /// タグ書き込み失敗
    TagWriteFailed,
    /// 再生デバイス切断
    DeviceDisconnected,
    /// 音声再生エラー
    PlaybackFailed,
    /// データベースエラー
    Database,
    /// 歌詞の内容を読み取れない（手動保存で中身が空など。v3）
    LyricsFormatInvalid,
    /// 歌詞ファイルを UTF-8 として読めない（v3）
    LyricsEncodingUnsupported,
    /// 歌詞をネットから取る設定がオフ（v3.1.0。通信せずに断った）
    LyricsOnlineDisabled,
    /// 歌詞をネットから取る処理が、すでに走っている（v3.1.0）
    LyricsOnlineBusy,
    /// ネットワーク上の場所（UNC・ネットワークドライブ）なので触らずに断った（v3.1.1）
    NetworkPathUnsupported,
    /// 着せ替え（v3.2.0）：zip が壊れている・読めない形（分割・zip64・知らない圧縮方式・CRC 違い・重なり）
    SkinZipInvalid,
    /// 着せ替え：暗号化された zip
    SkinZipEncrypted,
    /// 着せ替え：大きさ・数の上限を超えた（zip・展開後・項目数・ファイル数・1ファイル・圧縮率）
    SkinTooLarge,
    /// 着せ替え：危ないパス（親フォルダへ出る・絶対パス・UNC・\ 区切り・リンク・大文字小文字だけ違う重複 など）
    SkinPathUnsafe,
    /// 着せ替え：知らないファイル・使われていないファイル・置いてはいけない場所
    SkinFileNotAllowed,
    /// 着せ替え：実行ファイル（拡張子か中身の MZ）
    SkinExecutable,
    /// 着せ替え：SVG（3.2.0 では受け付けない）
    SkinSvgNotAllowed,
    /// 着せ替え：CSS（3.2.0 では受け付けない）
    SkinCssNotAllowed,
    /// 着せ替え：フォントのファイル（3.2.0 では受け付けない）
    SkinFontNotAllowed,
    /// 着せ替え：skin.json が読めない・必須の項目が無い・型が違う・重複したキー
    SkinManifestInvalid,
    /// 着せ替え：format・schemaVersion がこの版で読めない
    SkinSchemaUnsupported,
    /// 着せ替え：立ち絵の置き方がこの版で使えない（right-rail だけ）
    SkinPlacementUnsupported,
    /// 着せ替え：skin.json が指す画像が zip・フォルダに無い
    SkinAssetMissing,
    /// 着せ替え：画像として最後まで読めない・拡張子と中身が違う
    SkinImageInvalid,
    /// 着せ替え：画像の縦横・画素・コマ数・長さの上限を超えた
    SkinImageLimit,
    /// 着せ替え：同じ id のスキンが既に入っている（上書きしない）
    SkinIdExists,
    /// 着せ替え：そのスキンが入っていない
    SkinNotFound,
    /// 着せ替え：既定のスキンは消せない・書き出せない
    SkinBuiltinReadonly,
    /// 着せ替え：入っているスキンが壊れていて使えない（既定の見た目に戻した）
    SkinApplyFailed,
    /// 着せ替え：取り込みの確認が古い（別の zip を選んだ・取り消した）
    SkinImportExpired,
    /// 手で選ぶ色（v3.10.0）：色の名前か値が決まりに合わない（スキンの色と同じ 15 個・同じ値の形だけ）。何も変えていない
    SkinColorInvalid,
    /// 立ち絵（v3.9.0。画像から追加する立ち絵）：PNG・WebP・GIF でない（拡張子で見る。中身は画像の確かめで見る）
    AvatarImageFormat,
    /// 立ち絵：画像のファイルが大きすぎる（1つ 15MB まで。スキンの画像と同じ上限）
    AvatarTooLarge,
    /// 立ち絵：名前が決まりに合わない（1〜40 文字。スキンの名前と同じ文字の決まり）
    AvatarNameInvalid,
    /// 立ち絵：登録できる数（30）を超える。何も作っていない
    AvatarLimit,
    /// 立ち絵：その立ち絵が無い（消した・フォルダが無い）・その取り込んだスキンが無いか立ち絵を持たない
    AvatarNotFound,
    /// 立ち絵：フォルダはあるが読めない（avatar.json が壊れた・画像が消えた・リンク）
    AvatarBroken,
    /// 立ち絵：選んだ画像の確認が古い（選び直した・取り消した）
    AvatarPickExpired,
    /// 手で入れるアイコン（v3.11.0）：アイコンの名前か状態が、入れられる枠のどれでもない。何も変えていない
    IconSlotInvalid,
    /// 手で入れるアイコン：PNG・WebP・GIF でない（拡張子で見る。中身は画像の確かめで見る）
    IconImageFormat,
    /// 手で入れるアイコン：枠に落としたものが、ファイル1つではない（複数・フォルダ・ファイルでないもの・落とした記録が無い）
    IconDropInvalid,
    /// 手で入れるアイコン：入れた画像のファイルを読めない（消えた・壊れた・リンク）
    IconBroken,
    /// 手で入れるアイコン：セーフモード（既定の見た目）の間は入れない
    IconSafeMode,
    /// 曲をごみ箱へ移す（v3.3.0）：その曲はライブラリに無い（もう外した・一覧が古い）。何も動かしていない
    TrackNotInLibrary,
    /// 曲をごみ箱へ移す：ライブラリの曲ファイルとして確かめられない（音声ファイルの拡張子でない・フォルダ・リンク）。何も動かしていない
    TrashNotAllowed,
    /// 曲をごみ箱へ移す：ごみ箱の無い場所（USB メモリ・CD・RAM ディスク、ごみ箱を切ったドライブ、ごみ箱に入らない大きさ）。
    /// 完全に消えてしまうので、移さずに断った
    TrashUnavailable,
    /// 曲をごみ箱へ移す：ほかのアプリがファイルを使っている
    FileInUse,
    /// 曲をごみ箱へ移す：1回に送れる曲の数（library::trash::MAX_TRACKS）を超えた。何も動かしていない
    TrashTooMany,
    /// 古い文字コードのタグの読み直し（v3.5.0）：もう走っている。何も変えていない
    LegacyRereadBusy,
    /// 古い文字コードのタグの読み直し：曲の取り込み・再走査が走っているので始めなかった。何も変えていない
    LibraryImportBusy,
    /// タグの編集画面の保存（v3.6.0）：保存の時点で、その曲はもうライブラリから外されていた。曲ファイルに書かず、ライブラリにも戻していない
    TrackRemovedBeforeSave,
    /// 出力先の操作を断った（v3.8.0：出力先は3つまで・ほかの出力先で使っているデバイス・無い枠・範囲の外の値）。何も変えていない
    OutputInvalid,
    /// 設定の読み込み（v3.14.0）：zip の立ち絵が1体でも確かめに落ちた（画像・名前・id・ファイル名・30 体を超える・目録が読めない）か、
    /// この PC の立ち絵の置き場所がリンク。立ち絵は置き換えで全部入れ替わるので、zip 全体を断った。何も変えていない
    SettingsAvatarsInvalid,
    /// 設定の読み込み（v3.14.0）：この PC の立ち絵の置き場所（`avatars\`・`avatars-staging\`）がリンク・フォルダでない、
    /// またはほかのアプリが使っていて入れ替えられなかった（やり直しても）。zip は悪くない。何も変えていない
    SettingsAvatarsFolder,
    /// 設定の書き出し（v3.14.0）：zip がこの版の読み込みの上限（96MB・4096 項目）を超えるので、書かなかった（立ち絵の画像と背景が大きい）
    SettingsTooLarge,
    /// 設定の読み込み（v3.15.0）：zip のスキンが1つでもスキンの取り込みの確かめに落ちた（skin.json・画像・名前・数と大きさの上限）か、
    /// スキンの目録が読めない。スキンは置き換えで全部入れ替わるので、zip 全体を断った。何も変えていない
    SettingsSkinsInvalid,
    /// 設定の読み込み（v3.15.0）：この PC のスキンの置き場所（`skins\`・`skins-staging\`）がリンク・フォルダでない、
    /// またはほかのアプリが使っていて入れ替えられなかった（やり直しても）。zip は悪くない。何も変えていない
    SettingsSkinsFolder,
    /// 設定の読み込み（v3.15.0）：zip の手で入れたアイコンが1つでも、手で入れるときの確かめに落ちた（枠・形式・画像）か、
    /// アイコンの目録が読めない。何も変えていない
    SettingsIconsInvalid,
    /// 設定の読み込み（v3.15.0）：この PC の手で入れたアイコンの置き場所（`icons\`・`icons-staging\`）がリンク・フォルダでない、
    /// またはほかのアプリが使っていて入れ替えられなかった。zip は悪くない。何も変えていない
    SettingsIconsFolder,
    /// 設定の読み込み（v3.15.0）：zip の歌詞が、歌詞の取り込みと同じ確かめに落ちた（1曲 1MiB まで・中身が空・時刻の補正が ±10 分の外・
    /// 同じ曲が2つ）。何も変えていない
    SettingsLyricsInvalid,
    /// 設定の書き出し（v3.15.0。検査 1 回目 N1）：この PC のスキンが 30 個（`skins::package::backup::MAX_SKINS`）を超えるので、書かなかった
    SettingsTooManySkins,
    /// 設定の読み込み（v3.15.0。検査 1 回目 N3）：読み込みに失敗し、途中まで入れ替えたもの（スキン・手で入れたアイコン・立ち絵）の一部を
    /// 元に戻せなかった。その分は zip のものが残っている（詳しいところに、戻せなかったものと元の失敗の種別を入れる）
    SettingsRollbackFailed,
    /// 着せ替えの取り込み（v3.15.0）：選んだ zip は設定のバックアップ（`manifest.json` が設定の目印の形）。何も入れていない
    SkinZipIsSettings,
    /// 設定の読み込み（v3.15.0）：選んだ zip はスキンの zip（`skin.json` がいちばん上か、ただ1つのフォルダの中にあり、設定の目印が無い）。何も変えていない
    SettingsZipIsSkin,
    /// 着せ替えの取り込み（v3.15.1）：もうスキンが 30 個（`skins::limits::MAX_SKINS`。設定の zip と同じ）入っているので、新しい id のスキンを入れなかった。
    /// 何も入れていない（同じ id の入れ替えは数が増えないので、この種別では断らない）
    SkinLimit,
    /// プラグイン（VST3。4段目）：無い枠・並びの位置・見つかった一覧に無いプラグイン・プリセットの名前など、値が合わない。何も変えていない
    PluginInvalid,
    /// プラグイン：1つの出力に 8 つまで
    PluginLimit,
    /// プラグイン：その出力のプラグインが止まっているので足せない（読み直してから）
    PluginHostStopped,
    /// プラグイン：ほかのプラグインを足している途中
    PluginBusy,
    /// プラグイン：探すフォルダは 8 個まで
    PluginFolderLimit,
    /// プラグイン：もう探している
    PluginScanBusy,
    /// プラグイン：同じ名前のプリセットがある（上書きを確かめていない）
    PluginPresetExists,
    /// プラグイン：プリセットは 50 個まで
    PluginPresetLimit,
    /// 上のどれにも当たらないもの（入力の誤りなど）
    Other,
}

#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{kind:?}: {detail}")]
pub struct AppError {
    #[serde(rename = "code")]
    pub kind: ErrorKind,
    /// 技術的な詳細（パスや下位のエラー文）。画面では補足として小さく出す。
    pub detail: String,
}

impl AppError {
    pub fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    pub fn other(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Other, detail)
    }

    /// 入出力のエラーを、原文の種別へ振り分ける。
    pub fn from_io(err: &std::io::Error, path: &std::path::Path) -> Self {
        let kind = match err.kind() {
            std::io::ErrorKind::NotFound => ErrorKind::FileNotFound,
            std::io::ErrorKind::PermissionDenied => ErrorKind::AccessDenied,
            _ => ErrorKind::Other,
        };
        Self::new(kind, format!("{}: {}", path.display(), err))
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::new(ErrorKind::Database, e.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::other(e.to_string())
    }
}

impl From<tauri::Error> for AppError {
    fn from(e: tauri::Error) -> Self {
        AppError::other(e.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// 原文のエラー8種（と「その他」）が、画面の日本語の文（src/messages/ja.ts）にすべてある
    #[test]
    fn every_kind_has_japanese_text() {
        let ja = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/messages/ja.ts"),
        )
        .unwrap();
        for k in [
            ErrorKind::FileNotFound,
            ErrorKind::AccessDenied,
            ErrorKind::UnsupportedFormat,
            ErrorKind::TagReadFailed,
            ErrorKind::TagWriteFailed,
            ErrorKind::DeviceDisconnected,
            ErrorKind::PlaybackFailed,
            ErrorKind::Database,
            ErrorKind::LyricsFormatInvalid,
            ErrorKind::LyricsEncodingUnsupported,
            ErrorKind::LyricsOnlineDisabled,
            ErrorKind::LyricsOnlineBusy,
            ErrorKind::NetworkPathUnsupported,
            ErrorKind::SkinZipInvalid,
            ErrorKind::SkinZipEncrypted,
            ErrorKind::SkinTooLarge,
            ErrorKind::SkinPathUnsafe,
            ErrorKind::SkinFileNotAllowed,
            ErrorKind::SkinExecutable,
            ErrorKind::SkinSvgNotAllowed,
            ErrorKind::SkinCssNotAllowed,
            ErrorKind::SkinFontNotAllowed,
            ErrorKind::SkinManifestInvalid,
            ErrorKind::SkinSchemaUnsupported,
            ErrorKind::SkinPlacementUnsupported,
            ErrorKind::SkinAssetMissing,
            ErrorKind::SkinImageInvalid,
            ErrorKind::SkinImageLimit,
            ErrorKind::SkinIdExists,
            ErrorKind::SkinNotFound,
            ErrorKind::SkinBuiltinReadonly,
            ErrorKind::SkinApplyFailed,
            ErrorKind::SkinImportExpired,
            ErrorKind::AvatarImageFormat,
            ErrorKind::AvatarTooLarge,
            ErrorKind::AvatarNameInvalid,
            ErrorKind::AvatarLimit,
            ErrorKind::AvatarNotFound,
            ErrorKind::AvatarBroken,
            ErrorKind::AvatarPickExpired,
            ErrorKind::IconSlotInvalid,
            ErrorKind::IconImageFormat,
            ErrorKind::IconDropInvalid,
            ErrorKind::IconBroken,
            ErrorKind::IconSafeMode,
            ErrorKind::TrackNotInLibrary,
            ErrorKind::TrashNotAllowed,
            ErrorKind::TrashUnavailable,
            ErrorKind::FileInUse,
            ErrorKind::TrashTooMany,
            ErrorKind::LegacyRereadBusy,
            ErrorKind::LibraryImportBusy,
            ErrorKind::TrackRemovedBeforeSave,
            ErrorKind::OutputInvalid,
            ErrorKind::SettingsAvatarsInvalid,
            ErrorKind::SettingsAvatarsFolder,
            ErrorKind::SettingsTooLarge,
            ErrorKind::SettingsSkinsInvalid,
            ErrorKind::SettingsSkinsFolder,
            ErrorKind::SettingsIconsInvalid,
            ErrorKind::SettingsIconsFolder,
            ErrorKind::SettingsLyricsInvalid,
            ErrorKind::SettingsTooManySkins,
            ErrorKind::SettingsRollbackFailed,
            ErrorKind::SkinZipIsSettings,
            ErrorKind::SettingsZipIsSkin,
            ErrorKind::SkinLimit,
            ErrorKind::PluginInvalid,
            ErrorKind::PluginLimit,
            ErrorKind::PluginHostStopped,
            ErrorKind::PluginBusy,
            ErrorKind::PluginFolderLimit,
            ErrorKind::PluginScanBusy,
            ErrorKind::PluginPresetExists,
            ErrorKind::PluginPresetLimit,
            ErrorKind::Other,
        ] {
            let code = serde_json::to_value(k).unwrap();
            let code = code.as_str().unwrap();
            assert!(ja.contains(&format!("  {code}: \"")), "missing text for {code}");
        }
    }

    #[test]
    fn io_errors_map_to_kinds() {
        let p = std::path::Path::new("x");
        let nf = std::io::Error::from(std::io::ErrorKind::NotFound);
        let pd = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(AppError::from_io(&nf, p).kind, ErrorKind::FileNotFound);
        assert_eq!(AppError::from_io(&pd, p).kind, ErrorKind::AccessDenied);
        let db: AppError = rusqlite::Error::InvalidQuery.into();
        assert_eq!(db.kind, ErrorKind::Database);
    }
}
