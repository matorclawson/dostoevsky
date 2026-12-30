//! Term segmentation and case folding for the `unicode2` analyzer. No analyzer name selects it yet.
//!
//! Not done here: NFC, so composed and decomposed text still give different terms; prefix matching of the
//! last query word. A search must call `runs_occur` on each note its terms match.

/// Calls `f` with each term of `text` and the byte range of `text` it came from.
///
/// A word is a run of letters, digits, `_` and the combining marks that follow them. A run of Han or kana gives
/// each overlapping pair of its characters, or its one character when it has no second.
pub(super) fn terms(text: &str, mut f: impl FnMut(&str, usize, usize)) {
    let mut word = None;
    // Where each character of the current Han or kana run starts.
    let mut run: Vec<usize> = Vec::new();
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        if is_mark(c) && (word.is_some() || !run.is_empty()) {
            continue;
        }
        let cjk = is_cjk(c);
        if !cjk {
            bigrams(text, &run, i, &mut f);
            run.clear();
        }
        if !cjk && (c.is_alphanumeric() || c == '_') {
            word.get_or_insert(i);
        } else if let Some(start) = word.take() {
            f(&fold(&text[start..i]), start, i);
        }
        if cjk {
            run.push(i);
        }
    }
}

/// Whether each Han or kana run of `query` stands unbroken somewhere in `note`. A run of three or more
/// characters gives several pairs, and a note can hold all of them apart from each other.
pub(super) fn runs_occur(note: &str, query: &str) -> bool {
    query.split(|c| !is_cjk(c) && !is_mark(c)).all(|run| note.contains(run))
}

fn bigrams(text: &str, run: &[usize], end: usize, f: &mut impl FnMut(&str, usize, usize)) {
    if let [only] = run {
        f(&text[*only..end], *only, end);
    }
    for k in 1..run.len() {
        let (l, r) = (run[k - 1], run.get(k + 1).copied().unwrap_or(end));
        f(&text[l..r], l, r);
    }
}

/// Upper then lower case, so that `ß` and `ss` agree. This is not the whole of Unicode case folding.
fn fold(word: &str) -> String {
    word.to_uppercase().to_lowercase()
}

/// The combining marks met in Latin text and in kana; the standard library has no test for the category.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}'
        | '\u{fe20}'..='\u{fe2f}' | '\u{3099}' | '\u{309a}')
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3005}' | '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309f}' | '\u{30a1}'..='\u{30fa}'
        | '\u{30fc}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9f}' | '\u{20000}'..='\u{3ffff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        terms(text, |t, _, _| out.push(t.to_owned()));
        out
    }

    fn holds(note: &str, query: &str) -> bool {
        let note = all(note);
        all(query).iter().all(|t| note.contains(t))
    }

    #[test]
    fn case_is_folded() {
        for (query, note) in [
            ("BUDGET", "budget"),
            ("école", "ÉCOLE"),
            ("strasse", "Straße"),
            ("año", "AÑO"),
        ] {
            assert!(holds(note, query), "{query} {note}");
        }
    }

    #[test]
    fn a_combining_mark_does_not_end_a_word() {
        assert_eq!(all("cafe\u{301} au lait"), ["cafe\u{301}", "au", "lait"]);
    }

    #[test]
    fn han_and_kana_are_found_inside_a_run() {
        let long = "予算の話を".repeat(8) + "東京";
        for (query, note) in [
            ("東京", "東京都の予算"),
            ("予算", "東京都の予算"),
            ("東京", "会議。東京、大阪"),
            ("カレンダー", "共有カレンダーを更新"),
            ("ひらがな", "これはひらがなです"),
            ("北京", "我在北京工作"),
            ("東京", long.as_str()),
        ] {
            assert!(holds(note, query), "{query} {note}");
        }
        assert!(!holds("東京と大阪", "京都"));
    }

    #[test]
    fn pairs_that_stand_apart_are_not_a_run() {
        let note = "東京と京都";
        assert!(holds(note, "東京都"));
        assert!(!runs_occur(note, "東京都"));
        assert!(runs_occur("東京都の予算", "東京都"));
        assert!(runs_occur("予算は東京都", "東京都 予算"));
        assert!(runs_occur("annual budget", "budget"));
    }

    #[test]
    fn ranges_are_those_of_the_text() {
        let text = "Straße 東京都, 税 か\u{3099}き";
        let mut got = Vec::new();
        terms(text, |t, l, r| got.push((t.to_owned(), &text[l..r])));
        let want = [
            ("strasse", "Straße"),
            ("東京", "東京"),
            ("京都", "京都"),
            ("税", "税"),
            ("か\u{3099}き", "か\u{3099}き"),
        ];
        assert_eq!(got, want.map(|(t, s)| (t.to_owned(), s)));
    }
}
