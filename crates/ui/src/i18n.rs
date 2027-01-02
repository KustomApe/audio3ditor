//! The words on screen, in English or Japanese.
//!
//! The English text is the key: [`tr`] gives it in the language on screen, and [`trf!`] fills in
//! its `{name}` holes after. A language without a translation shows the English.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Ja,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::Ja];

    /// Its name, in itself.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Ja => "日本語",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Ja => "ja",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.code() == code)
    }

    /// The language of the system's settings, if the app has it, else English.
    pub fn system() -> Lang {
        let ja = sys_locale::get_locales().find_map(|l| {
            let l = l.to_ascii_lowercase();
            if l.starts_with("ja") {
                Some(true)
            } else if l.starts_with("en") {
                Some(false)
            } else {
                None
            }
        });
        if ja == Some(true) { Lang::Ja } else { Lang::En }
    }
}

static LANG: AtomicU8 = AtomicU8::new(0);

/// The language on screen.
pub fn lang() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::Ja,
        _ => Lang::En,
    }
}

pub fn set_lang(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

/// `en` in the language on screen.
pub fn tr(en: &'static str) -> &'static str {
    translate(en)
}

/// `en` in the language on screen, for text that isn't written out where it's shown, such as the
/// options of a list.
pub fn translate(en: &str) -> &str {
    translate_to(lang(), en)
}

fn translate_to(lang: Lang, en: &str) -> &str {
    match lang {
        Lang::En => en,
        Lang::Ja => japanese(en).unwrap_or(en),
    }
}

fn japanese(en: &str) -> Option<&'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE
        .get_or_init(|| JA.iter().copied().collect())
        .get(en)
        .copied()
}

/// `template` with each `{name}` replaced by the value given for it; `{{` and `}}` are braces.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        let end = match tail.find('}') {
            Some(end) if tail.starts_with('{') => end,
            _ => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
                continue;
            }
        };
        let name = &tail[1..end];
        match values.iter().find(|(n, _)| *n == name) {
            Some((_, v)) => out.push_str(&v.to_string()),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `format!` for the words on screen: the template in the language on screen, its `{name}`
/// holes filled from `name = value` pairs.
macro_rules! trf {
    ($template:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::tr($template),
            &[$((stringify!($name), &($value) as &dyn ::std::fmt::Display)),*],
        )
    };
}

/// The Japanese for each English text on screen.
const JA: &[(&str, &str)] = &[
    ("Lane", "レーン"),
    (
        "{count} takes recorded: the last plays; drag across a take lane to use another there",
        "{count} テイクを録音しました。最後のテイクが鳴ります。テイクレーンをドラッグすると、その範囲を別のテイクに切り替えられます",
    ),
    ("Flatten", "確定"),
    (
        "Keep the track's clips as they are and remove the take lanes",
        "トラックのクリップをそのまま残し、テイクレーンを取り除きます",
    ),
    ("New Folder", "新規フォルダ"),
    ("Move to New Folder", "新しいフォルダに入れる"),
    ("Move to Folder", "フォルダに入れる"),
    ("Remove from Folder", "フォルダから出す"),
    ("Ungroup Folder", "フォルダを解除"),
    (
        "Keep the tracks where they are and remove the folder",
        "トラックはそのままにフォルダだけを取り除きます",
    ),
    ("Show the folder's tracks", "フォルダのトラックを表示"),
    ("Hide the folder's tracks", "フォルダのトラックを隠す"),
    ("Rhythmic (drums, voice)", "リズム向け (ドラム・声)"),
    ("Tonal (chords, pads)", "和音向け (コード・パッド)"),
    (
        "How the clip is stretched and shifted in pitch",
        "クリップの伸縮とピッチ変更の方式",
    ),
    ("Detect Tempo", "テンポを検出"),
    (
        "Find the tempo the clip was played at from its beats, follow the song's tempo from it and put its first beat on the nearest bar line",
        "クリップの拍から演奏時のテンポを見つけ、それを元に曲のテンポに追従させ、最初の拍をいちばん近い小節線に合わせます",
    ),
    ("Set Song Tempo", "曲のテンポにする"),
    (
        "Give the song the tempo found in the clip, and put its first beat on the nearest bar line",
        "クリップで見つけたテンポを曲のテンポにし、最初の拍をいちばん近い小節線に合わせます",
    ),
    ("Found {bpm} BPM", "{bpm} BPM を検出しました"),
    (
        "No steady beat found in the clip",
        "クリップに一定の拍が見つかりませんでした",
    ),
    ("Pitch Bend", "ピッチベンド"),
    ("Modulation", "モジュレーション"),
    ("Sustain Pedal", "サステインペダル"),
    (
        "What the lane under the notes shows",
        "ノートの下のレーンに表示するもの",
    ),
    ("Input channels", "入力チャンネル"),
    ("{channels} (stereo)", "{channels} (ステレオ)"),
    (
        "Recording {count} tracks from {device_name} · {sample_rate} Hz",
        "{device_name} から {count} トラックを録音中 · {sample_rate} Hz",
    ),
    ("Recorded onto {count} tracks", "{count} トラックに録音しました"),
    (
        "Gain envelope · click to add a point",
        "ゲインエンベロープ · クリックでポイントを追加",
    ),
    ("Unroll Loop", "ループを個別のクリップに展開"),
    (
        "Turn each time the clip repeats into a clip of its own",
        "クリップが繰り返すたびの部分を、それぞれ別のクリップにします",
    ),
    ("No scale", "スケールなし"),
    ("The key's root", "キーの主音"),
    (
        "The clip's scale: notes outside it are shaded",
        "クリップのスケール: スケール外の音の行を暗く表示します",
    ),
    ("Snap to scale", "スケールに吸着"),
    (
        "Notes entered, moved or transposed land on notes of the scale; ↑↓ and ±1 move by a step of it",
        "入力・移動・移調したノートをスケールの音に合わせます。↑↓ と ±1 はスケールの 1 音ずつ動かします",
    ),
    ("Major", "メジャー"),
    ("Natural minor", "ナチュラルマイナー"),
    ("Harmonic minor", "ハーモニックマイナー"),
    ("Melodic minor", "メロディックマイナー"),
    ("Dorian", "ドリアン"),
    ("Phrygian", "フリジアン"),
    ("Lydian", "リディアン"),
    ("Mixolydian", "ミクソリディアン"),
    ("Major pentatonic", "メジャーペンタトニック"),
    ("Minor pentatonic", "マイナーペンタトニック"),
    ("Blues", "ブルース"),
    ("Undo History", "取り消し履歴"),
    (
        "Click a step to undo or redo up to it",
        "クリックするとその操作まで取り消し / やり直しします",
    ),
    ("Opened", "開いた時点"),
    ("Add Track", "トラックを追加"),
    ("Reorder Tracks", "トラックを並べ替え"),
    ("Add Clips", "クリップを追加"),
    ("Delete Clips", "クリップを削除"),
    ("Edit Notes", "ノートを編集"),
    ("Edit Clips", "クリップを編集"),
    ("Freeze or Unfreeze", "フリーズ / 解除"),
    ("Change Instrument", "音源を変更"),
    ("Change Effects", "エフェクトを変更"),
    ("Edit Automation", "オートメーションを編集"),
    ("Change Volume, Pan or Sends", "音量・パン・センドを変更"),
    ("Change Track", "トラックの設定を変更"),
    ("Change Buses", "バスを変更"),
    ("Change Master", "マスターを変更"),
    ("Change Tempo", "テンポを変更"),
    ("Change Time Signature", "拍子を変更"),
    ("Edit Markers", "マーカーを編集"),
    ("Change Loop", "ループを変更"),
    ("Change Metronome", "メトロノームを変更"),
    ("Rename Project", "プロジェクト名を変更"),
    ("Spectrum Analyzer", "スペクトラムアナライザー"),
    ("Master", "マスター"),
    ("Clear {name} Automation", "{name} のオートメーションを消去"),
    ("Hide Lane", "レーンを隠す"),
    ("Automation", "オートメーション"),
    ("Click to add a point", "クリックでポイントを追加"),
    ("not automated", "オートメーションなし"),
    (
        "Hide this lane; its points stay",
        "このレーンを隠します (ポイントは残ります)",
    ),
    (
        "Couldn't find the plugins folder",
        "プラグインフォルダが見つかりません",
    ),
    ("the download stopped", "ダウンロードが止まりました"),
    (
        "Installed {name} {version}",
        "{name} {version} をインストールしました",
    ),
    ("Catalogue", "カタログ"),
    ("Refresh", "更新"),
    (
        "Enter the address of your download site's index.json to see the plugins it offers.",
        "ダウンロードサイトの index.json のアドレスを入力すると、提供されているプラグインが表示されます。",
    ),
    ("Loading the catalogue…", "カタログを読み込み中…"),
    (
        "Couldn't load the catalogue: {e}",
        "カタログを読み込めませんでした: {e}",
    ),
    (
        "The catalogue lists no plugins.",
        "カタログにプラグインがありません。",
    ),
    ("Update All ({len})", "すべて更新 ({len})"),
    ("by {author}", "作者: {author}"),
    ("Install", "インストール"),
    ("Update to {version}", "{version} に更新"),
    ("{installed} installed", "{installed} をインストール済み"),
    ("✓ Installed", "✓ インストール済み"),
    ("Audio Settings", "オーディオ設定"),
    ("Output", "出力"),
    ("Input", "入力"),
    ("Sample rate", "サンプルレート"),
    ("Device default", "デバイスの既定"),
    ("Buffer size", "バッファサイズ"),
    ("{b} samples", "{b} サンプル"),
    (
        "Smaller buffers respond sooner but need more of the CPU; raise it if playback crackles",
        "小さいほど反応が速くなりますが CPU 負荷が上がります。再生中にノイズが出るときは大きくしてください",
    ),
    ("MIDI input", "MIDI 入力"),
    ("All inputs", "すべての入力"),
    (
        "The keyboard plays the armed instrument track, or the selected one",
        "鍵盤は録音待機中のインストゥルメントトラック (なければ選択中のトラック) を鳴らします",
    ),
    ("Recording offset", "録音オフセット"),
    (" · {b} samples ({ms} ms)", " · {b} サンプル ({ms} ms)"),
    (
        "Playing through {device_name} at {sample_rate} Hz{latency}",
        "{device_name} で再生中 ({sample_rate} Hz{latency})",
    ),
    ("No MIDI input connected", "MIDI 入力が接続されていません"),
    ("MIDI from {listening}", "MIDI 入力: {listening}"),
    ("Refresh Devices", "デバイスを再検出"),
    ("System default", "システムの既定"),
    ("{name} · Instrument", "{name} · インストゥルメント"),
    (
        "Double-click the track's lane to create a MIDI clip, then select it to edit its notes.",
        "トラックのレーンをダブルクリックして MIDI クリップを作り、選択するとノートを編集できます。",
    ),
    (
        "Select a clip to edit it. Double-click an instrument lane to create a MIDI clip.",
        "クリップを選択すると編集できます。インストゥルメントのレーンをダブルクリックすると MIDI クリップを作れます。",
    ),
    ("Presets", "プリセット"),
    (
        "Adds a copy this many cents sharp; 0 turns it off",
        "このセント数だけ高いコピーを重ねます (0 でオフ)",
    ),
    (
        "0% plays only oscillator 1, 100% only oscillator 2",
        "0% でオシレーター 1 だけ、100% でオシレーター 2 だけを鳴らします",
    ),
    ("Octave", "オクターブ"),
    ("{v} oct", "{v} oct"),
    (
        "How far the filter envelope moves the cutoff, in octaves; 0 turns it off",
        "フィルターエンベロープがカットオフを動かす幅 (オクターブ)。0 でオフ",
    ),
    ("To", "対象"),
    (
        "0 turns the LFO off. Each note starts it from the beginning.",
        "0 で LFO はオフ。ノートごとに最初から始まります。",
    ),
    ("Loaded the {name} preset", "プリセット {name} を読み込みました"),
    ("Load Preset…", "プリセットを読み込む…"),
    ("Load synth preset", "シンセのプリセットを読み込む"),
    ("Synth preset", "シンセのプリセット"),
    (
        "Couldn't load the preset: {e}",
        "プリセットを読み込めませんでした: {e}",
    ),
    ("Save Preset…", "プリセットを保存…"),
    ("Save synth preset", "シンセのプリセットを保存"),
    ("Saved the {name} preset", "プリセット {name} を保存しました"),
    (
        "Couldn't save the preset: {e}",
        "プリセットを保存できませんでした: {e}",
    ),
    ("Name", "名前"),
    ("Gain", "ゲイン"),
    ("Fade in", "フェードイン"),
    ("Fade out", "フェードアウト"),
    ("Curve", "カーブ"),
    (
        "The shape of the fades, and of the crossfades where the clip overlaps another",
        "フェードと、ほかのクリップと重なる部分のクロスフェードの形",
    ),
    (
        "Starts at beat {start} · {duration} s long · {offset} s into the source",
        "{start} 拍目から · 長さ {duration} 秒 · 素材の {offset} 秒から",
    ),
    ("Normalize", "ノーマライズ"),
    ("Reverse", "リバース"),
    ("Split at Playhead", "プレイヘッドで分割"),
    ("Delete", "削除"),
    ("Stretch", "ストレッチ"),
    (
        "How much longer the clip plays, at the same pitch · or ⌥-drag its right edge in the timeline",
        "音の高さを変えずに何倍の長さで鳴らすか · タイムラインでクリップの右端を ⌥ ドラッグしても変えられます",
    ),
    ("Follow tempo", "テンポに追従"),
    (
        "Stretch the clip to the song's tempo, from the tempo its source was played at",
        "素材の元のテンポから曲のテンポに合わせてクリップを伸縮します",
    ),
    ("The tempo the source was played at", "素材の元のテンポ"),
    ("Pitch", "ピッチ"),
    (
        "Semitones, without changing the speed",
        "半音 (速さは変わりません)",
    ),
    ("Cents", "セント"),
    ("Reset", "リセット"),
    ("Steps", "ステップ"),
    (
        "Show this drum clip as a grid of pads by steps",
        "このドラムクリップをステップのパッドのグリッドで表示します",
    ),
    ("Length", "長さ"),
    (" beats", " 拍"),
    ("New notes", "新しいノート"),
    ("Velocity", "ベロシティ"),
    ("The selected notes' velocity", "選択中のノートのベロシティ"),
    ("New notes' velocity", "新しいノートのベロシティ"),
    ("Quantize", "クオンタイズ"),
    (
        "Snap the selected notes (or every note) to the grid, with the swing set next to it",
        "選択中のノート (なければすべてのノート) を、横で設定したスウィングでグリッドに合わせます",
    ),
    ("Swing ", "スウィング "),
    (
        "How Quantize splits each pair of grid steps: 50% is straight, 67% a triplet feel",
        "クオンタイズでグリッド 2 つ分をどう分けるか: 50% でイーブン、67% で 3 連符のノリ",
    ),
    ("Transpose", "移調"),
    ("Tools", "ツール"),
    (
        "Applies to the selected notes, or to every note when none is selected",
        "選択中のノート (なければすべてのノート) に適用します",
    ),
    ("Humanize", "ヒューマナイズ"),
    (
        "Moves notes and changes their velocity a little, at random",
        "ノートの位置とベロシティをランダムに少しずらします",
    ),
    ("vel ±", "ベロシティ ±"),
    ("Set Velocity", "ベロシティを設定"),
    (
        "Every note at this velocity",
        "すべてのノートをこのベロシティにします",
    ),
    ("Scale Velocity", "ベロシティを倍率で調整"),
    ("Multiplies every velocity", "すべてのベロシティに掛けます"),
    ("Velocity Ramp", "ベロシティを徐々に変化"),
    (
        "From the first velocity at the earliest note to the second at the latest",
        "最初のノートを 1 つ目の値に、最後のノートを 2 つ目の値にして間をなめらかにつなぎます",
    ),
    ("Legato", "レガート"),
    (
        "Each note lasts until the next one starts",
        "各ノートを次のノートの頭まで伸ばします",
    ),
    ("Fixed Length", "長さをそろえる"),
    (
        "Every note as long as the New notes length",
        "すべてのノートを「新しいノート」の長さにします",
    ),
    ("1 bar", "1 小節"),
    ("2 bars", "2 小節"),
    (
        "{label} · {hz} Hz{gain} · Q {q}\nScroll to change the Q",
        "{label} · {hz} Hz{gain} · Q {q}\nスクロールで Q を変更",
    ),
    (
        "Drag a point to move it, scroll over it for Q, double-click to add a band",
        "ポイントをドラッグで移動、ポイント上でスクロールして Q を変更、ダブルクリックでバンドを追加",
    ),
    ("Remove the band", "バンドを削除"),
    ("＋ Band", "＋ バンド"),
    ("Mixdown", "ミックスダウン"),
    ("Stems (one file per track)", "ステム (トラックごとのファイル)"),
    ("Track: {name}", "トラック: {name}"),
    ("Clip: {name}", "クリップ: {name}"),
    ("An export is already running", "書き出し中です"),
    ("Export", "書き出し"),
    ("There is nothing to export", "書き出すものがありません"),
    (
        "No audible track has clips",
        "鳴っているトラックにクリップがありません",
    ),
    ("Export Stems To", "ステムの書き出し先"),
    (
        "Exported {display} · {integrated} LUFS · peak {peak_db} dB",
        "{display} を書き出しました · {integrated} LUFS · ピーク {peak_db} dB",
    ),
    (" · gain {gain_db} dB", " · ゲイン {gain_db} dB"),
    (
        " · held back by the peak ceiling; add a Limiter to the master to go louder",
        " · Peak ceiling で頭打ちになりました。もっと大きくするにはマスターに Limiter を挿してください",
    ),
    (
        "Exported {len} stems to {display}",
        "{len} 本のステムを {display} に書き出しました",
    ),
    ("Export failed: {e}", "書き出しに失敗しました: {e}"),
    ("File type", "ファイル形式"),
    ("Bitrate", "ビットレート"),
    (
        "Higher bitrates sound closer to the mix and make larger files; 320 kbps is the most MP3 allows",
        "高いほど元のミックスに近い音になり、ファイルは大きくなります。MP3 の上限は 320 kbps です",
    ),
    ("Format", "フォーマット"),
    ("Dither", "ディザ"),
    (
        "Adds faint noise before rounding to 16 or 24 bits, so quiet fades don't turn into distortion",
        "16/24-bit に丸める前にごく小さなノイズを加え、静かなフェードがひずまないようにします",
    ),
    ("Peak", "ピーク"),
    ("Loudness", "ラウドネス"),
    (
        "Stems are normalised by peak, so their balance stays the same",
        "ステムはピークでノーマライズするので、バランスは変わりません",
    ),
    (
        "Peak scales the export so its loudest sample hits a level. Loudness measures it (EBU R128) and brings it to a LUFS target. Stems share one gain, so their balance stays the same.",
        "ピークはいちばん大きいサンプルを指定したレベルに合わせます。ラウドネスは EBU R128 で測って目標の LUFS に合わせます。ステムはすべて同じゲインなので、バランスは変わりません。",
    ),
    ("Target", "目標"),
    ("Peak ceiling", "ピークの上限"),
    (
        "Loudness normalisation never lifts the peak above this",
        "ラウドネスで合わせるとき、ピークをこれより上げません",
    ),
    ("Range", "範囲"),
    ("The clip", "クリップ"),
    ("Whole song", "曲全体"),
    ("Loop region", "ループ範囲"),
    ("Tail", "余韻"),
    (
        "Everything you hear, through the master bus.",
        "聞こえている音すべてを、マスターバスを通して書き出します。",
    ),
    (
        "1 file into a folder, one per audible track, all starting at zero. Master effects and volume are left out.",
        "1 つのファイルをフォルダに書き出します (鳴っているトラックごとに 1 つ、すべて 0 から始まります)。マスターのエフェクトと音量はかかりません。",
    ),
    (
        "{stems} files into a folder, one per audible track, all starting at zero. Master effects and volume are left out.",
        "{stems} 個のファイルをフォルダに書き出します (鳴っているトラックごとに 1 つ、すべて 0 から始まります)。マスターのエフェクトと音量はかかりません。",
    ),
    (
        "The track as it sounds soloed, through the master bus.",
        "トラックをソロにしたときの音を、マスターバスを通して書き出します。",
    ),
    (
        "Only this clip, through its track and the master bus.",
        "このクリップだけを、トラックとマスターバスを通して書き出します。",
    ),
    ("Choose Folder…", "フォルダを選択…"),
    ("Export…", "書き出す…"),
    ("Export failed", "書き出しに失敗しました"),
    ("Exporting", "書き出し中"),
    ("Off", "オフ"),
    ("Bar", "小節"),
    (
        "Output: {device_name} · {sample_rate} Hz",
        "出力: {device_name} · {sample_rate} Hz",
    ),
    ("Audio output unavailable: {e}", "オーディオ出力を使えません: {e}"),
    ("No audio output device", "オーディオ出力デバイスがありません"),
    ("Recording MIDI onto {name}", "{name} に MIDI を録音中"),
    (
        "Recording from {device_name} · {sample_rate} Hz",
        "{device_name} から録音中 · {sample_rate} Hz",
    ),
    (
        "The input runs at {input} Hz and the output at {output} Hz, so it can't be monitored",
        "入力が {input} Hz、出力が {output} Hz で異なるため、モニターできません",
    ),
    (
        "Couldn't open the audio input: {e}",
        "オーディオ入力を開けませんでした: {e}",
    ),
    ("Nothing was played", "何も演奏されませんでした"),
    ("Recorded 1 note", "1 個のノートを録音しました"),
    ("Recorded {n} notes", "{n} 個のノートを録音しました"),
    ("Nothing was recorded", "何も録音されませんでした"),
    ("Recording added", "録音を追加しました"),
    (
        "Bounced the track in place",
        "トラックをバウンス・イン・プレイスしました",
    ),
    (
        "The track has no clips to bounce",
        "バウンスするクリップがありません",
    ),
    ("Couldn't bounce: {e}", "バウンスできませんでした: {e}"),
    (
        "Bounced {len} in place",
        "{len} をバウンス・イン・プレイスしました",
    ),
    ("the clips", "クリップ"),
    ("clips on {n} tracks", "{n} トラックのクリップ"),
    ("Unfrozen", "フリーズを解除しました"),
    (
        "Frozen: unfreeze the track to edit it",
        "フリーズしました。編集するにはフリーズを解除してください",
    ),
    (
        "The track has no clips to freeze",
        "フリーズするクリップがありません",
    ),
    ("Couldn't freeze: {e}", "フリーズできませんでした: {e}"),
    (
        "Put the playhead over a clip to split it",
        "分割するにはプレイヘッドをクリップの上に置いてください",
    ),
    ("Insert", "挿入"),
    (
        "Moves everything from the start of the playhead's bar later, on every track",
        "プレイヘッドのある小節の頭から後ろを、すべてのトラックで後ろへずらします",
    ),
    (
        "Inserted {n} bar(s) at bar {bar}",
        "{bar} 小節目に {n} 小節を挿入しました",
    ),
    ("bar(s) at the playhead", "小節をプレイヘッドに"),
    ("Delete Loop Range", "ループ範囲を削除"),
    (
        "Removes the loop range from every track and closes the gap",
        "ループ範囲をすべてのトラックから取り除き、後ろを詰めます",
    ),
    ("Deleted beats {start}–{end}", "{start}–{end} 拍を削除しました"),
    (
        "Tempo {bpm} BPM from {count} taps",
        "{count} 回のタップからテンポ {bpm} BPM",
    ),
    (
        "Tap again to set the tempo",
        "もう一度タップするとテンポを設定します",
    ),
    ("Copied {name}", "{name} をコピーしました"),
    ("Copied {len} clips", "{len} 個のクリップをコピーしました"),
    ("Copied a note", "ノートを 1 個コピーしました"),
    ("Copied {n} notes", "{n} 個のノートをコピーしました"),
    (
        "Open an Audio3ditor project (.a3d folder)",
        "Audio3ditor のプロジェクト (.a3d フォルダ) を開く",
    ),
    ("Opened {display}", "{display} を開きました"),
    (
        "Opened {display} · missing plugin samples: {join}",
        "{display} を開きました · 見つからないプラグインのサンプル: {join}",
    ),
    ("Couldn't open: {e}", "開けませんでした: {e}"),
    ("Save project", "プロジェクトを保存"),
    ("Saved {display}", "{display} を保存しました"),
    ("Couldn't save: {e}", "保存できませんでした: {e}"),
    ("Import audio", "オーディオを読み込む"),
    ("Audio", "オーディオ"),
    ("Import MIDI", "MIDI を読み込む"),
    ("MIDI", "MIDI"),
    ("Export MIDI", "MIDI を書き出す"),
    (
        "Exported {notes} notes to {display}",
        "{notes} 個のノートを {display} に書き出しました",
    ),
    ("Couldn't export MIDI: {e}", "MIDI を書き出せませんでした: {e}"),
    (
        "Save or discard your changes before opening another project",
        "ほかのプロジェクトを開く前に、変更を保存するか破棄してください",
    ),
    ("Imported {display}", "{display} を読み込みました"),
    ("Couldn't import MIDI: {e}", "MIDI を読み込めませんでした: {e}"),
    ("Imported {name}", "{name} を読み込みました"),
    (
        "Couldn't import {name}: {e}",
        "{name} を読み込めませんでした: {e}",
    ),
    ("File", "ファイル"),
    ("New Project", "新規プロジェクト"),
    ("New Demo Song", "新規デモソング"),
    ("Open…", "開く…"),
    ("Open Recent", "最近使った項目を開く"),
    ("{display} is missing", "{display} が見つかりません"),
    ("Clear Menu", "メニューを消去"),
    ("Save", "保存"),
    ("Save As…", "別名で保存…"),
    ("Audio Settings…", "オーディオ設定…"),
    ("Import Audio…", "オーディオを読み込む…"),
    ("Import MIDI…", "MIDI を読み込む…"),
    ("Export Mixdown…", "ミックスダウンを書き出す…"),
    ("Export Stems…", "ステムを書き出す…"),
    ("Export MIDI…", "MIDI を書き出す…"),
    ("Export Selected Track…", "選択中のトラックを書き出す…"),
    ("Export Selected Clip…", "選択中のクリップを書き出す…"),
    ("Quit", "終了"),
    ("Edit", "編集"),
    ("Undo", "取り消す"),
    ("Redo", "やり直す"),
    ("Copy", "コピー"),
    ("Paste", "ペースト"),
    ("Duplicate", "複製"),
    ("Loop Selection", "選択範囲をループ"),
    ("Move Clips", "クリップを移動"),
    ("Earlier by Grid", "グリッド 1 つ前へ"),
    ("Later by Grid", "グリッド 1 つ後ろへ"),
    ("Earlier by a Bar", "1 小節前へ"),
    ("Later by a Bar", "1 小節後ろへ"),
    ("Up a Track", "1 つ上のトラックへ"),
    ("Down a Track", "1 つ下のトラックへ"),
    ("Time", "時間"),
    ("Add Marker", "マーカーを追加"),
    ("Previous Marker", "前のマーカー"),
    ("Next Marker", "次のマーカー"),
    ("Select All Notes", "すべてのノートを選択"),
    ("Select All Clips", "すべてのクリップを選択"),
    ("Deselect", "選択を解除"),
    ("Track", "トラック"),
    ("New Audio Track", "新規オーディオトラック"),
    ("New Instrument Track", "新規インストゥルメントトラック"),
    ("Move Up", "上へ移動"),
    ("Move Down", "下へ移動"),
    ("Duplicate Track", "トラックを複製"),
    ("Bounce in Place", "バウンス・イン・プレイス"),
    ("Unfreeze", "フリーズを解除"),
    ("Freeze", "フリーズ"),
    ("Delete Track", "トラックを削除"),
    ("View", "表示"),
    ("Mixer", "ミキサー"),
    ("Editor", "エディター"),
    ("Show Bottom Panel", "下のパネルを表示"),
    ("Follow Playhead", "プレイヘッドに追従"),
    (
        "The master's spectrum, with the selected track's over it",
        "マスターのスペクトラムに、選択中のトラックのものを重ねて表示します",
    ),
    ("Snap to Clip Edges", "クリップの端に吸着"),
    (
        "Dragged clips and their edges snap to other clips, markers, the loop and the playhead; hold ⌥ to drag freely",
        "ドラッグしたクリップや端が、ほかのクリップ・マーカー・ループ・プレイヘッドに吸い付きます。⌥ を押すと自由に動かせます",
    ),
    ("Language", "言語"),
    ("System ({name})", "システム ({name})"),
    ("Help", "ヘルプ"),
    ("Play / Stop", "再生 / 停止"),
    ("Record", "録音"),
    ("Go to start", "先頭へ"),
    ("Move playhead", "プレイヘッドを移動"),
    ("Split at playhead", "プレイヘッドで分割"),
    ("Loop / Metronome", "ループ / メトロノーム"),
    ("Duplicate, copy, paste", "複製・コピー・ペースト"),
    ("Mixer / Editor", "ミキサー / エディター"),
    ("Zoom", "ズーム"),
    ("Ignore the grid", "グリッドを無視"),
    ("Set loop", "ループを設定"),
    ("New MIDI clip", "新しい MIDI クリップ"),
    ("Unsaved changes", "保存されていない変更"),
    (
        "Do you want to save the changes to this project?",
        "このプロジェクトの変更を保存しますか?",
    ),
    ("Don't Save", "保存しない"),
    ("Cancel", "キャンセル"),
    (
        "{tracks} tracks · {sources} sources",
        "{tracks} トラック · {sources} 素材",
    ),
    ("Importing…", "読み込み中…"),
    ("Third-Party Licenses…", "サードパーティのライセンス…"),
    (
        "Couldn't open {display}: {e}",
        "{display} を開けませんでした: {e}",
    ),
    (
        "{file} isn't in this build: run scripts/licenses.nu to make it",
        "このビルドには {file} がありません。scripts/licenses.nu で作成してください",
    ),
    ("Mute", "ミュート"),
    ("Solo", "ソロ"),
    ("Arm for recording", "録音待機"),
    (
        "Monitor the input: hear it through the track while it is armed",
        "入力モニター: 録音待機中、入力をこのトラックを通して聞きます",
    ),
    ("❄ Frozen", "❄ フリーズ中"),
    (
        "Unfreeze the track to change its effects",
        "エフェクトを変えるにはトラックのフリーズを解除してください",
    ),
    ("Bus name", "バス名"),
    (
        "Delete the bus and the sends to it",
        "バスとそこへのセンドを削除します",
    ),
    ("＋ Bus", "＋ バス"),
    (
        "Add an effect return that tracks can send to",
        "トラックからセンドできるエフェクトリターンを追加します",
    ),
    ("Mastering", "マスタリング"),
    (
        "Replace the master effects with a mastering chain",
        "マスターのエフェクトをマスタリング用のチェーンに置き換えます",
    ),
    ("Momentary", "モーメンタリー"),
    ("Loudness over the last 400 ms", "直近 400 ms のラウドネス"),
    ("Short-term", "ショートターム"),
    ("Loudness over the last 3 s", "直近 3 秒のラウドネス"),
    ("Integrated", "インテグレーテッド"),
    (
        "Gated loudness since playback started (EBU R128)",
        "再生開始からのゲート付きラウドネス (EBU R128)",
    ),
    (
        "Highest sample since playback started; keep it under −1 dB for streaming",
        "再生開始からの最大サンプル。配信用には −1 dB 以下に収めてください",
    ),
    ("Sends", "センド"),
    ("Pre", "プリ"),
    (
        "Pre-fader: the track's volume and pan don't change the send",
        "プリフェーダー: トラックの音量とパンはセンドに影響しません",
    ),
    ("Remove the send", "センドを削除"),
    ("＋ Send", "＋ センド"),
    (
        "Volume · double-click the knob for 0 dB",
        "音量 · ノブをダブルクリックで 0 dB",
    ),
    (
        "The volume follows its automation",
        "音量はオートメーションに従います",
    ),
    (
        "The pan follows its automation",
        "パンはオートメーションに従います",
    ),
    ("Bypass", "バイパス"),
    ("Remove", "削除"),
    ("＋ Effect", "＋ エフェクト"),
    ("Own input", "自分の入力"),
    ("Sidechain", "サイドチェイン"),
    (
        "The track whose sound drives the compressor, to duck under a kick. A muted track still works.",
        "コンプレッサーを動かす音のトラック (キックに合わせてダッキングするときなど)。ミュートしたトラックでも使えます。",
    ),
    ("Sync to tempo", "テンポに同期"),
    ("Cycle", "周期"),
    ("Install plugin", "プラグインをインストール"),
    ("Audio3ditor plugin", "Audio3ditor プラグイン"),
    (
        "Couldn't install {display}: {e}",
        "{display} をインストールできませんでした: {e}",
    ),
    ("Installed {join}", "{join} をインストールしました"),
    ("Couldn't load {name}: {e}", "{name} を読み込めませんでした: {e}"),
    ("Plugins", "プラグイン"),
    ("Install Plugin…", "プラグインをインストール…"),
    ("Browse Plugins…", "プラグインを探す…"),
    ("Plugin Manager", "プラグインマネージャー"),
    ("No plugins installed", "プラグインがインストールされていません"),
    ("New {label} Track: {name}", "新規 {label} トラック: {name}"),
    ("Installed", "インストール済み"),
    ("Browse", "探す"),
    ("Show Plugins Folder", "プラグインフォルダを表示"),
    (
        "No plugins installed yet.",
        "まだプラグインがインストールされていません。",
    ),
    ("New Track", "新規トラック"),
    ("Use on {name}", "{name} で使う"),
    (
        "Removed the plugin; tracks using it keep their settings",
        "プラグインを削除しました。使っていたトラックの設定は残ります",
    ),
    (
        "Couldn't remove the plugin: {e}",
        "プラグインを削除できませんでした: {e}",
    ),
    (
        "❄ The track is frozen. Unfreeze it (Track ▸ Unfreeze) to change its instrument.",
        "❄ トラックはフリーズ中です。音源を変えるにはフリーズを解除してください (トラック ▸ フリーズを解除)。",
    ),
    ("Instrument", "インストゥルメント"),
    ("Built-in Synth", "内蔵シンセ"),
    ("Manage Plugins…", "プラグインを管理…"),
    (
        "Go back to the plugin's own settings",
        "プラグイン本来の設定に戻します",
    ),
    ("String", "弦"),
    ("Amp", "アンプ"),
    ("Kit level", "キットの音量"),
    ("sample missing", "サンプルが見つかりません"),
    ("the autosave stopped", "自動保存が止まりました"),
    ("Couldn't autosave: {e}", "自動保存できませんでした: {e}"),
    ("less than a minute ago", "1 分以内に"),
    ("a minute ago", "1 分前に"),
    ("{n} minutes ago", "{n} 分前に"),
    ("an hour ago", "1 時間前に"),
    ("{n} hours ago", "{n} 時間前に"),
    ("{n} days ago", "{n} 日前に"),
    ("Recover unsaved changes?", "保存されていない変更を復元しますか?"),
    (
        "{app} quit before the changes to “{name}” were saved. They were autosaved {ago}.",
        "{app} は「{name}」の変更を保存する前に終了しました。変更は {ago}自動保存されています。",
    ),
    ("Recover", "復元"),
    ("Discard", "破棄"),
    (
        "Discarded the autosaved changes",
        "自動保存された変更を破棄しました",
    ),
    (
        "Recovered “{name}” — save it to keep the changes",
        "「{name}」を復元しました。変更を残すには保存してください",
    ),
    (
        " · missing plugin samples: {join}",
        " · 見つからないプラグインのサンプル: {join}",
    ),
    (
        "Couldn't recover the autosave: {e}",
        "自動保存から復元できませんでした: {e}",
    ),
    ("Piano Roll", "ピアノロール"),
    (
        "Show this clip's notes on a keyboard",
        "このクリップのノートを鍵盤で表示します",
    ),
    ("The clip's length in steps", "クリップの長さ (ステップ数)"),
    (
        "Delays every second step: 50% is straight, 67% a triplet feel. Moves the clip's notes to their swung steps.",
        "偶数番目のステップを遅らせます。50% でイーブン、67% で 3 連符のノリ。クリップのノートもスウィングした位置に動きます。",
    ),
    (
        "New steps' velocity. Drag a lit step up or down to change its own.",
        "新しいステップのベロシティ。点いているステップを上下にドラッグすると、そのステップのベロシティを変えられます。",
    ),
    (
        "Click or drag to turn steps on and off",
        "クリックかドラッグでステップをオン/オフ",
    ),
    ("{count} clips selected", "{count} 個のクリップを選択中"),
    (
        "Render the clips with their track's instrument and effects onto a new audio track",
        "クリップをトラックの音源とエフェクトごと新しいオーディオトラックにレンダリングします",
    ),
    ("Export Clip…", "クリップを書き出す…"),
    ("Export Clip as MIDI…", "クリップを MIDI で書き出す…"),
    ("Starting tempo", "最初のテンポ"),
    ("Tempo", "テンポ"),
    ("Delete Tempo Change", "テンポチェンジを削除"),
    ("Loop to Next Marker", "次のマーカーまでループ"),
    ("Delete Marker", "マーカーを削除"),
    ("Add Marker Here", "ここにマーカーを追加"),
    ("Bar {bar}: beats a bar", "{bar} 小節目: 1 小節の拍数"),
    (
        "Changes the time signature from this bar on",
        "この小節から拍子を変えます",
    ),
    ("Delete Time Signature Change", "拍子の変更を削除"),
    ("Add Tempo Change Here", "ここにテンポチェンジを追加"),
    ("● Recording", "● 録音中"),
    (
        "Add a track with ⌘T (audio) or ⇧⌘T (instrument), or drop audio and MIDI files here",
        "⌘T (オーディオ) か ⇧⌘T (インストゥルメント) でトラックを追加するか、ここにオーディオや MIDI ファイルをドロップしてください",
    ),
    ("＋ Audio", "＋ オーディオ"),
    ("New audio track (⌘T)", "新規オーディオトラック (⌘T)"),
    ("＋ Instrument", "＋ インストゥルメント"),
    (
        "New instrument track (⇧⌘T)",
        "新規インストゥルメントトラック (⇧⌘T)",
    ),
    ("Export Track…", "トラックを書き出す…"),
    (
        "Play a render of the track instead of its instrument and effects",
        "音源とエフェクトの代わりに、レンダリングした音でトラックを鳴らします",
    ),
    ("Export Track as MIDI…", "トラックを MIDI で書き出す…"),
    ("Color", "色"),
    ("Any color", "任意の色"),
    ("Reset Height", "高さをリセット"),
    ("Volume {shown} dB", "音量 {shown} dB"),
    ("Go to start (Return)", "先頭へ (Return)"),
    ("Play / Stop (Space)", "再生 / 停止 (Space)"),
    ("Stop", "停止"),
    (
        "Record onto the armed audio tracks, each from its input, or the selected track (R)",
        "録音待機中のオーディオトラックにそれぞれの入力から、なければ選択中のトラックに録音 (R)",
    ),
    ("Input level", "入力レベル"),
    ("Count-in", "カウントイン"),
    (
        "The tempo from the change before the playhead; the ruler shows every change",
        "プレイヘッドの前にあるテンポチェンジのテンポ。ルーラーにすべての変更が表示されます",
    ),
    (
        "The tempo at the start; right-click the ruler to change it later in the song",
        "曲の最初のテンポ。曲の途中で変えるにはルーラーを右クリックします",
    ),
    ("Tap", "タップ"),
    (
        "Tap tempo (T): tap in time and the tempo follows",
        "タップテンポ (T): リズムに合わせてタップするとテンポが合います",
    ),
    ("Beats/bar", "拍/小節"),
    (
        "The time signature from the change before the playhead; the ruler shows every change",
        "プレイヘッドの前にある拍子の変更の拍子。ルーラーにすべての変更が表示されます",
    ),
    (
        "The time signature at the start; right-click the ruler to change it later in the song",
        "曲の最初の拍子。曲の途中で変えるにはルーラーを右クリックします",
    ),
    ("⟲ Loop", "⟲ ループ"),
    (
        "Loop (L) · Shift-drag in the ruler to set the region",
        "ループ (L) · ルーラーを Shift ドラッグで範囲を設定",
    ),
    ("Punch", "パンチ"),
    (
        "Punch in/out: record only inside the loop range. With Loop on as well, each pass is a take",
        "パンチイン/アウト: ループ範囲の中だけ録音します。ループもオンにすると、1 周ごとに 1 テイクになります",
    ),
    ("♩ Click", "♩ クリック"),
    (
        "Metronome (K) · right-click for its settings",
        "メトロノーム (K) · 右クリックで設定",
    ),
    ("Snap", "スナップ"),
    ("Volume", "音量"),
    ("Sound", "音色"),
    ("Accent the first beat of each bar", "各小節の 1 拍目を強調"),
    ("Only while recording", "録音中のみ"),
    (
        "Clicks before recording starts, in the tempo and time signature there",
        "録音開始前に、そこのテンポと拍子でクリックを鳴らします",
    ),
    ("{n} bars", "{n} 小節"),
    ("the check stopped", "確認が止まりました"),
    (
        "{app} {version} is available: Help ▸ Download {version}",
        "{app} {version} が公開されています: ヘルプ ▸ {version} をダウンロード",
    ),
    (
        "{app} {version} is the latest version",
        "{app} {version} は最新版です",
    ),
    (
        "Couldn't check for updates: {e}",
        "アップデートを確認できませんでした: {e}",
    ),
    ("Download {app} {version}…", "{app} {version} をダウンロード…"),
    (
        "Opens the release page. Installed with Homebrew? Run: brew upgrade --cask audio3ditor",
        "リリースページを開きます。Homebrew でインストールした場合は brew upgrade --cask audio3ditor を実行してください",
    ),
    ("Checking for Updates…", "アップデートを確認中…"),
    ("Check for Updates…", "アップデートを確認…"),
    ("Check for Updates Automatically", "自動でアップデートを確認"),
    (
        "Drag up or down · Shift for fine · double-click to reset",
        "上下にドラッグ · Shift で細かく · ダブルクリックでリセット",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text the ui crate shows through [`tr`], [`trf!`] or [`translate`].
    fn texts_on_screen() -> Vec<String> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut texts = vec!["2 bars".to_string()];
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == "i18n.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let source = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            for call in ["tr(", "trf!(", "translate("] {
                for (i, _) in source.match_indices(call) {
                    let before = source[..i].chars().next_back();
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let Some(rest) = source[i + call.len()..].trim_start().strip_prefix('"') else {
                        continue;
                    };
                    let bytes = rest.as_bytes();
                    let mut end = 0;
                    while bytes[end] != b'"' {
                        end += if bytes[end] == b'\\' { 2 } else { 1 };
                    }
                    texts.push(rest[..end].replace("\\n", "\n").replace("\\\"", "\""));
                }
            }
        }
        texts
    }

    #[test]
    fn every_text_on_screen_is_in_japanese() {
        let missing: Vec<_> = texts_on_screen()
            .into_iter()
            .filter(|t| japanese(t).is_none())
            .collect();
        assert!(missing.is_empty(), "no Japanese for {missing:#?}");
        let on_screen = texts_on_screen();
        let unused: Vec<_> = JA
            .iter()
            .filter(|(en, _)| !on_screen.iter().any(|t| t == en))
            .collect();
        assert!(unused.is_empty(), "not on screen any more: {unused:#?}");
    }

    #[test]
    fn translations_keep_their_holes() {
        let holes = |s: &str| {
            let mut names: Vec<String> = s
                .split('{')
                .skip(1)
                .filter_map(|p| p.split_once('}'))
                .map(|(n, _)| n.to_string())
                .collect();
            names.sort();
            names.dedup();
            names
        };
        let mut seen = std::collections::HashSet::new();
        for (en, ja) in JA {
            assert!(seen.insert(en), "{en} twice");
            assert_eq!(holes(en), holes(ja), "{en} → {ja}");
        }
    }

    #[test]
    fn shows_the_language_chosen() {
        // The language on screen is shared by every test, so these name it instead.
        assert_eq!(translate_to(Lang::Ja, "Save"), "保存");
        let notes = translate_to(Lang::Ja, "Recorded {n} notes");
        assert_eq!(fill(notes, &[("n", &3)]), "3 個のノートを録音しました");
        assert_eq!(
            translate_to(Lang::Ja, "not a text on screen"),
            "not a text on screen"
        );
        assert_eq!(translate_to(Lang::En, "Save"), "Save");
        assert_eq!(Lang::from_code("ja"), Some(Lang::Ja));
        assert_eq!(Lang::from_code("fr"), None);
    }

    #[test]
    fn fills_in_named_holes() {
        let n = 3;
        assert_eq!(
            fill("{n} of {total}, {{braces}}", &[("n", &n), ("total", &"7")]),
            "3 of 7, {braces}"
        );
        assert_eq!(fill("{missing} stays", &[]), "{missing} stays");
    }
}
