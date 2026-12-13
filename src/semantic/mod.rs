//! Optional semantic search (plan #781): ranking blocks by meaning with an embedding model the user
//! runs themselves.
//!
//! This module holds the seam everything that needs vectors goes through, so tests and the fixture
//! never need a model:
//! - [`config`]: the opt-in `semantic` section of the config file, parsed once at startup into a
//!   typed [`config::SemanticConfig`]. No section means semantic search is off.
//! - [`embedder`]: the [`embedder::Embedder`] trait, its typed errors, and a deterministic
//!   [`embedder::FakeEmbedder`] for tests.
//! - [`chunker`]: the outline-aware chunker, a pure function from a page's block tree to the chunks
//!   worth embedding.
//! - [`http_embedder`]: the [`http_embedder::HttpEmbedder`] for an Ollama-compatible endpoint, plain HTTP on this machine only.
//!
//! - [`store`]: the index file, one SQLite database of chunk text, vectors and a manifest, with a writer handle for the
//!   reconciler and a read-only handle for tools (ADR-0040, #786).
//!
//! Only the HTTP embedder makes a network call, and nothing in the server calls it yet.

pub mod chunker;
pub mod config;
pub mod embedder;
pub mod http_embedder;
pub mod store;
