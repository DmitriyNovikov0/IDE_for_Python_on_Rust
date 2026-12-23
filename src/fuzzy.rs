//! PhpStorm-style fuzzy matching, shared by Find Action and Go to File.

/// How well `query` matches `text`; `None` is no match. Higher is better.
///
/// Every query character must appear in `text` in order, ignoring case
/// (so "схрвс" finds «Сохранить всё», "usrctl" finds `UserController`).
/// A hit at the start of a word scores more than one in the middle, and
/// a run of consecutive hits scores more again. A word starts at the
/// beginning, after a non-letter (`_`, `.`, `/`, space), or at a capital
/// after a lowercase letter, so "UC" finds `UserController`.
pub fn fuzzy_score(text: &str, query: &str) -> Option<i32> {
    let original: Vec<char> = text.chars().collect();
    // One lowercase char per original char keeps the two indexable together.
    let folded: Vec<char> = original.iter().map(|ch| lower(*ch)).collect();
    let query: Vec<char> = query.trim().chars().map(lower).collect();
    if query.is_empty() {
        return Some(0);
    }
    let mut score = 0;
    let mut at = 0;
    let mut previous: Option<usize> = None;
    for wanted in query {
        let found = (at..folded.len()).find(|&index| folded[index] == wanted)?;
        score += if word_start(&original, found) { 10 } else { 1 };
        if previous.is_some_and(|previous| previous + 1 == found) {
            score += 5;
        }
        previous = Some(found);
        at = found + 1;
    }
    Some(score)
}

fn lower(ch: char) -> char {
    ch.to_lowercase().next().unwrap_or(ch)
}

fn word_start(text: &[char], index: usize) -> bool {
    let Some(before) = index.checked_sub(1).map(|i| text[i]) else {
        return true;
    };
    let here = text[index];
    !before.is_alphanumeric() || (here.is_uppercase() && before.is_lowercase())
}

#[cfg(test)]
mod tests {
    use super::fuzzy_score;

    #[test]
    fn subsequence_in_any_case() {
        assert!(fuzzy_score("Сохранить всё", "сохр").is_some());
        assert!(fuzzy_score("Сохранить всё", "схрвс").is_some());
        assert!(fuzzy_score("Сохранить всё", "xyz").is_none());
        assert!(fuzzy_score("UserController.php", "usercon").is_some());
    }

    #[test]
    fn word_starts_and_runs_score_higher() {
        let start = fuzzy_score("Сохранить всё", "вс").unwrap();
        let middle = fuzzy_score("Выделить всё", "ит").unwrap();
        assert!(start > middle);
        assert!(
            fuzzy_score("Сохранить", "сохр").unwrap() > fuzzy_score("Сохранить", "срнт").unwrap()
        );
    }

    #[test]
    fn camel_case_humps_are_word_starts() {
        let humps = fuzzy_score("UserController.php", "uc").unwrap();
        let inside = fuzzy_score("Musician.php", "uc").unwrap();
        assert!(humps > inside, "{humps} vs {inside}");
        let snake = fuzzy_score("user_controller.php", "uc").unwrap();
        assert_eq!(snake, humps);
    }
}
