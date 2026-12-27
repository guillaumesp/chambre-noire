//! Decoding of the photos. The photo on screen comes first, then the next one, in advance.
use super::{Event, Out};
use crate::core::Id;
use crate::raw::{self, Source};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

/// Photos kept in memory: the current one and the one likely to follow. Each takes a few hundred megabytes.
const KEPT: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub photo: Id,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// The file is no longer there.
    pub missing: bool,
    pub message: String,
}

#[derive(Default)]
struct Queue {
    current: Option<Wanted>,
    next: Option<Wanted>,
    stop: bool,
}

pub struct Loader {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Loader {
    pub fn start(out: Out) -> Loader {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let q = queue.clone();
        std::thread::Builder::new().name("decodage".into()).spawn(move || run(&q, &out)).unwrap();
        Loader { queue }
    }

    /// Replaces what was asked before.
    pub fn load(&self, current: Wanted, next: Option<Wanted>) {
        let mut q = self.queue.0.lock().unwrap();
        (q.current, q.next) = (Some(current), next);
        self.queue.1.notify_one();
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.queue.0.lock().unwrap().stop = true;
        self.queue.1.notify_one();
    }
}

fn run((queue, wake): &(Mutex<Queue>, Condvar), out: &Out) {
    let mut kept: Vec<(Wanted, Arc<Source>)> = vec![];
    loop {
        let (wanted, ahead) = {
            let mut q = queue.lock().unwrap();
            loop {
                if q.stop {
                    return;
                }
                if let Some(w) = q.current.take() {
                    break (w, false);
                }
                if let Some(w) = q.next.take() {
                    break (w, true);
                }
                q = wake.wait(q).unwrap();
            }
        };
        let i = kept.iter().position(|k| k.0 == wanted);
        let result = match i {
            Some(i) => {
                let k = kept.remove(i);
                let s = k.1.clone();
                kept.push(k);
                Ok(s)
            }
            None => {
                // Makes room first: memory use stays bounded while decoding.
                while kept.len() >= KEPT {
                    kept.remove(0);
                }
                raw::load(&wanted.path).map(Arc::new).map_err(|e| Failure { missing: !wanted.path.is_file(), message: format!("{e:#}") }).inspect(|s| kept.push((wanted.clone(), s.clone())))
            }
        };
        // What was decoded in advance is only reported if it was asked for meanwhile.
        if !ahead {
            out.send(Event::Loaded { photo: wanted.photo, result });
        }
    }
}
