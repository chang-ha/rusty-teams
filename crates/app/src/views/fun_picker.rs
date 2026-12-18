use std::time::Duration;

use gpui_kit::base::PopoverState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use teams_core::Gif;

use super::emoji_grid::{
    EmojiGrid, GridPick, PICKER_PADDING, PICKER_WIDTH, PickerItem, emoji_rows,
};
use crate::active_locale::ActiveLocale;
use crate::app_state::{AppEvent, AppState};
use crate::emoji;
use crate::emoticons;
use crate::gifs::{self, GifError};
use crate::i18n::{tr, tr_with};
use crate::remote_image::{RemoteImage, image_source};
use crate::stickers::{self, Sticker};
use crate::theme;
use crate::views::image_memory::bounded;

const TAB_KEY: &str = "fun_picker_tab";
const WIDTH: f32 = PICKER_WIDTH;
const HEIGHT: f32 = 440.;
const PADDING: f32 = PICKER_PADDING;
const CONTENT_WIDTH: f32 = WIDTH - 2. * PADDING;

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

pub struct FunPicker {
    app: Entity<AppState>,
    input: Entity<InputState>,
    tab: Tab,
    query: String,
    recent: emoji::Recent,
    popover: Option<WeakEntity<PopoverState>>,
    skin_tone: u8,
    /// The emoji tab: the grid Teams also shows in its reaction picker.
    grid: Entity<EmojiGrid>,
    gifs: GifState,
    gif_generation: u64,
    gif_task: Option<Task<()>>,
    chip: StickerChip,
    sticker_rows: Vec<Vec<&'static Sticker>>,
    sticker_scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<FunPickerEvent> for FunPicker {}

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

/// What picking `item` in skin tone `tone` inserts.
fn toned(item: &PickerItem, tone: u8) -> FunPickerEvent {
    match item {
        PickerItem::Emoticon(emoticon) => {
            let (glyph, id) = emoticon.picked(tone);
            FunPickerEvent::Emoji { glyph, id }
        }
        PickerItem::Glyph(glyph) => FunPickerEvent::Emoji {
            glyph: emoticons::with_tone(glyph, tone),
            id: None,
        },
        PickerItem::Custom(key) => FunPickerEvent::Custom(key.clone()),
    }
}

impl FunPicker {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(Tab::Emoji.placeholder()));
        let grid = cx.new(|cx| EmojiGrid::new(app.clone(), cx));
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
                if this.tab == Tab::Emoji && matches!(event, AppEvent::CustomEmoji) {
                    this.rebuild_emoji(true, cx);
                }
            }),
            cx.subscribe(&grid, |this, _, pick: &GridPick, cx| {
                this.on_grid_pick(pick, cx)
            }),
        ];
        let recent = emoji::Recent::load(&app.read(cx).store);
        let skin_tone = teams_core::skin_tone(&app.read(cx).store);
        grid.update(cx, |grid, cx| grid.set_skin_tone(skin_tone, cx));
        let mut picker = FunPicker {
            app,
            input,
            tab: Tab::Emoji,
            query: String::new(),
            recent,
            popover: None,
            skin_tone,
            grid,
            gifs: GifState::Loading,
            gif_generation: 0,
            gif_task: None,
            chip: StickerChip::Popular,
            sticker_rows: sticker_rows("", StickerChip::Popular),
            sticker_scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        picker.rebuild_emoji(false, cx);
        picker
    }

    pub fn set_popover(&mut self, popover: WeakEntity<PopoverState>) {
        self.popover = Some(popover);
    }

    /// The popover closed: no pointer is over a cell any more.
    pub fn closed(&mut self, cx: &mut Context<Self>) {
        self.grid.update(cx, EmojiGrid::stop_play);
    }

    /// What a popover holding `picker` does when it opens or closes. A GIF or sticker pick closes
    /// the popover from inside the picker's own update, so the close stops the play once that
    /// update has ended instead of updating the picker again.
    pub fn popover_open_change(
        picker: Entity<FunPicker>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        move |open, window, cx| {
            if *open {
                picker.update(cx, |picker, cx| picker.reset(window, cx));
            } else {
                let picker = picker.clone();
                cx.defer(move |cx| picker.update(cx, FunPicker::closed));
            }
        }
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.app.read(cx).store.clone();
        self.recent.reload(&store);
        self.skin_tone = teams_core::skin_tone(&store);
        let tone = self.skin_tone;
        self.grid
            .update(cx, |grid, cx| grid.set_skin_tone(tone, cx));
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
        let rows = emoji_rows(&self.query, &self.recent.picker_entries(&custom), &custom);
        let empty = tr_with("fun_picker.no_emoji_results", &[("query", &self.query)]);
        self.grid
            .update(cx, |grid, cx| grid.set_rows(rows, empty, keep_scroll, cx));
    }

    fn refresh(&mut self, debounce: bool, cx: &mut Context<Self>) {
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
                let first = self.grid.read(cx).first_item();
                if let Some(item) = first.filter(|_| !self.query.is_empty()) {
                    let picked = toned(&item, self.skin_tone);
                    self.pick(picked, cx);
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

    fn on_grid_pick(&mut self, pick: &GridPick, cx: &mut Context<Self>) {
        if pick.tone_chosen {
            self.skin_tone = pick.tone;
            self.app
                .update(cx, |state, cx| state.set_skin_tone(pick.tone, cx));
        }
        self.pick(toned(&pick.item, pick.tone), cx);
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
            Tab::Emoji => self.grid.clone().into_any_element(),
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
    use super::{STICKER_COLUMNS, StickerChip, Tab, masonry, sticker_rows};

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
            assert!(!picker.read(cx).grid.read(cx).rows().is_empty());
            crate::active_locale::set_preference(LocalePreference::Fixed("en"), &store, cx);
        });
        cx.update(|_, cx| {
            let picker = picker.read(cx);
            let input = picker.input.read(cx);
            assert_eq!(input.value(), "daumen");
            assert!(picker.grid.read(cx).rows().is_empty());
            assert_eq!(input.presentation().placeholder().as_ref(), "Search emoji");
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
