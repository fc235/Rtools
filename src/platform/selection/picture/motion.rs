//! Short, bounded fallback for a playing image without a transferable GIF.
use super::Attachment;
use crate::platform::selection::{GifSource, attachment::MAX_BYTES};
use image::{
    Delay, Frame, RgbaImage,
    codecs::gif::{GifEncoder, Repeat},
};
use std::time::{Duration, Instant};

const SAMPLE: Duration = Duration::from_millis(50);
const DETECT: Duration = Duration::from_millis(350);
const MAX_CLIP: Duration = Duration::from_millis(2400);

pub(super) fn capture(mut read: impl FnMut() -> Option<RgbaImage>) -> Option<Attachment> {
    let first = read()?;
    let start = Instant::now();
    let capacity = MAX_BYTES / first.len();
    let mut frames = vec![(Duration::ZERO, first)];
    let mut end = Duration::ZERO;
    // Budget for the next read as well. A large still image remains usable.
    while capacity >= 3 && frames.len() < capacity && end < MAX_CLIP {
        let (at, last) = frames.last()?;
        if (frames.len() == 1 && end >= DETECT) || (frames.len() == 2 && end - *at >= DETECT * 2) {
            break;
        }
        std::thread::sleep((end + SAMPLE).saturating_sub(start.elapsed()));
        let next = read()?;
        end = start.elapsed();
        if !changed(last, &next) {
            continue;
        }
        // A,B,...,A,B: start at the first B because we only saw part of
        // the initial A. The second B gives us the final A's full duration.
        if frames.len() >= 3 && last == &frames[0].1 && next == frames[1].1 {
            frames.remove(0);
            return encode(frames, end);
        }
        frames.push((end, next));
    }
    // A single transition (loading placeholder, highlight) isn't animation.
    if frames.len() < 3 {
        return Some(Attachment::visible_image(frames.remove(0).1));
    }
    encode(frames, end)
}

fn changed(a: &RgbaImage, b: &RgbaImage) -> bool {
    // Ignore small compositor rounding differences and isolated pixels.
    a.pixels()
        .zip(b.pixels())
        .filter(|(p, q)| (0..3).any(|c| p[c].abs_diff(q[c]) >= 8))
        .nth(7)
        .is_some()
}

fn encode(frames: Vec<(Duration, RgbaImage)>, end: Duration) -> Option<Attachment> {
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut bytes, 20);
        encoder.set_repeat(Repeat::Infinite).ok()?;
        let mut frames = frames.into_iter().peekable();
        while let Some((at, pixels)) = frames.next() {
            let until = frames.peek().map_or(end, |(t, _)| *t);
            let ms = (until - at).as_millis().max(SAMPLE.as_millis());
            let delay = Delay::from_numer_denom_ms(((ms + 5) / 10 * 10) as u32, 1);
            encoder
                .encode_frame(Frame::from_parts(pixels, 0, 0, delay))
                .ok()?;
        }
    }
    Attachment::gif(bytes, GifSource::Display)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn losing_the_image_mid_capture_discards_every_frame() {
        let mut samples = [10, 40, 70].into_iter();
        assert!(
            capture(|| {
                let color = samples.next()?;
                Some(RgbaImage::from_pixel(
                    64,
                    40,
                    image::Rgba([color, 0, 0, 255]),
                ))
            })
            .is_none()
        );
    }

    #[test]
    fn ignore_rounding_and_isolated_pixels() {
        let a = RgbaImage::from_pixel(64, 40, image::Rgba([10, 0, 0, 255]));
        let mut b = RgbaImage::from_pixel(64, 40, image::Rgba([11, 0, 0, 255]));
        b.get_pixel_mut(1, 2)[0] = 255;
        assert!(!changed(&a, &b));
    }
}
