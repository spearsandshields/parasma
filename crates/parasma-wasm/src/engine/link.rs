//! The links of a document in the form in which they go to the host: `url:` with an
//! address, or `anchor:` with a place in the document.
//!
//! An address is handed on as the file has it, and nothing here says that it is safe to
//! open. The host does, and refuses all but the web, mail and the telephone.

use std::rc::Rc;

use super::raw_xml::decode_char_refs;

/// The most bytes of a link's target. Every link on a page goes to the page
/// that shows it with its target, and a server takes no longer address (8 KB
/// is where the common ones stop). A bookmark's name has 40 characters.
const MAX_LINK: usize = 8_192;

/// A link in the form items carry: `kind` is `url` or `anchor`. `None` past
/// [`MAX_LINK`]: its text is then no link.
pub(crate) fn link_target(kind: &str, target: &str) -> Option<Rc<str>> {
    (target.len() <= MAX_LINK).then(|| format!("{kind}:{target}").into())
}

/// The link to the target of a relationship (Part 2 §9.3) and the place `location` in it
/// (§18.3.1.47), which is as the markup has it. Without a target it leads to a place in the
/// document itself, and so does a target that is a mere fragment, whatever its mode says:
/// programs that write a workbook spell the links of shapes that way.
pub(crate) fn link_to(target: Option<&str>, location: Option<&str>) -> Option<Rc<str>> {
    link_of(target.map(str::to_string), location.map(decode_char_refs))
}

/// The same for two that are text already.
pub(crate) fn link_of(target: Option<String>, location: Option<String>) -> Option<Rc<str>> {
    let given = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
    let (target, location) = (given(target), given(location));
    let within = |target: &String| target.trim_start().strip_prefix('#').map(str::to_string);
    if let Some(place) = target.as_ref().map_or(location.clone(), within) {
        return link_target("anchor", &place);
    }
    let target = target?;
    match location.filter(|_| !target.contains('#')) {
        Some(place) => link_target("url", &format!("{target}#{}", place.trim_start_matches('#'))),
        None => link_target("url", &target),
    }
}

#[cfg(test)]
mod tests {
    use super::link_to;

    #[test]
    fn a_link_is_an_address_or_a_place_in_the_document() {
        let to = |target, location| link_to(target, location).as_deref().map(str::to_string);
        let is = |link: &str| Some(link.to_string());
        assert_eq!(to(Some("https://a.test/?x=1&y=&lt;2"), Some("a&amp;b")), is("url:https://a.test/?x=1&y=&lt;2#a&b"));
        assert_eq!(to(Some("https://a.test/b"), Some("part")), is("url:https://a.test/b#part"));
        assert_eq!(to(Some("https://a.test/b#c"), Some("part")), is("url:https://a.test/b#c"));
        assert_eq!(to(None, Some("'My Sheet'!A1")), is("anchor:'My Sheet'!A1"));
        assert_eq!(to(Some("#Sheet2!A1"), None), is("anchor:Sheet2!A1"));
        assert_eq!(to(Some(" "), Some("Sheet2!A1")), is("anchor:Sheet2!A1"), "an empty target is none");
        assert_eq!(to(None, None), None);
        assert_eq!(to(Some(&"a".repeat(9_000)), None), None);
    }
}
