// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Square profile pictures: the user's own picture (AccountsService
//! `IconFile`), otherwise the default avatar of the user.

use std::path::Path;

use image::imageops::{self, FilterType};
use orbit_auth::users::AVATAR_DIR;
use orbit_kit::painter::Resources;
use orbit_kit::tiny_skia::{IntSize, Pixmap};

/// The default avatars, embedded so the screens work before anything is
/// installed. Names as in `orbit_auth::users::AVATARS`.
const BUILTIN: [(&str, &str); 20] = [
    (
        "astronaut",
        include_str!("../../../assets/icons/avatars/astronaut.svg"),
    ),
    (
        "bear",
        include_str!("../../../assets/icons/avatars/bear.svg"),
    ),
    ("dog", include_str!("../../../assets/icons/avatars/dog.svg")),
    ("fox", include_str!("../../../assets/icons/avatars/fox.svg")),
    (
        "frog",
        include_str!("../../../assets/icons/avatars/frog.svg"),
    ),
    (
        "koala",
        include_str!("../../../assets/icons/avatars/koala.svg"),
    ),
    (
        "lion",
        include_str!("../../../assets/icons/avatars/lion.svg"),
    ),
    ("owl", include_str!("../../../assets/icons/avatars/owl.svg")),
    (
        "panda",
        include_str!("../../../assets/icons/avatars/panda.svg"),
    ),
    (
        "penguin",
        include_str!("../../../assets/icons/avatars/penguin.svg"),
    ),
    (
        "rabbit",
        include_str!("../../../assets/icons/avatars/rabbit.svg"),
    ),
    (
        "tiger",
        include_str!("../../../assets/icons/avatars/tiger.svg"),
    ),
    ("cat", include_str!("../../../assets/icons/avatars/cat.svg")),
    (
        "flower",
        include_str!("../../../assets/icons/avatars/flower.svg"),
    ),
    (
        "heart",
        include_str!("../../../assets/icons/avatars/heart.svg"),
    ),
    (
        "lightning",
        include_str!("../../../assets/icons/avatars/lightning.svg"),
    ),
    (
        "planet",
        include_str!("../../../assets/icons/avatars/planet.svg"),
    ),
    (
        "rocket",
        include_str!("../../../assets/icons/avatars/rocket.svg"),
    ),
    (
        "star",
        include_str!("../../../assets/icons/avatars/star.svg"),
    ),
    (
        "wave",
        include_str!("../../../assets/icons/avatars/wave.svg"),
    ),
];
/// Pictures larger than this are scaled down on load.
const MAX_SOURCE: u32 = 512;

/// A decoded profile picture, before it is fitted to a size.
#[derive(Debug, Clone)]
pub struct Picture(image::RgbaImage);

impl Picture {
    /// Decode a picture file, centred without cropping.
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut reader = image::ImageReader::open(path)
            .and_then(|r| r.with_guessed_format())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        let img = reader
            .decode()
            .map_err(|e| format!("{}: {e}", path.display()))?
            .into_rgba8();
        Ok(Self::from_image(img))
    }

    pub fn from_image(img: image::RgbaImage) -> Self {
        let side = img.width().max(img.height()).max(1);
        let mut square = image::RgbaImage::new(side.min(MAX_SOURCE), side.min(MAX_SOURCE));
        let scaled;
        let source = if side > MAX_SOURCE {
            let fit =
                |n: u32| ((u64::from(n) * u64::from(MAX_SOURCE) / u64::from(side)) as u32).max(1);
            scaled = imageops::resize(
                &img,
                fit(img.width()),
                fit(img.height()),
                FilterType::Triangle,
            );
            &scaled
        } else {
            &img
        };
        let x = (square.width() - source.width()) / 2;
        let y = (square.height() - source.height()) / 2;
        imageops::replace(&mut square, source, x.into(), y.into());
        Self(square)
    }

    /// The entire picture, padded to a square of `size` device pixels.
    pub fn square(&self, size: u32) -> Option<Pixmap> {
        let size = size.max(1);
        let scaled = imageops::resize(&self.0, size, size, FilterType::Triangle);
        let mut data = scaled.into_raw();
        // Premultiply for tiny-skia.
        for px in data.as_chunks_mut::<4>().0 {
            let a = u16::from(px[3]);
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
        Pixmap::from_vec(data, IntSize::from_wh(size, size)?)
    }
}

/// Where an installed default avatar would be.
pub fn installed_default(name: &str) -> Option<std::path::PathBuf> {
    let p = Path::new(AVATAR_DIR).join(format!("{name}.png"));
    p.is_file().then_some(p)
}

/// Icon name under which the built-in avatar is registered.
fn icon_name(name: &str) -> String {
    // Dashed names fall back to the kit's built-in "pinkstar" icon.
    format!("login_avatar_{name}")
}

/// The built-in default avatar as a square pixmap, rendered through the
/// window's icon cache.
pub fn builtin(res: &mut Resources, name: &str, size: u32) -> Option<Pixmap> {
    let svg = BUILTIN
        .iter()
        .find(|(n, _)| *n == name)
        .or_else(|| BUILTIN.first())
        .map(|(_, s)| *s)?;
    let icon = icon_name(name);
    if !res.icons.contains(&icon) {
        res.icons.register(&icon, svg);
    }
    res.icons.get(&icon, size).cloned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn wide_pictures_fit_without_cropping() {
        let img = image::RgbaImage::from_pixel(300, 200, image::Rgba([255, 0, 0, 255]));
        let pic = Picture::from_image(img);
        let pm = pic.square(64).unwrap();
        assert_eq!((pm.width(), pm.height()), (64, 64));
        let px = |x: usize, y: usize| pm.data()[(y * 64 + x) * 4 + 3];
        assert_eq!(px(32, 32), 255, "opaque centre");
        assert_eq!(px(0, 0), 0, "transparent corner");
        assert_eq!(px(32, 0), 0);
        assert_eq!((px(0, 32), px(63, 32)), (255, 255));
    }

    #[test]
    fn square_pictures_keep_all_four_corners() {
        let img = image::RgbaImage::from_pixel(120, 120, image::Rgba([255, 0, 0, 255]));
        let pm = Picture::from_image(img).square(64).unwrap();
        assert!(pm.data().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn every_default_avatar_renders() {
        let mut res = Resources::new();
        let mut images = std::collections::HashSet::new();
        for name in orbit_auth::users::AVATARS {
            let pm = builtin(&mut res, name, 48).unwrap();
            assert!(
                images.insert(pm.data().to_vec()),
                "duplicate avatar: {name}"
            );
            assert_eq!(pm.width(), 48);
        }
        assert!(builtin(&mut res, "unknown", 32).is_some(), "falls back");
    }

    #[test]
    fn large_pictures_are_limited() {
        let img = image::RgbaImage::from_pixel(2000, 2000, image::Rgba([1, 2, 3, 255]));
        assert_eq!(Picture::from_image(img).0.width(), MAX_SOURCE);
    }
}
