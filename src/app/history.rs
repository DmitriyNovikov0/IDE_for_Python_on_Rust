//! «Навигация → Назад / Вперёд» (Ctrl+Alt+← / →), as in PhpStorm: the
//! places the caret jumped from, so a Ctrl+click can be undone.
//!
//! A place is remembered when the active file changes (a tab, the tree, Go
//! to File) or when a jump inside the file is reported (a problem, a usage,
//! a declaration). Ordinary caret moves and typing are not remembered.

use std::path::{Path, PathBuf};

/// A file and a caret position in it (character index).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    pub index: usize,
}

/// How many places each direction keeps.
const LIMIT: usize = 100;

#[derive(Default)]
pub struct History {
    back: Vec<Place>,
    forward: Vec<Place>,
    /// Where the caret was at the end of the last frame.
    last: Option<Place>,
}

impl History {
    /// Called once a frame with the caret's place. `jumped`: something
    /// moved the caret on purpose this frame (a jump inside the file).
    pub fn observe(&mut self, current: Option<Place>, jumped: bool) {
        let Some(current) = current else {
            return;
        };
        if let Some(last) = self.last.take() {
            let other_file = last.path != current.path;
            if (other_file || jumped) && last != current {
                self.remember(last);
            }
        }
        self.last = Some(current);
    }

    /// The place to go back to; the current place moves to «forward».
    pub fn back(&mut self, current: Place) -> Option<Place> {
        let target = self.back.pop()?;
        push(&mut self.forward, current);
        self.last = Some(target.clone());
        Some(target)
    }

    /// The place to go forward to; the current place moves to «back».
    pub fn forward(&mut self, current: Place) -> Option<Place> {
        let target = self.forward.pop()?;
        push(&mut self.back, current);
        self.last = Some(target.clone());
        Some(target)
    }

    #[cfg(test)]
    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    #[cfg(test)]
    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// A file was renamed or moved: its places follow it.
    pub fn rename(&mut self, from: &Path, to: &Path) {
        let places = self
            .back
            .iter_mut()
            .chain(self.forward.iter_mut())
            .chain(self.last.iter_mut());
        for place in places {
            if let Ok(rest) = place.path.strip_prefix(from) {
                place.path = to.join(rest);
            }
        }
    }

    fn remember(&mut self, place: Place) {
        // Two identical places in a row are one step.
        if self.back.last() != Some(&place) {
            push(&mut self.back, place);
        }
        self.forward.clear();
    }
}

fn push(stack: &mut Vec<Place>, place: Place) {
    if stack.len() == LIMIT {
        stack.remove(0);
    }
    stack.push(place);
}

#[cfg(test)]
mod tests {
    use super::{History, Place};

    fn at(file: &str, index: usize) -> Option<Place> {
        Some(Place {
            path: file.into(),
            index,
        })
    }

    #[test]
    fn file_changes_and_jumps_are_remembered_but_typing_is_not() {
        let mut history = History::default();
        history.observe(at("a", 0), false);
        history.observe(at("a", 5), false); // typing, arrows
        history.observe(at("b", 9), false); // other file
        history.observe(at("b", 400), true); // a jump inside b
        let back = history.back(at("b", 400).unwrap()).unwrap();
        assert_eq!(back, at("b", 9).unwrap());
        let back = history.back(back).unwrap();
        assert_eq!(back, at("a", 5).unwrap());
        assert!(!history.can_go_back());
        let forward = history.forward(back).unwrap();
        assert_eq!(forward, at("b", 9).unwrap());
        let forward = history.forward(forward).unwrap();
        assert_eq!(forward, at("b", 400).unwrap());
        assert!(!history.can_go_forward());
    }

    #[test]
    fn a_new_jump_drops_the_forward_list() {
        let mut history = History::default();
        history.observe(at("a", 0), false);
        history.observe(at("b", 0), false);
        let back = history.back(at("b", 0).unwrap()).unwrap();
        history.observe(Some(back), false);
        assert!(history.can_go_forward());
        history.observe(at("c", 0), false);
        assert!(!history.can_go_forward());
    }

    #[test]
    fn going_back_is_not_recorded_as_a_new_jump() {
        let mut history = History::default();
        history.observe(at("a", 0), false);
        history.observe(at("b", 0), false);
        let back = history.back(at("b", 0).unwrap()).unwrap();
        // The next frame sees the caret in "a": no new entry.
        history.observe(Some(back), false);
        assert!(!history.can_go_back());
        assert!(history.can_go_forward());
    }

    #[test]
    fn places_follow_a_renamed_file() {
        let mut history = History::default();
        history.observe(at("dir/a", 3), false);
        history.observe(at("b", 0), false);
        history.rename("dir".as_ref(), "new".as_ref());
        let back = history.back(at("b", 0).unwrap()).unwrap();
        assert_eq!(back, at("new/a", 3).unwrap());
    }
}
