//! The emoji grid of Teams' pickers. Teams shows the same grid in the composer's emoji tab and
//! in the reaction picker: the recent emoji, its sections with every emoticon by its own picture,
//! the organisation's emoji, a toolbar of section icons, and a play under the pointer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::frame_sheet::{Playback, frame_after, frame_sheet, frame_tick, still_frame};
use super::image_memory::{bounded, load_path, release};
use super::skin_tone_choices::{tone_badge, tone_choices};
use super::widgets::symbol;
use crate::app_state::{AppEvent, AppState};
use crate::emoji;
use crate::emoticons::{self, Emoticon, StripImages, StripLoader, StripSource};
use crate::i18n::tr;
use crate::remote_image::image_source;
use crate::rows::custom_emoji_image;
use crate::theme;

/// Teams' pickers are 316 px wide.
pub const PICKER_WIDTH: f32 = 316.;
pub const PICKER_PADDING: f32 = 8.;
const CONTENT_WIDTH: f32 = PICKER_WIDTH - 2. * PICKER_PADDING;
/// Teams lays its emoji out six to a row, each a 46 px button with a 30 px picture.
pub const EMOJI_COLUMNS: usize = 6;
const EMOJI_CELL: f32 = 46.;
const EMOTICON_SIZE: f32 = 30.;
const EMOJI_HEADER: f32 = 32.;
pub const EMOJI_SEARCH_LIMIT: usize = 240;
/// Teams' section toolbar under the emoji.
const SECTION_BAR: f32 = 52.;
const SECTION_TAB_SIZE: f32 = 26.;
const SECTION_ICON_SIZE: f32 = 18.;
/// Teams plays an emoticon three times when the pointer lands on it (`fluentAnimationConfig` of
/// its emoji picker: `{hover: {iterations: 3}}`).
const HOVER_LOOPS: u32 = 3;
/// Teams plays an organisation's emoji in its pickers for ten seconds when the emoji comes into
/// view, once, and for ten seconds under the pointer (`customAnimationConfig` of its emoji
/// picker: `{hover: {durationMs: 1e4}, viewport: {durationMs: 1e4, once: true}}`).
const CUSTOM_PLAY: Duration = Duration::from_secs(10);
pub const RECENT_LABEL: &str = "fun_picker.recent";
pub const CUSTOM_LABEL: &str = "fun_picker.custom";

/// What a cell shows and picks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerItem {
    /// A Teams emoticon: its picture, picked as that emoticon.
    Emoticon(&'static Emoticon),
    /// An emoji Teams has no picture for, from the font.
    Glyph(String),
    /// An emoji of the organisation, by its catalog key.
    Custom(String),
}

impl PickerItem {
    /// Recent entries and search results: glyphs, custom keys and picks by emoticon id.
    pub fn of(entry: &str) -> PickerItem {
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

    /// The skin tone menu offers tones for this item.
    fn toneable(&self) -> bool {
        match self {
            PickerItem::Emoticon(emoticon) => emoticon.is_diverse(),
            PickerItem::Glyph(glyph) => emoticons::is_toneable(glyph),
            PickerItem::Custom(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmojiRow {
    Header(&'static str),
    Cells(Vec<PickerItem>),
}

pub fn chunked(items: Vec<PickerItem>) -> Vec<EmojiRow> {
    items
        .chunks(EMOJI_COLUMNS)
        .map(|chunk| EmojiRow::Cells(chunk.to_vec()))
        .collect()
}

/// Like Teams: the recent emoji, the Teams sections with every emoticon `offered`, then the
/// organisation's emoji.
pub fn browse_rows(
    recent: Vec<PickerItem>,
    offered: impl Fn(&PickerItem) -> bool,
    custom: &[String],
) -> Vec<EmojiRow> {
    let mut rows = Vec::new();
    // A recent emoji used in two skin tones is one cell, which shows the picker's tone.
    let mut seen = Vec::new();
    let recent: Vec<PickerItem> = recent
        .into_iter()
        .filter(|item| offered(item))
        .filter(|item| {
            let first = !seen.contains(item);
            if first {
                seen.push(item.clone());
            }
            first
        })
        .collect();
    if !recent.is_empty() {
        rows.push(EmojiRow::Header(RECENT_LABEL));
        rows.extend(chunked(recent));
    }
    for category in emoticons::categories() {
        let items: Vec<PickerItem> = category
            .emoticons
            .iter()
            .map(|emoticon| PickerItem::Emoticon(emoticon))
            .filter(|item| offered(item))
            .collect();
        if !items.is_empty() {
            rows.push(EmojiRow::Header(category.label));
            rows.extend(chunked(items));
        }
    }
    let custom: Vec<PickerItem> = custom
        .iter()
        .cloned()
        .map(PickerItem::Custom)
        .filter(|item| offered(item))
        .collect();
    if !custom.is_empty() {
        rows.push(EmojiRow::Header(CUSTOM_LABEL));
        rows.extend(chunked(custom));
    }
    rows
}

/// The composer's rows: every emoji while browsing, and a search's finds without sections.
pub fn emoji_rows(query: &str, recent: &[String], custom: &[String]) -> Vec<EmojiRow> {
    if query.is_empty() {
        let recent = recent.iter().map(|entry| PickerItem::of(entry)).collect();
        browse_rows(recent, |_| true, custom)
    } else {
        chunked(search_items(query, recent, custom))
    }
}

/// What a search finds, without sections: emoji by name, Teams emoticons by their own names,
/// and the organisation's emoji by name.
pub fn search_items(query: &str, recent: &[String], custom: &[String]) -> Vec<PickerItem> {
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
    found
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
pub fn emoji_sections(rows: &[EmojiRow]) -> Vec<(&'static str, &'static str, usize)> {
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

/// Teams loads the 60 px files on high-density screens and the 30 px ones elsewhere.
fn picture_size(window: &Window) -> u32 {
    if window.scale_factor() > 1. { 60 } else { 30 }
}

fn font_glyph(glyph: &str) -> Div {
    div()
        .text_size(px(24.))
        .font_family(theme::EMOJI_FONT_FAMILY)
        .child(emoticons::emoji_presentation(glyph))
}

/// A click on a cell, or on a tone of its skin tone menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridPick {
    pub item: PickerItem,
    /// The skin tone the item shows in, to pick it in.
    pub tone: u8,
    /// Shift was held: a picker that can stay open does.
    pub keep_open: bool,
    /// The tone was chosen from the skin tone menu, which makes it the user's skin tone.
    pub tone_chosen: bool,
}

/// What plays under the pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaySource {
    /// A Teams emoticon's animation strip.
    Strip(StripSource),
    /// An organisation's emoji: its own animated picture, decoded once for the still and the play.
    Custom,
}

struct HoverPlay {
    cell: usize,
    source: PlaySource,
    started: Instant,
    /// Set once a strip has loaded, to hand its frames back when the play ends.
    loaded: Option<Arc<StripImages>>,
    /// A fresh element per play, so it starts at its first frame.
    generation: u64,
}

/// A strip holds every frame of the animation: it leaves the asset cache, and its frames leave
/// the GPU once no window can show them. An organisation's emoji stays in the image cache,
/// which keeps its still picture.
fn release_play(play: Option<HoverPlay>, cx: &mut App) {
    let Some(play) = play else {
        return;
    };
    if let PlaySource::Strip(strip) = &play.source {
        cx.remove_asset::<StripLoader>(strip);
    }
    if let Some(images) = play.loaded {
        release(images.animated.clone(), cx);
        release(images.still.clone(), cx);
    }
}

/// Marks the cells of emoji the user already reacted with.
pub type Marker = Rc<dyn Fn(&PickerItem) -> bool>;

pub struct EmojiGrid {
    app: Entity<AppState>,
    rows: Vec<EmojiRow>,
    /// Headers are lower than rows of emoji, so the list measures each row.
    list: ListState,
    /// The toolbar section the user clicked, marked until they scroll: a short last section
    /// cannot scroll up to the top of the list, so the top row does not tell.
    chosen_section: Option<usize>,
    playing: Option<HoverPlay>,
    plays: u64,
    skin_tone: u8,
    tone_menu: Option<(PickerItem, Point<Pixels>)>,
    marker: Option<Marker>,
    /// Shown in place of the list when it has no rows.
    empty_message: SharedString,
    /// The organisation's emoji that came into view; their cells' paint notes it.
    custom_views: Rc<RefCell<CustomViews>>,
    /// The next render the organisation's emoji that play are due.
    custom_wake: Option<(Instant, Task<()>)>,
    this: WeakEntity<Self>,
    _subscriptions: [Subscription; 2],
}

/// The organisation's emoji that came into view since the picker opened or searched, as Teams'
/// viewport trigger sees them: a cell comes into view when it is painted, not when the list lays
/// it out ahead of the scroll. It plays for [`CUSTOM_PLAY`] from then, and once it has played
/// or left the view it stays still, until the picker shows new cells. The grid counts its paints
/// to tell a cell painted each time from one that left; a cell notes the count it rendered with.
#[derive(Default)]
struct CustomViews {
    /// How many times the grid has been painted.
    paints: u64,
    cells: HashMap<u64, Viewing>,
    /// Since when each cell's picture plays, and the paint count it last rendered with: one play
    /// runs on while the play in view and the play under the pointer follow each other.
    plays: HashMap<u64, (Instant, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Viewing {
    InView { since: Instant, painted: u64 },
    Done,
}

impl CustomViews {
    /// Since when cell `id` has been in view, as it renders at `now`; None once its play in view
    /// is over.
    fn in_view_since(&mut self, id: u64, now: Instant) -> Option<Instant> {
        let paints = self.paints;
        let viewing = self.cells.get_mut(&id)?;
        let Viewing::InView { since, painted } = *viewing else {
            return None;
        };
        // A cell in view was painted the last time the grid was.
        if painted + 1 == paints && now.duration_since(since) < CUSTOM_PLAY {
            Some(since)
        } else {
            *viewing = Viewing::Done;
            None
        }
    }

    /// Cell `id`, rendered with paint count `rendered`, was painted at `now`. True when it just
    /// came into view, so the grid renders it again, playing.
    fn painted(&mut self, id: u64, rendered: u64, now: Instant) -> bool {
        match self.cells.entry(id) {
            Entry::Vacant(cell) => {
                cell.insert(Viewing::InView {
                    since: now,
                    painted: rendered,
                });
                true
            }
            Entry::Occupied(mut cell) => {
                if let Viewing::InView { painted, .. } = cell.get_mut() {
                    *painted = rendered;
                }
                false
            }
        }
    }

    /// Since when cell `id`'s picture plays, given since when the triggers that play it now
    /// started; None when none does. A play that rendered the last time runs on.
    fn play_since(&mut self, id: u64, triggered: Option<Instant>) -> Option<Instant> {
        let Some(triggered) = triggered else {
            self.plays.remove(&id);
            return None;
        };
        let paints = self.paints;
        let play = self.plays.entry(id).or_insert((triggered, paints));
        if play.1 + 1 < paints {
            *play = (triggered, paints);
        }
        play.1 = paints;
        Some(play.0)
    }

    fn clear(&mut self) {
        self.cells.clear();
        self.plays.clear();
    }
}

/// Since when the triggers that play an organisation's emoji started: the pointer for
/// [`CUSTOM_PLAY`] from when it landed, and its time in view.
fn custom_triggered(
    hovered_since: Option<Instant>,
    in_view_since: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    let hovered = hovered_since.filter(|since| now.duration_since(*since) < CUSTOM_PLAY);
    match (hovered, in_view_since) {
        (Some(hovered), Some(in_view)) => Some(hovered.min(in_view)),
        (hovered, in_view) => hovered.or(in_view),
    }
}

/// The cell of `key` in `section`: the recent emoji and the organisation's are cells of their own.
fn custom_view_id(section: Option<&'static str>, key: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (section, key).hash(&mut hasher);
    hasher.finish()
}

impl EventEmitter<GridPick> for EmojiGrid {}

impl EmojiGrid {
    pub fn new(app: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let images = cx.subscribe(&app, |this, _, event: &AppEvent, cx| {
            if matches!(event, AppEvent::Images(_)) && this.shows_custom() {
                cx.notify();
            }
        });
        // A play under the pointer holds its frames until it ends, so a grid that goes away
        // ends it.
        let released = cx.on_release(|grid, cx| release_play(grid.playing.take(), cx));
        let list = ListState::new(0, ListAlignment::Top, px(EMOJI_CELL * 4.));
        let view = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            view.update(cx, |grid, _| grid.chosen_section = None).ok();
        });
        EmojiGrid {
            app,
            rows: Vec::new(),
            list,
            chosen_section: None,
            playing: None,
            plays: 0,
            skin_tone: 0,
            tone_menu: None,
            marker: None,
            empty_message: SharedString::default(),
            custom_views: Rc::default(),
            custom_wake: None,
            this: cx.weak_entity(),
            _subscriptions: [images, released],
        }
    }

    #[cfg(test)]
    pub fn rows(&self) -> &[EmojiRow] {
        &self.rows
    }

    /// The first cell, which Enter picks.
    pub fn first_item(&self) -> Option<PickerItem> {
        self.rows.iter().find_map(|row| match row {
            EmojiRow::Cells(items) => items.first().cloned(),
            EmojiRow::Header(_) => None,
        })
    }

    /// New rows, at the top of the list or where it was scrolled. Cells move, so whatever
    /// played is gone. Rows that kept their place leave the list as it is, with its play and
    /// the section chosen in the toolbar.
    pub fn set_rows(
        &mut self,
        rows: Vec<EmojiRow>,
        empty_message: impl Into<SharedString>,
        keep_scroll: bool,
        cx: &mut Context<Self>,
    ) {
        let empty_message = empty_message.into();
        if keep_scroll && rows == self.rows && empty_message == self.empty_message {
            return;
        }
        let top = self.list.logical_scroll_top();
        self.rows = rows;
        self.empty_message = empty_message;
        self.list.reset(self.rows.len());
        if keep_scroll && top.item_ix < self.rows.len() {
            self.list.scroll_to(top);
        } else {
            self.tone_menu = None;
        }
        if !keep_scroll {
            // A new search or a reopened picker shows new cells, which come into view again.
            self.custom_views.borrow_mut().clear();
        }
        self.chosen_section = None;
        let play = self.playing.take();
        release_play(play, cx);
        cx.notify();
    }

    /// The picker closed: no pointer is over a cell any more.
    pub fn stop_play(&mut self, cx: &mut Context<Self>) {
        let play = self.playing.take();
        release_play(play, cx);
        self.tone_menu = None;
    }

    pub fn set_skin_tone(&mut self, tone: u8, cx: &mut Context<Self>) {
        self.skin_tone = tone;
        cx.notify();
    }

    pub fn set_marker(&mut self, marker: Option<Marker>, cx: &mut Context<Self>) {
        self.marker = marker;
        cx.notify();
    }

    fn shows_custom(&self) -> bool {
        self.rows.iter().any(|row| match row {
            EmojiRow::Cells(items) => items
                .iter()
                .any(|item| matches!(item, PickerItem::Custom(_))),
            EmojiRow::Header(_) => false,
        })
    }

    fn pick(&mut self, item: PickerItem, keep_open: bool, cx: &mut Context<Self>) {
        self.tone_menu = None;
        cx.emit(GridPick {
            item,
            tone: self.skin_tone,
            keep_open,
            tone_chosen: false,
        });
    }

    fn pick_tone(&mut self, item: PickerItem, tone: u8, cx: &mut Context<Self>) {
        self.skin_tone = tone;
        self.tone_menu = None;
        cx.emit(GridPick {
            item,
            tone,
            keep_open: false,
            tone_chosen: true,
        });
        cx.notify();
    }

    /// Teams plays the picture under the pointer; leaving it stops the play. Hover events of
    /// two cells come in either order, so whatever played before is released on any change.
    pub(crate) fn hover_cell(
        &mut self,
        cell: usize,
        hovered: bool,
        source: Option<PlaySource>,
        cx: &mut Context<Self>,
    ) {
        let playing_here = self.playing.as_ref().is_some_and(|play| play.cell == cell);
        let next = match (hovered, playing_here) {
            (true, false) => source.map(|source| {
                self.plays += 1;
                HoverPlay {
                    cell,
                    source,
                    started: Instant::now(),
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

    /// Counts the grid's paints, which tell the organisation's emoji in view from those that left.
    fn paint_counter(&self) -> impl IntoElement {
        let views = self.custom_views.clone();
        canvas(
            |_, _, _| {},
            move |_, _, _, _| views.borrow_mut().paints += 1,
        )
        .absolute()
        .size_0()
    }

    /// The section heading above `row`, None in a search's finds.
    fn section_of(&self, row: usize) -> Option<&'static str> {
        self.rows[..row].iter().rev().find_map(|row| match row {
            EmojiRow::Header(label) => Some(*label),
            EmojiRow::Cells(_) => None,
        })
    }

    #[cfg(test)]
    fn play_generation(&self, cell: usize) -> Option<u64> {
        self.playing
            .as_ref()
            .filter(|play| play.cell == cell)
            .map(|play| play.generation)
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
            && let PlaySource::Strip(strip) = &play.source
            && let Some(Ok(images)) = window.use_asset::<StripLoader>(strip, cx)
        {
            play.loaded = Some(images.clone());
            return div()
                .size(px(EMOTICON_SIZE))
                .flex_none()
                .child(frame_sheet(
                    ("emoji-grid-play", play.generation as usize),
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

    /// An organisation's emoji as Teams' pickers show it: playing for ten seconds once it has
    /// come into view and for ten seconds under the pointer, otherwise still. Its name stands in
    /// until its picture has loaded.
    fn custom_picture(
        &mut self,
        key: &str,
        cell: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(emoji) = chatsvc::custom_emoji(key) else {
            return div().into_any_element();
        };
        let path = self
            .app
            .read(cx)
            .directory
            .image(&emoji.image_url())
            .map(|image| image.path.clone());
        let Some(image) = path.and_then(|path| load_path(path, window, cx)) else {
            return div()
                .truncate()
                .text_size(px(12.))
                .child(format!(":{}:", emoji.name))
                .into_any_element();
        };
        let now = Instant::now();
        let id = custom_view_id(self.section_of(cell / EMOJI_COLUMNS), key);
        let hovered_since = self
            .playing
            .as_ref()
            .filter(|play| play.cell == cell)
            .map(|play| play.started);
        let (rendered, started) = {
            let mut views = self.custom_views.borrow_mut();
            let in_view_since = views.in_view_since(id, now);
            let triggered = custom_triggered(hovered_since, in_view_since, now);
            (views.paints, views.play_since(id, triggered))
        };
        let picture = match started.zip(frame_tick(&image)) {
            Some((started, tick)) => {
                self.wake_in(tick, now, cx);
                frame_after(image, now.duration_since(started))
            }
            None => still_frame(image),
        };
        let (views, grid) = (self.custom_views.clone(), self.this.clone());
        let seen = canvas(
            |_, _, _| {},
            move |_, _, _, cx| {
                if views.borrow_mut().painted(id, rendered, Instant::now()) {
                    cx.defer(move |cx| {
                        grid.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
        )
        .absolute()
        .size_full();
        div()
            .relative()
            .size(px(EMOTICON_SIZE))
            .flex_none()
            .child(picture)
            .child(seen)
            .into_any_element()
    }

    /// Renders the grid again in `delay` unless an earlier render is due: one clock for all the
    /// organisation's emoji that play, at the pace of the quickest, instead of one per picture.
    fn wake_in(&mut self, delay: Duration, now: Instant, cx: &mut Context<Self>) {
        let due = now + delay;
        if self
            .custom_wake
            .as_ref()
            .is_some_and(|(pending, _)| *pending > now && *pending <= due)
        {
            return;
        }
        let wake = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        });
        self.custom_wake = Some((due, wake));
    }

    fn cell(
        &mut self,
        item: &PickerItem,
        cell: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let source = match item {
            PickerItem::Emoticon(emoticon) => Some(PlaySource::Strip(
                emoticon.strip_source(picture_size(window), self.skin_tone),
            )),
            PickerItem::Custom(_) => Some(PlaySource::Custom),
            PickerItem::Glyph(_) => None,
        };
        let marked = self.marker.as_ref().is_some_and(|marker| marker(item));
        let picked = item.clone();
        let base = div()
            .id(("emoji-grid-cell", cell))
            .relative()
            .size(px(EMOJI_CELL))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .when(marked, |cell| cell.bg(theme::reaction_on_own()))
            .hover(|cell| cell.bg(theme::popup_hover()))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.hover_cell(cell, *hovered, source.clone(), cx)
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.pick(picked.clone(), event.modifiers().shift, cx)
            }));
        let base = match item {
            PickerItem::Emoticon(emoticon) => {
                let picture = self.emoticon_picture(emoticon, cell, window, cx);
                let name = emoticon.description();
                base.child(picture)
                    .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
            }
            PickerItem::Glyph(glyph) => {
                base.child(font_glyph(&emoticons::with_tone(glyph, self.skin_tone)))
            }
            PickerItem::Custom(key) => {
                let picture = self.custom_picture(key, cell, window, cx);
                let name = crate::rows::reaction_text(key);
                base.overflow_hidden()
                    .child(picture)
                    .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
            }
        };
        if !item.toneable() {
            return base.into_any_element();
        }
        let target = item.clone();
        base.child(tone_badge())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.tone_menu = Some((target.clone(), event.position));
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let items = match &self.rows[index] {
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
            // The cells borrow the grid mutably, to note the strip a play has loaded.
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
                self.cell(item, index * EMOJI_COLUMNS + column, window, cx)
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

    /// Like Teams: an icon per section under the list, the one shown at the top marked.
    fn section_tabs(
        &self,
        sections: Vec<(&'static str, &'static str, usize)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let active = self
            .chosen_section
            .or_else(|| active_section(&sections, self.list.logical_scroll_top().item_ix));
        let tabs = sections
            .into_iter()
            .enumerate()
            .map(|(position, (label, icon, row))| {
                let selected = active == Some(position);
                div()
                    .id(("emoji-grid-section", position))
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
                        this.list.scroll_to(ListOffset {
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

    fn tone_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (item, position) = self.tone_menu.clone()?;
        let glyph = match &item {
            PickerItem::Emoticon(emoticon) => emoticon.glyph.to_owned(),
            PickerItem::Glyph(glyph) => glyph.clone(),
            PickerItem::Custom(_) => return None,
        };
        let (pick_view, dismiss_view) = (cx.entity().downgrade(), cx.entity().downgrade());
        Some(tone_choices(
            "emoji-grid-tones",
            position,
            &glyph,
            self.skin_tone,
            Rc::new(move |tone, _, cx| {
                pick_view
                    .update(cx, |this, cx| this.pick_tone(item.clone(), tone, cx))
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
}

impl Render for EmojiGrid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.rows.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(theme::text_muted())
                .child(self.empty_message.clone())
                .into_any_element();
        }
        let list = list(
            self.list.clone(),
            cx.processor(|this, index: usize, window, cx| this.row(index, window, cx)),
        )
        .size_full();
        let sections = emoji_sections(&self.rows);
        v_flex()
            .size_full()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px((CONTENT_WIDTH - EMOJI_CELL * EMOJI_COLUMNS as f32) / 2.))
                    .child(list),
            )
            .when(!sections.is_empty(), |grid| {
                grid.child(self.section_tabs(sections, cx))
            })
            .children(self.tone_menu(cx))
            .child(self.paint_counter())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CUSTOM_LABEL, CUSTOM_PLAY, CustomViews, EMOJI_COLUMNS, EmojiRow, PickerItem, PlaySource,
        RECENT_LABEL, active_section, browse_rows, custom_triggered, custom_view_id, emoji_rows,
        emoji_sections,
    };
    use crate::emoticons;
    use std::time::{Duration, Instant};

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

    #[gpui_kit::test]
    fn moving_between_cells_frees_the_strip_that_played_whatever_the_event_order(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{AppState, EmojiGrid, StripLoader};
        use crate::app_state::Mode;
        use gpui_kit::AppContext as _;
        use std::sync::Arc;
        use store::Store;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (grid, cx) = cx.add_window_view(|_, cx| {
            let app = cx.new(|_| AppState::new(store.clone(), Mode::default()));
            EmojiGrid::new(app, cx)
        });
        let strip = |id: &str| emoticons::by_id(id).unwrap().strip_source(30, 0);
        let (smile, stingray) = (strip("smile"), strip("stingray"));
        cx.update(|_, cx| {
            cx.fetch_asset::<StripLoader>(&smile);
            assert!(cx.has_asset::<StripLoader>(&smile));
            grid.update(cx, |grid, cx| {
                grid.hover_cell(1, true, Some(PlaySource::Strip(smile.clone())), cx);
                // The next cell's hover can come before the last one's leave.
                grid.hover_cell(2, true, Some(PlaySource::Strip(stingray.clone())), cx);
                grid.hover_cell(1, false, Some(PlaySource::Strip(smile.clone())), cx);
            });
            assert!(
                !cx.has_asset::<StripLoader>(&smile),
                "the strip that played is freed"
            );
            assert_eq!(grid.read(cx).play_generation(2), Some(2));
            // An organisation's emoji plays its own picture, which stays in the image cache.
            grid.update(cx, |grid, cx| {
                grid.hover_cell(3, true, Some(PlaySource::Custom), cx);
                grid.hover_cell(2, false, Some(PlaySource::Strip(stingray.clone())), cx);
            });
            assert!(!cx.has_asset::<StripLoader>(&stingray));
            assert_eq!(grid.read(cx).play_generation(3), Some(3));
            grid.update(cx, |grid, cx| {
                grid.hover_cell(3, false, Some(PlaySource::Custom), cx)
            });
            assert!(grid.read(cx).playing.is_none());
        });
    }

    #[test]
    fn an_organisations_emoji_plays_from_its_first_paint_until_it_leaves_the_view_or_time_is_up() {
        let mut views = CustomViews::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        // A frame renders with the paint count so far, then paints the cells and the grid.
        assert_eq!(
            views.in_view_since(7, at(0)),
            None,
            "laid out ahead of the scroll, it has not come into view"
        );
        assert!(
            views.painted(7, views.paints, at(0)),
            "painted, it renders again"
        );
        views.paints += 1;
        assert_eq!(views.in_view_since(7, at(1)), Some(start));
        assert_eq!(
            views.in_view_since(7, at(1)),
            Some(start),
            "a second layout before the paint changes nothing"
        );
        assert!(!views.painted(7, views.paints, at(1)));
        views.paints += 1;
        assert_eq!(views.in_view_since(7, at(2)), Some(start));
        // This frame paints the grid but not the cell: it scrolled out of view.
        views.paints += 1;
        assert_eq!(
            views.in_view_since(7, at(3)),
            None,
            "once it left, it stays still"
        );
        assert!(
            !views.painted(7, views.paints, at(3)),
            "and coming back does not start it over"
        );
        views.paints += 1;
        assert_eq!(views.in_view_since(7, at(3)), None);
        views.painted(8, views.paints, at(0));
        views.paints += 1;
        assert_eq!(views.in_view_since(8, at(9)), Some(start));
        views.painted(8, views.paints, at(9));
        views.paints += 1;
        assert_eq!(
            views.in_view_since(8, start + CUSTOM_PLAY),
            None,
            "ten seconds, then still"
        );
    }

    #[test]
    fn one_play_runs_on_from_the_view_to_the_pointer_and_starts_over_after_a_rest() {
        let mut views = CustomViews::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(
            custom_triggered(Some(at(3)), Some(start), at(4)),
            Some(start)
        );
        assert_eq!(
            custom_triggered(Some(at(3)), None, at(12)),
            Some(at(3)),
            "the pointer's ten seconds outlast the view's"
        );
        assert_eq!(
            custom_triggered(Some(start), None, start + CUSTOM_PLAY),
            None
        );
        assert_eq!(views.play_since(7, Some(start)), Some(start));
        views.paints += 1;
        assert_eq!(
            views.play_since(7, Some(at(3))),
            Some(start),
            "the play in view runs on under the pointer"
        );
        views.paints += 1;
        assert_eq!(views.play_since(7, None), None);
        views.paints += 1;
        assert_eq!(
            views.play_since(7, Some(at(20))),
            Some(at(20)),
            "after a rest it starts at its first frame"
        );
        views.paints += 3;
        assert_eq!(
            views.play_since(7, Some(at(30))),
            Some(at(30)),
            "so does a play that was not drawn for a while"
        );
        assert_ne!(
            custom_view_id(Some(RECENT_LABEL), "party;0-demo"),
            custom_view_id(Some(CUSTOM_LABEL), "party;0-demo"),
            "its cell among the recent emoji is a cell of its own"
        );
    }

    #[test]
    fn a_recent_emoji_in_two_skin_tones_is_one_cell() {
        let yes = PickerItem::Emoticon(emoticons::by_id("yes").unwrap());
        let rows = browse_rows(vec![yes.clone(), yes.clone()], |_| true, &[]);
        assert_eq!(rows[0], EmojiRow::Header(RECENT_LABEL));
        assert_eq!(rows[1], EmojiRow::Cells(vec![yes]));
    }

    #[gpui_kit::test]
    fn a_play_ends_when_the_picker_closes_or_the_grid_goes(cx: &mut gpui_kit::TestAppContext) {
        use super::{AppState, EmojiGrid, StripLoader};
        use crate::app_state::Mode;
        use gpui_kit::AppContext as _;
        use std::sync::Arc;
        use store::Store;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.new(|_| AppState::new(store, Mode::default()));
        let smile = emoticons::by_id("smile").unwrap().strip_source(30, 0);
        let grid = cx.new(|cx| EmojiGrid::new(app.clone(), cx));
        cx.update(|cx| {
            cx.fetch_asset::<StripLoader>(&smile);
            grid.update(cx, |grid, cx| {
                grid.hover_cell(1, true, Some(PlaySource::Strip(smile.clone())), cx);
                // Custom emoji that loaded without changing the rows leave the play running.
                grid.set_rows(Vec::new(), "", true, cx);
            });
            assert_eq!(grid.read(cx).play_generation(1), Some(1));
            grid.update(cx, EmojiGrid::stop_play);
            assert!(grid.read(cx).playing.is_none());
            assert!(
                !cx.has_asset::<StripLoader>(&smile),
                "closing the picker frees the strip"
            );
            cx.fetch_asset::<StripLoader>(&smile);
            grid.update(cx, |grid, cx| {
                grid.hover_cell(1, true, Some(PlaySource::Strip(smile.clone())), cx)
            });
        });
        drop(grid);
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                !cx.has_asset::<StripLoader>(&smile),
                "a grid that goes frees its play"
            )
        });
    }

    #[gpui_kit::test]
    fn an_organisations_emoji_comes_into_view_once_per_opening(cx: &mut gpui_kit::TestAppContext) {
        use super::{AppState, EmojiGrid};
        use crate::app_state::Mode;
        use gpui_kit::AppContext as _;
        use std::sync::Arc;
        use store::Store;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.new(|_| AppState::new(store, Mode::default()));
        let grid = cx.new(|cx| EmojiGrid::new(app.clone(), cx));
        let party = custom_view_id(Some(CUSTOM_LABEL), "party;0-demo-party");
        cx.update(|cx| {
            grid.update(cx, |grid, cx| {
                assert!(
                    grid.custom_views
                        .borrow_mut()
                        .painted(party, 1, Instant::now())
                );
                // The organisation's emoji loading into the rows keeps what came into view.
                let rows = vec![EmojiRow::Header(CUSTOM_LABEL)];
                grid.set_rows(rows.clone(), "", true, cx);
                assert!(grid.custom_views.borrow().cells.contains_key(&party));
                // Reopened or searched, the picker shows its cells anew.
                grid.set_rows(rows, "", false, cx);
                assert!(grid.custom_views.borrow().cells.is_empty());
            });
        });
    }

    #[gpui_kit::test]
    fn an_organisations_emoji_comes_into_view_when_its_cell_is_painted(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{AppState, EmojiGrid, Viewing};
        use crate::app_state::Mode;
        use crate::data::ImageEntry;
        use gpui_kit::AppContext as _;
        use image::codecs::gif::{GifEncoder, Repeat};
        use image::{Delay, Frame, Rgba, RgbaImage};
        use std::sync::Arc;
        use store::Store;

        let key = "party;0-demo-party";
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("party.gif");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut encoder = GifEncoder::new(file);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for shade in [0, 255] {
                let picture = RgbaImage::from_pixel(8, 8, Rgba([shade, 0, 0, 255]));
                let delay = Delay::from_numer_denom_ms(100, 1);
                encoder
                    .encode_frame(Frame::from_parts(picture, 0, 0, delay))
                    .unwrap();
            }
        }
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (grid, cx) = cx.add_window_view(|_, cx| {
            let app = cx.new(|_| AppState::new(store.clone(), Mode::default()));
            app.update(cx, |state, _| {
                let url = chatsvc::custom_emoji(key).unwrap().image_url();
                let entry = ImageEntry {
                    path: path.clone(),
                    size: Some((8, 8)),
                };
                state.directory.images.insert(url, entry);
            });
            EmojiGrid::new(app, cx)
        });
        cx.update(|_, cx| {
            grid.update(cx, |grid, cx| {
                let rows = vec![
                    EmojiRow::Header(CUSTOM_LABEL),
                    EmojiRow::Cells(vec![PickerItem::Custom(key.to_owned())]),
                ];
                grid.set_rows(rows, "", false, cx);
            })
        });
        let cell = custom_view_id(Some(CUSTOM_LABEL), key);
        // Its picture loads, then its cell paints and renders again, playing.
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx.update(|_, cx| {
            let grid = grid.read(cx);
            let views = grid.custom_views.borrow();
            assert!(
                matches!(views.cells.get(&cell), Some(Viewing::InView { .. })),
                "{:?}",
                views.cells.get(&cell)
            );
        });
    }
}
