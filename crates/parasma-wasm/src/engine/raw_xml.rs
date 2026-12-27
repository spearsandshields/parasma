//! Reading the markup the parser keeps raw (`ooxml_xml::RawXmlElement`, and
//! attribute text it hands through undecoded), whatever the format: an
//! element's or attribute's local name, an attribute or the children by local
//! name, and the reading of references. Word's drawings and legacy shapes, form
//! field properties, the comments on slides and whatever is looked up in the
//! markup of a sheet or a theme arrive this way.

pub(crate) fn xml_local_name(s: &str) -> &str {
    s.rsplit_once(':').map(|(_, l)| l).unwrap_or(s)
}

/// `s` as text: its character references and the five named ones of XML are read
/// (XML 1.0 §4.1, §4.6), each once, and what is none of these stays as it is written, as do
/// those to a character that XML does not allow. No other entity is known, and none is
/// expanded. For what is read from the markup as it stands there, or kept raw: the generated
/// types have text already.
///
/// Whatever splits such a value does so afterwards: Word writes `font-family:&quot;Calibri&quot;`
/// in a style, and that `;` ends no declaration.
pub(crate) fn decode_char_refs(s: &str) -> String {
    ooxml_xml::unescape(s).into_owned()
}

/// The text of `element`: that between its children too, and that in CDATA (XML 1.0 §2.7).
pub(crate) fn own_text(element: &ooxml_xml::RawXmlElement) -> String {
    let texts = element.children.iter().filter_map(|node| match node {
        ooxml_xml::RawXmlNode::Text(text) | ooxml_xml::RawXmlNode::CData(text) => Some(&**text),
        _ => None,
    });
    texts.collect()
}

/// The start of `text`: its first `most` characters, cut between two of them.
pub(crate) fn first_chars(text: &str, most: usize) -> &str {
    if text.len() <= most {
        return text;
    }
    text.char_indices().nth(most).map_or(text, |(end, _)| &text[..end])
}

/// First attribute (by local name) on a raw element.
pub(crate) fn raw_attr<'a>(elem: &'a ooxml_xml::RawXmlElement, name: &str) -> Option<&'a str> {
    elem.attributes
        .iter()
        .find(|(a, _)| xml_local_name(a) == name)
        .map(|(_, v)| v.as_str())
}

/// The first child element of `parent` named `name`.
pub(crate) fn child<'a>(parent: &'a ooxml_xml::RawXmlElement, name: &str) -> Option<&'a ooxml_xml::RawXmlElement> {
    elements(parent).find(|e| xml_local_name(&e.name) == name)
}

/// The child elements of `parent`, in order.
pub(crate) fn elements(parent: &ooxml_xml::RawXmlElement) -> impl Iterator<Item = &ooxml_xml::RawXmlElement> {
    parent.children.iter().filter_map(|c| match c {
        ooxml_xml::RawXmlNode::Element(e) => Some(e),
        _ => None,
    })
}

/// The child elements of a raw element with the local name `name`, in order.
pub(crate) fn raw_children<'a>(elem: &'a ooxml_xml::RawXmlElement, name: &'a str) -> impl Iterator<Item = &'a ooxml_xml::RawXmlElement> {
    elements(elem).filter(move |e| xml_local_name(&e.name) == name)
}

/// Adds `element` to `out`, or what stands in for it if it has alternatives
/// (`mc:AlternateContent`, Part 3 §9.3). Declared: no choice of a sheet or a slide is known
/// here, such as slicers, form controls, ink or 3D models, so that is its fallback.
#[cfg(any(feature = "sml", feature = "pml"))]
pub(crate) fn understood<'a>(element: &'a ooxml_xml::RawXmlElement, out: &mut Vec<&'a ooxml_xml::RawXmlElement>) {
    if xml_local_name(&element.name) != "AlternateContent" {
        return out.push(element);
    }
    raw_children(element, "Fallback").flat_map(elements).for_each(|element| understood(element, out));
}

/// Read a string attribute `name="…"` out of a single start tag, as text.
pub(crate) fn scan_attr_str(tag: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let i = tag.find(&key)? + key.len();
    let j = tag[i..].find('"')? + i;
    Some(decode_char_refs(&tag[i..j]))
}

#[cfg(test)]
mod tests {
    use super::{decode_char_refs, own_text};

    #[test]
    fn each_reference_is_read_once() {
        for (written, text) in [
            // Read before the split at `;`, or the name of the font is torn apart.
            ("font-family:&quot;Calibri&quot;;font-size:1pt", "font-family:\"Calibri\";font-size:1pt"),
            ("&amp;quot; &amp;amp; &#38;lt;", "&quot; &amp; &lt;"),
            ("&#8226; &#x2022; &#x1F600;", "\u{2022} \u{2022} \u{1F600}"),
            // What is no reference stays: without an end, of no name, and of no character.
            ("&lt&gt; &quot x&y &", "&lt> &quot x&y &"),
            ("&unknown; &; &#; &#x; &#X41; &#+65;", "&unknown; &; &#; &#x; &#X41; &#+65;"),
            ("&#0; &#xFFFE; &#xD800; &#1114112; &#99999999999;", "&#0; &#xFFFE; &#xD800; &#1114112; &#99999999999;"),
            ("", ""),
        ] {
            assert_eq!(decode_char_refs(written), text);
        }
    }

    #[test]
    fn a_text_can_come_in_pieces() {
        let xml = b"<a>1 &#8364;<b>no</b><![CDATA[ < ]]>2</a>";
        let element = crate::engine::typed_xml::read_raw(xml).expect("an element");
        assert_eq!(own_text(&element), "1 \u{20AC} < 2");
    }
}
