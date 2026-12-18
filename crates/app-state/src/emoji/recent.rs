use crate::rows::reaction_glyph;

const LIMIT: usize = 24;
const META_KEY: &str = "emoji_recent";
const TEAMS_QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😆", "😮", "😢", "😡"];
const COUNT_SEPARATOR: char = '\t';

/// The recent entry of a pick: an emoticon picked by its id keeps the id, written as Teams
/// writes an emoticon in text (`(stingray)`); anything else is its glyph or custom emoji key.
pub fn recent_key(glyph: &str, id: Option<&str>) -> String {
    match id {
        Some(id) => format!("({})", crate::emoticons::base_id(id)),
        None => glyph.to_owned(),
    }
}

/// The emoticon id of an entry [`recent_key`] made for a pick by id.
pub fn picked_id(entry: &str) -> Option<&str> {
    entry
        .strip_prefix('(')?
        .strip_suffix(')')
        .filter(|id| !id.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    glyph: String,
    uses: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recent(Vec<Entry>);

impl Default for Recent {
    fn default() -> Self {
        Recent(
            TEAMS_QUICK_REACTIONS
                .map(|glyph| Entry {
                    glyph: glyph.to_owned(),
                    uses: 0,
                })
                .to_vec(),
        )
    }
}

impl Recent {
    pub fn load(store: &store::Store) -> Self {
        match store.meta(META_KEY) {
            Ok(Some(stored)) => Self::parse(&stored),
            _ => Self::default(),
        }
    }

    pub fn reload(&mut self, store: &store::Store) {
        *self = Self::load(store);
    }

    pub fn save(&self, store: &store::Store) {
        store.set_meta(META_KEY, &self.serialize()).ok();
    }

    fn serialize(&self) -> String {
        self.0
            .iter()
            .map(|entry| format!("{}{COUNT_SEPARATOR}{}", entry.glyph, entry.uses))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn parse(stored: &str) -> Self {
        Recent(
            stored
                .lines()
                .filter(|line| !line.is_empty())
                .take(LIMIT)
                .map(|line| match line.split_once(COUNT_SEPARATOR) {
                    Some((glyph, uses)) => Entry {
                        glyph: glyph.to_owned(),
                        uses: uses.parse().unwrap_or(0),
                    },
                    None => Entry {
                        glyph: line.to_owned(),
                        uses: 0,
                    },
                })
                .collect(),
        )
    }

    pub fn glyphs(&self) -> Vec<String> {
        self.reaction_glyphs(&[])
    }

    /// Glyphs and custom emoji keys; picks by emoticon id are only for the emoji picker.
    pub fn reaction_glyphs(&self, custom: &[String]) -> Vec<String> {
        self.picker_entries(custom)
            .into_iter()
            .filter(|entry| picked_id(entry).is_none())
            .collect()
    }

    /// Everything the emoji picker lists as recent, picks by emoticon id included. Drops keys
    /// removed from the current (sorted) catalog, including ones from an earlier sync.
    pub fn picker_entries(&self, custom: &[String]) -> Vec<String> {
        self.0
            .iter()
            .filter(|entry| {
                chatsvc::custom_emoji(&entry.glyph).is_none()
                    || custom.binary_search(&entry.glyph).is_ok()
            })
            // An emoticon the catalog no longer has.
            .filter(|entry| {
                picked_id(&entry.glyph).is_none_or(|id| crate::emoticons::by_id(id).is_some())
            })
            .map(|entry| entry.glyph.clone())
            .collect()
    }

    pub fn most_used(&self, count: usize) -> Vec<String> {
        let mut ranked: Vec<&Entry> = self
            .0
            .iter()
            .filter(|entry| picked_id(&entry.glyph).is_none())
            .collect();
        ranked.sort_by_key(|entry| std::cmp::Reverse(entry.uses));
        ranked
            .into_iter()
            .take(count)
            .map(|entry| entry.glyph.clone())
            .collect()
    }

    pub fn push(&mut self, glyph: &str) {
        self.bump(glyph, 0);
    }

    pub fn record_use(&mut self, glyph: &str) {
        if !glyph.contains(['\n', '\r', COUNT_SEPARATOR]) {
            self.bump(glyph, 1);
        }
    }

    fn bump(&mut self, glyph: &str, uses: u32) {
        let previous_uses = self
            .0
            .iter()
            .position(|entry| reaction_glyph(&entry.glyph) == reaction_glyph(glyph))
            .map_or(0, |position| self.0.remove(position).uses);
        self.0.insert(
            0,
            Entry {
                glyph: glyph.to_owned(),
                uses: previous_uses + uses,
            },
        );
        self.0.truncate(LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use super::{LIMIT, Recent, picked_id, recent_key};

    #[test]
    fn a_pick_by_id_stays_that_emoticon_for_the_picker_only() {
        let stingray = recent_key("\u{1F642}", Some("stingray"));
        assert_eq!(stingray, "(stingray)");
        assert_eq!(recent_key("(support)", Some("support-tone3")), "(support)");
        assert_eq!(recent_key("\u{1F642}", None), "\u{1F642}");
        assert_eq!(picked_id(&stingray), Some("stingray"));
        assert_eq!(picked_id("\u{1F642}"), None);
        let mut recent = Recent::parse("\u{1F642}");
        recent.push(&stingray);
        let recent = Recent::parse(&recent.serialize());
        assert_eq!(recent.picker_entries(&[]), ["(stingray)", "\u{1F642}"]);
        assert_eq!(recent.glyphs(), ["\u{1F642}"]);
        assert_eq!(recent.most_used(2), ["\u{1F642}"]);
        let mut gone = Recent::parse("");
        gone.push("(no-such-emoticon)");
        assert!(gone.picker_entries(&[]).is_empty());
    }

    #[test]
    fn starts_with_the_teams_quick_reactions() {
        assert_eq!(Recent::default().glyphs()[..2], ["👍", "❤️"]);
        assert_eq!(Recent::default().most_used(4), ["👍", "❤️", "😆", "😮"]);
    }

    #[test]
    fn newest_first_without_duplicates() {
        let mut recent = Recent::parse("");
        recent.record_use("👍");
        recent.record_use("❤️");
        recent.record_use("👍");
        assert_eq!(recent.glyphs(), ["👍", "❤️"]);
    }

    #[test]
    fn recent_custom_reactions_are_not_composer_text_or_deleted_choices() {
        let mut recent = Recent::parse("👍");
        recent.record_use("team-party;0-demo-1");
        recent.record_use("removed;0-demo-2");
        let recent = Recent::parse(&recent.serialize());
        assert_eq!(recent.glyphs(), ["👍"]);
        assert_eq!(
            recent.reaction_glyphs(&["team-party;0-demo-1".into()]),
            ["team-party;0-demo-1", "👍"]
        );
    }

    #[test]
    fn keeps_at_most_the_limit() {
        let mut recent = Recent::parse("");
        for index in 0..LIMIT + 5 {
            recent.record_use(&index.to_string());
        }
        assert_eq!(recent.glyphs().len(), LIMIT);
        assert_eq!(Recent::parse(&recent.serialize()), recent);
    }

    #[test]
    fn ranks_by_count_then_recency() {
        let mut recent = Recent::parse("");
        for glyph in ["🎉", "🎉", "🔥", "👀", "👀", "✅", "🚀"] {
            recent.record_use(glyph);
        }
        assert_eq!(recent.most_used(4), ["👀", "🎉", "🚀", "✅"]);
    }

    #[test]
    fn matches_glyphs_with_and_without_variation_selector() {
        let mut recent = Recent::parse("");
        recent.record_use("\u{2764}\u{FE0F}");
        recent.record_use("\u{2764}");
        assert_eq!(recent.glyphs().len(), 1);
        assert_eq!(recent.most_used(1), ["\u{2764}"]);
    }

    #[test]
    fn push_moves_to_front_without_counting() {
        let mut recent = Recent::default();
        recent.push("😮");
        assert_eq!(recent.glyphs()[0], "😮");
        assert_eq!(recent.most_used(1), ["😮"]);
        recent.record_use("👍");
        assert_eq!(recent.most_used(1), ["👍"]);
    }

    #[test]
    fn legacy_values_without_counts_still_load() {
        let recent = Recent::parse("🎉\n👍\n");
        assert_eq!(recent.glyphs(), ["🎉", "👍"]);
        assert_eq!(recent.most_used(2), ["🎉", "👍"]);
    }

    #[test]
    fn counts_survive_a_round_trip() {
        let mut recent = Recent::parse("");
        recent.record_use("👍");
        recent.record_use("👍");
        recent.record_use("🔥");
        assert_eq!(Recent::parse(&recent.serialize()), recent);
        assert_eq!(recent.most_used(1), ["👍"]);
    }
}
