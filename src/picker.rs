use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use std::io::{self, Write, stderr};
use std::time::{Duration, Instant};

use crate::bundle::printable;
use crate::control::{self, Command, Keys};
use crate::progress::terminal_size;

const WAIT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Item(usize),
    Stopped,
    TimedOut,
}

enum Step {
    Show(usize),
    Take(usize),
    Stop,
}

fn step(event: &Event, selected: usize, count: usize) -> Step {
    if let Event::Key(key) = event
        && key.kind != KeyEventKind::Release
    {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => return Step::Show((selected + count - 1) % count),
            KeyCode::Down | KeyCode::Char('j') => return Step::Show((selected + 1) % count),
            KeyCode::Enter => return Step::Take(selected),
            KeyCode::Char(digit) => {
                if let Some(number) = digit.to_digit(10).filter(|&number| (1..=count as u32).contains(&number)) {
                    return Step::Take(number as usize - 1);
                }
            }
            _ => {}
        }
    }
    match control::command(event) {
        Some(Command::Stop) => Step::Stop,
        _ => Step::Show(selected),
    }
}

fn menu(title: &str, items: &[String], selected: usize, cols: usize) -> Vec<String> {
    let mut lines = vec![title.to_string()];
    lines.extend(items.iter().enumerate().map(|(place, item)| {
        let mark = if place == selected { ">" } else { " " };
        format!("{mark} {}  {}", place + 1, printable(item))
    }));
    lines.push("up and down move | enter or a number chooses | q quits".to_string());
    lines.iter().map(|line| crate::progress::keep_start(line, cols)).collect()
}

pub fn choose(title: &str, items: &[String], deadline: Option<Instant>) -> io::Result<Option<Choice>> {
    let Some(_keys) = Keys::listen() else { return Ok(None) };
    let mut selected = 0;
    let mut changed = true;
    let mut out = stderr();
    let back = format!("\r\x1b[{}A\x1b[J", items.len() + 2);
    let picked = loop {
        if changed {
            let cols = terminal_size().0.saturating_sub(1).max(1) as usize;
            write!(out, "{}\r\n", menu(title, items, selected, cols).join("\r\n"))?;
            changed = false;
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            break Choice::TimedOut;
        }
        if !event::poll(WAIT)? {
            continue;
        }
        match step(&event::read()?, selected, items.len()) {
            Step::Show(next) => {
                changed = next != selected;
                selected = next;
                if changed {
                    write!(out, "{back}")?;
                }
            }
            Step::Take(place) => break Choice::Item(place),
            Step::Stop => break Choice::Stopped,
        }
    };
    write!(out, "{back}")?;
    Ok(Some(picked))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyModifiers};

    fn after(code: KeyCode, selected: usize) -> String {
        match step(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), selected, 3) {
            Step::Show(place) => format!("show {place}"),
            Step::Take(place) => format!("take {place}"),
            Step::Stop => "stop".to_string(),
        }
    }

    #[test]
    fn keys_move_choose_and_stop() {
        assert_eq!(after(KeyCode::Down, 0), "show 1");
        assert_eq!(after(KeyCode::Down, 2), "show 0");
        assert_eq!(after(KeyCode::Up, 0), "show 2");
        assert_eq!(after(KeyCode::Enter, 1), "take 1");
        assert_eq!(after(KeyCode::Char('3'), 0), "take 2");
        assert_eq!(after(KeyCode::Char('4'), 1), "show 1");
        assert_eq!(after(KeyCode::Char('0'), 1), "show 1");
        assert_eq!(after(KeyCode::Char('q'), 1), "stop");
    }

    #[test]
    fn the_menu_marks_the_choice_and_escapes_names() {
        let items = ["FaceTime HD Camera".to_string(), "iPhone\u{1b}[2J Camera".to_string()];
        let lines = menu("choose a camera", &items, 1, 79);
        assert_eq!(lines[1], "  1  FaceTime HD Camera");
        assert_eq!(lines[2], "> 2  iPhone\\u{1b}[2J Camera");
        assert!(menu("choose a camera", &items, 0, 10).iter().all(|line| line.chars().count() <= 10));
    }
}
