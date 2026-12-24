//! Pictures that go to an assistant along with a question.

use gtk::gdk_pixbuf::{Colorspace, InterpType, Pixbuf, PixbufLoader};
use gtk::prelude::*;

use crate::utils::{Error, Result};

pub const MOST_PICTURES: usize = 5;

/// Pixels; assistants shrink larger ones anyway.
const SIDE: i32 = 2000;

/// Bytes; Claude takes up to 5 MB, counted after encoding.
const HEAVY: usize = 3_000_000;

fn unreadable() -> Error {
    Error::new("This picture could not be read")
}

/// By the ending of its name. Some of these cannot be opened; saying so beats
/// pasting their name.
pub fn is_picture(name: &str) -> bool {
    let Some((_, ending)) = name.rsplit_once('.') else {
        return false;
    };
    let ending = ending.to_lowercase();
    let known = |format: gtk::gdk_pixbuf::PixbufFormat| {
        format.extensions().iter().any(|known| *known == ending)
    };
    ["webp", "avif", "heic"].contains(&ending.as_str()) || Pixbuf::formats().into_iter().any(known)
}

fn open(data: &[u8]) -> Result<Pixbuf> {
    let loader = PixbufLoader::new();
    let written = loader.write(data);
    let closed = loader.close();
    written.and(closed).map_err(|_| unreadable())?;
    loader.pixbuf().ok_or_else(unreadable)
}

fn upright(picture: &Pixbuf) -> Pixbuf {
    picture
        .apply_embedded_orientation()
        .unwrap_or_else(|| picture.clone())
}

/// A picture file of any kind as a PNG or JPEG of a size assistants take.
pub fn prepare_picture(data: &[u8]) -> Result<Vec<u8>> {
    let (picture, photo) = (open(data)?, data.starts_with(b"\xff\xd8"));
    let fits = picture.width().max(picture.height()) <= SIDE && data.len() <= HEAVY;
    let turned = picture
        .option("orientation")
        .is_some_and(|way| way != "1" && !way.is_empty());
    if fits && (data.starts_with(b"\x89PNG") || photo && !turned) {
        return Ok(data.into()); // making it anew only takes time
    }
    encode_picture(&upright(&picture), photo)
}

/// The middle of a picture, of just this size.
pub fn thumbnail(data: &[u8], width: i32, height: i32) -> Result<Pixbuf> {
    let picture = upright(&open(data)?);
    let (wide, high) = (f64::from(picture.width()), f64::from(picture.height()));
    let scale = (f64::from(width) / wide).max(f64::from(height) / high);
    let made = Pixbuf::new(Colorspace::Rgb, picture.has_alpha(), 8, width, height);
    let made = made.ok_or_else(unreadable)?;
    picture.scale(
        &made,
        0,
        0,
        width,
        height,
        (f64::from(width) - wide * scale) / 2.0,
        (f64::from(height) - high * scale) / 2.0,
        scale,
        scale,
        InterpType::Bilinear,
    );
    Ok(made)
}

/// Photos would only be huge as a PNG.
pub fn encode_picture(picture: &Pixbuf, photo: bool) -> Result<Vec<u8>> {
    let longest = picture.width().max(picture.height());
    let smaller = (longest > SIDE).then(|| {
        let side = |length: i32| (length * SIDE / longest).max(1);
        picture.scale_simple(
            side(picture.width()),
            side(picture.height()),
            InterpType::Bilinear,
        )
    });
    let picture = smaller.flatten().unwrap_or_else(|| picture.clone());
    if !photo
        && let Ok(data) = picture.save_to_bufferv("png", &[("compression", "3")])
        && data.len() <= HEAVY
    {
        return Ok(data);
    }
    let data = picture.save_to_bufferv("jpeg", &[("quality", "85")]);
    data.map_err(|_| unreadable())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: i32, height: i32, kind: &str) -> Vec<u8> {
        let made = Pixbuf::new(Colorspace::Rgb, true, 8, width, height).unwrap();
        made.fill(0x3366_ffff);
        made.save_to_bufferv(kind, &[]).unwrap()
    }

    fn size(data: &[u8]) -> (i32, i32) {
        let picture = open(data).unwrap();
        (picture.width(), picture.height())
    }

    #[test]
    fn large_ones_shrink() {
        let ready = |data: &[u8]| prepare_picture(data).unwrap();
        assert_eq!(size(&ready(&picture(4000, 1000, "png"))), (2000, 500));
        assert_eq!(size(&ready(&picture(30, 20, "bmp"))), (30, 20));
    }

    #[test]
    fn fitting_ones_stay_as_they_are() {
        for kind in ["png", "jpeg"] {
            let data = picture(300, 200, kind);
            assert_eq!(prepare_picture(&data).unwrap(), data);
        }
    }

    #[test]
    fn thumbnails() {
        for (width, height) in [(4000, 1000), (10, 900), (1, 1)] {
            let made = thumbnail(&picture(width, height, "png"), 256, 160).unwrap();
            assert_eq!((made.width(), made.height()), (256, 160));
            assert_eq!(made.read_pixel_bytes()[..3], [0x33, 0x66, 0xff]);
        }
    }

    #[test]
    fn names() {
        assert_eq!(
            ["Shot.PNG", "a.jpg", "a.txt", "png", ""].map(is_picture),
            [true, true, false, false, false]
        );
    }

    #[test]
    fn no_picture() {
        for data in [&b""[..], b"hello", &picture(300, 200, "png")[..40]] {
            assert!(prepare_picture(data).is_err());
        }
    }
}
