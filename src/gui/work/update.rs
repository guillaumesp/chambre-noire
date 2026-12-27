//! Requests about updates, away from the interface thread.
use super::{Event, Out};
use crate::update::install::{Folder, Staged, stage};
use crate::update::{Failure, Offer, Setup};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub enum News {
    Checked { asked: bool, result: Result<Option<Offer>, Failure> },
    Progress { id: u64, done: u64, total: u64 },
    Staged { id: u64, result: Result<Staged, Failure> },
}

pub fn check(setup: Setup, asked: bool, out: &Out) {
    let out = out.clone();
    let _ = std::thread::Builder::new().name("version".into()).spawn(move || {
        let result = setup.check();
        out.send(Event::Update(News::Checked { asked, result }));
    });
}

pub fn download(setup: Setup, folder: Folder, id: u64, cancel: Arc<AtomicBool>, out: &Out) {
    let out = out.clone();
    let _ = std::thread::Builder::new().name("mise a jour".into()).spawn(move || {
        let mut last = None;
        let result = stage(&setup, &folder, &mut |done, total| {
            let percent = done * 100 / total.max(1);
            if last != Some(percent) {
                last = Some(percent);
                out.send(Event::Update(News::Progress { id, done, total }));
            }
            !cancel.load(Ordering::Relaxed)
        });
        out.send(Event::Update(News::Staged { id, result }));
    });
}
