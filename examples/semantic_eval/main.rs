//! The harness behind `scripts/measure-semantic.ts` (#790): retrieval quality, costs and scan times of the semantic index, with the server's own
//! chunker, embedder, store and reconciler. A development tool: it is built by `cargo build --example semantic_eval`, never shipped.
//!
//! It reads only the synthetic graph and the committed fixture graph, as JSON that `scripts/lib/semantic-corpus.ts` writes, and talks to an embedding
//! endpoint on this machine (`ensure_local_http` refuses any other). It never contacts LogSeq or a personal graph: the graph it indexes is served by its own
//! mock. Results go to a file and progress to stderr; nothing is written to stdout.
//!
//! ```text
//! semantic_eval sweep  --set name=graph.json:cases.json ... --model M --endpoint URL [--query-prefix S] [--document-prefix S]
//!                      [--targets 400,800,1600] [--breadcrumbs on,off] [--cache-dir DIR] --out FILE      (--fake DIM for no endpoint)
//! semantic_eval system --corpus graph.json --cases cases.json --model M --endpoint URL [--query-prefix S] [--document-prefix S] --out FILE
//! semantic_eval scan   --sizes 10000,50000 --dimension 768 --out FILE
//! semantic_eval mock   --corpus graph.json --graph-dir DIR --port-file FILE          (internal: the child `system` starts)
//! ```

mod cache;
mod corpus;
mod mock;
mod scan;
mod score;
mod sweep;
mod system;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use logseq_mcp_server::semantic::config::SemanticConfig;
use logseq_mcp_server::semantic::embedder::FakeEmbedder;
use logseq_mcp_server::semantic::http_embedder::HttpEmbedder;

struct Args {
    values: HashMap<String, Vec<String>>,
}

impl Args {
    fn parse(argv: &[String]) -> Result<Args, String> {
        let mut values: HashMap<String, Vec<String>> = HashMap::new();
        let mut i = 0;
        while i < argv.len() {
            let name = argv[i].strip_prefix("--").ok_or_else(|| format!("unexpected argument {}", argv[i]))?;
            let value = argv.get(i + 1).ok_or_else(|| format!("--{name} needs a value"))?;
            values.entry(name.to_owned()).or_default().push(value.clone());
            i += 2;
        }
        Ok(Args { values })
    }

    fn one(&self, name: &str) -> Option<&str> {
        self.values.get(name).and_then(|v| v.last()).map(String::as_str)
    }

    fn need(&self, name: &str) -> Result<&str, String> {
        self.one(name).ok_or_else(|| format!("--{name} is required"))
    }

    fn many(&self, name: &str) -> &[String] {
        self.values.get(name).map_or(&[], Vec::as_slice)
    }
}

fn numbers(text: &str) -> Result<Vec<usize>, String> {
    text.split(',').map(|n| n.trim().parse::<usize>().map_err(|_| format!("not a number: {n}"))).collect()
}

fn semantic_config(args: &Args) -> Result<SemanticConfig, String> {
    Ok(SemanticConfig {
        endpoint: args.one("endpoint").unwrap_or("http://127.0.0.1:11434").to_owned(),
        model: args.need("model")?.to_owned(),
        dimension: None,
        query_prefix: args.one("query-prefix").unwrap_or("").to_owned(),
        document_prefix: args.one("document-prefix").unwrap_or("").to_owned(),
        batch_size: 32,
        request_timeout: Duration::from_secs(180),
        connect_timeout: Duration::from_secs(2),
    })
}

fn load_sets(args: &Args) -> Result<Vec<sweep::EvalSet>, String> {
    let mut sets = Vec::new();
    for spec in args.many("set") {
        let (name, files) = spec.split_once('=').ok_or("--set is name=graph.json:cases.json")?;
        let (graph, cases) = files.split_once(':').ok_or("--set is name=graph.json:cases.json")?;
        sets.push(sweep::EvalSet { name: name.to_owned(), corpus: corpus::load_corpus(Path::new(graph))?, cases: corpus::load_cases(Path::new(cases))? });
    }
    if sets.is_empty() {
        return Err("at least one --set is required".to_owned());
    }
    Ok(sets)
}

async fn sweep_command(args: &Args) -> Result<serde_json::Value, String> {
    let sets = load_sets(args)?;
    let matrix = sweep::Matrix {
        targets: numbers(args.one("targets").unwrap_or("800"))?,
        breadcrumbs: args.one("breadcrumbs").unwrap_or("on").split(',').map(|v| v.trim() == "on").collect(),
    };
    let cache_dir = args.one("cache-dir").map(PathBuf::from);
    if let Some(dimension) = args.one("fake") {
        let dimension = NonZeroUsize::new(dimension.parse::<usize>().map_err(|_| "--fake is a dimension")?).ok_or("--fake is a dimension")?;
        let fake = FakeEmbedder::new(dimension).with_prefixes(args.one("query-prefix").unwrap_or(""), args.one("document-prefix").unwrap_or(""));
        let embedder = cache::CachedEmbedder::new(fake, cache_dir.as_deref());
        return sweep::run_model(&embedder, &sets, &matrix).await;
    }
    let config = semantic_config(args)?;
    let embedder = HttpEmbedder::connect(&config).await.map_err(|e| e.to_string())?;
    let embedder = cache::CachedEmbedder::new(embedder, cache_dir.as_deref());
    let mut result = sweep::run_model(&embedder, &sets, &matrix).await?;
    let stats = embedder.stats();
    result["embedding"] = serde_json::json!({ "textsEmbedded": stats.misses, "textsFromCache": stats.hits, "secondsInEmbedder": (stats.embed_time.as_secs_f64() * 10.0).round() / 10.0 });
    Ok(result)
}

async fn run(command: &str, args: &Args) -> Result<Option<serde_json::Value>, String> {
    match command {
        "sweep" => sweep_command(args).await.map(Some),
        "system" => {
            let backend = match args.one("fake") {
                Some(dimension) => system::Backend::Fake(NonZeroUsize::new(dimension.parse::<usize>().map_err(|_| "--fake is a dimension")?).ok_or("--fake is a dimension")?),
                None => system::Backend::Http(semantic_config(args)?),
            };
            let queries = corpus::load_cases(Path::new(args.need("cases")?))?;
            system::run(Path::new(args.need("corpus")?), backend, &queries).await.map(Some)
        }
        "scan" => {
            let sizes = numbers(args.need("sizes")?)?;
            let dimension = args.one("dimension").unwrap_or("768").parse::<usize>().map_err(|_| "--dimension is a number")?;
            scan::run(&sizes, dimension).map(Some)
        }
        "mock" => {
            let corpus = corpus::load_corpus(Path::new(args.need("corpus")?))?;
            mock::serve(corpus, Path::new(args.need("graph-dir")?), Path::new(args.need("port-file")?)).await?;
            Ok(None)
        }
        other => Err(format!("unknown command {other}: sweep, system, scan or mock")),
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = argv.split_first() else {
        eprintln!("usage: semantic_eval sweep|system|scan ... (see the file header)");
        std::process::exit(2);
    };
    let outcome = Args::parse(rest).and_then(|args| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        let result = runtime.block_on(run(command, &args))?;
        if let Some(value) = result {
            let out = args.need("out")?;
            std::fs::write(out, serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    if let Err(message) = outcome {
        eprintln!("semantic_eval: {message}");
        std::process::exit(1);
    }
}
