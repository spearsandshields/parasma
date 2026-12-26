//! Reading markup as the parser crates' generated types.
//!
//! The generated parsers are generic over what the XML reader reads from, so
//! each such type compiles one more copy of every parser that is reached
//! through it. The parser crates read the parts of a package from a cursor
//! over bytes. Everything here reads through that same type, and so adds no
//! copy: the second one of Word's types alone was 0.7 MB of wasm.

use std::io::{Cursor, Read};

use ooxml_xml::{FromXml, RawXmlElement, RawXmlStreamReader};
use quick_xml::events::Event;
use quick_xml::Reader;

pub(crate) type XmlReader<'a> = Reader<Cursor<&'a [u8]>>;

pub(crate) fn xml_reader(xml: &[u8]) -> XmlReader<'_> {
    Reader::from_reader(Cursor::new(xml))
}

/// The first element with content that `reader` meets with the local name
/// `name`, as its type. `None` when there is none, or when it or the markup
/// before it does not parse.
pub(crate) fn read_element<T: FromXml>(mut reader: XmlReader<'_>, name: &[u8]) -> Option<T> {
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(e) if e.local_name().as_ref() == name => return T::from_xml(&mut reader, &e, false).ok(),
            Event::Eof => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// `elem` as its type, `None` when it does not parse. Takes the place of
/// [`RawXmlElement::parse_as`], which reads through a type of its own.
pub(crate) fn parse_as<T: FromXml>(elem: &RawXmlElement) -> Option<T> {
    let mut xml = Vec::new();
    RawXmlStreamReader::new(elem).read_to_end(&mut xml).ok()?;
    read_first(&xml)
}

/// The element that `xml` begins with, as its type, whatever comes after it. `None` when
/// it does not parse.
pub(crate) fn read_first<T: FromXml>(xml: &[u8]) -> Option<T> {
    let mut reader = xml_reader(xml);
    let mut buf = Vec::new();
    match reader.read_event_into(&mut buf).ok()? {
        Event::Start(e) => T::from_xml(&mut reader, &e, false).ok(),
        Event::Empty(e) => T::from_xml(&mut reader, &e, true).ok(),
        _ => None,
    }
}

/// The element that `xml` begins with, whatever comes after it.
pub(crate) fn read_raw(xml: &[u8]) -> Option<RawXmlElement> {
    let mut reader = xml_reader(xml);
    match reader.read_event_into(&mut Vec::new()).ok()? {
        Event::Start(e) => RawXmlElement::from_reader(&mut reader, &e).ok(),
        Event::Empty(e) => Some(RawXmlElement::from_empty(&e)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ooxml_dml::types::StringData;

    #[test]
    fn the_first_element_is_read_with_content_or_without() {
        let count = |xml: &str| read_first::<StringData>(xml.as_bytes()).map(|data| data.pt.len());
        assert_eq!(count(r#"<c:strCache><c:pt idx="0"><c:v>a</c:v></c:pt></c:strCache><c:strCache/>"#), Some(1));
        assert_eq!(count(r#"<strCache/><strCache><pt idx="0"><v>a</v></pt></strCache>"#), Some(0));
        assert_eq!([count("text"), count("</strCache>"), count("")], [None; 3]);
    }

    /// Entities, character data sections, comments and an empty element: what
    /// an element kept raw is written out as again reads the same.
    #[test]
    fn an_element_kept_raw_reads_as_it_does_in_its_part() {
        let xml = r#"<c:chart><c:strCache><c:ptCount val="2"/><c:pt idx="0"><c:v>a &lt;b&gt; &amp; "c"</c:v></c:pt><!-- - --><c:pt idx="1"><c:v><![CDATA[x<y & z]]></c:v></c:pt></c:strCache></c:chart>"#;
        let in_part: StringData = read_element(xml_reader(xml.as_bytes()), b"strCache").expect("typed");
        assert_eq!(in_part.pt[0].v, "a <b> & \"c\"");
        assert_eq!(in_part.pt.len(), 2);

        let mut reader = xml_reader(xml.as_bytes());
        let mut buf = Vec::new();
        let Event::Start(chart) = reader.read_event_into(&mut buf).expect("xml").into_owned() else { panic!("an element") };
        let chart = RawXmlElement::from_reader(&mut reader, &chart).expect("raw");
        let ooxml_xml::RawXmlNode::Element(raw) = &chart.children[0] else { panic!("an element") };
        assert_eq!(format!("{:?}", parse_as::<StringData>(raw).expect("typed")), format!("{in_part:?}"));
    }
}
