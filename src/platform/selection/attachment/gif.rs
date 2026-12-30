use super::{Attachment, Content, MAX_BYTES, limits};
use image::{AnimationDecoder, ImageDecoder, RgbaImage, codecs::gif::GifDecoder};
use std::io::Cursor;
use std::time::Duration;

pub enum GifSource {
    File(String),
    Clipboard,
    Display,
}

pub struct Gif {
    pub source: GifSource,
    pub bytes: Vec<u8>,
    pub size: (u32, u32),
    pub frames: Vec<(Duration, RgbaImage)>,
    pub partial_preview: bool,
}

impl Attachment {
    // Keep the encoded payload intact. Only the looping preview is scaled and
    // bounded, so even a short, highly compressed GIF cannot expand unchecked.
    pub(crate) fn gif(bytes: Vec<u8>, source: GifSource) -> Option<Self> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let mut decoder = GifDecoder::new(Cursor::new(&bytes)).ok()?;
        decoder.set_limits(limits()).ok()?;
        let (w, h) = decoder.dimensions();
        if !Self::fits(w as usize, h as usize) {
            return None;
        }
        let mut frames = Vec::new();
        let mut remaining = 48 * 1024 * 1024usize;
        let mut partial_preview = false;
        let max_frames = (512 * 1024 * 1024 / (w as usize * h as usize * 4)).min(300);
        for frame in decoder.into_frames() {
            let frame = frame.ok()?;
            if frames.len() == max_frames {
                partial_preview = true;
                break;
            }
            let delay = Duration::from(frame.delay());
            let delay = if delay < Duration::from_millis(20) {
                Duration::from_millis(100)
            } else {
                delay
            };
            let pixels = frame.into_buffer();
            let pixels = if w > 480 || h > 180 {
                image::DynamicImage::from(pixels)
                    .thumbnail(480, 180)
                    .into_rgba8()
            } else {
                pixels
            };
            if pixels.len() > remaining {
                partial_preview = true;
                break;
            }
            remaining -= pixels.len();
            frames.push((delay, pixels));
        }
        if frames.len() < 2 {
            return super::decode(Cursor::new(bytes), image::ImageFormat::Gif).map(Self::image);
        }
        Some(Self {
            thumbnail: None,
            content: Content::Gif(Box::new(Gif {
                source,
                bytes,
                size: (w, h),
                frames,
                partial_preview,
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Frame, Rgba, codecs::gif::GifEncoder};

    fn gif(count: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        GifEncoder::new(&mut bytes)
            .encode_frames(
                (0..count)
                    .map(|i| Frame::new(RgbaImage::from_pixel(1, 1, Rgba([i as u8, 0, 0, 255])))),
            )
            .unwrap();
        bytes
    }

    #[test]
    fn a_single_frame_is_a_still_and_invalid_gifs_are_rejected() {
        let still = Attachment::gif(gif(1), GifSource::Clipboard).unwrap();
        assert!(matches!(still.content, Content::Image(_)));
        assert!(Attachment::gif(b"GIF89a;".to_vec(), GifSource::Clipboard).is_none());
        let mut oversized = gif(2);
        oversized[6..10].fill(255);
        assert!(Attachment::gif(oversized, GifSource::Clipboard).is_none());
    }

    #[test]
    fn limiting_preview_frames_keeps_the_complete_gif() {
        let bytes = gif(305);
        let attachment = Attachment::gif(bytes.clone(), GifSource::Clipboard).unwrap();
        let Content::Gif(gif) = attachment.content else {
            panic!("missing GIF")
        };
        assert!(gif.partial_preview);
        assert_eq!(gif.frames.len(), 300);
        assert_eq!(gif.bytes, bytes);
    }
}
