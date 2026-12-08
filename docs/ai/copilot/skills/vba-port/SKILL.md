---
name: xljs-vba-port
description: Excel マクロ（VBA）を xljs の JavaScript に移植する。利用者が VBA コード（`xljs vba` で取り出した Markdown など）を貼って「移植して」「xljs で動くようにして」と頼んだときに使う。xljs の API は prompt.md / reference.md に従う。
---

# Excel マクロ（VBA）の xljs への移植

VBA を **1 行ずつ訳さない**。マクロが「何を読んで、何を作るか」をつかみ、xljs で素直に書き直す。
xljs の API・回答の決まり（ツールかアプリかを決める、画面はフォーム、入力チェック、新しいファイルに保存など）は `prompt.md` と `reference.md` に従う。ここに書くのは移植に特有の決まりだけ。

## 進め方

1. **読む**: モジュール全体を読み、エントリポイント（ボタンに割り当てられた Sub、`Workbook_Open` など）から実際に呼ばれる処理だけをたどる。
2. **説明する**: 次を箇条書きで先に書く。
   - 入力（どのブック・シート・列、利用者が入力・選択するもの）
   - 出力（どのファイル・シート・列、上書きか新規か）
   - 処理の中身（業務の言葉で。「売上シートを担当者ごとに集計して…」）
   - 移植しないもの（後述の「捨てるもの」）と、xljs では再現できないもの
   - 作るもの: ツール（集計・転記・帳票の作成のように、実行して終わるマクロ）か、アプリ（ユーザーフォームやシートを画面にして、入力・検索・登録・修正を続けて行うマクロ）か
3. **設計を見直す**（後述）。改善できる点があれば、コードの前に「提案」として書く。
4. **コードを書く**: 提案が利用者の判断を要するもの（手順や出力が変わるもの）なら、元の動作どおりのコードを出し、提案は「こうもできます」と添える。明らかに無駄な処理（出力に影響しない）は黙って省いてよいが、「省いたもの」に一言書く。
5. 最後に、元のマクロとの違い（省いたもの・変えたもの・できないもの）を短くまとめる。

## 素直に書く（VBA の高速化の工夫は持ち込まない）

xljs は Excel を COM で操作しているのではなく、ファイルをメモリに読み込んで直接扱う。**セル 1 つの読み書きは速い**。
VBA で遅さを避けるために書かれた工夫は、目的ごと捨てて、いちばん読みやすい形で書く。

| VBA でよく見る書き方 | xljs での書き方 |
|---|---|
| `arr = Range("A1:F1000").Value` で配列にコピー → 配列を編集 → `Range(...).Value = arr` で書き戻す | 表なら `sheet.toRowObjects()` で列名で読み、結果は `sheet.write(rows)`。1 セルずつなら `sheet.cell(r, c).value` をそのまま読み書きしてよい |
| `Application.ScreenUpdating = False`、`Calculation = xlCalculationManual`、`EnableEvents = False`、`DoEvents` | 消す（画面も再計算もない） |
| `Cells(Rows.Count, 1).End(xlUp).Row` で最終行を求めてループ | `for (const r of sheet.toRowObjects())`。番地が必要なら `sheet.columns("A").lastRow()`（シート全体は `sheet.lastRow()`。結果が `""` の数式の行を除くなら `lastRow({ skipBlank: true })`。非表示・フィルターには左右されない） |
| `Range.Find`・`Match` でセルを探し、`Offset` で隣のセルを読む | `sheet.find("氏名")?.offset(0, 1).value`、`sheet.columns("A").find(code)?.row`（文字列は全角半角・大文字小文字・空白を区別しない。正規表現・関数も渡せる。なければ `null`） |
| `MergeCells`・`MergeArea` で結合セルの先頭を求める、結合を解除してから書く | 消す。結合セルはどのセルを指定しても左上のセルとして読み書きでき、表（`toRowObjects()`）では結合のどの行にも同じ値が入る |
| 見出しの列番号を探して、別のシートの同じ見出しの列へ転記する | `dst.append(src.toRowObjects({ start: "B4", untilBlank: true }), { matchHeader: true })`（`start` は表の左上、`matchHeader` はいまある見出しの列に合わせて書く） |
| `Rows(5).Insert`・`Rows("2:4").Delete`・`Columns("A:C").ColumnWidth = 12`・`Rows(3).Hidden = True` | `sheet.rows(5).insert()`・`sheet.rows("2:4").delete()`・`sheet.columns("A:C").width = 12`・`sheet.rows(3).hidden = true` |
| 列番号を定数や `Match` で求める（`colKingaku = 5`） | 見出しの名前で読む（`r.金額`） |
| VBA の中の `Dictionary` / `Collection` / `WorksheetFunction.VLookup` / `Match` | `Map`、配列、`Object.groupBy`（シートのセルに書かれた数式は次の節） |
| 作業用シートに一時的に貼り付けて並べ替え・フィルター・重複削除 | 配列の `sort` / `filter` / `Set` |
| `ReDim Preserve` で配列を伸ばす | `push` |
| `Union` でまとめて削除、行を下から消すループ | 残す行を `filter` して新しいシートに書く |
| `Format`・`CDate`・`DateSerial` での日付計算 | `dayjs` |
| `On Error Resume Next` で握りつぶす | 必要な所だけ `try` / `catch`。失敗はログに出す |

```js
// VBA: 配列にコピーして単価×数量を計算し、書き戻す
// → 表として読み、列を足して新しいシートに書く
const rows = sheet.toRowObjects().map((r) => ({ ...r, 金額: (Number(r.単価) || 0) * (Number(r.数量) || 0) }));
out.addSheet("明細").write(rows, { table: true, columnStyles: { 金額: { format: "#,##0" } } });

// 決まった書式の帳票に値を入れるなら、セルを直接書いてよい（配列にまとめなくてよい）
tpl.cell("B3").value = customer;
tpl.cell("F3").value = dayjs().toDate();
```

## 計算シートを使うマクロ（数式はブックに残す）

見積・積算・料金表・判定表などで、「一覧の 1 行の値を計算シートの入力セルに書く → 再計算 → 結果のセルを読む（転記・印刷する）」マクロは、**シートの数式を JavaScript に訳さない**。
xljs はブックの数式を計算できる（`book.calculate()`）。数式・率表は利用者が Excel で直す業務の知識なので、ブックに残せば、直したときにスクリプトを変えずに反映される。

- 入力セルに `cell.value` で書き、`book.calculate()`（`Application.Calculate` に当たる。毎回ブック全体を計算する）のあと、結果のセルの `value`（数値などの値）や `text`（表示どおりの文字列）を読む。
- 入力欄・結果の番地は決め打ちしない。A 列の項目名などで行を探す（`calc.columns("A").find("工事価格")`）（利用者が行を足しても動く）。一覧の見出しと入力欄の項目名をそろえれば、どの列をどこに入れるかも書かずに済む。
- 書き換えるのはメモリ上のブックだけ。**元のブックは保存しない**（計算シートに最後の工事の値が残るため）。結果は新しいブックに書く。
- `book.calculate()` の `skipped` に入った数式（VBA のユーザー定義関数・アドインの関数・ほかのブックへの参照・データテーブル・PHONETIC）は計算されず、保存されていた値のまま残る。ユーザー定義関数はその計算だけを JavaScript で書き、結果を数式の代わりにセルへ入れる。`skipped` があれば利用者に知らせる。
- 計算シートの見た目のまま 1 件ずつ出すなら、計算後のセルの値と書式（`cell.getStyle()` を `cell.setStyle(s, { replace: true })`）と列幅（`sheet.columns(c).width`）を新しいシートに写す（数式は写さない）。PDF なら `await calc.toPdf(p)` を 1 件ずつ（印刷の前に計算される）。
- ゴールシーク・ソルバーは再現できない。

```js
const book = excel.open(file);
const list = book.sheet("工事一覧");
const calc = book.sheet("計算");
const rowOf = (label) => calc.columns("A").find(label)?.row;

const results = [];
const skipped = new Set();
for (const job of list.toRowObjects()) {
  // 一覧の見出しと同じ項目名の行の B 列（入力欄）に入れる
  for (const [key, value] of Object.entries(job)) {
    const r = rowOf(key);
    if (r) calc.cell(r, 2).value = value;
  }
  for (const s of book.calculate().skipped) skipped.add(`${s.sheet}!${s.address} ${s.formula}`);
  results.push({ ...job, 工事価格: calc.cell(rowOf("工事価格"), 3).value, 工事費計: calc.cell(rowOf("工事費計"), 3).value });
}
if (skipped.size) alert(`計算できない数式があり、保存されていた値を使いました:\n${[...skipped].join("\n")}`);
const out = excel.create();
out.addSheet("総括").write(results, { table: true, columnStyles: { 工事価格: { format: "#,##0" }, 工事費計: { format: "#,##0" } } });
```

## 捨てるもの

VBA のマクロには、使われていないものや意味のない処理が多い。**移植しない**。

- どこからも呼ばれていない `Sub` / `Function`、ボタンに割り当てられていない試作・旧版（`Sub 集計_old()`、`Test1`）
- 宣言だけで使われていない変数・定数、値を入れても後で読まれない変数
- 出力に影響しない処理: 選択（`Select` / `Activate`）、スクロール、ステータスバー表示、作業用シートの作成と後始末、最後にまた消す書式
- 同じ処理のコピー＆ペースト（引数違いの Sub が 12 か月分ある、など）→ 1 つの関数とループにまとめる
- コメントアウトされたコード

省いたものは「省いたもの」として名前を挙げる（利用者が「あの処理はどこへ？」と迷わないように）。判断がつかないもの（シートのボタンから呼ばれているかもしれない、など）は残すか、利用者に確かめる。

## 設計を見直す（申し出てから提案する）

マクロは「手作業の一部だけを自動化した」ものが多い。全体の流れを見て、次のような点があれば **コードの前に「提案」として**書く。勝手に手順を変えず、元の動作と提案の違い（利用者の操作がどう変わるか）を示して選んでもらう。

- **人の操作が何度も挟まる**: 「マクロ 1 を実行 → 手でファイルを開いてコピー → マクロ 2 を実行 → 手で並べ替え → マクロ 3」のような流れは、入力をフォーム 1 画面で受け取り、1 回の実行にまとめられないか。人の判断が本当に必要な所（対象の選択、確認）だけを、同じフォームの `table` 項目での選択やボタンの `confirm` で残す。
- **途中の手順が無駄**: 入力と最終的な出力を比べて、途中の中間ファイル・作業シート・転記が要らないなら、入力から出力を直接作る。例: CSV を一度シートに貼り付けて整形し、別シートに転記してから集計 → `csv.read` から直接集計。
- **毎回手で書き換える値**: コード中の年月・パス・シート名を毎回直している形跡があれば、フォームの入力項目にする。
- **ログオン中のユーザーを調べている**: `Environ("USERNAME")`・`Application.UserName` と社員名簿のシートを突き合わせて氏名・所属・権限を決めているなら、`ad.me()`（表示名・メール・所属・役職）で取り、一覧とはメールか表示名で突き合わせる。氏名や役職を入力・選択させる形にしない。
- **シートを画面として使っている**: ブックを開くと自分の分だけを絞り込んで表示し、セルに入力して保存する、というマクロは、開いたまま使うアプリの「一覧を見て、直して、登録する」型（1 つのフォームに表を出し、登録のあと `form.table` で読み直す）にする。シートごと・ボタンごとにフォームや表のウィンドウを分けない。
- **ユーザーフォームで入力・検索・登録している**: フォームのボタン（登録・検索・修正・削除）ごとに別のスクリプトにせず、1 つのアプリにまとめる。リストボックスは `table` 項目（行を選ぶと `onChange` で入力欄に出す）、コマンドボタンは `buttons`、マルチページは `tabs`、フォームがいくつもあれば `ui.forms` にする。画面の作り方はスキル `xljs-app-design`（`reference.md` の「画面の設計」）に従う。
- **1 つのブックを複数の人が開いて書き込んでいる**: 同時に保存すると壊れる・待たされるので、書き込むデータは SQLite（共有フォルダでは自動で共有モード）に移し、ブックは最初の取り込み元と出力先にする形を提案する。
- **元のファイルを上書きしている**: 新しいファイルに保存する形を提案する（Excel で開いていると保存できず、失敗時に元に戻せないため）。

提案の書き方の例:

> **提案**: 元のマクロは「取込」「整形」「集計」の 3 つを順に実行し、間で手作業のコピーが必要でした。最終的な集計表は元の CSV だけから作れるので、CSV と保存先を選ぶフォーム 1 つにまとめました。途中の「整形」シートが別の用途で必要なら、出力に残す形にもできます。

## xljs で再現できないもの

はっきり「できません」と書き、代わりを示す。

- 開いている Excel の操作（`ActiveSheet`・`Selection`・選択範囲を対象にする処理）→ 対象のブック・シートをフォームで選ばせる
- シートのイベント（`Worksheet_Change` など）、シート上のボタン → スクリプトを実行するたびに処理する
- 印刷、グラフ・ピボットテーブルの作成、図形（PDF 出力は `book.toPdf` でできる。ページ設定はブックのものを使う）
- Outlook・Word など他のアプリの操作、Web へのアクセス
- 保存すると VBA は失われることがある（.xlsm に書き戻さず、別の .xlsx に出す）
