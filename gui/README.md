# narou.rs かんたん起動 GUI (Tauri / Windows)

`narou_rs.exe` (Lite = AozoraEpub3_Lite 組込み版) と配布ファイル
(`webnovel/*.yaml`、`preset/`) を埋め込んだ、ダブルクリックで使える単体 exe です。
Rust・PATH 設定・AozoraEpub3 のインストールは利用者側では一切不要です。

## 利用者向けの使い方

1. `narou-rs-gui-windows-x64.exe` をダウンロードしてダブルクリックする
2. 初回起動時、本体は `%LOCALAPPDATA%\narou-gui\bin\` へ自動展開され、
   小説ライブラリ (`ドキュメント\narou-novels`) が自動初期化される
3. サーバーが起動し、内蔵 Web UI がアプリウィンドウで開く

ライブラリフォルダはランチャーウィンドウの「フォルダを選ぶ…」から変更できます
(変更するとサーバーは自動的に再起動します)。既存の CLI ライブラリ
(`.narou/` があるフォルダ) を選べばそのまま引き継げます。

- ランチャーを閉じるとサーバーも終了します
- Web UI ウィンドウを閉じてもサーバーは動き続け、「Web UI を開く」から再表示できます
- Web UI 内のダウンロード (EPUB / CSV) は `ダウンロード` フォルダに保存されます
- 外部リンクは既定のブラウザで開きます

### 必要なもの

- Windows 10/11 (x64)
- Microsoft Edge WebView2 ランタイム (Windows 11 標準搭載、
  Windows 10 では導入が必要な場合があります)

### 配布形態についての注意

- 埋め込みの Lite エンジン (AozoraEpub3_Lite) を含むため、この GUI 配布物は
  GPL-3.0 として配布されます (通常の BSD 版 zip とは別の扱いです)。
- 未署名の実行ファイルです。SmartScreen が出た場合は「詳細情報」→「実行」を選んでください。
- Web UI 内蔵の自動アップデートは、同梱アップデータが `narou_rs.exe` を置き換えます。
  次回 GUI 起動時に置き換え済みの exe が尊重されます (埋め込み版で上書きしません)。
- GUI 起動中に同じライブラリで別途 `narou_rs web` を起動するとポート競合の可能性があります。
  どちらか一方を使ってください。

## 仕組み

```
narou_rs_gui.exe (単体)
├─ 起動: 埋め込み資産を %LOCALAPPDATA%\narou-gui\bin\ へ展開
│        (narou_rs.exe / narou_rs_updater.exe / webnovel/ / preset/)
├─ ライブラリ未初期化なら `narou_rs init` を非対話で実行
├─ `narou_rs web --no-browser` を子プロセスとして起動 (CREATE_NO_WINDOW)
│   stdout からワンタイムチケット付き URL を拾う
├─ Web UI を別ウィンドウ (webui) で表示
│   (Web UI は X-Frame-Options: DENY のため iframe 埋め込みは不可。
│    ウィンドウ自体を localhost へナビゲートする)
└─ ランチャー (main) を閉じると子プロセスツリーを終了してアプリ終了
```

展開した exe がセルフアップデート等で外部から差し替えられた場合は、
そちらを尊重して上書きしません (marker ファイルで判定)。
GUI 自体の更新で埋め込み版が新しくなった場合だけ再展開します。

## 開発者向け: ビルド

本リポジトリのルートで先に本体 (Lite) をビルドしてから GUI をビルドします
(GUI の `build.rs` が `target/release/narou_rs.exe` を埋め込みます)。

```powershell
cargo build --release --features lite --bin narou_rs --bin narou_rs_updater
cargo build --release --manifest-path gui/src-tauri/Cargo.toml
```

成果物は `gui/src-tauri/target/release/narou_rs_gui.exe` です。

開発中は `narou_rs.exe` が未ビルドでも `cargo check` だけは通ります
(埋め込みなしでコンパイルし、実行時の探索にフォールバックします)。

### GitHub Actions によるビルド

`.github/workflows/tauri-gui-release.yml` が Windows ランナーでビルドします。

- `feature-tauri-gui` への push: 型検査 → ビルド → スモークテスト (起動・展開・初期化・リスナー確認) →
  exe を Artifact に保存
- `gui-v*` タグの push: GitHub Release を作成し `narou-rs-gui-windows-x64.exe` と
  `SHA256SUMS.txt` を添付

## 構成

```
gui/
├─ src-tauri/
│  ├─ Cargo.toml        (GUI クレート。リポジトリのワークスペースには含まれない)
│  ├─ build.rs          (narou_rs.exe 等の埋め込みコードを生成)
│  ├─ tauri.conf.json
│  ├─ capabilities/
│  └─ src/main.rs       (起動・展開・サーバー管理・ウィンドウ制御)
├─ ui/                   (ランチャー画面。バンドラなしの素の HTML/CSS/JS)
└─ scripts/make_icons.py (アイコン生成)
```
