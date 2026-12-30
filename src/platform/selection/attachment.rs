//! Only materialize thumbnails off the UI thread and after closing the clipboard.
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use std::io::{BufReader, Cursor, Read, Seek};
use std::os::windows::fs::MetadataExt;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW,
};

pub(super) const MAX_BYTES: usize = 128 * 1024 * 1024;
pub(super) const MAX_FILES: u32 = 256;
const MAX_SIDE: u32 = 32768;

mod gif;
pub use gif::{Gif, GifSource};

pub enum Content {
    Image(RgbaImage),
    VisibleImage(RgbaImage),
    Gif(Box<Gif>),
    Files(Vec<String>),
}

impl Content {
    pub fn paths(&self) -> Option<&[String]> {
        match self {
            Self::Files(paths) => Some(paths),
            Self::Gif(gif) => match &gif.source {
                GifSource::File(path) => Some(std::slice::from_ref(path)),
                _ => None,
            },
            _ => None,
        }
    }
}

pub struct Attachment {
    pub content: Content,
    pub thumbnail: Option<RgbaImage>,
}

impl Attachment {
    pub fn fits(width: usize, height: usize) -> bool {
        let side = 1..=MAX_SIDE as usize;
        side.contains(&width) && side.contains(&height) && width * height <= MAX_BYTES / 4
    }

    pub fn files(paths: Vec<String>) -> Self {
        let mut preview = None;
        if let [path] = paths.as_slice()
            && let Some((file, format)) = local_image(path)
        {
            if format == ImageFormat::Gif {
                let mut bytes = Vec::new();
                if file
                    .take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .is_ok()
                    && let Some(image) = Self::gif(bytes, GifSource::File(path.clone()))
                {
                    if matches!(image.content, Content::Gif(_)) {
                        return image;
                    }
                    preview = image.thumbnail;
                }
            } else {
                preview = decode(BufReader::new(file), format).map(|image| thumbnail(&image));
            }
        }
        Self {
            content: Content::Files(paths),
            thumbnail: preview,
        }
    }

    pub fn image(image: DynamicImage) -> Self {
        Self {
            thumbnail: Some(thumbnail(&image)),
            content: Content::Image(image.into_rgba8()),
        }
    }

    pub(super) fn visible_image(image: RgbaImage) -> Self {
        let image = DynamicImage::ImageRgba8(image);
        Self {
            thumbnail: Some(thumbnail(&image)),
            content: Content::VisibleImage(image.into_rgba8()),
        }
    }
}

fn thumbnail(image: &DynamicImage) -> RgbaImage {
    if image.width() <= 960 && image.height() <= 360 {
        image.to_rgba8()
    } else {
        image.thumbnail(960, 360).into_rgba8()
    }
}

fn local_image(raw: &str) -> Option<(std::fs::File, ImageFormat)> {
    let path = crate::search::local_path(raw)?;
    let format = ImageFormat::from_path(path).ok()?;
    if !matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Bmp
            | ImageFormat::Gif
            | ImageFormat::WebP
    ) {
        return None;
    }
    // Never fetch a UNC path, mapped share or offline cloud file for a preview.
    let drive = [raw.as_bytes()[0] as u16, b':' as u16, b'\\' as u16, 0];
    const DRIVE_FIXED: u32 = 3;
    if unsafe { GetDriveTypeW(drive.as_ptr()) } != DRIVE_FIXED {
        return None;
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file()
        || meta.len() > MAX_BYTES as u64
        || meta.file_attributes()
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_REPARSE_POINT
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
    {
        return None;
    }
    Some((std::fs::File::open(path).ok()?, format))
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_BYTES as u64);
    limits
}

fn decode(reader: impl std::io::BufRead + Seek, format: ImageFormat) -> Option<DynamicImage> {
    let mut reader = ImageReader::with_format(reader, format);
    reader.limits(limits());
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if !Attachment::fits(width as usize, height as usize)
        || decoder.total_bytes() > MAX_BYTES as u64
    {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Some(image)
}

pub(super) fn png(bytes: Vec<u8>) -> Option<Attachment> {
    decode(Cursor::new(bytes), ImageFormat::Png).map(Attachment::image)
}

pub(super) fn dib(mut bytes: Vec<u8>) -> Option<Attachment> {
    // Supply an explicit BMP pixel offset. In a packed V4/V5 DIB the RGB
    // bit masks are already in the header, unlike a 40-byte BITMAPINFOHEADER.
    let word = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    if bytes.len() < 40 {
        return None;
    }
    let header = word(0);
    let bits = u16::from_le_bytes([bytes[14], bytes[15]]);
    let compression = word(16);
    if !matches!(header, 40 | 52 | 56 | 108 | 124)
        || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32)
        || !matches!(compression, 0 | 3)
    {
        return None;
    }
    let colors = match word(32) {
        0 if bits <= 8 => 1 << bits,
        n => n,
    };
    let masks = if header == 40 && compression == 3 {
        12
    } else {
        0
    };
    let offset = (header + masks).checked_add(colors.checked_mul(4)?)?;
    if offset as usize >= bytes.len() {
        return None;
    }
    let size = bytes.len() as u32 + 14;
    let mut prefix = [0u8; 14];
    prefix[..2].copy_from_slice(b"BM");
    prefix[2..6].copy_from_slice(&size.to_le_bytes());
    prefix[10..].copy_from_slice(&(offset + 14).to_le_bytes());
    bytes.splice(..0, prefix);
    decode(Cursor::new(bytes), ImageFormat::Bmp).map(Attachment::image)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(header: u32, bits: u16, height: i32) -> Vec<u8> {
        let mut data = vec![0; header as usize];
        data[..4].copy_from_slice(&header.to_le_bytes());
        data[4..8].copy_from_slice(&1i32.to_le_bytes());
        data[8..12].copy_from_slice(&height.to_le_bytes());
        data[12] = 1;
        data[14..16].copy_from_slice(&bits.to_le_bytes());
        data
    }

    fn rgba(attachment: Attachment) -> RgbaImage {
        let Content::Image(pixels) = attachment.content else {
            panic!("expected pixels")
        };
        pixels
    }

    #[test]
    fn dib_rows_have_padding_and_inverted_order_but_v5_can_be_top_down() {
        let mut rgb = bitmap(40, 24, 2);
        rgb.extend([3, 2, 1, 0, 6, 5, 4, 0]);
        assert_eq!(
            rgba(dib(rgb).unwrap()).as_raw(),
            &[4, 5, 6, 255, 1, 2, 3, 255]
        );
        let mut v5 = bitmap(124, 32, -2);
        v5[16] = 3;
        for (offset, mask) in [
            (40, 0xff0000u32),
            (44, 0xff00),
            (48, 0xff),
            (52, 0xff000000),
        ] {
            v5[offset..offset + 4].copy_from_slice(&mask.to_le_bytes());
        }
        v5.extend([3, 2, 1, 79, 6, 5, 4, 251]);
        assert_eq!(
            rgba(dib(v5).unwrap()).as_raw(),
            &[1, 2, 3, 79, 4, 5, 6, 251]
        );
    }

    #[test]
    fn malformed_and_oversized_images_are_rejected() {
        assert!(png(b"not a png".to_vec()).is_none());
        assert!(dib(vec![0; 23]).is_none());
        let mut bad = bitmap(40, 32, 1);
        bad.extend([0; 4]);
        bad[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(dib(bad).is_none());
        let mut huge = bitmap(40, 32, 8192);
        huge[4..8].copy_from_slice(&8192i32.to_le_bytes());
        huge.extend([0; 4]);
        assert!(dib(huge).is_none());
        assert!(!Attachment::fits(usize::MAX, usize::MAX));
        assert!(!Attachment::fits(0, 1));
        assert!(Attachment::fits(7680, 4320));
    }

    #[test]
    fn a_local_image_file_keeps_its_path_and_has_a_bounded_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("截图 1.PNG");
        let img = RgbaImage::from_pixel(1024, 512, image::Rgba([1, 2, 3, 123]));
        img.save(&path).unwrap();
        assert_eq!(rgba(png(std::fs::read(&path).unwrap()).unwrap()), img);
        let path = path.to_str().unwrap().to_owned();
        let files = Attachment::files(vec![path.clone()]);
        assert_eq!(files.thumbnail.unwrap().dimensions(), (720, 360));
        assert!(matches!(files.content, Content::Files(paths) if paths == [path]));
        assert!(local_image(r"\\server\share\photo.png").is_none());
        assert!(local_image("https://example.invalid/a.png").is_none());
    }
}
