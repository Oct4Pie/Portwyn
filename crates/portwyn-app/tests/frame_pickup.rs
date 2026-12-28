//! Frames from Linux to the Mac's display with the real pacer: three
//! drawables, three shared slots, and jitter that is the same in every run.

use portwyn_app::frame_pacing::{FramePacer, PacedFrame};
use std::collections::VecDeque;

/// Flush in Linux to a frame waiting for Home.
const TRANSPORT: f64 = 0.001_5;
/// Until macOS can show a finished copy.
const PATH: f64 = 0.017_4;
const SLOTS: usize = 3;
const DRAWABLES: usize = 3;
const SECONDS: f64 = 180.0;
const SETTLE: f64 = 20.0;

#[derive(Clone, Copy, PartialEq)]
enum Pickup {
    /// Timer at the display's rate, except 26-64 fps on a 120 Hz display.
    Old,
    New,
    /// As `New`, but nothing shortens the queue.
    NoSkip,
}

#[derive(Clone, Copy)]
struct Screen {
    hz: f64,
    /// Steps in which a refresh can start later. `ProMotion` has two.
    steps: u32,
    /// Refreshes macOS takes longer from the 60th second on.
    later: f64,
    /// Refreshes a frame can take longer at random.
    jitter: f64,
}

impl Screen {
    const fn new(hz: f64, steps: u32) -> Self {
        Self {
            hz,
            steps,
            later: 0.0,
            jitter: 0.0,
        }
    }

    /// Refreshes until macOS can show a finished copy.
    fn path(&self, now: f64, noise: &mut Noise) -> f64 {
        let later = if now > 60.0 { self.later } else { 0.0 };
        PATH * self.hz + later + self.jitter * noise.next()
    }
}

#[derive(Debug)]
struct Outcome {
    /// Linux flush to display, in milliseconds.
    mean: f64,
    p95: f64,
    worst: f64,
    /// Per minute: refreshes that needed a new picture and had none, and
    /// frames never shown.
    repeats: f64,
    drops: f64,
    /// Percent of pictures shown for an uneven number of refreshes.
    uneven: f64,
}

struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        f64::from(u32::try_from(self.0 >> 40).unwrap()) / f64::from(1_u32 << 24)
    }
}

struct Path {
    screen: Screen,
    noise: Noise,
    mode: Pickup,
    pacer: FramePacer,
    broker: VecDeque<f64>,
    held: Option<(f64, f64)>,
    in_flight: VecDeque<(f64, PacedFrame)>,
    presented: Vec<(PacedFrame, f64)>,
    waiting: bool,
    woken: bool,
    send_at: f64,
    last_shown: f64,
    commits: VecDeque<f64>,
    shown: Vec<(f64, f64)>,
    lost: Vec<f64>,
}

impl Path {
    fn picks_up_on_arrival(&mut self, now: f64) -> bool {
        if self.mode != Pickup::Old {
            return self.pacer.prefers_frame_wake(now, self.woken);
        }
        let (Some(first), Some(last)) = (self.commits.front(), self.commits.back()) else {
            return false;
        };
        let fps = 16.0 / (last - first);
        self.commits.len() == 17
            && (self.screen.hz - 120.0).abs() < 1.2
            && (26.0..=64.0).contains(&fps)
    }

    fn commit(&mut self, now: f64, flushed: f64) {
        let frame = self.pacer.plan(now).from_source(flushed);
        let at = frame.present_at(&self.pacer);
        if self.commits.len() == 17 {
            self.commits.pop_front();
        }
        self.commits.push_back(now);
        let period = 1.0 / self.screen.hz;
        let step = period / f64::from(self.screen.steps);
        let ready = now + self.screen.path(now, &mut self.noise) * period;
        let requested = at.map_or(0.0, |at| (at / step).ceil() * step + period);
        let earliest = ready.max(requested).max(self.last_shown + period);
        let shown = (earliest / step - 1e-6).ceil() * step;
        self.last_shown = shown;
        self.in_flight.push_back((shown, frame));
        self.shown.push((flushed, shown));
    }

    fn full(&self, now: f64) -> bool {
        self.in_flight.len() >= DRAWABLES || self.mode == Pickup::New && self.pacer.wait(now) > 0.0
    }

    /// As `poll` in `presentation_host.rs`.
    fn poll(&mut self, now: f64) {
        for (frame, at) in self.presented.drain(..) {
            self.pacer.presented(&frame, at);
        }
        let mut full = self.full(now);
        self.waiting |= full;
        let newest = |path: &Self| path.mode == Pickup::New && path.pacer.takes_newest();
        if full && !newest(self) {
            return;
        }
        let mut fresh = false;
        for index in 0..3 {
            let flushed = if let Some(flushed) = self.broker.pop_front() {
                if let Some((old, _)) = self.held.take() {
                    self.lost.push(old);
                }
                fresh = true;
                if self.mode == Pickup::New && self.pacer.skip(flushed, self.woken) || full {
                    self.held = Some((flushed, now));
                    continue;
                }
                flushed
            } else {
                if index > 0 && (self.held.is_none() || !newest(self)) {
                    break;
                }
                if full || fresh && !newest(self) {
                    break;
                }
                let pacer = &self.pacer;
                let Some((flushed, _)) = self
                    .held
                    .take_if(|held| pacer.held_long_enough(held.1, now))
                else {
                    break;
                };
                flushed
            };
            self.commit(now, flushed);
            full = self.full(now);
            self.waiting |= full;
            if full && !newest(self) {
                break;
            }
        }
        self.woken = self.picks_up_on_arrival(now);
        self.send_at = if newest(self) && (self.held.is_some() || !self.broker.is_empty()) {
            self.waiting = true;
            // A timer is a little late.
            now + self.pacer.wait(now) + 0.000_5 * self.noise.next()
        } else {
            f64::INFINITY
        };
    }
}

/// `frames` are Linux flush times. The refresh interval is what macOS says.
fn run_frames(frames: &[f64], screen: Screen, mode: Pickup, seed: u64) -> Path {
    let mut noise = Noise(seed);
    let period = 1.0 / screen.hz;
    let mut path = Path {
        screen,
        noise: Noise(seed ^ 0x9e37),
        mode,
        pacer: FramePacer::new(),
        broker: VecDeque::new(),
        held: None,
        in_flight: VecDeque::new(),
        presented: Vec::new(),
        waiting: false,
        woken: false,
        send_at: f64::INFINITY,
        last_shown: 0.0,
        commits: VecDeque::new(),
        shown: Vec::new(),
        lost: Vec::new(),
    };
    path.pacer.set_refresh_interval(period);
    let mut arrivals: VecDeque<(f64, f64)> = frames
        .iter()
        .map(|at| (at + TRANSPORT + noise.next() * 0.000_8, *at))
        .collect();
    let end = frames.last().unwrap() + 0.2;
    let mut timer = 1.0 + noise.next() * period;
    loop {
        let arrival = arrivals.front().map_or(f64::INFINITY, |a| a.0);
        let returned = path
            .in_flight
            .front()
            .map_or(f64::INFINITY, |f| f.0 + 0.000_2);
        let now = arrival.min(returned).min(timer).min(path.send_at);
        if now > end {
            break;
        }
        if returned <= now {
            let (at, frame) = path.in_flight.pop_front().unwrap();
            path.presented.push((frame, at));
            if std::mem::take(&mut path.waiting) && mode != Pickup::Old {
                path.poll(now);
            }
        } else if path.send_at <= now {
            path.send_at = f64::INFINITY;
            // With every drawable out, the next to return wakes Home.
            if path.in_flight.len() < DRAWABLES {
                path.poll(now);
            }
        } else if arrival <= now {
            let (_, flushed) = arrivals.pop_front().unwrap();
            if path.broker.len() + usize::from(path.held.is_some()) >= SLOTS {
                path.lost.push(flushed);
            } else {
                path.broker.push_back(flushed);
            }
            if path.woken {
                path.poll(now);
            }
        } else {
            path.poll(now);
            timer += if path.woken {
                1.0 / 30.0
            } else {
                1.0 / screen.hz.round()
            };
        }
    }
    path
}

fn outcome(frames: &[f64], path: &Path) -> Outcome {
    let from = frames[0] + SETTLE;
    let to = frames.last().unwrap() - 1.0;
    let period = 1.0 / path.screen.hz;
    let shown: Vec<_> = path
        .shown
        .iter()
        .filter(|(at, _)| (from..to).contains(at))
        .collect();
    let mut lag: Vec<f64> = shown.iter().map(|(at, seen)| (seen - at) * 1e3).collect();
    lag.sort_unstable_by(f64::total_cmp);
    let count = |n: usize| f64::from(u32::try_from(n).unwrap());
    let minutes = (to - from) / 60.0;
    let fps = count(frames.len() - 1) / (frames.last().unwrap() - frames[0]);
    let ratio = (path.screen.hz / fps).max(1.0);
    let (low, high) = ((ratio + 0.01).floor(), (ratio - 0.01).ceil());
    let gaps: Vec<f64> = shown
        .windows(2)
        .map(|pair| (pair[1].1 - pair[0].1) / period)
        .collect();
    let extra = gaps.iter().map(|gap| (gap - high).max(0.0)).sum::<f64>();
    let uneven = gaps
        .iter()
        .filter(|gap| **gap < low - 0.1 || **gap > high + 0.1)
        .count();
    let lost = path
        .lost
        .iter()
        .filter(|at| (from..to).contains(*at))
        .count();
    Outcome {
        mean: lag.iter().sum::<f64>() / count(lag.len()),
        p95: lag[lag.len() * 95 / 100],
        worst: *lag.last().unwrap(),
        repeats: extra / minutes,
        drops: count(lost) / minutes,
        uneven: count(uneven) * 100.0 / count(gaps.len()),
    }
}

fn steady(fps: f64, screen: Screen, mode: Pickup, seed: u64) -> Outcome {
    let mut noise = Noise(seed ^ 0x5eed);
    let start = 1.0 + noise.next() / fps;
    let mut frames = Vec::new();
    let mut index = 0.0;
    while index / fps < SECONDS {
        frames.push(start + index / fps + noise.next() * 0.000_8);
        index += 1.0;
    }
    outcome(&frames, &run_frames(&frames, screen, mode, seed))
}

/// The mean over four clock phases.
fn average(fps: f64, screen: Screen, mode: Pickup) -> Outcome {
    let runs: Vec<_> = (1..=4)
        .map(|seed| steady(fps, screen, mode, seed))
        .collect();
    let mean = |value: fn(&Outcome) -> f64| runs.iter().map(value).sum::<f64>() / 4.0;
    Outcome {
        mean: mean(|o| o.mean),
        p95: mean(|o| o.p95),
        worst: mean(|o| o.worst),
        repeats: mean(|o| o.repeats),
        drops: mean(|o| o.drops),
        uneven: mean(|o| o.uneven),
    }
}

const SCREENS: [(&str, Screen); 7] = [
    ("59.94", Screen::new(59.94, 1)),
    ("60", Screen::new(60.0, 1)),
    ("75", Screen::new(75.0, 1)),
    ("120", Screen::new(120.0, 1)),
    ("144", Screen::new(144.0, 1)),
    ("119.88", Screen::new(119.88, 1)),
    ("ProMotion", Screen::new(120.0, 2)),
];

/// Run with `--nocapture` for the delay, repeats and drops before and after.
#[test]
fn every_rate_on_every_display_waits_less_than_one_extra_refresh() {
    std::thread::scope(|scope| {
        for (name, screen) in SCREENS {
            scope.spawn(move || {
                for fps in [40.0, 60.0, 90.0, 120.0] {
                    let old = average(fps, screen, Pickup::Old);
                    let new = average(fps, screen, Pickup::New);
                    for (label, o) in [("old", &old), ("new", &new)] {
                        println!(
                            "{name:9} Hz {fps:4} fps {label}: mean {:5.1} p95 {:5.1} worst {:5.1} ms, per minute {:.1} repeats {:.1} drops, {:.2}% uneven",
                            o.mean, o.p95, o.worst, o.repeats, o.drops, o.uneven
                        );
                    }
                    let refresh = 1_000.0 / screen.hz;
                    // The path itself, and at most a refresh and a half more.
                    let bound = (PATH + TRANSPORT) * 1e3 + 1.0 + 1.5 * refresh;
                    assert!(new.p95 <= bound, "{name} {fps}: {new:?}");
                    assert!(new.mean <= old.mean + 0.1, "{name} {fps}: {old:?} {new:?}");
                    // A fast game's frames are sent as late as possible, which
                    // now and then is too late.
                    let tries = if fps > screen.hz { FAST_REPEATS } else { 0.1 };
                    assert!(new.repeats <= old.repeats + tries, "{name} {fps}: {new:?}");
                    assert!(new.uneven <= old.uneven + 0.1, "{name} {fps}: {new:?}");
                    // Only the frames the display has no refresh for.
                    let excess = (fps - screen.hz).max(0.0) * 60.0;
                    assert!(new.drops <= excess + 1.0 + tries, "{name} {fps}: {new:?}");
                }
            });
        }
    });
}

fn flushes(count: u32, interval: f64) -> Vec<f64> {
    let mut noise = Noise(7);
    (0..count)
        .map(|i| 1.004 + f64::from(i) * interval + noise.next() * 0.000_8)
        .collect()
}

const SIXTY: Screen = Screen::new(60.0, 1);
/// Repeats a minute a game faster than the display may have.
const FAST_REPEATS: f64 = 5.0;

/// Frames a Linux desktop at `guest` Hz finishes for a game at `fps`.
fn on_linux_refreshes(fps: f64, guest: f64) -> Vec<f64> {
    flushes(20_000, 1.0 / fps)
        .into_iter()
        .take_while(|at| *at < SECONDS)
        .map(|at| (at * guest).ceil() / guest)
        .collect()
}

#[test]
fn a_fast_game_shows_a_new_picture_every_refresh_with_little_delay() {
    // Half of the game's own interval is lost on average before the display
    // has room.
    for (hz, fps) in [
        (60.0, 61.0),
        (60.0, 120.0),
        (60.0, 240.0),
        (75.0, 150.0),
        (120.0, 150.0),
        (120.0, 240.0),
    ] {
        let o = average(fps, Screen::new(hz, 1), Pickup::New);
        assert!(o.repeats < FAST_REPEATS, "{hz} {fps}: {o:?}");
        let bound = (PATH + 0.85 / hz) * 1e3;
        assert!(o.mean < bound, "{hz} {fps}: {o:?}");
    }
    let frames = on_linux_refreshes(90.0, 119.976);
    let o = outcome(
        &frames,
        &run_frames(&frames, Screen::new(75.0, 1), Pickup::New, 3),
    );
    assert!(o.repeats < FAST_REPEATS, "{o:?}");
}

#[test]
fn a_fast_game_follows_a_display_path_that_changes() {
    // Three drawables can't follow every refresh of a 120 Hz display if one
    // is out for longer than three of them.
    for (hz, later, jitter) in [
        (60.0, 1.0, 0.0),
        (75.0, 1.0, 0.0),
        (120.0, 0.6, 0.0),
        (60.0, 0.0, 1.0),
        (120.0, 0.0, 0.6),
    ] {
        let screen = Screen {
            later,
            jitter,
            ..Screen::new(hz, 1)
        };
        for fps in [1.25 * hz, 2.0 * hz] {
            let o = average(fps, screen, Pickup::New);
            assert!(o.repeats < FAST_REPEATS, "{hz} {fps} {later}: {o:?}");
            assert!(o.p95 * hz / 1e3 < 4.0, "{hz} {fps} {later}: {o:?}");
        }
    }
}

#[test]
fn a_hitch_does_not_leave_the_queue_full() {
    // Three frames come together after a stall and fill the drawables.
    let mut frames = flushes(3_600, 1.0 / 60.0);
    for i in 600..603 {
        frames[i] = frames[603] - 0.001 * f64::from(u8::try_from(603 - i).unwrap());
    }
    let new = outcome(&frames, &run_frames(&frames, SIXTY, Pickup::New, 3));
    let kept = outcome(&frames, &run_frames(&frames, SIXTY, Pickup::NoSkip, 3));
    assert!(kept.mean > new.mean + 16.0, "{kept:?} {new:?}");
    assert!(new.repeats < 0.1, "{new:?}");
}

/// A game at Linux's rate, starting with a hitch that fills every drawable.
fn after_a_hitch(guest: f64) -> Vec<f64> {
    let count = f64::from(20_000).min(SECONDS * guest);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let mut frames = flushes(count as u32, 1.0 / guest);
    for i in 200..203 {
        frames[i] = frames[203] - 0.001 * f64::from(u8::try_from(203 - i).unwrap());
    }
    frames
}

#[test]
fn a_game_at_the_displays_rate_waits_for_no_other_frame() {
    // Linux runs a little slower than a 60 Hz display, and a little faster
    // than one at 59.94 Hz.
    for (hz, guest) in [
        (59.94, 59.988),
        (60.0, 59.988),
        (75.0, 74.985),
        (120.0, 119.976),
        (119.88, 119.976),
    ] {
        let frames = after_a_hitch(guest);
        for seed in 1..=8 {
            let screen = Screen::new(hz, 1);
            let o = outcome(&frames, &run_frames(&frames, screen, Pickup::New, seed));
            // The path and up to one refresh of phase.
            let bound = (PATH + TRANSPORT + 1.35 / hz) * 1e3 + 1.0;
            assert!(o.p95 < bound, "{hz} {seed}: {o:?} {bound}");
            // One each time the clocks slip by a refresh, and now and then
            // another while jitter decides whether a frame is in time.
            let slips = (hz - guest).max(0.0) * 60.0;
            assert!(o.repeats < slips + 2.0, "{hz} {seed}: {o:?}");
        }
    }
}

#[test]
fn a_longer_display_path_costs_few_repeats() {
    for (hz, guest) in [(59.94, 59.988), (60.0, 59.988), (120.0, 119.976)] {
        let frames = after_a_hitch(guest);
        for (later, jitter) in [(0.3, 0.0), (0.6, 0.0), (0.0, 0.2), (0.0, 0.5)] {
            let screen = Screen {
                later,
                jitter,
                ..Screen::new(hz, 1)
            };
            for seed in 1..=8 {
                let o = outcome(&frames, &run_frames(&frames, screen, Pickup::New, seed));
                let slips = (hz - guest).max(0.0) * 60.0;
                assert!(
                    o.repeats < slips + 3.0,
                    "{hz} {later} {jitter} {seed}: {o:?}"
                );
            }
        }
    }
}

#[test]
fn the_last_picture_is_always_shown() {
    // Games on both sides of the display's rate, stopped at every phase.
    for (count, fps) in [(1_100, 60.06), (900, 90.0), (900, 120.0)] {
        for extra in 0..40 {
            let frames = flushes(count + extra, 1.0 / fps);
            let path = run_frames(&frames, SIXTY, Pickup::New, 5);
            let last = frames.last().unwrap();
            let shown = path.shown.last().unwrap();
            assert!((shown.0 - last).abs() < 1e-9, "{fps} {extra}");
            assert!(shown.1 - last < 0.12, "{fps} {extra}");
        }
    }
}

#[test]
fn a_steady_queue_free_game_loses_nothing() {
    for hz in [59.988, 60.0] {
        for seed in 1..=8 {
            let o = steady(hz, SIXTY, Pickup::New, seed);
            assert!(o.drops < 0.1, "{hz}: {o:?}");
        }
    }
}
