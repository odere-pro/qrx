use crossterm::event::{KeyCode, KeyEvent};

use crate::offer::{List, Picks, Standing};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    pub size: u64,
    pub is_folder: bool,
    pub standing: Standing,
    pub is_ticked: bool,
}

impl Item {
    fn can_be_ticked(&self) -> bool {
        matches!(self.standing, Standing::New | Standing::Different)
    }

    pub fn label(&self) -> &'static str {
        match self.standing {
            Standing::New => "new",
            Standing::Same => "already here",
            Standing::Different => "replace?",
            Standing::Blocked => "in the way",
        }
    }

    pub fn mark(&self) -> &'static str {
        match (self.can_be_ticked(), self.is_ticked) {
            (true, true) => "[x]",
            (true, false) => "[ ]",
            _ => " - ",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checklist {
    pub items: Vec<Item>,
    pub at: usize,
}

impl Checklist {
    pub fn new(list: &List, standings: &[Standing]) -> Checklist {
        let items = list.entries.iter().zip(standings).map(|(listed, &standing)| Item {
            path: listed.path.clone(),
            size: listed.size(),
            is_folder: listed.is_folder(),
            standing,
            is_ticked: standing == Standing::New,
        });
        Checklist { items: items.collect(), at: 0 }
    }

    fn holds(&self, folder: usize, index: usize) -> bool {
        self.items[index].path.strip_prefix(&self.items[folder].path).is_some_and(|rest| rest.starts_with('/'))
    }

    pub fn toggle(&mut self) {
        let at = self.at;
        let Some(item) = self.items.get(at) else { return };
        let inside: Vec<usize> = (0..self.items.len()).filter(|&index| index == at || self.holds(at, index)).collect();
        let tick = if item.is_folder {
            !inside.iter().any(|&index| self.items[index].is_ticked)
        } else {
            !item.is_ticked
        };
        for index in inside {
            let item = &mut self.items[index];
            let may_tick = item.standing == Standing::New || (index == at && item.can_be_ticked());
            item.is_ticked = tick && may_tick;
        }
        if tick {
            for folder in 0..at {
                if self.items[folder].standing == Standing::New && self.holds(folder, at) {
                    self.items[folder].is_ticked = true;
                }
            }
        }
    }

    pub fn toggle_new(&mut self) {
        let is_new = |item: &&mut Item| item.standing == Standing::New;
        let tick = self.items.iter_mut().filter(is_new).any(|item| !item.is_ticked);
        for item in self.items.iter_mut().filter(is_new) {
            item.is_ticked = tick;
        }
    }

    pub fn key(&mut self, key: &KeyEvent) -> Option<(Picks, Picks)> {
        let last = self.items.len().saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.at = self.at.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.at = (self.at + 1).min(last),
            KeyCode::PageUp => self.at = self.at.saturating_sub(10),
            KeyCode::PageDown => self.at = (self.at + 10).min(last),
            KeyCode::Home => self.at = 0,
            KeyCode::End => self.at = last,
            KeyCode::Char(' ') => self.toggle(),
            KeyCode::Char('a') => self.toggle_new(),
            KeyCode::Enter => return Some(self.choice()),
            _ => {}
        }
        None
    }

    pub fn choice(&self) -> (Picks, Picks) {
        let ticked = || (0u32..).zip(&self.items).filter(|(_, item)| item.is_ticked);
        let replace = ticked().filter(|(_, item)| item.standing == Standing::Different);
        (ticked().map(|(index, _)| index).collect(), replace.map(|(index, _)| index).collect())
    }

    pub fn ticked(&self) -> (usize, u64) {
        self.items.iter().filter(|item| item.is_ticked).fold((0, 0), |(count, bytes), item| (count + 1, bytes + item.size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checklist() -> Checklist {
        let item = |path: &str, is_folder, standing| Item {
            path: path.into(),
            size: 10,
            is_folder,
            standing,
            is_ticked: standing == Standing::New,
        };
        Checklist {
            items: vec![
                item("d", true, Standing::Same),
                item("d/new", false, Standing::New),
                item("d/old", false, Standing::Different),
                item("d/same", false, Standing::Same),
                item("d/sub", true, Standing::New),
                item("d/sub/x", false, Standing::New),
                item("dd", false, Standing::New),
                item("wall", false, Standing::Blocked),
            ],
            at: 0,
        }
    }

    fn press(list: &mut Checklist, codes: &[KeyCode]) -> Option<(Picks, Picks)> {
        codes.iter().fold(None, |_, &code| list.key(&KeyEvent::from(code)))
    }

    #[test]
    fn new_files_are_ticked_and_nothing_is_replaced_by_itself() {
        let mut list = checklist();
        assert_eq!(press(&mut list, &[KeyCode::Enter]), Some((Picks::from([1, 4, 5, 6]), Picks::new())));
        assert_eq!(list.ticked(), (4, 40));
        let marks: Vec<&str> = list.items.iter().map(Item::mark).collect();
        assert_eq!(marks, [" - ", "[x]", "[ ]", " - ", "[x]", "[x]", "[x]", " - "]);
    }

    #[test]
    fn a_different_file_is_replaced_only_if_it_is_ticked_itself() {
        let mut list = checklist();
        press(&mut list, &[KeyCode::Char(' '), KeyCode::Char(' ')]);
        assert_eq!(list.choice(), (Picks::from([1, 4, 5, 6]), Picks::new()), "a folder never ticks a file to replace");
        press(&mut list, &[KeyCode::Down, KeyCode::Down, KeyCode::Char(' ')]);
        assert_eq!(list.choice(), (Picks::from([1, 2, 4, 5, 6]), Picks::from([2])));
        list.at = 0;
        list.toggle();
        assert_eq!(list.choice(), (Picks::from([6]), Picks::new()), "a folder clears everything in it, and nothing next to it");
    }

    #[test]
    fn a_file_takes_its_new_folders_with_it() {
        let mut list = checklist();
        list.toggle_new();
        assert_eq!(list.choice().0, Picks::new());
        list.at = 5;
        list.toggle();
        assert_eq!(list.choice().0, Picks::from([4, 5]));
        list.toggle_new();
        assert_eq!(list.choice().0, Picks::from([1, 4, 5, 6]));
    }

    #[test]
    fn files_that_are_the_same_or_blocked_cannot_be_ticked() {
        let mut list = checklist();
        for at in [3, 7] {
            list.at = at;
            let before = list.choice();
            list.toggle();
            assert_eq!(list.choice(), before);
        }
    }

    #[test]
    fn the_cursor_stays_in_the_list() {
        let mut list = checklist();
        press(&mut list, &[KeyCode::Up]);
        assert_eq!(list.at, 0);
        press(&mut list, &[KeyCode::PageDown, KeyCode::Down]);
        assert_eq!(list.at, 7);
    }
}
