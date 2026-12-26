//! Reading the markup the parser keeps raw (`ooxml_xml::RawXmlElement`, and
//! attribute text it hands through undecoded), whatever the format: an
//! element's or attribute's local name, an attribute or the children by local
//! name, and the decoding of XML entities and character references. Word's
//! drawings and legacy shapes, list level text, field instructions and form
//! field properties, PowerPoint bullet characters and Excel number formats and
//! sheet names all arrive this way.

pub(crate) fn xml_local_name(s: &str) -> &str {
    s.rsplit_once(':').map(|(_, l)| l).unwrap_or(s)
}

/// Decode the FIVE predefined XML entities that survive in raw (unparsed)
/// attribute values; numeric character references stay verbatim. Critical for
/// VML CSS `style`: Word writes `font-family:&quot;Calibri&quot;`, and
/// `&quot;` *ends in a semicolon* — splitting the style on `;` before decoding
/// shreds the entity (and yields an invalid font string). Single-pass, so an
/// already-decoded `&` is never re-expanded (`&amp;quot;` → `&quot;`) — the
/// property the retired replace-chain spelling got from ordering `&amp;` last
/// (equivalence pinned by `unified_decoder_matches_the_retired_replace_chain`).
pub(crate) fn decode_xml_entities(s: &str) -> String {
    decode(s, false, false)
}

/// Decode the five named entities PLUS decimal/hex numeric character
/// references (`&#8226;` / `&#x2022;`). A malformed/unknown reference emits
/// the `&` and rescans from the next char (`a&unknown;b` stays verbatim).
/// Used where the fork hands attribute text through raw and the value may
/// carry char refs (PML bullet chars, a WML simple field's instruction).
pub(crate) fn decode_char_refs(s: &str) -> String {
    decode(s, true, false)
}

/// Like [`decode_char_refs`] but a malformed/unknown `&…;` reference is kept
/// VERBATIM through its `;` (never re-examined for nested entities). The WML
/// numbering `lvlText` posture — pinned by
/// `wml::numbering::tests::decodes_numeric_and_named_lvl_text_entities`.
///
/// The two malformed-input recoveries differ only on pathological nesting
/// (`&&amp;`: rescan → `&&`, verbatim → `&&amp;`). Both persist as the merge was
/// byte-preserving; collapsing them is a separate, declared behavior change.
pub(crate) fn decode_char_refs_verbatim(s: &str) -> String {
    decode(s, true, true)
}

/// The start of `text`: its first `most` characters, cut between two of them.
pub(crate) fn first_chars(text: &str, most: usize) -> &str {
    if text.len() <= most {
        return text;
    }
    text.char_indices().nth(most).map_or(text, |(end, _)| &text[..end])
}

/// The ONE entity-decode spelling (it replaces the four divergent copies in
/// engine/vml, sml/model, wml/numbering and pml/shape). `numeric` arms
/// `&#NN;`/`&#xHH;` decoding; `keep_malformed` selects the unknown-reference
/// recovery (see [`decode_char_refs_verbatim`]).
fn decode(s: &str, numeric: bool, keep_malformed: bool) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let decoded = after.find(';').and_then(|semi| {
            let entity = &after[1..semi];
            let c = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if numeric => entity
                    .strip_prefix('#')
                    .and_then(|num| {
                        if let Some(hex) = num.strip_prefix(['x', 'X']) {
                            u32::from_str_radix(hex, 16).ok()
                        } else {
                            num.parse::<u32>().ok()
                        }
                    })
                    .and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, semi))
        });
        match (decoded, keep_malformed, after.find(';')) {
            (Some((c, semi)), _, _) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            // Malformed with a closing `;` in reach: keep the whole span.
            (None, true, Some(semi)) => {
                out.push_str(&after[..=semi]);
                rest = &after[semi + 1..];
            }
            // Malformed: emit the `&` and rescan from the next char.
            (None, ..) => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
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

/// Read a string attribute `name="…"` out of a single start tag.
pub(crate) fn scan_attr_str(tag: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let i = tag.find(&key)? + key.len();
    let j = tag[i..].find('"')? + i;
    Some(tag[i..j].to_string())
}

#[cfg(test)]
mod tests {
    use super::decode_xml_entities;

    #[test]
    fn entity_decode_unbreaks_font_family_split() {
        // `&quot;` ends in ';' — decoding MUST precede splitting the CSS on ';',
        // else the font name is shredded (an earlier bug that distorted the watermark).
        let s = decode_xml_entities("font-family:&quot;Calibri&quot;;font-size:1pt");
        assert_eq!(s, "font-family:\"Calibri\";font-size:1pt");
        let parts: Vec<&str> = s.split(';').collect();
        assert_eq!(parts.len(), 2);
        let fam = parts[0].split_once(':').unwrap().1.trim_matches('"');
        assert_eq!(fam, "Calibri");
    }

    /// Pin: `decode_xml_entities` was a five-step `replace` chain
    /// (`&amp;` last); it is now a wrapper over the ONE single-pass decoder.
    /// This proves the two spellings agree, including on adversarial inputs —
    /// double-encoding, nested/dangling ampersands, and numeric refs (which
    /// the named-5 decoder must leave VERBATIM).
    #[test]
    fn unified_decoder_matches_the_retired_replace_chain() {
        fn chain(s: &str) -> String {
            s.replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&")
        }
        for s in [
            "font-family:&quot;Calibri&quot;;font-size:1pt",
            "&amp;quot;", // double-encoded: must stay &quot;
            "&amp;amp;",
            "&&amp;",
            "&lt&gt;",
            "&quot", // no terminating semicolon
            "x&y",
            "a&amp;&lt;b",
            "&apos;&gt;",
            "&quot;&", // trailing bare ampersand
            "&am&lt;p;",
            "&#8226;", // numeric ref: verbatim in the named-5 decoder
            "&unknown;",
            "&;",
            "",
        ] {
            assert_eq!(decode_xml_entities(s), chain(s), "input {s:?}");
        }
    }
}
