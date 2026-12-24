//! Pause, cancel and limit running work.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::util::locks::{hold, hold_until, hold_while};

const CHUNK: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// The user cancelled it.
    Stopped,
    /// The server works, but not for this file.
    BadFile(String),
    Failed(String),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Trouble::Stopped => out.write_str("cancelled"),
            Trouble::BadFile(reason) | Trouble::Failed(reason) => out.write_str(reason),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transfer {
    Downloading,
    Paused,
    Reconnecting,
    /// For one of the slots.
    Waiting,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub state: Transfer,
    pub done: u64,
    pub total: Option<u64>,
    /// Bytes a second.
    pub speed: f64,
    /// Seconds until the next attempt.
    pub wait: u64,
}

/// Pause, cancel and limits, which can all change while an update runs.
///
/// Downloads that run side by side each have a `child`: it pauses and stops on
/// its own, while the speed limit and the number of slots are shared.
#[derive(Clone)]
pub struct Control(Arc<Shared>);

struct Shared {
    parent: Option<Control>,
    children: Mutex<Vec<Control>>,
    slots: Mutex<Option<Arc<Slots>>>,
    holding: AtomicBool,
    cores: AtomicU64,
    limit: AtomicU64,
    /// When the next bytes fit the limit.
    next: Mutex<Option<Instant>>,
    going: Mutex<Going>,
    changed: Condvar,
}

#[derive(Default)]
struct Going {
    paused: bool,
    stopped: bool,
}

impl Default for Control {
    fn default() -> Self {
        Control::new(0, 0)
    }
}

impl Control {
    /// `limit`: bytes per second over all connections, `cores`: for each build
    /// step. 0 is none for both.
    pub fn new(limit: u64, cores: u64) -> Self {
        Control::made(limit, cores, None)
    }

    fn made(limit: u64, cores: u64, parent: Option<Control>) -> Self {
        Control(Arc::new(Shared {
            slots: Mutex::new(parent.as_ref().and_then(|parent| hold(&parent.0.slots).clone())),
            parent,
            children: Default::default(),
            holding: Default::default(),
            cores: cores.into(),
            limit: limit.into(),
            next: Default::default(),
            going: Default::default(),
            changed: Default::default(),
        }))
    }

    pub fn child(&self) -> Control {
        let made = Control::made(0, 0, Some(self.clone()));
        hold(&self.0.children).push(made.clone());
        if self.stopped() {
            made.stop();
        }
        made
    }

    pub fn children(&self) -> Vec<Control> {
        hold(&self.0.children).clone()
    }

    /// From now on only so many children download at a time.
    pub fn share_slots(&self, count: usize) {
        *hold(&self.0.slots) = Some(Arc::new(Slots::new(count)));
    }

    pub fn limit(&self) -> u64 {
        self.0.limit.load(SeqCst)
    }

    pub fn set_limit(&self, limit: u64) {
        self.0.limit.store(limit, SeqCst);
    }

    pub fn cores(&self) -> u64 {
        self.0.cores.load(SeqCst)
    }

    pub fn set_cores(&self, cores: u64) {
        self.0.cores.store(cores, SeqCst);
    }

    /// Take one of the slots, when their number is limited.
    pub fn enter(&self, on_wait: impl FnOnce()) -> Result<(), Trouble> {
        let slots = hold(&self.0.slots).clone();
        if let Some(slots) = slots
            && !self.0.holding.load(SeqCst)
        {
            slots.take(self, on_wait)?;
            self.0.holding.store(true, SeqCst);
        }
        Ok(())
    }

    pub fn leave(&self) {
        let slots = hold(&self.0.slots).clone();
        if let Some(slots) = slots
            && self.0.holding.swap(false, SeqCst)
        {
            slots.give();
        }
    }

    pub fn paused(&self) -> bool {
        hold(&self.0.going).paused
    }

    pub fn stopped(&self) -> bool {
        hold(&self.0.going).stopped
    }

    fn change(&self, change: impl FnOnce(&mut Going)) {
        change(&mut hold(&self.0.going));
        self.0.changed.notify_all();
    }

    pub fn pause(&self) {
        // One that was cancelled never waits again.
        self.change(|going| going.paused = !going.stopped);
    }

    pub fn resume(&self) {
        self.change(|going| going.paused = false);
    }

    pub fn stop(&self) {
        self.change(|going| *going = Going { paused: false, stopped: true });
        for child in self.children() {
            child.stop();
        }
    }

    pub fn check(&self) -> Result<(), Trouble> {
        if self.stopped() { Err(Trouble::Stopped) } else { Ok(()) }
    }

    /// Until it is resumed or stopped.
    pub fn wait_while_paused(&self) {
        drop(hold_while(&self.0.changed, hold(&self.0.going), |going| going.paused));
    }

    /// Wait, but not longer than until it is stopped.
    pub fn sleep(&self, time: Duration) {
        drop(hold_until(&self.0.changed, hold(&self.0.going), time, |going| !going.stopped));
    }

    /// How much to read at once: small when slow, so progress stays smooth.
    pub fn chunk(&self) -> u64 {
        if let Some(parent) = &self.0.parent {
            return parent.chunk();
        }
        match self.limit() {
            0 => CHUNK,
            limit => (limit / 8).clamp(1024, CHUNK),
        }
    }

    /// Wait until `size` more bytes fit the limit.
    pub fn throttle(&self, size: u64) {
        let mut top = self;
        while let Some(parent) = &top.0.parent {
            top = parent;
        }
        let limit = top.limit();
        if limit == 0 {
            return;
        }
        let now = Instant::now();
        let start = {
            let mut next = hold(&top.0.next);
            let start = next.map_or(now, |next| next.max(now));
            *next = Some(start + Duration::from_secs_f64(size as f64 / limit as f64));
            start
        };
        if start > now {
            self.sleep(start - now);
        }
    }
}

/// A number of places, given out in the order they were asked for.
struct Slots {
    /// How many are free, and who waits.
    places: Mutex<(usize, VecDeque<Control>)>,
    changed: Condvar,
}

impl Slots {
    fn new(count: usize) -> Self {
        Slots { places: Mutex::new((count, VecDeque::new())), changed: Condvar::new() }
    }

    fn take(&self, control: &Control, on_wait: impl FnOnce()) -> Result<(), Trouble> {
        let same = |other: &Control| Arc::ptr_eq(&other.0, &control.0);
        let turn = |places: &(usize, VecDeque<Control>)| places.0 > 0 && places.1.front().is_some_and(same);
        let mut places = hold(&self.places);
        places.1.push_back(control.clone());
        if !turn(&places) {
            on_wait();
        }
        while !turn(&places) && !control.stopped() {
            // Being cancelled wakes nobody here, so look from time to time.
            places = hold_until(&self.changed, places, Duration::from_millis(200), |_| true);
        }
        places.1.retain(|other| !same(other));
        let result = control.check();
        if result.is_ok() {
            places.0 -= 1;
        }
        self.changed.notify_all();
        result
    }

    fn give(&self) {
        hold(&self.places).0 += 1;
        self.changed.notify_all();
    }
}

/// Speed over the last few seconds.
#[derive(Default)]
pub struct Meter {
    samples: VecDeque<(Instant, u64)>,
}

impl Meter {
    const WINDOW: Duration = Duration::from_secs(4);

    pub fn add(&mut self, size: u64) {
        self.samples.push_back((Instant::now(), size));
    }

    pub fn speed(&mut self) -> f64 {
        let now = Instant::now();
        while self.samples.front().is_some_and(|(when, _)| now - *when > Self::WINDOW) {
            self.samples.pop_front();
        }
        let Some((first, _)) = self.samples.front() else { return 0.0 };
        let size: u64 = self.samples.iter().map(|(_, size)| size).sum();
        size as f64 / (now - *first).as_secs_f64().max(0.5)
    }
}
