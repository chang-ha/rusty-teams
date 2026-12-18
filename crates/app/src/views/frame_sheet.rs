//! Plays a multi-frame image by choosing its frame from an [`Animation`]: the view re-renders
//! at twice the frame rate instead of every display refresh, and keeps playing while the
//! window is inactive. gpui's `img`
//! instead redraws on every display refresh and stops while the window is inactive.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::*;

/// How often a [`frame_sheet`] plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Forever,
    /// This many times, then it rests on its first frame.
    Times(u32),
    /// Loop after loop for this long, then it rests on its first frame, as Teams plays a GIF
    /// for a set time.
    For(Duration),
}

/// The frames of `image`, each for its own delay, fitted into the element. An element with a
/// new `id` starts at the first frame.
pub fn frame_sheet(
    id: impl Into<ElementId>,
    image: Arc<RenderImage>,
    playback: Playback,
) -> AnyElement {
    let ends = frame_ends(&image);
    let period = ends.last().copied().unwrap_or_default();
    let shortest = (0..image.frame_count())
        .map(|index| shown_for(image.delay(index).into()))
        .min();
    let (Some(shortest), true) = (shortest, ends.len() > 1) else {
        return Frame { image, index: 0 }.into_any_element();
    };
    let length = play_length(period, playback);
    if length.is_zero() {
        return Frame { image, index: 0 }.into_any_element();
    }
    // A redraw comes one interval after the last plus the wait for the display, so sampling at
    // the frame rate would skip about one frame in five; twice that shows every frame.
    let animation = Animation::new(length).with_max_fps(2. / shortest.as_secs_f32());
    let animation = match playback {
        Playback::Forever => animation.repeat(),
        Playback::Times(_) | Playback::For(_) => animation,
    };
    Frame { image, index: 0 }
        .with_animation(id, animation, move |frame, delta| Frame {
            index: frame_index(&ends, playback, delta),
            ..frame
        })
        .into_any_element()
}

/// The first frame of `image`, fitted into the element: what a [`frame_sheet`] rests on.
pub fn still_frame(image: Arc<RenderImage>) -> AnyElement {
    Frame { image, index: 0 }.into_any_element()
}

/// How long one loop of `image`'s frames lasts.
pub fn play_duration(image: &RenderImage) -> Duration {
    frame_ends(image).last().copied().unwrap_or_default()
}

/// When each frame ends, from the start of a loop.
fn frame_ends(image: &RenderImage) -> Vec<Duration> {
    (0..image.frame_count())
        .scan(Duration::ZERO, |end, index| {
            *end += shown_for(image.delay(index).into());
            Some(*end)
        })
        .collect()
}

/// How long a frame that asks for `delay` shows. Browsers, and so Teams, show a GIF frame of
/// 10 ms or less for 100 ms: many GIFs ask for 0 and mean the speed of an old browser.
fn shown_for(delay: Duration) -> Duration {
    if delay <= Duration::from_millis(10) {
        Duration::from_millis(100)
    } else {
        delay
    }
}

/// How long `playback` of frames that loop every `period` runs: one loop at a time for
/// [`Playback::Forever`].
fn play_length(period: Duration, playback: Playback) -> Duration {
    match playback {
        Playback::Forever => period,
        Playback::Times(times) => period * times.max(1),
        Playback::For(length) => length,
    }
}

/// The frame shown `delta` of the way through `playback` of frames ending at `ends`. A play
/// that ends rests on the first frame.
fn frame_index(ends: &[Duration], playback: Playback, delta: f32) -> usize {
    let Some(period) = ends.last().filter(|period| !period.is_zero()) else {
        return 0;
    };
    let delta = delta.clamp(0., 1.);
    if delta >= 1. && playback != Playback::Forever {
        return 0;
    }
    let elapsed = play_length(*period, playback).mul_f64(f64::from(delta));
    let into_loop = Duration::from_nanos((elapsed.as_nanos() % period.as_nanos()) as u64);
    ends.partition_point(|end| *end <= into_loop)
        .min(ends.len() - 1)
}

#[derive(IntoElement)]
struct Frame {
    image: Arc<RenderImage>,
    index: usize,
}

impl RenderOnce for Frame {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Frame { image, index } = self;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                // A picture that is not square, such as an organisation's emoji, keeps its shape.
                let fitted = ObjectFit::Contain.get_bounds(bounds, image.size(index));
                window
                    .paint_image(bounds, fitted, Corners::default(), image, index, false)
                    .ok();
            },
        )
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Playback, frame_index, shown_for};

    fn ms(values: &[u64]) -> Vec<Duration> {
        values.iter().copied().map(Duration::from_millis).collect()
    }

    #[test]
    fn a_frame_of_ten_ms_or_less_shows_for_a_tenth_of_a_second_as_in_a_browser() {
        let shown = |delay_ms| shown_for(Duration::from_millis(delay_ms)).as_millis();
        assert_eq!(
            [shown(0), shown(10), shown(11), shown(40)],
            [100, 100, 11, 40]
        );
    }

    #[test]
    fn each_frame_shows_for_its_delay_and_the_loop_wraps() {
        let ends = ms(&[10, 20, 40]);
        let at = |elapsed_ms: f32| frame_index(&ends, Playback::Forever, elapsed_ms / 40.);
        assert_eq!(
            [at(0.), at(9.), at(10.), at(19.), at(20.), at(39.)],
            [0, 0, 1, 1, 2, 2]
        );
        assert_eq!(at(40.), 0, "a finished loop starts over");
    }

    #[test]
    fn a_counted_play_runs_every_loop_and_rests_on_the_first_frame() {
        let ends = ms(&[10, 20, 30]);
        let three = Playback::Times(3);
        assert_eq!(
            frame_index(&ends, three, 0.5),
            1,
            "halfway is 45 ms: the second frame"
        );
        assert_eq!(frame_index(&ends, three, 0.99), 2);
        assert_eq!(frame_index(&ends, three, 1.), 0);
    }

    #[test]
    fn a_timed_play_loops_until_its_time_is_up_and_rests_on_the_first_frame() {
        let ends = ms(&[10, 20, 40]);
        let ten_loops_and_a_half = Playback::For(Duration::from_millis(420));
        assert_eq!(
            frame_index(&ends, ten_loops_and_a_half, 0.5),
            1,
            "210 ms is 10 ms into the sixth loop"
        );
        assert_eq!(
            frame_index(&ends, ten_loops_and_a_half, 0.55),
            2,
            "231 ms is 31 ms into the sixth loop"
        );
        assert_eq!(
            frame_index(&ends, ten_loops_and_a_half, 1.),
            0,
            "cut in the middle of a loop, it still rests on the first frame"
        );
    }

    #[test]
    fn a_still_or_empty_image_has_only_its_first_frame() {
        assert_eq!(frame_index(&[], Playback::Forever, 0.5), 0);
        assert_eq!(frame_index(&ms(&[0]), Playback::Forever, 0.5), 0);
    }
}
