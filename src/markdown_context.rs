//! Markdown for the context tools (#43), built on
//! the shared pieces in `crate::markdown`: `explore_context` here, and
//! the concept network (`render_network`, #313). Same conventions: `[[Page]]` links, `- ` bullets,
//! `((uuid))` refs untouched. Warnings, `hasMore`, tips and the status line are not rendered here; the tool
//! adds them with `with_footer`.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::block_tree::build_block_trees_ordered;
use crate::entity::id_of;
use crate::js;
use crate::markdown::{Body, NO_BLOCKS_LINE, OutlineOptions, has_warning, page_link, page_title, property_lines, render_outline, resolved_from_line};
use crate::meta::PAGE_BLOCKS_UNAVAILABLE;

/// What [`render_topic_context`] takes (`ContextRenderOptions`).
#[derive(Debug, Clone, Copy)]
pub struct ContextRenderOptions {
    /// Block snippets and uuids instead of bodies
    pub compact: bool,
    /// Heading level of the title (default 1); sections go one level below it
    pub heading_level: usize,
}

impl Default for ContextRenderOptions {
    fn default() -> Self {
        ContextRenderOptions { compact: false, heading_level: 1 }
    }
}

fn heading(level: usize, text: &str) -> String {
    format!("{} {text}", "#".repeat(level.min(6)))
}

/// `count`: `shown`, or `shown of total` when the tool cut the list and knows the real count.
fn count(shown: usize, total: Option<u64>) -> String {
    match total {
        Some(total) if total > shown as u64 => format!("{shown} of {total}"),
        _ => shown.to_string(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    !matches!(value, None | Some(Value::Null) | Some(Value::Bool(false)))
}

/// The number a `totals` entry holds.
fn total_of(context: &Value, key: &str) -> Option<u64> {
    context.get("totals")?.get(key)?.as_u64()
}

fn array<'a>(context: &'a Value, key: &str) -> &'a [Value] {
    context.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// The topic's blocks as a tree. `directBlocks` are flat Datalog pulls, in query order;
/// the `:block/parent` and `:block/left` links give back the page's order and nesting. A block whose
/// parent was cut by `max_blocks` is shown as a top-level one, and a pull with neither link is too, so
/// nothing is dropped. The trees of the pages of an alias group follow the main page's, in the order
/// each page's first top-level block came (`build_block_trees_ordered`).
fn block_tree(blocks: &[Value], page_id: i64) -> Vec<Value> {
    let with_page: Vec<Map<String, Value>> = blocks
        .iter()
        .map(|block| {
            let mut block = block.as_object().cloned().unwrap_or_default();
            if !truthy(block.get("page")) && !truthy(block.get("parent")) {
                block.insert("page".to_owned(), json!({"id": page_id}));
            }
            block
        })
        .collect();
    build_block_trees_ordered(with_page, &[page_id]).into_iter().flat_map(|(_, trees)| trees).collect()
}

/// A block as the outline lists it by itself: its own children are not part of it.
fn alone(block: &Value) -> Value {
    let mut map = block.as_object().cloned().unwrap_or_default();
    map.insert("children".to_owned(), Value::Array(Vec::new()));
    Value::Object(map)
}

/// Reference blocks grouped by the page they sit on, in first-seen order.
fn group_by_source(references: &[Value]) -> Vec<(Value, Vec<Value>)> {
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for reference in references {
        let page = reference.get("sourcePage").filter(|page| page.is_object()).cloned().unwrap_or_else(|| json!({}));
        // the page's id as text, else its title
        let key = id_of(Some(&page)).map_or_else(|| page_title(&page, None), |id| id.to_string());
        let at = *index.entry(key).or_insert_with(|| {
            groups.push((page.clone(), Vec::new()));
            groups.len() - 1
        });
        groups[at].1.push(reference.get("block").cloned().unwrap_or(Value::Null));
    }
    groups
}

/// A topic's context: title, page properties, its blocks, related pages, and
/// the blocks that reference it grouped by source page.
pub fn render_topic_context(context: &Value, options: ContextRenderOptions) -> Body {
    let ContextRenderOptions { compact, heading_level } = options;
    let main = context.get("mainPage").filter(|page| page.is_object()).cloned().unwrap_or_else(|| json!({}));
    let topic = context.get("page").and_then(Value::as_str);
    let mut lines: Vec<String> = vec![heading(heading_level, &page_title(&main, topic)), String::new()];

    if let Some(note) = resolved_from_line(context.get("resolvedFrom")) {
        lines.push(note);
        lines.push(String::new());
    }
    let head = lines.clone();
    if let Some(temporal) = context.get("temporalContext") {
        if temporal.get("isJournal") == Some(&Value::Bool(true)) {
            if let Some(date) = temporal.get("date").and_then(crate::wire::whole_number) {
                lines.push(format!("Journal: {date}"));
                lines.push(String::new());
            }
        }
    }
    let blocks = array(context, "directBlocks");
    let page_id = id_of(Some(&main)).unwrap_or(0);
    let tree = if blocks.is_empty() { Vec::new() } else { block_tree(blocks, page_id) };
    // The page's own trees come first, then those of the other pages of its alias group
    let (own, aliased): (Vec<Value>, Vec<Value>) = tree.into_iter().partition(|block| id_of(block.get("page")) == Some(page_id));
    // The pre-block's own text when it was fetched, so keys and values are shown as stored. Only the page's own: an
    // alias page's pre-block is not this page's properties, and stays among the blocks (#804)
    let props = property_lines(main.get("properties"), Some(&own));
    if !props.lines.is_empty() {
        lines.extend(props.lines.iter().cloned());
        lines.push(String::new());
    }

    let section = heading_level + 1;

    // Blocks. None sent here is not none there: an earlier page of a cursor read or `max_blocks` may account for them,
    // and LogSeq may not have answered (BR-0011). The page has none only when the read was answered and counted none
    if blocks.is_empty() {
        if total_of(context, "blocks") == Some(0) && !has_warning(context, PAGE_BLOCKS_UNAVAILABLE) {
            lines.push(NO_BLOCKS_LINE.to_owned());
            lines.push(String::new());
        }
    } else {
        // Properties are rendered above, so the block that holds them is not repeated
        let outline = render_outline(&own, OutlineOptions { compact, skip_pre_blocks: props.from_pre_block, ..Default::default() });
        lines.push(heading(section, &format!("Blocks ({})", count(blocks.len(), total_of(context, "blocks")))));
        lines.push(String::new());
        lines.extend(outline.lines);
        lines.extend(render_outline(&aliased, OutlineOptions { compact, ..Default::default() }).lines);
        lines.push(String::new());
    }

    // Related pages
    let related = array(context, "relatedPages");
    if !related.is_empty() {
        let links: Vec<String> = related
            .iter()
            .map(|entry| {
                let link = page_link(entry.get("page").unwrap_or(&Value::Null));
                match entry.get("relationshipType").and_then(Value::as_str) {
                    // the server sets `relationshipType` on every entry
                    Some("inbound") | None => link,
                    Some(other) => format!("{link} ({other})"),
                }
            })
            .collect();
        lines.push(heading(section, &format!("Related pages ({})", count(links.len(), total_of(context, "relatedPages")))));
        lines.push(String::new());
        lines.push(links.join(", "));
        lines.push(String::new());
    }

    // References, grouped by source page
    let references = array(context, "references");
    if !references.is_empty() {
        lines.push(heading(section, &format!("References ({})", count(references.len(), total_of(context, "references")))));
        lines.push(String::new());
        for (page, blocks) in group_by_source(references) {
            lines.push(heading(section + 1, &page_link(&page)));
            lines.push(String::new());
            // One bullet per referencing block; its own children are not part of the reference
            let alone: Vec<Value> = blocks.iter().map(alone).collect();
            lines.extend(render_outline(&alone, OutlineOptions { compact, ..Default::default() }).lines);
            lines.push(String::new());
        }
    }

    Body::new(&head, format!("{}\n", js::trim_end(&lines.join("\n"))))
}

/// One line per linked pair of `edges`, by the names of `nodes`. `A -> B` means blocks on A reference B, `A <- B`
/// that blocks on B reference A, and `A <-> B (out/in)` both; the number is the reference count, and an edge with a
/// snippet (#498) ends with `: ` and its text. An edge whose end is not among the nodes has no line.
fn link_lines(nodes: &[Value], edges: &[Value]) -> Vec<String> {
    let name_of = |node: &Value| node.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    let names: HashMap<i64, String> = nodes.iter().filter_map(|node| Some((id_of(Some(node))?, name_of(node)))).collect();
    let number = |edge: &Value, key: &str| edge.get(key).and_then(Value::as_i64).unwrap_or(0);
    edges
        .iter()
        .filter_map(|edge| {
            let from = names.get(&number(edge, "from"))?;
            let to = names.get(&number(edge, "to"))?;
            let (outbound, inbound) = (number(edge, "outbound"), number(edge, "inbound"));
            let link = if outbound > 0 && inbound > 0 {
                format!("<-> [[{to}]] ({outbound}/{inbound})")
            } else if outbound > 0 {
                format!("-> [[{to}]] ({outbound})")
            } else {
                format!("<- [[{to}]] ({inbound})")
            };
            // A snippet (`with_snippets`) is the first line of one block that makes the link: why the pair is linked
            match edge.get("snippet").and_then(Value::as_str).filter(|snippet| !snippet.is_empty()) {
                Some(snippet) => Some(format!("- [[{from}]] {link}: {snippet}")),
                None => Some(format!("- [[{from}]] {link}")),
            }
        })
        .collect()
}

/// A concept network: the pages grouped by distance from the root, then one line per
/// linked pair. `A -> B` means blocks on A reference B, `A <- B` that blocks on B reference A, and
/// `A <-> B (out/in)` both; the number is the reference count. `A` is always the page closer to the
/// root.
pub fn render_network(network: &Value) -> Body {
    let nodes = array(network, "nodes");
    let depth_of = |node: &Value| node.get("depth").and_then(Value::as_i64);
    let name_of = |node: &Value| node.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    let root = nodes.iter().find(|node| depth_of(node) == Some(0));
    let title = root.map(name_of).unwrap_or_else(|| network.get("page").and_then(Value::as_str).unwrap_or_default().to_owned());
    let mut lines: Vec<String> = vec![format!("# Concept network: [[{title}]]"), String::new()];
    if let Some(note) = resolved_from_line(network.get("resolvedFrom")) {
        lines.push(note);
        lines.push(String::new());
    }
    let head = lines.clone();

    // The pages by depth, each depth's pages in the order of `nodes`
    let mut by_depth: Vec<(i64, Vec<String>)> = Vec::new();
    for node in nodes {
        let Some(depth) = depth_of(node).filter(|depth| *depth != 0) else { continue };
        let link = format!("[[{}]]", name_of(node));
        match by_depth.iter_mut().find(|(seen, _)| *seen == depth) {
            Some((_, names)) => names.push(link),
            None => by_depth.push((depth, vec![link])),
        }
    }
    if by_depth.is_empty() {
        lines.push("(no linked pages)".to_owned());
        lines.push(String::new());
    }
    by_depth.sort_by_key(|(depth, _)| *depth);
    for (depth, names) in &by_depth {
        lines.push(format!("## Depth {depth} ({})", names.len()));
        lines.push(String::new());
        lines.push(names.join(", "));
        lines.push(String::new());
    }

    let links = link_lines(nodes, array(network, "edges"));
    if !links.is_empty() {
        lines.push(format!("## Links ({})", links.len()));
        lines.push(String::new());
        lines.extend(links);
        lines.push(String::new());
    }

    Body::new(&head, format!("{}\n", js::trim_end(&lines.join("\n"))))
}

/// The path of `explore_network` with `to`: the pages in order, then one line per link as in a network. Without a path
/// it says so, and the warnings in the footer say why.
pub fn render_path(path: &Value) -> Body {
    let nodes = array(path, "nodes");
    let name_of = |node: &Value| node.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    let asked = |key: &str| path.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let first = nodes.first().map_or_else(|| asked("page"), name_of);
    let last = nodes.last().map_or_else(|| asked("to"), name_of);
    let title = match path.get("hops").and_then(Value::as_u64) {
        Some(1) => format!("# Path: [[{first}]] to [[{last}]] (1 hop)"),
        Some(hops) => format!("# Path: [[{first}]] to [[{last}]] ({hops} hops)"),
        None => format!("# Path: [[{first}]] to [[{last}]]"),
    };
    let mut lines: Vec<String> = vec![title, String::new()];
    for key in ["page", "to"] {
        if let Some(note) = resolved_from_line(path.get("resolvedFrom").and_then(|from| from.get(key))) {
            lines.push(note);
            lines.push(String::new());
        }
    }
    let head = lines.clone();
    if nodes.is_empty() {
        lines.push("(no path)".to_owned());
        lines.push(String::new());
    } else {
        lines.push(nodes.iter().map(|node| format!("[[{}]]", name_of(node))).collect::<Vec<_>>().join(" -> "));
        lines.push(String::new());
        lines.push(format!("## Links ({})", nodes.len() - 1));
        lines.push(String::new());
        lines.extend(link_lines(nodes, array(path, "edges")));
        lines.push(String::new());
    }
    Body::new(&head, format!("{}\n", js::trim_end(&lines.join("\n"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{FooterMeta, with_footer};

    /// The text of a body with no footer to add.
    fn text(body: Body) -> String {
        with_footer(body, &FooterMeta::default())
    }

    /// A flat pulled block: id, parent, left, content.
    fn block(id: i64, page: i64, parent: i64, left: i64, content: &str) -> Value {
        json!({"id": id, "uuid": format!("u{id}"), "content": content, "page": {"id": page}, "parent": {"id": parent}, "left": {"id": left}})
    }

    fn context() -> Value {
        json!({
            "page": "atlas",
            "mainPage": {"id": 10, "name": "atlas", "original-name": "Atlas", "properties": {"type": "project", "tags": ["alpha", "beta"]}},
            "directBlocks": [
                block(3, 10, 10, 2, "second top"),
                block(1, 10, 10, 10, "first top"),
                block(2, 10, 1, 1, "child of first"),
            ],
            "relatedPages": [{"page": {"id": 20, "name": "bob", "originalName": "Bob"}, "relationshipType": "inbound"}],
            "references": [
                {"block": {"id": 201, "uuid": "u201", "content": "Mentions [[Atlas]]", "children": [{"content": "not shown"}]}, "sourcePage": {"id": 20, "name": "bob", "originalName": "Bob"}},
                {"block": {"id": 301, "uuid": "u301", "content": "Also [[Atlas]]"}, "sourcePage": {"id": 30, "name": "carol", "originalName": "Carol"}},
                {"block": {"id": 202, "uuid": "u202", "content": "Again [[Atlas]]"}, "sourcePage": {"id": 20, "name": "bob", "originalName": "Bob"}},
            ],
            "totals": {"blocks": 5, "relatedPages": 1, "references": 3},
        })
    }

    #[test]
    fn blocks_are_nested_and_ordered_by_the_left_chain() {
        let tree = block_tree(context()["directBlocks"].as_array().unwrap(), 10);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0]["content"], "first top");
        assert_eq!(tree[0]["children"][0]["content"], "child of first");
        assert_eq!(tree[1]["content"], "second top");
        assert_eq!(tree[1]["children"], json!([]));
    }

    #[test]
    fn a_block_whose_parent_was_cut_and_a_pull_with_no_links_are_top_level_ones() {
        let blocks = vec![block(7, 10, 99, 99, "orphan"), json!({"id": 8, "uuid": "u8", "content": "bare"})];
        let tree = block_tree(&blocks, 10);
        assert_eq!(tree.iter().map(|b| b["content"].as_str().unwrap()).collect::<Vec<_>>(), ["orphan", "bare"]);
        // the bare block gets the page it was asked for: a block with no page and no parent is not lost
        assert!(block_tree(&[json!({"id": 9, "uuid": "u9"})], 10).len() == 1);
    }

    #[test]
    fn the_trees_of_an_alias_group_follow_the_main_page_s_in_the_order_each_page_came() {
        let blocks = vec![block(31, 30, 30, 30, "on 30"), block(11, 10, 10, 10, "on 10"), block(21, 20, 20, 20, "on 20"), block(32, 30, 30, 31, "also on 30")];
        let tree = block_tree(&blocks, 10);
        assert_eq!(tree.iter().map(|b| b["content"].as_str().unwrap()).collect::<Vec<_>>(), ["on 10", "on 30", "also on 30", "on 20"]);
    }

    #[test]
    fn a_topic_is_a_title_properties_blocks_related_pages_and_references_by_source_page() {
        let text = text(render_topic_context(&context(), ContextRenderOptions::default()));
        assert_eq!(
            text,
            "# Atlas\n\
             \n\
             type:: project\n\
             tags:: [[alpha]], [[beta]]\n\
             \n\
             ## Blocks (3 of 5)\n\
             \n\
             - first top\n\
             \t- child of first\n\
             - second top\n\
             \n\
             ## Related pages (1)\n\
             \n\
             [[Bob]]\n\
             \n\
             ## References (3)\n\
             \n\
             ### [[Bob]]\n\
             \n\
             - Mentions [[Atlas]]\n\
             - Again [[Atlas]]\n\
             \n\
             ### [[Carol]]\n\
             \n\
             - Also [[Atlas]]\n"
        );
    }

    #[test]
    fn a_page_with_no_blocks_says_so_and_a_journal_names_its_day() {
        let context = json!({
            "page": "2025-01-01",
            "resolvedFrom": {"name": "2025-01-01", "matchedBy": "journal-date", "resolvedTo": "Jan 1st, 2025"},
            "mainPage": {"id": 1, "name": "jan 1st, 2025", "original-name": "Jan 1st, 2025"},
            "totals": {"blocks": 0}, "directBlocks": [], "relatedPages": [], "references": [],
            "temporalContext": {"isJournal": true, "date": 20250101},
        });
        assert_eq!(
            text(render_topic_context(&context, ContextRenderOptions::default())),
            "# Jan 1st, 2025\n\n(resolved from \"2025-01-01\", matched by journal-date)\n\nJournal: 20250101\n\n(this page has no blocks)\n"
        );
        // no mainPage name: the topic is the title
        assert!(text(render_topic_context(&json!({"page": "atlas", "directBlocks": []}), ContextRenderOptions::default())).starts_with("# atlas\n"));
    }

    #[test]
    fn a_context_with_no_block_to_show_says_the_page_has_none_only_when_the_read_counted_none_908() {
        let text_of = |extra: Value| {
            let mut context = json!({"page": "atlas", "directBlocks": []});
            context.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            text(render_topic_context(&context, ContextRenderOptions::default()))
        };
        assert_eq!(text_of(json!({"totals": {"blocks": 0}})), format!("# atlas\n\n{NO_BLOCKS_LINE}\n"));
        // blocks that were sent earlier or left out, a total that isn't there, and a read LogSeq did not answer
        assert_eq!(text_of(json!({"totals": {"blocks": 2}})), "# atlas\n");
        assert_eq!(text_of(json!({})), "# atlas\n");
        let unanswered = text_of(json!({"totals": {"blocks": 0}, "warnings": [{"code": PAGE_BLOCKS_UNAVAILABLE, "message": "m"}]}));
        assert!(!unanswered.contains(NO_BLOCKS_LINE), "{unanswered}");
    }

    #[test]
    fn a_pre_block_is_the_properties_and_is_not_repeated_among_the_blocks() {
        let mut pre = block(1, 10, 10, 10, "type:: project\nstatus:: active");
        pre["pre-block?"] = json!(true);
        let context = json!({"page": "atlas", "mainPage": {"id": 10, "name": "atlas", "properties": {"type": "project"}}, "directBlocks": [pre, block(2, 10, 10, 1, "body")]});
        let text = text(render_topic_context(&context, ContextRenderOptions::default()));
        assert_eq!(text, "# atlas\n\ntype:: project\nstatus:: active\n\n## Blocks (2)\n\n- body\n");
    }

    /// The pre-block of the page with id `page`.
    fn pre_block(id: i64, page: i64, content: &str) -> Value {
        let mut block = block(id, page, page, page, content);
        block["pre-block?"] = json!(true);
        block
    }

    #[test]
    fn an_alias_page_s_pre_block_is_a_block_and_not_the_main_page_s_properties_804() {
        let context = json!({
            "page": "atlas",
            "mainPage": {"id": 10, "name": "atlas", "properties": {"type": "project"}},
            "directBlocks": [block(2, 10, 10, 10, "body"), pre_block(5, 11, "status:: retired")],
        });
        let text = text(render_topic_context(&context, ContextRenderOptions::default()));
        assert_eq!(text, "# atlas\n\ntype:: project\n\n## Blocks (2)\n\n- body\n- status:: retired\n");
    }

    #[test]
    fn with_a_pre_block_on_each_page_of_a_group_only_the_main_page_s_is_left_out_of_the_blocks_804() {
        let context = json!({
            "page": "atlas",
            "mainPage": {"id": 10, "name": "atlas", "properties": {"type": "project"}},
            "directBlocks": [pre_block(1, 10, "type:: project"), block(2, 10, 10, 1, "body"), pre_block(5, 11, "status:: retired")],
        });
        let text = text(render_topic_context(&context, ContextRenderOptions::default()));
        assert_eq!(text, "# atlas\n\ntype:: project\n\n## Blocks (3)\n\n- body\n- status:: retired\n");
    }

    #[test]
    fn a_main_page_with_no_properties_takes_none_from_an_alias_page_804() {
        let context = json!({"page": "atlas", "mainPage": {"id": 10, "name": "atlas"}, "directBlocks": [pre_block(5, 11, "status:: retired")]});
        let text = text(render_topic_context(&context, ContextRenderOptions::default()));
        assert_eq!(text, "# atlas\n\n## Blocks (1)\n\n- status:: retired\n");
    }

    #[test]
    fn compact_shows_a_snippet_and_the_uuid_and_a_heading_level_moves_the_sections() {
        let text = text(render_topic_context(&context(), ContextRenderOptions { compact: true, heading_level: 2 }));
        assert!(text.starts_with("## Atlas\n"), "{text}");
        assert!(text.contains("\n### Blocks (3 of 5)\n\n- first top ((u1))\n\t- child of first ((u2))\n- second top ((u3))\n"), "{text}");
        assert!(text.contains("\n#### [[Bob]]\n\n- Mentions [[Atlas]] ((u201))\n- Again [[Atlas]] ((u202))\n"), "{text}");
    }

    #[test]
    fn a_non_inbound_relationship_is_named() {
        let context = json!({"page": "t", "directBlocks": [], "relatedPages": [{"page": {"name": "x"}, "relationshipType": "outbound"}]});
        assert!(text(render_topic_context(&context, ContextRenderOptions::default())).contains("[[x]] (outbound)"));
    }

    fn network() -> Value {
        json!({
            "page": "atlas",
            "resolvedFrom": {"name": "atlas", "matchedBy": "alias", "resolvedTo": "Project Atlas"},
            "nodes": [
                {"id": 10, "name": "Project Atlas", "depth": 0},
                {"id": 20, "name": "Bob", "depth": 1},
                {"id": 30, "name": "Carol", "depth": 2},
                {"id": 40, "name": "Dave", "depth": 1},
            ],
            "edges": [
                {"from": 10, "to": 20, "type": "reference", "count": 5, "outbound": 3, "inbound": 2},
                {"from": 10, "to": 40, "type": "reference", "count": 1, "outbound": 1, "inbound": 0},
                {"from": 20, "to": 30, "type": "backlink", "count": 4, "outbound": 0, "inbound": 4},
                {"from": 20, "to": 99, "type": "reference", "count": 1, "outbound": 1, "inbound": 0},
            ],
            "truncated": false,
        })
    }

    #[test]
    fn a_network_is_its_pages_by_depth_then_one_line_per_linked_pair() {
        assert_eq!(
            text(render_network(&network())),
            "# Concept network: [[Project Atlas]]\n\
             \n\
             (resolved from \"atlas\", matched by alias)\n\
             \n\
             ## Depth 1 (2)\n\
             \n\
             [[Bob]], [[Dave]]\n\
             \n\
             ## Depth 2 (1)\n\
             \n\
             [[Carol]]\n\
             \n\
             ## Links (3)\n\
             \n\
             - [[Project Atlas]] <-> [[Bob]] (3/2)\n\
             - [[Project Atlas]] -> [[Dave]] (1)\n\
             - [[Bob]] <- [[Carol]] (4)\n"
        );
    }

    #[test]
    fn an_edge_with_a_snippet_ends_its_line_with_the_text_and_one_with_none_is_as_before() {
        let mut with = network();
        with["edges"][0]["snippet"] = json!("Met Bob at the fair");
        with["edges"][1]["snippet"] = json!("");
        let text = text(render_network(&with));
        assert!(text.contains("- [[Project Atlas]] <-> [[Bob]] (3/2): Met Bob at the fair\n"), "{text}");
        // an empty one says nothing, and the line is as it was
        assert!(text.contains("- [[Project Atlas]] -> [[Dave]] (1)\n"), "{text}");
        assert!(text.contains("- [[Bob]] <- [[Carol]] (4)\n"), "{text}");
    }

    #[test]
    fn a_network_with_no_neighbours_says_so_and_has_no_links_section() {
        let alone = json!({"page": "atlas", "nodes": [{"id": 10, "name": "Atlas", "depth": 0}], "edges": []});
        assert_eq!(text(render_network(&alone)), "# Concept network: [[Atlas]]\n\n(no linked pages)\n");
        // no node at depth 0: the name asked for is the title
        assert!(text(render_network(&json!({"page": "atlas", "nodes": [], "edges": []}))).starts_with("# Concept network: [[atlas]]\n"));
    }

    #[test]
    fn a_missing_concept_name_writes_nothing_where_javascript_wrote_undefined() {
        // the server sets it on every result, so these inputs are not reached
        let nameless = json!({"nodes": [{"depth": 0}], "edges": []});
        assert_eq!(text(render_network(&nameless)), "# Concept network: [[]]\n\n(no linked pages)\n");
        assert_eq!(text(render_network(&json!({"nodes": [], "edges": []}))), "# Concept network: [[]]\n\n(no linked pages)\n");
    }

    fn path() -> Value {
        json!({
            "page": "atlas", "to": "bob", "hops": 2, "hasMore": false, "warnings": [],
            "resolvedFrom": {"page": {"name": "atlas", "matchedBy": "alias", "resolvedTo": "Project Atlas"}},
            "nodes": [
                {"id": 10, "name": "Project Atlas", "depth": 0},
                {"id": 30, "name": "Team X", "depth": 1},
                {"id": 20, "name": "Bob", "depth": 2},
            ],
            "edges": [
                {"from": 10, "to": 30, "type": "reference", "count": 3, "outbound": 2, "inbound": 1},
                {"from": 30, "to": 20, "type": "backlink", "count": 4, "outbound": 0, "inbound": 4},
            ],
        })
    }

    #[test]
    fn a_path_is_its_pages_in_order_then_one_line_per_link() {
        assert_eq!(
            text(render_path(&path())),
            "# Path: [[Project Atlas]] to [[Bob]] (2 hops)\n\n\
             (resolved from \"atlas\", matched by alias)\n\n\
             [[Project Atlas]] -> [[Team X]] -> [[Bob]]\n\n\
             ## Links (2)\n\n\
             - [[Project Atlas]] <-> [[Team X]] (2/1)\n\
             - [[Team X]] <- [[Bob]] (4)\n"
        );
        let one = json!({"page": "a", "to": "b", "hops": 1, "nodes": [{"id": 1, "name": "A"}, {"id": 2, "name": "B"}], "edges": [{"from": 1, "to": 2, "outbound": 1, "inbound": 0}]});
        assert!(text(render_path(&one)).starts_with("# Path: [[A]] to [[B]] (1 hop)\n"));
    }

    #[test]
    fn a_qualified_context_network_or_path_says_so_under_its_title_and_notes_380() {
        let line = "(this result is partial or qualified: see the end for details)";
        let more = FooterMeta { has_more: true, ..Default::default() };
        let journal = json!({
            "page": "2025-01-01",
            "resolvedFrom": {"name": "2025-01-01", "matchedBy": "journal-date"},
            "mainPage": {"id": 1, "original-name": "Jan 1st, 2025"},
            "directBlocks": [],
            "temporalContext": {"isJournal": true, "date": 20250101},
        });
        let text = with_footer(render_topic_context(&journal, ContextRenderOptions::default()), &more);
        assert!(text.starts_with(&format!("# Jan 1st, 2025\n\n(resolved from \"2025-01-01\", matched by journal-date)\n\n{line}\n\nJournal: 20250101\n\n")), "{text}");
        let text = with_footer(render_network(&network()), &more);
        assert!(text.starts_with(&format!("# Concept network: [[Project Atlas]]\n\n(resolved from \"atlas\", matched by alias)\n\n{line}\n\n## Depth 1 (2)\n")), "{text}");
        let mut both = path();
        both["resolvedFrom"]["to"] = json!({"name": "bob", "matchedBy": "alias"});
        let text = with_footer(render_path(&both), &more);
        assert!(text.contains(&format!("(resolved from \"bob\", matched by alias)\n\n{line}\n\n[[Project Atlas]] -> ")), "{text}");
    }

    #[test]
    fn no_path_is_said_under_the_names_that_were_asked() {
        assert_eq!(text(render_path(&json!({"page": "atlas", "to": "bob", "nodes": [], "edges": []}))), "# Path: [[atlas]] to [[bob]]\n\n(no path)\n");
        assert_eq!(text(render_path(&json!({}))), "# Path: [[]] to [[]]\n\n(no path)\n");
    }
}
