use crate::views::image_memory::bounded;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::PopoverState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    h_flex,
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use teams_core::Gif;

use super::emoji_popup::custom_image;
use super::frame_sheet::{Playback, frame_sheet};
use super::image_memory::release;
use super::skin_tone_choices::{tone_badge, tone_choices};
use super::widgets::symbol;
use crate::active_locale::ActiveLocale;
use crate::app_state::{AppEvent, AppState};
use crate::emoji;
use crate::emoticons::{self, Emoticon, StripImages, StripLoader, StripSource};
use crate::gifs::{self, GifError};
use crate::i18n::{tr, tr_with};
use crate::remote_image::{RemoteImage, image_source};
use crate::rows::custom_emoji_image;
use crate::stickers::{self, Sticker};
use crate::theme;

const TAB_KEY: &str = "fun_picker_tab";
/// Teams' picker is 316 px wide.
const WIDTH: f32 = 316.;
const HEIGHT: f32 = 440.;
const PADDING: f32 = 8.;
const CONTENT_WIDTH: f32 = WIDTH - 2. * PADDING;
/// Teams lays its emoji out six to a row, each a 46 px button with a 30 px picture.
const EMOJI_COLUMNS: usize = 6;
const EMOJI_CELL: f32 = 46.;
const EMOTICON_SIZE: f32 = 30.;
const EMOJI_HEADER: f32 = 32.;
const EMOJI_SEARCH_LIMIT: usize = 240;
/// Teams' section toolbar under the emoji.
const SECTION_BAR: f32 = 52.;
const SECTION_TAB_SIZE: f32 = 26.;
const SECTION_ICON_SIZE: f32 = 18.;
/// Teams plays an emoticon three times when the pointer lands on it.
const HOVER_LOOPS: u32 = 3;
const RECENT_LABEL: &str = "fun_picker.recent";
const CUSTOM_LABEL: &str = "fun_picker.custom";
const GIF_COLUMNS: usize = 3;
const GIF_GAP: f32 = 6.;
const GIF_DEBOUNCE: Duration = Duration::from_millis(300);
const GIF_MIN_HEIGHT: f32 = 48.;
const GIF_MAX_HEIGHT: f32 = 200.;
const GIF_PLACEHOLDER_HEIGHTS: [f32; 9] = [90., 70., 110., 80., 100., 70., 100., 90., 80.];
const STICKER_COLUMNS: usize = 4;
const STICKER_GAP: f32 = 6.;
const TILE_RADIUS: f32 = 6.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Emoji,
    Gif,
    Sticker,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Emoji, Tab::Gif, Tab::Sticker];

    fn key(self) -> &'static str {
        match self {
            Tab::Emoji => "emoji",
            Tab::Gif => "gif",
            Tab::Sticker => "sticker",
        }
    }

    fn from_key(key: &str) -> Option<Tab> {
        Tab::ALL.into_iter().find(|tab| tab.key() == key)
    }

    fn label(self) -> String {
        match self {
            Tab::Emoji => tr("fun_picker.tab_emoji"),
            Tab::Gif => tr("fun_picker.tab_gif"),
            Tab::Sticker => tr("fun_picker.tab_sticker"),
        }
    }

    fn placeholder(self) -> String {
        match self {
            Tab::Emoji => tr("fun_picker.search_emoji"),
            Tab::Gif => tr("fun_picker.search_gifs"),
            Tab::Sticker => tr("fun_picker.search_stickers"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StickerChip {
    Popular,
    Category(&'static str),
}

enum GifState {
    Loading,
    Ready(Vec<Gif>),
    Failed,
    Disabled,
}

/// What a cell of the emoji tab shows and inserts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PickerItem {
    /// A Teams emoticon: its picture, inserted as that emoticon.
    Emoticon(&'static Emoticon),
    /// An emoji Teams has no picture for, from the font.
    Glyph(String),
    /// An emoji of the organisation, by its catalog key.
    Custom(String),
}

impl PickerItem {
    /// Recent entries and search results: glyphs, custom keys and picks by emoticon id.
    fn of(entry: &str) -> PickerItem {
        if chatsvc::custom_emoji(entry).is_some() {
            return PickerItem::Custom(entry.to_owned());
        }
        if let Some(emoticon) = emoji::picked_id(entry).and_then(emoticons::by_id) {
            return PickerItem::Emoticon(emoticon);
        }
        match emoticons::resolve(None, entry) {
            Some(resolved) => PickerItem::Emoticon(resolved.emoticon),
            None => PickerItem::Glyph(entry.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EmojiRow {
    Header(&'static str),
    Cells(Vec<PickerItem>),
}

pub enum FunPickerEvent {
    /// An emoji glyph, with the emoticon id when the glyph alone would send another one.
    Emoji {
        glyph: String,
        id: Option<String>,
    },
    /// An emoji of the organisation.
    Custom(String),
    Image(RemoteImage),
}

/// The emoticon playing under the pointer: Teams plays it three times.
struct HoverPlay {
    cell: usize,
    strip: StripSource,
    /// Set once the strip has loaded, to hand its frames back when the play ends.
    loaded: Option<Arc<StripImages>>,
    /// A fresh element per play, so it starts at its first frame.
    generation: u64,
}

/// What the skin tone menu of a cell tones.
#[derive(Clone)]
enum ToneTarget {
    Emoticon(&'static Emoticon),
    Glyph(String),
}

pub struct FunPicker {
    app: Entity<AppState>,
    input: Entity<InputState>,
    tab: Tab,
    query: String,
    recent: emoji::Recent,
    popover: Option<WeakEntity<PopoverState>>,
    skin_tone: u8,
    tone_menu: Option<(ToneTarget, Point<Pixels>)>,
    emoji_rows: Vec<EmojiRow>,
    /// Headers are lower than rows of emoji, so the list measures each row.
    emoji_list: ListState,
    /// The toolbar section the user clicked, marked until they scroll: a short last section
    /// cannot scroll up to the top of the list, so the top row does not tell.
    chosen_section: Option<usize>,
    playing: Option<HoverPlay>,
    plays: u64,
    gifs: GifState,
    gif_generation: u64,
    gif_task: Option<Task<()>>,
    chip: StickerChip,
    sticker_rows: Vec<Vec<&'static Sticker>>,
    sticker_scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<FunPickerEvent> for FunPicker {}

fn chunked(items: Vec<PickerItem>) -> Vec<EmojiRow> {
    items
        .chunks(EMOJI_COLUMNS)
        .map(|chunk| EmojiRow::Cells(chunk.to_vec()))
        .collect()
}

/// Like Teams: the recent emoji, the Teams sections with every emoticon by its own picture,
/// then the organisation's emoji. A search lists matches without sections.
fn emoji_rows(query: &str, recent: &[String], custom: &[String]) -> Vec<EmojiRow> {
    if !query.is_empty() {
        let mut found: Vec<PickerItem> = Vec::new();
        let mut push = |item: PickerItem| {
            if !found.contains(&item) {
                found.push(item);
            }
        };
        for found in emoji::search(query, recent, EMOJI_SEARCH_LIMIT) {
            push(PickerItem::of(found.glyph));
        }
        for emoticon in emoticons::named(query) {
            push(PickerItem::Emoticon(emoticon));
        }
        let query = query.to_lowercase();
        for key in custom {
            if chatsvc::custom_emoji(key)
                .is_some_and(|emoji| emoji.name.to_lowercase().contains(&query))
            {
                push(PickerItem::Custom(key.clone()));
            }
        }
        return chunked(found);
    }
    let mut rows = Vec::new();
    if !recent.is_empty() {
        rows.push(EmojiRow::Header(RECENT_LABEL));
        rows.extend(chunked(
            recent.iter().map(|entry| PickerItem::of(entry)).collect(),
        ));
    }
    for category in emoticons::categories() {
        rows.push(EmojiRow::Header(category.label));
        rows.extend(chunked(
            category
                .emoticons
                .iter()
                .map(|emoticon| PickerItem::Emoticon(emoticon))
                .collect(),
        ));
    }
    if !custom.is_empty() {
        rows.push(EmojiRow::Header(CUSTOM_LABEL));
        rows.extend(chunked(
            custom.iter().cloned().map(PickerItem::Custom).collect(),
        ));
    }
    rows
}

/// The icon of a section in the toolbar, after Teams' icons.
fn section_symbol(label: &str) -> &'static str {
    match label {
        RECENT_LABEL => "schedule",
        "fun_picker.category.smileys" => "mood",
        "fun_picker.category.hands" => "back_hand",
        "fun_picker.category.people" => "group",
        "fun_picker.category.animals" => "pets",
        "fun_picker.category.food" => "restaurant",
        "fun_picker.category.travel" => "emoji_transportation",
        "fun_picker.category.objects" => "lightbulb",
        "fun_picker.category.activities" => "sports_soccer",
        "fun_picker.category.symbols" => "tag",
        _ => "add_reaction",
    }
}

/// The toolbar name of a section: Teams calls the organisation's section "Your org's emoji".
fn section_name(label: &str) -> String {
    if label == CUSTOM_LABEL {
        tr("fun_picker.custom_tab")
    } else {
        tr(label)
    }
}

/// Each section of the emoji list: its name, its toolbar icon and its first row.
/// A search lists no sections.
fn emoji_sections(rows: &[EmojiRow]) -> Vec<(&'static str, &'static str, usize)> {
    rows.iter()
        .enumerate()
        .filter_map(|(row, item)| match item {
            EmojiRow::Header(label) => Some((*label, section_symbol(label), row)),
            EmojiRow::Cells(_) => None,
        })
        .collect()
}

/// The section the list shows at its top: the last one starting at or above it.
fn active_section(
    sections: &[(&'static str, &'static str, usize)],
    top_row: usize,
) -> Option<usize> {
    sections
        .iter()
        .rposition(|(_, _, row)| *row <= top_row)
        .or((!sections.is_empty()).then_some(0))
}

fn sticker_rows(query: &str, chip: StickerChip) -> Vec<Vec<&'static Sticker>> {
    let stickers = if !query.is_empty() {
        stickers::search(query)
    } else {
        match chip {
            StickerChip::Popular => stickers::popular(),
            StickerChip::Category(category) => stickers::in_category(category),
        }
    };
    stickers
        .chunks(STICKER_COLUMNS)
        .map(<[&Sticker]>::to_vec)
        .collect()
}

/// Indices per column; each item goes to the currently shortest column.
fn masonry(heights: &[f32], columns: usize) -> Vec<Vec<usize>> {
    let mut layout: Vec<Vec<usize>> = vec![Vec::new(); columns];
    let mut totals = vec![0_f32; columns];
    for (index, height) in heights.iter().enumerate() {
        let shortest = totals
            .iter()
            .enumerate()
            .min_by(|left, right| left.1.total_cmp(right.1))
            .map_or(0, |(column, _)| column);
        layout[shortest].push(index);
        totals[shortest] += height + GIF_GAP;
    }
    layout
}

fn gif_tile_width() -> f32 {
    (CONTENT_WIDTH - GIF_GAP * (GIF_COLUMNS - 1) as f32) / GIF_COLUMNS as f32
}

fn gif_tile_height(gif: &Gif) -> f32 {
    let ratio = gif.preview_height as f32 / gif.preview_width.max(1) as f32;
    (gif_tile_width() * ratio).clamp(GIF_MIN_HEIGHT, GIF_MAX_HEIGHT)
}

fn sticker_tile_size() -> f32 {
    (CONTENT_WIDTH - STICKER_GAP * (STICKER_COLUMNS - 1) as f32) / STICKER_COLUMNS as f32
}

/// Teams loads the 60 px files on high-density screens and the 30 px ones elsewhere.
fn picture_size(window: &Window) -> u32 {
    if window.scale_factor() > 1. { 60 } else { 30 }
}

/// What picking `target` in skin tone `tone` inserts.
fn toned(target: &ToneTarget, tone: u8) -> FunPickerEvent {
    let (glyph, id) = match target {
        ToneTarget::Emoticon(emoticon) => emoticon.picked(tone),
        ToneTarget::Glyph(glyph) => (emoticons::with_tone(glyph, tone), None),
    };
    FunPickerEvent::Emoji { glyph, id }
}

/// A play's strip holds every frame of the animation: it leaves the asset cache, and its frames
/// leave the GPU once no window can show them.
fn release_play(play: Option<HoverPlay>, cx: &mut App) {
    let Some(play) = play else {
        return;
    };
    cx.remove_asset::<StripLoader>(&play.strip);
    if let Some(images) = play.loaded {
        release(images.animated.clone(), cx);
        release(images.still.clone(), cx);
    }
}

fn font_glyph(glyph: &str) -> Div {
    div()
        .text_size(px(24.))
        .font_family(theme::EMOJI_FONT_FAMILY)
        .child(emoticons::emoji_presentation(glyph))
}

impl FunPicker {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(Tab::Emoji.placeholder()));
        let subscriptions = [
            cx.subscribe_in(&input, window, Self::on_input_event),
            cx.observe_global_in::<ActiveLocale>(window, |this, window, cx| {
                this.input.update(cx, |input, cx| {
                    input.set_placeholder(this.tab.placeholder(), window, cx);
                });
                if this.tab == Tab::Emoji && !this.query.is_empty() {
                    this.refresh(false, cx);
                }
            }),
            cx.subscribe(&app, |this, _, event: &AppEvent, cx| {
                if this.tab != Tab::Emoji {
                    return;
                }
                match event {
                    AppEvent::CustomEmoji => this.rebuild_emoji(true, cx),
                    AppEvent::Images(_) if !this.app.read(cx).custom_emoji.is_empty() => {
                        cx.notify()
                    }
                    _ => {}
                }
            }),
        ];
        let recent = emoji::Recent::load(&app.read(cx).store);
        let skin_tone = teams_core::skin_tone(&app.read(cx).store);
        let mut picker = FunPicker {
            app,
            input,
            tab: Tab::Emoji,
            query: String::new(),
            emoji_rows: Vec::new(),
            recent,
            popover: None,
            skin_tone,
            tone_menu: None,
            emoji_list: ListState::new(0, ListAlignment::Top, px(EMOJI_CELL * 4.)),
            chosen_section: None,
            playing: None,
            plays: 0,
            gifs: GifState::Loading,
            gif_generation: 0,
            gif_task: None,
            chip: StickerChip::Popular,
            sticker_rows: sticker_rows("", StickerChip::Popular),
            sticker_scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        let view = cx.weak_entity();
        picker.emoji_list.set_scroll_handler(move |_, _, cx| {
            view.update(cx, |picker, _| picker.chosen_section = None)
                .ok();
        });
        picker.rebuild_emoji(false, cx);
        picker
    }

    pub fn set_popover(&mut self, popover: WeakEntity<PopoverState>) {
        self.popover = Some(popover);
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.app.read(cx).store.clone();
        self.recent.reload(&store);
        self.skin_tone = teams_core::skin_tone(&store);
        // The organisation's emoji are a section of the picker, as in Teams.
        self.app.update(cx, AppState::load_custom_emoji);
        self.tab = store
            .meta(TAB_KEY)
            .ok()
            .flatten()
            .and_then(|key| Tab::from_key(&key))
            .unwrap_or(Tab::Emoji);
        self.show_tab(window, cx);
    }

    fn set_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if tab == self.tab {
            return;
        }
        self.tab = tab;
        let _ = self.app.read(cx).store.set_meta(TAB_KEY, tab.key());
        self.show_tab(window, cx);
    }

    fn show_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        let placeholder = self.tab.placeholder();
        self.input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.set_placeholder(placeholder, window, cx);
            state.focus(window, cx);
        });
        self.refresh(false, cx);
    }

    /// Rebuilds the emoji list, at its top or where it was scrolled.
    fn rebuild_emoji(&mut self, keep_scroll: bool, cx: &mut Context<Self>) {
        let custom = self.app.read(cx).custom_emoji.clone();
        self.emoji_rows = emoji_rows(&self.query, &self.recent.picker_entries(&custom), &custom);
        let top = self.emoji_list.logical_scroll_top();
        self.emoji_list.reset(self.emoji_rows.len());
        if keep_scroll && top.item_ix < self.emoji_rows.len() {
            self.emoji_list.scroll_to(top);
        }
        self.chosen_section = None;
        // Cells move, so whatever played is gone.
        let play = self.playing.take();
        release_play(play, cx);
        cx.notify();
    }

    fn refresh(&mut self, debounce: bool, cx: &mut Context<Self>) {
        self.tone_menu = None;
        match self.tab {
            Tab::Emoji => self.rebuild_emoji(false, cx),
            Tab::Gif => self.search_gifs(debounce, cx),
            Tab::Sticker => {
                self.sticker_rows = sticker_rows(&self.query, self.chip);
                self.sticker_scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
        cx.notify();
    }

    fn on_input_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let query = input.read(cx).value().trim().to_owned();
                if query != self.query {
                    self.query = query;
                    self.refresh(true, cx);
                }
            }
            InputEvent::PressEnter { .. } if self.tab == Tab::Emoji => {
                let first = self.emoji_rows.iter().find_map(|row| match row {
                    EmojiRow::Cells(items) => items.first().cloned(),
                    EmojiRow::Header(_) => None,
                });
                if let Some(item) = first.filter(|_| !self.query.is_empty()) {
                    self.pick_item(&item, cx);
                }
            }
            _ => {}
        }
    }

    fn search_gifs(&mut self, debounce: bool, cx: &mut Context<Self>) {
        self.gif_generation += 1;
        let generation = self.gif_generation;
        self.gifs = GifState::Loading;
        let query = self.query.clone();
        let (demo, engine) = {
            let state = self.app.read(cx);
            (state.mode.demo, state.engine.clone())
        };
        self.gif_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor().timer(GIF_DEBOUNCE).await;
            }
            let outcome = gifs::search(engine, demo, query)
                .await
                .unwrap_or(Err(GifError::Failed));
            this.update(cx, |this, cx| {
                if this.gif_generation != generation {
                    return;
                }
                this.gifs = match outcome {
                    Ok(found) => GifState::Ready(found),
                    Err(GifError::Disabled) => GifState::Disabled,
                    Err(GifError::Failed) => GifState::Failed,
                };
                cx.notify();
            })
            .ok();
        }));
    }

    /// The glyph and send id a click on `item` inserts, in the picker's skin tone.
    fn picked(&self, item: &PickerItem) -> FunPickerEvent {
        match item {
            PickerItem::Emoticon(emoticon) => {
                toned(&ToneTarget::Emoticon(emoticon), self.skin_tone)
            }
            PickerItem::Glyph(glyph) => toned(&ToneTarget::Glyph(glyph.clone()), self.skin_tone),
            PickerItem::Custom(key) => FunPickerEvent::Custom(key.clone()),
        }
    }

    fn pick_item(&mut self, item: &PickerItem, cx: &mut Context<Self>) {
        let picked = self.picked(item);
        self.pick(picked, cx);
    }

    fn pick(&mut self, picked: FunPickerEvent, cx: &mut Context<Self>) {
        match &picked {
            FunPickerEvent::Emoji { glyph, id } => self.recent.push(&emoji::recent_key(
                &emoticons::without_tone(glyph),
                id.as_deref(),
            )),
            FunPickerEvent::Custom(key) => self.recent.push(key),
            FunPickerEvent::Image(_) => {}
        }
        self.refresh(false, cx);
        cx.emit(picked);
    }

    fn pick_tone(&mut self, target: &ToneTarget, tone: u8, cx: &mut Context<Self>) {
        self.skin_tone = tone;
        self.app
            .update(cx, |state, cx| state.set_skin_tone(tone, cx));
        self.pick(toned(target, tone), cx);
    }

    fn render_tone_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (target, position) = self.tone_menu.clone()?;
        let glyph = match &target {
            ToneTarget::Emoticon(emoticon) => emoticon.glyph.to_owned(),
            ToneTarget::Glyph(glyph) => glyph.clone(),
        };
        let (pick_view, dismiss_view) = (cx.entity().downgrade(), cx.entity().downgrade());
        Some(tone_choices(
            "fun-picker-tones",
            position,
            &glyph,
            self.skin_tone,
            Rc::new(move |tone, _, cx| {
                pick_view
                    .update(cx, |this, cx| this.pick_tone(&target, tone, cx))
                    .ok();
            }),
            Rc::new(move |_, cx| {
                dismiss_view
                    .update(cx, |this, cx| {
                        this.tone_menu = None;
                        cx.notify();
                    })
                    .ok();
            }),
        ))
    }

    fn pick_image(&mut self, image: RemoteImage, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popover) = &self.popover {
            popover
                .update(cx, |state, cx| state.dismiss(window, cx))
                .ok();
        }
        cx.emit(FunPickerEvent::Image(image));
    }

    fn select_chip(&mut self, chip: StickerChip, cx: &mut Context<Self>) {
        self.chip = chip;
        self.refresh(false, cx);
    }

    fn tab_button(&self, tab: Tab, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = tab == self.tab;
        div()
            .id(("fun-picker-tab", tab as usize))
            .h(px(32.))
            .px(px(14.))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .border_b_2()
            .border_color(if selected {
                theme::accent()
            } else {
                transparent_black()
            })
            .text_color(if selected {
                theme::accent_text()
            } else {
                theme::text_muted()
            })
            .hover(|button| button.text_color(theme::text_strong()))
            .child(tab.label())
            .on_click(cx.listener(move |this, _, window, cx| this.set_tab(tab, window, cx)))
    }

    fn search_field(&self) -> Div {
        div()
            .h(px(32.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(8.))
            .bg(theme::popup_hover())
            .child(Input::new(&self.input).appearance(false).bordered(false))
    }

    fn message(text: String) -> Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .items_center()
            .justify_center()
            .text_size(px(12.5))
            .text_color(theme::text_muted())
            .child(text)
    }

    /// Teams plays the emoticon under the pointer; leaving it stops the play. Hover events of
    /// two cells come in either order, so whatever played before is released on any change.
    fn hover_cell(
        &mut self,
        cell: usize,
        hovered: bool,
        strip: Option<StripSource>,
        cx: &mut Context<Self>,
    ) {
        let playing_here = self.playing.as_ref().is_some_and(|play| play.cell == cell);
        let next = match (hovered, playing_here) {
            (true, false) => strip.map(|strip| {
                self.plays += 1;
                HoverPlay {
                    cell,
                    strip,
                    loaded: None,
                    generation: self.plays,
                }
            }),
            (false, true) => None,
            _ => return,
        };
        let previous = std::mem::replace(&mut self.playing, next);
        release_play(previous, cx);
        cx.notify();
    }

    /// Teams' still picture, or its animation while it plays under the pointer: three loops
    /// from when the strip has loaded, then the first frame, which is the still picture.
    fn emoticon_picture(
        &mut self,
        emoticon: &'static Emoticon,
        cell: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let tone = self.skin_tone;
        if let Some(play) = self.playing.as_mut().filter(|play| play.cell == cell)
            && let Some(Ok(images)) = window.use_asset::<StripLoader>(&play.strip, cx)
        {
            play.loaded = Some(images.clone());
            return div()
                .size(px(EMOTICON_SIZE))
                .flex_none()
                .child(frame_sheet(
                    ("fun-picker-play", play.generation as usize),
                    images.animated.clone(),
                    Playback::Times(HOVER_LOOPS),
                ))
                .into_any_element();
        }
        let glyph = emoticon.glyph_with_tone(tone);
        img(bounded(image_source(
            &emoticon.still_url(picture_size(window), tone),
        )))
        .size(px(EMOTICON_SIZE))
        .flex_none()
        .with_fallback(move || font_glyph(&glyph).into_any_element())
        .into_any_element()
    }

    fn emoji_cell(
        &mut self,
        item: &PickerItem,
        cell: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strip = match item {
            PickerItem::Emoticon(emoticon) => {
                Some(emoticon.strip_source(picture_size(window), self.skin_tone))
            }
            _ => None,
        };
        let hover_strip = strip.clone();
        let picked = item.clone();
        let base = div()
            .id(("fun-picker-emoji", cell))
            .relative()
            .size(px(EMOJI_CELL))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|cell| cell.bg(theme::popup_hover()))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.hover_cell(cell, *hovered, hover_strip.clone(), cx)
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.pick_item(&picked, cx)));
        let (base, toneable) = match item {
            PickerItem::Emoticon(emoticon) => {
                let picture = self.emoticon_picture(emoticon, cell, window, cx);
                let name = emoticon.description();
                let base = base
                    .child(picture)
                    .tooltip(move |window, cx| Tooltip::new(name).build(window, cx));
                let toned = emoticon
                    .is_diverse()
                    .then_some(ToneTarget::Emoticon(emoticon));
                (base, toned)
            }
            PickerItem::Glyph(glyph) => {
                let shown = emoticons::with_tone(glyph, self.skin_tone);
                let toned = emoticons::is_toneable(glyph).then(|| ToneTarget::Glyph(glyph.clone()));
                (base.child(font_glyph(&shown)), toned)
            }
            PickerItem::Custom(key) => {
                let directory = &self.app.read(cx).directory;
                let picture = custom_image(key, directory, EMOTICON_SIZE);
                let name = crate::rows::reaction_text(key);
                let base = base
                    .overflow_hidden()
                    .child(picture)
                    .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx));
                (base, None)
            }
        };
        match toneable {
            Some(target) => base
                .child(tone_badge())
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.tone_menu = Some((target.clone(), event.position));
                        cx.notify();
                    }),
                )
                .into_any_element(),
            None => base.into_any_element(),
        }
    }

    fn emoji_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let items = match &self.emoji_rows[index] {
            EmojiRow::Header(key) => {
                return div()
                    .h(px(EMOJI_HEADER))
                    .flex()
                    .items_end()
                    .pb(px(6.))
                    .px(px(4.))
                    .text_size(px(12.))
                    .text_color(theme::text())
                    .child(tr(key))
                    .into_any_element();
            }
            // The cells borrow the picker mutably, to note the strip a play has loaded.
            EmojiRow::Cells(items) => items.clone(),
        };
        let mut images = Vec::new();
        let cells = items
            .iter()
            .enumerate()
            .map(|(column, item)| {
                if let PickerItem::Custom(key) = item
                    && let Some(image) = custom_emoji_image(key)
                    && self.app.read(cx).directory.image(&image.url).is_none()
                {
                    images.push(image);
                }
                self.emoji_cell(item, index * EMOJI_COLUMNS + column, window, cx)
            })
            .collect::<Vec<_>>();
        if !images.is_empty() {
            let app = self.app.clone();
            cx.defer(move |cx| app.update(cx, |state, cx| state.request_images(images, cx)));
        }
        h_flex()
            .h(px(EMOJI_CELL))
            .children(cells)
            .into_any_element()
    }

    fn render_emoji(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.emoji_rows.is_empty() {
            return Self::message(tr_with(
                "fun_picker.no_emoji_results",
                &[("query", &self.query)],
            ))
            .into_any_element();
        }
        let list = list(
            self.emoji_list.clone(),
            cx.processor(|this, index: usize, window, cx| this.emoji_row(index, window, cx)),
        )
        .size_full();
        let sections = emoji_sections(&self.emoji_rows);
        v_flex()
            .size_full()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px((CONTENT_WIDTH - EMOJI_CELL * EMOJI_COLUMNS as f32) / 2.))
                    .child(list),
            )
            .when(!sections.is_empty(), |body| {
                body.child(self.section_tabs(sections, cx))
            })
            .into_any_element()
    }

    /// Like Teams: an icon per section under the list, the one shown at the top marked.
    fn section_tabs(
        &self,
        sections: Vec<(&'static str, &'static str, usize)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let active = self
            .chosen_section
            .or_else(|| active_section(&sections, self.emoji_list.logical_scroll_top().item_ix));
        let tabs = sections
            .into_iter()
            .enumerate()
            .map(|(position, (label, icon, row))| {
                let selected = active == Some(position);
                div()
                    .id(("fun-picker-section", position))
                    .size(px(SECTION_TAB_SIZE))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |tab| tab.bg(theme::popup_hover()))
                    .hover(|tab| tab.bg(theme::popup_hover()))
                    .child(symbol(
                        icon,
                        SECTION_ICON_SIZE,
                        if selected {
                            theme::text_strong()
                        } else {
                            theme::text_muted()
                        },
                    ))
                    .tooltip(move |window, cx| Tooltip::new(section_name(label)).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.emoji_list.scroll_to(ListOffset {
                            item_ix: row,
                            offset_in_item: px(0.),
                        });
                        this.chosen_section = Some(position);
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        h_flex()
            .flex_none()
            .h(px(SECTION_BAR))
            .border_t_1()
            .border_color(theme::border())
            .justify_between()
            .children(tabs)
    }

    fn gif_tile(&self, gif: &Gif, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let picked = RemoteImage::gif(gif);
        div()
            .id(("fun-picker-gif", index))
            .w(px(gif_tile_width()))
            .h(px(gif_tile_height(gif)))
            .flex_none()
            .rounded(px(TILE_RADIUS))
            .overflow_hidden()
            .bg(theme::surface_raised())
            .cursor_pointer()
            .hover(|tile| tile.opacity(0.85))
            .child(
                img(bounded(image_source(&gif.preview_url)))
                    .id(("fun-picker-gif-image", index))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.pick_image(picked.clone(), window, cx)),
            )
            .into_any_element()
    }

    fn gif_columns(columns: Vec<Vec<AnyElement>>) -> AnyElement {
        h_flex()
            .w_full()
            .items_start()
            .gap(px(GIF_GAP))
            .children(
                columns
                    .into_iter()
                    .map(|column| v_flex().gap(px(GIF_GAP)).children(column)),
            )
            .into_any_element()
    }

    fn render_gifs(&self, cx: &mut Context<Self>) -> AnyElement {
        let body = match &self.gifs {
            GifState::Loading => {
                let layout = masonry(&GIF_PLACEHOLDER_HEIGHTS, GIF_COLUMNS);
                Self::gif_columns(
                    layout
                        .into_iter()
                        .map(|column| {
                            column
                                .into_iter()
                                .map(|index| {
                                    div()
                                        .w(px(gif_tile_width()))
                                        .h(px(GIF_PLACEHOLDER_HEIGHTS[index]))
                                        .flex_none()
                                        .rounded(px(TILE_RADIUS))
                                        .bg(theme::surface_raised())
                                        .into_any_element()
                                })
                                .collect()
                        })
                        .collect(),
                )
            }
            GifState::Ready(found) if found.is_empty() => {
                let text = if self.query.is_empty() {
                    tr("fun_picker.no_gifs")
                } else {
                    tr_with("fun_picker.no_gifs_results", &[("query", &self.query)])
                };
                return Self::message(text).into_any_element();
            }
            GifState::Ready(found) => {
                let heights: Vec<f32> = found.iter().map(gif_tile_height).collect();
                let layout = masonry(&heights, GIF_COLUMNS);
                Self::gif_columns(
                    layout
                        .into_iter()
                        .map(|column| {
                            column
                                .into_iter()
                                .map(|index| self.gif_tile(&found[index], index, cx))
                                .collect()
                        })
                        .collect(),
                )
            }
            GifState::Failed => {
                return Self::message(tr("fun_picker.gifs_failed"))
                    .child(
                        div()
                            .id("fun-picker-gif-retry")
                            .h(px(28.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .bg(theme::popup_hover())
                            .text_color(theme::text())
                            .cursor_pointer()
                            .hover(|button| button.bg(theme::border_strong()))
                            .child(tr("common.retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(false, cx))),
                    )
                    .into_any_element();
            }
            GifState::Disabled => {
                return Self::message(tr("fun_picker.gifs_disabled")).into_any_element();
            }
        };
        div()
            .id("fun-picker-gifs")
            .size_full()
            .overflow_y_scrollbar()
            .child(body)
            .into_any_element()
    }

    fn sticker_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let size = sticker_tile_size();
        let tiles = self.sticker_rows[index]
            .iter()
            .enumerate()
            .map(|(column, sticker)| {
                let picked = RemoteImage::sticker(sticker);
                div()
                    .id(("fun-picker-sticker", index * STICKER_COLUMNS + column))
                    .size(px(size))
                    .flex_none()
                    .p(px(4.))
                    .rounded(px(TILE_RADIUS))
                    .bg(theme::popup_hover())
                    .cursor_pointer()
                    .hover(|tile| tile.bg(theme::border_strong()))
                    .child(
                        img(bounded(image_source(&sticker.url())))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_image(picked.clone(), window, cx)
                    }))
            });
        h_flex()
            .h(px(size + STICKER_GAP))
            .gap(px(STICKER_GAP))
            .children(tiles)
            .into_any_element()
    }

    fn chip_button(&self, chip: StickerChip, cx: &mut Context<Self>) -> Stateful<Div> {
        let (label, id) = match chip {
            StickerChip::Popular => (tr("fun_picker.popular"), "popular"),
            StickerChip::Category(category) => (stickers::category_label(category), category),
        };
        let selected = self.query.is_empty() && chip == self.chip;
        div()
            .id(ElementId::Name(format!("fun-picker-chip-{id}").into()))
            .h(px(26.))
            .px(px(10.))
            .flex_none()
            .flex()
            .items_center()
            .rounded_full()
            .cursor_pointer()
            .text_size(px(12.))
            .when(selected, |button| {
                button
                    .bg(theme::accent_soft())
                    .text_color(theme::accent_text())
            })
            .when(!selected, |button| {
                button
                    .bg(theme::surface_raised())
                    .text_color(theme::text_muted())
                    .hover(|button| button.text_color(theme::text_strong()))
            })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.select_chip(chip, cx)))
    }

    fn render_stickers(&self, cx: &mut Context<Self>) -> AnyElement {
        let chips = std::iter::once(StickerChip::Popular)
            .chain(
                stickers::categories()
                    .into_iter()
                    .map(StickerChip::Category),
            )
            .map(|chip| self.chip_button(chip, cx))
            .collect::<Vec<_>>();
        let grid = if self.sticker_rows.is_empty() {
            Self::message(tr_with(
                "fun_picker.no_stickers_results",
                &[("query", &self.query)],
            ))
            .into_any_element()
        } else {
            uniform_list(
                "fun-picker-sticker-list",
                self.sticker_rows.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|index| this.sticker_row(index, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.sticker_scroll)
            .size_full()
            .into_any_element()
        };
        v_flex()
            .size_full()
            .gap(px(8.))
            .child(
                h_flex()
                    .id("fun-picker-chips")
                    .w_full()
                    .flex_none()
                    .gap(px(6.))
                    .overflow_x_scroll()
                    .children(chips),
            )
            .child(div().flex_1().min_h_0().child(grid))
            .into_any_element()
    }
}

impl Render for FunPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = Tab::ALL.map(|tab| self.tab_button(tab, cx));
        let body = match self.tab {
            Tab::Emoji => self.render_emoji(cx),
            Tab::Gif => self.render_gifs(cx),
            Tab::Sticker => self.render_stickers(cx),
        };
        v_flex()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .gap(px(8.))
            .p(px(PADDING))
            .when(self.tab == Tab::Emoji, |picker| picker.pb_0())
            .child(h_flex().flex_none().gap(px(2.)).children(tabs))
            .child(self.search_field())
            .child(div().flex_1().min_h_0().child(body))
            .children(self.render_tone_menu(cx))
            .when(self.tab == Tab::Gif, |picker| {
                picker.child(
                    div()
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_size(px(10.5))
                        .text_color(theme::text_faint())
                        .child(tr("fun_picker.powered_by_giphy")),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CUSTOM_LABEL, EMOJI_COLUMNS, EmojiRow, PickerItem, RECENT_LABEL, STICKER_COLUMNS,
        StickerChip, Tab, active_section, emoji_rows, emoji_sections, masonry, sticker_rows,
    };
    use crate::emoticons;

    #[test]
    fn tabs_round_trip_through_their_keys() {
        for tab in Tab::ALL {
            assert_eq!(Tab::from_key(tab.key()), Some(tab));
        }
        assert_eq!(Tab::from_key("unknown"), None);
    }

    #[test]
    fn masonry_fills_the_shortest_column() {
        let layout = masonry(&[100., 50., 50., 50.], 2);
        assert_eq!(layout, vec![vec![0, 3], vec![1, 2]]);
    }

    fn ids(row: &EmojiRow) -> Vec<String> {
        match row {
            EmojiRow::Cells(items) => items
                .iter()
                .map(|item| match item {
                    PickerItem::Emoticon(emoticon) => emoticon.id.to_owned(),
                    PickerItem::Glyph(glyph) => glyph.clone(),
                    PickerItem::Custom(key) => key.clone(),
                })
                .collect(),
            EmojiRow::Header(label) => vec![(*label).to_owned()],
        }
    }

    #[test]
    fn emoji_rows_lead_with_recent_then_every_teams_emoticon_then_the_org_emoji() {
        let custom = vec!["party;0-demo-party".to_owned()];
        let recent = vec![
            "\u{1F44D}".to_owned(),
            crate::emoji::recent_key("\u{1F642}", Some("stingray")),
            "party;0-demo-party".to_owned(),
        ];
        let rows = emoji_rows("", &recent, &custom);
        assert!(matches!(rows[0], EmojiRow::Header(RECENT_LABEL)));
        assert_eq!(
            ids(&rows[1]),
            ["yes", "stingray", "party;0-demo-party"],
            "a recent pick by id is that emoticon, not the owner of its glyph"
        );
        let sections = emoji_sections(&rows);
        let labels: Vec<_> = sections.iter().map(|(label, ..)| *label).collect();
        let mut expected = vec![RECENT_LABEL];
        expected.extend(
            emoticons::categories()
                .iter()
                .map(|category| category.label),
        );
        expected.push(CUSTOM_LABEL);
        assert_eq!(labels, expected);
        assert_eq!((sections[0].1, sections[0].2), ("schedule", 0));
        assert_eq!(sections.last().unwrap().1, "add_reaction");
        let cells: usize = rows
            .iter()
            .map(|row| match row {
                EmojiRow::Cells(items) => {
                    assert!(items.len() <= EMOJI_COLUMNS);
                    items.len()
                }
                EmojiRow::Header(_) => 0,
            })
            .sum();
        let catalog: usize = emoticons::categories()
            .iter()
            .map(|category| category.emoticons.len())
            .sum();
        assert_eq!(cells, recent.len() + catalog + custom.len());
        assert!(
            rows.iter()
                .any(|row| ids(row).contains(&"stingray".to_owned())),
            "Teams-only emoticons show with their own picture"
        );
        assert!(
            emoji_sections(&emoji_rows("", &[], &[]))
                .iter()
                .all(|(label, ..)| *label != CUSTOM_LABEL && *label != RECENT_LABEL)
        );
    }

    #[test]
    fn a_search_finds_emoji_teams_emoticons_and_org_emoji_without_sections() {
        let custom = vec!["thumbsparty;0-demo".to_owned()];
        let found = emoji_rows("thumbs", &[], &custom);
        assert!(!found.is_empty());
        assert!(found.iter().all(|row| matches!(row, EmojiRow::Cells(_))));
        assert!(emoji_sections(&found).is_empty(), "no tabs while searching");
        let all: Vec<String> = found.iter().flat_map(ids).collect();
        assert!(all.contains(&"thumbsparty;0-demo".to_owned()));
        let stingray: Vec<String> = emoji_rows("stingray", &[], &[])
            .iter()
            .flat_map(ids)
            .collect();
        assert_eq!(stingray, ["stingray"]);
    }

    #[test]
    fn the_toolbar_marks_the_section_at_the_top_of_the_list() {
        let sections = vec![("a", "schedule", 0), ("b", "mood", 3), ("c", "tag", 9)];
        assert_eq!(active_section(&sections, 0), Some(0));
        assert_eq!(active_section(&sections, 4), Some(1));
        assert_eq!(active_section(&sections, 40), Some(2));
        assert_eq!(active_section(&[], 4), None);
    }

    #[test]
    fn picker_search_follows_language_changes() {
        let _guard = crate::i18n::locale_test_lock();
        app_base::ui_locale::apply_locale("de");
        assert_eq!(Tab::Emoji.placeholder(), "Emoji suchen");
        app_base::ui_locale::apply_locale("en");
        assert_eq!(Tab::Emoji.placeholder(), "Search emoji");
        assert_eq!(Tab::Gif.placeholder(), "Search GIFs");
        assert_eq!(Tab::Sticker.placeholder(), "Search stickers");
    }

    #[gpui_kit::test]
    fn open_picker_follows_language_changes_without_retyping(cx: &mut gpui_kit::TestAppContext) {
        use super::{AppState, FunPicker};
        use crate::app_state::Mode;
        use app_base::ui_locale::LocalePreference;
        use gpui_kit::{AppContext as _, test::TestWindowExt as _};
        use std::sync::Arc;
        use store::Store;

        let _guard = crate::i18n::locale_test_lock();
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (picker, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new(store.clone(), Mode::default()));
            FunPicker::new(app, window, cx)
        });
        cx.update(|window, cx| {
            crate::active_locale::set_preference(LocalePreference::Fixed("de"), &store, cx);
            picker.update(cx, |picker, cx| picker.reset(window, cx));
            window.input("daumen", cx);
        });
        cx.update(|_, cx| {
            assert_eq!(picker.read(cx).query, "daumen");
            assert!(!picker.read(cx).emoji_rows.is_empty());
            crate::active_locale::set_preference(LocalePreference::Fixed("en"), &store, cx);
        });
        cx.update(|_, cx| {
            let picker = picker.read(cx);
            let input = picker.input.read(cx);
            assert_eq!(input.value(), "daumen");
            assert!(picker.emoji_rows.is_empty());
            assert_eq!(input.presentation().placeholder().as_ref(), "Search emoji");
        });
    }

    #[gpui_kit::test]
    fn moving_between_cells_frees_the_strip_that_played_whatever_the_event_order(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{AppState, FunPicker, StripLoader};
        use crate::app_state::Mode;
        use gpui_kit::AppContext as _;
        use std::sync::Arc;
        use store::Store;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (picker, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new(store.clone(), Mode::default()));
            FunPicker::new(app, window, cx)
        });
        let strip = |id: &str| emoticons::by_id(id).unwrap().strip_source(30, 0);
        let (smile, stingray) = (strip("smile"), strip("stingray"));
        cx.update(|_, cx| {
            cx.fetch_asset::<StripLoader>(&smile);
            assert!(cx.has_asset::<StripLoader>(&smile));
            picker.update(cx, |picker, cx| {
                picker.hover_cell(1, true, Some(smile.clone()), cx);
                // The next cell's hover can come before the last one's leave.
                picker.hover_cell(2, true, Some(stingray.clone()), cx);
                picker.hover_cell(1, false, Some(smile.clone()), cx);
            });
            assert!(
                !cx.has_asset::<StripLoader>(&smile),
                "the strip that played is freed"
            );
            let playing = picker.read(cx).playing.as_ref().map(|play| play.cell);
            assert_eq!(playing, Some(2));
            picker.update(cx, |picker, cx| {
                picker.hover_cell(2, false, Some(stingray.clone()), cx)
            });
            assert!(picker.read(cx).playing.is_none());
        });
    }

    #[test]
    fn sticker_rows_hold_four_and_search_spans_categories() {
        let popular = sticker_rows("", StickerChip::Popular);
        assert_eq!(popular.len(), 2);
        assert_eq!(popular[0].len(), STICKER_COLUMNS);
        let found = sticker_rows("coffee", StickerChip::Category("Clippy"));
        assert!(
            found
                .iter()
                .flatten()
                .any(|sticker| sticker.id == "Octocorn_Coffee")
        );
    }
}
