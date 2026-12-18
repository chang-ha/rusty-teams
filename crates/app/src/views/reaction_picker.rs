use crate::i18n::tr;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::base::PopoverState;
use gpui_kit::component::{
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::*;

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;

use super::customize_reactions::open_customize_reactions;
use super::emoji_grid::{
    EMOJI_COLUMNS, EMOJI_SEARCH_LIMIT, EmojiGrid, EmojiRow, GridPick, PICKER_PADDING, PICKER_WIDTH,
    PickerItem, browse_rows, chunked,
};
use super::widgets::icon;
use crate::app_state::{AppEvent, AppState};
use crate::default_reactions::reaction_id_for_glyph;
use crate::emoji;
use crate::emoticons;
use crate::rows::reaction_glyph;
use crate::theme;

/// Teams' reaction picker is its emoji picker without the GIF and sticker tabs.
const HEIGHT: f32 = 400.;
const SEARCH_HEIGHT: f32 = 32.;

pub type PickHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type DoneHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Emoji the picker offers: a chat needs a Teams reaction key, a default a Teams reaction id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Any,
    ChatReactions,
    DefaultReactions,
}

impl Offer {
    fn allows(self, glyph: &str) -> bool {
        match self {
            Offer::Any => true,
            Offer::ChatReactions => chatsvc::reaction_key(glyph).is_some(),
            Offer::DefaultReactions => reaction_id_for_glyph(glyph).is_some(),
        }
    }

    /// A cell is offered when it is the reaction it sends and this picker can make that one.
    fn offers(self, item: &PickerItem, tone: u8) -> bool {
        sent_as(item, tone).is_some_and(|sent| same_cell(&sent, item))
            && self.allows(&reaction_value(item, tone))
    }
}

/// One emoticon id can sit in two Teams sections; either cell is that emoticon.
fn same_cell(left: &PickerItem, right: &PickerItem) -> bool {
    match (left, right) {
        (PickerItem::Emoticon(left), PickerItem::Emoticon(right)) => left.id == right.id,
        _ => left == right,
    }
}

/// What a popover holding `picker` does when it opens or closes. A pick closes the popover from
/// inside the picker's own update, so the close stops the play once that update has ended
/// instead of updating the picker again.
pub fn popover_open_change(
    picker: Entity<ReactionPicker>,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |open, window, cx| {
        if *open {
            picker.update(cx, |picker, cx| picker.reset(window, cx));
        } else {
            let picker = picker.clone();
            cx.defer(move |cx| picker.update(cx, |picker, cx| picker.closed(cx)));
        }
    }
}

/// What reacting with `item` in skin tone `tone` sends: the emoji's glyph, or the organisation
/// emoji's key.
fn reaction_value(item: &PickerItem, tone: u8) -> String {
    match item {
        PickerItem::Emoticon(emoticon) => emoticon.glyph_with_tone(tone),
        PickerItem::Glyph(glyph) => emoticons::with_tone(glyph, tone),
        PickerItem::Custom(key) => key.clone(),
    }
}

/// The emoticon a reaction with `item` turns out as. A reaction names a Teams emoticon by the
/// glyph it is drawn on, and the chat service keys a glyph by its first emoticon: 🙂 is `smile`,
/// never the stingray drawn on it, and a plain 👍 is `like`, while 👍🏼 is `yes-tone2`. The
/// picker draws its cells in its skin tone, so that emoticon stands for the reaction only when it
/// sends the same key in that tone: a plain 🎤 is `dropthemic`, but the drop-the-mic cell sends
/// `dropthemic-tone2` in a tone. None when no cell stands for the reaction.
fn sent_as(item: &PickerItem, tone: u8) -> Option<PickerItem> {
    let PickerItem::Emoticon(emoticon) = item else {
        return Some(item.clone());
    };
    let key = chatsvc::reaction_key(&emoticon.glyph_with_tone(tone));
    match key
        .as_deref()
        .and_then(|key| emoticons::by_id(emoticons::base_id(key)))
    {
        Some(sent) => (chatsvc::reaction_key(&sent.glyph_with_tone(tone)) == key)
            .then_some(PickerItem::Emoticon(sent)),
        None => emoticon.send_id().is_none().then(|| item.clone()),
    }
}

/// The grid's rows: like Teams, the recent reactions, its sections and the organisation's emoji,
/// or a search's finds, each only where it is a reaction `offer` can make in skin tone `tone`.
/// A Teams section or a find by Teams name keeps only the emoticons that are their own reaction;
/// a recent reaction or a find by glyph shows as the emoticon it sends.
fn reaction_rows(
    query: &str,
    recent: &[String],
    custom: &[String],
    offer: Offer,
    tone: u8,
) -> Vec<EmojiRow> {
    // A default reaction is saved without its tone, so its cells are told apart without one.
    let tone = if offer == Offer::DefaultReactions {
        0
    } else {
        tone
    };
    let as_reaction = |entry: &str| sent_as(&PickerItem::of(entry), tone);
    if query.is_empty() {
        let recent = recent
            .iter()
            .filter_map(|entry| as_reaction(entry))
            .collect();
        return browse_rows(recent, |item| offer.offers(item, tone), custom);
    }
    let mut found: Vec<PickerItem> = Vec::new();
    let hits = search_reactions(query, recent, custom)
        .into_iter()
        .filter_map(|hit| as_reaction(&hit))
        .chain(
            emoticons::named(query.trim_matches(':'))
                .into_iter()
                .map(PickerItem::Emoticon),
        );
    for item in hits {
        if offer.offers(&item, tone) && !found.contains(&item) {
            found.push(item);
        }
    }
    chunked(found)
}

#[derive(Clone)]
struct PickTarget {
    on_pick: PickHandler,
    on_done: DoneHandler,
    popover: WeakEntity<PopoverState>,
}

pub struct ReactionPicker {
    app: Entity<AppState>,
    input: Entity<InputState>,
    query: String,
    grid: Entity<EmojiGrid>,
    recent: Entity<emoji::Recent>,
    selected: HashSet<String>,
    target: Option<PickTarget>,
    skin_tone: u8,
    customizing: bool,
    offer: Offer,
    _subscriptions: [Subscription; 3],
}

impl ReactionPicker {
    pub fn new(
        app: Entity<AppState>,
        recent: Entity<emoji::Recent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let grid = cx.new(|cx| EmojiGrid::new(app.clone(), cx));
        let subscriptions = [
            cx.subscribe_in(&input, window, Self::on_input_event),
            cx.subscribe(&app, |this, _, event: &AppEvent, cx| {
                if this.target.is_some()
                    && !this.customizing
                    && matches!(event, AppEvent::CustomEmoji)
                {
                    this.refresh_rows(true, cx);
                }
            }),
            cx.subscribe_in(&grid, window, |this, _, pick: &GridPick, window, cx| {
                this.on_grid_pick(pick, window, cx)
            }),
        ];
        ReactionPicker {
            app,
            input,
            query: String::new(),
            grid,
            recent,
            selected: HashSet::new(),
            target: None,
            skin_tone: 0,
            customizing: false,
            offer: Offer::Any,
            _subscriptions: subscriptions,
        }
    }

    pub fn for_customizing(mut self) -> Self {
        self.customizing = true;
        self
    }

    pub fn set_target(
        &mut self,
        on_pick: PickHandler,
        on_done: DoneHandler,
        popover: WeakEntity<PopoverState>,
        selected: HashSet<String>,
        offer: Offer,
        cx: &mut Context<Self>,
    ) {
        self.target = Some(PickTarget {
            on_pick,
            on_done,
            popover,
        });
        let selected: HashSet<String> = selected
            .iter()
            .map(|glyph| emoticons::without_tone(glyph))
            .collect();
        // The popover sets its target on every render; the marks change only with the reactions.
        if selected != self.selected {
            self.selected = selected;
            self.mark_selected(cx);
        }
        if self.offer != offer {
            self.offer = offer;
            self.refresh_rows(false, cx);
        }
    }

    /// The popover closed: no pointer is over a cell any more.
    pub fn closed(&mut self, cx: &mut Context<Self>) {
        self.grid.update(cx, EmojiGrid::stop_play);
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.app.read(cx).store.clone();
        self.skin_tone = teams_core::skin_tone(&store);
        let tone = self.skin_tone;
        self.grid
            .update(cx, |grid, cx| grid.set_skin_tone(tone, cx));
        self.recent.update(cx, |recent, cx| {
            recent.reload(&store);
            cx.notify();
        });
        self.query.clear();
        if !self.customizing {
            self.app.update(cx, AppState::load_custom_emoji);
        }
        self.refresh_rows(false, cx);
        self.input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.set_placeholder(tr("fun_picker.search_emoji"), window, cx);
            state.focus(window, cx);
        });
    }

    fn custom<'a>(&self, cx: &'a App) -> &'a [String] {
        if self.customizing {
            &[]
        } else {
            &self.app.read(cx).custom_emoji
        }
    }

    fn on_input_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let query = input.read(cx).value().trim().to_owned();
                if query != self.query {
                    self.query = query;
                    self.refresh_rows(false, cx);
                }
            }
            InputEvent::PressEnter { .. } => {
                let first = self.grid.read(cx).first_item();
                if let Some(item) = first {
                    self.pick(&reaction_value(&item, self.skin_tone), false, window, cx);
                }
            }
            _ => {}
        }
    }

    /// `keep_scroll` for custom emoji that load later; a new search or picker starts at the top.
    fn refresh_rows(&mut self, keep_scroll: bool, cx: &mut Context<Self>) {
        let custom = self.custom(cx).to_vec();
        let recent = self.recent.read(cx).reaction_glyphs(&custom);
        let rows = reaction_rows(&self.query, &recent, &custom, self.offer, self.skin_tone);
        let empty = if !self.customizing && self.app.read(cx).custom_emoji_loading() {
            tr("new_chat.searching")
        } else {
            tr("fun_picker.no_emoji_found")
        };
        self.grid
            .update(cx, |grid, cx| grid.set_rows(rows, empty, keep_scroll, cx));
        cx.notify();
    }

    /// Marks the cells of the emoji the user already reacted with.
    fn mark_selected(&self, cx: &mut Context<Self>) {
        let selected = self.selected.clone();
        let marker = Rc::new(move |item: &PickerItem| {
            selected.contains(&emoticons::without_tone(&reaction_glyph(&reaction_value(
                item, 0,
            ))))
        });
        self.grid
            .update(cx, |grid, cx| grid.set_marker(Some(marker), cx));
    }

    fn on_grid_pick(&mut self, pick: &GridPick, window: &mut Window, cx: &mut Context<Self>) {
        if pick.tone_chosen && pick.tone != self.skin_tone {
            self.skin_tone = pick.tone;
            if !self.customizing {
                self.app
                    .update(cx, |state, cx| state.set_skin_tone(pick.tone, cx));
            }
            // Which emoticon a glyph reacts as depends on the tone.
            self.refresh_rows(true, cx);
        }
        self.pick(
            &reaction_value(&pick.item, pick.tone),
            pick.keep_open,
            window,
            cx,
        );
    }

    fn pick(&mut self, glyph: &str, keep_open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target = if keep_open {
            self.target.clone()
        } else {
            self.target.take()
        };
        let Some(target) = target else {
            return;
        };
        let normalized = emoticons::without_tone(&reaction_glyph(glyph));
        if !self.selected.remove(&normalized) {
            self.selected.insert(normalized);
        }
        self.mark_selected(cx);
        (target.on_pick)(glyph, window, cx);
        if keep_open {
            cx.notify();
            return;
        }
        target
            .popover
            .update(cx, |state, cx| state.dismiss(window, cx))
            .ok();
        (target.on_done)(window, cx);
    }

    fn open_customize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.target.take() {
            target
                .popover
                .update(cx, |state, cx| state.dismiss(window, cx))
                .ok();
            (target.on_done)(window, cx);
        }
        open_customize_reactions(self.app.clone(), window, cx);
    }

    fn customize_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        (!self.customizing).then(|| {
            div()
                .id("customize-reactions-trigger")
                .size(px(SEARCH_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|button| button.bg(theme::popup_hover()))
                .child(icon(IconName::Settings, 16., theme::text_soft()))
                .tooltip(|window, cx| {
                    Tooltip::new(tr("reactions.customize_tooltip")).build(window, cx)
                })
                .on_click(cx.listener(|this, _, window, cx| this.open_customize(window, cx)))
                .into_any_element()
        })
    }

    fn search_row(&self, cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_none()
            .gap(px(4.))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .h(px(SEARCH_HEIGHT))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .bg(theme::popup_hover())
                    .child(Input::new(&self.input).appearance(false).bordered(false)),
            )
            .children(self.customize_button(cx))
    }
}

fn search_reactions(query: &str, recent: &[String], custom: &[String]) -> Vec<String> {
    emoji::suggestions(
        query.trim_matches(':'),
        recent,
        custom,
        EMOJI_SEARCH_LIMIT,
        EMOJI_COLUMNS,
    )
    .into_iter()
    .map(|found| match found {
        emoji::Suggestion::BuiltIn(found) => found.glyph.to_owned(),
        emoji::Suggestion::Custom { key, .. } => key,
    })
    .collect()
}

impl Render for ReactionPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(PICKER_WIDTH))
            .h(px(HEIGHT))
            .gap(px(8.))
            .p(px(PICKER_PADDING))
            .pb_0()
            .child(self.search_row(cx))
            .child(div().flex_1().min_h_0().child(self.grid.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EMOJI_COLUMNS, Offer, PickerItem, reaction_rows, reaction_value, search_reactions, sent_as,
    };
    use crate::emoticons;
    use crate::views::emoji_grid::{CUSTOM_LABEL, EmojiRow, RECENT_LABEL, emoji_sections};

    #[test]
    fn a_chat_and_customizing_offer_only_emoji_teams_can_send_or_save() {
        let (thumbs_up, french_flag, custom) =
            ("\u{1F44D}", "\u{1F1EB}\u{1F1F7}", "party;0-demo-abc");
        assert!(Offer::Any.allows(french_flag));
        assert!(Offer::ChatReactions.allows(thumbs_up));
        assert!(Offer::ChatReactions.allows(custom));
        assert!(!Offer::ChatReactions.allows(french_flag));
        assert!(Offer::DefaultReactions.allows(thumbs_up));
        assert!(!Offer::DefaultReactions.allows(custom));
        assert!(!Offer::DefaultReactions.allows(french_flag));
    }

    fn emoticon(id: &str) -> PickerItem {
        PickerItem::Emoticon(emoticons::by_id(id).unwrap())
    }

    #[test]
    fn a_cell_is_the_emoticon_its_reaction_sends() {
        let (smile, stingray) = (emoticon("smile"), emoticon("stingray"));
        let (like, yes) = (emoticon("like"), emoticon("yes"));
        assert_eq!(reaction_value(&smile, 0), "\u{1F642}");
        assert_eq!(
            sent_as(&stingray, 0),
            Some(smile.clone()),
            "a reaction names the glyph, and 🙂 is the smile"
        );
        assert_eq!(
            sent_as(&yes, 0),
            Some(like.clone()),
            "a plain 👍 is Teams' like"
        );
        assert_eq!(sent_as(&yes, 2), Some(yes.clone()), "👍🏼 is yes-tone2");
        assert_eq!(sent_as(&like, 2), Some(like.clone()));
        assert_eq!(
            reaction_value(&yes, 2),
            "\u{1F44D}\u{1F3FC}",
            "a reaction takes the picker's skin tone"
        );
        for offer in [Offer::Any, Offer::ChatReactions] {
            assert!(!offer.offers(&stingray, 0), "{offer:?}");
            assert!(
                offer.offers(&like, 0) && !offer.offers(&yes, 0),
                "{offer:?}"
            );
            assert!(offer.offers(&like, 2) && offer.offers(&yes, 2), "{offer:?}");
        }
    }

    fn cells(rows: &[EmojiRow]) -> Vec<PickerItem> {
        rows.iter()
            .flat_map(|row| match row {
                EmojiRow::Cells(items) => items.clone(),
                EmojiRow::Header(_) => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn browsing_lists_the_teams_sections_with_what_the_chat_can_react_with() {
        let custom = vec!["party;0-demo-party".to_owned()];
        let recent = vec!["\u{1F44D}".to_owned(), "party;0-demo-party".to_owned()];
        let rows = reaction_rows("", &recent, &custom, Offer::ChatReactions, 0);
        let labels: Vec<_> = emoji_sections(&rows)
            .iter()
            .map(|(label, ..)| *label)
            .collect();
        assert_eq!(labels.first(), Some(&RECENT_LABEL));
        assert_eq!(labels.last(), Some(&CUSTOM_LABEL));
        assert!(
            labels.contains(&"fun_picker.category.hands"),
            "Teams' own sections"
        );
        let items = cells(&rows);
        assert!(
            items
                .iter()
                .all(|item| Offer::ChatReactions.offers(item, 0))
        );
        assert_eq!(
            items.first(),
            Some(&emoticon("like")),
            "the recent 👍 shows as the like it sends"
        );
        assert!(!items.contains(&emoticon("yes")));
        let toned = cells(&reaction_rows(
            "",
            &recent,
            &custom,
            Offer::ChatReactions,
            2,
        ));
        assert_eq!(
            toned.first(),
            Some(&emoticon("yes")),
            "with a tone 👍 is yes"
        );
        assert!(toned.contains(&emoticon("like")));
        for row in &rows {
            if let EmojiRow::Cells(items) = row {
                assert!(items.len() <= EMOJI_COLUMNS);
            }
        }
        let defaults = reaction_rows("", &recent, &[], Offer::DefaultReactions, 0);
        assert!(
            cells(&defaults)
                .iter()
                .all(|item| !matches!(item, PickerItem::Custom(_))),
            "a default reaction is never an organisation's emoji"
        );
    }

    #[test]
    fn a_search_finds_reactions_by_teams_names_too_without_sections() {
        let rows = reaction_rows("thumbs", &[], &[], Offer::ChatReactions, 0);
        assert!(!rows.is_empty());
        assert!(emoji_sections(&rows).is_empty());
        let none = reaction_rows("stingray", &[], &[], Offer::Any, 0);
        assert!(
            cells(&none).is_empty(),
            "the stingray cannot be sent as a reaction"
        );
    }

    #[test]
    fn search_by_name_returns_the_full_key_for_enter_and_never_matches_the_object_id() {
        let custom = ["party;0-demo-abc", "party-hat;0-demo-xyz"].map(str::to_owned);
        let hits = search_reactions(":PARTY:", &[], &custom);
        assert_eq!(hits[0], custom[0]);
        assert!(hits.contains(&custom[1]));
        assert!(hits.iter().any(|hit| chatsvc::custom_emoji(hit).is_none()));
        assert!(search_reactions("0-demo", &[], &custom).is_empty());
        assert!(search_reactions(":", &[], &custom).is_empty());
    }

    #[test]
    fn custom_matches_are_reachable_with_a_full_grid_of_builtin_hits() {
        let custom: Vec<_> = (0..50).map(|i| format!("team-{i};0-demo-{i}")).collect();
        let hits = search_reactions("a", &[], &custom);
        assert!(hits[..=EMOJI_COLUMNS].contains(&custom[0]));
        assert!(hits.contains(&custom[49]));
    }

    #[test]
    fn a_cell_sends_the_reaction_key_of_the_emoticon_it_stands_for() {
        use crate::views::emoji_grid::emoji_rows;
        let mut wrong = Vec::new();
        for tone in [0, 2] {
            for item in cells(&emoji_rows("", &[], &[])) {
                let Some(sent) = sent_as(&item, tone) else {
                    continue;
                };
                let (shown, meant) = (
                    chatsvc::reaction_key(&reaction_value(&sent, tone)),
                    chatsvc::reaction_key(&reaction_value(&item, tone)),
                );
                if shown != meant {
                    wrong.push(format!(
                        "{item:?} tone {tone}: {meant:?} shown as {shown:?}"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[gpui_kit::test]
    fn a_pick_closes_its_popover_while_the_picker_is_still_updating(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{AppState, ReactionPicker, popover_open_change};
        use crate::app_state::Mode;
        use gpui_kit::AppContext as _;
        use gpui_kit::base::PopoverState;
        use std::cell::RefCell;
        use std::collections::HashSet;
        use std::rc::Rc;
        use std::sync::Arc;
        use store::Store;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (picker, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new(store.clone(), Mode::default()));
            let recent = cx.new(|_| crate::emoji::Recent::load(&store));
            ReactionPicker::new(app, recent, window, cx)
        });
        let picked = Rc::new(RefCell::new(Vec::<String>::new()));
        cx.update(|window, cx| {
            let handler: Rc<dyn Fn(&bool, &mut gpui_kit::Window, &mut gpui_kit::App)> =
                Rc::new(popover_open_change(picker.clone()));
            let popover = cx.new(|cx| {
                let mut state = PopoverState::new(true, cx);
                state.set_on_open_change(Some(handler));
                state
            });
            picker.update(cx, |picker, cx| {
                let picked = picked.clone();
                picker.set_target(
                    Rc::new(move |glyph, _, _| picked.borrow_mut().push(glyph.to_owned())),
                    Rc::new(|_, _| {}),
                    popover.downgrade(),
                    HashSet::new(),
                    Offer::ChatReactions,
                    cx,
                );
                // A click on a cell picks, and the pick closes the popover, inside this update.
                picker.pick("\u{1F44D}", false, window, cx);
            });
            assert!(!popover.read(cx).is_open());
        });
        cx.run_until_parked();
        assert_eq!(*picked.borrow(), ["\u{1F44D}"]);
    }
}
