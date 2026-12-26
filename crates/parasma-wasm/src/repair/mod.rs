//! What is changed in a package before the parsers read it.
//!
//! The parsers take what ordinary programs write, with values that are missing or
//! wrong too: what the schema requires and the file does not have costs at most the
//! one element that says nothing without it. Two things are beyond them:
//!
//!  - tables of a document that nest deeper than the stack goes, which are cut
//!    ([`wml_nesting`]);
//!  - a package of the Strict conformance class, whose namespaces and relationship
//!    types they do not know. It is translated ([`strict`]).

mod wml_nesting;
pub(crate) use wml_nesting::checked_docx;

pub(crate) mod strict;

#[cfg(test)]
mod tests;
