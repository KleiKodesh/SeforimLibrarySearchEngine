//! `semantic_lines::window_passage`: a hit's passage is the text its window was embedded from
//! (`seforim_text::book_windows`, what the published sets were built with), points kept.

use seforim_engine::semantic_lines::{window_passage, BookNote};

fn note(char_pos: Option<i64>, has_marker: bool, body: &str) -> BookNote {
    BookNote {
        line_index: 0,
        char_pos,
        has_marker,
        body: body.to_string(),
    }
}

/// The recipe's own windows of the row.
fn embedded(row: &str, notes: &[BookNote]) -> Vec<(u8, String)> {
    let notes = notes.iter().map(|n| seforim_text::Note {
        line_index: 0,
        char_pos: n.char_pos,
        has_marker: n.has_marker,
        body: n.body.as_bytes().to_vec(),
    });
    let mut out = Vec::new();
    seforim_text::book_windows([row.as_bytes()], notes, |w| out.push((w.window, w.text))).unwrap();
    out
}

/// A shown passage as the model reads it: no points, accents or maqaf, plain quotes, one space.
fn as_embedded(shown: &str) -> String {
    let bare: String = shown
        .chars()
        .filter(|c| !('\u{0591}'..='\u{05C7}').contains(c))
        .map(|c| match c {
            '״' => '"',
            '׳' => '\'',
            c => c,
        })
        .collect();
    bare.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Every window's passage, each one checked to be what the recipe embeds for that window.
fn passages(name: &str, row: &str, notes: &[BookNote]) -> Vec<String> {
    let windows = embedded(row, notes);
    let shown: Vec<String> = windows
        .iter()
        .map(|(window, text)| {
            let shown = window_passage(row, notes, *window).unwrap().unwrap();
            assert_eq!(as_embedded(&shown), *text, "{name}, window {window}");
            shown
        })
        .collect();
    let after = windows.last().map_or(0, |(w, _)| w + 1);
    assert_eq!(
        window_passage(row, notes, after).unwrap(),
        None,
        "{name}: a window past the last"
    );
    shown
}

fn words(from: usize, to: usize) -> String {
    (from..to)
        .map(|n| format!("מִלָּה{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

const MARKER: &str = "<sup class=\"footnote-marker\">1</sup>";

/// Catches footnotes left out, put in another place or counted wrongly (every later window then
/// starts elsewhere), and points lost or counted on the way.
#[test]
fn a_passage_of_a_line_with_footnotes_is_the_embedded_window() {
    let body = format!("<b>הֶעָרָה</b> {}", words(1000, 1060));
    let units = |s: &str| s.encode_utf16().count() as i64;
    let (before, rest) = (words(0, 100), words(100, 300));
    let plain = format!("{before} {rest}");
    let marked = format!("{before}{MARKER} {rest}");
    let cases = [
        ("no notes", plain.clone(), vec![]),
        ("start", plain.clone(), vec![note(Some(0), false, &body)]),
        (
            "middle",
            plain.clone(),
            vec![note(Some(units(&before)), false, &body)],
        ),
        (
            "end",
            plain.clone(),
            vec![note(Some(units(&plain)), false, &body)],
        ),
        ("no place", plain.clone(), vec![note(None, false, &body)]),
        (
            "start, marker",
            format!("{MARKER}{plain}"),
            vec![note(None, true, &body)],
        ),
        (
            "middle, marker",
            marked.clone(),
            vec![note(None, true, &body)],
        ),
        (
            "middle, marker and place",
            marked.clone(),
            vec![note(Some(units(&before) + 1), true, &body)],
        ),
        (
            "end, marker",
            format!("{plain}{MARKER}"),
            vec![note(None, true, &body)],
        ),
        (
            "two",
            marked,
            vec![
                note(Some(units(&before) + 1), true, &body),
                note(None, false, "סוֹף דָּבָר"),
            ],
        ),
    ];
    for (name, row, notes) in &cases {
        let shown = passages(name, row, notes);
        assert!(shown.len() > 3, "{name}: {} windows", shown.len());
        let all = shown.join(" ");
        assert!(
            shown.iter().all(|s| s.contains("מִלָּה")),
            "{name}: points lost"
        );
        assert_eq!(
            all.contains("הֶעָרָה"),
            !notes.is_empty(),
            "{name}: the note's text"
        );
    }
}

/// Catches a passage cut after a normalisation of our own: spaces not collapsed, `<br>` and
/// entities counted otherwise, a presentation form counted as two characters, a maqaf,
/// gershayim or sof pasuq dropped from what is shown.
#[test]
fn a_passage_is_cut_after_the_recipes_own_normalisation() {
    let unit = |n: usize| {
        format!("<b class=\"x\">וַיֹּאמֶר</b>  אֶל־הָעָם&nbsp; רַשִׁ״י וגו׳<br>\u{FB2A}\u{05B8}לום\t\u{FB21}חד &quot;כֵּן{n}&quot;׃ ")
    };
    let row: String = (0..60).map(unit).collect();
    let shown = passages("markup", &row, &[]);
    assert!(shown.len() > 3);
    let want = "וַיֹּאמֶר אֶל־הָעָם רַשִׁ״י וגו׳ \u{05E9}\u{05C1}\u{05B8}לום אחד כֵּן0׃ וַיֹּאמֶר";
    assert!(shown[0].starts_with(want), "{}", shown[0]);
    assert!(shown[2].contains("אֶל־הָעָם רַשִׁ״י"), "{}", shown[2]);
}

/// Catches a letter in `<sup>` inside a word torn from it once its marks are carried (the
/// recipe decides that by the letters around the tag), and a footnote letter joined to its word.
#[test]
fn a_hanging_letter_stays_in_its_word_with_its_points() {
    let row = "וַיַּעֲמֹד שָׁם מְ<sup>נַ</sup>שֶּׁה לְבַדּוֹ בַּמָּקוֹם הַהוּא";
    assert_eq!(
        passages("hanging", row, &[]),
        ["וַיַּעֲמֹד שָׁם מְנַשֶּׁה לְבַדּוֹ בַּמָּקוֹם הַהוּא"]
    );
    let row = "וַיַּעֲמֹד דָּבָר<sup class=\"footnote-marker\">א</sup>טוֹב בַּמָּקוֹם הַהוּא";
    assert_eq!(passages("marker", row, &[]), ["וַיַּעֲמֹד דָּבָר א טוֹב בַּמָּקוֹם הַהוּא"]);
}

/// Catches windows of a very long line or of one endless word cut otherwise than the recipe's
/// (it shortens the overlap, or splits the word), and a window of a line that has none.
#[test]
fn long_and_short_lines() {
    assert!(passages("very long", &words(0, 12_000), &[]).len() > 100);
    let word: String = (0..1500)
        .map(|n| {
            format!(
                "{}\u{05B0}",
                ['ב', 'ג', 'ד', 'ט', 'ל', 'מ', 'ר', 'ש', 'ת'][n * n / 7 % 9]
            )
        })
        .collect();
    assert!(passages("one word", &word, &[]).len() > 2);
    assert_eq!(
        passages("one window", "  שׁוּרָה  אַחַת בִּלְבַד בַּסֵּפֶר ", &[]),
        ["שׁוּרָה אַחַת בִּלְבַד בַּסֵּפֶר"]
    );
    assert_eq!(passages("short, alone", "פֶּרֶק א", &[]), ["פֶּרֶק א"]);
    assert_eq!(window_passage("א", &[], 0).unwrap(), None);
    assert_eq!(window_passage("", &[], 0).unwrap(), None);
}

/// Catches a private-use character of the line itself read back as a carried letter.
#[test]
fn a_private_use_character_of_the_line_stays() {
    let row = "דָּבָר \u{E000} אַחֵר \u{F8FF} שֶׁל־הַסֵּפֶר הַזֶּה";
    assert_eq!(passages("private use", row, &[]), [row]);
}
