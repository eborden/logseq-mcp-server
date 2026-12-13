//! The graphs and the cases the harness reads: the JSON `scripts/lib/semantic-corpus.ts` writes. Made up (BR-0001).

use std::path::Path;

use logseq_mcp_server::edn::BlockUuid;
use logseq_mcp_server::semantic::chunker::{Block, Page};
use serde::Deserialize;

#[derive(Deserialize)]
struct BlockJson {
    uuid: String,
    content: String,
    children: Vec<BlockJson>,
}

#[derive(Deserialize)]
struct PageJson {
    uuid: String,
    name: String,
    journal: bool,
    blocks: Vec<BlockJson>,
}

#[derive(Deserialize)]
struct CorpusJson {
    /// Part of the JSON the script writes; the harness names a graph by its set, so nothing reads it.
    #[allow(dead_code)]
    name: String,
    pages: Vec<PageJson>,
}

/// A page of the graph with the id the index knows it by.
pub struct CorpusPage {
    pub uuid: String,
    pub page: Page,
}

pub struct Corpus {
    pub pages: Vec<CorpusPage>,
}

fn block(json: BlockJson) -> Result<Block, String> {
    let uuid = BlockUuid::parse(&json.uuid).map_err(|_| format!("bad block uuid {}", json.uuid))?;
    let children = json.children.into_iter().map(block).collect::<Result<Vec<_>, _>>()?;
    Ok(Block { uuid, content: json.content, children })
}

pub fn load_corpus(path: &Path) -> Result<Corpus, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let json: CorpusJson = serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))?;
    let mut pages = Vec::with_capacity(json.pages.len());
    for page in json.pages {
        let blocks = page.blocks.into_iter().map(block).collect::<Result<Vec<_>, _>>()?;
        pages.push(CorpusPage { uuid: page.uuid, page: Page { name: page.name, is_journal: page.journal, blocks } });
    }
    Ok(Corpus { pages })
}

impl Corpus {
    /// Every block with its content and page, in document order, pages in the order of the file.
    pub fn blocks(&self) -> Vec<(usize, &Block)> {
        let mut out = Vec::new();
        for (index, page) in self.pages.iter().enumerate() {
            let mut stack: Vec<&Block> = page.page.blocks.iter().rev().collect();
            while let Some(block) = stack.pop() {
                out.push((index, block));
                stack.extend(block.children.iter().rev());
            }
        }
        out
    }

    pub fn block_count(&self) -> usize {
        self.blocks().len()
    }
}

#[derive(Deserialize, Clone)]
pub struct Distractor {
    pub page: String,
    pub answer: String,
}

#[derive(Deserialize, Clone)]
pub struct Case {
    pub kind: String,
    pub query: String,
    pub page: String,
    pub answer: String,
    pub distractors: Vec<Distractor>,
}

#[derive(Deserialize)]
struct CaseFile {
    cases: Vec<Case>,
}

pub fn load_cases(path: &Path) -> Result<Vec<Case>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let file: CaseFile = serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))?;
    Ok(file.cases)
}
