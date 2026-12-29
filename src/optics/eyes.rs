use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::decode::{Layers, Reading};
use crate::source::{self, KeepingPicture, SourceSpec};

const CLOSE_LIMIT: Duration = Duration::from_secs(3);
const CLOSE_STEP: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub enum Seen {
    Opened(String),
    Picture(Reading),
    Failed(String),
}

type Stopper = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

pub struct Eyes {
    seen: Receiver<Seen>,
    stop: Arc<AtomicBool>,
    stopper: Stopper,
    thread: Option<JoinHandle<()>>,
}

impl Eyes {
    pub fn open(spec: SourceSpec, picture: Option<PathBuf>) -> Eyes {
        let (sender, seen) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopper = Stopper::default();
        let thread = {
            let (stop, stopper) = (stop.clone(), stopper.clone());
            std::thread::spawn(move || {
                if let Err(error) = look(&spec, picture, &sender, &stop, &stopper)
                    && !stop.load(Ordering::SeqCst)
                {
                    let _ = sender.send(Seen::Failed(format!("{error:#}")));
                }
            })
        };
        Eyes { seen, stop, stopper, thread: Some(thread) }
    }

    pub fn news(&self) -> impl Iterator<Item = Seen> + '_ {
        self.seen.try_iter()
    }
}

impl Drop for Eyes {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let Some(thread) = self.thread.take() else { return };
        let started = Instant::now();
        while !thread.is_finished() && started.elapsed() < CLOSE_LIMIT {
            match &*self.stopper.lock().unwrap_or_else(PoisonError::into_inner) {
                Some(stop) => stop(),
                None => source::stop_all(),
            }
            std::thread::sleep(CLOSE_STEP);
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}

fn look(spec: &SourceSpec, picture: Option<PathBuf>, sender: &Sender<Seen>, stop: &AtomicBool, stopper: &Stopper) -> anyhow::Result<()> {
    let mut frames = source::open_in_colour(spec, None, &|_| {})?;
    if let Some(path) = picture {
        frames = Box::new(KeepingPicture::new(frames, &path));
    }
    *stopper.lock().unwrap_or_else(PoisonError::into_inner) = frames.stopper();
    let _ = sender.send(Seen::Opened(frames.label()));
    let mut layers = Layers::default();
    while !stop.load(Ordering::SeqCst) {
        let Some(picture) = frames.next_picture()? else { anyhow::bail!("{} gives no more pictures", frames.label()) };
        let started = Instant::now();
        let mut reading = layers.read(&picture);
        reading.millis = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        if sender.send(Seen::Picture(reading)).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{encode_qr, on_one_screen_in_colour, write_picture};
    use crate::source::Picture;
    use qrcode::EcLevel;

    #[test]
    fn a_picture_file_is_read_again_each_time_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("screen.pgm");
        let eyes = Eyes::open(SourceSpec::Watch(file.clone()), None);
        let mut found = Vec::new();
        for text in ["first", "second"] {
            let layers = ["red", "green", "blue"].map(|layer| encode_qr(format!("{text} {layer}").as_bytes(), 10, EcLevel::L).unwrap());
            let small = encode_qr(b"small", 5, EcLevel::M).unwrap();
            write_picture(&Picture::Colour(on_one_screen_in_colour(&layers, 1, &small, 4)), &file).unwrap();
            let started = Instant::now();
            while !found.iter().any(|code: &Vec<u8>| *code == format!("{text} blue").into_bytes()) {
                assert!(started.elapsed() < Duration::from_secs(10), "{text} was not read");
                for seen in eyes.news() {
                    if let Seen::Picture(reading) = seen {
                        assert_eq!(reading.codes.len(), 4, "three colour layers and the small code");
                        found.extend(reading.codes);
                    }
                }
                std::thread::sleep(CLOSE_STEP);
            }
        }
        let started = Instant::now();
        drop(eyes);
        assert!(started.elapsed() < Duration::from_secs(1), "a waiting reader stops at once");
    }

    #[test]
    fn a_source_that_cannot_be_opened_is_reported() {
        let eyes = Eyes::open(SourceSpec::Images("/no/such/folder".into()), None);
        let started = Instant::now();
        let failed = loop {
            if let Some(Seen::Failed(error)) = eyes.news().next() {
                break error;
            }
            assert!(started.elapsed() < Duration::from_secs(10));
        };
        assert!(failed.contains("/no/such/folder"), "{failed}");
    }
}
