# THIRD-PARTY NOTICES（第三者の表記）

PL Player の exe に組み込んでいる部品のうち、プラグイン（VST®3）の受け口に使っているものの著作権表記とライセンスの全文です。
ほかの依存ライブラリは、それぞれのライセンスに従います（一覧は `docs\依存の候補.md`）。

VST is a registered trademark of Steinberg Media Technologies GmbH.

---

## 1. VST 3 SDK（pluginterfaces）— MIT License

`vst3` クレート（下の 2）の型と呼び口は、VST 3 SDK の見出しのファイル（pluginterfaces）から作られています。
文は、`vst3` 0.3.0 の元のコミット（coupler-rs/vst3-rs `2d86c810be3e22367f92438800cd96a3e9cd3a37`）が指している
pluginterfaces（coupler-rs/vst3_pluginterfaces `31d6eeba6daaa3e2a8bfbe3e7a90ca0b7fbfbc1c`）の `LICENSE.txt` から写しました。

```
MIT License

Copyright (c) 2025, Steinberg Media Technologies GmbH

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## 2. vst3 0.3.0 — MIT License（MIT OR Apache-2.0 から MIT を選んでいます）

- 作者：Micah Johnston（`Cargo.toml` の authors）
- リポジトリ：https://github.com/coupler-rs/vst3-rs
- 文は `.crate` に入っている `LICENSE-MIT` をそのまま写しました（元の文に著作権の行はありません）

```
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

---

## 3. com-scrape-types 0.1.1 — MIT License（MIT OR Apache-2.0 から MIT を選んでいます）

- 作者：Micah Johnston（`Cargo.toml` の authors）
- リポジトリ：https://github.com/coupler-rs/vst3-rs（`com-scrape-types` フォルダ）
- `.crate` には LICENSE のファイルが入っていません。元のコミット（`33f1859fbdcfa247c1fdd17d565cb5285860e4ce`）のリポジトリの
  `LICENSE-MIT` を写しました（2 と同じ文です。元の文に著作権の行はありません）

```
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```
