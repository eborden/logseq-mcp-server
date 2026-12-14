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
//! - [`store`]: the index file, one SQLite database of chunk text, vectors and a manifest, with a writer handle for the
//!   reconciler and a read-only handle for tools (ADR-0040, #786).
//!
//! - [`boot`], [`reconcile`], [`queries`], [`wire`], [`outline`], [`hash`], [`status`] (#788): the background reconciler that keeps the
//!   index in step with the graph from every server boot and then every 15 minutes while it runs (#828), and the [`status::StatusCell`] it reports coverage in. With no `semantic`
//!   section none of it runs.
//!
//! - [`fusion`] (#790): reciprocal rank fusion, which puts the chunks that hold every word of a short query beside the vector ranking.
//!
//! - [`search`] (#789): the query side, which `logseq_find_blocks` reads the index through: it embeds a query, opens the index read-only and
//!   ranks, or says why it can't and the tool searches literally instead.
//!
//! Only the HTTP embedder makes a network call. The reconciler calls it to embed documents, and a search calls it to embed one query.

pub mod boot;
pub mod chunker;
pub mod config;
pub mod embedder;
pub mod fusion;
pub mod hash;
pub mod http_embedder;
pub mod outline;
pub mod queries;
pub mod reconcile;
pub mod search;
pub mod status;
pub mod store;
pub mod wire;
