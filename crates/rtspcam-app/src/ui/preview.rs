//! The live pictures: a worker thread takes the newest picture of every stream on show (the
//! selected one, or the grid's open page), scales each to the size it is shown at and converts
//! it to RGBA, then hands the finished images to the UI thread.
//!
//! The UI thread never touches the pipeline or does pixel work: it only swaps in images that
//! are ready. At most one batch of images is on its way to the UI at a time, so a busy UI is
//! never queued up with stale pictures. One stream is drawn at about a camera's display rate;
//! several share the worker and are drawn less often, and at the size of a grid tile, which
//! also lets the decoder make smaller pictures when nothing else needs large ones.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtspcam_core::FitMode;
use rtspcam_engine::Preview;
use rtspcam_pipeline::scale::nv12_to_rgba;
use rtspcam_pipeline::{Frame, Matrix, Scaler};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use uuid::Uuid;

/// How often the worker looks for a new picture of a single stream (about the display rate
/// of a camera).
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// The same for several streams at once (the grid): about 12 pictures a second each.
const GRID_INTERVAL: Duration = Duration::from_millis(80);

/// A stream's new picture, or `None` when it has stopped having one.
pub(crate) type Picture = (Uuid, Option<SharedPixelBuffer<Rgba8Pixel>>);

#[derive(Default)]
struct Shared {
    /// The streams on show. Dropping a [`Preview`] releases an on-demand stream.
    slots: Mutex<Vec<(Uuid, Arc<Preview>)>>,
    /// The size each picture is shown at, in physical pixels.
    target: Mutex<(u32, u32)>,
    /// Bumped whenever the set of streams changes, so late pictures for the old set are
    /// thrown away.
    generation: AtomicU64,
    /// A batch of images is on its way to the UI thread.
    pending: AtomicBool,
    stop: AtomicBool,
}

impl Shared {
    fn slots(&self) -> Vec<(Uuid, Arc<Preview>)> {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Owns the preview worker. Dropping it stops the worker.
pub(crate) struct PreviewFeed {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl PreviewFeed {
    /// Starts the worker. `deliver` is called on the UI thread with each batch of pictures.
    pub(crate) fn start(deliver: impl Fn(Vec<Picture>) + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let deliver: Arc<Deliver> = Arc::new(deliver);
        let thread = thread::Builder::new()
            .name("preview".into())
            .spawn(move || run(&worker, &deliver))
            .map_err(|e| tracing::error!(error = %e, "could not start the preview"))
            .ok();
        Self { shared, thread }
    }

    /// Shows the streams `wanted` instead of whatever was shown, and returns whether that
    /// changed anything. Streams already on show stay open (an on-demand stream doesn't
    /// reconnect); the others are opened with `open`, which may fail (the camera doesn't
    /// exist yet), in which case the next call tries again.
    pub(crate) fn show(&self, wanted: &[Uuid], open: impl Fn(Uuid) -> Option<Preview>) -> bool {
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut old = std::mem::take(&mut *slots);
        let before: Vec<Uuid> = old.iter().map(|(id, _)| *id).collect();
        for &id in wanted {
            let slot = match old.iter().position(|(have, _)| *have == id) {
                Some(i) => Some(old.swap_remove(i)),
                None => open(id).map(|preview| (id, Arc::new(preview))),
            };
            slots.extend(slot);
        }
        let changed = !slots.iter().map(|(id, _)| id).eq(before.iter());
        if changed {
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
        }
        changed
    }

    /// The size each picture is shown at, in physical pixels.
    pub(crate) fn set_target(&self, width: u32, height: u32) {
        *self
            .shared
            .target
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = (width, height);
    }
}

impl Drop for PreviewFeed {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.show(&[], |_| None);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Deliver = dyn Fn(Vec<Picture>) + Send + Sync;

fn run(shared: &Arc<Shared>, deliver: &Arc<Deliver>) {
    let mut scaler = Scaler::new();
    let mut rgba = Vec::new();
    // The picture last converted for each stream, and for which set of streams and size.
    let mut last: HashMap<Uuid, Arc<Frame>> = HashMap::new();
    let mut seen = (0, (0, 0));
    let mut interval = FRAME_INTERVAL;
    while !shared.stop.load(Ordering::SeqCst) {
        thread::sleep(interval);
        if shared.pending.load(Ordering::SeqCst) {
            continue; // the UI hasn't taken the last batch yet
        }
        let generation = shared.generation.load(Ordering::SeqCst);
        let slots = shared.slots();
        let target = *shared.target.lock().unwrap_or_else(PoisonError::into_inner);
        interval = if slots.len() > 1 {
            GRID_INTERVAL
        } else {
            FRAME_INTERVAL
        };
        if seen != (generation, target) {
            // Another set of streams or another size: draw every picture again.
            seen = (generation, target);
            last.clear();
        }

        let mut batch = Vec::new();
        for (id, preview) in &slots {
            let Some(frame) = preview.latest_for(target.0, target.1) else {
                // Nothing to show: clear the picture once.
                if last.remove(id).is_some() {
                    batch.push((*id, None));
                }
                continue;
            };
            if last.get(id).is_some_and(|f| Arc::ptr_eq(f, &frame)) {
                continue;
            }
            let Some((w, h)) = fit_within(frame.width(), frame.height(), target) else {
                continue; // the place for the picture isn't laid out yet
            };
            let scaled = scaler.scale(&frame, w, h, FitMode::Stretch);
            nv12_to_rgba(&scaled, Matrix::for_frame(&frame), &mut rgba);
            let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
            buffer.make_mut_bytes().copy_from_slice(&rgba);
            last.insert(*id, frame);
            batch.push((*id, Some(buffer)));
        }
        drop(slots);
        if !batch.is_empty() {
            send(shared, deliver, generation, batch);
        }
    }
}

/// Hands pictures to the UI thread, unless the set of streams changed in the meantime.
fn send(shared: &Arc<Shared>, deliver: &Arc<Deliver>, generation: u64, batch: Vec<Picture>) {
    shared.pending.store(true, Ordering::SeqCst);
    let (shared, deliver) = (shared.clone(), deliver.clone());
    let sent = slint::invoke_from_event_loop(move || {
        shared.pending.store(false, Ordering::SeqCst);
        if shared.generation.load(Ordering::SeqCst) == generation {
            deliver(batch);
        }
    });
    if sent.is_err() {
        // The event loop has ended: the app is quitting, and `pending` stays set.
        tracing::debug!("the UI has gone; the preview stops delivering");
    }
}

/// The largest even size with the picture's shape that fits in `target`, or `None` while the
/// target is empty.
pub(crate) fn fit_within(width: u32, height: u32, target: (u32, u32)) -> Option<(u32, u32)> {
    let (tw, th) = target;
    if width == 0 || height == 0 || tw < 2 || th < 2 {
        return None;
    }
    let scale = f64::min(
        f64::from(tw) / f64::from(width),
        f64::from(th) / f64::from(height),
    );
    let w = ((f64::from(width) * scale) as u32).max(2) & !1;
    let h = ((f64::from(height) * scale) as u32).max(2) & !1;
    Some((w, h))
}

/// A frame as an image at most `max` pixels in size (for thumbnails). Any thread.
pub(crate) fn thumbnail(frame: &Frame, max: (u32, u32)) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let (w, h) = fit_within(frame.width(), frame.height(), max)?;
    let scaled = Scaler::new().scale(frame, w, h, FitMode::Stretch);
    let mut rgba = Vec::new();
    nv12_to_rgba(&scaled, Matrix::for_frame(frame), &mut rgba);
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    buffer.make_mut_bytes().copy_from_slice(&rgba);
    Some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_shape_inside_the_box() {
        assert_eq!(fit_within(1920, 1080, (480, 270)), Some((480, 270)));
        assert_eq!(fit_within(2304, 1296, (960, 600)), Some((960, 540)));
        // Portrait (a rotated camera) is pillarboxed.
        assert_eq!(fit_within(720, 1280, (480, 270)), Some((150, 270)));
        assert_eq!(fit_within(1280, 720, (0, 0)), None);
        assert_eq!(fit_within(0, 720, (480, 270)), None);
    }

    #[test]
    fn thumbnails_are_rgba_of_the_right_size() {
        let buffer = thumbnail(&Frame::black(640, 480), (112, 63)).unwrap();
        assert_eq!((buffer.width(), buffer.height()), (84, 62));
        assert!(buffer.as_slice().iter().all(|p| p.r < 5 && p.a == 255));
    }
}
