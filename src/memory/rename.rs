//! `logseq_memory_rename` (ADR-0047 point 5): rename one memory's page. `renamePage` rewrites referring text on any
//! page, renames pages under and titles that hold the name, and merges onto a page that exists, so this is mostly
//! refusals, all made under the write lock before the write. In order: the old path holds a memory, its text included;
//! its first block does not hold its name, or LogSeq would add a `title::` line there; no page is at the new path; no
//! page is under the old one and no title holds its name; the graph's config names it neither as a favorite nor as the
//! page the app opens on; every block that refers to it is on a memory page a write may change and names it only as
//! LogSeq rewrites it (`relink.rs`); and no file the rename writes holds anything else.
//! Done only when a read shows it. A repeat finds no memory at the old path and writes nothing.
//!
//! What LogSeq does to the rest of the graph is in `docs/logseq-behaviour.md`, "renamePage".

use crate::client::LogseqClient;
use crate::errors::ToolError;
use crate::memory::create::not_a_memory_path;
use crate::memory::named::config_pages;
use crate::memory::outcome::{memory_or_why, sent, unseen};
use crate::memory::write::{self, Also, Holds, Kept, Target, WriteLock};
use crate::memory::{MemoryPath, Namespace};

const REPEAT: &str = "Repeating the call renames nothing more: once the old path holds no memory, it fails.";

const UNDER_ITSELF: &str = "new_path is under old_path, so the page would be left at both";

const UNMARKED_TEXT: &str = "the page's first block does not hold the agent-memory:: true line, though LogSeq still \
    lists the page as a memory, so it may have been released. Add the line, or rename the page in LogSeq";

const OWN_NAME_FIRST: &str = "the page's first block holds the page's name (in a link, a property value or plain text), \
    and LogSeq would add a title:: line to it. Take the name out of that block first";

const PAGE_AT_NEW: &str = "a page exists at new_path (one only a [[link]] made counts), and LogSeq would merge the two. \
    Choose another path";

const PAGES_UNDER: &str = "there are pages under old_path (memories or not, and a [[link]] alone makes one), and \
    LogSeq would rename them too. Move those first";

const TITLED: &str = "the title of another page holds this page's name in a [[link]] or a #tag, and LogSeq would rename \
    that page too";

const FAVORITE: &str = "the page is one of the graph's favorites, and renaming it would rewrite logseq/config.edn. \
    Remove it from the favorites in LogSeq first";

const HOME: &str = "the graph opens on this page (:default-home), and renaming it would rewrite logseq/config.edn";

const NAMED: &str = "a block on a page that is not a memory names it, and LogSeq would rewrite that block. Find them \
    with logseq_find_blocks links_to and the page name";

const FILE_TAKEN: &str = "a file of the graph already has the name LogSeq gives a page this rename writes and holds \
    another page or none, so the rename could replace it. Rename that file, or choose another path";

/// Rename the memory at `old` to `new`.
pub async fn rename(
    client: &LogseqClient,
    writes: &WriteLock,
    namespace: &Namespace,
    old: &MemoryPath,
    new: &MemoryPath,
) -> Result<(), ToolError> {
    let Some(source) = Target::of(old, namespace) else { return Err(not_a_memory_path(old).into()) };
    let Some(to) = Target::of(new, namespace) else { return Err(not_a_memory_path(new).into()) };
    if to.page().starts_with(&format!("{}/", source.page())) {
        return Err(kept(&source, UNDER_ITSELF));
    }
    let _held = writes.hold().await;
    let page = match memory_or_why(client, &source, Also::Nothing).await? {
        Ok(page) => page,
        Err(why) => {
            let there = match write::absent(client, &to).await? {
                Some(_) => "No page is at",
                None => "A page is at",
            };
            return Err(kept(&source, &format!("{why}. {there} new_path {} (page {})", to.path(), to.page())));
        }
    };
    if !write::says_it_is_a_memory(page.property_text()) {
        return Err(kept(&source, UNMARKED_TEXT));
    }
    // LogSeq adds `title::` when the lowercased block holds the name anywhere, a longer name included
    if page.property_text().is_some_and(|text| text.to_lowercase().contains(source.page())) {
        return Err(kept(&source, OWN_NAME_FIRST));
    }
    let Some(absent) = write::absent(client, &to).await? else { return Err(kept(&source, PAGE_AT_NEW)) };
    let unheld = match write::names_holding(client, &source).await? {
        Holds::Nothing(unheld) => unheld,
        Holds::PagesUnder => return Err(kept(&source, PAGES_UNDER)),
        Holds::Titled => return Err(kept(&source, TITLED)),
    };
    let (favorites, home) = config_pages(client).await?;
    if favorites.iter().any(|favorite| favorite.as_str() == source.page()) {
        return Err(kept(&source, FAVORITE));
    }
    if home.is_some_and(|home| home.as_str() == source.page()) {
        return Err(kept(&source, HOME));
    }
    let relinked = match write::relinked(client, namespace, &source, &unheld).await? {
        Ok(relinked) => relinked,
        Err(Kept::NotAMemory) => return Err(kept(&source, NAMED)),
        Err(Kept::Memory(path, why)) => return Err(kept(&source, &cannot_rewrite(path, why))),
        Err(Kept::Spelled(path)) => {
            let why = format!("a block of it names the page in a form LogSeq would not rewrite. Write the reference as [[{}]]", source.page());
            return Err(kept(&source, &cannot_rewrite(path, &why)));
        }
    };
    let Some(free) = write::free_files(client, &source, &absent, &relinked).await? else {
        return Err(kept(&source, FILE_TAKEN));
    };
    sent(&source, REPEAT, async {
        write::rename_page(client, &page, &absent, &free, &unheld, &relinked).await?;
        if write::renamed(client, &source, &to, page, &relinked).await? { Ok(()) } else { Err(unseen()) }
    })
    .await
}

/// Why a memory page that refers to the source keeps it from being renamed.
fn cannot_rewrite(path: Option<String>, why: &str) -> String {
    let which = path.map_or_else(|| "a memory page".to_owned(), |path| format!("the memory {path}"));
    format!("{which} refers to it and can't be rewritten: {why}")
}

/// A call refused before the rename was sent.
fn kept(source: &Target, why: &str) -> ToolError {
    ToolError::Failed(format!("{} (page {}) is not renamed: {why}. Nothing was changed.", source.path(), source.page()))
}
