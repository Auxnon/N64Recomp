//! Virtual time: a clock that only moves when the game waits, and the events due on it.
//!
//! The game's own code takes no time, except a little for each call that could be part of a
//! polling loop ([`VirtualTime::spend`]), so a loop that waits for the clock ends. When every
//! game thread is waiting, the runtime takes the next event ([`VirtualTime::next`]), which moves
//! the clock to its time. Events due at the same time run in the order they were scheduled.

use std::collections::BTreeMap;

/// The CPU counter's rate, which `osGetCount` and `osGetTime` count in.
pub const TICKS_PER_SECOND: u64 = 46_875_000;
/// One video interrupt (60 a second; divides exactly).
pub const TICKS_PER_VI: u64 = TICKS_PER_SECOND / 60;

pub const fn micros(us: u64) -> u64 {
    us * TICKS_PER_SECOND / 1_000_000
}

/// Something that happens at a set time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    /// The video interrupt that ends frame `n` (the first is 0).
    Vi(u64),
    /// The RSP finished a task.
    Sp,
    /// The RDP finished graphics task number `n`.
    Dp(u64),
    /// The `OSTimer` at this guest address fires.
    Timer(i32),
}

/// The clock and its events. All of it is game state: [`VirtualTime::save`] and
/// [`VirtualTime::load`] move it between machines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtualTime {
    now: u64,
    next_sequence: u64,
    /// By time, then by the order scheduled.
    events: BTreeMap<(u64, u64), Event>,
    /// Subtracted from the clock for `osGetTime` (`osSetTime`).
    time_offset: u64,
}

impl VirtualTime {
    pub const fn new() -> Self {
        Self {
            now: 0,
            next_sequence: 0,
            events: BTreeMap::new(),
            time_offset: 0,
        }
    }

    /// The CPU counter.
    pub fn now(&self) -> u64 {
        self.now
    }

    /// `osGetTime`.
    pub fn time(&self) -> u64 {
        self.now.wrapping_sub(self.time_offset)
    }

    /// `osSetTime`.
    pub fn set_time(&mut self, time: u64) {
        self.time_offset = self.now.wrapping_sub(time);
    }

    /// Moves the clock on by `ticks` of game code.
    pub fn spend(&mut self, ticks: u64) {
        self.now += ticks;
    }

    /// Schedules `event` for `delay` ticks from now.
    pub fn schedule(&mut self, delay: u64, event: Event) {
        self.schedule_at(self.now.saturating_add(delay), event);
    }

    pub fn schedule_at(&mut self, time: u64, event: Event) {
        self.events.insert((time, self.next_sequence), event);
        self.next_sequence += 1;
    }

    /// Takes the timer at `timer` off, if it was set.
    pub fn cancel_timer(&mut self, timer: i32) {
        self.events.retain(|_, event| *event != Event::Timer(timer));
    }

    /// The next event if it is due by now.
    pub fn due(&mut self) -> Option<Event> {
        self.due_by(self.now)
    }

    /// The next event if it is due by `time`; the clock moves to it.
    pub fn due_by(&mut self, time: u64) -> Option<Event> {
        let (&(at, _), _) = self.events.first_key_value()?;
        if at > time { None } else { self.next() }
    }

    /// The next event; the clock moves to its time. `None` when nothing is scheduled, which
    /// can't happen once the video interrupts are.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Event> {
        let ((at, _), event) = self.events.pop_first()?;
        self.now = self.now.max(at);
        Some(event)
    }

    /// Moves the clock to `time` if it isn't there yet (a wait that ran out).
    pub fn advance_to(&mut self, time: u64) {
        self.now = self.now.max(time);
    }

    /// The whole state as words.
    pub fn save(&self) -> Vec<u64> {
        let mut words = vec![self.now, self.next_sequence, self.time_offset];
        for (&(time, sequence), &event) in &self.events {
            let (kind, value) = match event {
                Event::Vi(n) => (0, n),
                Event::Sp => (1, 0),
                Event::Dp(n) => (2, n),
                Event::Timer(t) => (3, u64::from(t as u32)),
            };
            words.extend([time, sequence, kind, value]);
        }
        words
    }

    /// The state [`VirtualTime::save`] gave, or `None` if `words` isn't one.
    pub fn load(words: &[u64]) -> Option<Self> {
        let (&[now, next_sequence, time_offset], events) = words.split_first_chunk::<3>()?;
        let (events, []) = events.as_chunks::<4>() else {
            return None;
        };
        let events = events
            .iter()
            .map(|&[time, sequence, kind, value]| {
                let event = match kind {
                    0 => Event::Vi(value),
                    1 => Event::Sp,
                    2 => Event::Dp(value),
                    3 => Event::Timer(u32::try_from(value).ok()? as i32),
                    _ => return None,
                };
                Some(((time, sequence), event))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            now,
            next_sequence,
            events,
            time_offset,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_run_by_time_then_by_the_order_scheduled() {
        let mut t = VirtualTime::new();
        t.schedule(200, Event::Sp);
        t.schedule(100, Event::Dp(1));
        t.schedule(100, Event::Timer(-5));
        t.schedule(100, Event::Vi(0));
        assert_eq!(t.due(), None);
        assert_eq!(t.next(), Some(Event::Dp(1)));
        assert_eq!(t.now(), 100);
        assert_eq!(t.due(), Some(Event::Timer(-5)));
        assert_eq!(t.due(), Some(Event::Vi(0)));
        assert_eq!(t.due(), None);
        assert_eq!(t.due_by(199), None);
        assert_eq!(t.due_by(200), Some(Event::Sp));
        assert_eq!((t.now(), t.next()), (200, None));
    }

    #[test]
    fn a_late_event_does_not_move_the_clock_back() {
        let mut t = VirtualTime::new();
        t.schedule(10, Event::Sp);
        t.spend(50);
        assert_eq!(t.due(), Some(Event::Sp));
        assert_eq!(t.now(), 50);
    }

    #[test]
    fn cancelling_a_timer_leaves_the_others() {
        let mut t = VirtualTime::new();
        t.schedule(1, Event::Timer(8));
        t.schedule(2, Event::Timer(16));
        t.schedule(3, Event::Timer(8));
        t.cancel_timer(8);
        assert_eq!(t.next(), Some(Event::Timer(16)));
        assert_eq!(t.next(), None);
    }

    #[test]
    fn set_time_moves_the_time_and_not_the_counter() {
        let mut t = VirtualTime::new();
        t.spend(1000);
        t.set_time(5);
        t.spend(10);
        assert_eq!((t.now(), t.time()), (1010, 15));
    }

    #[test]
    fn the_state_survives_saving() {
        let mut t = VirtualTime::new();
        t.spend(7);
        t.set_time(1 << 40);
        for (delay, event) in [
            (3, Event::Vi(u64::MAX)),
            (3, Event::Sp),
            (1, Event::Dp(9)),
            (4, Event::Timer(0x8012_3456_u32 as i32)),
        ] {
            t.schedule(delay, event);
        }
        let words = t.save();
        assert_eq!(VirtualTime::load(&words), Some(t));
        assert_eq!(VirtualTime::load(&words[..words.len() - 1]), None);
        assert_eq!(VirtualTime::load(&words[..2]), None);
    }

    #[test]
    fn a_video_interrupt_is_a_whole_number_of_ticks() {
        assert_eq!(TICKS_PER_VI * 60, TICKS_PER_SECOND);
    }
}
