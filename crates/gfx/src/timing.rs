//! GPU time of each render pass of a frame ([`crate::Graphics::set_pass_timing`]): where a
//! frame's time goes, pass by pass, measured on the GPU's own clock.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Most passes of a frame that are timed; later ones are not.
const MAX_PASSES: u32 = 128;

/// The GPU time of one render pass, from [`crate::Graphics::take_pass_timings`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct PassTiming {
    /// The label of the pass: the toolkit's (`mesh.pass`, `shadow.pass`, `hdr.tonemap`, ...)
    /// or the one given to `CustomPass::begin_render_pass` and the like.
    pub label: String,
    /// When the pass began, in milliseconds after the frame's first timed pass began.
    pub start_ms: f32,
    /// How long the pass took, in milliseconds. A multisample resolve at its end counts.
    pub duration_ms: f32,
}

impl PassTiming {
    /// The timing of a pass `label` that began `start_ms` into the frame and took `duration_ms`.
    pub fn new(label: impl Into<String>, start_ms: f32, duration_ms: f32) -> Self {
        Self {
            label: label.into(),
            start_ms,
            duration_ms,
        }
    }
}

/// How far the readings of the measured frame are.
#[derive(Copy, Clone, PartialEq, Eq)]
enum State {
    /// No readings on their way: the next frame is measured.
    Idle,
    /// The frame's passes are being recorded.
    Recording,
    /// The frame was submitted with a copy of the readings.
    Submitted,
    /// The copy is being mapped.
    Mapping,
}

/// The query set and buffers of a timer that is on.
struct Queries {
    set: wgpu::QuerySet,
    /// Where the readings are resolved to.
    resolved: wgpu::Buffer,
    /// A copy of them the CPU can map.
    readable: wgpu::Buffer,
}

/// Times the render passes of one frame at a time, without ever waiting for the GPU: while
/// the readings of a frame are on their way back, the frames in between are not measured.
pub(crate) struct PassTimer {
    /// `Some` while timing is on.
    queries: Option<Queries>,
    state: Cell<State>,
    /// Labels of the passes recorded so far in the measured frame, two queries each.
    labels: RefCell<Vec<String>>,
    /// Set by the map callback when `readable` can be read.
    mapped: Arc<AtomicBool>,
    /// The latest complete frame, until it is taken.
    latest: Option<Vec<PassTiming>>,
}

impl Default for PassTimer {
    /// A timer that is off.
    fn default() -> Self {
        Self {
            queries: None,
            state: Cell::new(State::Idle),
            labels: RefCell::default(),
            mapped: Arc::default(),
            latest: None,
        }
    }
}

impl PassTimer {
    /// Turn timing on or off. Returns whether it is on: never without
    /// `wgpu::Features::TIMESTAMP_QUERY` on the device.
    pub fn set_enabled(&mut self, device: &wgpu::Device, on: bool) -> bool {
        if !on || !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            *self = Self::default();
            return false;
        }
        if self.queries.is_none() {
            let buffer = |usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("pass_timer"),
                    size: u64::from(MAX_PASSES) * 16,
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            };
            self.queries = Some(Queries {
                set: device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("pass_timer"),
                    ty: wgpu::QueryType::Timestamp,
                    count: MAX_PASSES * 2,
                }),
                resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
                readable: buffer(wgpu::BufferUsages::MAP_READ),
            });
        }
        true
    }

    /// Start a frame: it is measured if timing is on and no readings are on their way.
    pub fn begin_frame(&mut self) {
        // `Recording` still: the last frame was dropped before it was presented.
        let free = matches!(self.state.get(), State::Idle | State::Recording);
        if self.queries.is_some() && free {
            self.labels.get_mut().clear();
            self.state.set(State::Recording);
        }
    }

    /// The timestamp writes for a pass called `label`, for
    /// `wgpu::RenderPassDescriptor::timestamp_writes`; `None` when this frame is not measured.
    pub fn writes(&self, label: &str) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let queries = self.queries.as_ref()?;
        if self.state.get() != State::Recording {
            return None;
        }
        let mut labels = self.labels.borrow_mut();
        let pass = u32::try_from(labels.len())
            .ok()
            .filter(|n| *n < MAX_PASSES)?;
        labels.push(label.to_owned());
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &queries.set,
            beginning_of_pass_write_index: Some(pass * 2),
            end_of_pass_write_index: Some(pass * 2 + 1),
        })
    }

    /// Before the frame's last submit: copy the readings to where the CPU can map them.
    pub fn end_frame(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(queries) = &self.queries else {
            return;
        };
        if self.state.get() != State::Recording {
            return;
        }
        let count = self.labels.get_mut().len() as u32 * 2;
        if count == 0 {
            self.state.set(State::Idle);
            return;
        }
        encoder.resolve_query_set(&queries.set, 0..count, &queries.resolved, 0);
        let bytes = u64::from(count) * 8;
        encoder.copy_buffer_to_buffer(&queries.resolved, 0, &queries.readable, 0, bytes);
        self.state.set(State::Submitted);
    }

    /// After the frame's last submit: ask for the readings, and take them once they are there.
    pub fn collect(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some(queries) = &self.queries else {
            return;
        };
        if self.state.get() == State::Submitted {
            self.state.set(State::Mapping);
            let mapped = Arc::clone(&self.mapped);
            queries
                .readable
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    if result.is_ok() {
                        mapped.store(true, Ordering::Release);
                    }
                });
        }
        if self.state.get() != State::Mapping {
            return;
        }
        // Lets the callback run natively; the browser runs it by itself.
        let _ = device.poll(wgpu::PollType::Poll);
        if !self.mapped.swap(false, Ordering::Acquire) {
            return;
        }
        let labels = self.labels.get_mut();
        if let Ok(view) = queries.readable.slice(..).get_mapped_range() {
            let (ticks, _) = view.as_chunks::<8>();
            let ticks: Vec<u64> = ticks.iter().map(|b| u64::from_le_bytes(*b)).collect();
            self.latest = Some(timings(labels, &ticks, queue.get_timestamp_period()));
        }
        queries.readable.unmap();
        self.state.set(State::Idle);
    }

    /// The passes of the latest measured frame, once.
    pub fn take(&mut self) -> Option<Vec<PassTiming>> {
        self.latest.take()
    }
}

/// The timings of the passes called `labels` from their begin and end `ticks`, `period`
/// nanoseconds each.
fn timings(labels: &[String], ticks: &[u64], period: f32) -> Vec<PassTiming> {
    let first = ticks.first().copied().unwrap_or(0);
    let ms = |from: u64, to: u64| to.saturating_sub(from) as f32 * period / 1e6;
    labels
        .iter()
        .zip(ticks.as_chunks::<2>().0)
        .map(|(label, [begin, end])| PassTiming {
            label: label.clone(),
            start_ms: ms(first, *begin),
            duration_ms: ms(*begin, *end),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timings_are_relative_to_the_first_pass() {
        let labels = ["a".to_owned(), "b".to_owned()];
        // Ticks of 500 ns: a runs 1 ms, then b starts 0.5 ms later and runs 2 ms.
        let ticks = [10_000, 12_000, 13_000, 17_000];
        let got = timings(&labels, &ticks, 500.0);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].start_ms, got[0].duration_ms), (0.0, 1.0));
        assert_eq!((got[1].start_ms, got[1].duration_ms), (1.5, 2.0));
        assert_eq!(got[1].label, "b");
    }

    #[test]
    fn a_timer_that_is_off_hands_out_nothing() {
        let mut timer = PassTimer::default();
        timer.begin_frame();
        assert!(timer.writes("pass").is_none());
        assert!(timer.take().is_none());
    }
}
