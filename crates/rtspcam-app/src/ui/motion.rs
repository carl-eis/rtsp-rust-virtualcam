//! Motion mode: finding motion in a camera's pictures, and choosing which camera to show.
//!
//! Detection compares the brightness of each new picture with the previous one looked at, on
//! a coarse grid of cells. A cell has changed when its average brightness moved by more than a
//! few levels (after taking out any change of the whole picture, such as the camera adjusting
//! its exposure or switching to night vision); the picture shows motion when enough cells
//! have changed in two looks in a row. The camera's sensitivity sets how many cells are enough
//! and how much a cell must change.
//!
//! [`Switcher`] then decides which camera the Motion view shows: it stays on a camera while it
//! moves and for a while after (the hold), and for at least a minimum time after switching.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use uuid::Uuid;

/// The grid the picture is reduced to.
const COLUMNS: usize = 32;
const ROWS: usize = 18;
/// Pixels skipped between the ones averaged, along both directions: a cell is still averaged
/// over dozens of pixels, at a fraction of the work.
const STEP: usize = 2;
/// Looks in a row that must find change before it counts as motion (one look can be a
/// glitch: a damaged picture, a key frame, a flash).
const STREAK: u32 = 2;

/// Finds motion in one camera's pictures.
#[derive(Debug, Default)]
pub(crate) struct Detector {
    /// The previous look's cell averages, and the picture size they came from.
    previous: Vec<f32>,
    size: (usize, usize),
    /// Looks in a row that found change.
    streak: u32,
}

impl Detector {
    /// Looks at a picture's brightness plane (`width` x `height`, one byte a pixel) and
    /// returns whether the camera shows motion. `sensitivity` is 1 to 100.
    pub(crate) fn look(&mut self, y: &[u8], width: usize, height: usize, sensitivity: u8) -> bool {
        let Some(cells) = cell_averages(y, width, height) else {
            self.reset();
            return false;
        };
        if self.size != (width, height) || self.previous.len() != cells.len() {
            // The first picture, or another size: nothing to compare with yet.
            self.size = (width, height);
            self.previous = cells;
            self.streak = 0;
            return false;
        }
        let share = changed_share(&self.previous, &cells, cell_threshold(sensitivity));
        self.previous = cells;
        if share >= area_threshold(sensitivity) {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 0;
        }
        self.streak >= STREAK
    }

    /// Forgets the pictures seen (the camera stopped sending them).
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The average brightness of each cell of the [`COLUMNS`] x [`ROWS`] grid, or `None` when the
/// picture is too small or the plane is short.
fn cell_averages(y: &[u8], width: usize, height: usize) -> Option<Vec<f32>> {
    if width < COLUMNS || height < ROWS || y.len() < width * height {
        return None;
    }
    let mut sums = vec![0u32; COLUMNS * ROWS];
    let mut counts = vec![0u32; COLUMNS * ROWS];
    for row in (0..height).step_by(STEP) {
        let cell_row = row * ROWS / height;
        let line = &y[row * width..(row + 1) * width];
        for column in (0..width).step_by(STEP) {
            let cell = cell_row * COLUMNS + column * COLUMNS / width;
            sums[cell] += u32::from(line[column]);
            counts[cell] += 1;
        }
    }
    Some(
        sums.iter()
            .zip(&counts)
            .map(|(&sum, &count)| sum as f32 / count.max(1) as f32)
            .collect(),
    )
}

/// The share (0 to 1) of cells whose brightness changed by more than `threshold` levels,
/// after taking out the change of the whole picture.
fn changed_share(before: &[f32], after: &[f32], threshold: f32) -> f32 {
    if before.is_empty() || before.len() != after.len() {
        return 0.0;
    }
    let n = before.len() as f32;
    let overall = after.iter().zip(before).map(|(a, b)| a - b).sum::<f32>() / n;
    let changed = after
        .iter()
        .zip(before)
        .filter(|(a, b)| (*a - *b - overall).abs() > threshold)
        .count();
    changed as f32 / n
}

/// How many brightness levels a cell must change by: 18 at the lowest sensitivity, 6 at the
/// highest.
fn cell_threshold(sensitivity: u8) -> f32 {
    let s = f32::from(sensitivity.clamp(1, 100) - 1) / 99.0;
    18.0 - 12.0 * s
}

/// The share of cells that must change: 8 % at the lowest sensitivity, 0.15 % (one of the
/// 576 cells) at the highest, evenly spaced on a log scale. The default (50) needs about 1 %,
/// six cells: a person crossing a garden seen whole.
fn area_threshold(sensitivity: u8) -> f32 {
    let s = f32::from(sensitivity.clamp(1, 100) - 1) / 99.0;
    0.08 * (0.0015f32 / 0.08).powf(s)
}

/// Chooses the camera the Motion view shows.
#[derive(Debug, Default)]
pub(crate) struct Switcher {
    /// The camera on show, and since when.
    current: Option<(Uuid, Instant)>,
    /// When each camera last showed motion.
    last_motion: HashMap<Uuid, Instant>,
    /// When each camera now moving started to.
    moving_since: HashMap<Uuid, Instant>,
}

impl Switcher {
    /// The camera on show.
    pub(crate) fn current(&self) -> Option<Uuid> {
        self.current.map(|(id, _)| id)
    }

    /// Shows `id` from `now` (it was picked by hand, or nothing was on show). Picking the
    /// camera already on show changes nothing.
    pub(crate) fn show(&mut self, id: Uuid, now: Instant) {
        if self.current() != Some(id) {
            self.current = Some((id, now));
        }
    }

    /// Whether `id` is moving now.
    pub(crate) fn is_moving(&self, id: Uuid) -> bool {
        self.moving_since.contains_key(&id)
    }

    /// When `id` last showed motion.
    pub(crate) fn last_motion(&self, id: Uuid) -> Option<Instant> {
        self.last_motion.get(&id).copied()
    }

    /// Takes in which cameras are moving now (`moving`: the watched cameras, in the rail's
    /// order, each with whether it moves) and returns the camera to switch to, if any.
    pub(crate) fn update(
        &mut self,
        now: Instant,
        moving: &[(Uuid, bool)],
        hold: Duration,
        min: Duration,
    ) -> Option<Uuid> {
        for &(id, is_moving) in moving {
            if is_moving {
                self.last_motion.insert(id, now);
                self.moving_since.entry(id).or_insert(now);
            } else {
                self.moving_since.remove(&id);
            }
        }
        // Cameras no longer watched.
        let watched: HashSet<Uuid> = moving.iter().map(|(id, _)| *id).collect();
        self.moving_since.retain(|id, _| watched.contains(id));
        self.last_motion.retain(|id, _| watched.contains(id));

        let Some((current, since)) = self.current else {
            // Nothing on show yet: the first camera that moves, or the first watched one.
            let first = moving
                .iter()
                .find(|(_, m)| *m)
                .or_else(|| moving.first())
                .map(|(id, _)| *id)?;
            self.current = Some((first, now));
            return Some(first);
        };
        if self.is_moving(current) || now.saturating_duration_since(since) < min {
            return None;
        }
        // Motion seen on this camera since it came on show holds it there for a while.
        if let Some(last) = self.last_motion(current).filter(|last| *last >= since)
            && now.saturating_duration_since(last) < hold
        {
            return None;
        }
        // The camera that has been moving the longest; the rail's order breaks ties.
        let next = moving
            .iter()
            .filter(|(id, m)| *m && *id != current)
            .filter_map(|(id, _)| Some((*id, *self.moving_since.get(id)?)))
            .min_by_key(|(_, started)| *started)
            .map(|(id, _)| id)?;
        self.current = Some((next, now));
        Some(next)
    }
}

/// "Motion now", "Last motion 12 s ago" and the like, for the camera on show.
pub(crate) fn last_motion_text(moving: bool, last: Option<Instant>, now: Instant) -> String {
    if moving {
        return "Motion now".to_owned();
    }
    let Some(last) = last else {
        return "No motion yet".to_owned();
    };
    let secs = now.saturating_duration_since(last).as_secs();
    let ago = match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        _ => format!("{} h", secs / 3600),
    };
    format!("Last motion {ago} ago")
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 180;

    /// A grey picture with a bright square of `size` pixels at `x`.
    fn picture(base: u8, square: Option<(usize, usize)>) -> Vec<u8> {
        let mut y = vec![base; W * H];
        if let Some((x, size)) = square {
            for row in 40..40 + size {
                for column in x..x + size {
                    y[row * W + column] = 230;
                }
            }
        }
        y
    }

    #[test]
    fn a_still_picture_is_not_motion() {
        let mut d = Detector::default();
        for _ in 0..5 {
            assert!(!d.look(&picture(100, None), W, H, 100));
        }
    }

    #[test]
    fn a_moving_object_is_motion_after_two_looks() {
        let mut d = Detector::default();
        assert!(!d.look(&picture(100, Some((10, 40))), W, H, 50));
        assert!(!d.look(&picture(100, Some((60, 40))), W, H, 50));
        assert!(d.look(&picture(100, Some((110, 40))), W, H, 50));
        assert!(d.look(&picture(100, Some((160, 40))), W, H, 50));
        // It stops.
        assert!(!d.look(&picture(100, Some((160, 40))), W, H, 50));
    }

    #[test]
    fn noise_is_not_motion() {
        // Sensor and compression noise: every pixel off by up to 8 levels, differently in
        // every picture.
        let mut seed = 1u32;
        let mut noisy = || {
            picture(100, None)
                .into_iter()
                .map(|p| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    p + (seed >> 28) as u8
                })
                .collect::<Vec<u8>>()
        };
        let mut d = Detector::default();
        for _ in 0..6 {
            assert!(!d.look(&noisy(), W, H, 100));
        }
    }

    #[test]
    fn the_whole_picture_brightening_is_not_motion() {
        let mut d = Detector::default();
        for base in [60, 90, 120, 150, 180] {
            assert!(!d.look(&picture(base, None), W, H, 100));
        }
    }

    #[test]
    fn sensitivity_decides_how_small_a_change_counts() {
        // A 12-pixel square moving: about 1 % of the cells change.
        let looks = |sensitivity| {
            let mut d = Detector::default();
            (0..4).any(|i| d.look(&picture(100, Some((20 + i * 40, 12))), W, H, sensitivity))
        };
        assert!(looks(100));
        assert!(!looks(1));
    }

    #[test]
    fn another_size_starts_over() {
        let mut d = Detector::default();
        d.look(&picture(100, None), W, H, 100);
        assert!(!d.look(&vec![200; 640 * 360], 640, 360, 100));
        assert!(!d.look(&[0; 10], 5, 2, 100));
    }

    fn ids() -> (Uuid, Uuid, Uuid) {
        (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4())
    }

    const HOLD: Duration = Duration::from_secs(10);
    const MIN: Duration = Duration::from_secs(3);

    #[test]
    fn starts_on_the_first_watched_camera() {
        let (a, b, _) = ids();
        let mut s = Switcher::default();
        let t = Instant::now();
        assert_eq!(s.update(t, &[(a, false), (b, false)], HOLD, MIN), Some(a));
        assert_eq!(s.current(), Some(a));
        assert_eq!(s.update(t, &[], HOLD, MIN), None);
    }

    #[test]
    fn switches_to_motion_and_holds_after_it_stops() {
        let (a, b, c) = ids();
        let mut s = Switcher::default();
        let t = Instant::now();
        let at = |secs: u64| t + Duration::from_secs(secs);
        s.show(a, t);
        // B moves: after the minimum time on A, B is shown.
        assert_eq!(s.update(at(1), &[(a, false), (b, true)], HOLD, MIN), None);
        assert_eq!(
            s.update(at(3), &[(a, false), (b, true)], HOLD, MIN),
            Some(b)
        );
        // B keeps moving: C's motion waits.
        assert_eq!(
            s.update(at(8), &[(a, false), (b, true), (c, true)], HOLD, MIN),
            None
        );
        // B was last seen moving at 8 s; the hold keeps it on show until 18 s.
        assert_eq!(
            s.update(at(9), &[(a, false), (b, false), (c, true)], HOLD, MIN),
            None
        );
        assert_eq!(
            s.update(at(17), &[(a, false), (b, false), (c, true)], HOLD, MIN),
            None
        );
        assert_eq!(
            s.update(at(18), &[(a, false), (b, false), (c, true)], HOLD, MIN),
            Some(c)
        );
        assert_eq!(s.last_motion(b), Some(at(8)));
    }

    #[test]
    fn stays_on_the_last_camera_when_nothing_moves() {
        let (a, b, _) = ids();
        let mut s = Switcher::default();
        let t = Instant::now();
        s.show(a, t);
        for secs in [5, 60, 600] {
            let now = t + Duration::from_secs(secs);
            assert_eq!(s.update(now, &[(a, false), (b, false)], HOLD, MIN), None);
        }
        assert_eq!(s.current(), Some(a));
    }

    #[test]
    fn the_camera_moving_longest_goes_first() {
        let (a, b, c) = ids();
        let mut s = Switcher::default();
        let t = Instant::now();
        s.show(a, t);
        s.update(t, &[(a, false), (b, false), (c, true)], HOLD, MIN);
        let later = t + Duration::from_secs(1);
        s.update(later, &[(a, false), (b, true), (c, true)], HOLD, MIN);
        let now = t + MIN;
        assert_eq!(
            s.update(now, &[(a, false), (b, true), (c, true)], HOLD, MIN),
            Some(c)
        );
    }

    #[test]
    fn a_camera_picked_by_hand_stays_for_the_minimum_time() {
        let (a, b, _) = ids();
        let mut s = Switcher::default();
        let t = Instant::now();
        s.show(a, t);
        s.show(b, t + Duration::from_secs(20));
        assert_eq!(
            s.update(
                t + Duration::from_secs(21),
                &[(a, true), (b, false)],
                HOLD,
                MIN
            ),
            None
        );
        assert_eq!(
            s.update(
                t + Duration::from_secs(23),
                &[(a, true), (b, false)],
                HOLD,
                MIN
            ),
            Some(a)
        );
    }

    #[test]
    fn last_motion_wording() {
        let t = Instant::now();
        let ago = |secs| Some(t - Duration::from_secs(secs));
        assert_eq!(last_motion_text(true, ago(0), t), "Motion now");
        assert_eq!(last_motion_text(false, None, t), "No motion yet");
        assert_eq!(last_motion_text(false, ago(12), t), "Last motion 12 s ago");
        assert_eq!(
            last_motion_text(false, ago(125), t),
            "Last motion 2 min ago"
        );
        assert_eq!(last_motion_text(false, ago(7300), t), "Last motion 2 h ago");
    }
}
