<div align="center">
    <img src="./packaging/icon.svg" alt="Audio3ditor icon" width="112" height="112">
    <h1>Audio3ditor</h1>
    <p><strong>macOS 向けの音声編集・音楽制作ソフト (DAW)。Rust 製。</strong></p>
    <p>
        <a href="./docs/guide.md">使い方</a> ·
        <a href="https://github.com/KustomApe/audio3ditor/releases/latest">ダウンロード</a> ·
        <a href="./docs/development.md">開発</a> ·
        <a href="./docs/releasing.md">リリース</a>
    </p>
    <p><a href="./README.en.md">English</a> · 日本語</p>
</div>

## できること

- **マルチトラック編集**: オーディオトラックとインストゥルメント (MIDI) トラックを何本でも。トラックをまとめて畳めるフォルダ (サブミックスのバスを兼ねます)。クリップの移動・トラック間移動・左右トリム・分割・ループ・複製・コピー＆ペースト。グリッドスナップ (小節〜1/32)。
- **音声編集**: WAV / AIFF / MP3 / FLAC / Ogg / M4A (AAC・ALAC) / CAF の読み込み、波形表示、ゲイン、フェードイン/アウト (カーブ選択)、ゲインエンベロープ、重なったクリップの自動クロスフェード、ノーマライズ、リバース。タイムストレッチ・ピッチシフト (リズム向けの WSOLA と和音向けの位相ボコーダー)・テンポへの追従・BPM の検出と小節線への自動合わせ。
- **音楽制作**: ピアノロールでのノート入力 (スケール表示とスケールへの吸着)・複数選択・移動・長さ変更・コピー＆ペースト・ベロシティレーン・クオンタイズ (スウィング)・移調・ヒューマナイズ・ベロシティ調整・レガート。ドラムトラック用のステップシーケンサー。内蔵ポリフォニック シンセ (Sine/Triangle/Saw/Square の 2 オシレーター + ノイズ、デチューン、ADSR、レゾナンス付きローパス / ハイパス / バンドパスとフィルターエンベロープ、LFO、プリセット)。MIDI ファイルの読み込みと書き出し。MIDI キーボードでの演奏と MIDI 録音 (ピッチベンド、モジュレーション、サステインペダルを含む。ピアノロールのレーンで編集できます)。
- **プラグイン**: ドラムキット (ビート) やギター音色をモジュールとして追加。アプリ内のブラウザでダウンロードサイトから一覧・インストール・更新でき (SHA-256 で検証)、インストゥルメントトラックの音源にします。詳しくは [プラグイン](./docs/plugins.md)。
- **ミキシング**: ボリューム・パン・ミュート・ソロ・ピークメーター。トラック・バス・マスターの音量・パンとエフェクトの設定のオートメーション。トラック・バス・マスターにインサートエフェクト (EQ、コンプレッサー、ディレイ、リバーブ、ディストーション、マルチバンドコンプ、ステレオ幅、リミッター、ゲート、コーラス/フランジャー、フィルター、トレモロ/オートパン、8 バンドのパラメトリック EQ)。スペクトラムアナライザー。コンプレッサーのサイドチェイン (キックでベースを沈めるダッキング)。センド/リターンのバス (プリ/ポストフェーダー)。トラックやクリップのバウンス・イン・プレイスとフリーズ。
- **マスタリング**: マスタリング用プリセット (Streaming / Loud / Gentle)、EBU R128 ラウドネスメーター (Momentary・Short-term・Integrated・Peak)、書き出し時の目標 LUFS への正規化。
- **録音**: マイクやオーディオインターフェースから、アーム (R) したオーディオトラックへ。トラックごとの入力チャンネルの選択と、複数トラックの同時録音。カウントイン、パンチイン/アウト、ループ録音のテイク、レイテンシの補正、トラックのエフェクトを通した入力モニタリングと入力レベルメーター。入出力デバイス、サンプルレート、バッファサイズを選べます。
- **トランスポート**: 再生/停止、ループ範囲、マーカー、メトロノーム (音量・音色・アクセント・録音中のみ)、テンポと拍子 (タップテンポ、曲の途中のテンポ・拍子の変更)、プレイヘッド追従。
- **書き出し**: WAV / AIFF / FLAC (16/24-bit、32-bit float、44.1/48/96 kHz)、MP3 (128〜320 kbps)。ミックスダウン、トラックごとのステム、選択したトラックやクリップだけを書き出せます。曲全体またはループ範囲、リバーブのテール付き。ピークまたはラウドネス (LUFS) のノーマライズとディザーも選べます。
- **プロジェクト**: `.a3d` フォルダに保存 (`project.json` と `audio/`)。ジェスチャー単位の取り消し/やり直しと取り消し履歴。未保存の変更の自動保存とクラッシュ後の復元、最近使ったプロジェクト。
- **日本語と英語の画面**: macOS の言語設定に合わせて表示し、表示 ▸ 言語 で切り替えられます。

起動するとデモ曲が開くので、Space キーですぐ再生できます。

## インストール

```sh
brew install --cask KustomApe/tap/audio3ditor
```

Apple silicon の Mac (macOS 13 Ventura 以降) が必要です。[最新リリース](https://github.com/KustomApe/audio3ditor/releases/latest)の DMG / ZIP からも入れられます。

> Developer ID による署名と公証 (notarization) をしていないビルドは、Gatekeeper に「開けません」と止められます。その場合は `xattr -dr com.apple.quarantine /Applications/Audio3ditor.app` を実行してください。リリースワークフローに署名用シークレットを設定すれば署名・公証済みで配布されます ([リリース](./docs/releasing.md))。

## ソースから

```sh
cargo run --release            # 実行
just check                     # fmt・clippy・テスト
just bundle                    # target/bundle/Audio3ditor.app を作成
just package                   # dist/ に ZIP・DMG・update.json
```

構成は [audio4nalyzer](https://github.com/KustomApe/audio4nalyzer) にならい、crates/ に層ごとのクレート、packaging/ に Info.plist・アイコン・Homebrew cask、scripts/ に Nushell スクリプトを置いています。詳しくは [開発](./docs/development.md) を参照してください。

[MIT ライセンス](./LICENSE)
