use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use rustix::process::getpgrp;
use rustix::termios::{LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcgetpgrp, tcsetattr};
use serde::Serialize;
use std::io::{self, IsTerminal, stdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::source;

const KEY_WAIT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    NotStarted,
    InProgress,
    Paused,
    Stopped,
    Finished,
    Error,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::NotStarted => "not started",
            State::InProgress => "in progress",
            State::Paused => "paused",
            State::Stopped => "stopped",
            State::Finished => "finished",
            State::Error => "error",
        }
    }

    pub fn keys(self) -> &'static str {
        match self {
            State::Paused => "space continues | q stops",
            _ => "space pauses | q stops",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Pause,
    Stop,
}

pub fn command(event: &Event) -> Option<Command> {
    let Event::Key(key) = event else { return None };
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match key.code {
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Command::Stop),
        KeyCode::Char('q' | 'Q') | KeyCode::Esc => Some(Command::Stop),
        KeyCode::Char(' ' | 'p' | 'P') => Some(Command::Pause),
        _ => None,
    }
}

static SAVED: Mutex<Option<Termios>> = Mutex::new(None);

pub fn restore_keys() {
    if let Some(before) = SAVED.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = tcsetattr(stdin(), OptionalActions::Flush, &before);
    }
}

pub struct Keys;

impl Keys {
    pub fn listen() -> Option<Self> {
        let input = stdin();
        if !input.is_terminal() || tcgetpgrp(&input).ok()? != getpgrp() {
            return None;
        }
        source::handle_interrupts();
        let before = tcgetattr(&input).ok()?;
        let mut single = before.clone();
        single.local_modes.remove(LocalModes::ICANON | LocalModes::ECHO);
        single.special_codes[SpecialCodeIndex::VMIN] = 1;
        single.special_codes[SpecialCodeIndex::VTIME] = 0;
        *SAVED.lock().unwrap_or_else(PoisonError::into_inner) = Some(before);
        let keys = Keys;
        tcsetattr(&input, OptionalActions::Now, &single).ok()?;
        Some(keys)
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        restore_keys();
    }
}

type StopSource = Box<dyn Fn() + Send>;

#[derive(Default)]
pub struct Controls {
    paused: AtomicBool,
    stopped: AtomicBool,
    source: Mutex<Option<Option<StopSource>>>,
}

impl Controls {
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub fn reading_from(&self, stop: Option<StopSource>) {
        *self.source.lock().unwrap_or_else(PoisonError::into_inner) = Some(stop);
    }

    pub fn toggle_pause(&self) -> bool {
        !self.paused.fetch_xor(true, Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        match &*self.source.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(Some(stop)) => stop(),
            Some(None) => {}
            None => source::interrupt(),
        }
    }
}

pub struct Keyboard {
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    _keys: Keys,
}

impl Keyboard {
    pub fn start(controls: Arc<Controls>, on_pause: impl Fn(bool) + Send + 'static) -> Option<Self> {
        let keys = Keys::listen()?;
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let thread = std::thread::spawn(move || {
            while !finished.load(Ordering::SeqCst) {
                match event::poll(KEY_WAIT) {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(_) => return,
                }
                match event::read().ok().and_then(|event| command(&event)) {
                    Some(Command::Pause) => on_pause(controls.toggle_pause()),
                    Some(Command::Stop) => controls.stop(),
                    None => {}
                }
            }
        });
        Some(Keyboard { done, thread: Some(thread), _keys: keys })
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct Events {
    done: Arc<AtomicBool>,
    arrived: Receiver<io::Result<Event>>,
}

impl Events {
    pub fn listen() -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let (sender, arrived) = mpsc::channel();
        std::thread::spawn(move || {
            while !finished.load(Ordering::SeqCst) {
                let news = match event::poll(KEY_WAIT) {
                    Ok(false) => continue,
                    Ok(true) => event::read(),
                    Err(error) => Err(error),
                };
                let is_last = news.is_err();
                if sender.send(news).is_err() || is_last {
                    return;
                }
            }
        });
        Events { done, arrived }
    }

    pub fn next(&self, wait: Duration) -> io::Result<Option<Event>> {
        match self.arrived.recv_timeout(wait) {
            Ok(news) => news.map(Some),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(io::Error::other("the keys cannot be read")),
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
    }
}

pub fn terminal_is_gone() -> bool {
    !stdin().is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Option<Command> {
        command(&Event::Key(KeyEvent::new(code, modifiers)))
    }

    #[test]
    fn keys_pause_and_stop() {
        for code in [KeyCode::Char(' '), KeyCode::Char('p'), KeyCode::Char('P')] {
            assert_eq!(key(code, KeyModifiers::NONE), Some(Command::Pause), "{code:?}");
        }
        for code in [KeyCode::Char('q'), KeyCode::Char('Q'), KeyCode::Esc] {
            assert_eq!(key(code, KeyModifiers::NONE), Some(Command::Stop), "{code:?}");
        }
        assert_eq!(key(KeyCode::Char('c'), KeyModifiers::CONTROL), Some(Command::Stop));
        assert_eq!(key(KeyCode::Char('c'), KeyModifiers::NONE), None);
        assert_eq!(command(&Event::Resize(80, 24)), None);
    }

    #[test]
    fn pause_turns_on_and_off_and_stop_reaches_the_source() {
        let controls = Controls::default();
        assert!(controls.toggle_pause() && controls.paused());
        assert!(!controls.toggle_pause() && !controls.paused());
        let reached = Arc::new(AtomicBool::new(false));
        let mark = Arc::clone(&reached);
        controls.reading_from(Some(Box::new(move || mark.store(true, Ordering::SeqCst))));
        controls.stop();
        assert!(controls.stopped() && reached.load(Ordering::SeqCst));
    }
}
