use unicode_segmentation::UnicodeSegmentation;

use crate::jumbo::{is_emoji_grapheme, jumbo_emoji};
use crate::markdown::escape_html;

const VERBATIM_ELEMENTS: [&str; 2] = ["code", "pre"];
const INLINE_SIZE: u32 = 20;
const JUMBO_SIZE: u32 = 50;
const SIZE_PLACEHOLDER: &str = "{size}";
pub(crate) const CUSTOM_ITEMTYPE: &str = "http://schema.skype.com/CustomEmoji";
/// The draft's marker for an emoticon picked by id. It lives only between the draft and
/// [`emoticon_tags`], which replaces it with the emoticon's composer span.
const HINT_OPEN: &str = "<span data-emoticon=\"";
const HINT_CLOSE: &str = "</span>";

/// The marker for the emoticon `id` over `text`.
pub(crate) fn emoticon_hint(id: &str, text: &str) -> String {
    format!(
        "{HINT_OPEN}{}\">{}{HINT_CLOSE}",
        escape_html(id),
        escape_html(text)
    )
}

/// The id, the escaped text and what follows, when `html` starts with a marker.
fn hint(html: &str) -> Option<(&str, &str, &str)> {
    let rest = html.strip_prefix(HINT_OPEN)?;
    let (id, rest) = rest.split_once("\">")?;
    let (text, after) = rest.split_once(HINT_CLOSE)?;
    Some((id, text, after))
}

fn unescape_html(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}

pub(crate) fn custom_span(key: &str) -> String {
    let Some(emoji) = chatsvc::custom_emoji(key) else {
        return String::new();
    };
    let name = escape_html(emoji.name);
    let id = escape_html(key);
    let source = escape_html(&emoji.image_url());
    format!(
        "<span contenteditable=\"false\"><img alt=\"{name}\" itemid=\"{id}\" itemtype=\"{CUSTOM_ITEMTYPE}\" src=\"{source}\" style=\"width:{INLINE_SIZE}px;height:{INLINE_SIZE}px;\"></span>"
    )
}

pub struct EmoticonTag {
    pub id: String,
    pub title: String,
    pub image_url: String,
}

/// The Teams composer markup. Graph keeps it; a Graph `<emoji>` tag would be re-resolved from
/// the unicode alone, which loses skin tones and picks the wrong emoticon for some characters.
/// `lookup` gets each emoji glyph, and the id the user picked it by where there is one.
pub fn emoticon_tags(
    html: &str,
    lookup: impl Fn(&str, Option<&str>) -> Option<EmoticonTag>,
) -> String {
    let inline = tagged(html, &lookup, INLINE_SIZE);
    if (inline != html || html.contains(CUSTOM_ITEMTYPE)) && jumbo_emoji(&inline).is_some() {
        tagged(html, &lookup, JUMBO_SIZE)
    } else {
        inline
    }
}

fn tagged(
    html: &str,
    lookup: &impl Fn(&str, Option<&str>) -> Option<EmoticonTag>,
    size: u32,
) -> String {
    let mut output = String::with_capacity(html.len());
    let mut verbatim_depth = 0usize;
    let mut rest = html;
    while !rest.is_empty() {
        let text_end = rest.find('<').unwrap_or(rest.len());
        let (text, after_text) = rest.split_at(text_end);
        if verbatim_depth > 0 {
            output.push_str(text);
        } else {
            push_tagged(&mut output, text, lookup, size);
        }
        if let Some((id, text, after)) = hint(after_text) {
            let picked = (verbatim_depth == 0)
                .then(|| lookup(&unescape_html(text), Some(&unescape_html(id))))
                .flatten();
            match picked {
                Some(tag) => output.push_str(&span(&tag, text, size)),
                None if verbatim_depth > 0 => output.push_str(text),
                None => push_tagged(&mut output, text, lookup, size),
            }
            rest = after;
            continue;
        }
        let tag_end = after_text.find('>').map_or(after_text.len(), |end| end + 1);
        let (tag, after_tag) = after_text.split_at(tag_end);
        verbatim_depth = match tag_name(tag) {
            Some((name, true)) if VERBATIM_ELEMENTS.contains(&name.as_str()) => {
                verbatim_depth.saturating_sub(1)
            }
            Some((name, false)) if VERBATIM_ELEMENTS.contains(&name.as_str()) => verbatim_depth + 1,
            _ => verbatim_depth,
        };
        if size == JUMBO_SIZE && tag.starts_with("<img ") && tag.contains(CUSTOM_ITEMTYPE) {
            output.push_str(&tag.replace("width:20px;height:20px;", "width:50px;height:50px;"));
        } else {
            output.push_str(tag);
        }
        rest = after_tag;
    }
    output
}

/// The HTML without the markers of picked emoticons, their glyphs kept: the markers are only
/// for [`emoticon_tags`] on the way to a send.
pub fn without_emoticon_hints(html: &str) -> String {
    let mut output = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find(HINT_OPEN) {
        output.push_str(&rest[..start]);
        match hint(&rest[start..]) {
            Some((_, text, after)) => {
                output.push_str(text);
                rest = after;
            }
            None => {
                output.push_str(HINT_OPEN);
                rest = &rest[start + HINT_OPEN.len()..];
            }
        }
    }
    output.push_str(rest);
    output
}

fn tag_name(tag: &str) -> Option<(String, bool)> {
    let inner = tag.strip_prefix('<')?;
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(inner) => (true, inner),
        None => (false, inner),
    };
    let name: String = inner
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric())
        .collect();
    Some((name.to_ascii_lowercase(), closing))
}

fn push_tagged(
    output: &mut String,
    text: &str,
    lookup: &impl Fn(&str, Option<&str>) -> Option<EmoticonTag>,
    size: u32,
) {
    for grapheme in text.graphemes(true) {
        match is_emoji_grapheme(grapheme)
            .then(|| lookup(grapheme, None))
            .flatten()
        {
            Some(tag) => output.push_str(&span(&tag, grapheme, size)),
            None => output.push_str(grapheme),
        }
    }
}

fn span(tag: &EmoticonTag, glyph: &str, size: u32) -> String {
    let id = escape_html(&tag.id);
    let title = escape_html(&tag.title);
    let source = escape_html(&tag.image_url.replace(SIZE_PLACEHOLDER, &size.to_string()));
    format!(
        "<span contenteditable=\"false\" title=\"{title}\" type=\"({id})\" class=\"animated-emoticon-{size}-{id}\" itemscope=\"\"><img itemscope=\"\" itemtype=\"http://schema.skype.com/Emoji\" itemid=\"{id}\" src=\"{source}\" title=\"{title}\" alt=\"{glyph}\" style=\"width:{size}px;height:{size}px;\"></span>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heart_only(glyph: &str, _: Option<&str>) -> Option<EmoticonTag> {
        glyph.starts_with('\u{2764}').then(|| EmoticonTag {
            id: "heart".into(),
            title: "Heart".into(),
            image_url: "https://e/heart/default/{size}_f.png".into(),
        })
    }

    fn heart_span(size: u32) -> String {
        format!(
            "<span contenteditable=\"false\" title=\"Heart\" type=\"(heart)\" class=\"animated-emoticon-{size}-heart\" itemscope=\"\"><img itemscope=\"\" itemtype=\"http://schema.skype.com/Emoji\" itemid=\"heart\" src=\"https://e/heart/default/{size}_f.png\" title=\"Heart\" alt=\"❤️\" style=\"width:{size}px;height:{size}px;\"></span>"
        )
    }

    #[test]
    fn emoji_in_text_become_inline_composer_spans() {
        assert_eq!(
            emoticon_tags("<p>love ❤️ it 😀</p>", heart_only),
            format!("<p>love {} it 😀</p>", heart_span(20))
        );
    }

    #[test]
    fn emoji_only_messages_get_the_50_size() {
        assert_eq!(
            emoticon_tags("<p>❤️ ❤️</p>", heart_only),
            format!("<p>{} {}</p>", heart_span(50), heart_span(50))
        );
    }

    fn picked(glyph: &str, id: Option<&str>) -> Option<EmoticonTag> {
        let tag = |id: &str, title: &str| EmoticonTag {
            id: id.into(),
            title: title.into(),
            image_url: format!("https://e/{id}/default/{{size}}_f.png"),
        };
        match (glyph, id) {
            ("\u{1F642}", Some("stingray")) => Some(tag("stingray", "Stingray")),
            ("(oreo)", Some("oreo")) => Some(tag("oreo", "OREO")),
            ("\u{1F642}", _) => Some(tag("smile", "Smile")),
            _ => None,
        }
    }

    #[test]
    fn a_picked_emoticon_goes_by_its_id_and_the_same_glyph_typed_by_its_glyph() {
        let html = emoticon_tags(
            "<p>a <span data-emoticon=\"stingray\">\u{1F642}</span> b \u{1F642}</p>",
            picked,
        );
        assert!(html.find("itemid=\"stingray\"").unwrap() < html.find("itemid=\"smile\"").unwrap());
        assert!(!html.contains("data-emoticon"));
        let oreo = emoticon_tags("<p><span data-emoticon=\"oreo\">(oreo)</span></p>", picked);
        assert!(oreo.contains("itemid=\"oreo\"") && oreo.contains("alt=\"(oreo)\""));
        assert!(
            oreo.contains("width:50px"),
            "a picked emoticon alone is big"
        );
    }

    #[test]
    fn a_marker_that_no_longer_fits_its_glyph_or_sits_in_code_keeps_the_text() {
        assert_eq!(
            emoticon_tags("<p><span data-emoticon=\"oreo\">(ore</span>x</p>", picked),
            "<p>(orex</p>"
        );
        assert_eq!(
            emoticon_tags(
                "<code><span data-emoticon=\"oreo\">(oreo)</span></code>",
                picked
            ),
            "<code>(oreo)</code>"
        );
    }

    #[test]
    fn without_hints_the_picks_are_their_glyphs_and_the_rest_is_untouched() {
        assert_eq!(
            super::without_emoticon_hints(
                "<p>a <span data-emoticon=\"stingray\">\u{1F642}</span><span>b</span> &lt;c&gt;</p>"
            ),
            "<p>a \u{1F642}<span>b</span> &lt;c&gt;</p>"
        );
        assert_eq!(
            super::without_emoticon_hints("<span data-emoticon=\"x"),
            "<span data-emoticon=\"x"
        );
    }

    #[test]
    fn code_attributes_and_markup_stay_untouched() {
        let html = "<pre><code>❤️</code></pre><p><a href=\"x\" title=\"❤️\">❤️</a></p>";
        assert_eq!(
            emoticon_tags(html, heart_only),
            format!(
                "<pre><code>❤️</code></pre><p><a href=\"x\" title=\"❤️\">{}</a></p>",
                heart_span(20)
            )
        );
    }
}
