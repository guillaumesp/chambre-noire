//! What the application knows of its updates.
use crate::params::write_atomic;
use crate::update::install::{Message, Order, Pending, Place, Previous, Staged, Trial};
use crate::update::{Failure, Kind, Offer, Setup, Version};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Between two checks made without being asked, in milliseconds.
const EVERY: i64 = 24 * 3600 * 1000;

/// Kept from one start to the next, apart from the preferences.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// Time of the last request, whatever came of it.
    pub asked: i64,
    /// What came of it, in French, with the date.
    pub result: String,
    /// Only to be shown: installing asks again.
    pub offer: Option<Offer>,
    /// Not now: until the next check.
    pub later: bool,
    /// Not this one.
    pub ignored: Option<Version>,
}

impl Memory {
    pub fn path(config: &Path) -> PathBuf {
        config.join("mises-a-jour.json")
    }

    /// An unreadable file is as good as none.
    pub fn load(config: &Path) -> Memory {
        std::fs::read(Self::path(config)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, config: &Path) -> Result<()> {
        std::fs::create_dir_all(config)?;
        write_atomic(&Self::path(config), |t| Ok(std::fs::write(t, serde_json::to_vec_pretty(self)?)?))
    }

    /// A date to come is wrong: the clock was changed.
    pub fn is_due(&self, now: i64) -> bool {
        self.asked > now || now - self.asked >= EVERY
    }
}

/// How the application starts, as far as updates go.
pub struct Updating {
    pub setup: Result<Setup, Failure>,
    /// This is the first start of a new version.
    pub trial: Option<Trial>,
    pub message: Option<Message>,
    /// Lock of this window, see [`crate::update::install::window_lock`].
    pub window: Option<File>,
    /// What to do once the window is closed.
    pub pending: Pending,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Idle,
    /// Bytes received, and in all.
    Downloading(u64, u64),
    /// Waits for a click to restart.
    Ready,
    Failed(Failure),
    /// The window closes as soon as everything is saved.
    Restarting,
}

/// Without `setup`, there is no check at all: tests, and other uses of the interface.
pub struct Updates {
    pub setup: Option<Setup>,
    /// Why there is none.
    pub problem: Option<String>,
    pub memory: Memory,
    pub checking: bool,
    pub stage: Stage,
    pub staged: Option<Staged>,
    /// Installs or goes back, once the window is closed.
    pub order: Option<Order>,
    pub trial: Option<Trial>,
    pub window: Option<File>,
    /// All the notes of the new version are shown.
    pub notes: bool,
    pending: Pending,
    place: Option<Place>,
    /// Frames drawn since the library is open.
    drawn: u32,
    asking: bool,
    /// Changes at each download: the answers of a cancelled one are not for us.
    pub id: u64,
    pub cancel: Arc<AtomicBool>,
}

impl Updates {
    pub fn new(u: Option<Updating>, config: &Path) -> Updates {
        let mut memory = Memory::load(config);
        let (mut setup, mut problem, mut trial, mut window, mut pending) = (None, None, None, None, Pending::default());
        if let Some(u) = u {
            match u.setup {
                Ok(s) => {
                    memory.offer.take_if(|o| o.version <= s.current);
                    setup = Some(s);
                }
                Err(e) => problem = Some(e.message),
            }
            (trial, window, pending) = (u.trial, u.window, u.pending);
            if let Some(v) = u.message.and_then(|m| m.refused) {
                memory.ignored = Some(v);
                let _ = memory.save(config);
            }
        }
        Updates {
            setup,
            problem,
            memory,
            checking: false,
            stage: Stage::Idle,
            staged: None,
            order: None,
            trial,
            window,
            notes: false,
            pending,
            place: None,
            drawn: 0,
            asking: false,
            id: 0,
            cancel: Arc::default(),
        }
    }

    /// Whether the programs can be replaced here. Looked at once.
    pub fn place(&mut self) -> Option<Place> {
        let setup = self.setup.as_ref()?;
        Some(self.place.get_or_insert_with(|| Place::of(setup)).clone())
    }

    /// Same, without looking: a click on what was shown comes after.
    pub fn known_place(&self) -> Option<Place> {
        self.place.clone()
    }

    /// The version to go back to.
    pub fn previous(&mut self) -> Option<Previous> {
        match self.place()? {
            Place::Here(f) => f.previous(),
            _ => None,
        }
    }

    /// The new version to announce by itself.
    pub fn news(&self) -> Option<&Offer> {
        self.memory.offer.as_ref().filter(|o| !self.memory.later && self.memory.ignored != Some(o.version))
    }

    pub fn is_working(&self) -> bool {
        matches!(self.stage, Stage::Downloading(..) | Stage::Restarting)
    }

    /// Result of a check. Tells what to say when the user asked.
    pub fn checked(&mut self, result: Result<Option<Offer>, Failure>, asked: bool, now: i64) -> String {
        self.checking = false;
        let text = match result {
            Ok(Some(o)) => {
                let t = format!("La version {} est disponible.", o.version);
                if asked {
                    self.memory.ignored = None;
                }
                (self.memory.offer, self.memory.later) = (Some(o), false);
                t
            }
            Ok(None) => {
                self.memory.offer = None;
                "Vous avez la dernière version.".into()
            }
            Err(e) => {
                if e.kind == Kind::NothingPublished {
                    self.memory.offer = None;
                }
                e.message
            }
        };
        self.memory.result = format!("Vérifié le {} : {}", crate::catalog::local_date(now), text);
        text
    }

    /// Called at each frame. `ready`: the library is open; `failed`: it cannot be.
    pub fn observe(&mut self, ready: bool, failed: bool) {
        let Some(t) = &self.trial else { return };
        if failed != self.asking {
            t.asking(failed);
            self.asking = failed;
        }
        if ready && self.drawn >= 2 && t.confirm() {
            self.trial = None;
        }
    }

    pub fn drawn(&mut self) {
        self.drawn = self.drawn.saturating_add(1);
    }

    /// The window is closing for good.
    pub fn leave(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.staged = None; // releases the work folder
        if let Some(o) = self.order.take() {
            *self.pending.lock().unwrap() = Some(o);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_a_day_at_most() {
        let m = |asked| Memory { asked, ..Default::default() };
        let now = 1_000 * EVERY;
        assert!(Memory::default().is_due(now) && m(now - EVERY).is_due(now));
        assert!(!m(now).is_due(now) && !m(now - EVERY + 1).is_due(now));
        assert!(m(now + 1).is_due(now), "the clock went back");
    }
}
