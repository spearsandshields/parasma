//! A document that nests too deep, or is a Strict one, goes through all that
//! `load_docx` does before the parser reads it.

use std::io::{Cursor, Write};

// ─── shared zip helpers ──────────────────────────────────────────────────────

/// Build a deterministic stored-zip from named parts (the oracle docx builder
/// shape, local so the repair tests are self-contained).
fn build_zip(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts: zip::write::SimpleFileOptions =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, content) in parts {
        zw.start_file(*name, opts).expect("start_file");
        zw.write_all(content).expect("write");
    }
    zw.finish().expect("finish").into_inner()
}

/// Whether a document opens.
fn opens(bytes: Vec<u8>) -> bool {
    let bytes = crate::wml::loader::readable_package(bytes).expect("within the limits");
    ooxml_wml::Document::from_reader(Cursor::new(bytes)).is_ok()
}

mod wml_strict_e2e {
    use super::{build_zip, opens};

    const STRICT_CT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
    const STRICT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    fn strict_docx(body: &str) -> Vec<u8> {
        let doc = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"><w:body>{body}</w:body></w:document>"#
        );
        build_zip(&[
            ("[Content_Types].xml", STRICT_CT.as_bytes().to_vec()),
            ("_rels/.rels", STRICT_RELS.as_bytes().to_vec()),
            ("word/document.xml", doc.into_bytes()),
        ])
    }

    #[test]
    fn strict_package_loads_via_downgrade() {
        assert!(opens(strict_docx("<w:p><w:r><w:t>Strict body</w:t></w:r></w:p>")));
    }

    #[test]
    fn genuinely_missing_relationship_stays_an_error() {
        // No officeDocument relationship AT ALL (and nothing Strict).
        let empty_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#;
        let bytes = build_zip(&[
            ("[Content_Types].xml", STRICT_CT.as_bytes().to_vec()),
            ("_rels/.rels", empty_rels.as_bytes().to_vec()),
            ("word/document.xml", b"<w:document/>".to_vec()),
        ]);
        assert!(!opens(bytes));
    }
}

mod wml_nesting {
    //! Within-cap byte-identity, beyond-cap truncation with the
    //! marker, idempotence, and the end-to-end deep-docx load.
    use super::{build_zip, opens};
    use crate::repair::wml_nesting::{cap_table_nesting, MAX_TBL_DEPTH};

    fn nested_tbl(depth: usize, innermost: &str) -> String {
        let mut s = String::new();
        for _ in 0..depth {
            s.push_str("<w:tbl><w:tblPr/><w:tblGrid/><w:tr><w:tc>");
        }
        s.push_str(innermost);
        for _ in 0..depth {
            s.push_str("</w:tc></w:tr></w:tbl>");
        }
        s
    }

    #[test]
    fn within_cap_is_byte_identical() {
        let doc = nested_tbl(MAX_TBL_DEPTH, "<w:p/>");
        assert_eq!(cap_table_nesting(&doc), doc);
        let shallow = nested_tbl(3, "<w:p/>");
        assert_eq!(cap_table_nesting(&shallow), shallow);
    }

    #[test]
    fn beyond_cap_truncates_with_marker() {
        let doc = nested_tbl(MAX_TBL_DEPTH + 5, "<w:p><w:r><w:t>deep</w:t></w:r></w:p>");
        let capped = cap_table_nesting(&doc);
        assert!(capped.contains("[nested table truncated]"), "marker present");
        assert!(!capped.contains("deep"), "beyond-cap content gone");
        // Depth of the result is exactly the cap.
        let mut depth = 0usize;
        let mut max = 0usize;
        let mut rest = capped.as_str();
        loop {
            let o = rest.find("<w:tbl>");
            let c = rest.find("</w:tbl>");
            match (o, c) {
                (Some(o), Some(c)) if o < c => { depth += 1; max = max.max(depth); rest = &rest[o + 7..]; }
                (_, Some(c)) => { depth -= 1; rest = &rest[c + 8..]; }
                _ => break,
            }
        }
        assert_eq!(max, MAX_TBL_DEPTH);
        // Idempotent.
        assert_eq!(cap_table_nesting(&capped), capped);
    }

    #[test]
    fn deep_docx_loads_end_to_end() {
        let body = nested_tbl(MAX_TBL_DEPTH + 20, "<w:p/>");
        let doc = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:p/></w:body></w:document>"#
        );
        let ct = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
        let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
        let bytes = build_zip(&[
            ("[Content_Types].xml", ct.as_bytes().to_vec()),
            ("_rels/.rels", rels.as_bytes().to_vec()),
            ("word/document.xml", doc.into_bytes()),
        ]);
        assert!(opens(bytes), "its innermost tables are cut");
    }
}
