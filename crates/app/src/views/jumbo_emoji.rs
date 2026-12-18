use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use teams_core::JumboEmoji;

use super::frame_sheet::{Playback, frame_sheet, play_duration, still_frame};
use super::image_memory::bounded;
use crate::emoticons::{self, StripLoader};
use crate::theme;

const EMOTICON_SIZE: f32 = 50.;
const GLYPH_SIZE: f32 = 40.;
const EMOTICON_GAP: f32 = 4.;
/// When each big emoji started its one play. Kept for the app's lifetime, so rows that
/// are laid out off screen or rebuilt keep their start and a reopened chat does not replay.
#[derive(Default)]
struct PlayedEmoticons(HashMap<ElementId, Instant>);

impl Global for PlayedEmoticons {}

/// Server message id of a sent message to the key its pending row had, so the big emoji
/// keeps playing across the swap from the pending row to the server copy.
#[derive(Default)]
struct SentEmoticonKeys(HashMap<String, String>);

impl Global for SentEmoticonKeys {}

pub fn hand_over_sent(pending_key: &str, message_id: &str, cx: &mut App) {
    cx.default_global::<SentEmoticonKeys>()
        .0
        .insert(message_id.to_owned(), pending_key.to_owned());
}

fn play_start(id: &ElementId, active: bool, now: Instant, cx: &mut App) -> Option<Instant> {
    let played = cx.default_global::<PlayedEmoticons>();
    match played.0.get(id) {
        Some(started) => Some(*started),
        None if active => {
            played.0.insert(id.clone(), now);
            Some(now)
        }
        None => None,
    }
}

#[derive(IntoElement)]
struct JumboEmoticon {
    id: ElementId,
    emoji: JumboEmoji,
}

/// An emoji without a Teams picture: its Fluent Emoji 3D picture if there is one, else the font.
/// The font glyph stands in while the picture loads or if it cannot.
fn glyph(emoji: &JumboEmoji) -> AnyElement {
    let Some(path) = app_base::emoji::fluent::picture_path(&emoji.glyph) else {
        return font_glyph(&emoji.glyph);
    };
    let (loading, fallback) = (emoji.glyph.clone(), emoji.glyph.clone());
    img(SharedString::from(path))
        .size(px(EMOTICON_SIZE))
        .flex_none()
        .with_loading(move || font_glyph(&loading))
        .with_fallback(move || font_glyph(&fallback))
        .into_any_element()
}

fn font_glyph(glyph: &str) -> AnyElement {
    div()
        .h(px(EMOTICON_SIZE))
        .flex()
        .items_center()
        .text_size(px(GLYPH_SIZE))
        .font_family(theme::EMOJI_FONT_FAMILY)
        .text_color(theme::text())
        .child(emoticons::jumbo_presentation(glyph))
        .into_any_element()
}

impl RenderOnce for JumboEmoticon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(resolved) = emoticons::resolve(self.emoji.id.as_deref(), &self.emoji.glyph) else {
            return glyph(&self.emoji);
        };
        let images = match window.use_asset::<StripLoader>(&resolved.strip_source(), cx) {
            Some(Ok(images)) => images,
            Some(Err(_)) => return glyph(&self.emoji),
            None => return div().size(px(EMOTICON_SIZE)).into_any_element(),
        };
        let now = Instant::now();
        let started = play_start(&self.id, window.is_window_active(), now, cx);
        let playing =
            started.is_some_and(|started| now.duration_since(started) < resolved.loop_duration());
        let image = if playing {
            images.animated.clone()
        } else {
            images.still.clone()
        };
        let image_id = ElementId::Name(format!("{}-image", self.id).into());
        div()
            .id(self.id.clone())
            .size(px(EMOTICON_SIZE))
            .flex_none()
            .on_hover({
                let id = self.id;
                move |hovered, window, cx| {
                    if *hovered {
                        cx.default_global::<PlayedEmoticons>()
                            .0
                            .insert(id.clone(), Instant::now());
                        window.refresh();
                    }
                }
            })
            .child(img(ImageSource::Render(image)).id(image_id).size_full())
            .into_any_element()
    }
}

/// A big organisation's emoji plays like a big Teams emoticon: once when it first shows, and
/// again under the pointer. Its name stands in until its picture has loaded.
#[derive(IntoElement)]
struct JumboCustom {
    id: ElementId,
    name: String,
    path: Option<PathBuf>,
}

impl RenderOnce for JumboCustom {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let decoded = self
            .path
            .and_then(|path| match bounded(path) {
                ImageSource::Custom(load) => load(window, cx),
                _ => None,
            })
            .and_then(Result::ok);
        let Some(image) = decoded else {
            return div()
                .h(px(EMOTICON_SIZE))
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(theme::text())
                .child(format!(":{}:", self.name))
                .into_any_element();
        };
        let now = Instant::now();
        let started = play_start(&self.id, window.is_window_active(), now, cx)
            .filter(|started| now.duration_since(*started) < play_duration(&image));
        let picture = match started {
            Some(started) => {
                // A fresh element per play, so a replay starts at the first frame.
                let mut hasher = DefaultHasher::new();
                started.hash(&mut hasher);
                let play =
                    ElementId::Name(format!("{}-play-{:x}", self.id, hasher.finish()).into());
                frame_sheet(play, image, Playback::Times(1))
            }
            None => still_frame(image),
        };
        div()
            .id(self.id.clone())
            .size(px(EMOTICON_SIZE))
            .flex_none()
            .on_hover({
                let id = self.id;
                move |hovered, window, cx| {
                    if *hovered {
                        cx.default_global::<PlayedEmoticons>()
                            .0
                            .insert(id.clone(), Instant::now());
                        window.refresh();
                    }
                }
            })
            .child(picture)
            .into_any_element()
    }
}

pub fn jumbo_row(
    message_key: &str,
    jumbo: &[JumboEmoji],
    own: bool,
    directory: &crate::data::Directory,
    cx: &App,
) -> Div {
    let message_key = cx
        .try_global::<SentEmoticonKeys>()
        .and_then(|sent| sent.0.get(message_key))
        .map_or(message_key, String::as_str);
    h_flex()
        .gap(px(EMOTICON_GAP))
        .when(own, |row| row.justify_end())
        .children(jumbo.iter().enumerate().map(|(index, emoji)| {
            let id = ElementId::Name(format!("jumbo-{message_key}-{index}").into());
            if let Some(custom) = emoji.id.as_deref().and_then(chatsvc::custom_emoji) {
                return JumboCustom {
                    id,
                    name: custom.name.to_owned(),
                    path: directory
                        .image(&custom.image_url())
                        .map(|image| image.path.clone()),
                }
                .into_any_element();
            }
            JumboEmoticon {
                id,
                emoji: emoji.clone(),
            }
            .into_any_element()
        }))
}
