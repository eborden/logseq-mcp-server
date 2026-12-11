//! The link checker's LogSeq traffic against a mock LogSeq on a local port: how many calls it makes
//! and with which inputs. The call counts in `docs/performance.md` ("Current Implementation
//! Status": `check_links` is 0-1 calls); the parity harness (`parity.rs`) checks the same
//! calls and the result bytes against the recorded results. Every page here is made up (BR-0001).
//!
//! The second half is the calls of a path (ADR-0039, points 9, 14 and 17): an inline call is 0-1, a call whose paths
//! are all lexically under the temp or a configured directory is 0-1, and any other path call is 0-2, because it
//! asks LogSeq for the graph directory once (`logseq.App.getCurrentGraph`). The files are written by the test under
//! the temp directory, or under the crate's target directory for a path outside it, and hold made-up text.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{MockLogseq, args_of, client, methods, mock_logseq};
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::tools::check_links::{FileTextReader, check_links, call};
use serde_json::{Value, json};

fn page(id: i64, name: &str, original: &str, file: bool) -> Value {
    let mut page = json!({"id": id, "name": name, "original-name": original});
    if file {
        page["file"] = json!({"id": id + 5000});
    }
    page
}

#[tokio::test]
async fn a_text_with_no_terms_makes_no_call() {
    let logseq = mock_logseq(vec![]).await;
    let result = check_links(&client(&logseq), "plain text", "plain text").await.unwrap();
    assert!(methods(&logseq).is_empty());
    assert_eq!(result["ok"], true);
    assert_eq!(result["refs"], json!({"ok": true, "resolved": [], "unresolved": [], "ambiguous": []}));
    assert_eq!(result["totals"], json!({"refsBefore": 0, "refsAfter": 0, "terms": 0}));
}

#[tokio::test]
async fn totals_count_closed_refs_and_not_openers() {
    // #658: two unclosed openers are no refs
    let logseq = mock_logseq(vec![]).await;
    let result = check_links(&client(&logseq), "[[a [[b", "[[a [[b").await.unwrap();
    assert_eq!(result["totals"], json!({"refsBefore": 0, "refsAfter": 0, "terms": 0}));
    assert_eq!(result["brackets"]["opens"], 2);
}

#[tokio::test]
async fn however_many_terms_there_are_one_query_binds_them_as_one_sorted_collection() {
    let logseq = mock_logseq(vec![json!([
        [page(1, "alice", "Alice", true), "name", "alice"],
        [page(2, "bob", "Bob", true), "name", "bob"],
        [page(3, "robert", "Robert", true), "alias", "rob"],
    ])])
    .await;
    let after = "[[Bob]] met [[alice]] and [[Rob]] and [[ Alice ]] and [[bob]]";
    let result = check_links(&client(&logseq), &after.replace("[[", "").replace("]]", ""), after).await.unwrap();

    assert_eq!(methods(&logseq), ["logseq.DB.datascriptQuery"]);
    // the terms sort by code unit as written; the names bound are trimmed, lowercased and distinct
    assert_eq!(args_of(&logseq, 0)[1], json!("[\"alice\",\"bob\",\"rob\"]"));
    assert!(args_of(&logseq, 0)[0].as_str().unwrap().contains(":in $ [?n ...] :where"));
    assert_eq!(result["refs"]["resolved"].as_array().unwrap().len(), 5);
    assert_eq!(result["refs"]["resolved"][0], json!({"term": " Alice ", "page": "Alice", "matchedBy": "name"}));
    assert_eq!(result["refs"]["resolved"][2], json!({"term": "Rob", "page": "Robert", "matchedBy": "alias"}));
    assert_eq!(result["totals"], json!({"refsBefore": 0, "refsAfter": 5, "terms": 5}));
}

#[tokio::test]
async fn a_name_with_no_page_is_unresolved_and_a_file_less_page_is_a_page() {
    let logseq = mock_logseq(vec![json!([[page(1, "stub", "Stub", false), "name", "stub"]])]).await;
    let result = check_links(&client(&logseq), "stub ghost", "[[stub]] [[ghost]]").await.unwrap();
    assert_eq!(result["refs"]["resolved"], json!([{"term": "stub", "page": "Stub", "matchedBy": "name"}]));
    assert_eq!(result["refs"]["unresolved"], json!(["ghost"]));
    assert_eq!(result["refs"]["ok"], false);
    assert_eq!(result["ok"], false);
}

#[tokio::test]
async fn an_alias_several_pages_declare_is_ambiguous_and_only_a_new_copy_fails() {
    let rows = json!([
        [page(1, "alice", "Alice", true), "alias", "al"],
        [page(2, "alice notes", "Alice Notes", true), "alias", "al"],
    ]);
    // new: the pass added the ref
    let logseq = mock_logseq(vec![rows.clone()]).await;
    let added = check_links(&client(&logseq), "al", "[[al]]").await.unwrap();
    assert_eq!(added["refs"]["ambiguous"], json!([{"term": "al", "candidates": ["Alice", "Alice Notes"], "totalCandidates": 2, "preexisting": false}]));
    assert_eq!(added["refs"]["ok"], false);

    // preexisting: `before` already linked it and no copy was added
    let logseq = mock_logseq(vec![rows]).await;
    let kept = check_links(&client(&logseq), "[[al]]", "[[al]]").await.unwrap();
    assert_eq!(kept["refs"]["ambiguous"][0]["preexisting"], true);
    assert_eq!(kept["refs"]["ok"], true);
    assert_eq!(kept["ok"], true);
}

#[tokio::test]
async fn a_cut_candidate_list_adds_a_warning() {
    let rows: Vec<Value> = (0..12).map(|i| json!([page(100 + i, &format!("p{i:02}"), &format!("P{i:02}"), true), "alias", "al"])).collect();
    let logseq = mock_logseq(vec![Value::Array(rows)]).await;
    let result = check_links(&client(&logseq), "al", "[[al]]").await.unwrap();
    assert_eq!(result["refs"]["ambiguous"][0]["totalCandidates"], 12);
    assert_eq!(result["refs"]["ambiguous"][0]["candidates"].as_array().unwrap().len(), 10);
    assert_eq!(result["warnings"][0]["code"], "candidates_truncated");
    assert_eq!(
        result["warnings"][0]["message"],
        "[[al]] is an alias of 12 pages. Showing 10, the most this lists; the rest can't be fetched in one call."
    );
    assert_eq!(result["hasMore"], false);
}

#[tokio::test]
async fn a_null_answer_is_not_checked_and_never_reported_as_missing_pages() {
    let logseq = mock_logseq(vec![Value::Null]).await;
    let result = check_links(&client(&logseq), "alice bob", "[[alice]] [[bob]]").await.unwrap();
    assert_eq!(result["refs"], json!({"ok": false, "resolved": [], "unresolved": [], "ambiguous": []}));
    assert_eq!(result["warnings"][0]["code"], "refs_unchecked");
    assert_eq!(result["ok"], false);
}

#[tokio::test]
async fn more_than_five_hundred_distinct_terms_are_refused_before_any_call() {
    let logseq = mock_logseq(vec![]).await;
    let after: String = (0..501).map(|i| format!("[[page {i}]]")).collect();
    let error = check_links(&client(&logseq), "", &after).await.unwrap_err();
    assert!(matches!(error, ToolError::InvalidParameter(_)));
    assert_eq!(error.to_string(), "Invalid parameter 'after': 501 distinct [[terms]]\n\nExpected: at most 500 distinct [[terms]]. Check the text in parts");
    assert!(methods(&logseq).is_empty());
    // 500 distinct names pass the cap, however many spellings
    let at_cap: String = (0..500).map(|i| format!("[[page {i}]]")).collect::<String>() + "[[PAGE 0]]";
    let logseq = mock_logseq(vec![json!([])]).await;
    assert!(check_links(&client(&logseq), "", &at_cap).await.is_ok());
    assert_eq!(methods(&logseq).len(), 1);
}

// ---------------------------------------------------------------- paths (ADR-0039)

const GRAPH: &str = "logseq.App.getCurrentGraph";
const QUERY: &str = "logseq.DB.datascriptQuery";

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A scratch directory, removed with it. `under_temp` puts it in the platform temp directory, where a path is
/// lexically allowed, else under the crate's target directory, which is outside it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(under_temp: bool) -> Scratch {
        let base = if under_temp { std::env::temp_dir() } else { PathBuf::from(env!("CARGO_TARGET_TMPDIR")) };
        let dir = base.join(format!("lsmcp-check-links-paths-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        fs::create_dir_all(&dir).unwrap();
        // the premise of a test that says "outside": the target directory is not under the temp directory
        assert_eq!(dir.starts_with(std::env::temp_dir()), under_temp, "{} against {}", dir.display(), std::env::temp_dir().display());
        Scratch(dir)
    }

    /// A file of `text` named `name` in this directory, and its path as a string.
    fn file(&self, name: &str, text: &str) -> String {
        self.bytes(name, text.as_bytes())
    }

    fn bytes(&self, name: &str, bytes: &[u8]) -> String {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path.display().to_string()
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }

    fn graph(&self) -> Value {
        json!({"name": "made up", "path": self.0.display().to_string(), "url": "logseq_local_/made/up"})
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A reader with its own four permits, so tests that run side by side do not take each other's.
fn reader() -> FileTextReader {
    FileTextReader::new(Vec::new(), Duration::from_secs(5)).with_permits(4)
}

fn arguments(value: Value) -> Option<rmcp::model::JsonObject> {
    value.as_object().cloned()
}

/// The result text of a call, or its error text.
async fn run(logseq: &MockLogseq, files: &FileTextReader, args: Value) -> Result<Value, String> {
    match call(&client(logseq), files, true, arguments(args)).await {
        Ok(result) => Ok(serde_json::from_str(serde_json::to_value(&result).unwrap()["content"][0]["text"].as_str().unwrap()).unwrap()),
        Err(error) => Err(error.to_string()),
    }
}

const NOT_ALLOWED: &str = "(not a file the tool may read)";

#[tokio::test]
async fn paths_under_the_temp_directory_make_no_graph_call_however_many_there_are() {
    let dir = Scratch::new(true);
    let (before, after) = (dir.file("before.md", "Alice met Bob"), dir.file("after.md", "Alice met Bob"));
    // no terms: no call at all, as inline
    let logseq = mock_logseq(vec![]).await;
    let result = run(&logseq, &reader(), json!({"before_path": before, "after_path": after})).await.unwrap();
    assert_eq!(result["ok"], true);
    assert!(methods(&logseq).is_empty());
    // with terms: the one query, as inline, and no graph call
    let (before, after) = (dir.file("b2.md", "Alice met Bob"), dir.file("a2.md", "[[Alice]] met Bob"));
    let logseq = mock_logseq(vec![json!([[page(1, "alice", "Alice", true), "name", "alice"]])]).await;
    let result = run(&logseq, &reader(), json!({"before_path": before, "after_path": after})).await.unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(methods(&logseq), [QUERY]);
}

#[tokio::test]
async fn a_configured_directory_is_lexically_allowed_like_the_temp_directory() {
    let dir = Scratch::new(false);
    let files = FileTextReader::new(vec![dir.0.clone()], Duration::from_secs(5)).with_permits(4);
    let (before, after) = (dir.file("before.txt", "plain"), dir.file("after.org", "plain"));
    let logseq = mock_logseq(vec![]).await;
    let result = run(&logseq, &files, json!({"before_path": before, "after_path": after})).await.unwrap();
    assert_eq!(result["ok"], true);
    assert!(methods(&logseq).is_empty(), "a path under a configured directory asks LogSeq for nothing");
}

#[tokio::test]
async fn two_paths_outside_ask_for_the_graph_directory_once_before_anything_else() {
    let graph = Scratch::new(false);
    let (before, after) = (graph.file("before.md", "Alice met Bob"), graph.file("after.md", "[[Alice]] met Bob"));
    let logseq = mock_logseq(vec![graph.graph(), json!([[page(1, "alice", "Alice", true), "name", "alice"]])]).await;
    let result = run(&logseq, &reader(), json!({"before_path": before, "after_path": after})).await.unwrap();
    assert_eq!(result["ok"], true);
    // the ceiling: 0-2 for a path call. The graph call is one, and comes before the query
    assert_eq!(methods(&logseq), [GRAPH, QUERY]);
    assert_eq!(args_of(&logseq, 0), Vec::<Value>::new());
    // no terms: the graph call alone
    let (before, after) = (graph.file("b2.md", "plain"), graph.file("a2.md", "plain"));
    let logseq = mock_logseq(vec![graph.graph()]).await;
    assert_eq!(run(&logseq, &reader(), json!({"before_path": before, "after_path": after})).await.unwrap()["ok"], true);
    assert_eq!(methods(&logseq), [GRAPH]);
}

#[tokio::test]
async fn one_path_under_temp_and_one_outside_make_one_graph_call_and_its_answer_serves_the_one_that_needed_it() {
    let temp = Scratch::new(true);
    let graph = Scratch::new(false);
    let (before, after) = (temp.file("before.md", "plain"), graph.file("after.md", "plain"));
    let logseq = mock_logseq(vec![graph.graph()]).await;
    let result = run(&logseq, &reader(), json!({"before_path": before, "after_path": after})).await.unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(methods(&logseq), [GRAPH]);
    // the graph directory applies only to the path that needed it: a temp path is judged against the temp directory
    let logseq = mock_logseq(vec![temp.graph()]).await;
    let result = run(&logseq, &reader(), json!({"before_path": graph.path("before.md"), "after_path": temp.path("before.md")})).await;
    assert!(result.unwrap_err().contains(NOT_ALLOWED), "the outside path is not in the graph directory the answer names");
    assert_eq!(methods(&logseq), [GRAPH]);
}

#[tokio::test]
async fn an_inline_text_beside_a_path_is_one_of_each_kind_and_costs_what_the_path_costs() {
    let temp = Scratch::new(true);
    let before = temp.file("before.md", "Alice met Bob");
    let logseq = mock_logseq(vec![json!([[page(1, "alice", "Alice", true), "name", "alice"]])]).await;
    let result = run(&logseq, &reader(), json!({"before_path": before, "after": "[[Alice]] met Bob"})).await.unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(methods(&logseq), [QUERY]);
    let after = temp.file("after.md", "[[Alice]] met Bob");
    let logseq = mock_logseq(vec![json!([[page(1, "alice", "Alice", true), "name", "alice"]])]).await;
    assert_eq!(run(&logseq, &reader(), json!({"before": "Alice met Bob", "after_path": after})).await.unwrap()["ok"], true);
    assert_eq!(methods(&logseq), [QUERY]);
}

#[tokio::test]
async fn the_graph_call_is_made_for_an_outside_path_that_does_not_exist_as_for_one_that_does() {
    let graph = Scratch::new(false);
    let elsewhere = Scratch::new(false);
    let existing = elsewhere.file("note.md", "plain");
    for path in [existing, graph.path("no-such-file.md"), "/no/such/dir/note.md".to_owned()] {
        let logseq = mock_logseq(vec![graph.graph()]).await;
        let error = run(&logseq, &reader(), json!({"before_path": path, "after": ""})).await.unwrap_err();
        assert!(error.contains(NOT_ALLOWED), "{error}");
        // the answer is the same whether the path exists, and so is what was asked of LogSeq
        assert_eq!(methods(&logseq), [GRAPH], "{path}");
    }
}

#[tokio::test]
async fn an_unanswered_graph_call_is_the_same_error_for_every_outside_path() {
    let outside = Scratch::new(false);
    let paths = [outside.file("note.md", "plain"), outside.path("missing.md"), "/no/such/dir/note.md".to_owned()];
    let mut errors = Vec::new();
    for path in paths {
        // nothing answers: the call is made and fails, so LogSeq is not running as far as the tool can tell
        let logseq = mock_logseq(vec![]).await;
        // the mock's own port is the one thing that differs
        errors.push(run(&logseq, &reader(), json!({"before_path": path, "after": ""})).await.unwrap_err().replace(&logseq.api_url, "LOGSEQ"));
    }
    assert!(!errors[0].contains(NOT_ALLOWED), "{}", errors[0]);
    assert!(errors[0].contains("LogSeq"), "{}", errors[0]);
    assert_eq!(errors[0], errors[1]);
    assert_eq!(errors[0], errors[2]);
}

#[tokio::test]
async fn a_graph_with_no_path_or_an_unusable_one_adds_nothing_and_is_no_error_in_itself() {
    let outside = Scratch::new(false);
    let note = outside.file("note.md", "plain");
    for graph in [json!({"name": "made up"}), json!({"name": "made up", "path": "relative/dir"}), json!({"path": 5})] {
        let logseq = mock_logseq(vec![graph]).await;
        let error = run(&logseq, &reader(), json!({"before_path": note, "after": ""})).await.unwrap_err();
        // the path is then outside every allowed directory: a refusal, not an error about the graph
        assert!(error.starts_with("Invalid parameter 'before_path'") && error.contains(NOT_ALLOWED), "{error}");
        assert!(error.contains("the current graph's directory"), "{error}");
    }
}

#[tokio::test]
async fn no_graph_open_is_an_error_and_never_a_refusal() {
    let outside = Scratch::new(false);
    let logseq = mock_logseq(vec![Value::Null]).await;
    let error = run(&logseq, &reader(), json!({"before_path": outside.file("note.md", "plain"), "after": ""})).await.unwrap_err();
    assert!(error.starts_with("Failed to retrieve graph information. A path that is not under the temp or a configured directory"), "{error}");
    assert!(error.contains("so LogSeq must have a graph open"), "{error}");
    assert!(!error.contains(NOT_ALLOWED), "{error}");
}

#[tokio::test]
async fn busy_is_the_same_answer_for_every_path_and_costs_no_logseq_call() {
    let temp = Scratch::new(true);
    let outside = Scratch::new(false);
    let files = reader().with_permits(1);
    let _held = files.try_permit().unwrap();
    let mut answers = Vec::new();
    for path in [temp.file("a.md", "x"), outside.file("b.md", "x"), outside.path("missing.md"), "/no/such/dir/c.md".to_owned()] {
        let logseq = mock_logseq(vec![]).await;
        answers.push(run(&logseq, &files, json!({"before_path": path, "after": ""})).await.unwrap_err());
        assert!(methods(&logseq).is_empty(), "step 2, the permit, comes before the graph call of step 3");
    }
    assert!(answers[0].starts_with("File reads are busy"), "{}", answers[0]);
    assert!(answers.iter().all(|answer| answer == &answers[0]), "{answers:?}");
    // an inline call is unaffected
    let logseq = mock_logseq(vec![]).await;
    assert_eq!(run(&logseq, &files, json!({"before": "x", "after": "x"})).await.unwrap()["ok"], true);
}

#[tokio::test]
async fn both_or_neither_of_a_pair_is_refused_before_a_file_is_read_or_logseq_is_called() {
    let outside = Scratch::new(false);
    let note = outside.file("note.md", "plain");
    let cases = [
        (json!({"after": "x"}), "'before': none given"),
        (json!({"before": "x"}), "'after': none given"),
        (json!({"before": null, "before_path": null, "after": "x"}), "'before': none given"),
        (json!({"before": "x", "before_path": note, "after": "x"}), "'before': before and before_path"),
        (json!({"before": "x", "after": "x", "after_path": note}), "'after': after and after_path"),
        (json!({"before_path": note, "after": "x", "after_path": note}), "'after': after and after_path"),
    ];
    for (args, expected) in cases {
        let logseq = mock_logseq(vec![]).await;
        let error = run(&logseq, &reader().with_permits(0), args.clone()).await.unwrap_err();
        assert!(error.starts_with(&format!("Invalid parameter {expected}")), "{args}: {error}");
        assert!(error.contains("Expected: exactly one of"), "{error}");
        // not even the permit was asked for: a reader with none left still answers with the pair's error
        assert!(methods(&logseq).is_empty());
    }
}

#[tokio::test]
async fn a_path_that_is_not_absolute_is_refused_before_the_permit_and_any_call() {
    let logseq = mock_logseq(vec![]).await;
    let files = reader().with_permits(0);
    for path in ["notes/a.md", "~/a.md", "", "a\0b.md"] {
        let error = run(&logseq, &files, json!({"before_path": path, "after": ""})).await.unwrap_err();
        assert!(error.starts_with("Invalid parameter 'before_path'"), "{error}");
        assert!(error.contains("not an absolute path"), "{error}");
    }
    assert!(methods(&logseq).is_empty());
}

#[tokio::test]
async fn a_verdict_from_files_is_the_verdict_of_the_same_text_inline() {
    let dir = Scratch::new(true);
    let texts = [
        ("crlf", "- Alice met Bob\r\n- about Atlas\r\n", "- [[Alice]] met Bob\r\n- about Atlas\r\n"),
        ("no trailing newline", "Alice met Bob", "[[Alice]] met Bob"),
        ("trailing newlines kept", "Alice met Bob\n\n", "[[Alice]] met Bob\n\n"),
        ("an empty file", "", ""),
        ("multi-byte", "\u{c9}lodie \u{1F680}\u{1F680} \u{4f60}\u{597d} Bob", "[[\u{c9}lodie]] \u{1F680}\u{1F680} \u{4f60}\u{597d} Bob"),
        ("prose that changed", "Alice met Bob", "Alice met [[Bob]] tomorrow"),
        ("an unclosed link", "Alice met Bob", "[[Alice]] met [[Bob"),
    ];
    let answer = json!([[page(1, "alice", "Alice", true), "name", "alice"], [page(2, "bob", "Bob", true), "name", "bob"]]);
    for (name, before, after) in texts {
        let by_file = {
            let (b, a) = (dir.file("b.md", before), dir.file("a.md", after));
            let logseq = mock_logseq(vec![answer.clone()]).await;
            let result = run(&logseq, &reader(), json!({"before_path": b, "after_path": a})).await.unwrap();
            (result, methods(&logseq))
        };
        let inline = {
            let logseq = mock_logseq(vec![answer.clone()]).await;
            let result = run(&logseq, &reader(), json!({"before": before, "after": after})).await.unwrap();
            (result, methods(&logseq))
        };
        assert_eq!(by_file, inline, "{name}");
    }
}

#[tokio::test]
async fn a_text_of_the_cap_is_read_and_one_code_point_over_is_too_large() {
    let dir = Scratch::new(true);
    let at_cap = "\u{1F600}".repeat(50_000);
    let logseq = mock_logseq(vec![]).await;
    let ok = run(&logseq, &reader(), json!({"before_path": dir.file("cap.md", &at_cap), "after": at_cap})).await.unwrap();
    assert_eq!(ok["ok"], true);
    let over = "\u{1F600}".repeat(50_001);
    let error = run(&logseq, &reader(), json!({"before_path": dir.file("over.md", &over), "after": ""})).await.unwrap_err();
    assert!(error.contains("too large, more than 50000 characters"), "{error}");
    assert!(!error.contains('\u{1F600}'), "a refusal never carries the file's text");
    assert!(methods(&logseq).is_empty());
}

#[tokio::test]
async fn a_refusal_carries_no_file_contents() {
    let dir = Scratch::new(true);
    let marker = "MADE-UP-MARKER-9f3a";
    let invalid = {
        let mut bytes = marker.as_bytes().to_vec();
        bytes.extend([0xff, 0xfe]);
        bytes
    };
    let cases = [
        (dir.file("data.json", marker), "not a file the tool may read"),
        (dir.file(".hidden.md", marker), "not a file the tool may read"),
        (dir.bytes("bad.md", &invalid), "not valid UTF-8"),
        (dir.file("too-big.md", &format!("{marker}{}", "x".repeat(200_001))), "too large"),
    ];
    for (path, reason) in cases {
        let logseq = mock_logseq(vec![]).await;
        let error = run(&logseq, &reader(), json!({"after_path": path, "before": ""})).await.unwrap_err();
        assert!(error.starts_with("Invalid parameter 'after_path'"), "{error}");
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains(marker), "{error}");
        assert!(methods(&logseq).is_empty());
    }
}

#[tokio::test]
async fn a_symlink_out_of_the_temp_directory_is_refused_and_does_not_say_where_it_pointed() {
    let temp = Scratch::new(true);
    let outside = Scratch::new(false);
    let target = outside.file("target-note.md", "MADE-UP-MARKER-77c1");
    let link = temp.0.join("link.md");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    // the link is lexically under the temp directory, so no graph call: the target is not under it
    let logseq = mock_logseq(vec![]).await;
    let error = run(&logseq, &reader(), json!({"before_path": link.display().to_string(), "after": ""})).await.unwrap_err();
    assert!(error.contains(NOT_ALLOWED), "{error}");
    assert!(!error.contains("target-note") && !error.contains("MADE-UP-MARKER"), "{error}");
    assert!(methods(&logseq).is_empty());
    let _ = Path::new(&target);
}
