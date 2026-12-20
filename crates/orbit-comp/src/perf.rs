// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Frame timing statistics, logged after every burst of frames.
//!
//! A burst is a run of consecutive VBlanks (an animation, a drag, a client
//! that redraws). When the output goes idle the burst is summarised in the
//! log: frame count, slowest render, longest VBlank interval and how many
//! VBlanks were missed. This is how jank is measured instead of guessed.
//!
//! Every frame is split into its parts: work on the main thread between
//! two frames (layout, painting decorations, importing client buffers) and
//! the render pass itself (building elements, compositing, frame callbacks,
//! handing the frame to the display). The part that made a frame slow is
//! named in the log and can be read over IPC (`orbitctl perf`).

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::Serialize;
use tracing::{debug, info};

/// One kind of main thread work that is accounted to the next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Arranging windows and sending configures.
    Layout,
    /// Painting window frames on the CPU.
    Decoration,
    /// Handling surface commits, including the import of their buffers.
    Commit,
    /// Assembling the render elements of an output.
    Build,
    /// Damage tracking and drawing.
    Composite,
    /// Frame callbacks and scan-out bookkeeping.
    Post,
    /// Queueing the frame for the next VBlank.
    Submit,
}

/// Times (microseconds) and upload sizes (bytes) of one frame, or sums and
/// maxima over many frames.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Parts {
    pub layout_us: u64,
    pub decoration_us: u64,
    pub commit_us: u64,
    pub build_us: u64,
    pub composite_us: u64,
    pub post_us: u64,
    pub submit_us: u64,
    /// Pixel data handed to the renderer: damaged areas of client buffers
    /// and freshly painted decoration or background buffers.
    pub upload_bytes: u64,
    /// CPU time the main thread really got for all the parts above. Much
    /// less than their sum means it waited: for the CPU on a busy machine,
    /// or for the kernel and the GPU.
    pub cpu_us: u64,
}

impl Parts {
    fn slot(&mut self, part: Part) -> &mut u64 {
        match part {
            Part::Layout => &mut self.layout_us,
            Part::Decoration => &mut self.decoration_us,
            Part::Commit => &mut self.commit_us,
            Part::Build => &mut self.build_us,
            Part::Composite => &mut self.composite_us,
            Part::Post => &mut self.post_us,
            Part::Submit => &mut self.submit_us,
        }
    }

    /// The render pass: everything between starting a redraw and having
    /// queued the frame.
    pub fn render_us(&self) -> u64 {
        self.build_us + self.composite_us + self.post_us + self.submit_us
    }

    /// Main thread work before the render pass.
    pub fn prepare_us(&self) -> u64 {
        self.layout_us + self.decoration_us + self.commit_us
    }

    pub fn total_us(&self) -> u64 {
        self.render_us() + self.prepare_us()
    }

    fn add(&mut self, other: &Parts) {
        self.layout_us += other.layout_us;
        self.decoration_us += other.decoration_us;
        self.commit_us += other.commit_us;
        self.build_us += other.build_us;
        self.composite_us += other.composite_us;
        self.post_us += other.post_us;
        self.submit_us += other.submit_us;
        self.upload_bytes += other.upload_bytes;
        self.cpu_us += other.cpu_us;
    }

    fn max(&mut self, other: &Parts) {
        self.layout_us = self.layout_us.max(other.layout_us);
        self.decoration_us = self.decoration_us.max(other.decoration_us);
        self.commit_us = self.commit_us.max(other.commit_us);
        self.build_us = self.build_us.max(other.build_us);
        self.composite_us = self.composite_us.max(other.composite_us);
        self.post_us = self.post_us.max(other.post_us);
        self.submit_us = self.submit_us.max(other.submit_us);
        self.upload_bytes = self.upload_bytes.max(other.upload_bytes);
        self.cpu_us = self.cpu_us.max(other.cpu_us);
    }
}

thread_local! {
    // The compositor is single threaded; the work of the main thread since
    // the last frame is collected here, because the places that do it
    // (decoration painting, commit handlers) have no handle on the
    // statistics.
    static PENDING: Cell<Parts> = const { Cell::new(Parts {
        layout_us: 0,
        decoration_us: 0,
        commit_us: 0,
        build_us: 0,
        composite_us: 0,
        post_us: 0,
        submit_us: 0,
        upload_bytes: 0,
        cpu_us: 0,
    }) };
}

thread_local! {
    // Time spent in scopes nested inside the running ones, one entry per
    // open scope.
    static NESTED: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Accounts the time until it is dropped to one part of the next frame.
/// Scopes nest: the time of an inner scope is not counted for the outer
/// one, so the parts of a frame add up to the time really spent.
#[must_use = "the scope measures until it is dropped"]
pub struct Scope {
    part: Part,
    started: Instant,
    cpu_started: Duration,
}

/// CPU time used by the calling thread so far.
fn thread_cpu_time() -> Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(
        t.tv_sec.max(0) as u64,
        t.tv_nsec.clamp(0, 999_999_999) as u32,
    )
}

impl Scope {
    pub fn new(part: Part) -> Self {
        let outermost = NESTED.with(|n| {
            let mut n = n.borrow_mut();
            n.push(0);
            n.len() == 1
        });
        Self {
            part,
            started: Instant::now(),
            // Only the outermost scope asks the kernel; inner ones are
            // covered by it.
            cpu_started: if outermost {
                thread_cpu_time()
            } else {
                Duration::ZERO
            },
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let took = self.started.elapsed();
        let total = took.as_micros() as u64;
        let (inner, outermost) = NESTED.with(|n| {
            let mut n = n.borrow_mut();
            let inner = n.pop().unwrap_or(0);
            if let Some(parent) = n.last_mut() {
                *parent += total;
            }
            (inner, n.is_empty())
        });
        let cpu = if outermost {
            thread_cpu_time()
                .saturating_sub(self.cpu_started)
                .as_micros() as u64
        } else {
            0
        };
        PENDING.with(|p| {
            let mut parts = p.get();
            parts.cpu_us += cpu;
            *parts.slot(self.part) += total.saturating_sub(inner);
            p.set(parts);
        });
        if took > Duration::from_millis(2) {
            debug!(
                what = ?self.part,
                ms = format!("{:.2}", took.as_secs_f64() * 1000.0),
                "slow main thread work"
            );
        }
    }
}

/// Account pixel data handed to the renderer to the next frame.
pub fn note_upload(bytes: u64) {
    PENDING.with(|p| {
        let mut parts = p.get();
        parts.upload_bytes += bytes;
        p.set(parts);
    });
}

fn take_pending() -> Parts {
    PENDING.with(|p| p.replace(Parts::default()))
}

/// Summary of one burst, as logged and as reported over IPC.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BurstReport {
    pub output: String,
    /// Frames that reached the screen.
    pub frames: u32,
    /// Render passes (some find no damage and show nothing).
    pub renders: u32,
    pub missed: u32,
    pub max_interval_ms: f64,
    pub avg_render_ms: f64,
    pub max_render_ms: f64,
    /// Sums over all frames of the burst.
    pub sum: Parts,
    /// Per part the largest value of a single frame.
    pub max: Parts,
    /// The frame with the most main thread work.
    pub worst: Parts,
}

#[derive(Debug, Default, Clone)]
struct Burst {
    last_vblank: Option<Instant>,
    /// The last VBlank started the next frame right away, so the following
    /// VBlank is expected one refresh later.
    expect_next: bool,
    frames: u32,
    missed: u32,
    max_interval: Duration,
    renders: u32,
    sum: Parts,
    max: Parts,
    worst: Parts,
    max_render_us: u64,
}

impl Burst {
    fn report(&self, output: &str) -> BurstReport {
        let ms = |us: u64| us as f64 / 1000.0;
        BurstReport {
            output: output.to_owned(),
            frames: self.frames,
            renders: self.renders,
            missed: self.missed,
            max_interval_ms: self.max_interval.as_secs_f64() * 1000.0,
            avg_render_ms: ms(self.sum.render_us()) / f64::from(self.renders.max(1)),
            max_render_ms: ms(self.max_render_us),
            sum: self.sum,
            max: self.max,
            worst: self.worst,
        }
    }
}

/// How many burst reports are kept for IPC.
const KEPT: usize = 256;

#[derive(Debug, Default)]
pub struct FrameStats {
    bursts: HashMap<String, Burst>,
    recent: VecDeque<BurstReport>,
}

impl FrameStats {
    /// A render pass of `output` ended: everything noted since the previous
    /// pass (its own parts and the main thread work before it) forms the
    /// record of this frame.
    pub fn rendered(&mut self, output: &str) {
        self.record(output, take_pending());
    }

    fn record(&mut self, output: &str, parts: Parts) {
        let b = self.bursts.entry(output.to_owned()).or_default();
        b.renders += 1;
        b.sum.add(&parts);
        b.max.max(&parts);
        b.max_render_us = b.max_render_us.max(parts.render_us());
        if parts.total_us() > b.worst.total_us() {
            b.worst = parts;
        }
    }

    /// A frame reached the screen. `continues` says whether the next frame
    /// was started right away (an animation runs or something asked for a
    /// redraw meanwhile). In that case the next VBlank must follow one
    /// refresh later; an interval longer than 1.5 refresh periods counts as
    /// missed VBlanks. Without it a gap only means nothing changed.
    pub fn vblank(&mut self, output: &str, refresh: Duration, continues: bool) {
        let now = Instant::now();
        let b = self.bursts.entry(output.to_owned()).or_default();
        if let Some(last) = b.last_vblank {
            let interval = now.duration_since(last);
            // A gap of several frames means the burst ended earlier.
            if interval > refresh * 6 && !b.expect_next {
                let report = b.report(output);
                *b = Burst::default();
                self.finish(report);
                let b = self.bursts.entry(output.to_owned()).or_default();
                b.frames = 1;
                b.last_vblank = Some(now);
                b.expect_next = continues;
                return;
            }
            b.max_interval = b.max_interval.max(interval);
            if b.expect_next && interval > refresh * 3 / 2 {
                debug!(
                    output,
                    interval_ms = format!("{:.1}", interval.as_secs_f64() * 1000.0),
                    "missed vblank"
                );
                b.missed += missed_between(interval, refresh);
            }
        }
        b.frames += 1;
        b.last_vblank = Some(now);
        b.expect_next = continues;
    }

    /// The render pass queued no frame, so no VBlank will follow it.
    pub fn not_submitted(&mut self, output: &str) {
        if let Some(b) = self.bursts.get_mut(output) {
            b.expect_next = false;
        }
    }

    /// Close the running bursts and return the recent reports, oldest
    /// first. With `reset` the list starts empty afterwards.
    pub fn reports(&mut self, reset: bool) -> Vec<BurstReport> {
        let open: Vec<BurstReport> = self
            .bursts
            .iter()
            .filter(|(_, b)| b.frames > 0 || b.renders > 0)
            .map(|(name, b)| b.report(name))
            .collect();
        self.bursts.clear();
        for report in open {
            self.finish(report);
        }
        let out: Vec<BurstReport> = self.recent.iter().cloned().collect();
        if reset {
            self.recent.clear();
        }
        out
    }

    fn finish(&mut self, r: BurstReport) {
        if r.frames == 0 {
            return;
        }
        if self.recent.len() == KEPT {
            self.recent.pop_front();
        }
        self.recent.push_back(r.clone());
        // Single frames (a blinking cursor, a clock) are not worth a line.
        if r.frames < 3 {
            return;
        }
        let ms = |us: u64| format!("{:.2}", us as f64 / 1000.0);
        let worst = format!(
            "layout={} deco={} commit={} build={} composite={} post={} submit={} cpu={} upload_kib={}",
            ms(r.worst.layout_us),
            ms(r.worst.decoration_us),
            ms(r.worst.commit_us),
            ms(r.worst.build_us),
            ms(r.worst.composite_us),
            ms(r.worst.post_us),
            ms(r.worst.submit_us),
            ms(r.worst.cpu_us),
            r.worst.upload_bytes / 1024,
        );
        if r.missed == 0 {
            debug!(
                output = %r.output,
                frames = r.frames,
                max_render_ms = format!("{:.2}", r.max_render_ms),
                avg_render_ms = format!("{:.2}", r.avg_render_ms),
                worst,
                "frame burst"
            );
        } else {
            info!(
                output = %r.output,
                frames = r.frames,
                missed = r.missed,
                max_interval_ms = format!("{:.1}", r.max_interval_ms),
                max_render_ms = format!("{:.2}", r.max_render_ms),
                avg_render_ms = format!("{:.2}", r.avg_render_ms),
                worst,
                "frame burst"
            );
        }
    }
}

/// VBlanks without a new frame in an interval between two frames.
fn missed_between(interval: Duration, refresh: Duration) -> u32 {
    let periods = (interval.as_secs_f64() / refresh.as_secs_f64().max(1e-6)).round();
    (periods as u32).saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFRESH: Duration = Duration::from_micros(16_667);

    #[test]
    fn missed_vblanks_are_whole_periods() {
        assert_eq!(missed_between(Duration::from_millis(17), REFRESH), 0);
        assert_eq!(missed_between(Duration::from_millis(33), REFRESH), 1);
        assert_eq!(missed_between(Duration::from_millis(86), REFRESH), 4);
        assert_eq!(missed_between(Duration::ZERO, REFRESH), 0);
    }

    #[test]
    fn pending_work_is_added_to_the_next_frame_only() {
        // A preemption in a real scope could make this frame longer
        // than the synthetic 300 us frame below.
        PENDING.with(|p| {
            p.set(Parts {
                layout_us: 25,
                ..Parts::default()
            })
        });
        note_upload(4096);
        let mut stats = FrameStats::default();
        stats.rendered("A");
        stats.record(
            "A",
            Parts {
                build_us: 100,
                composite_us: 200,
                ..Parts::default()
            },
        );
        stats.record(
            "A",
            Parts {
                build_us: 50,
                ..Parts::default()
            },
        );
        for _ in 0..3 {
            stats.vblank("A", REFRESH, false);
        }
        let reports = stats.reports(true);
        assert_eq!(reports.len(), 1);
        let r = &reports[0];
        assert_eq!((r.frames, r.renders, r.missed), (3, 3, 0));
        assert_eq!(r.sum.upload_bytes, 4096);
        assert_eq!(r.sum.layout_us, 25);
        assert_eq!(take_pending().layout_us, 0);
        assert_eq!(r.sum.build_us, 150);
        assert_eq!(r.max.build_us, 100);
        assert_eq!(r.worst.composite_us, 200);
        assert_eq!(r.max_render_ms, 0.3);
        assert!(stats.reports(false).is_empty());
    }

    #[test]
    fn nested_scopes_do_not_count_twice() {
        let _ = take_pending();
        {
            let _outer = Scope::new(Part::Commit);
            std::thread::sleep(Duration::from_millis(2));
            {
                let _inner = Scope::new(Part::Layout);
                std::thread::sleep(Duration::from_millis(6));
            }
        }
        let parts = take_pending();
        assert!(parts.layout_us >= 6_000);
        assert!(parts.commit_us >= 2_000 && parts.commit_us < parts.layout_us);
        // Sleeping takes no CPU time.
        assert!(parts.cpu_us < 4_000);
    }

    #[test]
    fn a_late_frame_counts_only_when_one_was_expected() {
        let mut stats = FrameStats::default();
        stats.vblank("A", REFRESH, true);
        std::thread::sleep(REFRESH * 3);
        // Expected one refresh later, came about three later.
        stats.vblank("A", REFRESH, false);
        std::thread::sleep(REFRESH * 3);
        // Nothing was pending: the gap is idle time, not a miss.
        stats.vblank("A", REFRESH, false);
        let reports = stats.reports(true);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].missed >= 1 && reports[0].missed <= 3);
    }

    #[test]
    fn a_pass_without_a_frame_expects_no_vblank() {
        let mut stats = FrameStats::default();
        stats.vblank("A", REFRESH, true);
        stats.not_submitted("A");
        std::thread::sleep(REFRESH * 3);
        stats.vblank("A", REFRESH, false);
        stats.vblank("A", REFRESH, false);
        assert_eq!(stats.reports(true)[0].missed, 0);
    }

    #[test]
    fn nothing_is_reported_without_frames() {
        let mut stats = FrameStats::default();
        assert!(stats.reports(true).is_empty());
        stats.vblank("A", REFRESH, false);
        assert_eq!(stats.reports(true).len(), 1);
    }
}
