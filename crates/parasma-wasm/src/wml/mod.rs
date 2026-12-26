//! WordprocessingML (Word) renderer.
//!
//! All Word-specific layout/render code relocates here from `lib.rs`,
//! VERBATIM, organized by ECMA-376 chapter so a spec audit maps one chapter
//! to one module:
//!   bidi.rs      §17.3.1.6 / §17.3.2.30 + UAX#9 — RTL base direction & reorder
//!   kashida.rs   §17.18.44 — the joins that lengthen Arabic words
//!   word_faces.rs §17.3.2.26 — the parts of a word no one face sets
//!   border.rs    stands alone deliberately: border-edge RESOLUTION is shared
//!                by paragraph (§17.3.1.24) and page (§17.6.10) borders, which
//!                live in different spec chapters — a shared-mechanism module
//!                with § labels inside beats duplicating the resolver per
//!                chapter (cell borders §17.4 stay table-domain)
//!   (more chapters land here as the relocation proceeds: runs §17.3.2,
//!    paragraph §17.3.1, tables §17.4, sections §17.6, numbering §17.9,
//!    hdr/ftr §17.10, fields §17.16, plus the WML loader plumbing)
//!
//! Purity is enforced by the oracle snapshot tests — their geometry hashes
//! must not drift on a pure move.

pub(crate) mod balance;
pub(crate) mod bidi;
pub(crate) mod border;
pub(crate) mod content_walk;
pub(crate) mod content_width;
pub(crate) mod drawing;
pub(crate) mod float;
pub(crate) mod float_break;
pub(crate) mod float_resolve;
pub(crate) mod floating_table;
pub(crate) mod hdr_ftr;
pub(crate) mod kashida;
pub(crate) mod linebreak;
pub(crate) mod linked;
pub(crate) mod loader;
pub(crate) mod markup_compat;
pub(crate) mod math;
pub(crate) mod note_area;
pub(crate) mod notes;
pub(crate) mod numbering;
pub(crate) mod page;
pub(crate) mod page_setup;
pub(crate) mod paragraph;
pub(crate) mod render;
pub(crate) mod running_head;
pub(crate) mod section;
pub(crate) mod select;
#[cfg(test)]
mod size_tests;
pub(crate) mod story;
pub(crate) use crate::engine::symbol_font;
pub(crate) mod table;
pub(crate) mod table_grid;
pub(crate) mod text_frame;
pub(crate) mod turned;
#[cfg(test)]
mod turned_tests;
pub(crate) mod vml;
pub(crate) mod word_faces;
