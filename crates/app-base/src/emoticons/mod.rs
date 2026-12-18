mod presentation;
mod strip;

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use teams_core::EmoticonTag;
use unicode_segmentation::UnicodeSegmentation as _;

pub use presentation::{emoji_presentation, jumbo_presentation, shows_as_emoji};
pub use strip::{StripImages, StripLoader, StripSource, split_strip};

const CATALOG: &str = include_str!("../../../app/assets/emoticons.tsv");
const ASSET_BASE: &str = chatsvc::teams_cdn::EMOTICON_BASE_URL;
const ASSET_SIZE: u32 = 100;
const FRAMES_PER_SECOND: u64 = 24;
const VARIATION_SELECTOR: char = '\u{fe0f}';
const SKIN_TONES: std::ops::RangeInclusive<char> = '\u{1f3fb}'..='\u{1f3ff}';
const TONE_NAMES: [&str; 5] = ["light", "medium light", "medium", "medium dark", "dark"];
const TONE_ID_MARKER: &str = "-tone";

#[derive(Debug, PartialEq, Eq)]
pub struct Emoticon {
    pub id: &'static str,
    /// The glyph without U+FE0F, the form lookups compare.
    pub unicode: String,
    /// The glyph as Teams inserts it, with U+FE0F where Teams has one.
    pub glyph: &'static str,
    etag: &'static str,
    frames: u32,
    diverse: bool,
    description: &'static str,
    /// The picker section, a key of `CATEGORIES`.
    category: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedEmoticon {
    pub emoticon: &'static Emoticon,
    tone: Option<u32>,
}

impl ResolvedEmoticon {
    pub fn strip_source(&self) -> StripSource {
        self.emoticon
            .strip_source(ASSET_SIZE, self.tone.unwrap_or(0) as u8)
    }

    pub fn loop_duration(&self) -> Duration {
        self.emoticon.loop_duration()
    }
}

impl Emoticon {
    /// Teams' file suffix for skin tone `tone` (1 to 5); none for 0 or an emoticon without tones.
    fn tone_suffix(&self, tone: u8) -> String {
        if self.diverse && (1..=SKIN_TONE_COUNT).contains(&tone) {
            format!("_s{}", tone + 1)
        } else {
            String::new()
        }
    }

    /// Teams' still picture at `size` pixels, as its picker loads it.
    pub fn still_url(&self, size: u32, tone: u8) -> String {
        format!(
            "{ASSET_BASE}/{}/default/{size}_f{}.png?v={}",
            self.id,
            self.tone_suffix(tone),
            self.etag
        )
    }

    /// Teams' animation strip at `size` pixels.
    pub fn strip_source(&self, size: u32, tone: u8) -> StripSource {
        StripSource {
            url: format!(
                "{ASSET_BASE}/{}/default/{size}_anim_f{}.png?v={}",
                self.id,
                self.tone_suffix(tone),
                self.etag
            )
            .into(),
            frame_duration: Duration::from_millis(1000 / FRAMES_PER_SECOND),
        }
    }

    pub fn loop_duration(&self) -> Duration {
        Duration::from_millis(u64::from(self.frames) * 1000 / FRAMES_PER_SECOND)
    }

    pub fn is_diverse(&self) -> bool {
        self.diverse
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    /// The glyph Teams inserts for this emoticon in skin tone `tone` (0 for none).
    pub fn glyph_with_tone(&self, tone: u8) -> String {
        if self.diverse {
            with_tone(self.glyph, tone)
        } else {
            self.glyph.to_owned()
        }
    }

    /// What picking this emoticon in skin tone `tone` inserts: the glyph, and the id to send it
    /// by when the glyph alone would not (see [`Self::send_id`]). A text glyph such as
    /// `(support)` cannot carry a tone, so the id carries it the way Teams' keys do
    /// (`support-tone3`).
    pub fn picked(&'static self, tone: u8) -> (String, Option<String>) {
        let id = self.send_id();
        let tone_in_id =
            self.diverse && self.glyph.is_ascii() && (1..=SKIN_TONE_COUNT).contains(&tone);
        if tone_in_id {
            (
                self.glyph.to_owned(),
                id.map(|id| format!("{id}{TONE_ID_MARKER}{tone}")),
            )
        } else {
            (self.glyph_with_tone(tone), id.map(str::to_owned))
        }
    }

    /// The id to send this emoticon by, when its glyph alone would not: another emoticon
    /// owns the glyph (the stingray on 🙂) or the glyph is no single emoji (`(oreo)`).
    pub fn send_id(&'static self) -> Option<&'static str> {
        let own = is_one_emoji(self.glyph)
            && resolve(None, self.glyph).is_some_and(|resolved| resolved.emoticon.id == self.id);
        (!own).then_some(self.id)
    }
}

fn catalog() -> &'static [Emoticon] {
    static PARSED: OnceLock<Vec<Emoticon>> = OnceLock::new();
    PARSED.get_or_init(|| {
        CATALOG
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let id = fields.next()?;
                let glyph = fields.next()?;
                Some(Emoticon {
                    id,
                    unicode: base_glyph(glyph),
                    glyph,
                    etag: fields.next()?,
                    frames: fields.next()?.parse().ok()?,
                    diverse: fields.next()? == "1",
                    description: fields.next()?,
                    category: fields.next()?,
                })
            })
            .collect()
    })
}

/// The sections of the Teams emoji picker in its order: the catalog's category column and
/// the locale key of the section name.
const CATEGORIES: [(&str, &str); 9] = [
    ("smileys", "fun_picker.category.smileys"),
    ("hands", "fun_picker.category.hands"),
    ("people", "fun_picker.category.people"),
    ("animals", "fun_picker.category.animals"),
    ("food", "fun_picker.category.food"),
    ("travel", "fun_picker.category.travel"),
    ("objects", "fun_picker.category.objects"),
    ("activities", "fun_picker.category.activities"),
    ("symbols", "fun_picker.category.symbols"),
];

#[derive(Debug, PartialEq, Eq)]
pub struct Category {
    /// Locale key of the section name.
    pub label: &'static str,
    /// The emoticons of the section in Teams order, each with its own picture, also where
    /// several share a glyph.
    pub emoticons: Vec<&'static Emoticon>,
}

/// A glyph the picker can draw and insert: one emoji grapheme. Teams-only emoticons without
/// one carry their shortcut, such as `(oreo)`, or several emoji.
fn is_one_emoji(glyph: &str) -> bool {
    glyph.graphemes(true).count() == 1 && shows_as_emoji(glyph)
}

/// The emoticons of the Teams picker by section, in Teams order.
pub fn categories() -> &'static [Category] {
    static GROUPED: OnceLock<Vec<Category>> = OnceLock::new();
    GROUPED.get_or_init(|| {
        CATEGORIES
            .iter()
            .map(|&(key, label)| Category {
                label,
                emoticons: catalog()
                    .iter()
                    .filter(|emoticon| emoticon.category == key)
                    .collect(),
            })
            .collect()
    })
}

/// `id` without the skin tone Teams appends to it: `support-tone3` is `support`.
pub fn base_id(id: &str) -> &str {
    id.split_once(TONE_ID_MARKER).map_or(id, |(base, _)| base)
}

/// The emoticon a recent pick or an edit names by its id. Of two entries with one id, the one
/// the id would be sent for.
pub fn by_id(id: &str) -> Option<&'static Emoticon> {
    let mut named = catalog().iter().filter(|emoticon| emoticon.id == id);
    let first = named.next()?;
    Some(
        std::iter::once(first)
            .chain(named)
            .find(|emoticon| emoticon.send_id().is_some())
            .unwrap_or(first),
    )
}

/// The emoticons whose id or name holds `query`, for what the emoji search does not know,
/// such as Teams' own stingray or oreo.
pub fn named(query: &str) -> Vec<&'static Emoticon> {
    let query = query.to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    catalog()
        .iter()
        .filter(|emoticon| {
            emoticon.id.contains(&query) || emoticon.description.to_lowercase().contains(&query)
        })
        .collect()
}

fn skin_tone(glyph: &str) -> Option<u32> {
    glyph
        .chars()
        .find(|character| SKIN_TONES.contains(character))
        .map(|tone| tone as u32 - *SKIN_TONES.start() as u32 + 1)
}

pub const SKIN_TONE_COUNT: u8 = 5;

fn toneable_glyphs() -> &'static HashSet<&'static str> {
    static PARSED: OnceLock<HashSet<&'static str>> = OnceLock::new();
    PARSED.get_or_init(|| {
        catalog()
            .iter()
            // A text glyph such as `(support)` takes no skin tone character.
            .filter(|emoticon| emoticon.diverse && !emoticon.glyph.is_ascii())
            .map(|emoticon| emoticon.unicode.as_str())
            .collect()
    })
}

pub fn is_toneable(glyph: &str) -> bool {
    toneable_glyphs().contains(base_glyph(glyph).as_str())
}

pub fn without_tone(glyph: &str) -> String {
    glyph
        .chars()
        .filter(|character| !SKIN_TONES.contains(character))
        .collect()
}

pub fn with_tone(glyph: &str, tone: u8) -> String {
    let base = without_tone(glyph);
    if tone == 0 || tone > SKIN_TONE_COUNT || !is_toneable(&base) {
        return base;
    }
    chatsvc::insert_skin_tone(&base, tone)
}

fn base_glyph(glyph: &str) -> String {
    glyph
        .chars()
        .filter(|character| *character != VARIATION_SELECTOR && !SKIN_TONES.contains(character))
        .collect()
}

pub fn resolve(id: Option<&str>, glyph: &str) -> Option<ResolvedEmoticon> {
    let base = base_glyph(glyph);
    let id = id.map(|id| id.split_once(TONE_ID_MARKER).map_or(id, |(base, _)| base));
    let by_id = id.and_then(|id| catalog().iter().find(|emoticon| emoticon.id == id));
    let by_unicode = || {
        let mut matches = catalog().iter().filter(|emoticon| emoticon.unicode == base);
        let first = matches.next()?;
        Some(
            std::iter::once(first)
                .chain(matches)
                .find(|emoticon| emoticon.diverse)
                .unwrap_or(first),
        )
    };
    Some(ResolvedEmoticon {
        emoticon: by_id.or_else(by_unicode)?,
        tone: skin_tone(glyph),
    })
}

/// Size of the still images drawn over emoji in message text; reactions use the same files.
const STILL_SIZE: &str = "50";

/// The still Teams image of an emoji glyph, as Teams draws an emoji inside message text.
/// `None` for anything that is not an emoji Teams has an image for.
pub fn still_image_url(glyph: &str) -> Option<String> {
    let first = glyph.chars().next()?;
    if first.is_ascii()
        || !first_characters().contains(&first)
        || !shows_as_emoji(glyph)
        || !known_glyphs().contains(base_glyph(glyph).as_str())
    {
        return None;
    }
    Some(send_tag(glyph)?.image_url.replace("{size}", STILL_SIZE))
}

/// The first code point of every catalog glyph: a cheap check that skips ordinary letters.
fn first_characters() -> &'static HashSet<char> {
    static PARSED: OnceLock<HashSet<char>> = OnceLock::new();
    PARSED.get_or_init(|| {
        catalog()
            .iter()
            .filter_map(|emoticon| emoticon.unicode.chars().next())
            .collect()
    })
}

fn known_glyphs() -> &'static HashSet<&'static str> {
    static PARSED: OnceLock<HashSet<&'static str>> = OnceLock::new();
    PARSED.get_or_init(|| {
        catalog()
            .iter()
            .map(|emoticon| emoticon.unicode.as_str())
            .collect()
    })
}

pub fn send_tag(glyph: &str) -> Option<EmoticonTag> {
    resolve(None, glyph).map(tag)
}

/// The tag of the emoticon picked by `id`, as long as the text is still its glyph (a skin
/// tone may differ); any other text goes by its glyph alone.
pub fn send_tag_for(id: Option<&str>, glyph: &str) -> Option<EmoticonTag> {
    let picked = id.and_then(|id| {
        let (id, id_tone) = match id.split_once(TONE_ID_MARKER) {
            Some((base, tone)) => (
                base,
                tone.parse()
                    .ok()
                    .filter(|tone| (1..=u32::from(SKIN_TONE_COUNT)).contains(tone)),
            ),
            None => (id, None),
        };
        let unicode = base_glyph(glyph);
        let emoticon = catalog()
            .iter()
            .find(|emoticon| emoticon.id == id && emoticon.unicode == unicode)?;
        Some((emoticon, skin_tone(glyph).or(id_tone)))
    });
    match picked {
        Some((emoticon, tone)) => Some(tag(ResolvedEmoticon { emoticon, tone })),
        None => send_tag(glyph),
    }
}

fn tag(resolved: ResolvedEmoticon) -> EmoticonTag {
    let emoticon = resolved.emoticon;
    let (id, title, suffix) = match resolved.tone.filter(|_| emoticon.diverse) {
        Some(tone) => (
            format!("{}{TONE_ID_MARKER}{tone}", emoticon.id),
            format!(
                "{} with {} skin tone",
                emoticon.description,
                TONE_NAMES[tone as usize - 1]
            ),
            format!("_s{}", tone + 1),
        ),
        None => (
            emoticon.id.to_owned(),
            emoticon.description.to_owned(),
            String::new(),
        ),
    };
    EmoticonTag {
        id,
        title,
        image_url: format!(
            "{ASSET_BASE}/{}/default/{{size}}_f{suffix}.png",
            emoticon.id
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_are_the_teams_picker_sections_in_teams_order() {
        let labels: Vec<_> = categories().iter().map(|category| category.label).collect();
        let expected: Vec<_> = CATEGORIES.iter().map(|(_, label)| *label).collect();
        assert_eq!(labels, expected);
        assert!(
            catalog()
                .iter()
                .all(|emoticon| CATEGORIES.iter().any(|(key, _)| *key == emoticon.category))
        );
        let offered: usize = categories()
            .iter()
            .map(|category| category.emoticons.len())
            .sum();
        assert_eq!(
            offered,
            catalog().len(),
            "each emoticon once, with its own picture"
        );
        let section = |label: &str| -> Vec<&str> {
            categories()
                .iter()
                .find(|category| category.label == label)
                .unwrap()
                .emoticons
                .iter()
                .map(|emoticon| emoticon.id)
                .collect()
        };
        let smileys = section("fun_picker.category.smileys");
        assert_eq!(smileys[0], "1f603_grinningfacewithbigeyes");
        assert!(smileys.contains(&"heart"));
        assert!(
            smileys.contains(&"hi"),
            "U+1F44B shows in two sections, as in Teams"
        );
        assert!(section("fun_picker.category.hands").contains(&"1f44b_wavinghand"));
        assert!(section("fun_picker.category.animals").contains(&"stingray"));
        assert!(section("fun_picker.category.food").contains(&"oreo"));
        assert!(
            catalog()
                .iter()
                .all(|emoticon| !emoticon.glyph.contains('\u{1F1F0}')),
            "Teams has no flags"
        );
    }

    #[test]
    fn picker_pictures_are_the_teams_files_by_size_and_tone() {
        let yes = catalog()
            .iter()
            .find(|emoticon| emoticon.id == "yes")
            .unwrap();
        assert!(
            yes.still_url(60, 0)
                .ends_with("/yes/default/60_f.png?v=v70")
        );
        assert!(
            yes.still_url(30, 3)
                .ends_with("/yes/default/30_f_s4.png?v=v70")
        );
        assert!(
            yes.strip_source(60, 5)
                .url
                .ends_with("/yes/default/60_anim_f_s6.png?v=v70")
        );
        assert_eq!(yes.glyph_with_tone(2), "\u{1F44D}\u{1F3FC}");
        let heart = catalog()
            .iter()
            .find(|emoticon| emoticon.id == "heart")
            .unwrap();
        assert!(
            heart
                .still_url(30, 3)
                .ends_with("/heart/default/30_f.png?v=v34")
        );
        assert_eq!(heart.glyph_with_tone(3), heart.glyph, "no tones, no tone");
    }

    #[test]
    fn only_emoticons_their_glyph_would_not_send_carry_their_id() {
        let by_id = |id: &str| catalog().iter().find(|emoticon| emoticon.id == id).unwrap();
        assert_eq!(by_id("yes").send_id(), None);
        assert_eq!(by_id("smile").send_id(), None);
        assert_eq!(
            by_id("stingray").send_id(),
            Some("stingray"),
            "🙂 sends smile"
        );
        assert_eq!(by_id("like").send_id(), Some("like"), "👍 sends yes");
        assert_eq!(by_id("oreo").send_id(), Some("oreo"), "(oreo) is no emoji");
        assert_eq!(by_id("fistbump").send_id(), Some("fistbump"), "two emoji");
    }

    #[test]
    fn a_picked_id_sends_that_emoticon_while_its_glyph_is_still_there() {
        let stingray = send_tag_for(Some("stingray"), "\u{1F642}").unwrap();
        assert_eq!(stingray.id, "stingray");
        assert!(stingray.image_url.contains("/stingray/default/"));
        assert_eq!(
            send_tag_for(Some("stingray"), "\u{1F600}").map(|tag| tag.id),
            send_tag("\u{1F600}").map(|tag| tag.id)
        );
        assert_eq!(send_tag_for(None, "\u{1F642}").unwrap().id, "smile");
        let like = send_tag_for(Some("like-tone2"), "\u{1F44D}\u{1F3FC}").unwrap();
        assert_eq!(like.id, "like", "like has no tones, so the tone stays off");
        assert_eq!(send_tag_for(Some("oreo"), "(oreo)").unwrap().id, "oreo");
        assert!(send_tag_for(Some("unknown"), "x").is_none());
    }

    #[test]
    fn names_find_teams_only_emoticons() {
        let ids: Vec<_> = named("Stingray")
            .iter()
            .map(|emoticon| emoticon.id)
            .collect();
        assert_eq!(ids, ["stingray"]);
        assert!(named("oreo").iter().any(|emoticon| emoticon.id == "oreo"));
        assert!(named("").is_empty());
    }

    #[test]
    fn only_emoji_in_the_teams_catalog_have_a_still_image() {
        let url = still_image_url("\u{1f680}").expect("rocket");
        assert!(url.ends_with("/default/50_f.png"), "{url}");
        assert_eq!(still_image_url("a"), None);
        assert_eq!(still_image_url("\u{e9}"), None);
        assert_eq!(
            still_image_url("\u{1f600}"),
            None,
            "not in the Teams catalog"
        );
        assert_eq!(still_image_url("\u{a9}"), None, "copyright stays text");
        assert_eq!(still_image_url("\u{2122}"), None, "trade mark stays text");
        assert_eq!(still_image_url("\u{2194}"), None, "arrow stays text");
        assert!(
            still_image_url("\u{2764}\u{fe0f}").is_some(),
            "heart with U+FE0F"
        );
    }

    #[test]
    fn the_message_id_picks_the_emoticon_over_the_first_unicode_match() {
        assert_eq!(
            resolve(Some("laughdog"), "😄").unwrap().emoticon.id,
            "laughdog"
        );
        assert_eq!(
            resolve(None, "😄").unwrap().emoticon.id,
            "grinningfacewithsmilingeyes"
        );
        assert_eq!(resolve(Some("unknown"), "❤️").unwrap().emoticon.id, "heart");
        assert_eq!(resolve(None, "👍").unwrap().emoticon.id, "yes");
        assert!(resolve(None, "x").is_none());
    }

    #[test]
    fn send_tags_carry_the_tone_id_and_toned_image() {
        let heart = send_tag("❤️").unwrap();
        assert_eq!(
            (heart.id.as_str(), heart.title.as_str()),
            ("heart", "Heart")
        );
        assert!(heart.image_url.ends_with("/heart/default/{size}_f.png"));
        let thumb = send_tag("👍🏼").unwrap();
        assert_eq!(thumb.id, "yes-tone2");
        assert_eq!(thumb.title, "Yes with medium light skin tone");
        assert!(thumb.image_url.ends_with("/yes/default/{size}_f_s3.png"));
        assert_eq!(send_tag("👍").unwrap().id, "yes");
        assert_eq!(resolve(Some("yes-tone2"), "👍🏼").unwrap().emoticon.id, "yes");
    }

    #[test]
    fn tones_follow_the_teams_insertion_rule() {
        assert!(is_toneable("👍"));
        assert!(!is_toneable("❤️"));
        assert_eq!(with_tone("👍", 2), "👍🏼");
        assert_eq!(with_tone("👍🏿", 0), "👍");
        assert_eq!(with_tone("✌️", 3), "✌🏽");
        assert_eq!(with_tone("🤷\u{200d}♂️", 1), "🤷🏻\u{200d}♂️");
        assert_eq!(with_tone("❤️", 2), "❤️");
    }

    #[test]
    fn urls_use_the_100_strip_with_etag_and_tone_only_for_diverse_emoticons() {
        let heart = resolve(None, "❤️").unwrap();
        assert!(
            heart
                .strip_source()
                .url
                .ends_with("/heart/default/100_anim_f.png?v=v34")
        );
        assert_eq!(heart.loop_duration(), Duration::from_millis(73 * 1000 / 24));
        let thumb = resolve(None, "👍🏽").unwrap();
        assert!(
            thumb
                .strip_source()
                .url
                .contains("/yes/default/100_anim_f_s4.png?v=")
        );
    }

    #[test]
    fn a_text_emoticon_carries_its_skin_tone_in_its_id() {
        let support = super::by_id("support").unwrap();
        assert!(support.is_diverse());
        assert!(!super::is_toneable("(support)"));
        assert_eq!(super::with_tone("(support)", 3), "(support)");
        assert_eq!(
            support.picked(3),
            ("(support)".to_owned(), Some("support-tone3".to_owned()))
        );
        assert_eq!(
            support.picked(0),
            ("(support)".to_owned(), Some("support".to_owned()))
        );
        let tag = super::send_tag_for(Some("support-tone3"), "(support)").unwrap();
        assert_eq!(tag.id, "support-tone3");
        assert!(tag.image_url.contains("/support/default/") && tag.image_url.contains("_s4"));
        let yes = super::by_id("yes").unwrap();
        assert_eq!(yes.picked(2), ("\u{1F44D}\u{1F3FC}".to_owned(), None));
        assert_eq!(
            super::by_id("stingray").unwrap().picked(4),
            ("\u{1F642}".to_owned(), Some("stingray".to_owned()))
        );
        assert!(super::by_id("no-such-emoticon").is_none());
        let fistbump = super::by_id("fistbump").unwrap();
        assert!(fistbump.is_diverse() && super::is_toneable(fistbump.glyph));
        assert_ne!(
            fistbump.glyph_with_tone(3),
            fistbump.glyph,
            "two emoji take a tone too"
        );
        for bad in ["support-tone0", "support-tone9", "support-tonex"] {
            let tag = super::send_tag_for(Some(bad), "(support)").unwrap();
            assert_eq!(tag.id, "support", "{bad} has no tone Teams knows");
        }
    }
}
