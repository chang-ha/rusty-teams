//! The bouncing balls Teams shows while someone types. Teams draws a sprite sheet from its
//! CDN (`evergreen-assets/messaging/typing-balls-*.svg`): square frames stacked top to
//! bottom, shown in a 28 px box and stepped through 68 frames every 2.3 s
//! (`animation: 2.3s steps(68) infinite`, `translateY(0)` to `translateY(-1904px)`).
//!
//! Teams swaps the coloured ball for a neutral one when the theme colour is not its own,
//! so the app gives that ball its own accent instead of the Teams purple.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{App, Asset, ImageCacheError, RenderImage, SharedString, SharedUri};
use image::{Delay, Frame, Rgba, RgbaImage};
use resvg::{tiny_skia, usvg};

use crate::theme::Shade;

/// Side of the box Teams shows the balls in, in logical pixels.
pub const BOX_SIZE: f32 = 28.;
/// Frames Teams steps through per loop. The sheet has one more, which `steps(68)` never shows.
const STEPS: u32 = 68;
const LOOP: Duration = Duration::from_millis(2300);
/// How long to wait before downloading the sheet again after a failure, the last one repeating:
/// the dots stand in meanwhile, and the balls come back once the CDN can be reached.
const RETRY_AFTER: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(300),
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypingBallsSource {
    pub url: SharedUri,
    /// Fill of the coloured ball as `0xRRGGBB`. `None` keeps the sheet's own colours.
    pub highlight: Option<u32>,
    /// Device pixels per frame side.
    pub side: u32,
}

impl TypingBallsSource {
    /// The sheet Teams shows for this shade, coloured with `accent`.
    pub fn new(shade: Shade, accent: u32, scale_factor: f32) -> Self {
        let (file, highlight) = match shade {
            Shade::Light => ("typing-balls-light-v2.svg", Some(accent)),
            Shade::Dark => ("typing-balls-dark-v2.svg", Some(accent)),
            Shade::HighContrast => ("typing-balls-contrast.svg", None),
        };
        TypingBallsSource {
            url: format!("{}/{file}", chatsvc::teams_cdn::MESSAGING_BASE_URL).into(),
            highlight,
            side: (BOX_SIZE * scale_factor).round().max(1.) as u32,
        }
    }
}

pub enum TypingBallsLoader {}

impl Asset for TypingBallsLoader {
    type Source = TypingBallsSource;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let client = cx.http_client();
        let executor = cx.background_executor().clone();
        async move {
            let mut failures = 0;
            let body = loop {
                match download(client.as_ref(), &source.url).await {
                    Ok(body) => break body,
                    Err(_) => {
                        executor
                            .timer(RETRY_AFTER[failures.min(RETRY_AFTER.len() - 1)])
                            .await;
                        failures += 1;
                    }
                }
            };
            let svg = String::from_utf8(body)
                .map_err(|_| ImageCacheError::Asset("typing balls are not UTF-8".into()))?;
            let frames = sheet_frames(&svg, source.highlight, source.side)
                .map_err(|error| ImageCacheError::Asset(SharedString::from(error)))?;
            Ok(Arc::new(RenderImage::new(frames)))
        }
    }
}

async fn download(
    client: &dyn gpui_kit::http_client::HttpClient,
    url: &SharedUri,
) -> Result<Vec<u8>, ImageCacheError> {
    use futures_util::AsyncReadExt as _;
    let mut response = client.get(url.as_ref(), ().into(), true).await?;
    let mut body = Vec::new();
    response.body_mut().read_to_end(&mut body).await?;
    if !response.status().is_success() {
        return Err(ImageCacheError::BadStatus {
            uri: url.clone(),
            status: response.status(),
            body: String::new(),
        });
    }
    Ok(body)
}

/// Teams draws the coloured ball first and the resting grey balls after it.
fn recolor(svg: &str, highlight: u32) -> String {
    const FILL: &str = "fill=\"#";
    let Some(start) = svg.find(FILL).map(|at| at + FILL.len()) else {
        return svg.to_owned();
    };
    let Some(end) = svg[start..].find('"').map(|length| start + length) else {
        return svg.to_owned();
    };
    format!("{}{highlight:06x}{}", &svg[..start], &svg[end..])
}

/// The frames Teams shows from the sprite sheet, each `side` pixels square, in the BGRA
/// with straight alpha the renderer expects.
pub fn sheet_frames(svg: &str, highlight: Option<u32>, side: u32) -> Result<Vec<Frame>, String> {
    let svg = match highlight {
        Some(highlight) => recolor(svg, highlight),
        None => svg.to_owned(),
    };
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).map_err(|e| e.to_string())?;
    let size = tree.size();
    let side = side.max(1);
    let shown = ((size.height() / size.width()).round() as u32).clamp(1, STEPS);
    // Only the frames Teams shows are drawn; the pixmap clips the rest.
    let mut sheet = side
        .checked_mul(shown)
        .and_then(|height| tiny_skia::Pixmap::new(side, height))
        .ok_or("typing balls sheet too large")?;
    let scale = side as f32 / size.width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut sheet.as_mut(),
    );
    let delay = Delay::from_numer_denom_ms(LOOP.as_millis() as u32, STEPS);
    Ok((0..shown)
        .map(|index| {
            let frame = RgbaImage::from_fn(side, side, |x, y| {
                let pixel = sheet
                    .pixel(x, index * side + y)
                    .unwrap_or(tiny_skia::PremultipliedColorU8::TRANSPARENT)
                    .demultiply();
                Rgba([pixel.blue(), pixel.green(), pixel.red(), pixel.alpha()])
            });
            Frame::from_parts(frame, 0, 0, delay)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three frames of 10 units: a blue ball in the first, red in the second, nothing in the third.
    const SHEET: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 30"><path fill="#0000ff" d="M0 0h10v10H0z"/><path fill="#ff0000" d="M0 10h10v10H0z"/></svg>"##;

    fn bgra(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
        frame.buffer().get_pixel(x, y).0
    }

    #[test]
    fn the_sheet_splits_into_square_frames_teams_steps_through_in_2_3_seconds() {
        let frames = sheet_frames(SHEET, None, 4).unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].buffer().dimensions(), (4, 4));
        assert_eq!(bgra(&frames[0], 2, 2), [255, 0, 0, 255]);
        assert_eq!(bgra(&frames[1], 2, 2), [0, 0, 255, 255]);
        assert_eq!(bgra(&frames[2], 2, 2)[3], 0);
        let (numerator, denominator) = frames[0].delay().numer_denom_ms();
        assert_eq!(numerator * STEPS, denominator * 2300);
    }

    #[test]
    fn the_coloured_ball_takes_the_accent_and_the_grey_ones_stay() {
        let frames = sheet_frames(SHEET, Some(0x00ff00), 4).unwrap();
        assert_eq!(bgra(&frames[0], 2, 2), [0, 255, 0, 255]);
        assert_eq!(bgra(&frames[1], 2, 2), [0, 0, 255, 255]);
    }

    #[test]
    fn teams_never_shows_the_last_frame_of_its_69() {
        let tall = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 69"><path fill="#000" d="M0 0h1v1H0z"/></svg>"##;
        assert_eq!(sheet_frames(tall, None, 2).unwrap().len(), STEPS as usize);
    }

    #[test]
    fn each_shade_loads_the_teams_sheet_drawn_for_it() {
        let light = TypingBallsSource::new(Shade::Light, 0x123456, 2.);
        assert!(
            light
                .url
                .ends_with("/evergreen-assets/messaging/typing-balls-light-v2.svg")
        );
        assert_eq!((light.highlight, light.side), (Some(0x123456), 56));
        let dark = TypingBallsSource::new(Shade::Dark, 0x123456, 1.5);
        assert!(dark.url.ends_with("/typing-balls-dark-v2.svg"));
        assert_eq!(dark.side, 42);
        let contrast = TypingBallsSource::new(Shade::HighContrast, 0x123456, 1.);
        assert!(contrast.url.ends_with("/typing-balls-contrast.svg"));
        assert_eq!(contrast.highlight, None);
    }
}
