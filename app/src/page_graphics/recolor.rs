//! Dark-mode recoloring for rendered PDF pages.
//!
//! The mapping follows the spirit of zathura's recolor: near-grayscale
//! pixels (page background, body text, rules) are mapped onto the current
//! theme's background/foreground axis, while saturated pixels keep their
//! original color, so figures and photos do not turn into negatives. The
//! only adjustment is lifting very dark saturated colors (dark blue links,
//! dark red rules) enough to stay visible against a dark page.
//!
//! Per-pixel rules cannot tell a grayscale photo (or the black background
//! of a color figure) from body text, so embedded image regions reported
//! by MuPDF are excluded from recoloring entirely and keep their exact
//! original pixels.

use image::{DynamicImage, Rgb, Rgba};
use ratatui::style::Color;

use crate::theme::Theme;

// The Terminal theme inherits the terminal's own colors, which a bitmap
// cannot sample. Fall back to the default Didakt endpoints so dark mode
// still darkens the page.
const FALLBACK_BACKGROUND: [u8; 3] = [0, 0, 0];
const FALLBACK_FOREGROUND: [u8; 3] = [228, 229, 237];

// Pixels whose channels differ by at most this much are treated as gray
// ink or paper, including anti-aliased text edges.
const GRAY_CHANNEL_SPREAD: u8 = 12;
// Saturation (HSL) at which a pixel counts as fully colored. Between the
// gray spread and this saturation the two mappings are blended so tinted
// grays do not band.
const FULL_COLOR_SATURATION: f32 = 0.35;
// HSL lightness floor for saturated pixels. Colors darker than this are
// lifted to it (hue and saturation unchanged) so dark blue links and
// similar ink remain readable on a dark page; everything brighter keeps
// its exact original color.
const MIN_COLOR_LIGHTNESS: f32 = 0.32;

/// An embedded image's rectangle in normalized page coordinates
/// (0.0..=1.0 on both axes), excluded from recoloring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ImageRegion {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
}

impl ImageRegion {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// The two endpoints a page is recolored between: original white maps to
/// `background`, original black maps to `foreground`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PageColors {
    background: [u8; 3],
    foreground: [u8; 3],
}

impl PageColors {
    pub(super) fn from_theme(theme: &Theme) -> Self {
        Self {
            background: rgb(theme.background).unwrap_or(FALLBACK_BACKGROUND),
            foreground: rgb(theme.foreground).unwrap_or(FALLBACK_FOREGROUND),
        }
    }

    /// Recolor a rendered page, preserving its dimensions and alpha.
    /// Pixels inside `images` (normalized page coordinates) are copied
    /// unchanged.
    pub(super) fn apply(&self, source: &DynamicImage, images: &[ImageRegion]) -> DynamicImage {
        // Gray pixels only depend on their luminance, so cache the axis
        // mapping instead of interpolating per pixel.
        let axis: [[u8; 3]; 256] = std::array::from_fn(|level| self.axis(level as u8));
        let (width, height) = (source.width().max(1), source.height().max(1));
        let preserved = |x: u32, y: u32| {
            let (fx, fy) = (
                (x as f32 + 0.5) / width as f32,
                (y as f32 + 0.5) / height as f32,
            );
            images.iter().any(|region| region.contains(fx, fy))
        };

        if source.color().has_alpha() {
            let mut image = source.to_rgba8();
            for (x, y, pixel) in image.enumerate_pixels_mut() {
                if preserved(x, y) {
                    continue;
                }
                let [red, green, blue, alpha] = pixel.0;
                let [red, green, blue] = self.map([red, green, blue], &axis);
                *pixel = Rgba([red, green, blue, alpha]);
            }
            DynamicImage::ImageRgba8(image)
        } else {
            let mut image = source.to_rgb8();
            for (x, y, pixel) in image.enumerate_pixels_mut() {
                if !preserved(x, y) {
                    *pixel = Rgb(self.map(pixel.0, &axis));
                }
            }
            DynamicImage::ImageRgb8(image)
        }
    }

    fn map(&self, pixel: [u8; 3], axis: &[[u8; 3]; 256]) -> [u8; 3] {
        let [red, green, blue] = pixel;
        let max = red.max(green).max(blue);
        let min = red.min(green).min(blue);
        let gray = axis[usize::from(luminance(pixel))];
        if max - min <= GRAY_CHANNEL_SPREAD {
            return gray;
        }

        let (hue, saturation, lightness) = hsl(pixel);
        // Keep the original color: inverting lightness turns photos and
        // figures into negatives even though the hue survives. Only lift
        // very dark colors, which would otherwise vanish on a dark page.
        let lifted = lightness.max(MIN_COLOR_LIGHTNESS);
        let colored = if lifted == lightness {
            pixel
        } else {
            rgb_from_hsl(hue, saturation, lifted)
        };

        // Blend by saturation so weakly tinted pixels stay close to the
        // paper/ink axis instead of jumping to a saturated color.
        let weight = (saturation / FULL_COLOR_SATURATION).clamp(0.0, 1.0);
        let weight = weight * weight * (3.0 - 2.0 * weight);
        std::array::from_fn(|channel| {
            let from = f32::from(gray[channel]);
            let to = f32::from(colored[channel]);
            (from + (to - from) * weight).round() as u8
        })
    }

    /// Interpolate between foreground (black ink) and background (white
    /// paper) for one luminance level.
    fn axis(&self, level: u8) -> [u8; 3] {
        let fraction = f32::from(level) / 255.0;
        std::array::from_fn(|channel| {
            let ink = f32::from(self.foreground[channel]);
            let paper = f32::from(self.background[channel]);
            (ink + (paper - ink) * fraction).round() as u8
        })
    }
}

fn rgb(color: Color) -> Option<[u8; 3]> {
    match color {
        Color::Rgb(red, green, blue) => Some([red, green, blue]),
        _ => None,
    }
}

fn luminance([red, green, blue]: [u8; 3]) -> u8 {
    // Rec. 709 coefficients in gamma space; the axis only needs a stable
    // ordering from ink to paper.
    (0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue)).round() as u8
}

/// Hue in degrees, saturation and lightness in `0.0..=1.0`.
fn hsl([red, green, blue]: [u8; 3]) -> (f32, f32, f32) {
    let red = f32::from(red) / 255.0;
    let green = f32::from(green) / 255.0;
    let blue = f32::from(blue) / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    if delta == 0.0 {
        return (0.0, 0.0, lightness);
    }

    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if max == red {
        60.0 * (((green - blue) / delta) % 6.0)
    } else if max == green {
        60.0 * ((blue - red) / delta + 2.0)
    } else {
        60.0 * ((red - green) / delta + 4.0)
    };
    (hue.rem_euclid(360.0), saturation, lightness)
}

fn rgb_from_hsl(hue: f32, saturation: f32, lightness: f32) -> [u8; 3] {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let segment = hue / 60.0;
    let second = chroma * (1.0 - (segment % 2.0 - 1.0).abs());
    let (red, green, blue) = match segment {
        0.0..1.0 => (chroma, second, 0.0),
        1.0..2.0 => (second, chroma, 0.0),
        2.0..3.0 => (0.0, chroma, second),
        3.0..4.0 => (0.0, second, chroma),
        4.0..5.0 => (second, 0.0, chroma),
        _ => (chroma, 0.0, second),
    };
    let offset = lightness - chroma / 2.0;
    [red, green, blue].map(|channel| ((channel + offset) * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeName;
    use image::{GenericImageView, RgbImage, RgbaImage};

    fn didakt() -> PageColors {
        PageColors::from_theme(ThemeName::Texo.palette())
    }

    fn recolored(colors: PageColors, pixel: [u8; 3]) -> [u8; 3] {
        let source = DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb(pixel)));
        colors.apply(&source, &[]).to_rgb8()[(0, 0)].0
    }

    #[test]
    fn white_paper_becomes_theme_background_and_black_ink_becomes_foreground() {
        let colors = didakt();
        assert_eq!(recolored(colors, [255; 3]), colors.background);
        assert_eq!(recolored(colors, [0; 3]), colors.foreground);
    }

    #[test]
    fn mid_gray_interpolates_between_foreground_and_background() {
        let colors = didakt();
        let mid = recolored(colors, [128; 3]);
        for channel in 0..3 {
            let low = colors.background[channel].min(colors.foreground[channel]);
            let high = colors.background[channel].max(colors.foreground[channel]);
            assert!(
                (low..=high).contains(&mid[channel]),
                "channel {channel} outside the theme axis: {mid:?}"
            );
        }
        // Halfway in luminance, so clearly neither endpoint.
        assert_ne!(mid, colors.background);
        assert_ne!(mid, colors.foreground);
    }

    #[test]
    fn saturated_colors_keep_their_hue_instead_of_inverting() {
        let colors = didakt();
        // Pure red, green and blue stay in their own channel: a plain
        // inversion would turn red into cyan and blue into yellow.
        let red = recolored(colors, [255, 0, 0]);
        assert!(red[0] > red[1] && red[0] > red[2], "red became {red:?}");
        assert_eq!(red[1], red[2]);

        let green = recolored(colors, [0, 200, 0]);
        assert!(
            green[1] > green[0] && green[1] > green[2],
            "green became {green:?}"
        );

        let blue = recolored(colors, [0, 0, 255]);
        assert!(
            blue[2] > blue[0] && blue[2] > blue[1],
            "blue became {blue:?}"
        );
        assert_eq!(blue[0], blue[1]);
    }

    #[test]
    fn saturated_colors_keep_their_original_color() {
        let colors = didakt();
        // Figure/photo colors pass through unchanged instead of having
        // their lightness inverted into a negative.
        for pixel in [[191, 25, 45], [35, 107, 178], [255, 180, 180], [0, 200, 0]] {
            assert_eq!(recolored(colors, pixel), pixel, "{pixel:?} changed");
        }
    }

    #[test]
    fn image_regions_keep_their_exact_original_pixels() {
        let colors = didakt();
        // A figure with a black background: inside the image region the
        // black stays black instead of becoming foreground-colored.
        let mut page = RgbImage::from_pixel(4, 2, Rgb([255; 3]));
        page[(1, 0)] = Rgb([0; 3]);
        page[(2, 1)] = Rgb([128; 3]);
        let source = DynamicImage::ImageRgb8(page);
        let region = ImageRegion {
            left: 0.25,
            top: 0.0,
            right: 0.75,
            bottom: 1.0,
        };
        let output = colors.apply(&source, &[region]).to_rgb8();
        assert_eq!(output[(0, 0)].0, colors.background);
        assert_eq!(output[(1, 0)].0, [0; 3]);
        assert_eq!(output[(2, 1)].0, [128; 3]);
        assert_eq!(output[(3, 1)].0, colors.background);
    }

    #[test]
    fn very_dark_saturated_colors_are_lifted_to_stay_visible() {
        let colors = didakt();
        let dark_red = recolored(colors, [120, 10, 10]);
        assert!(dark_red[0] > 120, "dark red should lighten: {dark_red:?}");
        assert!(dark_red[0] > dark_red[1] && dark_red[0] > dark_red[2]);
        // A dark blue link lifts instead of vanishing on the dark page.
        let dark_blue = recolored(colors, [0, 0, 139]);
        assert!(
            dark_blue[2] > 139,
            "dark blue should lighten: {dark_blue:?}"
        );
        assert_eq!(dark_blue[0], dark_blue[1]);
    }

    #[test]
    fn alpha_and_dimensions_are_preserved() {
        let colors = didakt();
        let source =
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(3, 2, Rgba([255, 255, 255, 77])));
        let output = colors.apply(&source, &[]);
        assert_eq!(output.dimensions(), (3, 2));
        assert_eq!(output.to_rgba8()[(0, 0)].0[3], 77);
        assert_eq!(output.to_rgba8()[(0, 0)].0[..3], colors.background[..]);
    }

    #[test]
    fn light_themes_map_to_their_own_endpoints() {
        // With a light theme the page stays light: white still maps to the
        // theme background and black to its foreground.
        let colors = PageColors::from_theme(ThemeName::CatppuccinLatte.palette());
        assert_eq!(recolored(colors, [255; 3]), colors.background);
        assert_eq!(recolored(colors, [0; 3]), colors.foreground);
        assert!(luminance(colors.background) > luminance(colors.foreground));
    }

    #[test]
    fn terminal_theme_falls_back_to_dark_endpoints() {
        let colors = PageColors::from_theme(ThemeName::Terminal.palette());
        assert_eq!(colors.background, FALLBACK_BACKGROUND);
        assert_eq!(colors.foreground, FALLBACK_FOREGROUND);
    }
}
